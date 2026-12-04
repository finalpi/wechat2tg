use anyhow::Result;
use bridge_storage::BridgeStore;
use grammers_session::types::{
    ChannelState, DcOption, PeerId, PeerInfo, UpdateState, UpdatesState,
};
use grammers_session::{BoxFuture, Session, SessionData};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use tracing::warn;

/// Serializable mirror of `grammers_session::SessionData` so MTProto auth keys,
/// DC options, peer access hashes, and update pts/qts persist seamlessly in
/// either SQLite or PostgreSQL via `BridgeStore`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedSessionData {
    home_dc: i32,
    dc_options: Vec<DcOption>,
    peer_infos: Vec<(PeerId, PeerInfo)>,
    updates_state: UpdatesState,
}

impl From<&SessionData> for PersistedSessionData {
    fn from(data: &SessionData) -> Self {
        Self {
            home_dc: data.home_dc,
            dc_options: data.dc_options.values().cloned().collect(),
            peer_infos: data
                .peer_infos
                .iter()
                .map(|(k, v)| (*k, v.clone()))
                .collect(),
            updates_state: data.updates_state.clone(),
        }
    }
}

impl From<PersistedSessionData> for SessionData {
    fn from(p: PersistedSessionData) -> Self {
        let mut base = SessionData {
            home_dc: p.home_dc,
            peer_infos: p.peer_infos.into_iter().collect::<HashMap<_, _>>(),
            updates_state: p.updates_state,
            ..Default::default()
        };
        for opt in p.dc_options {
            base.dc_options.insert(opt.id, opt);
        }
        base
    }
}

#[derive(Debug)]
pub enum BridgeSessionError {
    Poisoned,
    Storage(String),
}

impl fmt::Display for BridgeSessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Poisoned => write!(f, "MTProto session lock is poisoned"),
            Self::Storage(msg) => write!(f, "MTProto session storage error: {msg}"),
        }
    }
}

impl std::error::Error for BridgeSessionError {}

/// Database-backed `grammers_session::Session` that works identically on SQLite and PostgreSQL.
pub struct BridgeMtprotoSession {
    role: String,
    store: Arc<dyn BridgeStore>,
    data: Mutex<SessionData>,
}

impl BridgeMtprotoSession {
    pub async fn load_or_create(role: &str, store: Arc<dyn BridgeStore>) -> Result<Self> {
        let initial = match store.load_mtproto_session(role).await? {
            Some(json_str) if !json_str.trim().is_empty() => {
                match serde_json::from_str::<PersistedSessionData>(&json_str) {
                    Ok(parsed) => SessionData::from(parsed),
                    Err(err) => {
                        warn!(%role, %err, "failed to parse stored MTProto session; starting fresh");
                        SessionData::default()
                    }
                }
            }
            _ => SessionData::default(),
        };

        Ok(Self {
            role: role.to_string(),
            store,
            data: Mutex::new(initial),
        })
    }

    pub async fn save_now(&self) -> Result<()> {
        let snapshot = {
            let guard = self
                .data
                .lock()
                .map_err(|_| anyhow::anyhow!("MTProto session mutex poisoned"))?;
            PersistedSessionData::from(&*guard)
        };
        let encoded = serde_json::to_string(&snapshot)?;
        self.store.save_mtproto_session(&self.role, &encoded).await
    }

    pub async fn clear(&self) -> Result<()> {
        {
            let mut guard = self
                .data
                .lock()
                .map_err(|_| anyhow::anyhow!("MTProto session mutex poisoned"))?;
            *guard = SessionData::default();
        }
        self.store.delete_mtproto_session(&self.role).await
    }

    fn serialize_snapshot(&self) -> Result<String, BridgeSessionError> {
        let guard = self.data.lock().map_err(|_| BridgeSessionError::Poisoned)?;
        let snapshot = PersistedSessionData::from(&*guard);
        serde_json::to_string(&snapshot).map_err(|e| BridgeSessionError::Storage(e.to_string()))
    }
}

impl Session for BridgeMtprotoSession {
    type Error = BridgeSessionError;

    fn home_dc_id(&self) -> Result<i32, Self::Error> {
        Ok(self
            .data
            .lock()
            .map_err(|_| BridgeSessionError::Poisoned)?
            .home_dc)
    }

    fn set_home_dc_id(&self, dc_id: i32) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            {
                let mut guard = self.data.lock().map_err(|_| BridgeSessionError::Poisoned)?;
                guard.home_dc = dc_id;
            }
            let encoded = self.serialize_snapshot()?;
            self.store
                .save_mtproto_session(&self.role, &encoded)
                .await
                .map_err(|e| BridgeSessionError::Storage(e.to_string()))
        })
    }

    fn dc_option(&self, dc_id: i32) -> Result<Option<DcOption>, Self::Error> {
        Ok(self
            .data
            .lock()
            .map_err(|_| BridgeSessionError::Poisoned)?
            .dc_options
            .get(&dc_id)
            .cloned())
    }

    fn set_dc_option(&self, dc_option: &DcOption) -> BoxFuture<'_, Result<(), Self::Error>> {
        let dc_option = dc_option.clone();
        Box::pin(async move {
            {
                let mut guard = self.data.lock().map_err(|_| BridgeSessionError::Poisoned)?;
                guard.dc_options.insert(dc_option.id, dc_option);
            }
            let encoded = self.serialize_snapshot()?;
            self.store
                .save_mtproto_session(&self.role, &encoded)
                .await
                .map_err(|e| BridgeSessionError::Storage(e.to_string()))
        })
    }

    fn peer(&self, peer: PeerId) -> BoxFuture<'_, Result<Option<PeerInfo>, Self::Error>> {
        Box::pin(async move {
            Ok(self
                .data
                .lock()
                .map_err(|_| BridgeSessionError::Poisoned)?
                .peer_infos
                .get(&peer)
                .cloned())
        })
    }

    fn cache_peer(&self, peer: PeerInfo) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            let changed = {
                let mut guard = self.data.lock().map_err(|_| BridgeSessionError::Poisoned)?;
                let id = peer.id();
                let before = guard.peer_infos.get(&id).cloned();
                let entry = guard.peer_infos.entry(id).or_insert_with(|| peer.clone());
                entry.extend_info(&peer);
                before.as_ref() != Some(entry)
            };
            if changed {
                let encoded = self.serialize_snapshot()?;
                self.store
                    .save_mtproto_session(&self.role, &encoded)
                    .await
                    .map_err(|e| BridgeSessionError::Storage(e.to_string()))?;
            }
            Ok(())
        })
    }

    fn updates_state(&self) -> BoxFuture<'_, Result<UpdatesState, Self::Error>> {
        Box::pin(async move {
            Ok(self
                .data
                .lock()
                .map_err(|_| BridgeSessionError::Poisoned)?
                .updates_state
                .clone())
        })
    }

    fn set_update_state(&self, update: UpdateState) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            {
                let mut guard = self.data.lock().map_err(|_| BridgeSessionError::Poisoned)?;
                match update {
                    UpdateState::All(updates_state) => {
                        guard.updates_state = updates_state;
                    }
                    UpdateState::Primary { pts, date, seq } => {
                        guard.updates_state.pts = pts;
                        guard.updates_state.date = date;
                        guard.updates_state.seq = seq;
                    }
                    UpdateState::Secondary { qts } => {
                        guard.updates_state.qts = qts;
                    }
                    UpdateState::Channel { id, pts } => {
                        guard.updates_state.channels.retain(|c| c.id != id);
                        guard.updates_state.channels.push(ChannelState { id, pts });
                    }
                }
            }
            let encoded = self.serialize_snapshot()?;
            self.store
                .save_mtproto_session(&self.role, &encoded)
                .await
                .map_err(|e| BridgeSessionError::Storage(e.to_string()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bridge_storage::sqlite::SqliteStore;
    use grammers_session::types::PeerAuth;

    #[tokio::test]
    async fn session_persists_dc_peers_and_updates_in_store() -> Result<()> {
        let store: Arc<dyn BridgeStore> = Arc::new(SqliteStore::connect("sqlite::memory:").await?);
        let session = BridgeMtprotoSession::load_or_create("user", store.clone()).await?;

        session.set_home_dc_id(5).await?;
        session
            .cache_peer(PeerInfo::User {
                id: 123456,
                auth: Some(PeerAuth::from_hash(987654321)),
                bot: Some(false),
                is_self: Some(true),
            })
            .await?;

        let reloaded = BridgeMtprotoSession::load_or_create("user", store).await?;
        assert_eq!(reloaded.home_dc_id()?, 5);
        let peer = reloaded
            .peer(PeerId::user(123456).unwrap())
            .await?
            .expect("peer persisted");
        assert_eq!(peer.auth(), Some(PeerAuth::from_hash(987654321)));
        Ok(())
    }
}

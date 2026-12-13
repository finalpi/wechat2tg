use crate::gramjs_import::{
    GramJsImportStats, parse_gramjs_store_dir, parse_gramjs_string_session,
};
use anyhow::Result;
use bridge_storage::BridgeStore;
use grammers_session::types::{
    ChannelState, DcOption, PeerId, PeerInfo, UpdateState, UpdatesState,
};
use grammers_session::{BoxFuture, Session, SessionData};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{info, warn};

const MAX_PERSISTED_PEERS: usize = 2048;
const PEER_PRUNE_WATERMARK: usize = MAX_PERSISTED_PEERS + 256;
const MAX_CHANNEL_STATES: usize = 512;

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
    last_flushed: Mutex<Option<Instant>>,
}

impl BridgeMtprotoSession {
    pub async fn load_or_create(role: &str, store: Arc<dyn BridgeStore>) -> Result<Self> {
        let (session, _) = Self::load_or_import_legacy(role, store, None, None).await?;
        Ok(session)
    }

    /// Loads an existing session from `BridgeStore`; if none has an auth key yet,
    /// attempts a zero-relogin import from either a legacy GramJS `StringSession`
    /// or `StoreSession` directory (`storage/tg-user-session` / `storage/tg-session`)
    /// and persists the imported session once to `BridgeStore`.
    pub async fn load_or_import_legacy(
        role: &str,
        store: Arc<dyn BridgeStore>,
        legacy_dir: Option<&Path>,
        legacy_string: Option<&str>,
    ) -> Result<(Self, Option<GramJsImportStats>)> {
        let mut initial = match store.load_mtproto_session(role).await? {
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

        let mut import_stats = None;
        if !session_has_auth_key(&initial) {
            if let Some(raw_str) = legacy_string.map(str::trim).filter(|s| !s.is_empty()) {
                match parse_gramjs_string_session(raw_str) {
                    Ok((imported, stats)) => {
                        info!(
                            %role,
                            dc_id = stats.dc_id,
                            server = %stats.server_address,
                            port = stats.port,
                            "imported legacy GramJS StringSession into grammers"
                        );
                        initial = imported;
                        import_stats = Some(stats);
                    }
                    Err(err) => {
                        warn!(%role, %err, "failed to import legacy GramJS StringSession");
                    }
                }
            } else if let Some(dir) = legacy_dir.filter(|p| p.is_dir()) {
                match parse_gramjs_store_dir(dir) {
                    Ok((imported, stats)) => {
                        info!(
                            %role,
                            dc_id = stats.dc_id,
                            server = %stats.server_address,
                            port = stats.port,
                            imported_peers = stats.imported_peers,
                            "imported legacy GramJS StoreSession into grammers"
                        );
                        initial = imported;
                        import_stats = Some(stats);
                    }
                    Err(err) => {
                        warn!(%role, dir = %dir.display(), %err, "failed to import legacy GramJS StoreSession");
                    }
                }
            }
        }

        let pruned_on_load = prune_peer_infos(&mut initial);
        if pruned_on_load > 0 {
            info!(
                %role,
                pruned = pruned_on_load,
                kept = initial.peer_infos.len(),
                "compacted oversized MTProto peer cache"
            );
        }

        let session = Self {
            role: role.to_string(),
            store,
            data: Mutex::new(initial),
            last_flushed: Mutex::new(None),
        };

        if import_stats.is_some() || pruned_on_load > 0 {
            session.save_now().await?;
        }

        Ok((session, import_stats))
    }

    pub fn has_auth_key(&self) -> bool {
        self.data
            .lock()
            .map(|guard| session_has_auth_key(&guard))
            .unwrap_or(false)
    }

    pub fn peer_count(&self) -> usize {
        self.data
            .lock()
            .map(|guard| guard.peer_infos.len())
            .unwrap_or(0)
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
        self.store.save_mtproto_session(&self.role, &encoded).await?;
        if let Ok(mut ts) = self.last_flushed.lock() {
            *ts = Some(Instant::now());
        }
        Ok(())
    }

    fn should_flush_background(&self, peer_count: usize) -> bool {
        // Persist immediately for tiny sessions (e.g. fresh login / unit tests),
        // throttle to at most once every 2s once hundreds/thousands of peers are cached.
        if peer_count < 32 {
            return true;
        }
        let Ok(mut guard) = self.last_flushed.lock() else {
            return true;
        };
        let due = guard
            .map(|t| t.elapsed() >= Duration::from_secs(2))
            .unwrap_or(true);
        if due {
            *guard = Some(Instant::now());
        }
        due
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
            let (changed, peer_count) = {
                let mut guard = self.data.lock().map_err(|_| BridgeSessionError::Poisoned)?;
                let id = peer.id();
                let before = guard.peer_infos.get(&id).cloned();
                let entry = guard.peer_infos.entry(id).or_insert_with(|| peer.clone());
                entry.extend_info(&peer);
                let changed = before.as_ref() != Some(entry);
                if guard.peer_infos.len() > PEER_PRUNE_WATERMARK {
                    prune_peer_infos(&mut guard);
                }
                (changed, guard.peer_infos.len())
            };
            if changed && self.should_flush_background(peer_count) {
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
            let peer_count = {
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
                        if guard.updates_state.channels.len() > MAX_CHANNEL_STATES {
                            let excess = guard.updates_state.channels.len() - MAX_CHANNEL_STATES;
                            guard.updates_state.channels.drain(..excess);
                        }
                    }
                }
                guard.peer_infos.len()
            };
            if self.should_flush_background(peer_count) {
                let encoded = self.serialize_snapshot()?;
                self.store
                    .save_mtproto_session(&self.role, &encoded)
                    .await
                    .map_err(|e| BridgeSessionError::Storage(e.to_string()))?;
            }
            Ok(())
        })
    }
}

fn session_has_auth_key(data: &SessionData) -> bool {
    data.dc_options
        .get(&data.home_dc)
        .and_then(|d| d.auth_key)
        .is_some()
        || data.dc_options.values().any(|d| d.auth_key.is_some())
}

/// Bounds `peer_infos` to `MAX_PERSISTED_PEERS` so legacy GramJS imports with tens of thousands
/// of historical strangers do not bloat heap RAM or produce multi-MB JSON serialization spikes.
/// Always preserves all groups/supergroups/channels, self, and bot peers.
fn prune_peer_infos(data: &mut SessionData) -> usize {
    let before = data.peer_infos.len();
    if before <= MAX_PERSISTED_PEERS {
        return 0;
    }
    let mut keep_always = Vec::new();
    let mut regular_users = Vec::new();
    for (id, info) in data.peer_infos.drain() {
        match &info {
            PeerInfo::Chat { .. } | PeerInfo::Channel { .. } => keep_always.push((id, info)),
            PeerInfo::User {
                is_self: Some(true),
                ..
            }
            | PeerInfo::User {
                bot: Some(true), ..
            } => keep_always.push((id, info)),
            PeerInfo::User { id: uid, auth, .. } => {
                regular_users.push((auth.is_some(), *uid, id, info));
            }
        }
    }
    let user_budget = MAX_PERSISTED_PEERS.saturating_sub(keep_always.len());
    // Prefer users with valid access hashes and higher (newer) Telegram IDs.
    regular_users.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let mut next = HashMap::with_capacity(keep_always.len() + user_budget.min(regular_users.len()));
    for (id, info) in keep_always {
        next.insert(id, info);
    }
    for (_, _, id, info) in regular_users.into_iter().take(user_budget) {
        next.insert(id, info);
    }
    data.peer_infos = next;
    before.saturating_sub(data.peer_infos.len())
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

    #[test]
    fn prune_peer_infos_caps_users_while_preserving_groups_self_and_bots() {
        let mut data = SessionData::default();
        // 1 self + 1 bot + 50 chats + 50 channels + 3000 regular users
        let self_id = PeerId::user(10).unwrap();
        data.peer_infos.insert(
            self_id,
            PeerInfo::User {
                id: 10,
                auth: Some(PeerAuth::from_hash(1)),
                bot: Some(false),
                is_self: Some(true),
            },
        );
        let bot_id = PeerId::user(20).unwrap();
        data.peer_infos.insert(
            bot_id,
            PeerInfo::User {
                id: 20,
                auth: Some(PeerAuth::from_hash(2)),
                bot: Some(true),
                is_self: Some(false),
            },
        );
        for i in 1..=50i64 {
            let cid = PeerId::chat(i).unwrap();
            data.peer_infos.insert(cid, PeerInfo::Chat { id: i });
            let chid = PeerId::channel(i).unwrap();
            data.peer_infos.insert(
                chid,
                PeerInfo::Channel {
                    id: i,
                    auth: Some(PeerAuth::from_hash(i)),
                    kind: None,
                },
            );
        }
        for i in 100..3100i64 {
            let uid = PeerId::user(i).unwrap();
            data.peer_infos.insert(
                uid,
                PeerInfo::User {
                    id: i,
                    auth: Some(PeerAuth::from_hash(i)),
                    bot: Some(false),
                    is_self: Some(false),
                },
            );
        }
        let pruned = prune_peer_infos(&mut data);
        assert!(pruned > 900);
        assert_eq!(data.peer_infos.len(), MAX_PERSISTED_PEERS);
        assert!(data.peer_infos.contains_key(&self_id));
        assert!(data.peer_infos.contains_key(&bot_id));
        for i in 1..=50i64 {
            assert!(data.peer_infos.contains_key(&PeerId::chat(i).unwrap()));
            assert!(data.peer_infos.contains_key(&PeerId::channel(i).unwrap()));
        }
    }
}

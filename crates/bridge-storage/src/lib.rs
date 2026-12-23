pub mod handoff;
pub mod postgres;
pub mod sqlite;

use anyhow::{Result, bail};
use async_trait::async_trait;
use bridge_core::{
    AccountSession, Binding, BlacklistEntry, BotRuntimeConfig, Contact, ConversationSummary,
    InboxMessage, MessageLink, OutboxItem, Room, RoomMember, V6ImportSummary,
};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct NewOutboxItem {
    pub dedup_key: String,
    pub wx_msg_id: String,
    pub wx_conversation_id: String,
    pub tg_chat_id: i64,
    pub tg_topic_id: Option<i64>,
    pub reply_to_tg_msg_id: Option<i64>,
    pub payload_json: String,
}

/// A reservation survives restarts. Pending requests must not be retried blindly:
/// the remote service may have accepted a message before the process stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendReservation {
    Fresh,
    Conflict,
    Pending,
    Completed(String),
}

#[async_trait]
pub trait BridgeStore: Send + Sync {
    async fn get_session(&self) -> Result<Option<AccountSession>>;
    async fn save_session(&self, session: &AccountSession) -> Result<()>;
    async fn clear_session(&self) -> Result<()>;

    async fn upsert_contact(&self, contact: &Contact) -> Result<()>;
    async fn set_contact_remark(&self, wxid: &str, remark: &str) -> Result<()> {
        if let Some(mut c) = self.get_contact(wxid).await? {
            c.remark = remark.to_string();
            self.upsert_contact(&c).await?;
        }
        Ok(())
    }
    async fn set_room_remark(&self, chatroom_id: &str, remark: &str) -> Result<()> {
        if let Some(mut r) = self.get_room(chatroom_id).await? {
            r.remark = remark.to_string();
            self.upsert_room(&r).await?;
        }
        Ok(())
    }
    async fn upsert_contacts_batch(&self, contacts: &[Contact]) -> Result<()> {
        for c in contacts {
            self.upsert_contact(c).await?;
        }
        Ok(())
    }
    async fn get_contact(&self, wxid: &str) -> Result<Option<Contact>>;
    async fn delete_contact(&self, _wxid: &str) -> Result<bool> {
        Ok(false)
    }
    async fn list_contacts(&self, query: Option<&str>, limit: i64) -> Result<Vec<Contact>>;

    async fn upsert_room(&self, room: &Room) -> Result<()>;
    async fn upsert_rooms_batch(&self, rooms: &[Room]) -> Result<()> {
        for r in rooms {
            self.upsert_room(r).await?;
        }
        Ok(())
    }
    async fn get_room(&self, chatroom_id: &str) -> Result<Option<Room>>;
    async fn delete_room(&self, _chatroom_id: &str) -> Result<bool> {
        Ok(false)
    }
    async fn list_rooms(&self, query: Option<&str>, limit: i64) -> Result<Vec<Room>>;

    async fn upsert_room_members(&self, members: &[RoomMember]) -> Result<()>;
    async fn get_room_member(&self, chatroom_id: &str, wxid: &str) -> Result<Option<RoomMember>>;
    async fn list_room_members(&self, chatroom_id: &str) -> Result<Vec<RoomMember>>;

    async fn upsert_binding(&self, binding: &Binding) -> Result<()>;
    /// Metadata changes must never recreate a displaced binding.
    async fn update_binding(&self, b: &Binding) -> Result<()>;
    async fn is_binding_retired(&self, wxid: &str) -> Result<bool>;
    /// Returns true only when `retired_bindings` holds a hard migration conflict
    /// (`ambiguous` or `legacy conflict`), NOT a normal user `/unbind`.
    async fn is_binding_conflict(&self, wxid: &str) -> Result<bool>;
    async fn get_binding_by_wxid(&self, wxid: &str) -> Result<Option<Binding>>;
    async fn get_binding_by_tg(
        &self,
        tg_chat_id: i64,
        tg_topic_id: Option<i64>,
    ) -> Result<Option<Binding>>;
    async fn delete_binding(&self, wxid: &str) -> Result<bool>;
    async fn list_bindings(&self) -> Result<Vec<Binding>>;

    /// Imports any existing `v6` bindings (`bind_group`, `chat_topic`, `official_account_topic`)
    /// into `bindings` without overwriting newer entries (safe & idempotent on live v6 DBs).
    async fn sync_legacy_v6_bindings(&self) -> Result<V6ImportSummary> {
        let mode = self
            .get_v6_bot_config()
            .await?
            .map(|c| c.forum_topics_mode)
            .unwrap_or_else(|| "off".into());
        self.import_v6_for_mode(&mode).await
    }
    async fn import_v6_for_mode(&self, mode: &str) -> Result<V6ImportSummary>;
    /// PostgreSQL: an advisory lock attached to a single, non-pooled connection.
    /// SQLite consumers use the application file guard instead.
    async fn claim_consumer(&self, _owner: &str, _ttl_seconds: i64) -> Result<bool> {
        bail!("SQLite requires the file guard")
    }
    async fn release_consumer(&self, _owner: &str) -> Result<()> {
        bail!("SQLite requires the file guard")
    }
    async fn protected_group_ids(&self) -> Result<Vec<i64>>;
    /// Returns only managed Forum supergroup chat IDs (used by auto-archive so standalone chats
    /// migrated from `v6` remain eligible for 7-day auto-archiving).
    async fn managed_forum_ids(&self) -> Result<Vec<i64>>;
    async fn save_legacy_media(
        &self,
        id: &str,
        name: &str,
        kind: &str,
        mime: &str,
        size: i64,
        digest: &str,
    ) -> Result<()>;
    async fn get_legacy_media(&self, id: &str) -> Result<Option<serde_json::Value>>;
    async fn get_official_menu(&self, wxid: &str) -> Result<Option<String>> {
        self.get_app_setting(&format!("official-menu:{wxid}")).await
    }
    async fn legacy_moments(&self, scope: &str, target: &str) -> Result<Option<serde_json::Value>>;
    async fn legacy_moments_targets(&self, scope: &str) -> Result<Vec<String>>;
    async fn inbox_next(&self, wxid: &str, after_id: i64, limit: i64) -> Result<Vec<InboxMessage>>;
    async fn list_tracked_after(&self, id: i64, limit: i64) -> Result<Vec<InboxMessage>>;
    async fn list_recent_inbox_stickers(&self, _limit: i64) -> Result<Vec<InboxMessage>> {
        Ok(Vec::new())
    }

    /// Discovers the previously logged-in WeChat `wxid` from legacy `v6` `inbox` / `outbox`
    /// tables so switching from Node `v6` to Rust attaches with zero QR re-scan.
    async fn discover_legacy_v6_wxid(&self) -> Result<Option<String>>;

    /// Reads/writes the `v6` `configuration` row directly.
    async fn get_v6_bot_config(&self) -> Result<Option<BotRuntimeConfig>>;
    async fn save_v6_bot_config(&self, cfg: &BotRuntimeConfig) -> Result<()>;

    async fn save_message_link(&self, link: &MessageLink) -> Result<()>;
    async fn find_link_by_wx_msg_id(&self, wx_msg_id: &str) -> Result<Option<MessageLink>>;
    async fn find_link_by_tg(
        &self,
        tg_chat_id: i64,
        tg_message_id: i64,
    ) -> Result<Option<MessageLink>>;
    /// Finds a unique non-channel (`tg_chat_id > -1_000_000_000_000`) message link by
    /// Bot-side `tg_message_id` for Telegram `UpdateDeleteMessages` events that omit `chat_id`.
    /// Returns `Ok(None)` when missing or ambiguous across multiple chats.
    async fn find_unique_non_channel_link_by_tg_msg(
        &self,
        tg_message_id: i64,
    ) -> Result<Option<MessageLink>>;

    /// Inserts a new outbox entry unless `dedup_key` already exists; returns `Some(id)` if inserted.
    async fn enqueue_outbox(&self, item: &NewOutboxItem) -> Result<Option<i64>>;
    async fn enqueue_manual_outbox(
        &self,
        item: &NewOutboxItem,
        confirm_unknown: bool,
    ) -> Result<Option<i64>>;
    async fn cancel_pending_message(&self, wxid: &str, remote_id: &str) -> Result<bool>;
    async fn is_outbox_sending(&self, id: i64) -> Result<bool>;
    async fn mark_outbox_unknown(&self, id: i64, reason: &str) -> Result<()>;
    async fn search_inbox(
        &self,
        wxid: &str,
        query: &str,
        before: Option<i64>,
        limit: i64,
    ) -> Result<Vec<InboxMessage>>;
    async fn get_inbox_by_remote(
        &self,
        wxid: &str,
        remote_id: &str,
    ) -> Result<Option<InboxMessage>>;
    /// Quarantines interrupted sends on exclusive startup. Their delivery is unknown.
    async fn reset_inflight_outbox(&self) -> Result<u64>;
    /// Atomically claims due pending entries ready for delivery.
    async fn claim_due_outbox(&self, now_ts: i64, limit: i64) -> Result<Vec<OutboxItem>>;
    async fn mark_outbox_sent(&self, id: i64) -> Result<()>;
    async fn mark_outbox_retry(&self, id: i64, next_retry_at: i64, error: &str) -> Result<()>;
    async fn mark_outbox_failed(&self, id: i64, error: &str) -> Result<()>;
    /// Updates an in-flight outbox item's Telegram destination after dead-topic or binding recovery.
    async fn update_outbox_destination(
        &self,
        _id: i64,
        _tg_chat_id: i64,
        _tg_topic_id: Option<i64>,
    ) -> Result<()> {
        Ok(())
    }

    /// Reads shared `v6` `red_packets` table state by `(account, send_id)` when present.
    async fn get_v6_red_packet_state(
        &self,
        _account: &str,
        _send_id: &str,
    ) -> Result<Option<String>> {
        Ok(None)
    }

    /// Mirrors terminal/in-flight red-packet state back into `v6` `red_packets` table when present.
    #[allow(clippy::too_many_arguments)]
    async fn upsert_v6_red_packet_state(
        &self,
        _account: &str,
        _send_id: &str,
        _conversation: &str,
        _remote_id: &str,
        _owner: i64,
        _state: &str,
        _amount_fen: Option<i64>,
        _reason: Option<&str>,
    ) -> Result<()> {
        Ok(())
    }

    /// Loads serialized Telegram MTProto session JSON for `"user"` or `"bot"`.
    async fn load_mtproto_session(&self, role: &str) -> Result<Option<String>>;
    async fn save_mtproto_session(&self, role: &str, session_json: &str) -> Result<()>;
    async fn delete_mtproto_session(&self, role: &str) -> Result<()>;

    /// General persisted key-value config (e.g. `official_forum_chat_id`, `tg_updates_offset`).
    async fn get_kv(&self, key: &str) -> Result<Option<String>>;
    async fn set_kv(&self, key: &str, value: &str) -> Result<()>;
    async fn list_kv_prefix(&self, _prefix: &str) -> Result<Vec<(String, String)>> {
        Ok(Vec::new())
    }

    /// Resolves the Official Accounts Forum supergroup chat ID (from `public.official_account_forum`,
    /// `public.chat_forum`, or `kv["official_forum_chat_id"]`).
    async fn get_official_forum_chat_id(&self) -> Result<Option<i64>> {
        Ok(self
            .get_kv("official_forum_chat_id")
            .await?
            .and_then(|s| s.trim().parse::<i64>().ok())
            .filter(|&id| id != 0))
    }
    /// Persists the Official Accounts Forum supergroup chat ID to `kv` and `public.official_account_forum`.
    async fn save_official_forum_chat_id(&self, chat_id: i64) -> Result<()> {
        self.set_kv("official_forum_chat_id", &chat_id.to_string())
            .await
    }
    /// Atomically backfills `verify_flag` for EXISTING contact rows where `verify_flag IS NULL`.
    /// Never creates stub rows and never overwrites an explicit existing flag (including `0`).
    async fn backfill_contact_verify_flags(&self, _flags: &[(String, i32)]) -> Result<usize> {
        Ok(0)
    }
    /// Returns true if `wxid` is recorded in `public.official_account_topic`.
    async fn is_official_topic_wxid(&self, _wxid: &str) -> Result<bool> {
        Ok(false)
    }
    /// Mirrors a newly created official-account Forum topic into `public.official_account_topic` when present.
    async fn upsert_official_topic(
        &self,
        _wxid: &str,
        _chat_id: i64,
        _thread_id: i64,
        _name: &str,
    ) -> Result<()> {
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Telegram-independent WebUI / WeChat store APIs (compatible with `v6` schema)
    // -------------------------------------------------------------------------
    async fn list_inbox_conversations(
        &self,
        query: Option<&str>,
        limit: i64,
    ) -> Result<Vec<ConversationSummary>>;
    async fn list_inbox_messages(
        &self,
        wxid: &str,
        before_id: Option<i64>,
        limit: i64,
    ) -> Result<Vec<InboxMessage>>;
    async fn list_inbox_messages_after(
        &self,
        wxid: &str,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<InboxMessage>>;
    async fn find_inbox_id(&self, wxid: &str, remote: &str) -> Result<Option<i64>>;
    async fn get_inbox_message(&self, id: i64) -> Result<Option<InboxMessage>>;
    async fn insert_inbox_message(&self, msg: &InboxMessage) -> Result<i64>;

    async fn reserve_send(&self, request_id: &str, fingerprint: &str) -> Result<SendReservation>;
    /// Non-mutating lookup of an existing send reservation without claiming a fresh key.
    async fn peek_send_reservation(
        &self,
        _request_id: &str,
        _fingerprint: &str,
    ) -> Result<Option<SendReservation>> {
        Ok(None)
    }
    async fn complete_send(&self, request_id: &str, response: &str) -> Result<()>;
    /// Releases an unfinalized (`response IS NULL`) send reservation when an attempt is
    /// definitively rejected before delivery so the user can retry cleanly.
    async fn release_send(&self, _request_id: &str) -> Result<()> {
        Ok(())
    }
    async fn list_inbox_after(&self, id: i64, limit: i64) -> Result<Vec<InboxMessage>>;
    async fn latest_inbox_id(&self) -> Result<i64>;
    async fn find_inbox_by_request(&self, request_id: &str) -> Result<Option<InboxMessage>>;
    async fn prune_history(&self, before_ts: i64) -> Result<u64>;
    /// Prunes only completed delivery outbox rows older than `before_ts`, preserving
    /// `message_links`, WebUI `inbox` messages, and `media` (`v6` parity).
    async fn prune_outbox(&self, before_ts: i64) -> Result<u64> {
        self.prune_history(before_ts).await
    }
    /// Prunes `message_links` and finalized `send_reservations` older than `before_ts`
    /// (invoked only when `AUTO_DELETE_OLD_MESSAGES=true`).
    async fn prune_links_and_reservations(&self, _before_ts: i64) -> Result<u64> {
        Ok(0)
    }
    async fn referenced_attachment_ids(&self) -> Result<std::collections::HashSet<String>> {
        Ok(std::collections::HashSet::new())
    }

    async fn get_unsynced_counts(&self) -> Result<Vec<(String, i64)>>;

    async fn get_or_create_app_setting(&self, name: &str, value: &str) -> Result<String>;
    async fn get_app_setting(&self, name: &str) -> Result<Option<String>>;
    async fn set_app_setting(&self, name: &str, value: &str) -> Result<()>;
    async fn list_app_settings(&self) -> Result<Vec<(String, String)>>;

    async fn list_blacklist(&self) -> Result<Vec<BlacklistEntry>>;
    async fn upsert_blacklist(&self, entry: &BlacklistEntry) -> Result<()>;
    async fn delete_blacklist(&self, wxid: &str) -> Result<bool>;
}

/// Connects to either SQLite (`sqlite://...`) or PostgreSQL (`postgres://...`) and runs migrations.
pub async fn connect(database_url: &str) -> Result<Arc<dyn BridgeStore>> {
    let url = database_url.trim();
    if url.starts_with("sqlite:") {
        Ok(Arc::new(sqlite::SqliteStore::connect(url).await?))
    } else if url.starts_with("postgres://") || url.starts_with("postgresql://") {
        Ok(Arc::new(postgres::PostgresStore::connect(url).await?))
    } else {
        bail!("Unsupported DATABASE_URL scheme (expected sqlite: or postgres://): {url}");
    }
}

pub fn sqlite_path(database_url: &str) -> Result<std::path::PathBuf> {
    use std::str::FromStr;
    let opts = sqlx::sqlite::SqliteConnectOptions::from_str(database_url.trim())?;
    Ok(opts.get_filename().to_path_buf())
}

#[cfg(test)]
mod tests {
    #[test]
    fn sqlite_guard_uses_actual_filename() {
        assert_eq!(
            super::sqlite_path("sqlite://./storage/test%20db.db?mode=rwc").unwrap(),
            std::path::PathBuf::from("./storage/test db.db")
        );
    }
}

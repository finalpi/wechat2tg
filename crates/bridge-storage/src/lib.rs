pub mod postgres;
pub mod sqlite;

use anyhow::{Result, bail};
use async_trait::async_trait;
use bridge_core::{
    AccountSession, Binding, Contact, MessageLink, OutboxItem, Room, RoomMember,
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

#[async_trait]
pub trait BridgeStore: Send + Sync {
    async fn get_session(&self) -> Result<Option<AccountSession>>;
    async fn save_session(&self, session: &AccountSession) -> Result<()>;
    async fn clear_session(&self) -> Result<()>;

    async fn upsert_contact(&self, contact: &Contact) -> Result<()>;
    async fn get_contact(&self, wxid: &str) -> Result<Option<Contact>>;
    async fn list_contacts(&self, query: Option<&str>, limit: i64) -> Result<Vec<Contact>>;

    async fn upsert_room(&self, room: &Room) -> Result<()>;
    async fn get_room(&self, chatroom_id: &str) -> Result<Option<Room>>;
    async fn list_rooms(&self, query: Option<&str>, limit: i64) -> Result<Vec<Room>>;

    async fn upsert_room_members(&self, members: &[RoomMember]) -> Result<()>;
    async fn get_room_member(&self, chatroom_id: &str, wxid: &str) -> Result<Option<RoomMember>>;

    async fn upsert_binding(&self, binding: &Binding) -> Result<()>;
    async fn get_binding_by_wxid(&self, wxid: &str) -> Result<Option<Binding>>;
    async fn get_binding_by_tg(
        &self,
        tg_chat_id: i64,
        tg_topic_id: Option<i64>,
    ) -> Result<Option<Binding>>;
    async fn delete_binding(&self, wxid: &str) -> Result<bool>;
    async fn list_bindings(&self) -> Result<Vec<Binding>>;

    async fn save_message_link(&self, link: &MessageLink) -> Result<()>;
    async fn find_link_by_wx_msg_id(&self, wx_msg_id: &str) -> Result<Option<MessageLink>>;
    async fn find_link_by_tg(
        &self,
        tg_chat_id: i64,
        tg_message_id: i64,
    ) -> Result<Option<MessageLink>>;

    /// Inserts a new outbox entry unless `dedup_key` already exists; returns `Some(id)` if inserted.
    async fn enqueue_outbox(&self, item: &NewOutboxItem) -> Result<Option<i64>>;
    /// Resets stale `sending` entries back to `pending` on startup recovery.
    async fn reset_inflight_outbox(&self) -> Result<u64>;
    /// Atomically claims due pending entries ready for delivery.
    async fn claim_due_outbox(&self, now_ts: i64, limit: i64) -> Result<Vec<OutboxItem>>;
    async fn mark_outbox_sent(&self, id: i64) -> Result<()>;
    async fn mark_outbox_retry(&self, id: i64, next_retry_at: i64, error: &str) -> Result<()>;
    async fn mark_outbox_failed(&self, id: i64, error: &str) -> Result<()>;

    /// Loads serialized Telegram MTProto session JSON for `"user"` or `"bot"`.
    async fn load_mtproto_session(&self, role: &str) -> Result<Option<String>>;
    async fn save_mtproto_session(&self, role: &str, session_json: &str) -> Result<()>;
    async fn delete_mtproto_session(&self, role: &str) -> Result<()>;

    /// General persisted key-value config (e.g. `official_forum_chat_id`, `tg_updates_offset`).
    async fn get_kv(&self, key: &str) -> Result<Option<String>>;
    async fn set_kv(&self, key: &str, value: &str) -> Result<()>;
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

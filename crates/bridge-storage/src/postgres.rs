use crate::{BridgeStore, NewOutboxItem};
use anyhow::Result;
use async_trait::async_trait;
use bridge_core::{
    AccountSession, Binding, Contact, ContactKind, MessageLink, OutboxItem, OutboxStatus, Room,
    RoomMember,
};
use chrono::Utc;
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS account_session (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    wxid TEXT NOT NULL,
    nickname TEXT NOT NULL DEFAULT '',
    device_type TEXT NOT NULL DEFAULT 'ipad',
    device_id TEXT NOT NULL DEFAULT '',
    device_name TEXT NOT NULL DEFAULT '',
    updated_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS contacts (
    wxid TEXT PRIMARY KEY,
    nickname TEXT NOT NULL DEFAULT '',
    remark TEXT NOT NULL DEFAULT '',
    alias TEXT NOT NULL DEFAULT '',
    avatar_url TEXT NOT NULL DEFAULT '',
    verify_flag INTEGER,
    kind TEXT NOT NULL DEFAULT 'personal',
    updated_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS rooms (
    chatroom_id TEXT PRIMARY KEY,
    name TEXT NOT NULL DEFAULT '',
    remark TEXT NOT NULL DEFAULT '',
    avatar_url TEXT NOT NULL DEFAULT '',
    member_count INTEGER NOT NULL DEFAULT 0,
    updated_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS room_members (
    chatroom_id TEXT NOT NULL,
    wxid TEXT NOT NULL,
    nickname TEXT NOT NULL DEFAULT '',
    display_name TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (chatroom_id, wxid)
);

CREATE TABLE IF NOT EXISTS bindings (
    wxid TEXT PRIMARY KEY,
    tg_chat_id BIGINT NOT NULL,
    tg_topic_id BIGINT,
    title TEXT NOT NULL DEFAULT '',
    is_room BOOLEAN NOT NULL DEFAULT FALSE,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    forward_others BOOLEAN NOT NULL DEFAULT FALSE,
    avatar_hash TEXT NOT NULL DEFAULT '',
    updated_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_bindings_tg ON bindings (tg_chat_id, tg_topic_id);

CREATE TABLE IF NOT EXISTS message_links (
    wx_msg_id TEXT PRIMARY KEY,
    wx_conversation_id TEXT NOT NULL,
    wx_sender_id TEXT NOT NULL DEFAULT '',
    wx_client_msg_id BIGINT,
    tg_chat_id BIGINT NOT NULL,
    tg_topic_id BIGINT,
    tg_message_id BIGINT NOT NULL,
    created_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_message_links_tg ON message_links (tg_chat_id, tg_message_id);

CREATE TABLE IF NOT EXISTS tg_mtproto_sessions (
    role TEXT PRIMARY KEY,
    session_json TEXT NOT NULL,
    updated_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS app_kv (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS outbox (
    id BIGSERIAL PRIMARY KEY,
    dedup_key TEXT NOT NULL UNIQUE,
    wx_msg_id TEXT NOT NULL,
    wx_conversation_id TEXT NOT NULL,
    tg_chat_id BIGINT NOT NULL,
    tg_topic_id BIGINT,
    reply_to_tg_msg_id BIGINT,
    payload_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0,
    next_retry_at BIGINT NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_outbox_due ON outbox (status, next_retry_at, id);
"#;

pub struct PostgresStore {
    pool: PgPool,
}

impl PostgresStore {
    pub async fn connect(url: &str) -> Result<Self> {
        let pool = PgPoolOptions::new()
            .max_connections(10)
            .connect(url)
            .await?;
        for stmt in SCHEMA_SQL.split(';') {
            let trimmed = stmt.trim();
            if !trimmed.is_empty() {
                sqlx::query(trimmed).execute(&pool).await?;
            }
        }
        Ok(Self { pool })
    }
}

#[async_trait]
impl BridgeStore for PostgresStore {
    async fn get_session(&self) -> Result<Option<AccountSession>> {
        let row = sqlx::query(
            "SELECT wxid, nickname, device_type, device_id, device_name, updated_at FROM account_session WHERE id = 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| AccountSession {
            wxid: r.get("wxid"),
            nickname: r.get("nickname"),
            device_type: r.get("device_type"),
            device_id: r.get("device_id"),
            device_name: r.get("device_name"),
            updated_at: r.get("updated_at"),
        }))
    }

    async fn save_session(&self, session: &AccountSession) -> Result<()> {
        sqlx::query(
            "INSERT INTO account_session (id, wxid, nickname, device_type, device_id, device_name, updated_at)
             VALUES (1, $1, $2, $3, $4, $5, $6)
             ON CONFLICT (id) DO UPDATE SET
                wxid = EXCLUDED.wxid,
                nickname = EXCLUDED.nickname,
                device_type = EXCLUDED.device_type,
                device_id = CASE WHEN EXCLUDED.device_id <> '' THEN EXCLUDED.device_id ELSE account_session.device_id END,
                device_name = CASE WHEN EXCLUDED.device_name <> '' THEN EXCLUDED.device_name ELSE account_session.device_name END,
                updated_at = EXCLUDED.updated_at",
        )
        .bind(&session.wxid)
        .bind(&session.nickname)
        .bind(&session.device_type)
        .bind(&session.device_id)
        .bind(&session.device_name)
        .bind(session.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn clear_session(&self) -> Result<()> {
        sqlx::query("DELETE FROM account_session WHERE id = 1")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn upsert_contact(&self, c: &Contact) -> Result<()> {
        sqlx::query(
            "INSERT INTO contacts (wxid, nickname, remark, alias, avatar_url, verify_flag, kind, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (wxid) DO UPDATE SET
                nickname = CASE WHEN EXCLUDED.nickname <> '' THEN EXCLUDED.nickname ELSE contacts.nickname END,
                remark = CASE WHEN EXCLUDED.remark <> '' THEN EXCLUDED.remark ELSE contacts.remark END,
                alias = CASE WHEN EXCLUDED.alias <> '' THEN EXCLUDED.alias ELSE contacts.alias END,
                avatar_url = CASE WHEN EXCLUDED.avatar_url <> '' THEN EXCLUDED.avatar_url ELSE contacts.avatar_url END,
                verify_flag = COALESCE(EXCLUDED.verify_flag, contacts.verify_flag),
                kind = EXCLUDED.kind,
                updated_at = EXCLUDED.updated_at",
        )
        .bind(&c.wxid)
        .bind(&c.nickname)
        .bind(&c.remark)
        .bind(&c.alias)
        .bind(&c.avatar_url)
        .bind(c.verify_flag)
        .bind(c.kind.as_str())
        .bind(c.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_contact(&self, wxid: &str) -> Result<Option<Contact>> {
        let row = sqlx::query(
            "SELECT wxid, nickname, remark, alias, avatar_url, verify_flag, kind, updated_at FROM contacts WHERE wxid = $1",
        )
        .bind(wxid)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| Contact {
            wxid: r.get("wxid"),
            nickname: r.get("nickname"),
            remark: r.get("remark"),
            alias: r.get("alias"),
            avatar_url: r.get("avatar_url"),
            verify_flag: r.get("verify_flag"),
            kind: ContactKind::parse(r.get::<String, _>("kind").as_str()),
            updated_at: r.get("updated_at"),
        }))
    }

    async fn list_contacts(&self, query: Option<&str>, limit: i64) -> Result<Vec<Contact>> {
        let rows = if let Some(q) = query.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.trim());
            sqlx::query(
                "SELECT wxid, nickname, remark, alias, avatar_url, verify_flag, kind, updated_at
                 FROM contacts
                 WHERE wxid ILIKE $1 OR nickname ILIKE $1 OR remark ILIKE $1 OR alias ILIKE $1
                 ORDER BY updated_at DESC LIMIT $2",
            )
            .bind(&pat)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT wxid, nickname, remark, alias, avatar_url, verify_flag, kind, updated_at
                 FROM contacts ORDER BY updated_at DESC LIMIT $1",
            )
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        };
        Ok(rows
            .into_iter()
            .map(|r| Contact {
                wxid: r.get("wxid"),
                nickname: r.get("nickname"),
                remark: r.get("remark"),
                alias: r.get("alias"),
                avatar_url: r.get("avatar_url"),
                verify_flag: r.get("verify_flag"),
                kind: ContactKind::parse(r.get::<String, _>("kind").as_str()),
                updated_at: r.get("updated_at"),
            })
            .collect())
    }

    async fn upsert_room(&self, room: &Room) -> Result<()> {
        sqlx::query(
            "INSERT INTO rooms (chatroom_id, name, remark, avatar_url, member_count, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (chatroom_id) DO UPDATE SET
                name = CASE WHEN EXCLUDED.name <> '' THEN EXCLUDED.name ELSE rooms.name END,
                remark = CASE WHEN EXCLUDED.remark <> '' THEN EXCLUDED.remark ELSE rooms.remark END,
                avatar_url = CASE WHEN EXCLUDED.avatar_url <> '' THEN EXCLUDED.avatar_url ELSE rooms.avatar_url END,
                member_count = CASE WHEN EXCLUDED.member_count > 0 THEN EXCLUDED.member_count ELSE rooms.member_count END,
                updated_at = EXCLUDED.updated_at",
        )
        .bind(&room.chatroom_id)
        .bind(&room.name)
        .bind(&room.remark)
        .bind(&room.avatar_url)
        .bind(room.member_count)
        .bind(room.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_room(&self, chatroom_id: &str) -> Result<Option<Room>> {
        let row = sqlx::query(
            "SELECT chatroom_id, name, remark, avatar_url, member_count, updated_at FROM rooms WHERE chatroom_id = $1",
        )
        .bind(chatroom_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| Room {
            chatroom_id: r.get("chatroom_id"),
            name: r.get("name"),
            remark: r.get("remark"),
            avatar_url: r.get("avatar_url"),
            member_count: r.get("member_count"),
            updated_at: r.get("updated_at"),
        }))
    }

    async fn list_rooms(&self, query: Option<&str>, limit: i64) -> Result<Vec<Room>> {
        let rows = if let Some(q) = query.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.trim());
            sqlx::query(
                "SELECT chatroom_id, name, remark, avatar_url, member_count, updated_at
                 FROM rooms WHERE chatroom_id ILIKE $1 OR name ILIKE $1 OR remark ILIKE $1
                 ORDER BY updated_at DESC LIMIT $2",
            )
            .bind(&pat)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT chatroom_id, name, remark, avatar_url, member_count, updated_at
                 FROM rooms ORDER BY updated_at DESC LIMIT $1",
            )
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        };
        Ok(rows
            .into_iter()
            .map(|r| Room {
                chatroom_id: r.get("chatroom_id"),
                name: r.get("name"),
                remark: r.get("remark"),
                avatar_url: r.get("avatar_url"),
                member_count: r.get("member_count"),
                updated_at: r.get("updated_at"),
            })
            .collect())
    }

    async fn upsert_room_members(&self, members: &[RoomMember]) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        for m in members {
            sqlx::query(
                "INSERT INTO room_members (chatroom_id, wxid, nickname, display_name)
                 VALUES ($1, $2, $3, $4)
                 ON CONFLICT (chatroom_id, wxid) DO UPDATE SET
                    nickname = EXCLUDED.nickname,
                    display_name = EXCLUDED.display_name",
            )
            .bind(&m.chatroom_id)
            .bind(&m.wxid)
            .bind(&m.nickname)
            .bind(&m.display_name)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn get_room_member(&self, chatroom_id: &str, wxid: &str) -> Result<Option<RoomMember>> {
        let row = sqlx::query(
            "SELECT chatroom_id, wxid, nickname, display_name FROM room_members WHERE chatroom_id = $1 AND wxid = $2",
        )
        .bind(chatroom_id)
        .bind(wxid)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| RoomMember {
            chatroom_id: r.get("chatroom_id"),
            wxid: r.get("wxid"),
            nickname: r.get("nickname"),
            display_name: r.get("display_name"),
        }))
    }

    async fn upsert_binding(&self, b: &Binding) -> Result<()> {
        sqlx::query(
            "INSERT INTO bindings (wxid, tg_chat_id, tg_topic_id, title, is_room, enabled, forward_others, avatar_hash, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (wxid) DO UPDATE SET
                tg_chat_id = EXCLUDED.tg_chat_id,
                tg_topic_id = EXCLUDED.tg_topic_id,
                title = EXCLUDED.title,
                is_room = EXCLUDED.is_room,
                enabled = EXCLUDED.enabled,
                forward_others = EXCLUDED.forward_others,
                avatar_hash = CASE WHEN EXCLUDED.avatar_hash <> '' THEN EXCLUDED.avatar_hash ELSE bindings.avatar_hash END,
                updated_at = EXCLUDED.updated_at",
        )
        .bind(&b.wxid)
        .bind(b.tg_chat_id)
        .bind(b.tg_topic_id)
        .bind(&b.title)
        .bind(b.is_room)
        .bind(b.enabled)
        .bind(b.forward_others)
        .bind(&b.avatar_hash)
        .bind(b.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_binding_by_wxid(&self, wxid: &str) -> Result<Option<Binding>> {
        let row = sqlx::query(
            "SELECT wxid, tg_chat_id, tg_topic_id, title, is_room, enabled, forward_others, avatar_hash, updated_at FROM bindings WHERE wxid = $1",
        )
        .bind(wxid)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(map_binding))
    }

    async fn get_binding_by_tg(
        &self,
        tg_chat_id: i64,
        tg_topic_id: Option<i64>,
    ) -> Result<Option<Binding>> {
        let row = match tg_topic_id {
            Some(tid) => {
                sqlx::query(
                    "SELECT wxid, tg_chat_id, tg_topic_id, title, is_room, enabled, forward_others, avatar_hash, updated_at
                     FROM bindings WHERE tg_chat_id = $1 AND tg_topic_id = $2",
                )
                .bind(tg_chat_id)
                .bind(tid)
                .fetch_optional(&self.pool)
                .await?
            }
            None => {
                sqlx::query(
                    "SELECT wxid, tg_chat_id, tg_topic_id, title, is_room, enabled, forward_others, avatar_hash, updated_at
                     FROM bindings WHERE tg_chat_id = $1 AND tg_topic_id IS NULL",
                )
                .bind(tg_chat_id)
                .fetch_optional(&self.pool)
                .await?
            }
        };
        Ok(row.map(map_binding))
    }

    async fn delete_binding(&self, wxid: &str) -> Result<bool> {
        let res = sqlx::query("DELETE FROM bindings WHERE wxid = $1")
            .bind(wxid)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_bindings(&self) -> Result<Vec<Binding>> {
        let rows = sqlx::query(
            "SELECT wxid, tg_chat_id, tg_topic_id, title, is_room, enabled, forward_others, avatar_hash, updated_at
             FROM bindings ORDER BY updated_at DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(map_binding).collect())
    }

    async fn save_message_link(&self, link: &MessageLink) -> Result<()> {
        sqlx::query(
            "INSERT INTO message_links (wx_msg_id, wx_conversation_id, wx_sender_id, wx_client_msg_id, tg_chat_id, tg_topic_id, tg_message_id, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (wx_msg_id) DO UPDATE SET
                wx_sender_id = CASE WHEN EXCLUDED.wx_sender_id <> '' THEN EXCLUDED.wx_sender_id ELSE message_links.wx_sender_id END,
                wx_client_msg_id = COALESCE(EXCLUDED.wx_client_msg_id, message_links.wx_client_msg_id),
                tg_chat_id = EXCLUDED.tg_chat_id,
                tg_topic_id = EXCLUDED.tg_topic_id,
                tg_message_id = EXCLUDED.tg_message_id",
        )
        .bind(&link.wx_msg_id)
        .bind(&link.wx_conversation_id)
        .bind(&link.wx_sender_id)
        .bind(link.wx_client_msg_id)
        .bind(link.tg_chat_id)
        .bind(link.tg_topic_id)
        .bind(link.tg_message_id)
        .bind(link.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn find_link_by_wx_msg_id(&self, wx_msg_id: &str) -> Result<Option<MessageLink>> {
        let row = sqlx::query(
            "SELECT wx_msg_id, wx_conversation_id, wx_sender_id, wx_client_msg_id, tg_chat_id, tg_topic_id, tg_message_id, created_at
             FROM message_links WHERE wx_msg_id = $1",
        )
        .bind(wx_msg_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(map_link))
    }

    async fn find_link_by_tg(
        &self,
        tg_chat_id: i64,
        tg_message_id: i64,
    ) -> Result<Option<MessageLink>> {
        let row = sqlx::query(
            "SELECT wx_msg_id, wx_conversation_id, wx_sender_id, wx_client_msg_id, tg_chat_id, tg_topic_id, tg_message_id, created_at
             FROM message_links WHERE tg_chat_id = $1 AND tg_message_id = $2 LIMIT 1",
        )
        .bind(tg_chat_id)
        .bind(tg_message_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(map_link))
    }

    async fn enqueue_outbox(&self, item: &NewOutboxItem) -> Result<Option<i64>> {
        let now = Utc::now().timestamp();
        let row = sqlx::query(
            "INSERT INTO outbox
             (dedup_key, wx_msg_id, wx_conversation_id, tg_chat_id, tg_topic_id, reply_to_tg_msg_id, payload_json, status, attempts, next_retry_at, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, 'pending', 0, 0, $8, $8)
             ON CONFLICT (dedup_key) DO NOTHING
             RETURNING id",
        )
        .bind(&item.dedup_key)
        .bind(&item.wx_msg_id)
        .bind(&item.wx_conversation_id)
        .bind(item.tg_chat_id)
        .bind(item.tg_topic_id)
        .bind(item.reply_to_tg_msg_id)
        .bind(&item.payload_json)
        .bind(now)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| r.get("id")))
    }

    async fn reset_inflight_outbox(&self) -> Result<u64> {
        let now = Utc::now().timestamp();
        let res = sqlx::query(
            "UPDATE outbox SET status = 'pending', updated_at = $1 WHERE status = 'sending'",
        )
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    async fn claim_due_outbox(&self, now_ts: i64, limit: i64) -> Result<Vec<OutboxItem>> {
        let mut tx = self.pool.begin().await?;
        let rows = sqlx::query(
            "SELECT id, dedup_key, wx_msg_id, wx_conversation_id, tg_chat_id, tg_topic_id, reply_to_tg_msg_id,
                    payload_json, status, attempts, next_retry_at, last_error, created_at, updated_at
             FROM outbox
             WHERE status = 'pending' AND next_retry_at <= $1
             ORDER BY id ASC LIMIT $2
             FOR UPDATE SKIP LOCKED",
        )
        .bind(now_ts)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;

        let mut items = Vec::with_capacity(rows.len());
        for r in rows {
            let mut item = map_outbox(r);
            sqlx::query(
                "UPDATE outbox SET status = 'sending', attempts = attempts + 1, updated_at = $1 WHERE id = $2",
            )
            .bind(now_ts)
            .bind(item.id)
            .execute(&mut *tx)
            .await?;
            item.status = OutboxStatus::Sending;
            item.attempts += 1;
            item.updated_at = now_ts;
            items.push(item);
        }
        tx.commit().await?;
        Ok(items)
    }

    async fn mark_outbox_sent(&self, id: i64) -> Result<()> {
        let now = Utc::now().timestamp();
        sqlx::query(
            "UPDATE outbox SET status = 'sent', last_error = NULL, updated_at = $1 WHERE id = $2",
        )
        .bind(now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn mark_outbox_retry(&self, id: i64, next_retry_at: i64, error: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        sqlx::query(
            "UPDATE outbox SET status = 'pending', next_retry_at = $1, last_error = $2, updated_at = $3 WHERE id = $4",
        )
        .bind(next_retry_at)
        .bind(error)
        .bind(now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn mark_outbox_failed(&self, id: i64, error: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        sqlx::query(
            "UPDATE outbox SET status = 'failed', last_error = $1, updated_at = $2 WHERE id = $3",
        )
        .bind(error)
        .bind(now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn load_mtproto_session(&self, role: &str) -> Result<Option<String>> {
        let row = sqlx::query("SELECT session_json FROM tg_mtproto_sessions WHERE role = $1")
            .bind(role)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| r.get("session_json")))
    }

    async fn save_mtproto_session(&self, role: &str, session_json: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        sqlx::query(
            "INSERT INTO tg_mtproto_sessions (role, session_json, updated_at)
             VALUES ($1, $2, $3)
             ON CONFLICT (role) DO UPDATE SET
                session_json = EXCLUDED.session_json,
                updated_at = EXCLUDED.updated_at",
        )
        .bind(role)
        .bind(session_json)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn delete_mtproto_session(&self, role: &str) -> Result<()> {
        sqlx::query("DELETE FROM tg_mtproto_sessions WHERE role = $1")
            .bind(role)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn get_kv(&self, key: &str) -> Result<Option<String>> {
        let row = sqlx::query("SELECT value FROM app_kv WHERE key = $1")
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| r.get("value")))
    }

    async fn set_kv(&self, key: &str, value: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        sqlx::query(
            "INSERT INTO app_kv (key, value, updated_at)
             VALUES ($1, $2, $3)
             ON CONFLICT (key) DO UPDATE SET
                value = EXCLUDED.value,
                updated_at = EXCLUDED.updated_at",
        )
        .bind(key)
        .bind(value)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn map_binding(r: sqlx::postgres::PgRow) -> Binding {
    Binding {
        wxid: r.get("wxid"),
        tg_chat_id: r.get("tg_chat_id"),
        tg_topic_id: r.get("tg_topic_id"),
        title: r.get("title"),
        is_room: r.get("is_room"),
        enabled: r.get("enabled"),
        forward_others: r.get("forward_others"),
        avatar_hash: r.get("avatar_hash"),
        updated_at: r.get("updated_at"),
    }
}

fn map_link(r: sqlx::postgres::PgRow) -> MessageLink {
    MessageLink {
        wx_msg_id: r.get("wx_msg_id"),
        wx_conversation_id: r.get("wx_conversation_id"),
        wx_sender_id: r.get("wx_sender_id"),
        wx_client_msg_id: r.get("wx_client_msg_id"),
        tg_chat_id: r.get("tg_chat_id"),
        tg_topic_id: r.get("tg_topic_id"),
        tg_message_id: r.get("tg_message_id"),
        created_at: r.get("created_at"),
    }
}

fn map_outbox(r: sqlx::postgres::PgRow) -> OutboxItem {
    OutboxItem {
        id: r.get("id"),
        dedup_key: r.get("dedup_key"),
        wx_msg_id: r.get("wx_msg_id"),
        wx_conversation_id: r.get("wx_conversation_id"),
        tg_chat_id: r.get("tg_chat_id"),
        tg_topic_id: r.get("tg_topic_id"),
        reply_to_tg_msg_id: r.get("reply_to_tg_msg_id"),
        payload_json: r.get("payload_json"),
        status: OutboxStatus::parse(r.get::<String, _>("status").as_str()),
        attempts: r.get("attempts"),
        next_retry_at: r.get("next_retry_at"),
        last_error: r.get("last_error"),
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
    }
}

use crate::{BridgeStore, NewOutboxItem};
use anyhow::Result;
use async_trait::async_trait;
use bridge_core::{
    AccountSession, Binding, Contact, ContactKind, MessageLink, OutboxItem, OutboxStatus, Room,
    RoomMember,
};
use chrono::Utc;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Row, SqlitePool};
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS account_session (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    wxid TEXT NOT NULL,
    nickname TEXT NOT NULL DEFAULT '',
    device_type TEXT NOT NULL DEFAULT 'ipad',
    device_id TEXT NOT NULL DEFAULT '',
    device_name TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS contacts (
    wxid TEXT PRIMARY KEY,
    nickname TEXT NOT NULL DEFAULT '',
    remark TEXT NOT NULL DEFAULT '',
    alias TEXT NOT NULL DEFAULT '',
    avatar_url TEXT NOT NULL DEFAULT '',
    verify_flag INTEGER,
    kind TEXT NOT NULL DEFAULT 'personal',
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS rooms (
    chatroom_id TEXT PRIMARY KEY,
    name TEXT NOT NULL DEFAULT '',
    remark TEXT NOT NULL DEFAULT '',
    avatar_url TEXT NOT NULL DEFAULT '',
    member_count INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL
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
    tg_chat_id INTEGER NOT NULL,
    tg_topic_id INTEGER,
    title TEXT NOT NULL DEFAULT '',
    is_room INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    forward_others INTEGER NOT NULL DEFAULT 0,
    avatar_hash TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_bindings_tg ON bindings (tg_chat_id, tg_topic_id);

CREATE TABLE IF NOT EXISTS message_links (
    wx_msg_id TEXT PRIMARY KEY,
    wx_conversation_id TEXT NOT NULL,
    wx_sender_id TEXT NOT NULL DEFAULT '',
    wx_client_msg_id INTEGER,
    tg_chat_id INTEGER NOT NULL,
    tg_topic_id INTEGER,
    tg_message_id INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_message_links_tg ON message_links (tg_chat_id, tg_message_id);

CREATE TABLE IF NOT EXISTS tg_mtproto_sessions (
    role TEXT PRIMARY KEY,
    session_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS app_kv (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    dedup_key TEXT NOT NULL UNIQUE,
    wx_msg_id TEXT NOT NULL,
    wx_conversation_id TEXT NOT NULL,
    tg_chat_id INTEGER NOT NULL,
    tg_topic_id INTEGER,
    reply_to_tg_msg_id INTEGER,
    payload_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0,
    next_retry_at INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_outbox_due ON outbox (status, next_retry_at, id);
"#;

pub struct SqliteStore {
    pool: SqlitePool,
}

impl SqliteStore {
    pub async fn connect(url: &str) -> Result<Self> {
        if let Some(path_part) = url
            .strip_prefix("sqlite://")
            .or_else(|| url.strip_prefix("sqlite:"))
        {
            let file_path = path_part.split('?').next().unwrap_or("");
            if !file_path.is_empty() && file_path != ":memory:"
                && let Some(parent) = Path::new(file_path).parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }
        }

        let opts = SqliteConnectOptions::from_str(url)?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(5))
            .pragma("cache_size", "-8000")
            .pragma("temp_store", "MEMORY");

        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(opts)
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
impl BridgeStore for SqliteStore {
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
             VALUES (1, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                wxid = excluded.wxid,
                nickname = excluded.nickname,
                device_type = excluded.device_type,
                device_id = CASE WHEN excluded.device_id <> '' THEN excluded.device_id ELSE account_session.device_id END,
                device_name = CASE WHEN excluded.device_name <> '' THEN excluded.device_name ELSE account_session.device_name END,
                updated_at = excluded.updated_at",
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
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(wxid) DO UPDATE SET
                nickname = CASE WHEN excluded.nickname != '' THEN excluded.nickname ELSE contacts.nickname END,
                remark = CASE WHEN excluded.remark != '' THEN excluded.remark ELSE contacts.remark END,
                alias = CASE WHEN excluded.alias != '' THEN excluded.alias ELSE contacts.alias END,
                avatar_url = CASE WHEN excluded.avatar_url != '' THEN excluded.avatar_url ELSE contacts.avatar_url END,
                verify_flag = COALESCE(excluded.verify_flag, contacts.verify_flag),
                kind = excluded.kind,
                updated_at = excluded.updated_at",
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
            "SELECT wxid, nickname, remark, alias, avatar_url, verify_flag, kind, updated_at FROM contacts WHERE wxid = ?",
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
                 WHERE wxid LIKE ? OR nickname LIKE ? OR remark LIKE ? OR alias LIKE ?
                 ORDER BY updated_at DESC LIMIT ?",
            )
            .bind(&pat)
            .bind(&pat)
            .bind(&pat)
            .bind(&pat)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT wxid, nickname, remark, alias, avatar_url, verify_flag, kind, updated_at
                 FROM contacts ORDER BY updated_at DESC LIMIT ?",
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
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(chatroom_id) DO UPDATE SET
                name = CASE WHEN excluded.name != '' THEN excluded.name ELSE rooms.name END,
                remark = CASE WHEN excluded.remark != '' THEN excluded.remark ELSE rooms.remark END,
                avatar_url = CASE WHEN excluded.avatar_url != '' THEN excluded.avatar_url ELSE rooms.avatar_url END,
                member_count = CASE WHEN excluded.member_count > 0 THEN excluded.member_count ELSE rooms.member_count END,
                updated_at = excluded.updated_at",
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
            "SELECT chatroom_id, name, remark, avatar_url, member_count, updated_at FROM rooms WHERE chatroom_id = ?",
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
                 FROM rooms WHERE chatroom_id LIKE ? OR name LIKE ? OR remark LIKE ?
                 ORDER BY updated_at DESC LIMIT ?",
            )
            .bind(&pat)
            .bind(&pat)
            .bind(&pat)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT chatroom_id, name, remark, avatar_url, member_count, updated_at
                 FROM rooms ORDER BY updated_at DESC LIMIT ?",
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
                 VALUES (?, ?, ?, ?)
                 ON CONFLICT(chatroom_id, wxid) DO UPDATE SET
                    nickname = excluded.nickname,
                    display_name = excluded.display_name",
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
            "SELECT chatroom_id, wxid, nickname, display_name FROM room_members WHERE chatroom_id = ? AND wxid = ?",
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
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(wxid) DO UPDATE SET
                tg_chat_id = excluded.tg_chat_id,
                tg_topic_id = excluded.tg_topic_id,
                title = excluded.title,
                is_room = excluded.is_room,
                enabled = excluded.enabled,
                forward_others = excluded.forward_others,
                avatar_hash = CASE WHEN excluded.avatar_hash <> '' THEN excluded.avatar_hash ELSE bindings.avatar_hash END,
                updated_at = excluded.updated_at",
        )
        .bind(&b.wxid)
        .bind(b.tg_chat_id)
        .bind(b.tg_topic_id)
        .bind(&b.title)
        .bind(i32::from(b.is_room))
        .bind(i32::from(b.enabled))
        .bind(i32::from(b.forward_others))
        .bind(&b.avatar_hash)
        .bind(b.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_binding_by_wxid(&self, wxid: &str) -> Result<Option<Binding>> {
        let row = sqlx::query(
            "SELECT wxid, tg_chat_id, tg_topic_id, title, is_room, enabled, forward_others, avatar_hash, updated_at FROM bindings WHERE wxid = ?",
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
                     FROM bindings WHERE tg_chat_id = ? AND tg_topic_id = ?",
                )
                .bind(tg_chat_id)
                .bind(tid)
                .fetch_optional(&self.pool)
                .await?
            }
            None => {
                sqlx::query(
                    "SELECT wxid, tg_chat_id, tg_topic_id, title, is_room, enabled, forward_others, avatar_hash, updated_at
                     FROM bindings WHERE tg_chat_id = ? AND tg_topic_id IS NULL",
                )
                .bind(tg_chat_id)
                .fetch_optional(&self.pool)
                .await?
            }
        };
        Ok(row.map(map_binding))
    }

    async fn delete_binding(&self, wxid: &str) -> Result<bool> {
        let res = sqlx::query("DELETE FROM bindings WHERE wxid = ?")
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
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(wx_msg_id) DO UPDATE SET
                wx_sender_id = CASE WHEN excluded.wx_sender_id <> '' THEN excluded.wx_sender_id ELSE message_links.wx_sender_id END,
                wx_client_msg_id = COALESCE(excluded.wx_client_msg_id, message_links.wx_client_msg_id),
                tg_chat_id = excluded.tg_chat_id,
                tg_topic_id = excluded.tg_topic_id,
                tg_message_id = excluded.tg_message_id",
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
             FROM message_links WHERE wx_msg_id = ?",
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
             FROM message_links WHERE tg_chat_id = ? AND tg_message_id = ? LIMIT 1",
        )
        .bind(tg_chat_id)
        .bind(tg_message_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(map_link))
    }

    async fn enqueue_outbox(&self, item: &NewOutboxItem) -> Result<Option<i64>> {
        let now = Utc::now().timestamp();
        let res = sqlx::query(
            "INSERT OR IGNORE INTO outbox
             (dedup_key, wx_msg_id, wx_conversation_id, tg_chat_id, tg_topic_id, reply_to_tg_msg_id, payload_json, status, attempts, next_retry_at, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, 'pending', 0, 0, ?, ?)",
        )
        .bind(&item.dedup_key)
        .bind(&item.wx_msg_id)
        .bind(&item.wx_conversation_id)
        .bind(item.tg_chat_id)
        .bind(item.tg_topic_id)
        .bind(item.reply_to_tg_msg_id)
        .bind(&item.payload_json)
        .bind(now)
        .bind(now)
        .execute(&self.pool)
        .await?;
        if res.rows_affected() == 0 {
            Ok(None)
        } else {
            Ok(Some(res.last_insert_rowid()))
        }
    }

    async fn reset_inflight_outbox(&self) -> Result<u64> {
        let now = Utc::now().timestamp();
        let res = sqlx::query(
            "UPDATE outbox SET status = 'pending', updated_at = ? WHERE status = 'sending'",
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
             WHERE status = 'pending' AND next_retry_at <= ?
             ORDER BY id ASC LIMIT ?",
        )
        .bind(now_ts)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;

        let mut items = Vec::with_capacity(rows.len());
        for r in rows {
            let mut item = map_outbox(r);
            sqlx::query(
                "UPDATE outbox SET status = 'sending', attempts = attempts + 1, updated_at = ? WHERE id = ?",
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
        sqlx::query("UPDATE outbox SET status = 'sent', last_error = NULL, updated_at = ? WHERE id = ?")
            .bind(now)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn mark_outbox_retry(&self, id: i64, next_retry_at: i64, error: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        sqlx::query(
            "UPDATE outbox SET status = 'pending', next_retry_at = ?, last_error = ?, updated_at = ? WHERE id = ?",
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
            "UPDATE outbox SET status = 'failed', last_error = ?, updated_at = ? WHERE id = ?",
        )
        .bind(error)
        .bind(now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn load_mtproto_session(&self, role: &str) -> Result<Option<String>> {
        let row = sqlx::query("SELECT session_json FROM tg_mtproto_sessions WHERE role = ?")
            .bind(role)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| r.get("session_json")))
    }

    async fn save_mtproto_session(&self, role: &str, session_json: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        sqlx::query(
            "INSERT INTO tg_mtproto_sessions (role, session_json, updated_at)
             VALUES (?, ?, ?)
             ON CONFLICT(role) DO UPDATE SET
                session_json = excluded.session_json,
                updated_at = excluded.updated_at",
        )
        .bind(role)
        .bind(session_json)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn delete_mtproto_session(&self, role: &str) -> Result<()> {
        sqlx::query("DELETE FROM tg_mtproto_sessions WHERE role = ?")
            .bind(role)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn get_kv(&self, key: &str) -> Result<Option<String>> {
        let row = sqlx::query("SELECT value FROM app_kv WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| r.get("value")))
    }

    async fn set_kv(&self, key: &str, value: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        sqlx::query(
            "INSERT INTO app_kv (key, value, updated_at)
             VALUES (?, ?, ?)
             ON CONFLICT(key) DO UPDATE SET
                value = excluded.value,
                updated_at = excluded.updated_at",
        )
        .bind(key)
        .bind(value)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn map_binding(r: sqlx::sqlite::SqliteRow) -> Binding {
    Binding {
        wxid: r.get("wxid"),
        tg_chat_id: r.get("tg_chat_id"),
        tg_topic_id: r.get("tg_topic_id"),
        title: r.get("title"),
        is_room: r.get::<i32, _>("is_room") != 0,
        enabled: r.get::<i32, _>("enabled") != 0,
        forward_others: r.get::<i32, _>("forward_others") != 0,
        avatar_hash: r.get("avatar_hash"),
        updated_at: r.get("updated_at"),
    }
}

fn map_link(r: sqlx::sqlite::SqliteRow) -> MessageLink {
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

fn map_outbox(r: sqlx::sqlite::SqliteRow) -> OutboxItem {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sqlite_store_roundtrip_bindings_links_and_outbox() -> Result<()> {
        let store = SqliteStore::connect("sqlite::memory:").await?;
        let now = Utc::now().timestamp();

        store
            .upsert_binding(&Binding {
                wxid: "room@chatroom".into(),
                tg_chat_id: -100123456,
                tg_topic_id: Some(42),
                title: "项目群".into(),
                is_room: true,
                enabled: true,
                forward_others: true,
                avatar_hash: "abc123".into(),
                updated_at: now,
            })
            .await?;

        let found = store.get_binding_by_tg(-100123456, Some(42)).await?.unwrap();
        assert_eq!(found.wxid, "room@chatroom");
        assert!(found.forward_others);

        store.save_mtproto_session("user", r#"{"home_dc":5}"#).await?;
        assert_eq!(
            store.load_mtproto_session("user").await?.as_deref(),
            Some(r#"{"home_dc":5}"#)
        );
        store.set_kv("official_forum_chat_id", "-100999888").await?;
        assert_eq!(
            store.get_kv("official_forum_chat_id").await?.as_deref(),
            Some("-100999888")
        );

        let new_item = NewOutboxItem {
            dedup_key: "wx:1001".into(),
            wx_msg_id: "1001".into(),
            wx_conversation_id: "room@chatroom".into(),
            tg_chat_id: -100123456,
            tg_topic_id: Some(42),
            reply_to_tg_msg_id: None,
            payload_json: r#"{"mode":"html_text","html":"hi"}"#.into(),
        };
        let id = store.enqueue_outbox(&new_item).await?.expect("first insert");
        assert!(store.enqueue_outbox(&new_item).await?.is_none(), "dedup must ignore duplicate");

        let claimed = store.claim_due_outbox(now, 10).await?;
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, id);
        assert_eq!(claimed[0].attempts, 1);

        store.mark_outbox_retry(id, now + 30, "429 retry").await?;
        assert!(store.claim_due_outbox(now + 10, 10).await?.is_empty());
        let retry_claimed = store.claim_due_outbox(now + 31, 10).await?;
        assert_eq!(retry_claimed.len(), 1);
        assert_eq!(retry_claimed[0].attempts, 2);

        store.mark_outbox_sent(id).await?;
        assert!(store.claim_due_outbox(now + 100, 10).await?.is_empty());
        Ok(())
    }
}

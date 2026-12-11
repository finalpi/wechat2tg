use crate::{BridgeStore, NewOutboxItem};
use anyhow::Result;
use async_trait::async_trait;
use bridge_core::{
    AccountSession, Binding, BlacklistEntry, BotRuntimeConfig, Contact, ContactKind,
    ConversationSummary, InboxMessage, MessageLink, OutboxItem, OutboxStatus, Room, RoomMember,
    V6ImportSummary,
};
use chrono::Utc;
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};

const SCHEMA_SQL: &str = r#"
CREATE SCHEMA IF NOT EXISTS wechat2tg_rs;

CREATE TABLE IF NOT EXISTS wechat2tg_rs.account_session (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    wxid TEXT NOT NULL,
    nickname TEXT NOT NULL DEFAULT '',
    device_type TEXT NOT NULL DEFAULT 'ipad',
    device_id TEXT NOT NULL DEFAULT '',
    device_name TEXT NOT NULL DEFAULT '',
    updated_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS wechat2tg_rs.contacts (
    wxid TEXT PRIMARY KEY,
    nickname TEXT NOT NULL DEFAULT '',
    remark TEXT NOT NULL DEFAULT '',
    alias TEXT NOT NULL DEFAULT '',
    avatar_url TEXT NOT NULL DEFAULT '',
    verify_flag INTEGER,
    kind TEXT NOT NULL DEFAULT 'personal',
    updated_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS wechat2tg_rs.rooms (
    chatroom_id TEXT PRIMARY KEY,
    name TEXT NOT NULL DEFAULT '',
    remark TEXT NOT NULL DEFAULT '',
    avatar_url TEXT NOT NULL DEFAULT '',
    member_count INTEGER NOT NULL DEFAULT 0,
    updated_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS wechat2tg_rs.room_members (
    chatroom_id TEXT NOT NULL,
    wxid TEXT NOT NULL,
    nickname TEXT NOT NULL DEFAULT '',
    display_name TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (chatroom_id, wxid)
);

CREATE TABLE IF NOT EXISTS wechat2tg_rs.bindings (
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
CREATE INDEX IF NOT EXISTS idx_bindings_tg ON wechat2tg_rs.bindings (tg_chat_id, tg_topic_id);

CREATE TABLE IF NOT EXISTS wechat2tg_rs.message_links (
    wx_msg_id TEXT PRIMARY KEY,
    wx_conversation_id TEXT NOT NULL,
    wx_sender_id TEXT NOT NULL DEFAULT '',
    wx_client_msg_id BIGINT,
    tg_chat_id BIGINT NOT NULL,
    tg_topic_id BIGINT,
    tg_message_id BIGINT NOT NULL,
    created_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_message_links_tg ON wechat2tg_rs.message_links (tg_chat_id, tg_message_id);

CREATE TABLE IF NOT EXISTS wechat2tg_rs.tg_mtproto_sessions (
    role TEXT PRIMARY KEY,
    session_json TEXT NOT NULL,
    updated_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS wechat2tg_rs.app_kv (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS wechat2tg_rs.rs_outbox (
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
CREATE INDEX IF NOT EXISTS idx_rs_outbox_due ON wechat2tg_rs.rs_outbox (status, next_retry_at, id);

CREATE TABLE IF NOT EXISTS app_settings (
    name TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS inbox (
    id BIGINT PRIMARY KEY,
    requestid TEXT,
    wxid TEXT NOT NULL,
    remoteid TEXT,
    senderid TEXT,
    sendername TEXT,
    body TEXT NOT NULL,
    direction TEXT NOT NULL,
    type TEXT,
    status TEXT NOT NULL,
    timestamp BIGINT NOT NULL,
    attachmentid TEXT,
    telegramstatus TEXT,
    source TEXT,
    details TEXT,
    telegramtracked INTEGER,
    bodyformat TEXT,
    hidden INTEGER DEFAULT 0,
    revokestatus TEXT,
    revokerequestid TEXT,
    revokedat BIGINT,
    revoketelegramstatus TEXT
);
CREATE INDEX IF NOT EXISTS idx_inbox_wxid_ts ON inbox (wxid, timestamp DESC, id DESC);

CREATE TABLE IF NOT EXISTS blacklist (
    id SERIAL PRIMARY KEY,
    "wxId" VARCHAR NOT NULL UNIQUE,
    name VARCHAR NOT NULL DEFAULT '',
    type INTEGER NOT NULL DEFAULT 0,
    note VARCHAR NOT NULL DEFAULT '',
    source VARCHAR NOT NULL DEFAULT 'manual',
    "createdAt" BIGINT NOT NULL DEFAULT 0,
    "updatedAt" BIGINT NOT NULL DEFAULT 0
);
"#;

pub struct PostgresStore {
    pool: PgPool,
}

impl PostgresStore {
    pub async fn connect(url: &str) -> Result<Self> {
        let max_conns: u32 = std::env::var("PG_MAX_CONNECTIONS")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(5)
            .clamp(1, 50);
        let pool = PgPoolOptions::new()
            .max_connections(max_conns)
            .idle_timeout(Some(std::time::Duration::from_secs(60)))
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

    async fn table_exists(&self, table: &str) -> Result<bool> {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                SELECT 1 FROM information_schema.tables
                WHERE table_schema = 'public' AND table_name = $1
            )",
        )
        .bind(table)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }
}

#[async_trait]
impl BridgeStore for PostgresStore {
    async fn get_session(&self) -> Result<Option<AccountSession>> {
        let row = sqlx::query(
            "SELECT wxid, nickname, device_type, device_id, device_name, updated_at FROM wechat2tg_rs.account_session WHERE id = 1",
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
            "INSERT INTO wechat2tg_rs.account_session (id, wxid, nickname, device_type, device_id, device_name, updated_at)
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
        sqlx::query("DELETE FROM wechat2tg_rs.account_session WHERE id = 1")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn upsert_contact(&self, c: &Contact) -> Result<()> {
        sqlx::query(
            "INSERT INTO wechat2tg_rs.contacts (wxid, nickname, remark, alias, avatar_url, verify_flag, kind, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (wxid) DO UPDATE SET
                nickname = CASE WHEN EXCLUDED.nickname <> '' THEN EXCLUDED.nickname ELSE contacts.nickname END,
                remark = CASE WHEN EXCLUDED.remark <> '' THEN EXCLUDED.remark ELSE contacts.remark END,
                alias = CASE WHEN EXCLUDED.alias <> '' THEN EXCLUDED.alias ELSE contacts.alias END,
                avatar_url = CASE WHEN EXCLUDED.avatar_url <> '' THEN EXCLUDED.avatar_url ELSE contacts.avatar_url END,
                verify_flag = COALESCE(EXCLUDED.verify_flag, contacts.verify_flag),
                kind = CASE
                    WHEN EXCLUDED.verify_flag IS NOT NULL OR EXCLUDED.kind IN ('enterprise', 'room') THEN EXCLUDED.kind
                    ELSE contacts.kind
                END,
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
            "SELECT wxid, nickname, remark, alias, avatar_url, verify_flag, kind, updated_at FROM wechat2tg_rs.contacts WHERE wxid = $1",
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
                 FROM wechat2tg_rs.contacts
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
                 FROM wechat2tg_rs.contacts ORDER BY updated_at DESC LIMIT $1",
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
            "INSERT INTO wechat2tg_rs.rooms (chatroom_id, name, remark, avatar_url, member_count, updated_at)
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
            "SELECT chatroom_id, name, remark, avatar_url, member_count, updated_at FROM wechat2tg_rs.rooms WHERE chatroom_id = $1",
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
                 FROM wechat2tg_rs.rooms WHERE chatroom_id ILIKE $1 OR name ILIKE $1 OR remark ILIKE $1
                 ORDER BY updated_at DESC LIMIT $2",
            )
            .bind(&pat)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT chatroom_id, name, remark, avatar_url, member_count, updated_at
                 FROM wechat2tg_rs.rooms ORDER BY updated_at DESC LIMIT $1",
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
                "INSERT INTO wechat2tg_rs.room_members (chatroom_id, wxid, nickname, display_name)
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
            "SELECT chatroom_id, wxid, nickname, display_name FROM wechat2tg_rs.room_members WHERE chatroom_id = $1 AND wxid = $2",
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

    async fn list_room_members(&self, chatroom_id: &str) -> Result<Vec<RoomMember>> {
        let rows = sqlx::query(
            "SELECT chatroom_id, wxid, nickname, display_name FROM wechat2tg_rs.room_members WHERE chatroom_id = $1 ORDER BY display_name, nickname, wxid",
        )
        .bind(chatroom_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| RoomMember {
                chatroom_id: r.get("chatroom_id"),
                wxid: r.get("wxid"),
                nickname: r.get("nickname"),
                display_name: r.get("display_name"),
            })
            .collect())
    }

    async fn upsert_binding(&self, b: &Binding) -> Result<()> {
        sqlx::query(
            "INSERT INTO wechat2tg_rs.bindings (wxid, tg_chat_id, tg_topic_id, title, is_room, enabled, forward_others, avatar_hash, updated_at)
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
            "SELECT wxid, tg_chat_id, tg_topic_id, title, is_room, enabled, forward_others, avatar_hash, updated_at FROM wechat2tg_rs.bindings WHERE wxid = $1",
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
                     FROM wechat2tg_rs.bindings WHERE tg_chat_id = $1 AND tg_topic_id = $2",
                )
                .bind(tg_chat_id)
                .bind(tid)
                .fetch_optional(&self.pool)
                .await?
            }
            None => {
                sqlx::query(
                    "SELECT wxid, tg_chat_id, tg_topic_id, title, is_room, enabled, forward_others, avatar_hash, updated_at
                     FROM wechat2tg_rs.bindings WHERE tg_chat_id = $1 AND tg_topic_id IS NULL",
                )
                .bind(tg_chat_id)
                .fetch_optional(&self.pool)
                .await?
            }
        };
        Ok(row.map(map_binding))
    }

    async fn delete_binding(&self, wxid: &str) -> Result<bool> {
        let res = sqlx::query("DELETE FROM wechat2tg_rs.bindings WHERE wxid = $1")
            .bind(wxid)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_bindings(&self) -> Result<Vec<Binding>> {
        let rows = sqlx::query(
            "SELECT wxid, tg_chat_id, tg_topic_id, title, is_room, enabled, forward_others, avatar_hash, updated_at
             FROM wechat2tg_rs.bindings ORDER BY updated_at DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(map_binding).collect())
    }

    async fn sync_legacy_v6_bindings(&self) -> Result<V6ImportSummary> {
        let now = Utc::now().timestamp();
        let mut summary = V6ImportSummary::default();

        if self.table_exists("bind_group").await? {
            let rows = sqlx::query(
                "SELECT \"wxId\", \"chatId\", name, alias, \"avatarHash\", type, \"isReceive\", \"isForwardOthers\"
                 FROM bind_group WHERE \"wxId\" IS NOT NULL AND \"wxId\" <> '' AND \"chatId\" <> 0",
            )
            .fetch_all(&self.pool)
            .await?;
            for r in rows {
                let wxid: String = r.get("wxId");
                let chat_id: i64 = r.get("chatId");
                let name: String = r.get("name");
                let alias: Option<String> = r.get("alias");
                let avatar_hash: Option<String> = r.get("avatarHash");
                let kind: i32 = r.get("type");
                let is_receive: bool = r.get("isReceive");
                let is_forward_others: bool = r.get("isForwardOthers");
                let title = alias
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(name);
                let is_room = wxid.ends_with("@chatroom") || kind == 1;
                let res = sqlx::query(
                    "INSERT INTO wechat2tg_rs.bindings (wxid, tg_chat_id, tg_topic_id, title, is_room, enabled, forward_others, avatar_hash, updated_at)
                     VALUES ($1, $2, NULL, $3, $4, $5, $6, $7, $8)
                     ON CONFLICT (wxid) DO NOTHING",
                )
                .bind(&wxid)
                .bind(chat_id)
                .bind(&title)
                .bind(is_room)
                .bind(is_receive)
                .bind(is_forward_others)
                .bind(avatar_hash.unwrap_or_default())
                .bind(now)
                .execute(&self.pool)
                .await?;
                if res.rows_affected() > 0 {
                    summary.bind_group_imported += 1;
                }
            }
        }

        if self.table_exists("chat_topic").await? {
            let rows = sqlx::query(
                "SELECT \"wxId\", \"chatId\", \"threadId\", name, alias, type, \"isReceive\", \"isForwardOthers\"
                 FROM chat_topic WHERE \"wxId\" IS NOT NULL AND \"wxId\" <> '' AND \"chatId\" <> 0 AND \"threadId\" IS NOT NULL",
            )
            .fetch_all(&self.pool)
            .await?;
            for r in rows {
                let wxid: String = r.get("wxId");
                let chat_id: i64 = r.get("chatId");
                let thread_id: Option<i32> = r.get("threadId");
                let name: String = r.get("name");
                let alias: Option<String> = r.get("alias");
                let kind: i32 = r.get("type");
                let is_receive: bool = r.get("isReceive");
                let is_forward_others: bool = r.get("isForwardOthers");
                let title = alias
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(name);
                let is_room = wxid.ends_with("@chatroom") || kind == 1;
                let res = sqlx::query(
                    "INSERT INTO wechat2tg_rs.bindings (wxid, tg_chat_id, tg_topic_id, title, is_room, enabled, forward_others, avatar_hash, updated_at)
                     VALUES ($1, $2, $3, $4, $5, $6, $7, '', $8)
                     ON CONFLICT (wxid) DO UPDATE SET
                       tg_chat_id = EXCLUDED.tg_chat_id,
                       tg_topic_id = EXCLUDED.tg_topic_id,
                       title = EXCLUDED.title,
                       enabled = EXCLUDED.enabled,
                       forward_others = EXCLUDED.forward_others,
                       updated_at = EXCLUDED.updated_at",
                )
                .bind(&wxid)
                .bind(chat_id)
                .bind(thread_id.map(i64::from))
                .bind(&title)
                .bind(is_room)
                .bind(is_receive)
                .bind(is_forward_others)
                .bind(now)
                .execute(&self.pool)
                .await?;
                if res.rows_affected() > 0 {
                    summary.chat_topic_imported += 1;
                }
            }
        }

        if self.table_exists("official_account_topic").await? {
            let rows = sqlx::query(
                "SELECT \"wxId\", \"chatId\", \"threadId\", name, \"isReceive\", \"isForwardOthers\"
                 FROM official_account_topic WHERE \"wxId\" IS NOT NULL AND \"wxId\" <> '' AND \"chatId\" <> 0 AND \"threadId\" IS NOT NULL",
            )
            .fetch_all(&self.pool)
            .await?;
            for r in rows {
                let wxid: String = r.get("wxId");
                let chat_id: i64 = r.get("chatId");
                let thread_id: Option<i32> = r.get("threadId");
                let name: String = r.get("name");
                let is_receive: bool = r.get("isReceive");
                let is_forward_others: bool = r.get("isForwardOthers");
                let res = sqlx::query(
                    "INSERT INTO wechat2tg_rs.bindings (wxid, tg_chat_id, tg_topic_id, title, is_room, enabled, forward_others, avatar_hash, updated_at)
                     VALUES ($1, $2, $3, $4, FALSE, $5, $6, '', $7)
                     ON CONFLICT (wxid) DO UPDATE SET
                       tg_chat_id = EXCLUDED.tg_chat_id,
                       tg_topic_id = EXCLUDED.tg_topic_id,
                       title = EXCLUDED.title,
                       enabled = EXCLUDED.enabled,
                       forward_others = EXCLUDED.forward_others,
                       updated_at = EXCLUDED.updated_at",
                )
                .bind(&wxid)
                .bind(chat_id)
                .bind(thread_id.map(i64::from))
                .bind(&name)
                .bind(is_receive)
                .bind(is_forward_others)
                .bind(now)
                .execute(&self.pool)
                .await?;
                if res.rows_affected() > 0 {
                    summary.official_topic_imported += 1;
                }
            }
        }

        Ok(summary)
    }

    async fn discover_legacy_v6_wxid(&self) -> Result<Option<String>> {
        if self.table_exists("inbox").await? {
            let row: Option<String> = sqlx::query_scalar(
                "SELECT senderid FROM public.inbox
                 WHERE direction = 'outgoing' AND senderid IS NOT NULL AND senderid <> ''
                 ORDER BY id DESC LIMIT 1",
            )
            .fetch_optional(&self.pool)
            .await?;
            if let Some(wxid) = row.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                return Ok(Some(wxid));
            }
        }
        if self.table_exists("outbox").await? {
            let row: Option<String> = sqlx::query_scalar(
                "SELECT account FROM public.outbox WHERE account IS NOT NULL AND account <> '' ORDER BY seq DESC LIMIT 1",
            )
            .fetch_optional(&self.pool)
            .await?;
            if let Some(acc) = row {
                let wxid = acc.rsplit(':').next().unwrap_or(&acc).trim();
                if !wxid.is_empty() {
                    return Ok(Some(wxid.to_string()));
                }
            }
        }
        Ok(None)
    }

    async fn get_v6_bot_config(&self) -> Result<Option<BotRuntimeConfig>> {
        if !self.table_exists("configuration").await? {
            return Ok(None);
        }
        let row = sqlx::query(
            "SELECT \"chatId\", \"botId\", compression, \"useFileHelper\", \"receivePublicAccount\",
                    \"emojiPicture\", \"selfMessage\", \"syncWechat\", \"deleteAvatarNotices\",
                    \"deleteTitleNotices\", \"autoTranscript\", \"onlyReceiveOfficialNotify\",
                    language, \"aiContextLimit\", \"botUiEmoji\", \"collapseConsecutiveSender\",
                    \"autoArchive\", \"forumTopicsMode\", \"onboardingCompleted\"
             FROM configuration ORDER BY id ASC LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| BotRuntimeConfig {
            chat_id: r.try_get("chatId").unwrap_or(0),
            bot_id: r.try_get("botId").unwrap_or(0),
            compression: r.try_get("compression").unwrap_or(false),
            use_file_helper: r.try_get("useFileHelper").unwrap_or(false),
            receive_public_account: r.try_get("receivePublicAccount").unwrap_or(false),
            emoji_picture: r.try_get("emojiPicture").unwrap_or(false),
            self_message: r.try_get("selfMessage").unwrap_or(true),
            sync_wechat: r.try_get("syncWechat").unwrap_or(true),
            delete_avatar_notices: r.try_get("deleteAvatarNotices").unwrap_or(false),
            delete_title_notices: r.try_get("deleteTitleNotices").unwrap_or(false),
            auto_transcript: r.try_get("autoTranscript").unwrap_or(false),
            only_receive_official_notify: r.try_get("onlyReceiveOfficialNotify").unwrap_or(false),
            language: r.try_get("language").unwrap_or_else(|_| "zh".into()),
            ai_context_limit: r.try_get("aiContextLimit").unwrap_or(20),
            bot_ui_emoji: r.try_get("botUiEmoji").unwrap_or(true),
            collapse_consecutive_sender: r.try_get("collapseConsecutiveSender").unwrap_or(true),
            auto_archive: r.try_get("autoArchive").unwrap_or(false),
            forum_topics_mode: r.try_get("forumTopicsMode").unwrap_or_else(|_| "off".into()),
            onboarding_completed: r.try_get("onboardingCompleted").unwrap_or(false),
        }))
    }

    async fn save_v6_bot_config(&self, cfg: &BotRuntimeConfig) -> Result<()> {
        if !self.table_exists("configuration").await? {
            sqlx::query(
                "CREATE TABLE IF NOT EXISTS configuration (
                    id SERIAL PRIMARY KEY,
                    \"chatId\" BIGINT NOT NULL DEFAULT 0,
                    \"botId\" BIGINT NOT NULL DEFAULT 0,
                    compression BOOLEAN NOT NULL DEFAULT FALSE,
                    \"useFileHelper\" BOOLEAN NOT NULL DEFAULT FALSE,
                    \"receivePublicAccount\" BOOLEAN NOT NULL DEFAULT FALSE,
                    \"emojiPicture\" BOOLEAN NOT NULL DEFAULT FALSE,
                    \"selfMessage\" BOOLEAN NOT NULL DEFAULT TRUE,
                    \"syncWechat\" BOOLEAN NOT NULL DEFAULT TRUE,
                    \"deleteAvatarNotices\" BOOLEAN NOT NULL DEFAULT FALSE,
                    \"deleteTitleNotices\" BOOLEAN NOT NULL DEFAULT FALSE,
                    \"autoTranscript\" BOOLEAN NOT NULL DEFAULT FALSE,
                    \"onlyReceiveOfficialNotify\" BOOLEAN NOT NULL DEFAULT FALSE,
                    language VARCHAR NOT NULL DEFAULT 'zh',
                    \"aiContextLimit\" INTEGER NOT NULL DEFAULT 20,
                    \"botUiEmoji\" BOOLEAN NOT NULL DEFAULT TRUE,
                    \"collapseConsecutiveSender\" BOOLEAN NOT NULL DEFAULT TRUE,
                    \"autoArchive\" BOOLEAN NOT NULL DEFAULT FALSE,
                    \"forumTopicsMode\" TEXT NOT NULL DEFAULT 'off',
                    \"onboardingCompleted\" BOOLEAN NOT NULL DEFAULT FALSE
                )",
            )
            .execute(&self.pool)
            .await?;
        }
        let existing_id: Option<i32> =
            sqlx::query_scalar("SELECT id FROM configuration ORDER BY id ASC LIMIT 1")
                .fetch_optional(&self.pool)
                .await?;
        if let Some(id) = existing_id {
            sqlx::query(
                "UPDATE configuration SET
                    \"chatId\" = $1, \"botId\" = $2, compression = $3, \"useFileHelper\" = $4,
                    \"receivePublicAccount\" = $5, \"emojiPicture\" = $6, \"selfMessage\" = $7,
                    \"syncWechat\" = $8, \"deleteAvatarNotices\" = $9, \"deleteTitleNotices\" = $10,
                    \"autoTranscript\" = $11, \"onlyReceiveOfficialNotify\" = $12, language = $13,
                    \"aiContextLimit\" = $14, \"botUiEmoji\" = $15, \"collapseConsecutiveSender\" = $16,
                    \"autoArchive\" = $17, \"forumTopicsMode\" = $18, \"onboardingCompleted\" = $19
                 WHERE id = $20",
            )
            .bind(cfg.chat_id)
            .bind(cfg.bot_id)
            .bind(cfg.compression)
            .bind(cfg.use_file_helper)
            .bind(cfg.receive_public_account)
            .bind(cfg.emoji_picture)
            .bind(cfg.self_message)
            .bind(cfg.sync_wechat)
            .bind(cfg.delete_avatar_notices)
            .bind(cfg.delete_title_notices)
            .bind(cfg.auto_transcript)
            .bind(cfg.only_receive_official_notify)
            .bind(&cfg.language)
            .bind(cfg.ai_context_limit)
            .bind(cfg.bot_ui_emoji)
            .bind(cfg.collapse_consecutive_sender)
            .bind(cfg.auto_archive)
            .bind(&cfg.forum_topics_mode)
            .bind(cfg.onboarding_completed)
            .bind(id)
            .execute(&self.pool)
            .await?;
        } else {
            sqlx::query(
                "INSERT INTO configuration (
                    \"chatId\", \"botId\", compression, \"useFileHelper\", \"receivePublicAccount\",
                    \"emojiPicture\", \"selfMessage\", \"syncWechat\", \"deleteAvatarNotices\",
                    \"deleteTitleNotices\", \"autoTranscript\", \"onlyReceiveOfficialNotify\",
                    language, \"aiContextLimit\", \"botUiEmoji\", \"collapseConsecutiveSender\",
                    \"autoArchive\", \"forumTopicsMode\", \"onboardingCompleted\"
                 ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)",
            )
            .bind(cfg.chat_id)
            .bind(cfg.bot_id)
            .bind(cfg.compression)
            .bind(cfg.use_file_helper)
            .bind(cfg.receive_public_account)
            .bind(cfg.emoji_picture)
            .bind(cfg.self_message)
            .bind(cfg.sync_wechat)
            .bind(cfg.delete_avatar_notices)
            .bind(cfg.delete_title_notices)
            .bind(cfg.auto_transcript)
            .bind(cfg.only_receive_official_notify)
            .bind(&cfg.language)
            .bind(cfg.ai_context_limit)
            .bind(cfg.bot_ui_emoji)
            .bind(cfg.collapse_consecutive_sender)
            .bind(cfg.auto_archive)
            .bind(&cfg.forum_topics_mode)
            .bind(cfg.onboarding_completed)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    async fn save_message_link(&self, link: &MessageLink) -> Result<()> {
        sqlx::query(
            "INSERT INTO wechat2tg_rs.message_links (wx_msg_id, wx_conversation_id, wx_sender_id, wx_client_msg_id, tg_chat_id, tg_topic_id, tg_message_id, created_at)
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
             FROM wechat2tg_rs.message_links WHERE wx_msg_id = $1",
        )
        .bind(wx_msg_id)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(r) = row {
            return Ok(Some(map_link(r)));
        }
        if self.table_exists("message").await? {
            let legacy = sqlx::query(
                "SELECT \"wxMsgId\", \"conversationWxId\", \"wxSenderId\", \"msgId\", \"chatId\", \"threadId\", \"tgBotMsgId\", \"createTime\"
                 FROM message WHERE \"wxMsgId\" = $1 AND \"tgBotMsgId\" IS NOT NULL ORDER BY id DESC LIMIT 1",
            )
            .bind(wx_msg_id)
            .fetch_optional(&self.pool)
            .await?;
            if let Some(r) = legacy {
                return Ok(Some(map_v6_message_link(r)));
            }
        }
        Ok(None)
    }

    async fn find_link_by_tg(
        &self,
        tg_chat_id: i64,
        tg_message_id: i64,
    ) -> Result<Option<MessageLink>> {
        let row = sqlx::query(
            "SELECT wx_msg_id, wx_conversation_id, wx_sender_id, wx_client_msg_id, tg_chat_id, tg_topic_id, tg_message_id, created_at
             FROM wechat2tg_rs.message_links WHERE tg_chat_id = $1 AND tg_message_id = $2 LIMIT 1",
        )
        .bind(tg_chat_id)
        .bind(tg_message_id)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(r) = row {
            return Ok(Some(map_link(r)));
        }
        if self.table_exists("message").await?
            && let Ok(tg_mid_i32) = i32::try_from(tg_message_id)
        {
            let legacy = sqlx::query(
                "SELECT \"wxMsgId\", \"conversationWxId\", \"wxSenderId\", \"msgId\", \"chatId\", \"threadId\", \"tgBotMsgId\", \"createTime\"
                 FROM message WHERE \"chatId\" = $1 AND \"tgBotMsgId\" = $2 ORDER BY id DESC LIMIT 1",
            )
            .bind(tg_chat_id)
            .bind(tg_mid_i32)
            .fetch_optional(&self.pool)
            .await?;
            if let Some(r) = legacy {
                return Ok(Some(map_v6_message_link(r)));
            }
        }
        Ok(None)
    }

    async fn enqueue_outbox(&self, item: &NewOutboxItem) -> Result<Option<i64>> {
        let now = Utc::now().timestamp();
        let row = sqlx::query(
            "INSERT INTO wechat2tg_rs.rs_outbox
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
            "UPDATE wechat2tg_rs.rs_outbox SET status = 'pending', updated_at = $1 WHERE status = 'sending'",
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
             FROM wechat2tg_rs.rs_outbox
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
                "UPDATE wechat2tg_rs.rs_outbox SET status = 'sending', attempts = attempts + 1, updated_at = $1 WHERE id = $2",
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
            "UPDATE wechat2tg_rs.rs_outbox SET status = 'sent', last_error = NULL, updated_at = $1 WHERE id = $2",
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
            "UPDATE wechat2tg_rs.rs_outbox SET status = 'pending', next_retry_at = $1, last_error = $2, updated_at = $3 WHERE id = $4",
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
            "UPDATE wechat2tg_rs.rs_outbox SET status = 'failed', last_error = $1, updated_at = $2 WHERE id = $3",
        )
        .bind(error)
        .bind(now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn load_mtproto_session(&self, role: &str) -> Result<Option<String>> {
        let row = sqlx::query("SELECT session_json FROM wechat2tg_rs.tg_mtproto_sessions WHERE role = $1")
            .bind(role)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| r.get("session_json")))
    }

    async fn save_mtproto_session(&self, role: &str, session_json: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        sqlx::query(
            "INSERT INTO wechat2tg_rs.tg_mtproto_sessions (role, session_json, updated_at)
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
        sqlx::query("DELETE FROM wechat2tg_rs.tg_mtproto_sessions WHERE role = $1")
            .bind(role)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn get_kv(&self, key: &str) -> Result<Option<String>> {
        let row = sqlx::query("SELECT value FROM wechat2tg_rs.app_kv WHERE key = $1")
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| r.get("value")))
    }

    async fn set_kv(&self, key: &str, value: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        sqlx::query(
            "INSERT INTO wechat2tg_rs.app_kv (key, value, updated_at)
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

    async fn get_official_forum_chat_id(&self) -> Result<Option<i64>> {
        if self.table_exists("official_account_forum").await?
            && let Some(cid) = sqlx::query_scalar::<_, i64>(
                "SELECT \"chatId\" FROM public.official_account_forum
                 WHERE \"chatId\" <> 0 ORDER BY id ASC LIMIT 1",
            )
            .fetch_optional(&self.pool)
            .await?
        {
            return Ok(Some(cid));
        }
        if self.table_exists("chat_forum").await?
            && let Some(cid) = sqlx::query_scalar::<_, i64>(
                "SELECT \"chatId\" FROM public.chat_forum
                 WHERE category IN ('official', 'unified') AND \"chatId\" <> 0 LIMIT 1",
            )
            .fetch_optional(&self.pool)
            .await?
        {
            return Ok(Some(cid));
        }
        Ok(self
            .get_kv("official_forum_chat_id")
            .await?
            .and_then(|s| s.trim().parse::<i64>().ok())
            .filter(|&id| id != 0))
    }

    async fn save_official_forum_chat_id(&self, chat_id: i64) -> Result<()> {
        self.set_kv("official_forum_chat_id", &chat_id.to_string())
            .await?;
        if self.table_exists("official_account_forum").await? {
            let existing: Option<i32> = sqlx::query_scalar(
                "SELECT id FROM public.official_account_forum ORDER BY id ASC LIMIT 1",
            )
            .fetch_optional(&self.pool)
            .await?;
            if let Some(id) = existing {
                let _ = sqlx::query(
                    "UPDATE public.official_account_forum SET \"chatId\" = $1, \"creationStatus\" = 'ready' WHERE id = $2",
                )
                .bind(chat_id)
                .bind(id)
                .execute(&self.pool)
                .await;
            } else {
                let _ = sqlx::query(
                    "INSERT INTO public.official_account_forum (\"chatId\", \"creationStatus\") VALUES ($1, 'ready')",
                )
                .bind(chat_id)
                .execute(&self.pool)
                .await;
            }
        }
        Ok(())
    }

    async fn backfill_contact_verify_flags(&self, flags: &[(String, i32)]) -> Result<usize> {
        if flags.is_empty() {
            return Ok(0);
        }
        let mut updated = 0usize;
        let mut tx = self.pool.begin().await?;
        for (wxid, flag) in flags {
            let res = sqlx::query(
                "UPDATE wechat2tg_rs.contacts
                 SET verify_flag = $2,
                     kind = CASE
                         WHEN wxid LIKE '%@openim' THEN 'enterprise'
                         WHEN wxid LIKE '%@chatroom' OR wxid LIKE '%@im.chatroom' THEN 'room'
                         WHEN ($2 & 8) <> 0 THEN 'official'
                         ELSE 'personal'
                     END
                 WHERE wxid = $1 AND verify_flag IS NULL",
            )
            .bind(wxid)
            .bind(*flag)
            .execute(&mut *tx)
            .await?;
            updated += res.rows_affected() as usize;
        }
        tx.commit().await?;
        Ok(updated)
    }

    async fn is_official_topic_wxid(&self, wxid: &str) -> Result<bool> {
        if !self.table_exists("official_account_topic").await? {
            return Ok(false);
        }
        let found: Option<i32> = sqlx::query_scalar(
            "SELECT 1 FROM public.official_account_topic WHERE \"wxId\" = $1 LIMIT 1",
        )
        .bind(wxid)
        .fetch_optional(&self.pool)
        .await?;
        Ok(found.is_some())
    }

    async fn upsert_official_topic(
        &self,
        wxid: &str,
        chat_id: i64,
        thread_id: i64,
        name: &str,
    ) -> Result<()> {
        if !self.table_exists("official_account_topic").await? {
            return Ok(());
        }
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT \"wxId\" FROM public.official_account_topic WHERE \"wxId\" = $1 LIMIT 1",
        )
        .bind(wxid)
        .fetch_optional(&self.pool)
        .await?;
        if existing.is_some() {
            let _ = sqlx::query(
                "UPDATE public.official_account_topic
                 SET \"chatId\" = $1, \"threadId\" = $2, name = $3, status = 'ready'
                 WHERE \"wxId\" = $4",
            )
            .bind(chat_id)
            .bind(thread_id as i32)
            .bind(name)
            .bind(wxid)
            .execute(&self.pool)
            .await;
        } else {
            let _ = sqlx::query(
                "INSERT INTO public.official_account_topic (\"wxId\", \"chatId\", \"threadId\", name, \"isReceive\", \"isForwardOthers\", status)
                 VALUES ($1, $2, $3, $4, TRUE, FALSE, 'ready')",
            )
            .bind(wxid)
            .bind(chat_id)
            .bind(thread_id as i32)
            .bind(name)
            .execute(&self.pool)
            .await;
        }
        Ok(())
    }

    async fn list_inbox_conversations(
        &self,
        query: Option<&str>,
        limit: i64,
    ) -> Result<Vec<ConversationSummary>> {
        let rows = if let Some(q) = query.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", escape_like(q.trim()));
            sqlx::query(
                "WITH ranked AS (
                    SELECT id, wxid, body, type, sendername, direction, timestamp,
                           ROW_NUMBER() OVER (PARTITION BY wxid ORDER BY timestamp DESC, id DESC) AS rn,
                           COUNT(*) OVER (PARTITION BY wxid) AS msg_count
                    FROM inbox
                    WHERE COALESCE(hidden, 0) = 0
                 )
                 SELECT id, wxid, body, type, sendername, direction, timestamp, msg_count
                 FROM ranked
                 WHERE rn = 1 AND (wxid ILIKE $1 ESCAPE '\\' OR body ILIKE $1 ESCAPE '\\' OR COALESCE(sendername, '') ILIKE $1 ESCAPE '\\')
                 ORDER BY timestamp DESC, id DESC
                 LIMIT $2",
            )
            .bind(&pat)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "WITH ranked AS (
                    SELECT id, wxid, body, type, sendername, direction, timestamp,
                           ROW_NUMBER() OVER (PARTITION BY wxid ORDER BY timestamp DESC, id DESC) AS rn,
                           COUNT(*) OVER (PARTITION BY wxid) AS msg_count
                    FROM inbox
                    WHERE COALESCE(hidden, 0) = 0
                 )
                 SELECT id, wxid, body, type, sendername, direction, timestamp, msg_count
                 FROM ranked
                 WHERE rn = 1
                 ORDER BY timestamp DESC, id DESC
                 LIMIT $1",
            )
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        };
        Ok(rows
            .into_iter()
            .map(|r| ConversationSummary {
                wxid: r.get("wxid"),
                last_message_id: r.get("id"),
                last_body: r.get("body"),
                last_type: r.get("type"),
                last_sender_name: r.get("sendername"),
                last_direction: r.get("direction"),
                last_timestamp: r.get("timestamp"),
                message_count: r.get("msg_count"),
            })
            .collect())
    }

    async fn list_inbox_messages(
        &self,
        wxid: &str,
        before_id: Option<i64>,
        limit: i64,
    ) -> Result<Vec<InboxMessage>> {
        let rows = if let Some(bid) = before_id {
            sqlx::query(
                "SELECT id, requestid, wxid, remoteid, senderid, sendername, body, direction, type,
                        status, timestamp, attachmentid, telegramstatus, source, details, bodyformat,
                        COALESCE(hidden, 0) AS hidden, revokestatus, revokedat
                 FROM inbox
                 WHERE wxid = $1 AND COALESCE(hidden, 0) = 0 AND id < $2
                 ORDER BY id DESC LIMIT $3",
            )
            .bind(wxid)
            .bind(bid)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT id, requestid, wxid, remoteid, senderid, sendername, body, direction, type,
                        status, timestamp, attachmentid, telegramstatus, source, details, bodyformat,
                        COALESCE(hidden, 0) AS hidden, revokestatus, revokedat
                 FROM inbox
                 WHERE wxid = $1 AND COALESCE(hidden, 0) = 0
                 ORDER BY id DESC LIMIT $2",
            )
            .bind(wxid)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        };
        let mut msgs: Vec<InboxMessage> = rows.into_iter().map(map_inbox).collect();
        msgs.reverse();
        Ok(msgs)
    }

    async fn get_inbox_message(&self, id: i64) -> Result<Option<InboxMessage>> {
        let row = sqlx::query(
            "SELECT id, requestid, wxid, remoteid, senderid, sendername, body, direction, type,
                    status, timestamp, attachmentid, telegramstatus, source, details, bodyformat,
                    COALESCE(hidden, 0) AS hidden, revokestatus, revokedat
             FROM inbox WHERE id = $1 LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(map_inbox))
    }

    async fn insert_inbox_message(&self, msg: &InboxMessage) -> Result<i64> {
        let id = if msg.id > 0 {
            msg.id
        } else {
            sqlx::query_scalar::<_, i64>("SELECT COALESCE(MAX(id), 0) + 1 FROM inbox")
                .fetch_one(&self.pool)
                .await?
        };
        sqlx::query(
            "INSERT INTO inbox (
                id, requestid, wxid, remoteid, senderid, sendername, body, direction, type, status,
                timestamp, attachmentid, telegramstatus, source, details, bodyformat, hidden,
                revokestatus, revokedat
             ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)
             ON CONFLICT (id) DO UPDATE SET
                status = EXCLUDED.status,
                attachmentid = COALESCE(EXCLUDED.attachmentid, inbox.attachmentid),
                details = COALESCE(EXCLUDED.details, inbox.details),
                telegramstatus = COALESCE(EXCLUDED.telegramstatus, inbox.telegramstatus),
                revokestatus = COALESCE(EXCLUDED.revokestatus, inbox.revokestatus),
                revokedat = COALESCE(EXCLUDED.revokedat, inbox.revokedat)",
        )
        .bind(id)
        .bind(&msg.request_id)
        .bind(&msg.wxid)
        .bind(&msg.remote_id)
        .bind(&msg.sender_id)
        .bind(&msg.sender_name)
        .bind(&msg.body)
        .bind(&msg.direction)
        .bind(&msg.msg_type)
        .bind(&msg.status)
        .bind(msg.timestamp)
        .bind(&msg.attachment_id)
        .bind(&msg.telegram_status)
        .bind(&msg.source)
        .bind(&msg.details)
        .bind(&msg.body_format)
        .bind(msg.hidden)
        .bind(&msg.revoke_status)
        .bind(msg.revoked_at)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn get_app_setting(&self, name: &str) -> Result<Option<String>> {
        let row = sqlx::query("SELECT value FROM app_settings WHERE name = $1")
            .bind(name)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| r.get("value")))
    }

    async fn set_app_setting(&self, name: &str, value: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO app_settings (name, value) VALUES ($1, $2)
             ON CONFLICT (name) DO UPDATE SET value = EXCLUDED.value",
        )
        .bind(name)
        .bind(value)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn list_app_settings(&self) -> Result<Vec<(String, String)>> {
        let rows = sqlx::query("SELECT name, value FROM app_settings ORDER BY name ASC")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|r| (r.get("name"), r.get("value")))
            .collect())
    }

    async fn list_blacklist(&self) -> Result<Vec<BlacklistEntry>> {
        let rows = sqlx::query(
            "SELECT \"wxId\", name, type, note, source, \"createdAt\", \"updatedAt\"
             FROM blacklist ORDER BY \"updatedAt\" DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| BlacklistEntry {
                wxid: r.get("wxId"),
                name: r.get("name"),
                kind: r.get("type"),
                note: r.get("note"),
                source: r.get("source"),
                created_at: r.get("createdAt"),
                updated_at: r.get("updatedAt"),
            })
            .collect())
    }

    async fn upsert_blacklist(&self, entry: &BlacklistEntry) -> Result<()> {
        sqlx::query(
            "INSERT INTO blacklist (\"wxId\", name, type, note, source, \"createdAt\", \"updatedAt\")
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (\"wxId\") DO UPDATE SET
                name = EXCLUDED.name,
                type = EXCLUDED.type,
                note = EXCLUDED.note,
                source = EXCLUDED.source,
                \"updatedAt\" = EXCLUDED.\"updatedAt\"",
        )
        .bind(&entry.wxid)
        .bind(&entry.name)
        .bind(entry.kind)
        .bind(&entry.note)
        .bind(&entry.source)
        .bind(entry.created_at)
        .bind(entry.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn delete_blacklist(&self, wxid: &str) -> Result<bool> {
        let res = sqlx::query("DELETE FROM blacklist WHERE \"wxId\" = $1")
            .bind(wxid)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }
}

fn escape_like(input: &str) -> String {
    input
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn map_v6_message_link(r: sqlx::postgres::PgRow) -> MessageLink {
    let wx_msg_id: String = r.get("wxMsgId");
    let conv: Option<String> = r.try_get("conversationWxId").ok().flatten();
    let sender: Option<String> = r.try_get("wxSenderId").ok().flatten();
    let client_msg_id: Option<i64> = r
        .try_get::<Option<String>, _>("msgId")
        .ok()
        .flatten()
        .and_then(|s| s.trim().parse::<i64>().ok());
    let tg_chat_id: i64 = r.get("chatId");
    let tg_topic_id: Option<i64> = r.try_get::<Option<i32>, _>("threadId").ok().flatten().map(i64::from);
    let tg_message_id: i64 = r.try_get::<Option<i32>, _>("tgBotMsgId").ok().flatten().unwrap_or(0) as i64;
    let created_at: i64 = r.try_get::<Option<i64>, _>("createTime").ok().flatten().unwrap_or(0);
    MessageLink {
        wx_msg_id,
        wx_conversation_id: conv.unwrap_or_default(),
        wx_sender_id: sender.unwrap_or_default(),
        wx_client_msg_id: client_msg_id,
        tg_chat_id,
        tg_topic_id,
        tg_message_id,
        created_at,
    }
}

fn map_inbox(r: sqlx::postgres::PgRow) -> InboxMessage {
    InboxMessage {
        id: r.get("id"),
        request_id: r.get("requestid"),
        wxid: r.get("wxid"),
        remote_id: r.get("remoteid"),
        sender_id: r.get("senderid"),
        sender_name: r.get("sendername"),
        body: r.get("body"),
        direction: r.get("direction"),
        msg_type: r.get("type"),
        status: r.get("status"),
        timestamp: r.get("timestamp"),
        attachment_id: r.get("attachmentid"),
        telegram_status: r.get("telegramstatus"),
        source: r.get("source"),
        details: r.get("details"),
        body_format: r.get("bodyformat"),
        hidden: r.get("hidden"),
        revoke_status: r.get("revokestatus"),
        revoked_at: r.get("revokedat"),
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

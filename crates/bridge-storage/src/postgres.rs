use crate::{BridgeStore, NewOutboxItem, SendReservation};

#[allow(clippy::duplicate_mod)]
#[path = "durable.rs"]
mod durable;
type DB = sqlx::Postgres;
type Store = PostgresStore;
const PREFIX: &str = "wechat2tg_rs.";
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
CREATE INDEX IF NOT EXISTS idx_message_links_tg_msg ON wechat2tg_rs.message_links (tg_message_id);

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
    lane TEXT NOT NULL DEFAULT 'message',
    status TEXT NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0,
    next_retry_at BIGINT NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_rs_pending_route ON wechat2tg_rs.rs_outbox(tg_chat_id,COALESCE(tg_topic_id,0),id)
 WHERE status IN ('pending','sending');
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
    telegramtracked INTEGER DEFAULT 0,
    bodyformat TEXT,
    hidden INTEGER DEFAULT 0,
    revokestatus TEXT DEFAULT 'none',
    revokerequestid TEXT,
    revokedat BIGINT,
    revoketelegramstatus TEXT
);
CREATE INDEX IF NOT EXISTS idx_inbox_wxid_ts ON inbox (wxid, timestamp DESC, id DESC);
CREATE INDEX IF NOT EXISTS inbox_conversation ON inbox (wxid, id);
CREATE INDEX IF NOT EXISTS inbox_chronology ON inbox (wxid, timestamp, id);
CREATE INDEX IF NOT EXISTS inbox_remote ON inbox (remoteid);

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
    consumer: tokio::sync::Mutex<Option<(String, sqlx::PgConnection)>>,
}

impl PostgresStore {
    async fn has_field(&self, table: &str, column: &str) -> Result<bool> {
        Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM information_schema.columns WHERE table_schema='public' AND table_name=$1 AND column_name=$2)").bind(table).bind(column).fetch_one(&self.pool).await?)
    }
    async fn has_standalone_flag(&self) -> Result<bool> {
        self.has_field("bind_group", "preferStandalone").await
    }

    async fn ensure_configuration_columns(&self) -> Result<()> {
        for (col, ddl) in [
            ("aiContextLimit", "INTEGER NOT NULL DEFAULT 20"),
            ("botUiEmoji", "BOOLEAN NOT NULL DEFAULT TRUE"),
            ("collapseConsecutiveSender", "BOOLEAN NOT NULL DEFAULT TRUE"),
            ("autoArchive", "BOOLEAN NOT NULL DEFAULT FALSE"),
            ("forumTopicsMode", "TEXT NOT NULL DEFAULT 'off'"),
            ("onboardingCompleted", "BOOLEAN NOT NULL DEFAULT FALSE"),
            ("deleteAvatarNotices", "BOOLEAN NOT NULL DEFAULT FALSE"),
            ("deleteTitleNotices", "BOOLEAN NOT NULL DEFAULT FALSE"),
            ("onlyReceiveOfficialNotify", "BOOLEAN NOT NULL DEFAULT FALSE"),
        ] {
            let _ = sqlx::query(&format!(
                "ALTER TABLE configuration ADD COLUMN IF NOT EXISTS \"{col}\" {ddl}"
            ))
            .execute(&self.pool)
            .await;
        }
        Ok(())
    }

    pub async fn connect(url: &str) -> Result<Self> {
        use std::str::FromStr;
        // Default 4 pooled sessions + 1 dedicated advisory-lock consumer session = 5 total,
        // fitting cleanly inside a standard `pool_size = 5` PgBouncer session pool without
        // triggering PgBouncer's 5s `reserve_pool_timeout`.
        let max_conns: u32 = std::env::var("PG_MAX_CONNECTIONS")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(4)
            .clamp(1, 50);
        let mut connect_opts = sqlx::postgres::PgConnectOptions::from_str(url)?;
        if let Some(cap) = std::env::var("PG_STATEMENT_CACHE_CAPACITY")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
        {
            connect_opts = connect_opts.statement_cache_capacity(cap);
        } else if std::env::var("PGBOUNCER_TRANSACTION_POOL")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        {
            connect_opts = connect_opts.statement_cache_capacity(0);
        }
        let pool = PgPoolOptions::new()
            .max_connections(max_conns)
            .idle_timeout(Some(std::time::Duration::from_secs(30)))
            .connect_with(connect_opts)
            .await?;
        for stmt in SCHEMA_SQL.split(';') {
            let trimmed = stmt.trim();
            if !trimmed.is_empty() {
                sqlx::query(trimmed).execute(&pool).await?;
            }
        }
        sqlx::query(
            "ALTER TABLE wechat2tg_rs.rs_outbox ADD COLUMN IF NOT EXISTS lane TEXT NOT NULL DEFAULT 'message'",
        )
        .execute(&pool)
        .await?;
        // Rust originally created inbox.id BIGINT without a default. Use the
        // v6 sequence when present and upgrade unnumbered legacy columns once.
        let mut tx = pool.begin().await?;
        sqlx::query("LOCK TABLE inbox IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await?;
        let mut sequence: Option<String> =
            sqlx::query_scalar("SELECT pg_get_serial_sequence('inbox', 'id')")
                .fetch_one(&mut *tx)
                .await?;
        if sequence.is_none() {
            // Use the exact `v6` BIGSERIAL sequence name `public.inbox_id_seq` so switching
            // from a fresh Rust Postgres database to Node `v6` (`FROM inbox_id_seq`) never crashes!
            sqlx::query(
                "CREATE SEQUENCE IF NOT EXISTS public.inbox_id_seq OWNED BY public.inbox.id",
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query("ALTER TABLE public.inbox ALTER COLUMN id SET DEFAULT nextval('public.inbox_id_seq')")
                .execute(&mut *tx).await?;
            sequence = Some("public.inbox_id_seq".into());
        } else if sequence.as_deref() == Some("public.rs_inbox_id_seq") {
            // Migrate legacy Rust-named sequence to `public.inbox_id_seq` for v6 switch safety.
            sqlx::query(
                "CREATE SEQUENCE IF NOT EXISTS public.inbox_id_seq OWNED BY public.inbox.id",
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query("ALTER TABLE public.inbox ALTER COLUMN id SET DEFAULT nextval('public.inbox_id_seq')")
                .execute(&mut *tx).await?;
            sequence = Some("public.inbox_id_seq".into());
        }
        // Never lower a shared sequence. Rows written with explicit ids by older
        // versions may be ahead of it.
        sqlx::query(
            "SELECT setval($1::text::regclass, high, true) FROM
            (SELECT MAX(id) AS high FROM inbox) m
            WHERE high > 0 AND high >= COALESCE(pg_sequence_last_value($1::text::regclass),0)",
        )
        .bind(sequence)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        durable::migrate(&pool).await?;
        let store = Self {
            pool,
            consumer: tokio::sync::Mutex::new(None),
        };
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS media(id TEXT PRIMARY KEY,name TEXT,kind TEXT,mime TEXT,size BIGINT,digest TEXT)",
        )
        .execute(&store.pool)
        .await?;
        sqlx::query("CREATE UNIQUE INDEX IF NOT EXISTS idx_media_legacy_id ON media(id)")
            .execute(&store.pool)
            .await?;
        if store.table_exists("moments_contacts").await? {
            sqlx::query(
                "CREATE INDEX IF NOT EXISTS idx_moments_contacts_scope_enabled ON moments_contacts(scope, enabled, target)",
            )
            .execute(&store.pool)
            .await?;
        }
        if store.table_exists("moments_posts").await? {
            sqlx::query(
                "CREATE INDEX IF NOT EXISTS idx_moments_posts_scope_target ON moments_posts(scope, target)",
            )
            .execute(&store.pool)
            .await?;
        }
        Ok(store)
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
    async fn claim_consumer(&self, owner: &str, _ttl_seconds: i64) -> Result<bool> {
        use sqlx::Connection;
        anyhow::ensure!(!owner.is_empty(), "missing consumer id");
        let mut guard = self.consumer.lock().await;
        if let Some((current, conn)) = guard.as_mut() {
            if current != owner {
                return Ok(false);
            }
            conn.ping().await?;
            return Ok(true);
        }
        let mut conn = sqlx::PgConnection::connect_with(&self.pool.connect_options()).await?;
        let held: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(7829571773306772)")
            .fetch_one(&mut conn)
            .await?;
        if held {
            *guard = Some((owner.to_owned(), conn));
        }
        Ok(held)
    }

    async fn release_consumer(&self, owner: &str) -> Result<()> {
        use sqlx::Connection;
        let mut guard = self.consumer.lock().await;
        if let Some((current, _)) = guard.as_ref() {
            anyhow::ensure!(current == owner, "consumer lock owned by another process");
        }
        if let Some((_, mut conn)) = guard.take() {
            sqlx::query("SELECT pg_advisory_unlock(7829571773306772)")
                .execute(&mut conn)
                .await?;
            conn.close().await?;
        }
        Ok(())
    }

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
                remark = CASE WHEN EXCLUDED.nickname <> '' OR EXCLUDED.remark <> '' THEN EXCLUDED.remark ELSE contacts.remark END,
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

    async fn set_contact_remark(&self, wxid: &str, remark: &str) -> Result<()> {
        sqlx::query(
            "UPDATE wechat2tg_rs.contacts SET remark = $1, updated_at = $2 WHERE wxid = $3",
        )
        .bind(remark)
        .bind(Utc::now().timestamp())
        .bind(wxid)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn set_room_remark(&self, chatroom_id: &str, remark: &str) -> Result<()> {
        sqlx::query(
            "UPDATE wechat2tg_rs.rooms SET remark = $1, updated_at = $2 WHERE chatroom_id = $3",
        )
        .bind(remark)
        .bind(Utc::now().timestamp())
        .bind(chatroom_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn upsert_contacts_batch(&self, contacts: &[Contact]) -> Result<()> {
        if contacts.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        for chunk in contacts.chunks(100) {
            let mut qb: sqlx::QueryBuilder<sqlx::Postgres> = sqlx::QueryBuilder::new(
                "INSERT INTO wechat2tg_rs.contacts (wxid, nickname, remark, alias, avatar_url, verify_flag, kind, updated_at) ",
            );
            qb.push_values(chunk, |mut b, c| {
                b.push_bind(&c.wxid)
                    .push_bind(&c.nickname)
                    .push_bind(&c.remark)
                    .push_bind(&c.alias)
                    .push_bind(&c.avatar_url)
                    .push_bind(c.verify_flag)
                    .push_bind(c.kind.as_str())
                    .push_bind(c.updated_at);
            });
            qb.push(
                " ON CONFLICT (wxid) DO UPDATE SET
                    nickname = CASE WHEN EXCLUDED.nickname <> '' THEN EXCLUDED.nickname ELSE contacts.nickname END,
                    remark = CASE WHEN EXCLUDED.nickname <> '' OR EXCLUDED.remark <> '' THEN EXCLUDED.remark ELSE contacts.remark END,
                    alias = CASE WHEN EXCLUDED.alias <> '' THEN EXCLUDED.alias ELSE contacts.alias END,
                    avatar_url = CASE WHEN EXCLUDED.avatar_url <> '' THEN EXCLUDED.avatar_url ELSE contacts.avatar_url END,
                    verify_flag = COALESCE(EXCLUDED.verify_flag, contacts.verify_flag),
                    kind = CASE
                        WHEN EXCLUDED.verify_flag IS NOT NULL OR EXCLUDED.kind IN ('enterprise', 'room') THEN EXCLUDED.kind
                        ELSE contacts.kind
                    END,
                    updated_at = EXCLUDED.updated_at",
            );
            qb.build().execute(&mut *tx).await?;
        }
        tx.commit().await?;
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
        let map_contact = |r: sqlx::postgres::PgRow| Contact {
            wxid: r.get("wxid"),
            nickname: r.get("nickname"),
            remark: r.get("remark"),
            alias: r.get("alias"),
            avatar_url: r.get("avatar_url"),
            verify_flag: r.get("verify_flag"),
            kind: ContactKind::parse(r.get::<String, _>("kind").as_str()),
            updated_at: r.get("updated_at"),
        };
        if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
            let pat = format!("%{}%", escape_like(q));
            let rows = sqlx::query(
                "SELECT wxid, nickname, remark, alias, avatar_url, verify_flag, kind, updated_at
                 FROM wechat2tg_rs.contacts
                 WHERE wxid ILIKE $1 ESCAPE '\\' OR nickname ILIKE $1 ESCAPE '\\'
                    OR remark ILIKE $1 ESCAPE '\\' OR alias ILIKE $1 ESCAPE '\\'
                 ORDER BY updated_at DESC LIMIT $2",
            )
            .bind(&pat)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
            let mut out: Vec<Contact> = rows.into_iter().map(map_contact).collect();
            if (out.len() as i64) < limit && q.bytes().all(|b| b.is_ascii_alphanumeric()) {
                let seen: std::collections::HashSet<String> =
                    out.iter().map(|c| c.wxid.clone()).collect();
                let all_rows = sqlx::query(
                    "SELECT wxid, nickname, remark, alias, avatar_url, verify_flag, kind, updated_at
                     FROM wechat2tg_rs.contacts ORDER BY updated_at DESC LIMIT 20000",
                )
                .fetch_all(&self.pool)
                .await?;
                for c in all_rows.into_iter().map(map_contact) {
                    if !seen.contains(&c.wxid)
                        && (bridge_core::matches_directory_query(&c.remark, q)
                            || bridge_core::matches_directory_query(&c.nickname, q))
                    {
                        out.push(c);
                        if (out.len() as i64) >= limit {
                            break;
                        }
                    }
                }
            }
            Ok(out)
        } else {
            let rows = sqlx::query(
                "SELECT wxid, nickname, remark, alias, avatar_url, verify_flag, kind, updated_at
                 FROM wechat2tg_rs.contacts ORDER BY updated_at DESC LIMIT $1",
            )
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
            Ok(rows.into_iter().map(map_contact).collect())
        }
    }

    async fn upsert_room(&self, room: &Room) -> Result<()> {
        sqlx::query(
            "INSERT INTO wechat2tg_rs.rooms (chatroom_id, name, remark, avatar_url, member_count, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (chatroom_id) DO UPDATE SET
                name = CASE WHEN EXCLUDED.name <> '' THEN EXCLUDED.name ELSE rooms.name END,
                remark = CASE WHEN EXCLUDED.name <> '' OR EXCLUDED.remark <> '' THEN EXCLUDED.remark ELSE rooms.remark END,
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

    async fn upsert_rooms_batch(&self, rooms: &[Room]) -> Result<()> {
        if rooms.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        for chunk in rooms.chunks(100) {
            let mut qb: sqlx::QueryBuilder<sqlx::Postgres> = sqlx::QueryBuilder::new(
                "INSERT INTO wechat2tg_rs.rooms (chatroom_id, name, remark, avatar_url, member_count, updated_at) ",
            );
            qb.push_values(chunk, |mut b, r| {
                b.push_bind(&r.chatroom_id)
                    .push_bind(&r.name)
                    .push_bind(&r.remark)
                    .push_bind(&r.avatar_url)
                    .push_bind(r.member_count)
                    .push_bind(r.updated_at);
            });
            qb.push(
                " ON CONFLICT (chatroom_id) DO UPDATE SET
                    name = CASE WHEN EXCLUDED.name <> '' THEN EXCLUDED.name ELSE rooms.name END,
                    remark = CASE WHEN EXCLUDED.name <> '' OR EXCLUDED.remark <> '' THEN EXCLUDED.remark ELSE rooms.remark END,
                    avatar_url = CASE WHEN EXCLUDED.avatar_url <> '' THEN EXCLUDED.avatar_url ELSE rooms.avatar_url END,
                    member_count = CASE WHEN EXCLUDED.member_count > 0 THEN EXCLUDED.member_count ELSE rooms.member_count END,
                    updated_at = EXCLUDED.updated_at",
            );
            qb.build().execute(&mut *tx).await?;
        }
        tx.commit().await?;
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
        let map_room = |r: sqlx::postgres::PgRow| Room {
            chatroom_id: r.get("chatroom_id"),
            name: r.get("name"),
            remark: r.get("remark"),
            avatar_url: r.get("avatar_url"),
            member_count: r.get("member_count"),
            updated_at: r.get("updated_at"),
        };
        if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
            let pat = format!("%{}%", escape_like(q));
            let rows = sqlx::query(
                "SELECT chatroom_id, name, remark, avatar_url, member_count, updated_at
                 FROM wechat2tg_rs.rooms
                 WHERE chatroom_id ILIKE $1 ESCAPE '\\' OR name ILIKE $1 ESCAPE '\\' OR remark ILIKE $1 ESCAPE '\\'
                 ORDER BY updated_at DESC LIMIT $2",
            )
            .bind(&pat)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
            let mut out: Vec<Room> = rows.into_iter().map(map_room).collect();
            if (out.len() as i64) < limit && q.bytes().all(|b| b.is_ascii_alphanumeric()) {
                let seen: std::collections::HashSet<String> =
                    out.iter().map(|r| r.chatroom_id.clone()).collect();
                let all_rows = sqlx::query(
                    "SELECT chatroom_id, name, remark, avatar_url, member_count, updated_at
                     FROM wechat2tg_rs.rooms ORDER BY updated_at DESC LIMIT 20000",
                )
                .fetch_all(&self.pool)
                .await?;
                for r in all_rows.into_iter().map(map_room) {
                    if !seen.contains(&r.chatroom_id)
                        && (bridge_core::matches_directory_query(&r.remark, q)
                            || bridge_core::matches_directory_query(&r.name, q))
                    {
                        out.push(r);
                        if (out.len() as i64) >= limit {
                            break;
                        }
                    }
                }
            }
            Ok(out)
        } else {
            let rows = sqlx::query(
                "SELECT chatroom_id, name, remark, avatar_url, member_count, updated_at
                 FROM wechat2tg_rs.rooms ORDER BY updated_at DESC LIMIT $1",
            )
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
            Ok(rows.into_iter().map(map_room).collect())
        }
    }

    async fn upsert_room_members(&self, members: &[RoomMember]) -> Result<()> {
        if members.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        for chunk in members.chunks(100) {
            let mut qb: sqlx::QueryBuilder<sqlx::Postgres> = sqlx::QueryBuilder::new(
                "INSERT INTO wechat2tg_rs.room_members (chatroom_id, wxid, nickname, display_name) ",
            );
            qb.push_values(chunk, |mut b, m| {
                b.push_bind(&m.chatroom_id)
                    .push_bind(&m.wxid)
                    .push_bind(&m.nickname)
                    .push_bind(&m.display_name);
            });
            qb.push(
                " ON CONFLICT (chatroom_id, wxid) DO UPDATE SET
                    nickname = EXCLUDED.nickname,
                    display_name = EXCLUDED.display_name",
            );
            qb.build().execute(&mut *tx).await?;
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
        durable::upsert_binding(&self.pool, b).await
    }

    async fn update_binding(&self, b: &Binding) -> Result<()> {
        durable::update_binding(&self.pool, b).await
    }

    async fn is_binding_retired(&self, wxid: &str) -> Result<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM wechat2tg_rs.retired_bindings WHERE wxid=$1)",
        )
        .bind(wxid)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn is_binding_conflict(&self, wxid: &str) -> Result<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM wechat2tg_rs.retired_bindings WHERE wxid=$1 AND reason IN ('ambiguous','legacy conflict'))",
        )
        .bind(wxid)
        .fetch_one(&self.pool)
        .await?)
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

    async fn delete_contact(&self, wxid: &str) -> Result<bool> {
        let res = sqlx::query("DELETE FROM wechat2tg_rs.contacts WHERE wxid = $1")
            .bind(wxid)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn delete_room(&self, chatroom_id: &str) -> Result<bool> {
        let _ = sqlx::query("DELETE FROM wechat2tg_rs.room_members WHERE chatroom_id = $1")
            .bind(chatroom_id)
            .execute(&self.pool)
            .await;
        let res = sqlx::query("DELETE FROM wechat2tg_rs.rooms WHERE chatroom_id = $1")
            .bind(chatroom_id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn delete_binding(&self, wxid: &str) -> Result<bool> {
        durable::delete_binding(&self.pool, wxid).await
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

    async fn import_v6_for_mode(&self, mode: &str) -> Result<V6ImportSummary> {
        durable::import(self, mode).await
    }
    async fn protected_group_ids(&self) -> Result<Vec<i64>> {
        durable::protected_group_ids(self).await
    }
    async fn managed_forum_ids(&self) -> Result<Vec<i64>> {
        durable::managed_forum_ids(self).await
    }
    async fn save_legacy_media(
        &self,
        id: &str,
        name: &str,
        kind: &str,
        mime: &str,
        size: i64,
        digest: &str,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO media(id,name,kind,mime,size,digest) VALUES ($1,$2,$3,$4,$5,$6)
             ON CONFLICT(id) DO UPDATE SET name=excluded.name,kind=excluded.kind,mime=excluded.mime,size=excluded.size,digest=excluded.digest",
        )
        .bind(id)
        .bind(name)
        .bind(kind)
        .bind(mime)
        .bind(size)
        .bind(digest)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
    async fn get_legacy_media(&self, id: &str) -> Result<Option<serde_json::Value>> {
        durable::legacy_media(self, id).await
    }
    async fn legacy_moments(&self, scope: &str, target: &str) -> Result<Option<serde_json::Value>> {
        durable::legacy_moments(self, scope, target).await
    }
    async fn legacy_moments_targets(&self, scope: &str) -> Result<Vec<String>> {
        if !self.table_exists("moments_contacts").await? {
            return Ok(vec![]);
        }
        Ok(sqlx::query_scalar(
            "SELECT target FROM moments_contacts WHERE scope=$1 AND enabled=1 ORDER BY target",
        )
        .bind(scope)
        .fetch_all(&self.pool)
        .await?)
    }
    async fn inbox_next(&self, wxid: &str, after_id: i64, limit: i64) -> Result<Vec<InboxMessage>> {
        let lim = limit.clamp(1, 1000);
        let cursor_ts: Option<i64> = sqlx::query_scalar(
            "SELECT CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END
             FROM inbox WHERE id = $1 LIMIT 1",
        )
        .bind(after_id)
        .fetch_optional(&self.pool)
        .await?;
        let rows = if let Some(ats) = cursor_ts {
            sqlx::query(
                "SELECT * FROM inbox
                 WHERE wxid = $1 AND COALESCE(hidden, 0) = 0
                   AND (
                       (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) > $2
                       OR (
                           (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) = $2
                           AND id > $3
                       )
                   )
                 ORDER BY (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) ASC, id ASC
                 LIMIT $4",
            )
            .bind(wxid)
            .bind(ats)
            .bind(after_id)
            .bind(lim)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT * FROM inbox
                 WHERE wxid = $1 AND id > $2 AND COALESCE(hidden, 0) = 0
                 ORDER BY (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) ASC, id ASC
                 LIMIT $3",
            )
            .bind(wxid)
            .bind(after_id)
            .bind(lim)
            .fetch_all(&self.pool)
            .await?
        };
        Ok(rows.into_iter().map(map_inbox).collect())
    }
    async fn list_tracked_after(&self, id: i64, limit: i64) -> Result<Vec<InboxMessage>> {
        let rows=sqlx::query("SELECT * FROM inbox WHERE id>$1 AND telegramtracked=1 AND direction='incoming' AND COALESCE(hidden,0)=0 ORDER BY id LIMIT $2")
            .bind(id).bind(limit.clamp(1,1000)).fetch_all(&self.pool).await?;
        Ok(rows.into_iter().map(map_inbox).collect())
    }
    async fn list_recent_inbox_stickers(&self, limit: i64) -> Result<Vec<InboxMessage>> {
        let rows = sqlx::query(
            "SELECT * FROM inbox WHERE type IN ('emoji', 'sticker') AND COALESCE(hidden,0)=0 ORDER BY id DESC LIMIT $1",
        )
        .bind(limit.clamp(1, 500))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(map_inbox).collect())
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
        self.ensure_configuration_columns().await?;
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
            compression: r.try_get("compression").unwrap_or(true),
            use_file_helper: r.try_get("useFileHelper").unwrap_or(true),
            receive_public_account: r.try_get("receivePublicAccount").unwrap_or(true),
            emoji_picture: r.try_get("emojiPicture").unwrap_or(false),
            self_message: r.try_get("selfMessage").unwrap_or(true),
            sync_wechat: r.try_get("syncWechat").unwrap_or(true),
            delete_avatar_notices: r.try_get("deleteAvatarNotices").unwrap_or(false),
            delete_title_notices: r.try_get("deleteTitleNotices").unwrap_or(false),
            auto_transcript: r.try_get("autoTranscript").unwrap_or(true),
            only_receive_official_notify: r.try_get("onlyReceiveOfficialNotify").unwrap_or(false),
            language: r.try_get("language").unwrap_or_else(|_| "zh-CN".into()),
            ai_context_limit: r.try_get("aiContextLimit").unwrap_or(20),
            bot_ui_emoji: r.try_get("botUiEmoji").unwrap_or(true),
            collapse_consecutive_sender: r.try_get("collapseConsecutiveSender").unwrap_or(true),
            auto_archive: r.try_get("autoArchive").unwrap_or(false),
            forum_topics_mode: r
                .try_get("forumTopicsMode")
                .unwrap_or_else(|_| "off".into()),
            onboarding_completed: r.try_get("onboardingCompleted").unwrap_or(false),
        }))
    }

    async fn save_v6_bot_config(&self, cfg: &BotRuntimeConfig) -> Result<()> {
        if !self.table_exists("configuration").await? {
            sqlx::query(
                "CREATE TABLE IF NOT EXISTS configuration (
                    id INTEGER PRIMARY KEY,
                    \"chatId\" BIGINT NOT NULL DEFAULT 0,
                    \"botId\" BIGINT NOT NULL DEFAULT 0,
                    compression BOOLEAN NOT NULL DEFAULT TRUE,
                    \"useFileHelper\" BOOLEAN NOT NULL DEFAULT TRUE,
                    \"receivePublicAccount\" BOOLEAN NOT NULL DEFAULT TRUE,
                    \"emojiPicture\" BOOLEAN NOT NULL DEFAULT FALSE,
                    \"selfMessage\" BOOLEAN NOT NULL DEFAULT TRUE,
                    \"syncWechat\" BOOLEAN NOT NULL DEFAULT TRUE,
                    \"deleteAvatarNotices\" BOOLEAN NOT NULL DEFAULT FALSE,
                    \"deleteTitleNotices\" BOOLEAN NOT NULL DEFAULT FALSE,
                    \"autoTranscript\" BOOLEAN NOT NULL DEFAULT TRUE,
                    \"onlyReceiveOfficialNotify\" BOOLEAN NOT NULL DEFAULT FALSE,
                    language VARCHAR NOT NULL DEFAULT 'zh-CN',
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
        } else {
            self.ensure_configuration_columns().await?;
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
                    id, \"chatId\", \"botId\", compression, \"useFileHelper\", \"receivePublicAccount\",
                    \"emojiPicture\", \"selfMessage\", \"syncWechat\", \"deleteAvatarNotices\",
                    \"deleteTitleNotices\", \"autoTranscript\", \"onlyReceiveOfficialNotify\",
                    language, \"aiContextLimit\", \"botUiEmoji\", \"collapseConsecutiveSender\",
                    \"autoArchive\", \"forumTopicsMode\", \"onboardingCompleted\"
                 ) VALUES (1,$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)",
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
        anyhow::ensure!(link.tg_message_id > 0, "Telegram receipt is not confirmed");
        let sender = if link.wx_sender_id.is_empty() {
            sqlx::query_scalar(
                "SELECT senderid FROM inbox WHERE wxid=$1 AND remoteid=$2
                AND senderid IS NOT NULL AND senderid<>'' ORDER BY id DESC LIMIT 1",
            )
            .bind(&link.wx_conversation_id)
            .bind(&link.wx_msg_id)
            .fetch_optional(&self.pool)
            .await?
            .unwrap_or_default()
        } else {
            link.wx_sender_id.clone()
        };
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
        .bind(&sender)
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
             FROM wechat2tg_rs.message_links WHERE tg_message_id>0 AND wx_msg_id = $1",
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
                 FROM message WHERE \"wxMsgId\" = $1 AND \"tgBotMsgId\" > 0 ORDER BY id DESC LIMIT 1",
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

    async fn find_unique_non_channel_link_by_tg_msg(
        &self,
        tg_message_id: i64,
    ) -> Result<Option<MessageLink>> {
        let rows = sqlx::query(
            "SELECT wx_msg_id, wx_conversation_id, wx_sender_id, wx_client_msg_id, tg_chat_id, tg_topic_id, tg_message_id, created_at
             FROM wechat2tg_rs.message_links
             WHERE tg_chat_id > -1000000000000 AND tg_chat_id <> 0 AND tg_message_id = $1
             LIMIT 2",
        )
        .bind(tg_message_id)
        .fetch_all(&self.pool)
        .await?;
        if rows.len() == 1 {
            return Ok(rows.into_iter().next().map(map_link));
        }
        if rows.len() > 1 {
            return Ok(None);
        }
        if self.table_exists("message").await?
            && let Ok(tg_mid_i32) = i32::try_from(tg_message_id)
        {
            let legacy = sqlx::query(
                "SELECT \"wxMsgId\", \"conversationWxId\", \"wxSenderId\", \"msgId\", \"chatId\", \"threadId\", \"tgBotMsgId\", \"createTime\"
                 FROM message
                 WHERE \"chatId\" > -1000000000000 AND \"chatId\" <> 0 AND \"tgBotMsgId\" = $1
                 LIMIT 2",
            )
            .bind(tg_mid_i32)
            .fetch_all(&self.pool)
            .await?;
            if legacy.len() == 1 {
                return Ok(legacy.into_iter().next().map(map_v6_message_link));
            }
        }
        Ok(None)
    }

    async fn enqueue_outbox(&self, item: &NewOutboxItem) -> Result<Option<i64>> {
        durable::enqueue(&self.pool, item, false, false).await
    }

    async fn enqueue_manual_outbox(
        &self,
        item: &NewOutboxItem,
        confirm_unknown: bool,
    ) -> Result<Option<i64>> {
        durable::enqueue(&self.pool, item, true, confirm_unknown).await
    }

    async fn cancel_pending_message(&self, wxid: &str, remote_id: &str) -> Result<bool> {
        durable::cancel_pending_message(&self.pool, wxid, remote_id).await
    }

    async fn is_outbox_sending(&self, id: i64) -> Result<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM wechat2tg_rs.rs_outbox WHERE id=$1 AND status='sending')",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn mark_outbox_unknown(&self, id: i64, reason: &str) -> Result<()> {
        durable::finish(&self.pool, id, Some(reason), true).await
    }

    async fn search_inbox(
        &self,
        wxid: &str,
        query: &str,
        before: Option<i64>,
        limit: i64,
    ) -> Result<Vec<InboxMessage>> {
        let pattern = format!("%{}%", escape_like(query));
        let rows=sqlx::query(r#"SELECT * FROM inbox WHERE wxid=$1 AND COALESCE(hidden,0)=0 AND id<$2
            AND (LOWER(body) LIKE LOWER($3) ESCAPE '\' OR LOWER(COALESCE(sendername,'')) LIKE LOWER($3) ESCAPE '\')
            ORDER BY id DESC LIMIT $4"#)
            .bind(wxid).bind(before.unwrap_or(i64::MAX)).bind(pattern).bind(limit.clamp(1,1000)).fetch_all(&self.pool).await?;
        Ok(rows.into_iter().rev().map(map_inbox).collect())
    }

    async fn get_inbox_by_remote(
        &self,
        wxid: &str,
        remote_id: &str,
    ) -> Result<Option<InboxMessage>> {
        Ok(sqlx::query(
            "SELECT * FROM inbox WHERE wxid=$1 AND remoteid=$2 AND COALESCE(hidden,0)=0",
        )
        .bind(wxid)
        .bind(remote_id)
        .fetch_optional(&self.pool)
        .await?
        .map(map_inbox))
    }

    async fn reset_inflight_outbox(&self) -> Result<u64> {
        if self.table_exists("red_packets").await.unwrap_or(false) {
            let _ = sqlx::query(
                "UPDATE public.red_packets SET state = 'unknown', xml = NULL WHERE state = 'opening'",
            )
            .execute(&self.pool)
            .await;
        }
        let _ = sqlx::query(
            "UPDATE wechat2tg_rs.app_kv SET value = REPLACE(value, '\"state\":\"opening\"', '\"state\":\"unknown\"')
             WHERE key LIKE 'rp-state:%' AND value LIKE '%\"state\":\"opening\"%'",
        )
        .execute(&self.pool)
        .await;
        durable::quarantine_inflight(&self.pool).await
    }

    async fn claim_due_outbox(&self, now_ts: i64, limit: i64) -> Result<Vec<OutboxItem>> {
        let mut tx = self.pool.begin().await?;
        let rows = sqlx::query(
            "SELECT id, dedup_key, wx_msg_id, wx_conversation_id, tg_chat_id, tg_topic_id, reply_to_tg_msg_id,
                    payload_json, status, attempts, next_retry_at, last_error, created_at, updated_at
             FROM wechat2tg_rs.rs_outbox candidate
             WHERE status='pending' AND NOT EXISTS (
               SELECT 1 FROM wechat2tg_rs.rs_outbox earlier
               WHERE earlier.tg_chat_id=candidate.tg_chat_id
               AND COALESCE(earlier.tg_topic_id,0)=COALESCE(candidate.tg_topic_id,0)
               AND earlier.status IN ('pending','sending') AND earlier.id<candidate.id
               AND (candidate.lane = 'recall' OR earlier.lane = candidate.lane)
             ) AND next_retry_at <= $1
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
        durable::finish(&self.pool, id, None, false).await
    }

    async fn mark_outbox_retry(&self, id: i64, next_retry_at: i64, error: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        sqlx::query(
            "UPDATE wechat2tg_rs.rs_outbox SET status = 'pending', next_retry_at = $1, last_error = $2, updated_at = $3 WHERE id = $4 AND status='sending'",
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
        durable::finish(&self.pool, id, Some(error), false).await
    }

    async fn update_outbox_destination(
        &self,
        id: i64,
        tg_chat_id: i64,
        tg_topic_id: Option<i64>,
    ) -> Result<()> {
        let now = Utc::now().timestamp();
        sqlx::query(
            "UPDATE wechat2tg_rs.rs_outbox
             SET tg_chat_id = $1, tg_topic_id = $2, reply_to_tg_msg_id = NULL, updated_at = $3
             WHERE id = $4",
        )
        .bind(tg_chat_id)
        .bind(tg_topic_id)
        .bind(now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_v6_red_packet_state(
        &self,
        account: &str,
        send_id: &str,
    ) -> Result<Option<String>> {
        if !self.table_exists("red_packets").await? {
            return Ok(None);
        }
        let key = bridge_core::v6_red_packet_key(account, send_id);
        let row = sqlx::query(
            "SELECT state, amount, reason, updatedat FROM public.red_packets WHERE key = $1 LIMIT 1",
        )
        .bind(&key)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| {
            let state: String = r.try_get("state").unwrap_or_default();
            let amount: Option<i64> = r.try_get("amount").ok();
            let reason: Option<String> = r.try_get("reason").ok();
            let updated_at: Option<i64> = r.try_get("updatedat").ok();
            serde_json::json!({
                "state": state,
                "amount": amount,
                "reason": reason,
                "updatedAt": updated_at,
            })
            .to_string()
        }))
    }

    async fn upsert_v6_red_packet_state(
        &self,
        account: &str,
        send_id: &str,
        conversation: &str,
        remote_id: &str,
        owner: i64,
        state: &str,
        amount_fen: Option<i64>,
        reason: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS public.red_packets (
                key text PRIMARY KEY,
                token text NOT NULL UNIQUE,
                account text NOT NULL,
                owner bigint NOT NULL,
                conversation text NOT NULL,
                remoteid text NOT NULL,
                xml text,
                state text NOT NULL,
                amount bigint,
                reason text,
                chatid bigint,
                threadid bigint,
                updatedat bigint NOT NULL
            )",
        )
        .execute(&self.pool)
        .await?;
        let key = bridge_core::v6_red_packet_key(account, send_id);
        let token = &key[..32.min(key.len())];
        let now_ms = Utc::now().timestamp_millis();
        sqlx::query(
            "INSERT INTO public.red_packets (key, token, account, owner, conversation, remoteid, xml, state, amount, reason, updatedat)
             VALUES ($1, $2, $3, $4, $5, $6, NULL, $7, $8, $9, $10)
             ON CONFLICT (key) DO UPDATE SET
                owner = CASE WHEN EXCLUDED.owner > 0 THEN EXCLUDED.owner ELSE public.red_packets.owner END,
                remoteid = CASE WHEN EXCLUDED.remoteid <> '' THEN EXCLUDED.remoteid ELSE public.red_packets.remoteid END,
                state = EXCLUDED.state,
                amount = COALESCE(EXCLUDED.amount, public.red_packets.amount),
                reason = COALESCE(EXCLUDED.reason, public.red_packets.reason),
                xml = NULL,
                updatedat = EXCLUDED.updatedat",
        )
        .bind(&key)
        .bind(token)
        .bind(account)
        .bind(owner)
        .bind(conversation)
        .bind(remote_id)
        .bind(state)
        .bind(amount_fen)
        .bind(reason)
        .bind(now_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn load_mtproto_session(&self, role: &str) -> Result<Option<String>> {
        let row = sqlx::query(
            "SELECT session_json FROM wechat2tg_rs.tg_mtproto_sessions WHERE role = $1",
        )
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

    async fn list_kv_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let like = format!("{prefix}%");
        let rows = sqlx::query("SELECT key, value FROM wechat2tg_rs.app_kv WHERE key LIKE $1")
            .bind(like)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|r| (r.get::<String, _>("key"), r.get::<String, _>("value")))
            .collect())
    }

    async fn get_official_forum_chat_id(&self) -> Result<Option<i64>> {
        if self.table_exists("official_account_forum").await?
            && let Some(cid) = sqlx::query_scalar::<_, i64>(
                "SELECT \"chatId\" FROM public.official_account_forum
                 WHERE \"creationStatus\"='ready' AND \"chatId\" < 0 ORDER BY id ASC LIMIT 1",
            )
            .fetch_optional(&self.pool)
            .await?
        {
            return Ok(Some(cid));
        }
        if self.table_exists("chat_forum").await?
            && let Some(cid) = sqlx::query_scalar::<_, i64>(
                "SELECT \"chatId\" FROM public.chat_forum
                 WHERE category='official' AND \"creationStatus\"='ready' AND \"chatId\" < 0 LIMIT 1",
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
        let status = if chat_id < 0 { "ready" } else { "pending" };
        if self.table_exists("official_account_forum").await? {
            let existing: Option<i32> = sqlx::query_scalar(
                "SELECT id FROM public.official_account_forum ORDER BY id ASC LIMIT 1",
            )
            .fetch_optional(&self.pool)
            .await?;
            if let Some(id) = existing {
                if let Err(err) = sqlx::query(
                    "UPDATE public.official_account_forum SET \"chatId\" = $1, \"creationStatus\" = $2 WHERE id = $3",
                )
                .bind(chat_id)
                .bind(status)
                .bind(id)
                .execute(&self.pool)
                .await
                {
                    tracing::warn!(%err, "failed to update public.official_account_forum");
                }
            } else if chat_id < 0
                && let Err(err) = sqlx::query(
                    "INSERT INTO public.official_account_forum (id, \"chatId\", \"creationStatus\") VALUES (1, $1, 'ready')",
                )
                .bind(chat_id)
                .execute(&self.pool)
                .await
            {
                tracing::warn!(%err, "failed to insert public.official_account_forum");
            }
        }
        if self.table_exists("chat_forum").await? {
            let existing: Option<String> = sqlx::query_scalar(
                "SELECT category FROM public.chat_forum WHERE category = 'official' LIMIT 1",
            )
            .fetch_optional(&self.pool)
            .await?;
            if existing.is_some() {
                if let Err(err) = sqlx::query(
                    "UPDATE public.chat_forum SET \"chatId\" = $1, \"creationStatus\" = $2 WHERE category = 'official'",
                )
                .bind(chat_id)
                .bind(status)
                .execute(&self.pool)
                .await
                {
                    tracing::warn!(%err, "failed to update public.chat_forum official");
                }
            } else if chat_id < 0
                && let Err(err) = sqlx::query(
                    "INSERT INTO public.chat_forum (category, \"chatId\", title, \"creationStatus\") VALUES ('official', $1, 'WeChat', 'ready')",
                )
                .bind(chat_id)
                .execute(&self.pool)
                .await
            {
                tracing::warn!(%err, "failed to insert public.chat_forum official");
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
        if self
            .get_kv(&format!("active-topic:{wxid}"))
            .await?
            .as_deref()
            == Some("official")
        {
            return Ok(true);
        }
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
        _chat_id: i64,
        _thread_id: i64,
        _name: &str,
    ) -> Result<()> {
        // Never mutate v6-owned `public.official_account_topic` during Rust runtime so
        // `switch_postgres.sql` `inactive_hash` stays valid for `rs -> v6` handoff.
        self.set_kv(&format!("active-topic:{wxid}"), "official")
            .await
    }

    async fn list_inbox_conversations(
        &self,
        query: Option<&str>,
        limit: i64,
    ) -> Result<Vec<ConversationSummary>> {
        let rows = if let Some(q) = query.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", escape_like(q.trim()));
            sqlx::query(
                "WITH conv_latest AS (
                    SELECT i.wxid,
                           COUNT(*) AS msg_count,
                           (SELECT i2.id
                            FROM inbox i2
                            WHERE i2.wxid = i.wxid AND COALESCE(i2.hidden, 0) = 0
                            ORDER BY i2.timestamp DESC, i2.id DESC
                            LIMIT 1) AS latest_id
                    FROM inbox i
                    WHERE COALESCE(i.hidden, 0) = 0
                    GROUP BY i.wxid
                 )
                 SELECT m.id, m.wxid, m.body, m.type, m.sendername, m.direction, m.timestamp, c.msg_count
                 FROM conv_latest c
                 JOIN inbox m ON m.id = c.latest_id
                 WHERE m.wxid ILIKE $1 ESCAPE '\\'
                    OR m.body ILIKE $1 ESCAPE '\\'
                    OR COALESCE(m.sendername, '') ILIKE $1 ESCAPE '\\'
                 ORDER BY m.timestamp DESC, m.id DESC
                 LIMIT $2",
            )
            .bind(&pat)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "WITH conv_latest AS (
                    SELECT i.wxid,
                           COUNT(*) AS msg_count,
                           (SELECT i2.id
                            FROM inbox i2
                            WHERE i2.wxid = i.wxid AND COALESCE(i2.hidden, 0) = 0
                            ORDER BY i2.timestamp DESC, i2.id DESC
                            LIMIT 1) AS latest_id
                    FROM inbox i
                    WHERE COALESCE(i.hidden, 0) = 0
                    GROUP BY i.wxid
                 )
                 SELECT m.id, m.wxid, m.body, m.type, m.sendername, m.direction, m.timestamp, c.msg_count
                 FROM conv_latest c
                 JOIN inbox m ON m.id = c.latest_id
                 ORDER BY m.timestamp DESC, m.id DESC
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
                last_timestamp: durable::seconds(r.get("timestamp")),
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
        // Order & paginate by normalized `(timestamp DESC, id DESC)` matching `v6:message-store.ts:240-253`.
        let rows = if let Some(bid) = before_id {
            let cursor_ts: Option<i64> = sqlx::query_scalar(
                "SELECT CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END
                 FROM inbox WHERE id = $1 LIMIT 1",
            )
            .bind(bid)
            .fetch_optional(&self.pool)
            .await?;
            if let Some(bts) = cursor_ts {
                sqlx::query(
                    "SELECT id, requestid, wxid, remoteid, senderid, sendername, body, direction, type,
                            status, timestamp, attachmentid, telegramstatus, source, details, bodyformat,
                            COALESCE(hidden, 0) AS hidden, revokestatus, revokedat, revoketelegramstatus
                     FROM inbox
                     WHERE wxid = $1 AND COALESCE(hidden, 0) = 0
                       AND (
                           (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) < $2
                           OR (
                               (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) = $2
                               AND id < $3
                           )
                       )
                     ORDER BY (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) DESC, id DESC
                     LIMIT $4",
                )
                .bind(wxid)
                .bind(bts)
                .bind(bid)
                .bind(limit)
                .fetch_all(&self.pool)
                .await?
            } else {
                sqlx::query(
                    "SELECT id, requestid, wxid, remoteid, senderid, sendername, body, direction, type,
                            status, timestamp, attachmentid, telegramstatus, source, details, bodyformat,
                            COALESCE(hidden, 0) AS hidden, revokestatus, revokedat, revoketelegramstatus
                     FROM inbox
                     WHERE wxid = $1 AND COALESCE(hidden, 0) = 0 AND id < $2
                     ORDER BY (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) DESC, id DESC
                     LIMIT $3",
                )
                .bind(wxid)
                .bind(bid)
                .bind(limit)
                .fetch_all(&self.pool)
                .await?
            }
        } else {
            sqlx::query(
                "SELECT id, requestid, wxid, remoteid, senderid, sendername, body, direction, type,
                        status, timestamp, attachmentid, telegramstatus, source, details, bodyformat,
                        COALESCE(hidden, 0) AS hidden, revokestatus, revokedat, revoketelegramstatus
                 FROM inbox
                 WHERE wxid = $1 AND COALESCE(hidden, 0) = 0
                 ORDER BY (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) DESC, id DESC
                 LIMIT $2",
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

    async fn list_inbox_messages_after(
        &self,
        wxid: &str,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<InboxMessage>> {
        let rows = sqlx::query(
            "SELECT id, requestid, wxid, remoteid, senderid, sendername, body, direction, type,
                    status, timestamp, attachmentid, telegramstatus, source, details, bodyformat,
                    COALESCE(hidden, 0) AS hidden, revokestatus, revokedat, revoketelegramstatus
             FROM inbox
             WHERE wxid = $1 AND COALESCE(hidden, 0) = 0 AND id > $2
             ORDER BY id ASC
             LIMIT $3",
        )
        .bind(wxid)
        .bind(after_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(map_inbox).collect())
    }

    async fn find_inbox_id(&self, wxid: &str, remote: &str) -> Result<Option<i64>> {
        Ok(sqlx::query_scalar("SELECT id FROM inbox WHERE wxid=$1 AND remoteid=$2 AND COALESCE(hidden,0)=0 ORDER BY id DESC LIMIT 1")
            .bind(wxid).bind(remote).fetch_optional(&self.pool).await?)
    }

    async fn get_inbox_message(&self, id: i64) -> Result<Option<InboxMessage>> {
        let row = sqlx::query(
            "SELECT id, requestid, wxid, remoteid, senderid, sendername, body, direction, type,
                    status, timestamp, attachmentid, telegramstatus, source, details, bodyformat,
                    COALESCE(hidden, 0) AS hidden, revokestatus, revokedat, revoketelegramstatus
             FROM inbox WHERE id = $1 LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(map_inbox))
    }

    async fn insert_inbox_message(&self, msg: &InboxMessage) -> Result<i64> {
        durable::save_inbox(&self.pool, msg).await
    }

    async fn reserve_send(&self, request_id: &str, fingerprint: &str) -> Result<SendReservation> {
        durable::reserve(&self.pool, request_id, fingerprint).await
    }

    async fn peek_send_reservation(
        &self,
        request_id: &str,
        fingerprint: &str,
    ) -> Result<Option<SendReservation>> {
        durable::peek_reservation(&self.pool, request_id, fingerprint).await
    }

    async fn complete_send(&self, request_id: &str, response: &str) -> Result<()> {
        durable::complete(&self.pool, request_id, response).await
    }

    async fn release_send(&self, request_id: &str) -> Result<()> {
        durable::release_pending(&self.pool, request_id).await
    }

    async fn latest_inbox_id(&self) -> Result<i64> {
        Ok(sqlx::query_scalar("SELECT COALESCE(MAX(id),0) FROM inbox")
            .fetch_one(&self.pool)
            .await?)
    }

    async fn list_inbox_after(&self, id: i64, limit: i64) -> Result<Vec<InboxMessage>> {
        durable::inbox_after(&self.pool, id, limit).await
    }

    async fn find_inbox_by_request(&self, request_id: &str) -> Result<Option<InboxMessage>> {
        durable::by_request(&self.pool, request_id).await
    }

    async fn prune_history(&self, before_ts: i64) -> Result<u64> {
        durable::prune(&self.pool, before_ts).await
    }

    async fn prune_outbox(&self, before_ts: i64) -> Result<u64> {
        durable::prune_outbox(&self.pool, before_ts).await
    }
    async fn prune_links_and_reservations(&self, before_ts: i64) -> Result<u64> {
        durable::prune_links_and_reservations(&self.pool, before_ts).await
    }

    async fn referenced_attachment_ids(&self) -> Result<std::collections::HashSet<String>> {
        durable::referenced_attachments(&self.pool).await
    }

    async fn get_unsynced_counts(&self) -> Result<Vec<(String, i64)>> {
        Ok(sqlx::query_as(
            "SELECT wxid, COUNT(DISTINCT COALESCE(NULLIF(remoteid, ''), 'journal:' || CAST(id AS TEXT)))
             FROM inbox
             WHERE COALESCE(hidden, 0) = 0
               AND COALESCE(revokestatus, 'none') <> 'revoked'
               AND COALESCE(telegramtracked, 0) = 1
               AND telegramstatus IN ('syncing', 'failed', 'unknown', 'pending')
               -- Include 'unknown' per `durable.rs` delivery-safety contract (uncertain sends need deliberate retry).
               AND (
                   telegramstatus IN ('syncing', 'failed', 'unknown')
                   OR (
                       telegramstatus = 'pending'
                       AND NOT EXISTS (
                           SELECT 1 FROM wechat2tg_rs.rs_outbox o
                           WHERE o.wx_conversation_id = inbox.wxid
                             AND (
                                 o.wx_msg_id = inbox.remoteid
                                 OR (inbox.remoteid IS NULL AND o.wx_msg_id = 'webui_' || CAST(inbox.id AS TEXT))
                             )
                             AND o.status IN ('pending', 'sending')
                       )
                   )
               )
               AND (direction = 'incoming' OR status = 'submitted')
             GROUP BY wxid",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn get_or_create_app_setting(&self, name: &str, value: &str) -> Result<String> {
        durable::setting(&self.pool, name, value).await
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
    let tg_topic_id: Option<i64> = r
        .try_get::<Option<i32>, _>("threadId")
        .ok()
        .flatten()
        .map(i64::from);
    let tg_message_id: i64 = r
        .try_get::<Option<i32>, _>("tgBotMsgId")
        .ok()
        .flatten()
        .unwrap_or(0) as i64;
    let created_at: i64 = r
        .try_get::<Option<i64>, _>("createTime")
        .ok()
        .flatten()
        .unwrap_or(0);
    MessageLink {
        wx_msg_id,
        wx_conversation_id: conv.unwrap_or_default(),
        wx_sender_id: sender.unwrap_or_default(),
        wx_client_msg_id: client_msg_id,
        tg_chat_id,
        tg_topic_id,
        tg_message_id,
        created_at: durable::seconds(created_at),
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
        timestamp: durable::seconds(r.get("timestamp")),
        attachment_id: r.get("attachmentid"),
        telegram_status: r.get("telegramstatus"),
        source: r.get("source"),
        details: r.get("details"),
        body_format: r.get("bodyformat"),
        hidden: r.try_get("hidden").unwrap_or_default(),
        revoke_status: r.get("revokestatus"),
        revoked_at: r.get("revokedat"),
        revoke_telegram_status: r.get("revoketelegramstatus"),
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
        created_at: durable::seconds(r.get("created_at")),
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

#[cfg(test)]
#[tokio::test]
#[ignore = "requires a disposable, empty local bridge_storage_test database"]
async fn postgres_delivery_regression() -> Result<()> {
    let url = std::env::var("BRIDGE_TEST_EMPTY_PG_URL")?;
    anyhow::ensure!(url.ends_with("/bridge_storage_test") && url.contains("@127.0.0.1:"));
    let pool = PgPool::connect(&url).await?;
    sqlx::query(r#"CREATE TABLE public.official_account_topic ("wxId" TEXT PRIMARY KEY, "chatId" BIGINT, "threadId" INTEGER, name TEXT NOT NULL, "randomId" TEXT NOT NULL, "isReceive" BOOLEAN, "isForwardOthers" BOOLEAN, status TEXT)"#).execute(&pool).await?;
    sqlx::query(r#"CREATE TABLE public.chat_forum(category TEXT PRIMARY KEY, "chatId" BIGINT, "creationStatus" TEXT)"#)
        .execute(&pool).await?;
    sqlx::query(
        "INSERT INTO public.chat_forum VALUES ('room',-400,'ready'),('contact',-401,'creating')",
    )
    .execute(&pool)
    .await?;
    sqlx::query(r#"CREATE TABLE public.chat_topic(
        "wxId" TEXT PRIMARY KEY, category TEXT, "chatId" BIGINT, "threadId" INTEGER,
        type INTEGER, name TEXT, alias TEXT, "isReceive" BOOLEAN, "isForwardOthers" BOOLEAN, status TEXT)"#)
        .execute(&pool).await?;
    sqlx::query("INSERT INTO public.chat_topic VALUES ('wx_room','room',-400,35,1,'room',NULL,true,false,'ready')")
        .execute(&pool).await?;
    let store = PostgresStore::connect(&url).await?;
    let standby = PostgresStore::connect(&url).await?;
    assert!(store.claim_consumer("first", 60).await?);
    assert!(store.claim_consumer("first", 60).await?);
    assert!(!standby.claim_consumer("second", 60).await?);
    store.release_consumer("first").await?;
    assert!(standby.claim_consumer("second", 60).await?);
    standby.release_consumer("second").await?;
    // Equivalent to the conflict clause required by v6 importHistory.
    for n in 1..=2 {
        sqlx::query(
            "INSERT INTO public.inbox (wxId,remoteId,body,direction,status,timestamp)
            VALUES ('x','shared',$1,'incoming','received',123)
            ON CONFLICT(wxId,remoteId) DO UPDATE SET body=EXCLUDED.body",
        )
        .bind(n.to_string())
        .execute(&pool)
        .await?;
    }
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT body FROM inbox WHERE remoteId='shared'")
            .fetch_one(&pool)
            .await?,
        "2"
    );
    sqlx::query(
        r#"INSERT INTO public.official_account_topic
            ("wxId","chatId","threadId",name,"isReceive","isForwardOthers",status,"randomId")
            VALUES ('channel',-1000,55,'channel',TRUE,FALSE,'ready','1')
            ON CONFLICT ("wxId") DO NOTHING"#,
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        store
            .import_v6_for_mode("categorized")
            .await?
            .official_topic_imported,
        1
    );
    assert_eq!(store.get_kv("forum:room").await?.as_deref(), Some("-400"));
    assert!(store.get_kv("forum:contact").await?.is_none());
    assert_eq!(
        store.get_kv("active-topic:wx_room").await?.as_deref(),
        Some("room")
    );
    assert_eq!(
        store
            .import_v6_for_mode("categorized")
            .await?
            .chat_topic_imported,
        0
    );
    durable::tests::regression_cases(&store).await?;
    sqlx::query("INSERT INTO inbox (id,wxid,body,direction,status,timestamp) VALUES (1000,'x','old','incoming','received',123)")
        .execute(&pool).await?;
    let restarted = PostgresStore::connect(&url).await?;
    let mut msg = restarted.get_inbox_message(1000).await?.unwrap();
    msg.id = 0;
    assert!(restarted.insert_inbox_message(&msg).await? > 1000);
    sqlx::query("DROP TABLE public.inbox")
        .execute(&pool)
        .await?;
    sqlx::query(r#"CREATE TABLE public.inbox (
        id BIGSERIAL PRIMARY KEY, requestId TEXT UNIQUE,
        wxId TEXT NOT NULL, remoteId TEXT, senderId TEXT, senderName TEXT,
        body TEXT NOT NULL, direction TEXT NOT NULL, type TEXT, status TEXT NOT NULL, timestamp BIGINT NOT NULL,
        attachmentId TEXT, telegramStatus TEXT DEFAULT 'none', source TEXT, details TEXT,
        telegramTracked INTEGER DEFAULT 0,bodyFormat TEXT DEFAULT 'plain',hidden INTEGER DEFAULT 0,
        revokeStatus TEXT DEFAULT 'none', revokeRequestId TEXT,revokedAt BIGINT,revokeTelegramStatus TEXT DEFAULT 'none',
        UNIQUE(wxId,remoteId))"#).execute(&pool).await?;
    let legacy_first = PostgresStore::connect(&url).await?;
    msg.remote_id = Some("valid".into());
    let id = legacy_first.insert_inbox_message(&msg).await?;
    assert_eq!(legacy_first.insert_inbox_message(&msg).await?, id);
    assert_eq!(legacy_first.list_tracked_after(0, 10).await?.len(), 1);
    assert_eq!(legacy_first.inbox_next("x", 0, 10).await?.len(), 1);
    Ok(())
}

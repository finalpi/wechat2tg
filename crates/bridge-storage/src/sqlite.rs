use crate::{BridgeStore, NewOutboxItem, SendReservation};

#[allow(clippy::duplicate_mod)]
#[path = "durable.rs"]
mod durable;
#[path = "split.rs"]
pub(crate) mod split;
type DB = sqlx::Sqlite;
type Store = SqliteStore;
const PREFIX: &str = "";
use anyhow::Result;
use async_trait::async_trait;
use bridge_core::{
    AccountSession, Binding, BlacklistEntry, BotRuntimeConfig, Contact, ContactKind,
    ConversationSummary, InboxMessage, MessageLink, OutboxItem, OutboxStatus, Room, RoomMember,
    V6ImportSummary,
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
CREATE INDEX IF NOT EXISTS idx_message_links_tg_msg ON message_links (tg_message_id);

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

CREATE TABLE IF NOT EXISTS rs_outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    dedup_key TEXT NOT NULL UNIQUE,
    wx_msg_id TEXT NOT NULL,
    wx_conversation_id TEXT NOT NULL,
    tg_chat_id INTEGER NOT NULL,
    tg_topic_id INTEGER,
    reply_to_tg_msg_id INTEGER,
    payload_json TEXT NOT NULL,
    lane TEXT NOT NULL DEFAULT 'message',
    status TEXT NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0,
    next_retry_at INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_rs_pending_route ON rs_outbox(tg_chat_id,COALESCE(tg_topic_id,0),id)
 WHERE status IN ('pending','sending');
CREATE INDEX IF NOT EXISTS idx_rs_outbox_due ON rs_outbox (status, next_retry_at, id);

CREATE TABLE IF NOT EXISTS app_settings (
    name TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS inbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    requestid TEXT,
    wxid TEXT NOT NULL,
    remoteid TEXT,
    senderid TEXT,
    sendername TEXT,
    body TEXT NOT NULL,
    direction TEXT NOT NULL,
    type TEXT,
    status TEXT NOT NULL,
    timestamp INTEGER NOT NULL,
    attachmentid TEXT,
    telegramstatus TEXT,
    source TEXT,
    details TEXT,
    telegramtracked INTEGER DEFAULT 0,
    bodyformat TEXT,
    hidden INTEGER DEFAULT 0,
    revokestatus TEXT DEFAULT 'none',
    revokerequestid TEXT,
    revokedat INTEGER,
    revoketelegramstatus TEXT
);
CREATE INDEX IF NOT EXISTS idx_inbox_wxid_ts ON inbox (wxid, timestamp DESC, id DESC);
CREATE INDEX IF NOT EXISTS inbox_conversation ON inbox (wxid, id);
CREATE INDEX IF NOT EXISTS inbox_chronology ON inbox (wxid, timestamp, id);
CREATE INDEX IF NOT EXISTS inbox_remote ON inbox (remoteid);

CREATE TABLE IF NOT EXISTS blacklist (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    "wxId" TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL DEFAULT '',
    type INTEGER NOT NULL DEFAULT 0,
    note TEXT NOT NULL DEFAULT '',
    source TEXT NOT NULL DEFAULT 'manual',
    "createdAt" INTEGER NOT NULL DEFAULT 0,
    "updatedAt" INTEGER NOT NULL DEFAULT 0
);
"#;

pub struct SqliteStore {
    pool: SqlitePool,
}

impl SqliteStore {
    pub(crate) fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub(crate) async fn connect_for_handoff(path: &Path) -> Result<Self> {
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(5))
            .pragma("cache_size", "-8000")
            .pragma("temp_store", "MEMORY");
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await?;
        for stmt in SCHEMA_SQL.split(';') {
            let trimmed = stmt.trim();
            if !trimmed.is_empty() {
                sqlx::query(trimmed).execute(&pool).await?;
            }
        }
        let _ = sqlx::query(
            "ALTER TABLE rs_outbox ADD COLUMN lane TEXT NOT NULL DEFAULT 'message'",
        )
        .execute(&pool)
        .await;
        durable::migrate(&pool).await?;
        Ok(Self { pool })
    }

    /// Called only on the private staging copy before the offline command
    /// publishes a new storage directory.
    pub async fn checkpoint_offline(self) -> Result<()> {
        let row = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .fetch_one(&self.pool)
            .await?;
        anyhow::ensure!(row.get::<i64, _>(0) == 0, "checkpoint busy");
        self.pool.close().await;
        Ok(())
    }

    async fn has_field(&self, table: &str, column: &str) -> Result<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info($1) WHERE lower(name)=lower($2))",
        )
        .bind(table)
        .bind(column)
        .fetch_one(&self.pool)
        .await?)
    }
    async fn has_standalone_flag(&self) -> Result<bool> {
        self.has_field("bind_group", "preferStandalone").await
    }

    async fn ensure_configuration_columns(&self) -> Result<()> {
        for (col, ddl) in [
            ("aiContextLimit", "INTEGER NOT NULL DEFAULT 20"),
            ("botUiEmoji", "INTEGER NOT NULL DEFAULT 1"),
            ("collapseConsecutiveSender", "INTEGER NOT NULL DEFAULT 1"),
            ("autoArchive", "INTEGER NOT NULL DEFAULT 0"),
            ("forumTopicsMode", "TEXT NOT NULL DEFAULT 'off'"),
            ("onboardingCompleted", "INTEGER NOT NULL DEFAULT 0"),
            ("deleteAvatarNotices", "INTEGER NOT NULL DEFAULT 0"),
            ("deleteTitleNotices", "INTEGER NOT NULL DEFAULT 0"),
            ("onlyReceiveOfficialNotify", "INTEGER NOT NULL DEFAULT 0"),
        ] {
            let _ = sqlx::query(&format!(
                "ALTER TABLE configuration ADD COLUMN \"{col}\" {ddl}"
            ))
            .execute(&self.pool)
            .await;
        }
        Ok(())
    }

    async fn table_exists(&self, table: &str) -> Result<bool> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
        )
        .bind(table)
        .fetch_one(&self.pool)
        .await?;
        Ok(count > 0)
    }

    pub async fn connect(url: &str) -> Result<Self> {
        if let Some(path_part) = url
            .strip_prefix("sqlite://")
            .or_else(|| url.strip_prefix("sqlite:"))
        {
            let file_path = path_part.split('?').next().unwrap_or("");
            if !file_path.is_empty()
                && file_path != ":memory:"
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
            // Keep per-connection SQLite page cache compact (2 MiB x 3 conns = 6 MiB max)
            // and rely on OS page cache rather than pinning 40+ MiB in process RSS.
            .pragma("cache_size", "-2000");

        let source = split::source_dir(opts.get_filename())?;
        let pool = SqlitePoolOptions::new()
            .max_connections(3)
            .connect_with(opts)
            .await?;

        for stmt in SCHEMA_SQL.split(';') {
            let trimmed = stmt.trim();
            if !trimmed.is_empty() {
                sqlx::query(trimmed).execute(&pool).await?;
            }
        }
        let _ = sqlx::query(
            "ALTER TABLE rs_outbox ADD COLUMN lane TEXT NOT NULL DEFAULT 'message'",
        )
        .execute(&pool)
        .await;
        durable::migrate(&pool).await?;
        if let Some(source) = source {
            split::import(&pool, &source).await?;
        }
        let store = Self { pool };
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
                remark = CASE WHEN excluded.nickname != '' OR excluded.remark != '' THEN excluded.remark ELSE contacts.remark END,
                alias = CASE WHEN excluded.alias != '' THEN excluded.alias ELSE contacts.alias END,
                avatar_url = CASE WHEN excluded.avatar_url != '' THEN excluded.avatar_url ELSE contacts.avatar_url END,
                verify_flag = COALESCE(excluded.verify_flag, contacts.verify_flag),
                kind = CASE
                    WHEN excluded.verify_flag IS NOT NULL OR excluded.kind IN ('enterprise', 'room') THEN excluded.kind
                    ELSE contacts.kind
                END,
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

    async fn set_contact_remark(&self, wxid: &str, remark: &str) -> Result<()> {
        sqlx::query("UPDATE contacts SET remark = ?, updated_at = ? WHERE wxid = ?")
            .bind(remark)
            .bind(Utc::now().timestamp())
            .bind(wxid)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn set_room_remark(&self, chatroom_id: &str, remark: &str) -> Result<()> {
        sqlx::query("UPDATE rooms SET remark = ?, updated_at = ? WHERE chatroom_id = ?")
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
            let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> = sqlx::QueryBuilder::new(
                "INSERT INTO contacts (wxid, nickname, remark, alias, avatar_url, verify_flag, kind, updated_at) ",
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
                " ON CONFLICT(wxid) DO UPDATE SET
                    nickname = CASE WHEN excluded.nickname != '' THEN excluded.nickname ELSE contacts.nickname END,
                    remark = CASE WHEN excluded.nickname != '' OR excluded.remark != '' THEN excluded.remark ELSE contacts.remark END,
                    alias = CASE WHEN excluded.alias != '' THEN excluded.alias ELSE contacts.alias END,
                    avatar_url = CASE WHEN excluded.avatar_url != '' THEN excluded.avatar_url ELSE contacts.avatar_url END,
                    verify_flag = COALESCE(excluded.verify_flag, contacts.verify_flag),
                    kind = CASE
                        WHEN excluded.verify_flag IS NOT NULL OR excluded.kind IN ('enterprise', 'room') THEN excluded.kind
                        ELSE contacts.kind
                    END,
                    updated_at = excluded.updated_at",
            );
            qb.build().execute(&mut *tx).await?;
        }
        tx.commit().await?;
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
                "UPDATE contacts
                 SET verify_flag = ?,
                     kind = CASE
                         WHEN wxid LIKE '%@openim' THEN 'enterprise'
                         WHEN wxid LIKE '%@chatroom' OR wxid LIKE '%@im.chatroom' THEN 'room'
                         WHEN (? & 8) != 0 THEN 'official'
                         ELSE 'personal'
                     END
                 WHERE wxid = ? AND verify_flag IS NULL",
            )
            .bind(*flag)
            .bind(*flag)
            .bind(wxid)
            .execute(&mut *tx)
            .await?;
            updated += res.rows_affected() as usize;
        }
        tx.commit().await?;
        Ok(updated)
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
        let map_contact = |r: sqlx::sqlite::SqliteRow| Contact {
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
                 FROM contacts
                 WHERE wxid LIKE ? ESCAPE '\\' OR nickname LIKE ? ESCAPE '\\'
                    OR remark LIKE ? ESCAPE '\\' OR alias LIKE ? ESCAPE '\\'
                 ORDER BY updated_at DESC LIMIT ?",
            )
            .bind(&pat)
            .bind(&pat)
            .bind(&pat)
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
                     FROM contacts ORDER BY updated_at DESC LIMIT 20000",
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
                 FROM contacts ORDER BY updated_at DESC LIMIT ?",
            )
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
            Ok(rows.into_iter().map(map_contact).collect())
        }
    }

    async fn upsert_room(&self, room: &Room) -> Result<()> {
        sqlx::query(
            "INSERT INTO rooms (chatroom_id, name, remark, avatar_url, member_count, updated_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(chatroom_id) DO UPDATE SET
                name = CASE WHEN excluded.name != '' THEN excluded.name ELSE rooms.name END,
                remark = CASE WHEN excluded.name != '' OR excluded.remark != '' THEN excluded.remark ELSE rooms.remark END,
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

    async fn upsert_rooms_batch(&self, rooms: &[Room]) -> Result<()> {
        if rooms.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        for chunk in rooms.chunks(100) {
            let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> = sqlx::QueryBuilder::new(
                "INSERT INTO rooms (chatroom_id, name, remark, avatar_url, member_count, updated_at) ",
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
                " ON CONFLICT(chatroom_id) DO UPDATE SET
                    name = CASE WHEN excluded.name != '' THEN excluded.name ELSE rooms.name END,
                    remark = CASE WHEN excluded.name != '' OR excluded.remark != '' THEN excluded.remark ELSE rooms.remark END,
                    avatar_url = CASE WHEN excluded.avatar_url != '' THEN excluded.avatar_url ELSE rooms.avatar_url END,
                    member_count = CASE WHEN excluded.member_count > 0 THEN excluded.member_count ELSE rooms.member_count END,
                    updated_at = excluded.updated_at",
            );
            qb.build().execute(&mut *tx).await?;
        }
        tx.commit().await?;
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
        let map_room = |r: sqlx::sqlite::SqliteRow| Room {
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
                 FROM rooms
                 WHERE chatroom_id LIKE ? ESCAPE '\\' OR name LIKE ? ESCAPE '\\' OR remark LIKE ? ESCAPE '\\'
                 ORDER BY updated_at DESC LIMIT ?",
            )
            .bind(&pat)
            .bind(&pat)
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
                     FROM rooms ORDER BY updated_at DESC LIMIT 20000",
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
                 FROM rooms ORDER BY updated_at DESC LIMIT ?",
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
            let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> = sqlx::QueryBuilder::new(
                "INSERT INTO room_members (chatroom_id, wxid, nickname, display_name) ",
            );
            qb.push_values(chunk, |mut b, m| {
                b.push_bind(&m.chatroom_id)
                    .push_bind(&m.wxid)
                    .push_bind(&m.nickname)
                    .push_bind(&m.display_name);
            });
            qb.push(
                " ON CONFLICT(chatroom_id, wxid) DO UPDATE SET
                    nickname = excluded.nickname,
                    display_name = excluded.display_name",
            );
            qb.build().execute(&mut *tx).await?;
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

    async fn list_room_members(&self, chatroom_id: &str) -> Result<Vec<RoomMember>> {
        let rows = sqlx::query(
            "SELECT chatroom_id, wxid, nickname, display_name FROM room_members WHERE chatroom_id = ? ORDER BY rowid",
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
        Ok(
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM retired_bindings WHERE wxid=$1)")
                .bind(wxid)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    async fn is_binding_conflict(&self, wxid: &str) -> Result<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM retired_bindings WHERE wxid=$1 AND reason IN ('ambiguous','legacy conflict'))",
        )
        .bind(wxid)
        .fetch_one(&self.pool)
        .await?)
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

    async fn delete_contact(&self, wxid: &str) -> Result<bool> {
        let res = sqlx::query("DELETE FROM contacts WHERE wxid = ?")
            .bind(wxid)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn delete_room(&self, chatroom_id: &str) -> Result<bool> {
        let _ = sqlx::query("DELETE FROM room_members WHERE chatroom_id = ?")
            .bind(chatroom_id)
            .execute(&self.pool)
            .await;
        let res = sqlx::query("DELETE FROM rooms WHERE chatroom_id = ?")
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
             FROM bindings ORDER BY updated_at DESC",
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
             FROM inbox WHERE id = ? LIMIT 1",
        )
        .bind(after_id)
        .fetch_optional(&self.pool)
        .await?;
        let rows = if let Some(ats) = cursor_ts {
            sqlx::query(
                "SELECT * FROM inbox
                 WHERE wxid = ? AND COALESCE(hidden, 0) = 0
                   AND (
                       (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) > ?
                       OR (
                           (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) = ?
                           AND id > ?
                       )
                   )
                 ORDER BY (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) ASC, id ASC
                 LIMIT ?",
            )
            .bind(wxid)
            .bind(ats)
            .bind(ats)
            .bind(after_id)
            .bind(lim)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT * FROM inbox
                 WHERE wxid = ? AND id > ? AND COALESCE(hidden, 0) = 0
                 ORDER BY (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) ASC, id ASC
                 LIMIT ?",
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
        if let Some(wxid) = self.get_kv("v6-wxid").await? {
            return Ok(Some(wxid));
        }
        if self.table_exists("inbox").await? {
            let row: Option<String> = sqlx::query_scalar(
                "SELECT senderid FROM inbox
                 WHERE direction = 'outgoing' AND senderid IS NOT NULL AND senderid <> ''
                 ORDER BY id DESC LIMIT 1",
            )
            .fetch_optional(&self.pool)
            .await?;
            if let Some(wxid) = row.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                return Ok(Some(wxid));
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
        let get_bool = |r: &sqlx::sqlite::SqliteRow, col: &str, def: bool| -> bool {
            r.try_get::<i32, _>(col).map(|v| v != 0).unwrap_or(def)
        };
        Ok(row.map(|r| BotRuntimeConfig {
            chat_id: r.try_get("chatId").unwrap_or(0),
            bot_id: r.try_get("botId").unwrap_or(0),
            compression: get_bool(&r, "compression", true),
            use_file_helper: get_bool(&r, "useFileHelper", true),
            receive_public_account: get_bool(&r, "receivePublicAccount", true),
            emoji_picture: get_bool(&r, "emojiPicture", false),
            self_message: get_bool(&r, "selfMessage", true),
            sync_wechat: get_bool(&r, "syncWechat", true),
            delete_avatar_notices: get_bool(&r, "deleteAvatarNotices", false),
            delete_title_notices: get_bool(&r, "deleteTitleNotices", false),
            auto_transcript: get_bool(&r, "autoTranscript", true),
            only_receive_official_notify: get_bool(&r, "onlyReceiveOfficialNotify", false),
            language: r.try_get("language").unwrap_or_else(|_| "zh-CN".into()),
            ai_context_limit: r.try_get("aiContextLimit").unwrap_or(20),
            bot_ui_emoji: get_bool(&r, "botUiEmoji", true),
            collapse_consecutive_sender: get_bool(&r, "collapseConsecutiveSender", true),
            auto_archive: get_bool(&r, "autoArchive", false),
            forum_topics_mode: r
                .try_get("forumTopicsMode")
                .unwrap_or_else(|_| "off".into()),
            onboarding_completed: get_bool(&r, "onboardingCompleted", false),
        }))
    }

    async fn save_v6_bot_config(&self, cfg: &BotRuntimeConfig) -> Result<()> {
        if !self.table_exists("configuration").await? {
            sqlx::query(
                "CREATE TABLE IF NOT EXISTS configuration (
                    id INTEGER PRIMARY KEY,
                    \"chatId\" INTEGER NOT NULL DEFAULT 0,
                    \"botId\" INTEGER NOT NULL DEFAULT 0,
                    compression INTEGER NOT NULL DEFAULT 1,
                    \"useFileHelper\" INTEGER NOT NULL DEFAULT 1,
                    \"receivePublicAccount\" INTEGER NOT NULL DEFAULT 1,
                    \"emojiPicture\" INTEGER NOT NULL DEFAULT 0,
                    \"selfMessage\" INTEGER NOT NULL DEFAULT 1,
                    \"syncWechat\" INTEGER NOT NULL DEFAULT 1,
                    \"deleteAvatarNotices\" INTEGER NOT NULL DEFAULT 0,
                    \"deleteTitleNotices\" INTEGER NOT NULL DEFAULT 0,
                    \"autoTranscript\" INTEGER NOT NULL DEFAULT 1,
                    \"onlyReceiveOfficialNotify\" INTEGER NOT NULL DEFAULT 0,
                    language TEXT NOT NULL DEFAULT 'zh-CN',
                    \"aiContextLimit\" INTEGER NOT NULL DEFAULT 20,
                    \"botUiEmoji\" INTEGER NOT NULL DEFAULT 1,
                    \"collapseConsecutiveSender\" INTEGER NOT NULL DEFAULT 1,
                    \"autoArchive\" INTEGER NOT NULL DEFAULT 0,
                    \"forumTopicsMode\" TEXT NOT NULL DEFAULT 'off',
                    \"onboardingCompleted\" INTEGER NOT NULL DEFAULT 0
                )",
            )
            .execute(&self.pool)
            .await?;
        } else {
            self.ensure_configuration_columns().await?;
        }
        let existing_id: Option<i64> =
            sqlx::query_scalar("SELECT id FROM configuration ORDER BY id ASC LIMIT 1")
                .fetch_optional(&self.pool)
                .await?;
        if let Some(id) = existing_id {
            sqlx::query(
                "UPDATE configuration SET
                    \"chatId\" = ?, \"botId\" = ?, compression = ?, \"useFileHelper\" = ?,
                    \"receivePublicAccount\" = ?, \"emojiPicture\" = ?, \"selfMessage\" = ?,
                    \"syncWechat\" = ?, \"deleteAvatarNotices\" = ?, \"deleteTitleNotices\" = ?,
                    \"autoTranscript\" = ?, \"onlyReceiveOfficialNotify\" = ?, language = ?,
                    \"aiContextLimit\" = ?, \"botUiEmoji\" = ?, \"collapseConsecutiveSender\" = ?,
                    \"autoArchive\" = ?, \"forumTopicsMode\" = ?, \"onboardingCompleted\" = ?
                 WHERE id = ?",
            )
            .bind(cfg.chat_id)
            .bind(cfg.bot_id)
            .bind(i32::from(cfg.compression))
            .bind(i32::from(cfg.use_file_helper))
            .bind(i32::from(cfg.receive_public_account))
            .bind(i32::from(cfg.emoji_picture))
            .bind(i32::from(cfg.self_message))
            .bind(i32::from(cfg.sync_wechat))
            .bind(i32::from(cfg.delete_avatar_notices))
            .bind(i32::from(cfg.delete_title_notices))
            .bind(i32::from(cfg.auto_transcript))
            .bind(i32::from(cfg.only_receive_official_notify))
            .bind(&cfg.language)
            .bind(cfg.ai_context_limit)
            .bind(i32::from(cfg.bot_ui_emoji))
            .bind(i32::from(cfg.collapse_consecutive_sender))
            .bind(i32::from(cfg.auto_archive))
            .bind(&cfg.forum_topics_mode)
            .bind(i32::from(cfg.onboarding_completed))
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
                 ) VALUES (1,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            )
            .bind(cfg.chat_id)
            .bind(cfg.bot_id)
            .bind(i32::from(cfg.compression))
            .bind(i32::from(cfg.use_file_helper))
            .bind(i32::from(cfg.receive_public_account))
            .bind(i32::from(cfg.emoji_picture))
            .bind(i32::from(cfg.self_message))
            .bind(i32::from(cfg.sync_wechat))
            .bind(i32::from(cfg.delete_avatar_notices))
            .bind(i32::from(cfg.delete_title_notices))
            .bind(i32::from(cfg.auto_transcript))
            .bind(i32::from(cfg.only_receive_official_notify))
            .bind(&cfg.language)
            .bind(cfg.ai_context_limit)
            .bind(i32::from(cfg.bot_ui_emoji))
            .bind(i32::from(cfg.collapse_consecutive_sender))
            .bind(i32::from(cfg.auto_archive))
            .bind(&cfg.forum_topics_mode)
            .bind(i32::from(cfg.onboarding_completed))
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
             FROM message_links WHERE tg_message_id>0 AND wx_msg_id = ?",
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
                 FROM message WHERE \"wxMsgId\" = ? AND \"tgBotMsgId\" > 0 ORDER BY id DESC LIMIT 1",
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
             FROM message_links WHERE tg_chat_id = ? AND tg_message_id = ? LIMIT 1",
        )
        .bind(tg_chat_id)
        .bind(tg_message_id)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(r) = row {
            return Ok(Some(map_link(r)));
        }
        if self.table_exists("message").await? {
            let legacy = sqlx::query(
                "SELECT \"wxMsgId\", \"conversationWxId\", \"wxSenderId\", \"msgId\", \"chatId\", \"threadId\", \"tgBotMsgId\", \"createTime\"
                 FROM message WHERE \"chatId\" = ? AND \"tgBotMsgId\" = ? ORDER BY id DESC LIMIT 1",
            )
            .bind(tg_chat_id)
            .bind(tg_message_id)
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
             FROM message_links
             WHERE tg_chat_id > -1000000000000 AND tg_chat_id <> 0 AND tg_message_id = ?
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
        if self.table_exists("message").await? {
            let legacy = sqlx::query(
                "SELECT \"wxMsgId\", \"conversationWxId\", \"wxSenderId\", \"msgId\", \"chatId\", \"threadId\", \"tgBotMsgId\", \"createTime\"
                 FROM message
                 WHERE \"chatId\" > -1000000000000 AND \"chatId\" <> 0 AND \"tgBotMsgId\" = ?
                 LIMIT 2",
            )
            .bind(tg_message_id)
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
            "SELECT EXISTS(SELECT 1 FROM rs_outbox WHERE id=$1 AND status='sending')",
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
        // Mirror `v6:RedPacketService.ts:132`: any red packet stuck in `'opening'` across a crash
        // transitions to `'unknown'` so neither engine can double-open or stay permanently stuck.
        if self.table_exists("red_packets").await.unwrap_or(false) {
            let _ = sqlx::query(
                "UPDATE red_packets SET state = 'unknown', xml = NULL WHERE state = 'opening'",
            )
            .execute(&self.pool)
            .await;
        }
        let _ = sqlx::query(
            "UPDATE app_kv SET value = REPLACE(value, '\"state\":\"opening\"', '\"state\":\"unknown\"')
             WHERE key LIKE 'rp-state:%' AND value LIKE '%\"state\":\"opening\"%'",
        )
        .execute(&self.pool)
        .await;
        durable::quarantine_inflight(&self.pool).await
    }

    async fn claim_due_outbox(&self, now_ts: i64, limit: i64) -> Result<Vec<OutboxItem>> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let rows = sqlx::query(
            "SELECT id, dedup_key, wx_msg_id, wx_conversation_id, tg_chat_id, tg_topic_id, reply_to_tg_msg_id,
                    payload_json, status, attempts, next_retry_at, last_error, created_at, updated_at
             FROM rs_outbox candidate
             WHERE status='pending' AND NOT EXISTS (
               SELECT 1 FROM rs_outbox earlier
               WHERE earlier.tg_chat_id=candidate.tg_chat_id
               AND COALESCE(earlier.tg_topic_id,0)=COALESCE(candidate.tg_topic_id,0)
               AND earlier.status IN ('pending','sending') AND earlier.id<candidate.id
               AND (candidate.lane = 'recall' OR earlier.lane = candidate.lane)
             ) AND next_retry_at <= ?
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
                "UPDATE rs_outbox SET status = 'sending', attempts = attempts + 1, updated_at = ? WHERE id = ?",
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
            "UPDATE rs_outbox SET status = 'pending', next_retry_at = ?, last_error = ?, updated_at = ? WHERE id = ? AND status='sending'",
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
            "UPDATE rs_outbox
             SET tg_chat_id = ?, tg_topic_id = ?, reply_to_tg_msg_id = NULL, updated_at = ?
             WHERE id = ?",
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
        let row = sqlx::query("SELECT state, amount, reason, updatedAt FROM red_packets WHERE key = ? LIMIT 1")
            .bind(&key)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| {
            let state: String = r.try_get("state").unwrap_or_default();
            let amount: Option<i64> = r.try_get("amount").ok();
            let reason: Option<String> = r.try_get("reason").ok();
            let updated_at: Option<i64> = r.try_get("updatedAt").ok();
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
            "CREATE TABLE IF NOT EXISTS red_packets (
                key TEXT PRIMARY KEY,
                token TEXT NOT NULL UNIQUE,
                account TEXT NOT NULL,
                owner INTEGER NOT NULL,
                conversation TEXT NOT NULL,
                remoteId TEXT NOT NULL,
                xml TEXT,
                state TEXT NOT NULL,
                amount INTEGER,
                reason TEXT,
                chatId INTEGER,
                threadId INTEGER,
                updatedAt INTEGER NOT NULL
            )",
        )
        .execute(&self.pool)
        .await?;
        let key = bridge_core::v6_red_packet_key(account, send_id);
        let token = &key[..32.min(key.len())];
        let now_ms = Utc::now().timestamp_millis();
        sqlx::query(
            "INSERT INTO red_packets (key, token, account, owner, conversation, remoteId, xml, state, amount, reason, updatedAt)
             VALUES (?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?)
             ON CONFLICT(key) DO UPDATE SET
                owner = CASE WHEN excluded.owner > 0 THEN excluded.owner ELSE red_packets.owner END,
                remoteId = CASE WHEN excluded.remoteId <> '' THEN excluded.remoteId ELSE red_packets.remoteId END,
                state = excluded.state,
                amount = COALESCE(excluded.amount, red_packets.amount),
                reason = COALESCE(excluded.reason, red_packets.reason),
                xml = NULL,
                updatedAt = excluded.updatedAt",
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

    async fn list_kv_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let like = format!("{prefix}%");
        let rows = sqlx::query("SELECT key, value FROM app_kv WHERE key LIKE ?")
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
                "SELECT \"chatId\" FROM official_account_forum
                 WHERE \"creationStatus\"='ready' AND \"chatId\" < 0 ORDER BY id ASC LIMIT 1",
            )
            .fetch_optional(&self.pool)
            .await?
        {
            return Ok(Some(cid));
        }
        if self.table_exists("chat_forum").await?
            && let Some(cid) = sqlx::query_scalar::<_, i64>(
                "SELECT \"chatId\" FROM chat_forum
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
            let existing: Option<i64> = sqlx::query_scalar(
                "SELECT id FROM official_account_forum ORDER BY id ASC LIMIT 1",
            )
            .fetch_optional(&self.pool)
            .await?;
            if let Some(id) = existing {
                if let Err(err) = sqlx::query(
                    "UPDATE official_account_forum SET \"chatId\" = ?, \"creationStatus\" = ? WHERE id = ?",
                )
                .bind(chat_id)
                .bind(status)
                .bind(id)
                .execute(&self.pool)
                .await
                {
                    tracing::warn!(%err, "failed to update official_account_forum");
                }
            } else if chat_id < 0
                && let Err(err) = sqlx::query(
                    "INSERT INTO official_account_forum (id, \"chatId\", \"creationStatus\") VALUES (1, ?, 'ready')",
                )
                .bind(chat_id)
                .execute(&self.pool)
                .await
            {
                tracing::warn!(%err, "failed to insert official_account_forum");
            }
        }
        if self.table_exists("chat_forum").await? {
            let existing: Option<String> = sqlx::query_scalar(
                "SELECT category FROM chat_forum WHERE category = 'official' LIMIT 1",
            )
            .fetch_optional(&self.pool)
            .await?;
            if existing.is_some() {
                if let Err(err) = sqlx::query(
                    "UPDATE chat_forum SET \"chatId\" = ?, \"creationStatus\" = ? WHERE category = 'official'",
                )
                .bind(chat_id)
                .bind(status)
                .execute(&self.pool)
                .await
                {
                    tracing::warn!(%err, "failed to update chat_forum official");
                }
            } else if chat_id < 0 {
                let has_title = self.has_field("chat_forum", "title").await.unwrap_or(false);
                let res = if has_title {
                    sqlx::query(
                        "INSERT INTO chat_forum (category, \"chatId\", title, \"creationStatus\") VALUES ('official', ?, 'WeChat', 'ready')",
                    )
                    .bind(chat_id)
                    .execute(&self.pool)
                    .await
                } else {
                    sqlx::query(
                        "INSERT INTO chat_forum (category, \"chatId\", \"creationStatus\") VALUES ('official', ?, 'ready')",
                    )
                    .bind(chat_id)
                    .execute(&self.pool)
                    .await
                };
                if let Err(err) = res {
                    tracing::warn!(%err, "failed to insert chat_forum official");
                }
            }
        }
        Ok(())
    }

    async fn is_official_topic_wxid(&self, wxid: &str) -> Result<bool> {
        let kv_key = format!("active-topic:{wxid}");
        if self.get_kv(&kv_key).await?.as_deref() == Some("official") {
            return Ok(true);
        }
        if !self.table_exists("official_account_topic").await? {
            return Ok(false);
        }
        let found: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM official_account_topic WHERE \"wxId\" = ? LIMIT 1",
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
        // Record official topic category in Rust-owned `app_kv` (`active-topic:{wxid}`) without
        // mutating v6-owned `official_account_topic` (matching `postgres.rs` so `rs -> v6` handoff
        // and `switch_state.py` remain authoritative and clean).
        self.set_kv(&format!("active-topic:{wxid}"), "official").await
    }

    async fn list_inbox_conversations(
        &self,
        query: Option<&str>,
        limit: i64,
    ) -> Result<Vec<ConversationSummary>> {
        // Use the partial covering index `idx_inbox_visible_wxid_ts` to compute per-conversation
        // counts and latest row IDs without scanning the full `inbox` table or building a giant
        // window-function temp B-tree in memory.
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
                 WHERE m.wxid LIKE ? ESCAPE '\\'
                    OR m.body LIKE ? ESCAPE '\\'
                    OR COALESCE(m.sendername, '') LIKE ? ESCAPE '\\'
                 ORDER BY m.timestamp DESC, m.id DESC
                 LIMIT ?",
            )
            .bind(&pat)
            .bind(&pat)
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
                 LIMIT ?",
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
                 FROM inbox WHERE id = ? LIMIT 1",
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
                     WHERE wxid = ? AND COALESCE(hidden, 0) = 0
                       AND (
                           (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) < ?
                           OR (
                               (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) = ?
                               AND id < ?
                           )
                       )
                     ORDER BY (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) DESC, id DESC
                     LIMIT ?",
                )
                .bind(wxid)
                .bind(bts)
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
                     WHERE wxid = ? AND COALESCE(hidden, 0) = 0 AND id < ?
                     ORDER BY (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) DESC, id DESC
                     LIMIT ?",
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
                 WHERE wxid = ? AND COALESCE(hidden, 0) = 0
                 ORDER BY (CASE WHEN timestamp > 100000000000 THEN timestamp / 1000 ELSE timestamp END) DESC, id DESC
                 LIMIT ?",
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
             WHERE wxid = ? AND COALESCE(hidden, 0) = 0 AND id > ?
             ORDER BY id ASC
             LIMIT ?",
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
             FROM inbox WHERE id = ? LIMIT 1",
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
        let deleted = durable::prune(&self.pool, before_ts).await?;
        let _ = sqlx::query("PRAGMA shrink_memory").execute(&self.pool).await;
        Ok(deleted)
    }

    async fn prune_outbox(&self, before_ts: i64) -> Result<u64> {
        let deleted = durable::prune_outbox(&self.pool, before_ts).await?;
        let _ = sqlx::query("PRAGMA shrink_memory").execute(&self.pool).await;
        Ok(deleted)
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
                           SELECT 1 FROM rs_outbox o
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
        let row = sqlx::query("SELECT value FROM app_settings WHERE name = ?")
            .bind(name)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| r.get("value")))
    }

    async fn set_app_setting(&self, name: &str, value: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO app_settings (name, value) VALUES (?, ?)
             ON CONFLICT(name) DO UPDATE SET value = excluded.value",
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
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(\"wxId\") DO UPDATE SET
                name = excluded.name,
                type = excluded.type,
                note = excluded.note,
                source = excluded.source,
                \"updatedAt\" = excluded.\"updatedAt\"",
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
        let res = sqlx::query("DELETE FROM blacklist WHERE \"wxId\" = ?")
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

fn map_v6_message_link(r: sqlx::sqlite::SqliteRow) -> MessageLink {
    let wx_msg_id: String = r.get("wxMsgId");
    let conv: Option<String> = r.try_get("conversationWxId").ok().flatten();
    let sender: Option<String> = r.try_get("wxSenderId").ok().flatten();
    let client_msg_id: Option<i64> = r
        .try_get::<Option<String>, _>("msgId")
        .ok()
        .flatten()
        .and_then(|s| s.trim().parse::<i64>().ok());
    let tg_chat_id: i64 = r.get("chatId");
    let tg_topic_id: Option<i64> = r.try_get::<Option<i64>, _>("threadId").ok().flatten();
    let tg_message_id: i64 = r
        .try_get::<Option<i64>, _>("tgBotMsgId")
        .ok()
        .flatten()
        .unwrap_or(0);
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

fn map_inbox(r: sqlx::sqlite::SqliteRow) -> InboxMessage {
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
        created_at: durable::seconds(r.get("created_at")),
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

        let found = store
            .get_binding_by_tg(-100123456, Some(42))
            .await?
            .unwrap();
        assert_eq!(found.wxid, "room@chatroom");
        assert!(found.forward_others);

        store
            .save_mtproto_session("user", r#"{"home_dc":5}"#)
            .await?;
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
        let id = store
            .enqueue_outbox(&new_item)
            .await?
            .expect("first insert");
        assert!(
            store.enqueue_outbox(&new_item).await?.is_none(),
            "dedup must ignore duplicate"
        );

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

    #[tokio::test]
    async fn same_topic_delivery_waits_for_retry_but_other_topics_do_not() -> Result<()> {
        let store = SqliteStore::connect("sqlite::memory:").await?;
        let mut ids = Vec::new();
        for (n, topic) in [Some(42), Some(42), Some(43), None, None]
            .into_iter()
            .enumerate()
        {
            let item = NewOutboxItem {
                dedup_key: format!("wx:{n}"),
                wx_msg_id: n.to_string(),
                wx_conversation_id: format!("{topic:?}"),
                tg_chat_id: -10,
                tg_topic_id: topic,
                reply_to_tg_msg_id: None,
                payload_json: "{}".into(),
            };
            ids.push(store.enqueue_outbox(&item).await?.unwrap());
        }
        let now = Utc::now().timestamp();
        let first = store.claim_due_outbox(now, 8).await?;
        assert_eq!(
            first.iter().map(|item| item.id).collect::<Vec<_>>(),
            vec![ids[0], ids[2], ids[3]]
        );
        store
            .mark_outbox_retry(ids[0], now + 60, "rate limit")
            .await?;
        assert!(store.claim_due_outbox(now + 10, 8).await?.is_empty());
        store.mark_outbox_sent(ids[3]).await?;
        assert_eq!(store.claim_due_outbox(now + 10, 8).await?[0].id, ids[4]);
        assert_eq!(store.claim_due_outbox(now + 60, 8).await?[0].id, ids[0]);
        store.mark_outbox_failed(ids[0], "permanent").await?;
        assert_eq!(store.claim_due_outbox(now + 60, 8).await?[0].id, ids[1]);
        Ok(())
    }

    #[tokio::test]
    async fn sqlite_store_reads_legacy_v6_tables_and_inbox() -> Result<()> {
        let store = SqliteStore::connect("sqlite::memory:").await?;
        // Simulate existing v6 tables populated by Node TypeORM.
        sqlx::query(
            "CREATE TABLE bind_group (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                \"chatId\" INTEGER NOT NULL,
                name TEXT NOT NULL,
                alias TEXT,
                \"wxId\" TEXT NOT NULL,
                \"avatarHash\" TEXT,
                type INTEGER NOT NULL,
                \"isReceive\" INTEGER NOT NULL,
                \"isForwardOthers\" INTEGER NOT NULL
            )",
        )
        .execute(&store.pool)
        .await?;
        sqlx::query(
            "INSERT INTO bind_group (\"chatId\", name, alias, \"wxId\", \"avatarHash\", type, \"isReceive\", \"isForwardOthers\")
             VALUES (-100555, '测试群', '备注群名', '12345@chatroom', 'hash1', 1, 1, 1)",
        )
        .execute(&store.pool)
        .await?;

        sqlx::query(
            "CREATE TABLE official_account_topic (
                \"wxId\" TEXT PRIMARY KEY,
                \"chatId\" INTEGER NOT NULL,
                \"threadId\" INTEGER,
                name TEXT NOT NULL,
                status TEXT NOT NULL,
                \"randomId\" TEXT NOT NULL,
                \"isReceive\" INTEGER NOT NULL,
                \"isForwardOthers\" INTEGER NOT NULL
            )",
        )
        .execute(&store.pool)
        .await?;
        sqlx::query(
            "INSERT INTO official_account_topic VALUES ('gh_abc', -100777, 99, '某公众号', 'ready', 'r1', 1, 0)",
        )
        .execute(&store.pool)
        .await?;

        sqlx::query(
            "CREATE TABLE message (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                \"chatId\" INTEGER NOT NULL,
                \"threadId\" INTEGER,
                \"conversationWxId\" TEXT,
                \"wxMsgId\" TEXT NOT NULL,
                \"wxSenderId\" TEXT,
                \"tgBotMsgId\" INTEGER,
                \"msgId\" TEXT,
                \"createTime\" INTEGER
            )",
        )
        .execute(&store.pool)
        .await?;
        sqlx::query(
            "INSERT INTO message (\"chatId\", \"threadId\", \"conversationWxId\", \"wxMsgId\", \"wxSenderId\", \"tgBotMsgId\", \"msgId\", \"createTime\")
             VALUES (-100555, NULL, '12345@chatroom', '900001', 'wxid_alice', 888, '42', 1700000000)",
        )
        .execute(&store.pool)
        .await?;

        sqlx::query("INSERT INTO message(chatId,wxMsgId,conversationWxId,tgBotMsgId) VALUES (-100555,'missing','12345@chatroom',0)")
            .execute(&store.pool).await?;
        assert!(store.find_link_by_wx_msg_id("missing").await?.is_none());
        sqlx::query("CREATE TABLE outbox(conversation TEXT,remoteId TEXT,state TEXT)")
            .execute(&store.pool)
            .await?;
        sqlx::query("INSERT INTO outbox VALUES('archived','s1','unknown')")
            .execute(&store.pool)
            .await?;
        let imported = store.import_v6_for_mode("official_only").await?;
        let uncertain = NewOutboxItem {
            dedup_key: "archive".into(),
            wx_msg_id: "s1".into(),
            wx_conversation_id: "archived".into(),
            tg_chat_id: -999,
            tg_topic_id: None,
            reply_to_tg_msg_id: None,
            payload_json: "{}".into(),
        };
        assert!(store.enqueue_outbox(&uncertain).await?.is_none());
        assert!(
            store
                .enqueue_manual_outbox(&uncertain, false)
                .await?
                .is_none()
        );
        assert!(
            store
                .enqueue_manual_outbox(&uncertain, true)
                .await?
                .is_some()
        );
        assert_eq!(imported.bind_group_imported, 1);
        assert_eq!(imported.official_topic_imported, 1);

        let room = store.get_binding_by_wxid("12345@chatroom").await?.unwrap();
        assert_eq!(room.tg_chat_id, -100555);
        assert_eq!(room.title, "备注群名");
        assert!(room.is_room && room.enabled && room.forward_others);

        let oa = store.get_binding_by_wxid("gh_abc").await?.unwrap();
        assert_eq!(oa.tg_chat_id, -100777);
        assert_eq!(oa.tg_topic_id, Some(99));

        assert!(store.delete_binding("12345@chatroom").await?);
        assert_eq!(
            store.sync_legacy_v6_bindings().await?.bind_group_imported,
            0
        );
        assert!(store.get_binding_by_wxid("12345@chatroom").await?.is_none());
        // Legacy message table fallback
        let link = store.find_link_by_tg(-100555, 888).await?.unwrap();
        assert_eq!(link.wx_msg_id, "900001");
        assert_eq!(link.wx_sender_id, "wxid_alice");

        // v6 configuration roundtrip
        let cfg = BotRuntimeConfig {
            bot_id: 6881469187,
            bot_ui_emoji: false,
            collapse_consecutive_sender: true,
            ..Default::default()
        };
        store.save_v6_bot_config(&cfg).await?;
        let loaded_cfg = store.get_v6_bot_config().await?.unwrap();
        assert_eq!(loaded_cfg.bot_id, 6881469187);
        assert!(!loaded_cfg.bot_ui_emoji);
        assert!(loaded_cfg.collapse_consecutive_sender);

        // WebUI inbox + app_settings roundtrip (zero Telegram needed)
        store.set_app_setting("theme", "dark").await?;
        assert_eq!(
            store.get_app_setting("theme").await?.as_deref(),
            Some("dark")
        );
        store
            .insert_inbox_message(&InboxMessage {
                id: 0,
                request_id: None,
                wxid: "12345@chatroom".into(),
                remote_id: Some("900001".into()),
                sender_id: Some("wxid_alice".into()),
                sender_name: Some("Alice".into()),
                body: "Hello WebUI".into(),
                direction: "incoming".into(),
                msg_type: Some("text".into()),
                status: "received".into(),
                timestamp: 1700000000,
                attachment_id: None,
                telegram_status: None,
                source: Some("wechat".into()),
                details: None,
                body_format: None,
                hidden: 0,
                revoke_status: None,
                revoked_at: None,
                revoke_telegram_status: None,
            })
            .await?;
        let convs = store.list_inbox_conversations(None, 20).await?;
        assert_eq!(convs.len(), 1);
        assert_eq!(convs[0].wxid, "12345@chatroom");
        assert_eq!(convs[0].last_body, "Hello WebUI");
        let msgs = store
            .list_inbox_messages("12345@chatroom", None, 20)
            .await?;
        assert_eq!(msgs.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn verify_flag_backfill_preserves_explicit_zero_and_skips_stubs() -> Result<()> {
        let store = SqliteStore::connect("sqlite::memory:").await?;
        store
            .upsert_contact(&Contact {
                wxid: "race_person".into(),
                nickname: "Race".into(),
                remark: String::new(),
                alias: String::new(),
                avatar_url: String::new(),
                verify_flag: Some(0),
                kind: ContactKind::Personal,
                updated_at: 1,
            })
            .await?;
        store
            .upsert_contact(&Contact {
                wxid: "aifaner383402".into(),
                nickname: "爱范儿".into(),
                remark: String::new(),
                alias: String::new(),
                avatar_url: String::new(),
                verify_flag: None,
                kind: ContactKind::Personal,
                updated_at: 1,
            })
            .await?;

        let updated = store
            .backfill_contact_verify_flags(&[
                ("race_person".into(), 24),
                ("aifaner383402".into(), 24),
                ("nonexistent_stub".into(), 24),
            ])
            .await?;
        assert_eq!(updated, 1);

        let race = store.get_contact("race_person").await?.unwrap();
        assert_eq!(race.verify_flag, Some(0));
        assert_eq!(race.kind, ContactKind::Personal);

        let oa = store.get_contact("aifaner383402").await?.unwrap();
        assert_eq!(oa.verify_flag, Some(24));
        assert_eq!(oa.kind, ContactKind::Official);

        assert!(store.get_contact("nonexistent_stub").await?.is_none());

        // Missing verify_flag in subsequent upsert must NOT erase known official flag/kind.
        store
            .upsert_contact(&Contact {
                wxid: "aifaner383402".into(),
                nickname: "爱范儿".into(),
                remark: String::new(),
                alias: String::new(),
                avatar_url: String::new(),
                verify_flag: None,
                kind: ContactKind::Personal,
                updated_at: 2,
            })
            .await?;
        let oa_after = store.get_contact("aifaner383402").await?.unwrap();
        assert_eq!(oa_after.verify_flag, Some(24));
        assert_eq!(oa_after.kind, ContactKind::Official);
        Ok(())
    }

    #[tokio::test]
    async fn sqlite_delivery_regression() -> Result<()> {
        let store = SqliteStore::connect("sqlite::memory:").await?;
        durable::tests::regression_cases(&store).await
    }

    #[tokio::test]
    async fn split_import_is_read_only_and_once() -> Result<()> {
    use sqlx::Connection;
    let store = SqliteStore::connect("sqlite::memory:").await?;
    // Retain the in-memory database while the importer owns a detached connection.
    let _keep = store.pool.acquire().await?;
    let dir = std::env::temp_dir().join(format!(
        "v6-split-rs-{}-{}",
        std::process::id(),
        Utc::now().timestamp_micros()
    ));
    std::fs::create_dir(&dir)?;
    let path = dir.join("wx2tg.db");
    for (file, statements) in [
        (
            "wx2tg.db",
            vec![
                "CREATE TABLE bind_group(wxId TEXT,chatId INTEGER,name TEXT,alias TEXT,avatarHash TEXT,type INTEGER,isReceive INTEGER,isForwardOthers INTEGER)",
                "INSERT INTO bind_group VALUES('a',-400,'original','','',0,1,0),('b',-600,'conflict','','',0,1,0),('c',-600,'conflict','','',0,1,0)",
                "CREATE TABLE app_settings(name TEXT PRIMARY KEY,value TEXT)",
                "INSERT INTO app_settings VALUES ('k','old')",
            ],
        ),
        (
            "puppet.db",
            vec![
                "CREATE TABLE config(wxid TEXT)",
                "INSERT INTO config VALUES ('sample')",
            ],
        ),
    ] {
        let opts = SqliteConnectOptions::new()
            .filename(dir.join(file))
            .create_if_missing(true);
        let mut conn = sqlx::SqliteConnection::connect_with(&opts).await?;
        for statement in statements {
            sqlx::query(statement).execute(&mut conn).await?;
        }
        conn.close().await?;
    }
    let original = std::fs::read(&path)?;
    split::import(&store.pool, &dir).await?;
    store.sync_legacy_v6_bindings().await?;
    assert_eq!(
        store.discover_legacy_v6_wxid().await?.as_deref(),
        Some("sample")
    );
    assert!(store.get_binding_by_tg(-600, None).await?.is_none());
    assert!(store.is_binding_retired("b").await?);
    assert_eq!(
        store.get_binding_by_tg(-400, None).await?.unwrap().wxid,
        "a"
    );
    assert_eq!(store.get_app_setting("k").await?.as_deref(), Some("old"));
    store.set_app_setting("k", "new").await?;
    split::import(&store.pool, &dir).await?;
    assert_eq!(store.get_app_setting("k").await?.as_deref(), Some("new"));
    assert_eq!(std::fs::read(&path)?, original);
    std::fs::remove_file(path)?;
    std::fs::remove_file(dir.join("puppet.db"))?;
    std::fs::remove_dir(dir)?;
    Ok(())
}

#[tokio::test]
async fn non_channel_tg_message_lookup_resolves_unique_basic_group_only() -> Result<()> {
    let store = SqliteStore::connect("sqlite::memory:").await?;
    let mk = |wx_msg_id: &str, tg_chat_id: i64, tg_message_id: i64| MessageLink {
        wx_msg_id: wx_msg_id.into(),
        wx_conversation_id: "wxid_peer".into(),
        wx_sender_id: "wxid_self".into(),
        wx_client_msg_id: Some(1001),
        tg_chat_id,
        tg_topic_id: None,
        tg_message_id,
        created_at: 1_700_000_000,
    };

    // Unique basic-group link resolves; supergroup/channel link with same msg_id is ignored.
    store.save_message_link(&mk("wx_basic_1", -545_000_001, 6657)).await?;
    store
        .save_message_link(&mk("wx_super_1", -1_001_234_567_890, 6657))
        .await?;
    let found = store
        .find_unique_non_channel_link_by_tg_msg(6657)
        .await?
        .expect("unique basic-group link should resolve");
    assert_eq!(found.wx_msg_id, "wx_basic_1");
    assert_eq!(found.tg_chat_id, -545_000_001);

    // Supergroup-only msg_id must not resolve through non-channel lookup.
    store
        .save_message_link(&mk("wx_super_only", -1_001_234_567_890, 7777))
        .await?;
    assert!(
        store
            .find_unique_non_channel_link_by_tg_msg(7777)
            .await?
            .is_none()
    );

    // Ambiguous basic-group msg_id across two basic groups must fail closed (None).
    store.save_message_link(&mk("wx_ambig_1", -545_000_001, 8888)).await?;
    store.save_message_link(&mk("wx_ambig_2", -545_000_002, 8888)).await?;
    assert!(
        store
            .find_unique_non_channel_link_by_tg_msg(8888)
            .await?
            .is_none()
    );
    Ok(())
    }
}

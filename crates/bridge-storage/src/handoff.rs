//! Automatic crash-safe startup handoff between Node `v6` (`storage/db/*.db`)
//! and Rust `wechat2tg-rs` (`storage/wechat2tg.db`).
//!
//! Protocol (shared with Node `v6`'s `src/util/EngineHandoff.ts`):
//! - Both engines acquire an exclusive OS lock on `<storage>/wechat2tg.db.consumer.lock`.
//! - Both engines read/write `<storage>/.engine-state.json` (`{ version: 1, active: "v6" | "rs", generation, updatedAt }`).
//! - When Rust starts and sees `active == "v6"` (or no ledger yet while `storage/db/wx2tg.db` exists
//!   and `storage/wechat2tg.db` is missing/empty), it backs up `storage/db/`, checkpoints a staging
//!   copy of all v6 SQLite files (safe even after `kill -9` / power loss), imports or refreshes into
//!   a staged `wechat2tg.db`, verifies `PRAGMA quick_check`, and atomically swaps it into place.

use crate::sqlite::{SqliteStore, split};
use crate::{BridgeStore, sqlite_path};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use sqlx::Row;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const ENGINE_STATE_FILE: &str = ".engine-state.json";
const LEGACY_SWITCH_LEDGER: &str = ".wechat2tg-switch-v1.json";
const BACKUP_DIR_NAME: &str = ".handoff-backups";
const MAX_BACKUPS: usize = 3;

const V6_DB_FILES: &[&str] = &[
    "wx2tg.db",
    "webui-messages.db",
    "puppet.db",
    "telegram-outbox.db",
    "red-packets.db",
    "transfers.db",
    "moments.db",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineState {
    pub version: u32,
    pub active: String,
    pub generation: u64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffOutcome {
    NotApplicable,
    Disabled,
    AlreadyRs {
        generation: u64,
    },
    MigratedFromV6 {
        refreshed: bool,
        generation: u64,
        forum_mode: String,
        bindings_imported: usize,
        backup_dir: PathBuf,
    },
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Acquires the shared exclusive OS consumer lock `<db_path>.consumer.lock`
/// before any SQLite file is opened or handed off.
pub fn acquire_sqlite_consumer_lock(db_path: &Path) -> Result<File> {
    let parent = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("create storage dir {}", parent.display()))?;
    let canon_parent = parent.canonicalize().unwrap_or_else(|_| parent.to_path_buf());
    let file_name = db_path
        .file_name()
        .context("invalid SQLite database filename")?;
    let mut lock_name = file_name.to_os_string();
    lock_name.push(".consumer.lock");
    let lock_path = canon_parent.join(lock_name);
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("open consumer lock {}", lock_path.display()))?;
    file.try_lock()
        .context("another bridge (wechat2tg v6 or wechat2tg-rs) is already consuming this storage directory")?;
    Ok(file)
}

pub fn read_engine_state(storage_dir: &Path) -> Option<EngineState> {
    for candidate in [ENGINE_STATE_FILE, LEGACY_SWITCH_LEDGER] {
        let path = storage_dir.join(candidate);
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        let active = val.get("active").and_then(|v| v.as_str())?;
        if active != "v6" && active != "rs" {
            continue;
        }
        let version = val.get("version").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
        let generation = val.get("generation").and_then(|v| v.as_u64()).unwrap_or(0);
        let updated_at = val
            .get("updatedAt")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        return Some(EngineState {
            version,
            active: active.to_owned(),
            generation,
            updated_at,
        });
    }
    None
}

fn rename_replacing(src: &Path, dst: &Path) -> Result<()> {
    let mut last_err = None;
    for attempt in 0..8 {
        match fs::rename(src, dst).or_else(|_| {
            let _ = fs::remove_file(dst);
            fs::rename(src, dst)
        }) {
            Ok(()) => return Ok(()),
            Err(err) => {
                last_err = Some(err);
                if attempt < 7 {
                    std::thread::sleep(Duration::from_millis(25 * (attempt as u64 + 1)));
                }
            }
        }
    }
    Err(last_err.unwrap()).with_context(|| format!("rename {} -> {}", src.display(), dst.display()))
}

pub fn write_engine_state(storage_dir: &Path, active: &str, generation: u64) -> Result<()> {
    fs::create_dir_all(storage_dir)?;
    let now = Utc::now().timestamp();
    let payload = serde_json::json!({
        "version": 1,
        "active": active,
        "generation": generation,
        "updatedAt": now,
    });
    let target = storage_dir.join(ENGINE_STATE_FILE);
    let tmp = storage_dir.join(format!(
        "{ENGINE_STATE_FILE}.{}.{}.tmp",
        std::process::id(),
        Utc::now().timestamp_millis()
    ));
    fs::write(&tmp, serde_json::to_string_pretty(&payload)?)?;
    fs::rename(&tmp, &target).or_else(|_| {
        // Windows rename does not replace an existing file atomically in older std/fs paths.
        let _ = fs::remove_file(&target);
        fs::rename(&tmp, &target)
    })?;
    Ok(())
}

/// Ensures `.engine-state.json` records `active = "rs"` once Rust has successfully opened storage.
pub fn mark_rs_active(database_url: &str) -> Result<()> {
    if !database_url.trim().starts_with("sqlite:") {
        return Ok(());
    }
    let db_path = sqlite_path(database_url)?;
    if db_path == Path::new(":memory:") {
        return Ok(());
    }
    let storage_dir = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let existing = read_engine_state(storage_dir);
    if existing.as_ref().is_some_and(|s| s.active == "rs")
        && storage_dir.join(ENGINE_STATE_FILE).is_file()
    {
        return Ok(());
    }
    let next_gen = existing.map(|s| s.generation.max(1)).unwrap_or(1);
    write_engine_state(storage_dir, "rs", next_gen)
}

fn copy_sqlite_with_sidecars(src_db: &Path, dst_db: &Path) -> Result<()> {
    fs::copy(src_db, dst_db)
        .with_context(|| format!("copy {} -> {}", src_db.display(), dst_db.display()))?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut s = src_db.as_os_str().to_os_string();
        s.push(suffix);
        let src_side = PathBuf::from(s);
        if src_side.is_file() {
            let mut d = dst_db.as_os_str().to_os_string();
            d.push(suffix);
            fs::copy(&src_side, PathBuf::from(d))?;
        }
    }
    Ok(())
}

fn remove_sqlite_sidecars(db_path: &Path) {
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut s = db_path.as_os_str().to_os_string();
        s.push(suffix);
        let _ = fs::remove_file(PathBuf::from(s));
    }
}

async fn checkpoint_sqlite_file(db_path: &Path) -> Result<()> {
    let opts = SqliteConnectOptions::new()
        .filename(db_path)
        .create_if_missing(false)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .with_context(|| format!("open {} for WAL checkpoint", db_path.display()))?;
    // Switching back to DELETE journal mode after TRUNCATE checkpoint flushes both WAL
    // and rollback journals cleanly into the main .db file so immutable read-only ATTACH works.
    let row = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .fetch_one(&pool)
        .await?;
    let busy: i64 = row.try_get(0).unwrap_or(0);
    ensure!(
        busy == 0,
        "SQLite checkpoint busy on {} (is an old bridge still running?)",
        db_path.display()
    );
    let _ = sqlx::query("PRAGMA journal_mode=DELETE")
        .execute(&pool)
        .await;
    pool.close().await;
    remove_sqlite_sidecars(db_path);
    Ok(())
}

fn prune_backups(backup_root: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(backup_root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    while dirs.len() > keep {
        let oldest = dirs.remove(0);
        let _ = fs::remove_dir_all(oldest);
    }
}

fn backup_before_handoff(storage_dir: &Path, rs_db_path: &Path) -> Result<PathBuf> {
    let backup_root = storage_dir.join(BACKUP_DIR_NAME);
    fs::create_dir_all(&backup_root)?;
    let ts = Utc::now().format("%Y%m%d-%H%M%S-%3f");
    let backup_dir = backup_root.join(format!("v6-to-rs-{ts}"));
    let backup_v6 = backup_dir.join("db");
    fs::create_dir_all(&backup_v6)?;
    let v6_dir = storage_dir.join("db");
    for name in V6_DB_FILES {
        let src = v6_dir.join(name);
        if src.is_file() {
            copy_sqlite_with_sidecars(&src, &backup_v6.join(name))?;
        }
    }
    if rs_db_path.is_file() && rs_db_path.metadata()?.len() > 0 {
        copy_sqlite_with_sidecars(rs_db_path, &backup_dir.join("wechat2tg.db"))?;
    }
    prune_backups(&backup_root, MAX_BACKUPS);
    Ok(backup_dir)
}

fn resolve_forum_mode(
    db_mode: Option<&str>,
    env_forum_override: Option<&str>,
    official_topics_env: bool,
) -> String {
    if let Some(m) = env_forum_override {
        let lower = m.trim().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "off" | "official_only" | "categorized" | "unified"
        ) {
            return lower;
        }
    }
    if let Some(m) = db_mode {
        let lower = m.trim().to_ascii_lowercase();
        if lower != "off"
            && matches!(lower.as_str(), "official_only" | "categorized" | "unified")
        {
            return lower;
        }
    }
    if official_topics_env {
        return "official_only".into();
    }
    "off".into()
}

/// Acquires the shared SQLite consumer lock and automatically migrates or refreshes
/// `storage/db/*.db` -> `storage/wechat2tg.db` when the last active engine was Node `v6`.
pub async fn prepare_sqlite_auto_handoff(
    database_url: &str,
    env_forum_override: Option<&str>,
    official_topics_env: Option<bool>,
) -> Result<(Option<File>, HandoffOutcome)> {
    let url = database_url.trim();
    if !url.starts_with("sqlite:") {
        return Ok((None, HandoffOutcome::NotApplicable));
    }
    let db_path = sqlite_path(url)?;
    if db_path == Path::new(":memory:") {
        return Ok((None, HandoffOutcome::NotApplicable));
    }

    let lock = acquire_sqlite_consumer_lock(&db_path)?;

    let disabled = std::env::var("WECHAT2TG_DISABLE_AUTO_HANDOFF")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    if disabled || std::env::var_os("V6_SQLITE_DIR").is_some_and(|s| !s.is_empty()) {
        return Ok((Some(lock), HandoffOutcome::Disabled));
    }

    let storage_dir = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let v6_dir = storage_dir.join("db");
    let v6_main = v6_dir.join("wx2tg.db");

    let state = read_engine_state(storage_dir);
    let rs_has_data = db_path.is_file() && db_path.metadata().map(|m| m.len() > 0).unwrap_or(false);

    let should_migrate_from_v6 = match &state {
        Some(s) => s.active == "v6" && v6_main.is_file(),
        None => v6_main.is_file() && !rs_has_data,
    };

    if !should_migrate_from_v6 {
        let generation = state.map(|s| s.generation).unwrap_or(1);
        return Ok((Some(lock), HandoffOutcome::AlreadyRs { generation }));
    }

    let prev_gen = state.map(|s| s.generation).unwrap_or(0);
    let stage_root = storage_dir.join(format!(
        ".handoff-stage-rs-{}-{}",
        std::process::id(),
        Utc::now().timestamp_millis()
    ));
    let _stage_guard = TempDirGuard(stage_root.clone());
    let stage_v6 = stage_root.join("v6-db");
    fs::create_dir_all(&stage_v6)?;

    // 1. Snapshot backup of existing state before any write.
    let backup_dir = backup_before_handoff(storage_dir, &db_path)?;

    // 2. Copy all v6 SQLite DBs (+ WAL/journal) into staging and checkpoint every copy cleanly.
    for name in V6_DB_FILES {
        let src = v6_dir.join(name);
        if !src.is_file() {
            continue;
        }
        let dst = stage_v6.join(name);
        copy_sqlite_with_sidecars(&src, &dst)?;
        checkpoint_sqlite_file(&dst).await?;
    }

    // 3. Stage the target Rust SQLite DB (fresh import on 1st cutover; in-place refresh on repeat cutovers).
    let stage_rs = stage_root.join("wechat2tg.db");
    let refreshed = rs_has_data;
    if refreshed {
        copy_sqlite_with_sidecars(&db_path, &stage_rs)?;
        checkpoint_sqlite_file(&stage_rs).await?;
    }

    let store = SqliteStore::connect_for_handoff(&stage_rs).await?;
    if refreshed {
        split::refresh(store.pool(), &stage_v6).await?;
    } else {
        split::import(store.pool(), &stage_v6).await?;
    }

    // Normalize any in-flight crashed send/sync rows to `unknown` so killed containers never jam startup.
    for stmt in [
        "UPDATE inbox SET status='unknown' WHERE status='sending'",
        "UPDATE inbox SET telegramstatus='unknown' WHERE telegramstatus='syncing'",
        "UPDATE inbox SET revokestatus='unknown' WHERE revokestatus='revoking'",
        "UPDATE inbox SET revoketelegramstatus='unknown' WHERE revoketelegramstatus='syncing'",
    ] {
        sqlx::query(stmt).execute(store.pool()).await?;
    }

    let db_cfg = store.get_v6_bot_config().await?;
    let env_blob: serde_json::Map<String, serde_json::Value> = store
        .get_app_setting("environment")
        .await?
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let saved_env_str = |key: &str| -> Option<String> {
        env_blob
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let effective_forum_override = match env_forum_override {
        Some(v) if !v.trim().is_empty() => Some(v.to_owned()),
        _ => match saved_env_str("FORUM_TOPICS_MODE") {
            Some(v) => Some(v),
            None => store
                .get_app_setting("FORUM_TOPICS_MODE")
                .await?
                .filter(|v| !v.trim().is_empty()),
        },
    };
    let effective_official_topics = match official_topics_env {
        Some(v) => v,
        None => {
            let saved_flag = saved_env_str("OFFICIAL_ACCOUNT_FORUM_ENABLED")
                .or_else(|| saved_env_str("OFFICIAL_ACCOUNT_TOPICS_ENABLED"));
            let saved_flag = match saved_flag {
                Some(v) => Some(v),
                None => match store
                    .get_app_setting("OFFICIAL_ACCOUNT_FORUM_ENABLED")
                    .await?
                {
                    Some(v) if !v.trim().is_empty() => Some(v),
                    _ => store
                        .get_app_setting("OFFICIAL_ACCOUNT_TOPICS_ENABLED")
                        .await?
                        .filter(|v| !v.trim().is_empty()),
                },
            };
            saved_flag.is_some_and(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
        }
    };
    let forum_mode = resolve_forum_mode(
        db_cfg.as_ref().map(|c| c.forum_topics_mode.as_str()),
        effective_forum_override.as_deref(),
        effective_official_topics,
    );
    let summary = store.import_v6_for_mode(&forum_mode).await?;
    let bindings_imported = summary.bind_group_imported
        + summary.chat_topic_imported
        + summary.official_topic_imported;

    let check: String = sqlx::query_scalar("PRAGMA quick_check")
        .fetch_one(store.pool())
        .await?;
    ensure!(
        check.eq_ignore_ascii_case("ok"),
        "staged wechat2tg.db failed PRAGMA quick_check: {check}"
    );

    let _ = sqlx::query("PRAGMA journal_mode=DELETE")
        .execute(store.pool())
        .await;
    store.checkpoint_offline().await?;
    remove_sqlite_sidecars(&stage_rs);

    // 4. Atomically publish staged wechat2tg.db and update `.engine-state.json`.
    remove_sqlite_sidecars(&db_path);
    rename_replacing(&stage_rs, &db_path)?;
    let generation = prev_gen + 1;
    write_engine_state(storage_dir, "rs", generation)?;

    Ok((
        Some(lock),
        HandoffOutcome::MigratedFromV6 {
            refreshed,
            generation,
            forum_mode,
            bindings_imported,
            backup_dir,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bridge_core::AccountSession;
    use sqlx::sqlite::SqliteJournalMode;

    async fn create_fake_v6_storage(storage_dir: &Path, with_unflushed_wal: bool) -> Result<()> {
        let db_dir = storage_dir.join("db");
        fs::create_dir_all(&db_dir)?;

        // 1. wx2tg.db (in WAL mode, optionally keeping an open connection / WAL data)
        let wx2tg = db_dir.join("wx2tg.db");
        let opts = SqliteConnectOptions::new()
            .filename(&wx2tg)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await?;
        sqlx::query(
            r#"CREATE TABLE configuration (
                id INTEGER PRIMARY KEY, chatId INTEGER, botId INTEGER,
                compression INTEGER DEFAULT 1, useFileHelper INTEGER DEFAULT 1,
                receivePublicAccount INTEGER DEFAULT 1, emojiPicture INTEGER DEFAULT 0,
                selfMessage INTEGER DEFAULT 1, syncWechat INTEGER DEFAULT 1,
                deleteAvatarNotices INTEGER DEFAULT 0, deleteTitleNotices INTEGER DEFAULT 0,
                autoTranscript INTEGER DEFAULT 1, botUiEmoji INTEGER DEFAULT 1,
                autoArchive INTEGER DEFAULT 0, forumTopicsMode TEXT DEFAULT 'off',
                onboardingCompleted INTEGER DEFAULT 1, onlyReceiveOfficialNotify INTEGER DEFAULT 0,
                language TEXT DEFAULT 'zh-CN', aiContextLimit INTEGER DEFAULT 20
            )"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query("INSERT INTO configuration (id, chatId, botId, forumTopicsMode) VALUES (1, 123456, 999999, 'off')")
            .execute(&pool)
            .await?;
        sqlx::query(
            r#"CREATE TABLE bind_group (
                id INTEGER PRIMARY KEY AUTOINCREMENT, wxId TEXT, chatId INTEGER,
                name TEXT, alias TEXT, type INTEGER DEFAULT 0,
                isReceive INTEGER DEFAULT 1, isForwardOthers INTEGER DEFAULT 0,
                avatarHash TEXT, preferStandalone INTEGER DEFAULT 0
            )"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO bind_group (wxId, chatId, name, alias, type, isReceive, isForwardOthers)
             VALUES ('wxid_alice', -1001001, 'Alice', 'Ali', 0, 1, 0),
                    ('room1@chatroom', -1001002, 'Dev Group', '', 1, 1, 1)",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"CREATE TABLE blacklist (
                id INTEGER PRIMARY KEY AUTOINCREMENT, wxId TEXT NOT NULL UNIQUE,
                name TEXT, type INTEGER, note TEXT, source TEXT, createdAt INTEGER, updatedAt INTEGER
            )"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO blacklist (wxId, name, type, note, source, createdAt, updatedAt)
             VALUES ('wxid_spam', 'Spam', 0, 'test', 'manual', 1000, 1000)",
        )
        .execute(&pool)
        .await?;
        sqlx::query("CREATE TABLE app_settings (name TEXT PRIMARY KEY, value TEXT NOT NULL)")
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO app_settings (name, value) VALUES ('environment', '{\"WEBUI_PORT\":\"17863\"}')")
            .execute(&pool)
            .await?;
        if with_unflushed_wal {
            // Disable auto-checkpoint and force writes into -wal, then leave -wal non-empty.
            sqlx::query("PRAGMA wal_autocheckpoint = 0").execute(&pool).await?;
            sqlx::query(
                "INSERT INTO bind_group (wxId, chatId, name, alias, type, isReceive, isForwardOthers)
                 VALUES ('wxid_wal_only', -1001003, 'WalContact', '', 0, 1, 0)",
            )
            .execute(&pool)
            .await?;
            // Simulate crash by copying the -wal while open before pool.close() checkpoints it.
            let wal_bytes = fs::read(db_dir.join("wx2tg.db-wal")).unwrap_or_default();
            assert!(!wal_bytes.is_empty(), "expected non-empty WAL for test");
            let saved_db = fs::read(&wx2tg)?;
            pool.close().await;
            fs::write(&wx2tg, saved_db)?;
            fs::write(db_dir.join("wx2tg.db-wal"), wal_bytes)?;
        } else {
            pool.close().await;
        }

        // 2. webui-messages.db
        let web = db_dir.join("webui-messages.db");
        let wpool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(SqliteConnectOptions::new().filename(&web).create_if_missing(true))
            .await?;
        sqlx::query(
            r#"CREATE TABLE inbox (
                id INTEGER PRIMARY KEY AUTOINCREMENT, requestId TEXT UNIQUE, wxId TEXT NOT NULL,
                remoteId TEXT, senderId TEXT, senderName TEXT, body TEXT NOT NULL,
                direction TEXT NOT NULL, type TEXT, status TEXT NOT NULL, timestamp INTEGER NOT NULL,
                attachmentId TEXT, telegramStatus TEXT, source TEXT, details TEXT,
                telegramTracked INTEGER DEFAULT 0, bodyFormat TEXT, hidden INTEGER DEFAULT 0,
                revokeStatus TEXT DEFAULT 'none', revokeRequestId TEXT, revokedAt INTEGER,
                revokeTelegramStatus TEXT DEFAULT 'none'
            )"#,
        )
        .execute(&wpool)
        .await?;
        sqlx::query(
            "INSERT INTO inbox (wxId, remoteId, senderId, senderName, body, direction, type, status, timestamp, telegramStatus)
             VALUES ('wxid_alice', '10001', 'wxid_alice', 'Alice', 'hello from v6', 'incoming', 'text', 'received', 1700000000, 'synced'),
                    ('wxid_alice', '10002', 'wxid_self', 'Me', 'in-flight crash', 'outgoing', 'text', 'sending', 1700000001, 'syncing')",
        )
        .execute(&wpool)
        .await?;
        wpool.close().await;

        // 3. puppet.db
        let puppet = db_dir.join("puppet.db");
        let ppool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(SqliteConnectOptions::new().filename(&puppet).create_if_missing(true))
            .await?;
        sqlx::query("CREATE TABLE config (wxid TEXT)").execute(&ppool).await?;
        sqlx::query("INSERT INTO config (wxid) VALUES ('wxid_self_demo')")
            .execute(&ppool)
            .await?;
        sqlx::query(
            "CREATE TABLE contact (userName TEXT PRIMARY KEY, nickName TEXT, remark TEXT, alias TEXT, bigHeadImgUrl TEXT, smallHeadImgUrl TEXT, verifyFlag INTEGER)",
        )
        .execute(&ppool)
        .await?;
        sqlx::query(
            "INSERT INTO contact (userName, nickName, remark, alias, verifyFlag) VALUES ('wxid_alice', 'Alice', 'Ali', '', 0)",
        )
        .execute(&ppool)
        .await?;
        ppool.close().await;

        Ok(())
    }

    #[tokio::test]
    async fn auto_handoff_migrates_unflushed_wal_and_supports_repeat_roundtrip() -> Result<()> {
        let tmp = std::env::temp_dir().join(format!(
            "wechat2tg-rs-handoff-test-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _guard = TempDirGuard(tmp.clone());
        create_fake_v6_storage(&tmp, true).await?;

        let db_file = tmp.join("wechat2tg.db");
        let url = format!("sqlite://{}?mode=rwc", db_file.to_string_lossy().replace('\\', "/"));

        // 1. First switch v6 -> rs: must succeed even with non-empty WAL and import wxid_wal_only!
        let (lock1, outcome1) = prepare_sqlite_auto_handoff(&url, None, None).await?;
        assert!(lock1.is_some());
        match &outcome1 {
            HandoffOutcome::MigratedFromV6 {
                refreshed,
                generation,
                bindings_imported,
                backup_dir,
                ..
            } => {
                assert!(!refreshed);
                assert_eq!(*generation, 1);
                assert_eq!(*bindings_imported, 3);
                assert!(backup_dir.join("db/wx2tg.db").is_file());
            }
            other => panic!("unexpected outcome1: {other:?}"),
        }
        drop(lock1);

        let store = SqliteStore::connect(&url).await?;
        assert_eq!(store.get_v6_bot_config().await?.unwrap().chat_id, 123456);
        assert_eq!(store.discover_legacy_v6_wxid().await?.as_deref(), Some("wxid_self_demo"));
        assert!(store.get_binding_by_wxid("wxid_wal_only").await?.is_some());
        assert_eq!(store.list_blacklist().await?.len(), 1);
        // Crashed in-flight row must be normalized to unknown.
        let msgs = store.list_inbox_after(0, 10).await?;
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[1].status, "unknown");
        assert_eq!(msgs[1].telegram_status.as_deref(), Some("unknown"));

        // Save Rust-only session data that MUST survive a repeat v6 -> rs switch!
        store
            .save_session(&AccountSession {
                wxid: "wxid_self_demo".into(),
                nickname: "Demo".into(),
                device_type: "ipad".into(),
                device_id: "device-stable-1".into(),
                device_name: "My iPad".into(),
                updated_at: 1700000010,
            })
            .await?;
        store
            .save_mtproto_session("user", "{\"dc\":5}")
            .await?;
        store.pool().close().await;
        drop(store);

        // 2. Normal Rust restart -> AlreadyRs (no re-import)
        let (lock2, outcome2) = prepare_sqlite_auto_handoff(&url, None, None).await?;
        assert_eq!(outcome2, HandoffOutcome::AlreadyRs { generation: 1 });
        drop(lock2);

        // 3. Simulate Node v6 running next: update `.engine-state.json` to `v6`, delete wxid_wal_only and add wxid_bob in v6 db!
        let wx2tg = tmp.join("db/wx2tg.db");
        let v6pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(SqliteConnectOptions::new().filename(&wx2tg))
            .await?;
        sqlx::query("DELETE FROM bind_group WHERE wxId='wxid_wal_only'")
            .execute(&v6pool)
            .await?;
        sqlx::query(
            "INSERT INTO bind_group (wxId, chatId, name, alias, type, isReceive, isForwardOthers)
             VALUES ('wxid_bob', -1001004, 'Bob', '', 0, 1, 0)",
        )
        .execute(&v6pool)
        .await?;
        v6pool.close().await;
        write_engine_state(&tmp, "v6", 2)?;

        // 4. Repeat switch v6 -> rs: refreshes v6 changes while preserving Rust-only sessions!
        let (lock3, outcome3) = prepare_sqlite_auto_handoff(&url, None, None).await?;
        match &outcome3 {
            HandoffOutcome::MigratedFromV6 {
                refreshed,
                generation,
                bindings_imported,
                ..
            } => {
                assert!(*refreshed);
                assert_eq!(*generation, 3);
                assert_eq!(*bindings_imported, 3);
            }
            other => panic!("unexpected outcome3: {other:?}"),
        }
        drop(lock3);

        let store2 = SqliteStore::connect(&url).await?;
        assert!(store2.get_binding_by_wxid("wxid_bob").await?.is_some());
        assert!(store2.get_binding_by_wxid("wxid_wal_only").await?.is_none());
        // Rust-only session and MTProto session MUST remain intact!
        let sess = store2.get_session().await?.expect("account_session preserved");
        assert_eq!(sess.device_id, "device-stable-1");
        assert_eq!(
            store2.load_mtproto_session("user").await?.as_deref(),
            Some("{\"dc\":5}")
        );
        store2.pool().close().await;
        drop(store2);

        // 5. Concurrent lock check: holding lock prevents a second acquire
        let held = acquire_sqlite_consumer_lock(&db_file)?;
        assert!(acquire_sqlite_consumer_lock(&db_file).is_err());
        drop(held);
        Ok(())
    }
}

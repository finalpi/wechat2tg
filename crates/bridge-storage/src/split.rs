//! Opt-in import from a *stopped, checkpointed copy* of a v6 storage/db directory.
//! The destination is a separate fresh Rust SQLite database. No legacy code,
//! triggers or indexes are executed. Original outbox/payment records are archival.
use anyhow::{Context, Result, ensure};
use sqlx::{Connection, SqliteConnection, SqlitePool};
use std::path::{Path, PathBuf};

const FILES: &[(&str, &str)] = &[
    ("legacy", "wx2tg.db"),
    ("history", "webui-messages.db"),
    ("puppet", "puppet.db"),
    ("jobs", "telegram-outbox.db"),
    ("payments", "red-packets.db"),
    ("transfers_db", "transfers.db"),
    ("moments_db", "moments.db"),
];

pub(super) fn source_dir(target: &Path) -> Result<Option<PathBuf>> {
    if target == Path::new(":memory:") {
        return Ok(None);
    }
    let Some(dir) = std::env::var_os("V6_SQLITE_DIR").filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let dir = PathBuf::from(dir)
        .canonicalize()
        .context("V6_SQLITE_DIR not accessible")?;
    if let Ok(target) = target.canonicalize() {
        for (_, file) in FILES {
            ensure!(
                dir.join(file).canonicalize().ok().as_ref() != Some(&target),
                "Rust SQLite destination must differ from the source snapshot"
            );
        }
    }
    Ok(Some(dir))
}

fn uri(path: &Path) -> Result<String> {
    let path = path.to_str().context("snapshot path must be UTF-8")?;
    let mut path = path
        .strip_prefix(r"\\?\")
        .unwrap_or(path)
        .replace('\\', "/")
        .replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23");
    if cfg!(windows) {
        path.insert(0, '/');
    }
    Ok(format!("file:{path}?mode=ro&immutable=1"))
}

async fn exists(db: &mut SqliteConnection, schema: &str, table: &str) -> Result<bool> {
    Ok(sqlx::query_scalar(&format!(
        "SELECT EXISTS(SELECT 1 FROM {schema}.sqlite_master
        WHERE type='table' AND name=$1)"
    ))
    .bind(table)
    .fetch_one(db)
    .await?)
}

pub(crate) async fn import(pool: &SqlitePool, dir: &Path) -> Result<()> {
    let mut db = pool.acquire().await?.detach();
    // Force a database write lock before checking the marker, so two simultaneous
    // starts cannot both import. Close this connection to detach all snapshots.
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM app_kv WHERE key='v6-split-import-v1')",
    )
    .fetch_one(&mut *tx)
    .await?
    {
        tx.commit().await?;
        return Ok(());
    }
    ensure!(
        dir.join("wx2tg.db").is_file(),
        "V6_SQLITE_DIR must contain wx2tg.db"
    );
    for table in [
        "bindings",
        "retired_bindings",
        "inbox",
        "account_session",
        "app_settings",
        "blacklist",
        "contacts",
        "rooms",
        "rs_outbox",
        "tg_mtproto_sessions",
        "message_links",
        "send_reservations",
    ] {
        let populated: bool =
            sqlx::query_scalar(&format!("SELECT EXISTS(SELECT 1 FROM main.{table})"))
                .fetch_one(&mut *tx)
                .await?;
        ensure!(
            !populated,
            "V6_SQLITE_DIR requires an empty destination ({table})"
        );
    }
    let mut files = 0;
    for &(schema, file) in FILES {
        let path = dir.join(file);
        if !path.is_file() {
            continue;
        }
        for suffix in ["-wal", "-journal"] {
            let side = dir.join(format!("{file}{suffix}"));
            ensure!(
                !side.try_exists()? || side.metadata()?.len() == 0,
                "checkpoint the stopped v6 snapshot before import ({file}{suffix})"
            );
        }
        sqlx::query(&format!("ATTACH DATABASE $1 AS {schema}"))
            .bind(uri(&path)?)
            .execute(&mut *tx)
            .await?;
        files += 1;
        let tables: &[&str] = match schema {
            "legacy" => &[
                "app_settings",
                "configuration",
                "bind_group",
                "message",
                "chat_forum",
                "chat_topic",
                "official_account_forum",
                "official_account_topic",
                "blacklist",
            ],
            "history" => &["inbox", "media", "transcript_media", "telegram_recalls"],
            "jobs" => &["outbox"],
            "payments" => &["red_packets"],
            "transfers_db" => &["transfers"],
            "moments_db" => &["moments_contacts", "moments_posts", "moments_daily"],
            _ => &[],
        };
        for &table in tables {
            if !exists(&mut tx, schema, table).await? {
                continue;
            }
            if table == "inbox" {
                overwrite_projection(&mut tx, "inbox", "history")
                    .await
                    .context("copy v6 inbox")?;
                sqlx::query(
                    "UPDATE main.inbox SET hidden = COALESCE(hidden, 0),
                     revokestatus = COALESCE(NULLIF(revokestatus, ''), 'none'),
                     telegramtracked = COALESCE(telegramtracked, CASE WHEN direction='incoming' THEN 1 ELSE 0 END)",
                )
                .execute(&mut *tx)
                .await?;
                continue;
            }
            // Only constants from the allowlist above may be SQL identifiers.
            match table {
                "app_settings" => {
                    sqlx::query("INSERT INTO main.app_settings (name,value) SELECT name,value FROM legacy.app_settings")
                        .execute(&mut *tx)
                        .await
                        .context("copy v6 app_settings")?;
                }
                "blacklist" => {
                    sqlx::query("INSERT INTO main.blacklist (id,wxId,name,type,note,source,createdAt,updatedAt)
                     SELECT id,wxId,name,type,note,source,createdAt,updatedAt FROM legacy.blacklist")
                        .execute(&mut *tx)
                        .await
                        .context("copy v6 blacklist")?;
                }
                _ => {
                    clone_table_with_schema(&mut tx, schema, table)
                        .await
                        .with_context(|| format!("copy v6 {table}"))?;
                }
            }
        }
        if schema == "puppet" {
            if exists(&mut tx, schema, "config").await? {
                import_puppet_config_kv(&mut tx).await?;
            }
            if exists(&mut tx, schema, "contact").await? {
                sqlx::query("INSERT INTO main.contacts (wxid,nickname,remark,alias,avatar_url,verify_flag,kind,updated_at)
                    SELECT userName,COALESCE(nickName,''),COALESCE(remark,''),COALESCE(alias,''),
                    COALESCE(NULLIF(bigHeadImgUrl,''),smallHeadImgUrl,''),verifyFlag,
                    CASE WHEN userName LIKE '%@openim' THEN 'enterprise'
                        WHEN verifyFlag IS NULL THEN 'unknown'
                        WHEN (verifyFlag & 8) <> 0 THEN 'official' ELSE 'personal' END,unixepoch()
                    FROM puppet.contact WHERE userName<>'' AND userName NOT LIKE '%@chatroom' AND userName NOT LIKE '%@im.chatroom'")
                    .execute(&mut *tx).await?;
            }
            if exists(&mut tx,schema,"contact").await? && sqlx::query_scalar::<_,bool>(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('contact','puppet') WHERE name='officialMenu')").fetch_one(&mut *tx).await? {
                sqlx::query("INSERT INTO main.app_settings(name,value) SELECT 'official-menu:' || userName,officialMenu
                    FROM puppet.contact WHERE userName<>'' AND officialMenu<>'' ON CONFLICT(name) DO NOTHING").execute(&mut *tx).await?;
            }
            if exists(&mut tx,schema,"contact").await? && sqlx::query_scalar::<_,bool>(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('contact','puppet') WHERE name='serviceType')").fetch_one(&mut *tx).await? {
                sqlx::query("INSERT INTO main.app_settings(name,value) SELECT 'official-service-type:' || userName,CAST(serviceType AS TEXT)
                    FROM puppet.contact WHERE userName<>'' AND serviceType IS NOT NULL ON CONFLICT(name) DO NOTHING").execute(&mut *tx).await?;
            }
            if exists(&mut tx, schema, "room").await? {
                sqlx::query("INSERT INTO main.rooms (chatroom_id,name,remark,avatar_url,updated_at)
                    SELECT chatroomId,COALESCE(nickName,''),COALESCE(remark,''),COALESCE(smallHeadImgUrl,''),unixepoch()
                    FROM puppet.room WHERE chatroomId<>''").execute(&mut *tx).await?;
                import_puppet_room_members(&mut tx).await?;
            }
        }
    }
    ensure!(
        exists(&mut tx, "legacy", "configuration").await?
            || exists(&mut tx, "legacy", "bind_group").await?,
        "wx2tg.db has no v6 configuration or binding table"
    );
    if exists(&mut tx, "main", "message").await? {
        for idx in [
            "CREATE INDEX IF NOT EXISTS main.idx_v6_wx ON message(wxMsgId)",
            "CREATE INDEX IF NOT EXISTS main.idx_v6_tg ON message(chatId,tgBotMsgId)",
        ] {
            sqlx::query(idx).execute(&mut *tx).await?;
        }
    }
    sqlx::query("INSERT INTO main.app_kv(key,value,updated_at) VALUES ('v6-split-import-v1','done',unixepoch())")
        .execute(&mut *tx).await?;
    tx.commit().await?;
    tracing::info!(
        files,
        "v6 SQLite snapshots imported; archived legacy operations are not replayed"
    );
    Ok(())
}

async fn clone_table_with_schema(
    tx: &mut SqliteConnection,
    schema: &str,
    table: &str,
) -> Result<()> {
    let create_sql: Option<String> = sqlx::query_scalar(&format!(
        "SELECT sql FROM {schema}.sqlite_master WHERE type='table' AND name=?"
    ))
    .bind(table)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(raw_ddl) = create_sql {
        let mut rewritten = raw_ddl.trim().to_string();
        let upper = rewritten.to_ascii_uppercase();
        if let Some(pos) = upper.find("CREATE TABLE") {
            let after_kw = rewritten[pos + "CREATE TABLE".len()..].trim_start();
            let after_if = if after_kw.to_ascii_uppercase().starts_with("IF NOT EXISTS") {
                after_kw["IF NOT EXISTS".len()..].trim_start()
            } else {
                after_kw
            };
            if let Some(paren_idx) = after_if.find('(') {
                rewritten = format!("CREATE TABLE main.\"{table}\" {}", &after_if[paren_idx..]);
            }
        }
        if sqlx::query(&rewritten).execute(&mut *tx).await.is_ok() {
            sqlx::query(&format!(
                "INSERT INTO main.\"{table}\" SELECT * FROM {schema}.\"{table}\""
            ))
            .execute(&mut *tx)
            .await?;
            let indexes: Vec<String> = sqlx::query_scalar(&format!(
                "SELECT sql FROM {schema}.sqlite_master WHERE type='index' AND tbl_name=? AND sql IS NOT NULL"
            ))
            .bind(table)
            .fetch_all(&mut *tx)
            .await?;
            for idx_sql in indexes {
                let idx_trim = idx_sql.trim();
                let idx_upper = idx_trim.to_ascii_uppercase();
                let rewritten_idx = if idx_upper.starts_with("CREATE UNIQUE INDEX IF NOT EXISTS ") {
                    format!(
                        "CREATE UNIQUE INDEX IF NOT EXISTS main.{}",
                        &idx_trim["CREATE UNIQUE INDEX IF NOT EXISTS ".len()..]
                    )
                } else if idx_upper.starts_with("CREATE UNIQUE INDEX ") {
                    format!(
                        "CREATE UNIQUE INDEX IF NOT EXISTS main.{}",
                        &idx_trim["CREATE UNIQUE INDEX ".len()..]
                    )
                } else if idx_upper.starts_with("CREATE INDEX IF NOT EXISTS ") {
                    format!(
                        "CREATE INDEX IF NOT EXISTS main.{}",
                        &idx_trim["CREATE INDEX IF NOT EXISTS ".len()..]
                    )
                } else if idx_upper.starts_with("CREATE INDEX ") {
                    format!(
                        "CREATE INDEX IF NOT EXISTS main.{}",
                        &idx_trim["CREATE INDEX ".len()..]
                    )
                } else {
                    continue;
                };
                let _ = sqlx::query(&rewritten_idx).execute(&mut *tx).await;
            }
            return Ok(());
        }
    }
    sqlx::query(&format!(
        "CREATE TABLE main.\"{table}\" AS SELECT * FROM {schema}.\"{table}\""
    ))
    .execute(&mut *tx)
    .await?;
    Ok(())
}

async fn table_cols(db: &mut SqliteConnection, schema: &str, table: &str) -> Result<Vec<String>> {
    let rows: Vec<String> = sqlx::query_scalar(&format!(
        "SELECT name FROM pragma_table_info('{table}','{schema}')"
    ))
    .fetch_all(db)
    .await?;
    Ok(rows)
}

async fn overwrite_projection(
    tx: &mut SqliteConnection,
    table: &str,
    schema: &str,
) -> Result<()> {
    let dst_cols = table_cols(tx, "main", table).await?;
    let src_cols = table_cols(tx, schema, table).await?;
    let src_lower: std::collections::HashSet<String> =
        src_cols.iter().map(|c| c.to_ascii_lowercase()).collect();
    let mut common: Vec<String> = dst_cols
        .into_iter()
        .filter(|c| src_lower.contains(&c.to_ascii_lowercase()))
        .collect();
    common.sort();
    ensure!(
        !common.is_empty()
            && common
                .iter()
                .all(|c| c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')),
        "incompatible table columns for {table}"
    );
    let quoted = common
        .iter()
        .map(|c| format!("\"{c}\""))
        .collect::<Vec<_>>()
        .join(",");
    sqlx::query(&format!("DELETE FROM main.\"{table}\""))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!(
        "INSERT INTO main.\"{table}\" ({quoted}) SELECT {quoted} FROM {schema}.\"{table}\""
    ))
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Refreshes an existing Rust SQLite database from a checkpointed v6 `storage/db` snapshot
/// after a v6 -> rs -> v6 -> rs round-trip, preserving Rust-only sessions and receipts.
pub(crate) async fn refresh(pool: &SqlitePool, dir: &Path) -> Result<()> {
    let mut db = pool.acquire().await?.detach();
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    ensure!(
        dir.join("wx2tg.db").is_file(),
        "v6 snapshot must contain wx2tg.db"
    );

    let mut attached = Vec::new();
    for &(schema, file) in FILES {
        let path = dir.join(file);
        if !path.is_file() {
            continue;
        }
        for suffix in ["-wal", "-journal"] {
            let side = dir.join(format!("{file}{suffix}"));
            ensure!(
                !side.try_exists()? || side.metadata()?.len() == 0,
                "checkpoint the stopped v6 snapshot before refresh ({file}{suffix})"
            );
        }
        sqlx::query(&format!("ATTACH DATABASE $1 AS {schema}"))
            .bind(uri(&path)?)
            .execute(&mut *tx)
            .await?;
        attached.push(schema);
    }

    // 1. Refresh mutable v6 config/settings/blacklist tables
    if attached.contains(&"legacy") {
        for table in ["configuration", "app_settings", "blacklist"] {
            if exists(&mut tx, "legacy", table).await? {
                if exists(&mut tx, "main", table).await? {
                    overwrite_projection(&mut tx, table, "legacy").await?;
                } else {
                    clone_table_with_schema(&mut tx, "legacy", table).await?;
                }
            }
        }
        for table in [
            "bind_group",
            "chat_topic",
            "official_account_topic",
            "chat_forum",
            "official_account_forum",
            "message",
        ] {
            sqlx::query(&format!("DROP TABLE IF EXISTS main.\"{table}\""))
                .execute(&mut *tx)
                .await?;
            if exists(&mut tx, "legacy", table).await? {
                clone_table_with_schema(&mut tx, "legacy", table).await?;
            }
        }
        if exists(&mut tx, "main", "message").await? {
            for idx in [
                "CREATE INDEX IF NOT EXISTS main.idx_v6_wx ON message(wxMsgId)",
                "CREATE INDEX IF NOT EXISTS main.idx_v6_tg ON message(chatId,tgBotMsgId)",
            ] {
                sqlx::query(idx).execute(&mut *tx).await?;
            }
        }
    }

    // 2. Refresh WebUI inbox and auxiliary media tables
    if attached.contains(&"history") {
        if exists(&mut tx, "history", "inbox").await? {
            overwrite_projection(&mut tx, "inbox", "history").await?;
            sqlx::query(
                "UPDATE main.inbox SET hidden = COALESCE(hidden, 0),
                 revokestatus = COALESCE(NULLIF(revokestatus, ''), 'none'),
                 telegramtracked = COALESCE(telegramtracked, CASE WHEN direction='incoming' THEN 1 ELSE 0 END)",
            )
            .execute(&mut *tx)
            .await?;
        }
        for table in ["media", "transcript_media", "telegram_recalls"] {
            sqlx::query(&format!("DROP TABLE IF EXISTS main.\"{table}\""))
                .execute(&mut *tx)
                .await?;
            if exists(&mut tx, "history", table).await? {
                clone_table_with_schema(&mut tx, "history", table).await?;
            }
        }
    }

    // 3. Refresh legacy archive tables (outbox, red_packets, transfers, moments)
    for &(schema, table) in &[
        ("jobs", "outbox"),
        ("payments", "red_packets"),
        ("transfers_db", "transfers"),
    ] {
        if attached.contains(&schema) && exists(&mut tx, schema, table).await? {
            sqlx::query(&format!("DROP TABLE IF EXISTS main.\"{table}\""))
                .execute(&mut *tx)
                .await?;
            clone_table_with_schema(&mut tx, schema, table).await?;
        }
    }
    if attached.contains(&"moments_db") {
        for table in ["moments_contacts", "moments_daily", "moments_posts"] {
            if exists(&mut tx, "moments_db", table).await? {
                sqlx::query(&format!("DROP TABLE IF EXISTS main.\"{table}\""))
                    .execute(&mut *tx)
                    .await?;
                clone_table_with_schema(&mut tx, "moments_db", table).await?;
            }
        }
        sqlx::query(
            "DELETE FROM main.app_kv WHERE key LIKE 'moments-daily:%' OR key LIKE 'moments:%'
             OR key LIKE 'moments-imported:%' OR key LIKE 'moments-cursor:%' OR key LIKE 'moments-daily-cursor:%'",
        )
        .execute(&mut *tx)
        .await?;
    }

    // 4. Retire old Rust routes and clear tombstones for wxIds currently active in v6
    // so `import_v6_for_mode` rebuilds exact v6 routes while keeping deleted routes retired.
    sqlx::query(
        "INSERT OR REPLACE INTO main.retired_bindings (wxid,tg_chat_id,tg_topic_id,reason)
         SELECT wxid,tg_chat_id,tg_topic_id,'v6 removed' FROM main.bindings",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM main.bindings")
        .execute(&mut *tx)
        .await?;
    for table in ["bind_group", "chat_topic", "official_account_topic"] {
        if exists(&mut tx, "main", table).await? {
            sqlx::query(&format!(
                "DELETE FROM main.retired_bindings WHERE wxid IN (SELECT \"wxId\" FROM main.\"{table}\" WHERE \"wxId\" <> '' AND \"chatId\" <> 0)"
            ))
            .execute(&mut *tx)
            .await?;
        }
    }
    if exists(&mut tx, "main", "rs_outbox").await? {
        sqlx::query(
            "UPDATE main.rs_outbox SET status = 'cancelled', updated_at = unixepoch()
             WHERE status IN ('pending', 'sending')",
        )
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "DELETE FROM main.app_kv
         WHERE key LIKE 'forum:%'
            OR key LIKE 'active-topic:%'
            OR key = 'official_forum_chat_id'
            OR key LIKE 'rp-state:%'
            OR key LIKE 'prefer-standalone:%'",
    )
    .execute(&mut *tx)
    .await?;

    // 5. Refresh directory and wxid/device fingerprint from puppet.db
    if attached.contains(&"puppet") {
        if exists(&mut tx, "puppet", "config").await? {
            import_puppet_config_kv(&mut tx).await?;
        }
        if exists(&mut tx, "puppet", "contact").await? {
            sqlx::query(
                "DELETE FROM main.contacts WHERE NOT EXISTS (SELECT 1 FROM puppet.contact WHERE userName=main.contacts.wxid)",
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM main.app_settings WHERE name LIKE 'official-menu:%'")
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "INSERT OR REPLACE INTO main.contacts (wxid,nickname,remark,alias,avatar_url,verify_flag,kind,updated_at)
                 SELECT userName,COALESCE(nickName,''),COALESCE(remark,''),COALESCE(alias,''),
                 COALESCE(NULLIF(bigHeadImgUrl,''),smallHeadImgUrl,''),verifyFlag,
                 CASE WHEN userName LIKE '%@openim' THEN 'enterprise'
                      WHEN verifyFlag IS NULL THEN 'unknown'
                      WHEN (verifyFlag & 8) <> 0 THEN 'official' ELSE 'personal' END,unixepoch()
                 FROM puppet.contact WHERE userName<>'' AND userName NOT LIKE '%@chatroom' AND userName NOT LIKE '%@im.chatroom'",
            )
            .execute(&mut *tx)
            .await?;
            if sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('contact','puppet') WHERE name='officialMenu')",
            )
            .fetch_one(&mut *tx)
            .await?
            {
                sqlx::query(
                    "INSERT OR REPLACE INTO main.app_settings(name,value)
                     SELECT 'official-menu:' || userName,officialMenu
                     FROM puppet.contact WHERE userName<>'' AND officialMenu<>''",
                )
                .execute(&mut *tx)
                .await?;
            }
            if sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('contact','puppet') WHERE name='serviceType')",
            )
            .fetch_one(&mut *tx)
            .await?
            {
                sqlx::query("DELETE FROM main.app_settings WHERE name LIKE 'official-service-type:%'")
                    .execute(&mut *tx)
                    .await?;
                sqlx::query(
                    "INSERT OR REPLACE INTO main.app_settings(name,value)
                     SELECT 'official-service-type:' || userName,CAST(serviceType AS TEXT)
                     FROM puppet.contact WHERE userName<>'' AND serviceType IS NOT NULL",
                )
                .execute(&mut *tx)
                .await?;
            }
        }
        if exists(&mut tx, "puppet", "room").await? {
            sqlx::query(
                "DELETE FROM main.rooms WHERE NOT EXISTS (SELECT 1 FROM puppet.room WHERE chatroomId=main.rooms.chatroom_id)",
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "DELETE FROM main.room_members WHERE chatroom_id NOT IN (SELECT chatroom_id FROM main.rooms)",
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT OR REPLACE INTO main.rooms (chatroom_id,name,remark,avatar_url,updated_at)
                 SELECT chatroomId,COALESCE(nickName,''),COALESCE(remark,''),COALESCE(smallHeadImgUrl,''),unixepoch()
                 FROM puppet.room WHERE chatroomId<>''",
            )
            .execute(&mut *tx)
            .await?;
            import_puppet_room_members(&mut tx).await?;
        }
    }

    sqlx::query(
        "INSERT INTO main.app_kv(key,value,updated_at) VALUES ('v6-split-import-v1','done',unixepoch())
         ON CONFLICT(key) DO UPDATE SET value='done', updated_at=unixepoch()",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn import_puppet_config_kv(tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>) -> Result<()> {
    for (col, key) in [
        ("wxid", "v6-wxid"),
        ("deviceId", "v6-device-id"),
        ("DeviceName", "v6-device-name"),
        ("DeviceType", "v6-device-type"),
    ] {
        let has_col: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('config','puppet') WHERE name=?)",
        )
        .bind(col)
        .fetch_one(&mut **tx)
        .await?;
        if !has_col {
            continue;
        }
        sqlx::query(&format!(
            "INSERT INTO main.app_kv (key,value,updated_at)
             SELECT ?,TRIM(\"{col}\"),unixepoch() FROM puppet.config
             WHERE \"{col}\" IS NOT NULL AND TRIM(\"{col}\")<>'' LIMIT 1
             ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at"
        ))
        .bind(key)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn import_puppet_room_members(tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>) -> Result<()> {
    let has_col: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('room','puppet') WHERE name='memberList')",
    )
    .fetch_one(&mut **tx)
    .await?;
    if !has_col {
        return Ok(());
    }
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT chatroomId, memberList FROM puppet.room WHERE chatroomId<>'' AND memberList IS NOT NULL AND memberList<>''",
    )
    .fetch_all(&mut **tx)
    .await?;
    for (room_id, raw_json) in rows {
        let Ok(serde_json::Value::Array(list)) = serde_json::from_str::<serde_json::Value>(&raw_json)
        else {
            continue;
        };
        sqlx::query("DELETE FROM main.room_members WHERE chatroom_id = ?")
            .bind(&room_id)
            .execute(&mut **tx)
            .await?;
        for item in list {
            let (member_wxid, nick, display) = if let Some(raw_str) = item.as_str() {
                (raw_str.trim(), "", "")
            } else if let Some(raw_str) = item.get("string").and_then(|v| v.as_str()) {
                (raw_str.trim(), "", "")
            } else {
                let id = item
                    .get("UserName")
                    .or_else(|| item.get("userName"))
                    .or_else(|| item.get("wxid"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let n = item
                    .get("NickName")
                    .or_else(|| item.get("nickName"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let d = item
                    .get("DisplayName")
                    .or_else(|| item.get("displayName"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                (id, n, d)
            };
            if member_wxid.is_empty() {
                continue;
            }
            let final_nick = if !nick.is_empty() {
                nick.to_string()
            } else {
                sqlx::query_scalar::<_, String>(
                    "SELECT COALESCE(NULLIF(remark,''), nickname, '') FROM main.contacts WHERE wxid = ? LIMIT 1",
                )
                .bind(member_wxid)
                .fetch_optional(&mut **tx)
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
            };
            let nick = final_nick.as_str();
            sqlx::query(
                "INSERT OR REPLACE INTO main.room_members (chatroom_id, wxid, nickname, display_name)
                 VALUES (?, ?, ?, ?)",
            )
            .bind(&room_id)
            .bind(member_wxid)
            .bind(nick)
            .bind(display)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

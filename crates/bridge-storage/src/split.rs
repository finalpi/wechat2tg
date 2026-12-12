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

pub(super) async fn import(pool: &SqlitePool, dir: &Path) -> Result<()> {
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
            // Only constants from the allowlist above may be SQL identifiers.
            let statement=match table {
                "app_settings"=>"INSERT INTO main.app_settings (name,value) SELECT name,value FROM legacy.app_settings".into(),
                "blacklist"=>"INSERT INTO main.blacklist (id,wxId,name,type,note,source,createdAt,updatedAt)
                     SELECT id,wxId,name,type,note,source,createdAt,updatedAt FROM legacy.blacklist".into(),
                "inbox"=>"INSERT INTO main.inbox (id,requestid,wxid,remoteid,senderid,sendername,body,direction,type,
                    status,timestamp,attachmentid,telegramstatus,source,details,telegramtracked,bodyformat,hidden,revokestatus,
                    revokerequestid,revokedat,revoketelegramstatus)
                    SELECT id,requestid,wxid,remoteid,senderid,sendername,body,direction,type,
                    status,timestamp,attachmentid,telegramstatus,source,details,telegramtracked,bodyformat,COALESCE(hidden,0),
                    revokestatus,revokerequestid,revokedat,revoketelegramstatus FROM history.inbox".into(),
                _=>format!("CREATE TABLE main.{table} AS SELECT * FROM {schema}.{table}"),
            };
            sqlx::query(&statement)
                .execute(&mut *tx)
                .await
                .with_context(|| format!("copy v6 {table}"))?;
        }
        if schema == "puppet" {
            if exists(&mut tx, schema, "config").await? {
                sqlx::query(
                    "INSERT INTO main.app_kv (key,value,updated_at)
                    SELECT 'v6-wxid',wxid,unixepoch() FROM puppet.config WHERE wxid<>'' LIMIT 1",
                )
                .execute(&mut *tx)
                .await?;
            }
            if exists(&mut tx, schema, "contact").await? {
                sqlx::query("INSERT INTO main.contacts (wxid,nickname,remark,alias,avatar_url,verify_flag,kind,updated_at)
                    SELECT userName,COALESCE(nickName,''),COALESCE(remark,''),COALESCE(alias,''),
                    COALESCE(NULLIF(bigHeadImgUrl,''),smallHeadImgUrl,''),verifyFlag,
                    CASE WHEN userName LIKE '%@openim' THEN 'enterprise'
                        WHEN (verifyFlag & 8) <> 0 THEN 'official' ELSE 'personal' END,unixepoch()
                    FROM puppet.contact WHERE userName<>'' AND userName NOT LIKE '%@chatroom'")
                    .execute(&mut *tx).await?;
            }
            if exists(&mut tx,schema,"contact").await? && sqlx::query_scalar::<_,bool>(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('contact','puppet') WHERE name='officialMenu')").fetch_one(&mut *tx).await? {
                sqlx::query("INSERT INTO main.app_settings(name,value) SELECT 'official-menu:' || userName,officialMenu
                    FROM puppet.contact WHERE userName<>'' AND officialMenu<>'' ON CONFLICT(name) DO NOTHING").execute(&mut *tx).await?;
            }
            if exists(&mut tx, schema, "room").await? {
                sqlx::query("INSERT INTO main.rooms (chatroom_id,name,remark,avatar_url,updated_at)
                    SELECT chatroomId,COALESCE(nickName,''),COALESCE(remark,''),COALESCE(smallHeadImgUrl,''),unixepoch()
                    FROM puppet.room WHERE chatroomId<>''").execute(&mut *tx).await?;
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
            "CREATE INDEX main.idx_v6_wx ON message(wxMsgId)",
            "CREATE INDEX main.idx_v6_tg ON message(chatId,tgBotMsgId)",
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

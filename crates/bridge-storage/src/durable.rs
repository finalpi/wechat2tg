//! Shared SQLite/PostgreSQL transaction semantics. Each backend includes this module
//! with a concrete DB type, so SQLx still checks all of the bindings for both engines.
use super::{DB, PREFIX, Store, map_inbox};
use crate::{NewOutboxItem, SendReservation};
use anyhow::{Result, ensure};
use bridge_core::{Binding, InboxMessage, V6ImportSummary};
use chrono::Utc;
use sqlx::{Pool, Row, Transaction};

// Legacy imports can mix milliseconds and seconds. Keep the stored values
// intact, but comparisons and protocol timestamps must always use seconds.
pub(super) fn seconds(ts: i64) -> i64 {
    if ts > 100_000_000_000 { ts / 1000 } else { ts }
}

type Tx<'a> = Transaction<'a, DB>;

/// Only the compile-time schema name is interpolated. All values are bound.
fn sql(template: &str) -> String {
    template.replace("rs.", PREFIX)
}

async fn write_transaction(pool: &Pool<DB>) -> Result<Tx<'_>> {
    let mut tx = pool.begin().await?;
    // First statement obtains a SQLite write lock, or a PG row lock. Serialize rare
    // multi-statement route changes across all processes sharing the database.
    sqlx::query(&sql(
        "INSERT INTO rs.app_kv (key, value, updated_at) VALUES ('binding-lock', '', 0)
        ON CONFLICT (key) DO UPDATE SET updated_at=0",
    ))
    .execute(&mut *tx)
    .await?;
    Ok(tx)
}

pub(super) async fn migrate(pool: &Pool<DB>) -> Result<()> {
    let mut tx = write_transaction(pool).await?;
    for stmt in [
        "CREATE TABLE IF NOT EXISTS rs.retired_bindings (
           wxid TEXT PRIMARY KEY, tg_chat_id BIGINT NOT NULL, tg_topic_id BIGINT, reason TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS rs.send_reservations (
           request_id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, response TEXT, created_at BIGINT NOT NULL)",
        // Never silently delete conflicting legacy history: migration aborts
        // with the named index and requires reconciliation on an offline copy.
        "CREATE UNIQUE INDEX IF NOT EXISTS rs_inbox_request_uniq ON inbox(requestid)",
        "CREATE UNIQUE INDEX IF NOT EXISTS rs_inbox_remote_uniq ON inbox(wxid,remoteid)",
        "CREATE UNIQUE INDEX IF NOT EXISTS inbox_revoke_request ON inbox(revokerequestid)",
        "UPDATE inbox SET telegramtracked=1 WHERE direction='incoming' AND telegramtracked IS NULL",
        "UPDATE inbox SET telegramstatus='pending' WHERE telegramstatus='queued'",
        "UPDATE inbox SET revokestatus='none' WHERE revokestatus IS NULL",
        // Do not choose a winner when both WeChat contacts were mapped to a single
        // destination before this migration. Retain the pair for manual resolution.
        "INSERT INTO rs.retired_bindings (wxid,tg_chat_id,tg_topic_id,reason)
           SELECT wxid,tg_chat_id,tg_topic_id,'ambiguous' FROM rs.bindings
           WHERE (tg_chat_id,COALESCE(tg_topic_id,0)) IN (
             SELECT tg_chat_id,COALESCE(tg_topic_id,0) FROM rs.bindings
             GROUP BY tg_chat_id,COALESCE(tg_topic_id,0) HAVING COUNT(*) > 1)
           ON CONFLICT (wxid) DO NOTHING",
        "DELETE FROM rs.bindings WHERE wxid IN (SELECT wxid FROM rs.retired_bindings)",
        "CREATE TABLE IF NOT EXISTS rs.legacy_unknown_receipts (
           wxid TEXT NOT NULL, remote_id TEXT NOT NULL, PRIMARY KEY(wxid,remote_id))",
        "CREATE INDEX IF NOT EXISTS idx_rs_message_state ON rs.rs_outbox(wx_conversation_id,wx_msg_id,status)",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_rs_destination ON rs.bindings (tg_chat_id,COALESCE(tg_topic_id,0))",
        "UPDATE rs.rs_outbox SET payload_json = '' WHERE status = 'sent' AND payload_json <> ''",
        "UPDATE inbox SET timestamp = timestamp / 1000 WHERE timestamp > 100000000000",
        "CREATE INDEX IF NOT EXISTS idx_inbox_visible_wxid_ts ON inbox (wxid, timestamp DESC, id DESC) WHERE COALESCE(hidden, 0) = 0",
        "CREATE INDEX IF NOT EXISTS idx_inbox_unsynced ON inbox (wxid, telegramstatus, id) WHERE COALESCE(hidden, 0) = 0 AND COALESCE(revokestatus, 'none') <> 'revoked' AND COALESCE(telegramtracked, 0) = 1 AND telegramstatus IN ('syncing', 'failed', 'unknown', 'pending')",
    ] {
        let affected = sqlx::query(&sql(stmt)).execute(&mut *tx).await?.rows_affected();
        if stmt.starts_with("INSERT INTO rs.retired_bindings") && affected != 0 {
            tracing::warn!(affected, "ambiguous Telegram routes quarantined, explicit rebind required");
        }
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn upsert_binding(pool: &Pool<DB>, b: &Binding) -> Result<()> {
    ensure!(
        !b.wxid.trim().is_empty() && b.tg_chat_id != 0 && b.tg_topic_id.is_none_or(|id| id > 0),
        "invalid binding destination"
    );
    let mut tx = write_transaction(pool).await?;
    sqlx::query(&sql(
        "INSERT INTO rs.retired_bindings (wxid,tg_chat_id,tg_topic_id,reason)
        SELECT wxid,tg_chat_id,tg_topic_id,'displaced' FROM rs.bindings
        WHERE tg_chat_id=$1 AND COALESCE(tg_topic_id,0)=$2 AND wxid<>$3
        ON CONFLICT (wxid) DO NOTHING",
    ))
    .bind(b.tg_chat_id)
    .bind(b.tg_topic_id.unwrap_or(0))
    .bind(&b.wxid)
    .execute(&mut *tx)
    .await?;
    sqlx::query(&sql("DELETE FROM rs.bindings
        WHERE tg_chat_id=$1 AND COALESCE(tg_topic_id,0)=$2 AND wxid<>$3"))
    .bind(b.tg_chat_id)
    .bind(b.tg_topic_id.unwrap_or(0))
    .bind(&b.wxid)
    .execute(&mut *tx)
    .await?;
    sqlx::query(&sql("DELETE FROM rs.retired_bindings WHERE wxid=$1"))
        .bind(&b.wxid)
        .execute(&mut *tx)
        .await?;
    sqlx::query(&sql("INSERT INTO rs.bindings
        (wxid,tg_chat_id,tg_topic_id,title,is_room,enabled,forward_others,avatar_hash,updated_at)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)
        ON CONFLICT (wxid) DO UPDATE SET tg_chat_id=excluded.tg_chat_id,
        tg_topic_id=excluded.tg_topic_id,title=excluded.title,is_room=excluded.is_room,
        enabled=excluded.enabled,forward_others=excluded.forward_others,
        avatar_hash=excluded.avatar_hash,updated_at=excluded.updated_at"))
    .bind(&b.wxid)
    .bind(b.tg_chat_id)
    .bind(b.tg_topic_id)
    .bind(&b.title)
    .bind(b.is_room)
    .bind(b.enabled)
    .bind(b.forward_others)
    .bind(&b.avatar_hash)
    .bind(b.updated_at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub(super) async fn delete_binding(pool: &Pool<DB>, wxid: &str) -> Result<bool> {
    let mut tx = write_transaction(pool).await?;
    sqlx::query(&sql(
        "INSERT INTO rs.retired_bindings (wxid,tg_chat_id,tg_topic_id,reason)
        SELECT wxid,tg_chat_id,tg_topic_id,'unbound' FROM rs.bindings WHERE wxid=$1
        ON CONFLICT (wxid) DO NOTHING",
    ))
    .bind(wxid)
    .execute(&mut *tx)
    .await?;
    let res = sqlx::query(&sql("DELETE FROM rs.bindings WHERE wxid=$1"))
        .bind(wxid)
        .execute(&mut *tx)
        .await?;
    let standalone_key = format!("route:standalone:{wxid}");
    let _ = sqlx::query(&sql("DELETE FROM rs.app_kv WHERE key=$1"))
        .bind(&standalone_key)
        .execute(&mut *tx)
        .await;
    tx.commit().await?;
    Ok(res.rows_affected() > 0)
}

pub(super) async fn update_binding(pool: &Pool<DB>, b: &Binding) -> Result<()> {
    let affected=sqlx::query(&sql("UPDATE rs.bindings SET title=$1,enabled=$2,forward_others=$3,
        avatar_hash=$4,updated_at=$5 WHERE wxid=$6 AND tg_chat_id=$7 AND COALESCE(tg_topic_id,0)=$8"))
        .bind(&b.title).bind(b.enabled).bind(b.forward_others).bind(&b.avatar_hash)
        .bind(b.updated_at).bind(&b.wxid).bind(b.tg_chat_id).bind(b.tg_topic_id.unwrap_or(0))
        .execute(pool).await?.rows_affected();
    ensure!(affected == 1, "binding was removed or moved");
    Ok(())
}

pub(super) async fn import(store: &Store, mode: &str) -> Result<V6ImportSummary> {
    ensure!(
        matches!(mode, "off" | "official_only" | "categorized" | "unified"),
        "unsupported forum mode"
    );
    let groups = store.table_exists("bind_group").await?;
    let topics = mode != "off" && store.table_exists("chat_topic").await?;
    let official = mode != "off" && store.table_exists("official_account_topic").await?;
    let forum = store.table_exists("chat_forum").await?;
    let oa_forum = store.table_exists("official_account_forum").await?;
    let jobs = store.table_exists("outbox").await?
        && store.has_field("outbox", "conversation").await?
        && store.has_field("outbox", "remoteid").await?
        && store.has_field("outbox", "state").await?;
    if !groups && !topics && !official && !forum && !oa_forum && !jobs {
        return Ok(V6ImportSummary::default());
    }
    let prefer_standalone = groups && store.has_standalone_flag().await?;
    let has_avatar_dhash = groups && store.has_field("bind_group", "avatarDHash").await?;
    let mut tx = write_transaction(&store.pool).await?;
    if jobs {
        // Old v6 jobs can be retained beyond inbox expiry. A later callback
        // with the same message ID must not turn an unknown outcome into a retry.
        sqlx::query(&sql(
            "INSERT INTO rs.legacy_unknown_receipts(wxid,remote_id)
            SELECT DISTINCT conversation,remoteid FROM outbox WHERE state='unknown'
            AND conversation<>'' AND remoteid NOT IN ('','0')
            ON CONFLICT(wxid,remote_id) DO NOTHING",
        ))
        .execute(&mut *tx)
        .await?;
        sqlx::query(&sql(
            "UPDATE inbox SET telegramstatus='unknown',telegramtracked=1
            WHERE (wxid,remoteid) IN (SELECT wxid,remote_id FROM rs.legacy_unknown_receipts)
            AND COALESCE(telegramstatus,'') NOT IN ('synced','excluded','unknown')
            AND COALESCE(revokestatus,'')<>'revoked' AND NOT EXISTS (
                SELECT 1 FROM rs.rs_outbox o WHERE o.wx_conversation_id=inbox.wxid
                AND o.wx_msg_id=inbox.remoteid)",
        ))
        .execute(&mut *tx)
        .await?;
    }
    if forum {
        sqlx::query(&sql(r#"INSERT INTO rs.app_kv (key,value,updated_at)
            SELECT 'forum:' || category,CAST("chatId" AS TEXT),$1 FROM chat_forum
            WHERE "creationStatus"='ready' AND "chatId"<0
            AND category IN ('contact','room','official','unified') ON CONFLICT(key) DO NOTHING"#))
        .bind(Utc::now().timestamp())
        .execute(&mut *tx)
        .await?;
    }
    if oa_forum {
        let now_ts = Utc::now().timestamp();
        sqlx::query(&sql(r#"INSERT INTO rs.app_kv (key,value,updated_at)
            SELECT 'official_forum_chat_id',CAST("chatId" AS TEXT),$1 FROM official_account_forum
            WHERE "creationStatus"='ready' AND "chatId"<0 ON CONFLICT(key) DO NOTHING"#))
        .bind(now_ts)
        .execute(&mut *tx)
        .await?;
        sqlx::query(&sql(r#"INSERT INTO rs.app_kv (key,value,updated_at)
            SELECT 'forum:official',CAST("chatId" AS TEXT),$1 FROM official_account_forum
            WHERE "creationStatus"='ready' AND "chatId"<0 ON CONFLICT(key) DO NOTHING"#))
        .bind(now_ts)
        .execute(&mut *tx)
        .await?;
    }
    // Staging is private to this connection and dropped before commit. The original
    // v6 tables are read-only. A newer Rust binding or a tombstone always wins.
    sqlx::query(
        "CREATE TEMPORARY TABLE rs_import_candidates (
        wxid TEXT, tg_chat_id BIGINT, tg_topic_id BIGINT, title TEXT, is_room BOOLEAN,
        enabled BOOLEAN, forward_others BOOLEAN, avatar_hash TEXT, origin TEXT, priority INTEGER)",
    )
    .execute(&mut *tx)
    .await?;
    if groups {
        let priority = if prefer_standalone {
            r#"CASE WHEN "preferStandalone" THEN 4 ELSE 1 END"#
        } else {
            "1"
        };
        let avatar_expr = if has_avatar_dhash {
            r#"COALESCE(NULLIF(TRIM("avatarDHash"),''),"avatarHash",'')"#
        } else {
            r#"COALESCE("avatarHash",'')"#
        };
        sqlx::query(&format!(
            r#"INSERT INTO rs_import_candidates
            SELECT "wxId","chatId",NULL,COALESCE(NULLIF(TRIM(alias),''),name,''),
            (type=1 OR "wxId" LIKE '%@chatroom' OR "wxId" LIKE '%@im.chatroom'),"isReceive","isForwardOthers",
            {avatar_expr},'group',{priority}
            FROM bind_group WHERE "wxId"<>'' AND "chatId"<>0"#
        ))
        .execute(&mut *tx)
        .await?;
        if prefer_standalone {
            let _ = sqlx::query(&sql(
                r#"INSERT INTO rs.app_kv(key,value,updated_at)
                   SELECT 'prefer-standalone:' || "wxId",'1',0
                   FROM bind_group WHERE "wxId"<>'' AND "preferStandalone"
                   ON CONFLICT(key) DO NOTHING"#,
            ))
            .execute(&mut *tx)
            .await;
        }
    }
    if topics {
        sqlx::query(
            r#"INSERT INTO rs_import_candidates
            SELECT "wxId","chatId","threadId",COALESCE(NULLIF(TRIM(alias),''),name,''),
            (type=1 OR "wxId" LIKE '%@chatroom'),"isReceive","isForwardOthers",'','topic',3
            FROM chat_topic WHERE "wxId"<>'' AND "chatId"<>0 AND "threadId">1 AND status='ready'
            AND ($1<>'official_only' OR (category='official' AND type=0 AND "wxId" NOT LIKE '%@openim'))"#,
        ).bind(mode)
        .execute(&mut *tx)
        .await?;
    }
    if official {
        sqlx::query(r#"INSERT INTO rs_import_candidates
            SELECT "wxId","chatId","threadId",COALESCE(name,''),false,"isReceive","isForwardOthers",'','official',2
            FROM official_account_topic WHERE "wxId"<>'' AND "chatId"<>0 AND "threadId">1 AND status='ready'"#)
            .execute(&mut *tx).await?;
    }
    for stmt in [
        "DELETE FROM rs_import_candidates WHERE wxid IN (SELECT wxid FROM rs.bindings)
          OR wxid IN (SELECT wxid FROM rs.retired_bindings)
          OR priority < (SELECT MAX(c.priority) FROM rs_import_candidates c WHERE c.wxid=rs_import_candidates.wxid)",
        "INSERT INTO rs.retired_bindings (wxid,tg_chat_id,tg_topic_id,reason)
          SELECT DISTINCT wxid,tg_chat_id,tg_topic_id,'legacy conflict' FROM rs_import_candidates
          WHERE wxid IN (SELECT wxid FROM rs_import_candidates GROUP BY wxid HAVING COUNT(*) > 1)
          OR (tg_chat_id,COALESCE(tg_topic_id,0)) IN (
            SELECT tg_chat_id,COALESCE(tg_topic_id,0) FROM rs_import_candidates
            GROUP BY tg_chat_id,COALESCE(tg_topic_id,0) HAVING COUNT(*) > 1
            UNION ALL SELECT tg_chat_id,COALESCE(tg_topic_id,0) FROM rs.bindings)
          ON CONFLICT (wxid) DO NOTHING",
        "DELETE FROM rs_import_candidates WHERE wxid IN (SELECT wxid FROM rs.retired_bindings)",
    ] {
        let affected=sqlx::query(&sql(stmt)).execute(&mut *tx).await?.rows_affected();
        if stmt.starts_with("INSERT INTO") && affected>0 {
            tracing::warn!(affected,"conflicting legacy bindings quarantined");
        }
    }
    if topics {
        sqlx::query(&sql(r#"INSERT INTO rs.app_kv (key,value,updated_at)
            SELECT 'active-topic:' || c."wxId",c.category,$1 FROM chat_topic c
            JOIN rs_import_candidates i ON i.wxid=c."wxId"
            WHERE i.origin='topic' ON CONFLICT(key) DO NOTHING"#))
        .bind(Utc::now().timestamp())
        .execute(&mut *tx)
        .await?;
    }
    let mut summary = V6ImportSummary::default();
    for (origin, count) in [
        ("group", &mut summary.bind_group_imported),
        ("topic", &mut summary.chat_topic_imported),
        ("official", &mut summary.official_topic_imported),
    ] {
        *count=sqlx::query(&sql("INSERT INTO rs.bindings
            (wxid,tg_chat_id,tg_topic_id,title,is_room,enabled,forward_others,avatar_hash,updated_at)
            SELECT wxid,tg_chat_id,tg_topic_id,title,is_room,enabled,forward_others,avatar_hash,$1
            FROM rs_import_candidates WHERE origin=$2"))
            .bind(Utc::now().timestamp()).bind(origin).execute(&mut *tx).await?.rows_affected() as usize;
    }
    sqlx::query("DROP TABLE rs_import_candidates")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(summary)
}

pub(super) async fn reserve(
    pool: &Pool<DB>,
    request_id: &str,
    fingerprint: &str,
) -> Result<SendReservation> {
    ensure!(
        !request_id.trim().is_empty() && !fingerprint.is_empty(),
        "missing request id or fingerprint"
    );
    let now_ts = Utc::now().timestamp();
    let mut tx = pool.begin().await?;
    // Clean up orphaned unfinalized (`response IS NULL`) reservations older than 180s
    // left behind by interrupted container restarts or dropped HTTP connections.
    sqlx::query(&sql(
        "DELETE FROM rs.send_reservations WHERE request_id=$1 AND response IS NULL AND created_at < $2",
    ))
    .bind(request_id)
    .bind(now_ts - 180)
    .execute(&mut *tx)
    .await?;
    let inserted = sqlx::query(&sql("INSERT INTO rs.send_reservations
        (request_id,fingerprint,created_at) VALUES ($1,$2,$3)
        ON CONFLICT (request_id) DO NOTHING"))
    .bind(request_id)
    .bind(fingerprint)
    .bind(now_ts)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let result = if inserted == 1 {
        // Rows produced before reservations were introduced can no longer be
        // compared to a complete request. Never blindly send those again.
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM inbox WHERE requestid=$1)")
                .bind(request_id)
                .fetch_one(&mut *tx)
                .await?;
        if exists {
            tx.rollback().await?;
            return Ok(SendReservation::Conflict);
        }
        SendReservation::Fresh
    } else {
        let r = sqlx::query(&sql(
            "SELECT fingerprint,response FROM rs.send_reservations WHERE request_id=$1",
        ))
        .bind(request_id)
        .fetch_one(&mut *tx)
        .await?;
        if r.get::<String, _>("fingerprint") != fingerprint {
            SendReservation::Conflict
        } else if let Some(body) = r.get::<Option<String>, _>("response") {
            SendReservation::Completed(body)
        } else {
            SendReservation::Pending
        }
    };
    tx.commit().await?;
    Ok(result)
}

pub(super) async fn peek_reservation(
    pool: &Pool<DB>,
    request_id: &str,
    fingerprint: &str,
) -> Result<Option<SendReservation>> {
    let row = sqlx::query(&sql(
        "SELECT fingerprint,response FROM rs.send_reservations WHERE request_id=$1",
    ))
    .bind(request_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| {
        if r.get::<String, _>("fingerprint") != fingerprint {
            SendReservation::Conflict
        } else if let Some(body) = r.get::<Option<String>, _>("response") {
            SendReservation::Completed(body)
        } else {
            SendReservation::Pending
        }
    }))
}

pub(super) async fn complete(pool: &Pool<DB>, request_id: &str, response: &str) -> Result<()> {
    let affected = sqlx::query(&sql("UPDATE rs.send_reservations SET response=$1
        WHERE request_id=$2 AND response IS NULL"))
    .bind(response)
    .bind(request_id)
    .execute(pool)
    .await?
    .rows_affected();
    ensure!(affected == 1, "unknown or already completed request");
    Ok(())
}

pub(super) async fn release_pending(pool: &Pool<DB>, request_id: &str) -> Result<()> {
    sqlx::query(&sql(
        "DELETE FROM rs.send_reservations WHERE request_id=$1 AND response IS NULL",
    ))
    .bind(request_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) async fn inbox_after(pool: &Pool<DB>, id: i64, limit: i64) -> Result<Vec<InboxMessage>> {
    let rows = sqlx::query(
        "SELECT * FROM inbox WHERE id > $1 AND COALESCE(hidden,0)=0 ORDER BY id LIMIT $2",
    )
    .bind(id)
    .bind(limit.clamp(1, 1000))
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(map_inbox).collect())
}

pub(super) async fn by_request(pool: &Pool<DB>, request_id: &str) -> Result<Option<InboxMessage>> {
    let row = sqlx::query("SELECT * FROM inbox WHERE requestid=$1 ORDER BY id DESC LIMIT 1")
        .bind(request_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(map_inbox))
}

pub(super) async fn setting(pool: &Pool<DB>, name: &str, value: &str) -> Result<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO app_settings (name,value) VALUES ($1,$2)
        ON CONFLICT(name) DO UPDATE SET value=CASE WHEN TRIM(app_settings.value)=''
            THEN excluded.value ELSE app_settings.value END RETURNING value",
    )
    .bind(name)
    .bind(value)
    .fetch_one(pool)
    .await?)
}

pub(super) async fn prune(pool: &Pool<DB>, before_ts: i64) -> Result<u64> {
    ensure!(
        before_ts > 0 && before_ts < Utc::now().timestamp(),
        "invalid history cutoff"
    );
    let mut tx = pool.begin().await?;
    let mut count = 0;
    // Timestamps from v6 may be in milliseconds. Retain pending deliveries and
    // unknown outcomes; a retry must never forget an interrupted send.
    for stmt in [
        "DELETE FROM rs.rs_outbox WHERE status='sent' AND updated_at < $1",
        "DELETE FROM rs.message_links WHERE created_at < $1",
        "DELETE FROM inbox WHERE timestamp>0
          AND (CASE WHEN timestamp>100000000000 THEN timestamp/1000 ELSE timestamp END)<$1
          AND status NOT IN ('sending','unknown') AND COALESCE(telegramstatus,'') NOT IN ('queued','pending','syncing','unknown','failed')",
        "DELETE FROM rs.send_reservations WHERE response IS NOT NULL AND created_at < $1",
    ] {
        count+=sqlx::query(&sql(stmt)).bind(before_ts).execute(&mut *tx).await?.rows_affected();
    }
    count += sqlx::query(
        "DELETE FROM media WHERE NOT EXISTS (SELECT 1 FROM inbox WHERE inbox.attachmentid = media.id)",
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(count)
}

/// Prunes only completed outbox rows older than `before_ts`, keeping `message_links`,
/// finalized `send_reservations`, WebUI `inbox` history, and `media` intact (`v6` parity).
pub(super) async fn prune_outbox(pool: &Pool<DB>, before_ts: i64) -> Result<u64> {
    ensure!(
        before_ts > 0 && before_ts < Utc::now().timestamp(),
        "invalid outbox cutoff"
    );
    let count = sqlx::query(&sql(
        "DELETE FROM rs.rs_outbox WHERE status IN ('sent','cancelled') AND updated_at < $1",
    ))
    .bind(before_ts)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(count)
}

/// Prunes `message_links` and finalized `send_reservations` older than `before_ts`.
/// Invoked ONLY when `AUTO_DELETE_OLD_MESSAGES=true` with `MESSAGE_RETENTION_DAYS`.
pub(super) async fn prune_links_and_reservations(pool: &Pool<DB>, before_ts: i64) -> Result<u64> {
    ensure!(
        before_ts > 0 && before_ts < Utc::now().timestamp(),
        "invalid retention cutoff"
    );
    let mut tx = pool.begin().await?;
    let mut count = 0;
    for stmt in [
        "DELETE FROM rs.message_links WHERE created_at < $1",
        "DELETE FROM rs.send_reservations WHERE response IS NOT NULL AND created_at < $1",
    ] {
        count += sqlx::query(&sql(stmt))
            .bind(before_ts)
            .execute(&mut *tx)
            .await?
            .rows_affected();
    }
    tx.commit().await?;
    Ok(count)
}

pub(super) async fn referenced_attachments(
    pool: &Pool<DB>,
) -> Result<std::collections::HashSet<String>> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT attachmentid FROM inbox WHERE attachmentid IS NOT NULL AND attachmentid <> ''",
    )
    .fetch_all(pool)
    .await?;
    Ok(ids.into_iter().collect())
}

async fn sync_status(tx: &mut Tx<'_>, id: i64, status: &str) -> Result<()> {
    sqlx::query(&sql("UPDATE inbox SET telegramstatus=$1,telegramtracked=1
        WHERE (wxid,remoteid) IN (SELECT wx_conversation_id,wx_msg_id FROM rs.rs_outbox
          WHERE id=$2 AND wx_msg_id NOT IN ('','0'))
        OR (remoteid IS NULL AND EXISTS (SELECT 1 FROM rs.rs_outbox o
          WHERE o.id=$2 AND o.wx_conversation_id=inbox.wxid AND o.wx_msg_id='webui_' || CAST(inbox.id AS TEXT)))"))
        .bind(status).bind(id).execute(&mut **tx).await?;
    // For inbound WeChat recall notices (`dedup_key = "recall:{chat}:{target_msg_id}"`),
    // propagate delivery status onto the original recalled inbox row's `revoketelegramstatus`
    // so manual WebUI sync knows the Telegram recall notice was already delivered.
    if let Some(row) = sqlx::query(&sql(
        "SELECT dedup_key, wx_conversation_id FROM rs.rs_outbox WHERE id=$1",
    ))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    {
        let dedup_key: String = row.get("dedup_key");
        let conv_id: String = row.get("wx_conversation_id");
        if let Some(rest) = dedup_key.strip_prefix("recall:")
            && let Some((_, target_msg_id)) = rest.rsplit_once(':')
            && !target_msg_id.is_empty()
            && target_msg_id != "0"
        {
            if status == "synced" {
                sqlx::query(
                    "UPDATE inbox SET revoketelegramstatus='synced'
                     WHERE wxid=$1 AND remoteid=$2",
                )
                .bind(&conv_id)
                .bind(target_msg_id)
                .execute(&mut **tx)
                .await?;
            } else {
                sqlx::query(
                    "UPDATE inbox SET revoketelegramstatus=$1
                     WHERE wxid=$2 AND remoteid=$3 AND COALESCE(revoketelegramstatus,'')<>'synced'",
                )
                .bind(status)
                .bind(&conv_id)
                .bind(target_msg_id)
                .execute(&mut **tx)
                .await?;
            }
        }
    }
    Ok(())
}

pub(super) async fn cancel_pending_message(
    pool: &Pool<DB>,
    wxid: &str,
    remote_id: &str,
) -> Result<bool> {
    if wxid.trim().is_empty() || remote_id.trim().is_empty() || remote_id == "0" {
        return Ok(false);
    }
    let mut tx = pool.begin().await?;
    let now = Utc::now().timestamp();
    // Keep `status IN ('pending','sending')` to honor `rs` `sqlite_delivery_regression`
    // (`durable.rs:1146-1163`): cancelling a claimed `'sending'` row causes `ensure_sending`
    // to abort delivery before hitting Telegram so revoked upstream messages cannot be resurrected.
    let affected = sqlx::query(&sql(
        "UPDATE rs.rs_outbox SET status='cancelled',payload_json='',updated_at=$1
        WHERE wx_conversation_id=$2 AND wx_msg_id=$3 AND status IN ('pending','sending')",
    ))
    .bind(now)
    .bind(wxid)
    .bind(remote_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if affected > 0 {
        sqlx::query(
            "UPDATE inbox SET telegramstatus='excluded',revokestatus='revoked',
          revokedat=COALESCE(revokedat,$1),revoketelegramstatus='skipped'
          WHERE wxid=$2 AND remoteid=$3",
        )
        .bind(now)
        .bind(wxid)
        .bind(remote_id)
        .execute(&mut *tx)
        .await?;
    } else {
        // Message was already delivered to Telegram (or not in pending outbox); still mark
        // `inbox.revokestatus='revoked'` so WebUI and media/channel revoke guards reflect it.
        sqlx::query(
            "UPDATE inbox SET revokestatus='revoked',revokedat=COALESCE(revokedat,$1)
          WHERE wxid=$2 AND remoteid=$3 AND COALESCE(revokestatus,'')<>'revoked'",
        )
        .bind(now)
        .bind(wxid)
        .bind(remote_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(affected > 0)
}

fn infer_outbox_lane(dedup_key: &str, payload_json: &str) -> &'static str {
    if dedup_key.starts_with("recall:") || dedup_key.starts_with("revoke:") {
        return "recall";
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(payload_json)
        && let Some(mode) = val.get("mode").and_then(|v| v.as_str())
    {
        return match mode {
            "photo" | "voice" | "video" | "animation" | "sticker" | "spool_document"
            | "spool_video" | "document" => "media",
            _ => "message",
        };
    }
    "message"
}

pub(super) async fn enqueue(
    pool: &Pool<DB>,
    item: &NewOutboxItem,
    manual: bool,
    confirm_unknown: bool,
) -> Result<Option<i64>> {
    // Serialise the lookup and insert across automatic and WebUI retries.
    // A retry with a fresh key cannot supersede a cancelled or uncertain send.
    let mut tx = write_transaction(pool).await?;
    let blocked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM inbox WHERE wxid=$1 AND remoteid=$2 AND (
         revokestatus='revoked' OR telegramstatus='synced' OR
         (telegramstatus='unknown' AND NOT $3)))",
    )
    .bind(&item.wx_conversation_id)
    .bind(&item.wx_msg_id)
    .bind(manual && confirm_unknown)
    .fetch_one(&mut *tx)
    .await?;
    if blocked {
        return Ok(None);
    }
    let previous=sqlx::query(&sql("SELECT id,status,tg_chat_id,tg_topic_id FROM rs.rs_outbox
        WHERE wx_conversation_id=$1 AND wx_msg_id=$2 AND status IN ('sent','cancelled','pending','sending','unknown')
        ORDER BY CASE WHEN status='unknown' THEN 1 ELSE 0 END,id DESC LIMIT 1"))
        .bind(&item.wx_conversation_id).bind(&item.wx_msg_id).fetch_optional(&mut *tx).await?;
    if let Some(row) = previous {
        if row.get::<String, _>("status") != "unknown"
            || !manual
            || !confirm_unknown
            || row.get::<i64, _>("tg_chat_id") != item.tg_chat_id
            || row.get::<Option<i64>, _>("tg_topic_id") != item.tg_topic_id
        {
            return Ok(None);
        }
        let id: i64 = row.get("id");
        let changed = sqlx::query(&sql("UPDATE rs.rs_outbox SET status='pending',attempts=0,
            next_retry_at=0,last_error=NULL,updated_at=$1 WHERE id=$2 AND status='unknown'"))
        .bind(Utc::now().timestamp())
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if changed == 0 {
            return Ok(None);
        }
        sync_status(&mut tx, id, "pending").await?;
        tx.commit().await?;
        return Ok(Some(id));
    }
    if !(manual && confirm_unknown) {
        let uncertain: bool = sqlx::query_scalar(&sql("SELECT EXISTS(
            SELECT 1 FROM rs.legacy_unknown_receipts WHERE wxid=$1 AND remote_id=$2)"))
        .bind(&item.wx_conversation_id)
        .bind(&item.wx_msg_id)
        .fetch_one(&mut *tx)
        .await?;
        if uncertain {
            sqlx::query(
                "UPDATE inbox SET telegramstatus='unknown',telegramtracked=1
                WHERE wxid=$1 AND remoteid=$2 AND COALESCE(telegramstatus,'')<>'excluded'",
            )
            .bind(&item.wx_conversation_id)
            .bind(&item.wx_msg_id)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(None);
        }
    }
    let lane = infer_outbox_lane(&item.dedup_key, &item.payload_json);
    let id=sqlx::query_scalar(&sql("INSERT INTO rs.rs_outbox
        (dedup_key,wx_msg_id,wx_conversation_id,tg_chat_id,tg_topic_id,reply_to_tg_msg_id,payload_json,
            lane,status,attempts,next_retry_at,created_at,updated_at)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,'pending',0,0,$9,$9)
        ON CONFLICT (dedup_key) DO UPDATE SET status='pending',attempts=0,
            next_retry_at=0,last_error=NULL,payload_json=excluded.payload_json,lane=excluded.lane,updated_at=excluded.updated_at
          WHERE rs_outbox.status='failed' AND ($10 OR rs_outbox.dedup_key LIKE 'webui%')
            AND rs_outbox.tg_chat_id=excluded.tg_chat_id
            AND COALESCE(rs_outbox.tg_topic_id,0)=COALESCE(excluded.tg_topic_id,0)
            AND rs_outbox.wx_conversation_id=excluded.wx_conversation_id
            AND rs_outbox.wx_msg_id=excluded.wx_msg_id
          RETURNING id"))
        .bind(&item.dedup_key).bind(&item.wx_msg_id).bind(&item.wx_conversation_id)
        .bind(item.tg_chat_id).bind(item.tg_topic_id).bind(item.reply_to_tg_msg_id)
        .bind(&item.payload_json).bind(lane).bind(Utc::now().timestamp()).bind(manual)
        .fetch_optional(&mut *tx).await?;
    if let Some(id) = id {
        sync_status(&mut tx, id, "pending").await?;
    }
    tx.commit().await?;
    Ok(id)
}

pub(super) async fn finish(
    pool: &Pool<DB>,
    id: i64,
    error: Option<&str>,
    unknown: bool,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    let (state, status) = if unknown {
        ("unknown", "unknown")
    } else if error.is_some() {
        ("failed", "failed")
    } else {
        ("sent", "synced")
    };
    let updated=sqlx::query(&sql(
        "UPDATE rs.rs_outbox SET status=$1,last_error=$2,updated_at=$3,
        payload_json=CASE WHEN $1='sent' THEN '' ELSE payload_json END WHERE id=$4 AND status IN ('pending','sending')",
    ))
    .bind(state)
    .bind(error)
    .bind(Utc::now().timestamp())
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() > 0 {
        sync_status(&mut tx, id, status).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn legacy_moments(
    store: &Store,
    scope: &str,
    target: &str,
) -> Result<Option<serde_json::Value>> {
    if !store.table_exists("moments_posts").await?
        || !store.table_exists("moments_contacts").await?
    {
        return Ok(None);
    }
    let enabled = sqlx::query_scalar::<_, i32>(
        "SELECT enabled FROM moments_contacts WHERE scope=$1 AND target=$2",
    )
    .bind(scope)
    .bind(target)
    .fetch_optional(&store.pool)
    .await?;
    let posts:Vec<_>=sqlx::query("SELECT post,images FROM moments_posts WHERE scope=$1 AND target=$2 ORDER BY published DESC,id DESC")
        .bind(scope).bind(target).fetch_all(&store.pool).await?.into_iter().map(|r|serde_json::json!({
            "post":r.get::<String,_>("post"),"images":r.get::<String,_>("images")
        })).collect();
    if enabled.is_none() && posts.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        serde_json::json!({"enabled":enabled==Some(1),"posts":posts}),
    ))
}

pub(super) async fn legacy_media(store: &Store, id: &str) -> Result<Option<serde_json::Value>> {
    if !store.table_exists("media").await? {
        return Ok(None);
    }
    let row = sqlx::query(
        "SELECT id,name,kind,mime,CAST(size AS BIGINT) AS size,digest FROM media WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(&store.pool)
    .await?;
    Ok(row.map(|r| {
        serde_json::json!({
            "id":id,"name":r.try_get::<String,_>("name").ok(),
            "mime":r.try_get::<String,_>("mime").ok(),"kind":r.try_get::<String,_>("kind").ok(),
            "size":r.try_get::<i64,_>("size").ok(),"digest":r.try_get::<String,_>("digest").ok()
        })
    }))
}

pub(super) async fn managed_forum_ids(store: &Store) -> Result<Vec<i64>> {
    let mut ids: Vec<i64> = Vec::new();
    for (table, column) in [
        ("chat_forum", "chatId"),
        ("official_account_forum", "chatId"),
        ("chat_topic", "chatId"),
    ] {
        if store.table_exists(table).await? && store.has_field(table, column).await? {
            let query = format!(
                r#"SELECT DISTINCT CAST("{column}" AS BIGINT) FROM {table} WHERE "{column}"<0"#
            );
            ids.extend(
                sqlx::query_scalar::<_, i64>(&query)
                    .fetch_all(&store.pool)
                    .await?,
            );
        }
    }
    let stored: Vec<String> = sqlx::query_scalar(&sql(
        "SELECT value FROM rs.app_kv WHERE key LIKE 'forum:%' OR key='official_forum_chat_id'",
    ))
    .fetch_all(&store.pool)
    .await?;
    for value in stored {
        if let Ok(id) = value.parse::<i64>()
            && id < 0
        {
            ids.push(id);
        } else if let Ok(binding) = serde_json::from_str::<Binding>(&value)
            && binding.tg_chat_id < 0
        {
            ids.push(binding.tg_chat_id);
        }
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

pub(super) async fn protected_group_ids(store: &Store) -> Result<Vec<i64>> {
    // Only protect managed forum supergroups and folded standalone chats still referenced for
    // `/popout` (`migratedFromChatId` / `route:standalone:*`). Active bindings are added by
    // `/orphans` from `rs.bindings`; unbound (`retired_bindings`) and stale legacy `bind_group`
    // rows MUST NOT be hidden from `/orphans` (matching `v6:TelegramOrphanGroupService.ts:276-283`).
    let mut ids = managed_forum_ids(store).await?;
    if store.table_exists("chat_topic").await?
        && store.has_field("chat_topic", "migratedFromChatId").await?
    {
        ids.extend(
            sqlx::query_scalar::<_, i64>(
                r#"SELECT DISTINCT CAST("migratedFromChatId" AS BIGINT) FROM chat_topic WHERE "migratedFromChatId"<0"#,
            )
            .fetch_all(&store.pool)
            .await?,
        );
    }
    let stored: Vec<String> = sqlx::query_scalar(&sql(
        "SELECT value FROM rs.app_kv WHERE key LIKE 'route:standalone:%'",
    ))
    .fetch_all(&store.pool)
    .await?;
    for value in stored {
        if let Ok(id) = value.parse::<i64>() {
            ids.push(id);
        } else if let Ok(binding) = serde_json::from_str::<Binding>(&value) {
            ids.push(binding.tg_chat_id);
        } else {
            anyhow::bail!("unreadable historical destination, orphan scan stopped");
        }
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

pub(super) async fn save_inbox(pool: &Pool<DB>, msg: &InboxMessage) -> Result<i64> {
    let remote = msg
        .remote_id
        .as_deref()
        .filter(|id| !id.is_empty() && *id != "0");
    let tg_status = match msg.telegram_status.as_deref() {
        Some("queued") => Some("pending"),

        other => other,
    };
    if msg.id > 0 {
        let res = sqlx::query(
            "UPDATE inbox SET status=$1,attachmentid=COALESCE($2,attachmentid),
            details=COALESCE($3,details),telegramstatus=CASE
                WHEN revokestatus='revoked' OR (telegramstatus IN ('unknown','synced','failed') AND
                    COALESCE($4,'') IN ('pending','queued','skipped','unverified')) THEN telegramstatus
                ELSE COALESCE($4,telegramstatus) END,
            revokestatus=CASE WHEN revokestatus='revoked' THEN revokestatus ELSE COALESCE($5,revokestatus) END,revokedat=COALESCE($6,revokedat),
            remoteid=COALESCE($7,remoteid),revoketelegramstatus=COALESCE($8,revoketelegramstatus),
            body=COALESCE(NULLIF($9,''),body)
            WHERE id=$10 AND wxid=$11",
        )
        .bind(&msg.status)
        .bind(&msg.attachment_id)
        .bind(&msg.details)
        .bind(tg_status)
        .bind(&msg.revoke_status)
        .bind(msg.revoked_at)
        .bind(remote)
        .bind(&msg.revoke_telegram_status)
        .bind(&msg.body)
        .bind(msg.id)
        .bind(&msg.wxid)
        .execute(pool)
        .await?;
        ensure!(res.rows_affected() == 1, "inbox row no longer exists");
        return Ok(msg.id);
    }
    // When `remoteid` is absent (pre-receipt WebUI send) and `requestid` collides, reuse
    // the existing row cleanly instead of throwing a unique-constraint error.
    if remote.is_none()
        && let Some(req_id) = msg.request_id.as_deref().filter(|s| !s.is_empty())
        && let Some(existing_id) = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM inbox WHERE requestid=$1 AND wxid=$2 LIMIT 1",
        )
        .bind(req_id)
        .bind(&msg.wxid)
        .fetch_optional(pool)
        .await?
    {
        return Ok(existing_id);
    }
    // A server echo and a send receipt may arrive in either order. Reuse the
    // original row id, preserving its tracking state and request ownership.
    let tracked =
        msg.direction == "incoming" || matches!(tg_status, Some("pending" | "syncing" | "failed"));
    let id=sqlx::query_scalar("INSERT INTO inbox (requestid,wxid,remoteid,senderid,sendername,body,direction,type,status,
            timestamp,attachmentid,telegramstatus,source,details,bodyformat,hidden,revokestatus,revokedat,
            revoketelegramstatus,telegramtracked)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,COALESCE($17,'none'),$18,COALESCE($19,'none'),$20)
        ON CONFLICT(wxid,remoteid) DO UPDATE SET
            requestid=COALESCE(inbox.requestid,excluded.requestid),
            status=CASE WHEN excluded.requestid IS NOT NULL THEN excluded.status ELSE inbox.status END,
            details=COALESCE(inbox.details,excluded.details),
            attachmentid=COALESCE(inbox.attachmentid,excluded.attachmentid)
        WHERE excluded.requestid IS NULL OR (inbox.direction=excluded.direction
            AND (inbox.requestid IS NULL OR inbox.requestid=excluded.requestid))
        RETURNING id")
        .bind(&msg.request_id).bind(&msg.wxid).bind(remote).bind(&msg.sender_id)
        .bind(&msg.sender_name).bind(&msg.body).bind(&msg.direction).bind(&msg.msg_type)
        .bind(&msg.status).bind(msg.timestamp).bind(&msg.attachment_id).bind(tg_status)
        .bind(&msg.source).bind(&msg.details).bind(&msg.body_format).bind(msg.hidden)
        .bind(&msg.revoke_status).bind(msg.revoked_at).bind(&msg.revoke_telegram_status)
        .bind(i32::from(tracked))
        .fetch_one(pool).await?;
    Ok(id)
}

pub(super) async fn quarantine_inflight(pool: &Pool<DB>) -> Result<u64> {
    let mut tx = pool.begin().await?;
    let affected = sqlx::query(&sql(
        "UPDATE rs.rs_outbox SET status='unknown',updated_at=$1
        WHERE status='sending' RETURNING id",
    ))
    .bind(Utc::now().timestamp())
    .fetch_all(&mut *tx)
    .await?;
    for row in &affected {
        sync_status(&mut tx, row.get("id"), "unknown").await?;
    }
    tx.commit().await?;
    Ok(affected.len() as u64)
}
#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::BridgeStore;

    fn binding(wxid: &str, topic: Option<i64>) -> Binding {
        Binding {
            wxid: wxid.into(),
            tg_chat_id: -901,
            tg_topic_id: topic,
            title: wxid.into(),
            enabled: true,
            is_room: true,
            forward_others: false,
            avatar_hash: String::new(),
            updated_at: 123,
        }
    }

    pub(in super::super) async fn regression_cases(store: &Store) -> Result<()> {
        let a = binding("a", None);
        store.upsert_binding(&a).await?;
        store.upsert_binding(&binding("b", Some(42))).await?;
        store.upsert_binding(&binding("c", None)).await?;
        assert!(store.is_binding_retired("a").await?);
        assert!(store.update_binding(&a).await.is_err());
        assert_eq!(
            store.get_binding_by_tg(-901, None).await?.unwrap().wxid,
            "c"
        );
        assert_eq!(
            store.get_binding_by_tg(-901, Some(42)).await?.unwrap().wxid,
            "b"
        );
        store.upsert_binding(&a).await?;
        assert!(!store.is_binding_retired("a").await?);
        assert!(store.delete_binding("a").await?);
        assert!(store.is_binding_retired("a").await?);
        let (r1, r2) = tokio::join!(
            store.reserve_send("r1", "abc"),
            store.reserve_send("r1", "abc")
        );
        let both = [r1?, r2?];
        assert!(both.contains(&SendReservation::Fresh));
        assert!(both.contains(&SendReservation::Pending));
        store.complete_send("r1", "response").await?;
        assert_eq!(
            store.reserve_send("r1", "abc").await?,
            SendReservation::Completed("response".into())
        );
        assert_eq!(
            store.reserve_send("r1", "different").await?,
            SendReservation::Conflict
        );
        let mut msg = InboxMessage {
            id: 0,
            request_id: Some("legacy".into()),
            wxid: "b".into(),
            remote_id: Some("9001".into()),
            sender_id: Some("alice".into()),
            sender_name: None,
            body: "hi".into(),
            direction: "incoming".into(),
            msg_type: Some("text".into()),
            status: "received".into(),
            timestamp: 100,
            attachment_id: None,
            telegram_status: Some("skipped".into()),
            source: None,
            details: None,
            body_format: None,
            hidden: 0,
            revoke_status: None,
            revoked_at: None,
            revoke_telegram_status: None,
        };
        let first = store.insert_inbox_message(&msg).await?;
        msg.request_id = None;
        msg.remote_id = Some("9002".into());
        let mut other = msg.clone();
        other.remote_id = Some("9003".into());
        let (r1, r2) = tokio::join!(
            store.insert_inbox_message(&msg),
            store.insert_inbox_message(&other)
        );
        assert_ne!(r1?, r2?);
        assert_eq!(
            store.reserve_send("legacy", "abc").await?,
            SendReservation::Conflict
        );
        assert_eq!(
            store.find_inbox_by_request("legacy").await?.unwrap().id,
            first
        );
        assert_eq!(store.list_inbox_after(first, 100).await?.len(), 2);
        assert_eq!(store.get_or_create_app_setting("seed", "one").await?, "one");
        assert_eq!(store.get_or_create_app_setting("seed", "two").await?, "one");
        let item = NewOutboxItem {
            dedup_key: "d".into(),
            wx_msg_id: "9001".into(),
            wx_conversation_id: "b".into(),
            tg_chat_id: -901,
            tg_topic_id: Some(42),
            reply_to_tg_msg_id: None,
            payload_json: "media".into(),
        };
        let id = store.enqueue_outbox(&item).await?.unwrap();
        assert_eq!(
            store
                .get_inbox_message(first)
                .await?
                .unwrap()
                .telegram_status
                .as_deref(),
            Some("pending")
        );
        store.mark_outbox_sent(id).await?;
        assert_eq!(
            store
                .get_inbox_message(first)
                .await?
                .unwrap()
                .telegram_status
                .as_deref(),
            Some("synced")
        );
        store
            .save_message_link(&bridge_core::MessageLink {
                wx_msg_id: "9001".into(),
                wx_conversation_id: "b".into(),
                wx_sender_id: String::new(),
                wx_client_msg_id: None,
                tg_chat_id: -901,
                tg_topic_id: Some(42),
                tg_message_id: 501,
                created_at: 100,
            })
            .await?;
        assert_eq!(
            store
                .find_link_by_tg(-901, 501)
                .await?
                .unwrap()
                .wx_sender_id,
            "alice"
        );
        let data: String =
            sqlx::query_scalar(&sql("SELECT payload_json FROM rs.rs_outbox WHERE id=$1"))
                .bind(id)
                .fetch_one(&store.pool)
                .await?;
        assert!(data.is_empty());
        let mut item = item;
        item.dedup_key = "webui_d2".into();
        item.wx_msg_id = "9002".into();
        let id = store.enqueue_outbox(&item).await?.unwrap();
        store.mark_outbox_failed(id, "network failure").await?;
        assert_eq!(
            store.get_unsynced_counts().await?,
            vec![("b".to_owned(), 1)]
        );
        assert_eq!(store.enqueue_outbox(&item).await?, Some(id));
        assert_eq!(store.enqueue_outbox(&item).await?, None);
        assert!(store.get_unsynced_counts().await?.is_empty());
        assert_eq!(store.list_inbox_after(first, 1).await?.len(), 1);
        // A deleted upstream message cannot be resurrected by the worker
        // finishing or scheduling a retry after cancellation.
        let sending = store.claim_due_outbox(Utc::now().timestamp(), 4).await?;
        assert_eq!(sending.len(), 1);
        assert!(store.is_outbox_sending(id).await?);
        assert!(!store.cancel_pending_message("unrelated", "9002").await?);
        assert!(!store.cancel_pending_message("b", "0").await?);
        assert!(store.cancel_pending_message("b", "9002").await?);
        assert!(!store.cancel_pending_message("b", "9002").await?);
        assert!(!store.is_outbox_sending(id).await?);
        store.mark_outbox_retry(id, 1, "retry").await?;
        store.mark_outbox_failed(id, "failure").await?;
        store.mark_outbox_unknown(id, "timeout").await?;
        store.mark_outbox_sent(id).await?;
        let cancelled = store.get_inbox_by_remote("b", "9002").await?.unwrap();
        assert_eq!(cancelled.revoke_status.as_deref(), Some("revoked"));
        assert_eq!(cancelled.telegram_status.as_deref(), Some("excluded"));
        assert!(store.enqueue_manual_outbox(&item, true).await?.is_none());
        assert!(
            store
                .claim_due_outbox(Utc::now().timestamp(), 4)
                .await?
                .is_empty()
        );
        // Unknown deliveries require a deliberate retry. Preserve original
        // ids so any completed chunk checkpoints survive that confirmation.
        item.wx_msg_id = "9003".into();
        item.dedup_key = "automatic-9003".into();
        let uncertain = store.enqueue_outbox(&item).await?.unwrap();
        store.claim_due_outbox(Utc::now().timestamp(), 1).await?;
        store
            .mark_outbox_unknown(uncertain, "response lost")
            .await?;
        store.mark_outbox_retry(uncertain, 0, "stale retry").await?;
        assert_eq!(
            store
                .get_inbox_by_remote("b", "9003")
                .await?
                .unwrap()
                .telegram_status
                .as_deref(),
            Some("unknown")
        );
        assert_eq!(
            store.get_unsynced_counts().await?,
            vec![("b".to_string(), 1)]
        );
        item.dedup_key = "webui-9003".into();
        assert!(store.enqueue_outbox(&item).await?.is_none());
        assert!(store.enqueue_manual_outbox(&item, false).await?.is_none());
        assert_eq!(
            store.enqueue_manual_outbox(&item, true).await?,
            Some(uncertain)
        );
        assert!(store.enqueue_manual_outbox(&item, true).await?.is_none());
        assert_eq!(store.search_inbox("b", "HI", None, 50).await?.len(), 3);
        assert!(store.search_inbox("b", "%", None, 50).await?.is_empty());
        assert_eq!(
            store
                .search_inbox("b", "HI", Some(first + 1), 5)
                .await?
                .len(),
            1
        );
        store.prune_history(120).await?;
        assert!(store.get_inbox_message(first).await?.is_none());
        Ok(())
    }
}

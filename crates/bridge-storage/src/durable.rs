//! Shared SQLite/PostgreSQL transaction semantics. Each backend includes this module
//! with a concrete DB type, so SQLx still checks all of the bindings for both engines.
use super::{DB, PREFIX, Store, map_inbox};
use crate::{NewOutboxItem, SendReservation};
use anyhow::{Result, ensure};
use bridge_core::{Binding, InboxMessage, V6ImportSummary};
use chrono::Utc;
use sqlx::{Pool, Row, Transaction};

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
        "CREATE INDEX IF NOT EXISTS idx_rs_inbox_by_request ON inbox (requestid)",
        "CREATE INDEX IF NOT EXISTS idx_rs_inbox_by_remote ON inbox (wxid, remoteid)",
        // Do not choose a winner when both WeChat contacts were mapped to a single
        // destination before this migration. Retain the pair for manual resolution.
        "INSERT INTO rs.retired_bindings (wxid,tg_chat_id,tg_topic_id,reason)
           SELECT wxid,tg_chat_id,tg_topic_id,'ambiguous' FROM rs.bindings
           WHERE (tg_chat_id,COALESCE(tg_topic_id,0)) IN (
             SELECT tg_chat_id,COALESCE(tg_topic_id,0) FROM rs.bindings
             GROUP BY tg_chat_id,COALESCE(tg_topic_id,0) HAVING COUNT(*) > 1)
           ON CONFLICT (wxid) DO NOTHING",
        "DELETE FROM rs.bindings WHERE wxid IN (SELECT wxid FROM rs.retired_bindings)",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_rs_destination ON rs.bindings (tg_chat_id,COALESCE(tg_topic_id,0))",
        "UPDATE rs.rs_outbox SET payload_json = '' WHERE status = 'sent' AND payload_json <> ''",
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

pub(super) async fn import(store: &Store) -> Result<V6ImportSummary> {
    let groups = store.table_exists("bind_group").await?;
    let topics = store.table_exists("chat_topic").await?;
    let official = store.table_exists("official_account_topic").await?;
    let forum = store.table_exists("chat_forum").await?;
    let oa_forum = store.table_exists("official_account_forum").await?;
    if !groups && !topics && !official && !forum && !oa_forum {
        return Ok(V6ImportSummary::default());
    }
    let prefer_standalone = groups && store.has_standalone_flag().await?;
    let mut tx = write_transaction(&store.pool).await?;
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
        sqlx::query(&sql(r#"INSERT INTO rs.app_kv (key,value,updated_at)
            SELECT 'official_forum_chat_id',CAST("chatId" AS TEXT),$1 FROM official_account_forum
            WHERE "creationStatus"='ready' AND "chatId"<0 ON CONFLICT(key) DO NOTHING"#))
        .bind(Utc::now().timestamp())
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
        sqlx::query(&format!(
            r#"INSERT INTO rs_import_candidates
            SELECT "wxId","chatId",NULL,COALESCE(NULLIF(TRIM(alias),''),name,''),
            (type=1 OR "wxId" LIKE '%@chatroom'),"isReceive","isForwardOthers",
            COALESCE("avatarHash",''),'group',{priority}
            FROM bind_group WHERE "wxId"<>'' AND "chatId"<>0"#
        ))
        .execute(&mut *tx)
        .await?;
    }
    if topics {
        sqlx::query(
            r#"INSERT INTO rs_import_candidates
            SELECT "wxId","chatId","threadId",COALESCE(NULLIF(TRIM(alias),''),name,''),
            (type=1 OR "wxId" LIKE '%@chatroom'),"isReceive","isForwardOthers",'','topic',3
            FROM chat_topic WHERE "wxId"<>'' AND "chatId"<>0 AND "threadId">0 AND status='ready'"#,
        )
        .execute(&mut *tx)
        .await?;
    }
    if official {
        sqlx::query(r#"INSERT INTO rs_import_candidates
            SELECT "wxId","chatId","threadId",COALESCE(name,''),false,"isReceive","isForwardOthers",'','official',2
            FROM official_account_topic WHERE "wxId"<>'' AND "chatId"<>0 AND "threadId">0 AND status='ready'"#)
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
    let mut tx = pool.begin().await?;
    let inserted = sqlx::query(&sql("INSERT INTO rs.send_reservations
        (request_id,fingerprint,created_at) VALUES ($1,$2,$3)
        ON CONFLICT (request_id) DO NOTHING"))
    .bind(request_id)
    .bind(fingerprint)
    .bind(Utc::now().timestamp())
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
          AND status NOT IN ('sending','unknown') AND COALESCE(telegramstatus,'') NOT IN ('queued','syncing')",
        "DELETE FROM rs.send_reservations WHERE response IS NOT NULL AND created_at < $1",
    ] {
        count+=sqlx::query(&sql(stmt)).bind(before_ts).execute(&mut *tx).await?.rows_affected();
    }
    tx.commit().await?;
    Ok(count)
}

async fn sync_status(tx: &mut Tx<'_>, id: i64, status: &str) -> Result<()> {
    sqlx::query(&sql("UPDATE inbox SET telegramstatus=$1
        WHERE (wxid,remoteid) IN (SELECT wx_conversation_id,wx_msg_id FROM rs.rs_outbox
          WHERE id=$2 AND wx_msg_id NOT IN ('','0'))
        OR (remoteid IS NULL AND EXISTS (SELECT 1 FROM rs.rs_outbox o
          WHERE o.id=$2 AND o.wx_conversation_id=inbox.wxid AND o.wx_msg_id='webui_' || CAST(inbox.id AS TEXT)))"))
        .bind(status).bind(id).execute(&mut **tx).await?;
    Ok(())
}

pub(super) async fn enqueue(pool: &Pool<DB>, item: &NewOutboxItem) -> Result<Option<i64>> {
    let mut tx = pool.begin().await?;
    let id=sqlx::query_scalar(&sql("INSERT INTO rs.rs_outbox
        (dedup_key,wx_msg_id,wx_conversation_id,tg_chat_id,tg_topic_id,reply_to_tg_msg_id,payload_json,
            status,attempts,next_retry_at,created_at,updated_at)
        VALUES ($1,$2,$3,$4,$5,$6,$7,'pending',0,0,$8,$8)
        ON CONFLICT (dedup_key) DO UPDATE SET status='pending',attempts=0,
            next_retry_at=0,last_error=NULL,payload_json=excluded.payload_json,updated_at=excluded.updated_at
          WHERE rs_outbox.status='failed' AND rs_outbox.dedup_key LIKE 'webui%'
            AND rs_outbox.tg_chat_id=excluded.tg_chat_id
            AND COALESCE(rs_outbox.tg_topic_id,0)=COALESCE(excluded.tg_topic_id,0)
            AND rs_outbox.wx_conversation_id=excluded.wx_conversation_id
            AND rs_outbox.wx_msg_id=excluded.wx_msg_id
          RETURNING id"))
        .bind(&item.dedup_key).bind(&item.wx_msg_id).bind(&item.wx_conversation_id)
        .bind(item.tg_chat_id).bind(item.tg_topic_id).bind(item.reply_to_tg_msg_id)
        .bind(&item.payload_json).bind(Utc::now().timestamp())
        .fetch_optional(&mut *tx).await?;
    if let Some(id) = id {
        sync_status(&mut tx, id, "queued").await?;
    }
    tx.commit().await?;
    Ok(id)
}

pub(super) async fn finish(pool: &Pool<DB>, id: i64, error: Option<&str>) -> Result<()> {
    let mut tx = pool.begin().await?;
    let (state, status) = if error.is_some() {
        ("failed", "failed")
    } else {
        ("sent", "synced")
    };
    sqlx::query(&sql(
        "UPDATE rs.rs_outbox SET status=$1,last_error=$2,updated_at=$3,
        payload_json=CASE WHEN $1='sent' THEN '' ELSE payload_json END WHERE id=$4",
    ))
    .bind(state)
    .bind(error)
    .bind(Utc::now().timestamp())
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sync_status(&mut tx, id, status).await?;
    tx.commit().await?;
    Ok(())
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
            Some("queued")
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
        store.prune_history(120).await?;
        assert!(store.get_inbox_message(first).await?.is_none());
        Ok(())
    }
}

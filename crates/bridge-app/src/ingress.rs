//! Telegram only acknowledges an update when the next poll passes its id.
//! Keep unprocessed group messages in a bounded journal. Commands and private
//! messages (including sign-in codes) never enter that journal.
use crate::bridge::Bridge;
use anyhow::{Context, Result};
use bridge_storage::SendReservation;
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
    time::Duration,
};
use telegram::TgUpdate;
use tokio::task::JoinSet;
use tracing::{error, warn};

fn chat(u: &TgUpdate) -> i64 {
    if let Some(m) = &u.message {
        return m.chat.id;
    }
    if let Some(c) = &u.callback_query {
        return c.message.as_ref().map(|m| m.chat.id).unwrap_or(c.from.id);
    }
    if let Some(r) = &u.message_reaction {
        return r.chat.id;
    }
    u.inline_query
        .as_ref()
        .map(|q| q.from.id)
        .unwrap_or_default()
}
fn journalable(u: &TgUpdate) -> bool {
    u.message.as_ref().is_some_and(|m| {
        m.chat.id < 0
            && !m.has_protected_content
            && m.from.as_ref().is_some_and(|user| !user.is_bot)
            && !m.text.as_deref().is_some_and(|t| t.starts_with('/'))
            && !m.reply_to_message.as_ref().is_some_and(|r| {
                r.has_protected_content || r.text.as_deref().is_some_and(|t| t.starts_with('/'))
            })
    })
}

async fn deliver(b: Arc<Bridge>, u: TgUpdate) -> Result<()> {
    let action = u.callback_query.is_some()
        || u.message
            .as_ref()
            .is_some_and(|m| m.text.as_deref().is_some_and(|t| t.starts_with('/')));
    let key = format!("tg-update:{}:{}:{}", b.bot_id, chat(&u), u.update_id);
    if action
        && !matches!(
            b.store.reserve_send(&key, "action").await?,
            SendReservation::Fresh
        )
    {
        return Ok(());
    }
    if let Some(m) = u.message {
        Box::pin(b.handle_telegram_message(m)).await;
    }
    if let Some(cb) = u.callback_query {
        Box::pin(b.handle_callback_query(cb)).await;
    }
    if let Some(iq) = u.inline_query {
        Box::pin(b.handle_inline_query(iq)).await;
    }
    if let Some(reaction) = u.message_reaction {
        Box::pin(b.handle_sticker_reaction(reaction)).await;
    }
    if action {
        b.store.complete_send(&key, "done").await?;
    }
    Ok(())
}

pub(crate) async fn run(b: Arc<Bridge>) -> Result<()> {
    let key = format!("telegram-inflight-v1:{}", b.bot_id);
    let mut pending: BTreeMap<i64, TgUpdate> = match b.store.get_kv(&key).await? {
        Some(raw) => {
            serde_json::from_str(&raw).context("cannot recover pending Telegram updates")?
        }
        None => BTreeMap::new(),
    };
    let mut workers: JoinSet<(i64, i64, Result<()>)> = JoinSet::new();
    let mut active = HashSet::new();
    let mut offset = 0;
    let mut polling = JoinSet::new();
    let mut dirty = false;
    let mut delay = Duration::ZERO;
    loop {
        let mut must_finish = false;
        for (&id, u) in &pending {
            if !journalable(u) {
                must_finish = true;
            }
            if workers.len() >= 8 || !active.insert(chat(u)) {
                continue;
            }
            let service = b.clone();
            let update = u.clone();
            workers.spawn(async move { (chat(&update), id, deliver(service, update).await) });
        }
        if dirty {
            // Never checkpoint a later message without an earlier control
            // operation in the same chat. Telegram still holds that entire batch.
            let mut blocked = HashSet::new();
            let mut persisted = BTreeMap::new();
            for (&id, u) in &pending {
                if !journalable(u) {
                    blocked.insert(chat(u));
                } else if !blocked.contains(&chat(u)) {
                    persisted.insert(id, u);
                }
            }
            b.store
                .set_kv(&key, &serde_json::to_string(&persisted)?)
                .await?;
            dirty = false;
        }
        if !must_finish && pending.len() < 100 && polling.is_empty() {
            let client = b.tg.clone();
            polling.spawn(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                client.get_updates(offset, 50).await
            });
        }
        tokio::select! {
            Some(out)=workers.join_next(), if !workers.is_empty()=>{
                let (lane,id,result)=out?;
                active.remove(&lane);
                match result {
                    Ok(()) => {
                        pending.remove(&id);
                        dirty = true;
                    }
                    Err(err) => {
                        warn!(update_id = id, %err, "transient error delivering Telegram update; will retry");
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                }
            }
            Some(batch)=polling.join_next(),if !polling.is_empty()=>match batch?{
                Ok(items)=>{
                    delay=Duration::ZERO;
                    for u in items {
                        if u.update_id<offset{continue;}
                        offset=u.update_id.saturating_add(1);
                        if let Some(m)=&u.message && m.from.as_ref().is_none_or(|f|f.is_bot){continue;}
                        pending.entry(u.update_id).or_insert(u);
                        dirty=true;
                    }
                }
                Err(err)=>{
                    delay=Duration::from_secs(match &err{telegram::TelegramError::RateLimited{retry_after_sec,..}=>*retry_after_sec.max(&1),_=>3});
                    warn!(%err,"Telegram long poll failed; retrying");
                }
            },
            else=>{error!("no active Telegram input");anyhow::bail!("Telegram dispatcher stopped");}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn journal_excludes_secrets_and_commands() {
        let mut u: TgUpdate = serde_json::from_value(serde_json::json!({
            "update_id":234,"message":{"message_id":3,"chat":{"id":-12,"type":"supergroup"},
            "from":{"id":42,"is_bot":false,"first_name":"Owner"},"date":1,"text":"hello"}
        }))
        .unwrap();
        assert!(journalable(&u));
        assert_eq!(chat(&u), -12);
        u.message.as_mut().unwrap().text = Some("/tgcode fake".into());
        assert!(!journalable(&u));
        u.message.as_mut().unwrap().chat.id = 42;
        u.message.as_mut().unwrap().text = Some("private".into());
        assert!(!journalable(&u));
    }
}

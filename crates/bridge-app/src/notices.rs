//! Only retry service messages returned by our own EditChatTitle/EditChatPhoto calls.
//! Keep each ID scoped to the original Telegram chat and WeChat conversation.
use crate::bridge::Bridge;
use bridge_core::Binding;
use bridge_storage::BridgeStore;
use chrono::Utc;
use telegram::TelegramClient;
use tokio::sync::Mutex;
use tracing::warn;

const KEY: &str = "metadata-notice-retries";
static LOCK: Mutex<()> = Mutex::const_new(());
type Pending = (String, i64, bool, i32, i64);

async fn update(
    store: &dyn BridgeStore,
    change: impl FnOnce(&mut Vec<Pending>),
) -> anyhow::Result<Vec<Pending>> {
    let _guard = LOCK.lock().await;
    let mut queued: Vec<Pending> = store
        .get_kv(KEY)
        .await?
        .map(|v| serde_json::from_str(&v))
        .transpose()?
        .unwrap_or_default();
    let old = queued.clone();
    change(&mut queued);
    if old != queued {
        store.set_kv(KEY, &serde_json::to_string(&queued)?).await?;
    }
    Ok(queued)
}

pub(crate) async fn cleanup(
    store: &dyn BridgeStore,
    tg: &TelegramClient,
    b: &Binding,
    title: bool,
    ids: &[i32],
) {
    let mut retries = Vec::new();
    for &id in ids.iter().filter(|id| **id > 0) {
        if let Err(err) = tg.delete_message(b.tg_chat_id, i64::from(id)).await
            && err.is_retryable()
        {
            retries.push((
                b.wxid.clone(),
                b.tg_chat_id,
                title,
                id,
                Utc::now().timestamp(),
            ));
        }
    }
    if !retries.is_empty()
        && let Err(e) = update(store, |pending| pending.extend(retries)).await
    {
        warn!(%e,"failed to journal group notice cleanup");
    }
}

pub(crate) async fn retry(bridge: &Bridge) {
    let store = bridge.store.as_ref();
    let Ok(list) = update(store, |_| {}).await else {
        return;
    };
    if list.is_empty() {
        return;
    }
    let cfg = bridge.runtime_cfg.read().await.clone();
    let mut finished = Vec::new();
    for entry in list.into_iter().take(100) {
        let (wxid, chat, title, id, created) = &entry;
        let Ok(current) = store.get_binding_by_wxid(wxid).await else {
            continue;
        };
        let allowed = current.is_some_and(|b| {
            b.tg_chat_id == *chat
                && b.tg_topic_id.is_none()
                && if *title {
                    cfg.delete_title_notices
                } else {
                    b.is_room || cfg.delete_avatar_notices
                }
        });
        if allowed
            && Utc::now().timestamp() - created < 47 * 3600
            && let Err(e) = bridge.tg.delete_message(*chat, i64::from(*id)).await
            && e.is_retryable()
        {
            continue;
        }
        finished.push(entry);
    }
    if let Err(e) = update(store, |q| q.retain(|row| !finished.contains(row))).await {
        warn!(%e,"failed to update group notice cleanup");
    }
}

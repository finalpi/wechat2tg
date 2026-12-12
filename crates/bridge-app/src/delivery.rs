use crate::bridge::Bridge;
use bridge_core::{OutboxItem, split_telegram_html};
use telegram::{SendOptions, TelegramError, TgMessage};
use tracing::warn;

pub(crate) fn checkpoint_key(id: i64) -> String {
    format!("telegram-parts-v1:{id}")
}
pub(crate) fn preparation(_: impl std::fmt::Display) -> TelegramError {
    TelegramError::Preparation("reading delivery state".into())
}
fn unknown() -> TelegramError {
    TelegramError::Transport("outgoing receipt could not be verified or saved".into())
}

pub(crate) fn retry_in(
    err: &TelegramError,
    attempt: i32,
    retries: i32,
    base_ms: u64,
) -> Option<i64> {
    if err.delivery_uncertain() {
        return None;
    }
    let shift = attempt.saturating_sub(1).clamp(0, 20);
    let delay = base_ms
        .saturating_mul(1u64 << shift)
        .min(300000)
        .div_ceil(1000)
        .max(1);
    let secs = match err {
        TelegramError::RateLimited {
            retry_after_sec, ..
        } => delay.max(*retry_after_sec),
        TelegramError::NotConnected(_) => delay,
        TelegramError::Preparation(_) if retries == 0 || attempt <= retries => delay,
        _ => return None,
    };
    Some(secs.min(i64::MAX as u64) as i64)
}

impl Bridge {
    pub(crate) async fn ensure_sending(&self, item: &OutboxItem) -> Result<(), TelegramError> {
        if !self
            .store
            .is_outbox_sending(item.id)
            .await
            .map_err(preparation)?
        {
            return Err(TelegramError::Api {
                code: 409,
                description: "delivery cancelled".into(),
            });
        }
        Ok(())
    }

    /// A stored checkpoint freezes all text, including the markup and emoji
    /// fallback decision, before the first network call. Only unsent suffixes
    /// are eligible for retry. Never repeat the first request after a timeout.
    pub(crate) async fn deliver_text_parts(
        &self,
        item: &OutboxItem,
        html: &str,
        opts: &SendOptions,
        custom: bool,
    ) -> Result<TgMessage, TelegramError> {
        let key = checkpoint_key(item.id);
        let emoji_picture = self.runtime_cfg.read().await.emoji_picture;
        let db_fallback_links = bridge_webui::v6_setting(self.store.as_ref(), "TELEGRAM_EMOJI_FALLBACK")
            .await
            .ok()
            .flatten()
            .map(|v| !v.trim().eq_ignore_ascii_case("text"))
            .unwrap_or_else(bridge_core::emoji_fallback_links_enabled);
        let fallback_links = emoji_picture || db_fallback_links;
        let effective_custom = custom && !self.tg.is_custom_emoji_rejected(item.tg_chat_id);
        let stored = self.store.get_kv(&key).await.map_err(preparation)?;
        let (chunks, mut receipts): (Vec<String>, Vec<i64>) = match stored.filter(|s| !s.is_empty())
        {
            Some(raw) => serde_json::from_str(&raw).map_err(|_| unknown())?,
            None => {
                let rendered = if opts.raw_wechat_content {
                    bridge_core::render_wechat_emoji_html_with_fallback(
                        html,
                        effective_custom,
                        fallback_links,
                        Some(4096),
                    )
                } else {
                    html.to_string()
                };
                let parts = split_telegram_html(&rendered, 4096);
                if parts.is_empty() {
                    return Err(TelegramError::Api {
                        code: 400,
                        description: "empty Telegram payload".into(),
                    });
                }
                if parts.len() > 1 {
                    let state =
                        serde_json::to_string(&(&parts, Vec::<i64>::new())).map_err(preparation)?;
                    self.store.set_kv(&key, &state).await.map_err(preparation)?;
                }
                (parts, Vec::new())
            }
        };
        if receipts.len() >= chunks.len() || receipts.iter().any(|id| *id <= 0) {
            return Err(unknown());
        }
        let mut last = None;
        for (index, part) in chunks.iter().enumerate().skip(receipts.len()) {
            self.ensure_sending(item).await?;
            let mut options = opts.clone();
            if index + 1 < chunks.len() {
                options.reply_markup = None;
            }
            let result = self.tg.send_message(item.tg_chat_id, part, &options).await;
            let sent = match result {
                Err(TelegramError::Api { code: 400, .. }) if part.contains("<tg-emoji") => {
                    self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                    let cache_json = self.tg.export_custom_emoji_cache().to_string();
                    let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                    let fallback = bridge_core::render_wechat_emoji_fallback_html(part, fallback_links);
                    match self
                        .tg
                        .send_message(item.tg_chat_id, &fallback, &options)
                        .await
                    {
                        Ok(m) => m,
                        Err(TelegramError::Api { code: 400, .. })
                            if fallback.contains("<tg-time") =>
                        {
                            let stripped = bridge_core::strip_tg_time_tags(&fallback);
                            self.tg
                                .send_message(item.tg_chat_id, &stripped, &options)
                                .await?
                        }
                        Err(e) => return Err(e),
                    }
                }
                Err(TelegramError::Api { code: 400, .. }) if part.contains("<tg-time") => {
                    let stripped = bridge_core::strip_tg_time_tags(part);
                    self.tg
                        .send_message(item.tg_chat_id, &stripped, &options)
                        .await?
                }
                Ok(msg) => {
                    let was_confirmed = self.tg.is_custom_emoji_confirmed(item.tg_chat_id);
                    let was_rejected = self.tg.is_custom_emoji_rejected(item.tg_chat_id);
                    if self.tg.observe_custom_emoji_result(item.tg_chat_id, part, &msg) {
                        let cache_json = self.tg.export_custom_emoji_cache().to_string();
                        let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                        let fallback =
                            bridge_core::render_wechat_emoji_fallback_html(part, fallback_links);
                        if fallback != *part {
                            let _ = self
                                .tg
                                .edit_message_text(item.tg_chat_id, msg.message_id, &fallback, &options)
                                .await;
                        }
                    } else if !was_confirmed && !was_rejected && self.tg.is_custom_emoji_confirmed(item.tg_chat_id) {
                        let cache_json = self.tg.export_custom_emoji_cache().to_string();
                        let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                    }
                    msg
                }
                Err(err) => return Err(err),
            };
            if sent.message_id <= 0 || sent.chat.id != item.tg_chat_id {
                return Err(unknown());
            }
            receipts.push(sent.message_id);
            if chunks.len() > 1 {
                let raw = serde_json::to_string(&(&chunks, &receipts)).map_err(|_| unknown())?;
                if let Err(error) = self.store.set_kv(&key, &raw).await {
                    warn!(%error,id=item.id,"failure saving partial Telegram receipt");
                    return Err(unknown());
                }
            }
            last = Some(sent);
        }
        last.ok_or_else(unknown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backoff_respects_floodwait_and_unknown_delivery() {
        let flood = TelegramError::RateLimited {
            retry_after_sec: 601,
            description: String::new(),
        };
        assert_eq!(retry_in(&flood, 500, 3, 5000), Some(601));
        assert_eq!(
            retry_in(&TelegramError::NotConnected("dns".into()), 40, 3, 5000),
            Some(300)
        );
        let read = TelegramError::Preparation("local".into());
        assert_eq!(retry_in(&read, 1, 3, 5000), Some(5));
        assert_eq!(retry_in(&read, 2, 3, 5000), Some(10));
        assert_eq!(retry_in(&read, 4, 3, 5000), None);
        assert_eq!(retry_in(&read, 4, 0, 5000), Some(40));
        assert_eq!(
            retry_in(&TelegramError::Transport("timeout".into()), 1, 0, 5000),
            None
        );
        assert_eq!(
            retry_in(
                &TelegramError::Api {
                    code: 503,
                    description: String::new()
                },
                1,
                3,
                5000
            ),
            None
        );
    }
}

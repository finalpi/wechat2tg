use super::*;

impl TelegramClient {
    /// Forward a previously linked history message preserving native `forward_origin.date` (`v6` parity).
    pub async fn forward_history_message(
        &self,
        source_chat: i64,
        source_id: i64,
        target_chat: i64,
        topic: Option<i64>,
    ) -> Result<i64, TelegramError> {
        self.pace_chat(target_chat).await;
        let mut body = json!({"from_chat_id":source_chat, "message_id":source_id, "chat_id":target_chat, "disable_notification":true});
        if let Some(id) = topic {
            body["message_thread_id"] = json!(id);
        }
        let result: Value = self.post_json("forwardMessage", &body).await?;
        result["message_id"]
            .as_i64()
            .filter(|v| *v > 0)
            .ok_or_else(|| TelegramError::Transport("missing forwardMessage receipt".to_owned()))
    }

    /// Copy just the previously linked message. Never enumerate other chats or topics.
    pub async fn copy_history_message(
        &self,
        source_chat: i64,
        source_id: i64,
        target_chat: i64,
        topic: Option<i64>,
    ) -> Result<i64, TelegramError> {
        self.pace_chat(target_chat).await;
        let mut body = json!({"from_chat_id":source_chat, "message_id":source_id, "chat_id":target_chat, "disable_notification":true});
        if let Some(id) = topic {
            body["message_thread_id"] = json!(id);
        }
        let result: Value = self.post_json("copyMessage", &body).await?;
        result["message_id"]
            .as_i64()
            .filter(|v| *v > 0)
            .ok_or_else(|| TelegramError::Transport("missing copyMessage receipt".to_owned()))
    }

    pub async fn send_message(
        &self,
        chat_id: i64,
        html: &str,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let text = format_outgoing_text(html, opts.raw_wechat_content);
        let disable_preview = opts.disable_link_preview.unwrap_or(true);
        let mut body = json!({
            "chat_id": chat_id,
            "text": text,
            "parse_mode": "HTML",
            "link_preview_options": link_preview_options_for_html(&text, disable_preview)
        });
        apply_json_send_opts(&mut body, opts);
        apply_ephemeral_opt(&mut body, chat_id, opts);
        self.post_json("sendMessage", &body).await
    }

    /// Plain-text `sendMessage` without `parse_mode`, used as fallback when HTML parsing fails.
    pub async fn send_plain_message(
        &self,
        chat_id: i64,
        plain: &str,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let text = format_outgoing_text(plain, opts.raw_wechat_content);
        let disable_preview = opts.disable_link_preview.unwrap_or(true);
        let mut body = json!({
            "chat_id": chat_id,
            "text": text,
            "link_preview_options": { "is_disabled": disable_preview }
        });
        apply_json_send_opts(&mut body, opts);
        apply_ephemeral_opt(&mut body, chat_id, opts);
        self.post_json("sendMessage", &body).await
    }

    pub async fn edit_message_text(
        &self,
        chat_id: i64,
        message_id: i64,
        html: &str,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        let text = format_outgoing_text(html, opts.raw_wechat_content);
        let disable_preview = opts.disable_link_preview.unwrap_or(true);
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "text": text,
            "parse_mode": "HTML",
            "link_preview_options": link_preview_options_for_html(&text, disable_preview)
        });
        if let Some(m) = opts.reply_markup.as_ref() {
            body["reply_markup"] = m
                .to_telegram_json_with_style(!opts.strip_button_styles)
                .unwrap_or_else(|| json!({ "inline_keyboard": [] }));
        }
        self.post_json("editMessageText", &body).await
    }

    pub async fn edit_message_caption(
        &self,
        chat_id: i64,
        message_id: i64,
        caption_html: &str,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        self.edit_message_caption_with_pos(chat_id, message_id, caption_html, opts, true)
            .await
    }

    /// Edits a media message caption while only passing `show_caption_above_media: true` for
    /// photo/video/animation (`above_media = true`) — NEVER for voice/audio/document
    /// (`v6:TelegramBotApiMessageSender.ts:215`).
    pub async fn edit_message_caption_with_pos(
        &self,
        chat_id: i64,
        message_id: i64,
        caption_html: &str,
        opts: &SendOptions,
        above_media: bool,
    ) -> Result<Value, TelegramError> {
        let cap = format_outgoing_text(caption_html, opts.raw_wechat_content);
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "caption": cap,
            "parse_mode": "HTML",
        });
        if above_media {
            body["show_caption_above_media"] = json!(true);
        }
        if let Some(m) = opts.reply_markup.as_ref() {
            body["reply_markup"] = m
                .to_telegram_json_with_style(!opts.strip_button_styles)
                .unwrap_or_else(|| json!({ "inline_keyboard": [] }));
        }
        self.post_json("editMessageCaption", &body).await
    }

    pub async fn edit_message_reply_markup(
        &self,
        chat_id: i64,
        message_id: i64,
        markup: Option<&InlineKeyboardMarkup>,
    ) -> Result<Value, TelegramError> {
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
        });
        if let Some(m) = markup.and_then(InlineKeyboardMarkup::to_telegram_json) {
            body["reply_markup"] = m;
        } else {
            body["reply_markup"] = json!({ "inline_keyboard": [] });
        }
        self.post_json("editMessageReplyMarkup", &body).await
    }

    pub async fn mark_revoked(&self, chat: i64, message: i64) -> bool {
        self.mark_revoked_in_topic(chat, None, message, None).await
    }

    pub async fn mark_revoked_in_topic(
        &self,
        chat: i64,
        topic_id: Option<i64>,
        message: i64,
        text: Option<&str>,
    ) -> bool {
        self.mark_revoked_in_topic_result(chat, topic_id, message, text)
            .await
            .is_ok()
    }

    pub async fn mark_revoked_in_topic_result(
        &self,
        chat: i64,
        topic_id: Option<i64>,
        message: i64,
        text: Option<&str>,
    ) -> Result<(), TelegramError> {
        // Match `origin/v6:src/webui/telegram-recall.ts:5-24`: pass `message_thread_id`,
        // `allow_sending_without_reply: true`, and actual recall notice text, preserving
        // `TelegramError` so callers can classify `"failed"` vs `"unknown"` accurately.
        self.pace_chat(chat).await;
        let mut body = json!({
            "chat_id": chat,
            "text": text.filter(|s| !s.trim().is_empty()).unwrap_or(if crate::is_default_language_en() { "Message recalled" } else { "消息已撤回" }),
            "reply_parameters": {
                "message_id": message,
                "allow_sending_without_reply": true
            }
        });
        if let Some(tid) = topic_id.filter(|&t| t > 0) {
            body["message_thread_id"] = json!(tid);
        }
        self.post_json::<TgMessage>("sendMessage", &body).await?;
        Ok(())
    }

    pub async fn set_message_reaction(
        &self,
        chat_id: i64,
        message_id: i64,
        emoji: &str,
    ) -> Result<bool, TelegramError> {
        self.post_json(
            "setMessageReaction",
            &json!({"chat_id":chat_id, "message_id":message_id,
            "reaction":[{"type":"emoji","emoji":emoji}]}),
        )
        .await
    }

    pub async fn clear_message_reaction(
        &self,
        chat_id: i64,
        message_id: i64,
    ) -> Result<bool, TelegramError> {
        self.post_json(
            "setMessageReaction",
            &json!({"chat_id": chat_id, "message_id": message_id, "reaction": []}),
        )
        .await
    }

    pub async fn send_chat_action(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        action: &str,
    ) -> Result<bool, TelegramError> {
        let mut body = json!({
            "chat_id": chat_id,
            "action": action,
        });
        if let Some(tid) = topic_id.filter(|&t| t > 0) {
            body["message_thread_id"] = json!(tid);
        }
        self.post_json("sendChatAction", &body).await
    }

    pub async fn delete_message(
        &self,
        chat_id: i64,
        message_id: i64,
    ) -> Result<bool, TelegramError> {
        self.post_json(
            "deleteMessage",
            &json!({ "chat_id": chat_id, "message_id": message_id }),
        )
        .await
    }

    pub async fn answer_callback_query(
        &self,
        callback_query_id: &str,
        text: Option<&str>,
        show_alert: bool,
    ) -> Result<bool, TelegramError> {
        let mut body = json!({
            "callback_query_id": callback_query_id,
            "show_alert": show_alert,
        });
        if let Some(t) = text {
            let formatted = if is_bot_ui_emoji_enabled() {
                t.to_string()
            } else {
                strip_bot_ui_emojis(t)
            };
            body["text"] = json!(formatted);
        }
        self.post_json("answerCallbackQuery", &body).await
    }

    pub async fn answer_inline_query(
        &self,
        inline_query_id: &str,
        results: &[InlineQueryResultArticle],
        cache_time: u32,
        is_personal: bool,
    ) -> Result<bool, TelegramError> {
        let serialized: Vec<Value> = results.iter().map(|r| r.to_telegram_json()).collect();
        self.post_json(
            "answerInlineQuery",
            &json!({
                "inline_query_id": inline_query_id,
                "results": serialized,
                "cache_time": cache_time,
                "is_personal": is_personal,
            }),
        )
        .await
    }

}


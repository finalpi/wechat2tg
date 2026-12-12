use super::*;

impl TelegramClient {
    /// Sends a Bot API 10.1+ Rich Message using Rich HTML and optional inline photo attachments.
    pub async fn send_rich_message(
        &self,
        chat_id: i64,
        rich_html: &str,
        attachments: &[RichMediaAttachment],
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let rich_html = format_outgoing_text(rich_html, opts.raw_wechat_content);
        let rich_json_blocks = rich_html
            .trim_start()
            .starts_with('{')
            .then(|| serde_json::from_str::<Value>(&rich_html).ok())
            .flatten()
            .filter(|v| v.get("blocks").and_then(Value::as_array).is_some());

        if attachments.is_empty() {
            let rich_obj = if let Some(mut obj) = rich_json_blocks {
                if obj.get("skip_entity_detection").is_none() {
                    obj["skip_entity_detection"] = json!(true);
                }
                obj
            } else {
                json!({
                    "html": rich_html,
                    "skip_entity_detection": true
                })
            };
            let mut body = json!({
                "chat_id": chat_id,
                "rich_message": rich_obj
            });
            if let Some(tid) = opts.topic_id {
                body["message_thread_id"] = json!(tid);
            }
            if let Some(reply_id) = opts.reply_to_message_id {
                body["reply_parameters"] = json!({
                    "message_id": reply_id,
                    "allow_sending_without_reply": true
                });
            }
            if let Some(markup) = opts
                .reply_markup
                .as_ref()
                .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
            {
                body["reply_markup"] = markup;
            }
            if opts.disable_notification {
                body["disable_notification"] = json!(true);
            }
            if opts.protect_content {
                body["protect_content"] = json!(true);
            }
            apply_ephemeral_opt(&mut body, chat_id, opts);
            return self.post_json("sendRichMessage", &body).await;
        }

        let is_blocks_mode = rich_json_blocks.is_some();
        let rich = if let Some(mut obj) = rich_json_blocks {
            // Bot API 10.1+ `blocks` mode (`v6:TelegramArticleMessage.ts:39`) must NOT include a
            // top-level `media` array; photo blocks reference `attach://<id>` directly.
            if obj.get("skip_entity_detection").is_none() {
                obj["skip_entity_detection"] = json!(true);
            }
            obj
        } else {
            let media: Vec<Value> = attachments
                .iter()
                .map(|a| {
                    json!({
                        "id": format!("img_{}", a.id),
                        "media": {
                            "type": "photo",
                            "media": format!("attach://img_{}", a.id)
                        }
                    })
                })
                .collect();
            json!({
                "html": rich_html,
                "media": media,
                "skip_entity_detection": true
            })
        };
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .text("rich_message", rich.to_string());
        if let Some(tid) = opts.topic_id {
            form = form.text("message_thread_id", tid.to_string());
        }
        if let Some(reply_id) = opts.reply_to_message_id {
            form = form.text(
                "reply_parameters",
                json!({
                    "message_id": reply_id,
                    "allow_sending_without_reply": true
                })
                .to_string(),
            );
        }
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            form = form.text("reply_markup", markup.to_string());
        }
        if opts.disable_notification {
            form = form.text("disable_notification", "true");
        }
        if opts.protect_content {
            form = form.text("protect_content", "true");
        }
        if chat_id < 0
            && let Some(uid) = opts.ephemeral_user_id
            && uid > 0
            && self.allows_ephemeral(chat_id)
        {
            form = form.text(
                "ephemeral_message_parameters",
                json!({ "receiver_user_id": uid }).to_string(),
            );
        }
        for a in attachments {
            let field = if is_blocks_mode {
                a.id.clone()
            } else {
                format!("img_{}", a.id)
            };
            let mime = if a.bytes.starts_with(b"\x89PNG\r\n\x1A\n") {
                "image/png"
            } else if a.bytes.starts_with(b"GIF87a") || a.bytes.starts_with(b"GIF89a") {
                "image/gif"
            } else if a.bytes.len() >= 12 && &a.bytes[0..4] == b"RIFF" && &a.bytes[8..12] == b"WEBP"
            {
                "image/webp"
            } else {
                "image/jpeg"
            };
            let part = Part::bytes(a.bytes.clone())
                .file_name(a.file_name.clone())
                .mime_str(mime)
                .map_err(|e| TelegramError::Transport(e.to_string()))?;
            form = form.part(field, part);
        }
        self.post_multipart("sendRichMessage", form).await
    }

    /// Sends a Bot API 10.1+ Rich Message using a raw `rich_message` JSON object (e.g. `{ blocks: [...] }`).
    pub async fn send_rich_payload(
        &self,
        chat_id: i64,
        rich_message: &Value,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let rich_formatted = format_rich_payload_json(rich_message, opts.raw_wechat_content);
        let mut body = json!({
            "chat_id": chat_id,
            "rich_message": rich_formatted,
        });
        if let Some(tid) = opts.topic_id {
            body["message_thread_id"] = json!(tid);
        }
        if let Some(reply_id) = opts.reply_to_message_id {
            body["reply_parameters"] = json!({
                "message_id": reply_id,
                "allow_sending_without_reply": true
            });
        }
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            body["reply_markup"] = markup;
        }
        if opts.disable_notification {
            body["disable_notification"] = json!(true);
        }
        if opts.protect_content {
            body["protect_content"] = json!(true);
        }
        apply_ephemeral_opt(&mut body, chat_id, opts);
        self.post_json("sendRichMessage", &body).await
    }

    /// Edits a Bot API 10.1+ Rich Message in-place via `editMessageText({ rich_message })`.
    pub async fn edit_rich_payload(
        &self,
        chat_id: i64,
        message_id: i64,
        rich_message: &Value,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        let rich_formatted = format_rich_payload_json(rich_message, opts.raw_wechat_content);
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "rich_message": rich_formatted,
        });
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            body["reply_markup"] = markup;
        }
        self.post_json("editMessageText", &body).await
    }

    /// Edits a Bot API 10.2+ ephemeral Rich Message via `editEphemeralMessageText({ rich_message })`.
    pub async fn edit_ephemeral_rich_payload(
        &self,
        chat_id: i64,
        receiver_user_id: i64,
        ephemeral_message_id: i64,
        rich_message: &Value,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        let rich_formatted = format_rich_payload_json(rich_message, opts.raw_wechat_content);
        let mut body = json!({
            "chat_id": chat_id,
            "receiver_user_id": receiver_user_id,
            "ephemeral_message_id": ephemeral_message_id,
            "rich_message": rich_formatted,
        });
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            body["reply_markup"] = markup;
        }
        self.post_json("editEphemeralMessageText", &body).await
    }

    /// Edits a Bot API 10.2+ ephemeral HTML message via `editEphemeralMessageText`.
    pub async fn edit_ephemeral_text(
        &self,
        chat_id: i64,
        receiver_user_id: i64,
        ephemeral_message_id: i64,
        html: &str,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        let text = format_outgoing_text(html, opts.raw_wechat_content);
        let disable_preview = opts.disable_link_preview.unwrap_or(true);
        let mut body = json!({
            "chat_id": chat_id,
            "receiver_user_id": receiver_user_id,
            "ephemeral_message_id": ephemeral_message_id,
            "text": text,
            "parse_mode": "HTML",
            "link_preview_options": link_preview_options_for_html(&text, disable_preview),
        });
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            body["reply_markup"] = markup;
        }
        self.post_json("editEphemeralMessageText", &body).await
    }

    /// Deletes a Bot API 10.2+ ephemeral message via `deleteEphemeralMessage`.
    pub async fn delete_ephemeral_message(
        &self,
        chat_id: i64,
        receiver_user_id: i64,
        ephemeral_message_id: i64,
    ) -> Result<bool, TelegramError> {
        self.post_json(
            "deleteEphemeralMessage",
            &json!({
                "chat_id": chat_id,
                "receiver_user_id": receiver_user_id,
                "ephemeral_message_id": ephemeral_message_id,
            }),
        )
        .await
    }

    /// Deletes either an ephemeral card (`deleteEphemeralMessage`) or regular message (`deleteMessage`).
    /// Mirrors `origin/v6:deleteCardByRef`.
    pub async fn delete_card_by_ref(&self, card_ref: &CardMessageRef) -> bool {
        if let (Some(eph_id), Some(uid)) = (card_ref.ephemeral_message_id, card_ref.ephemeral_user_id)
            && eph_id > 0
            && uid > 0
        {
            return self
                .delete_ephemeral_message(card_ref.chat_id, uid, eph_id)
                .await
                .is_ok();
        }
        if let Some(mid) = card_ref.message_id
            && mid > 0
        {
            return self.delete_message(card_ref.chat_id, mid).await.is_ok();
        }
        false
    }

    /// Edits either an ephemeral card or regular message with fallback HTML.
    /// Mirrors `origin/v6:editCardByRef`.
    pub async fn edit_card_by_ref(&self, card_ref: &CardMessageRef, html: &str) -> bool {
        let opts = SendOptions::default();
        if let (Some(eph_id), Some(uid)) = (card_ref.ephemeral_message_id, card_ref.ephemeral_user_id)
            && eph_id > 0
            && uid > 0
        {
            return self
                .edit_ephemeral_text(card_ref.chat_id, uid, eph_id, html, &opts)
                .await
                .is_ok();
        }
        if let Some(mid) = card_ref.message_id
            && mid > 0
        {
            return self
                .edit_message_text(card_ref.chat_id, mid, html, &opts)
                .await
                .is_ok();
        }
        false
    }

    /// Dismisses an interactive panel: deletes ephemeral message via `deleteEphemeralMessage`
    /// or regular message via `deleteMessage`, optionally falling back to editing text.
    /// Mirrors `origin/v6:dismissRichCard`.
    pub async fn dismiss_rich_card(
        &self,
        msg: &TgMessage,
        fallback_user_id: Option<i64>,
        fallback_html: Option<&str>,
    ) -> bool {
        let card_ref = msg.card_ref(fallback_user_id);
        if self.delete_card_by_ref(&card_ref).await {
            return true;
        }
        if let Some(html) = fallback_html {
            return self.edit_card_by_ref(&card_ref, html).await;
        }
        false
    }

    pub fn is_rich_rejected(&self, chat_id: i64) -> bool {
        !self.allows_rich(chat_id)
    }

    pub(super) fn allows_rich(&self, chat_id: i64) -> bool {
        self.rich_rejected
            .lock()
            .map(|mut g| match g.get(&chat_id).copied() {
                Some(ts) if ts.elapsed() < CAPABILITY_REJECT_TTL => false,
                Some(_) => {
                    g.remove(&chat_id);
                    true
                }
                None => true,
            })
            .unwrap_or(true)
    }

    pub fn reject_rich(&self, chat_id: i64) {
        if let Ok(mut g) = self.rich_rejected.lock() {
            if g.len() >= 1024 {
                g.retain(|_, ts| ts.elapsed() < CAPABILITY_REJECT_TTL);
                if g.len() >= 1024 {
                    g.clear();
                }
            }
            g.insert(chat_id, Instant::now());
        }
    }

    pub(super) fn allows_ephemeral(&self, chat_id: i64) -> bool {
        self.ephemeral_rejected
            .lock()
            .map(|mut g| match g.get(&chat_id).copied() {
                Some(ts) if ts.elapsed() < CAPABILITY_REJECT_TTL => false,
                Some(_) => {
                    g.remove(&chat_id);
                    true
                }
                None => true,
            })
            .unwrap_or(true)
    }

    pub(super) fn reject_ephemeral(&self, chat_id: i64) {
        if let Ok(mut g) = self.ephemeral_rejected.lock() {
            if g.len() >= 1024 {
                g.retain(|_, ts| ts.elapsed() < CAPABILITY_REJECT_TTL);
                if g.len() >= 1024 {
                    g.clear();
                }
            }
            g.insert(chat_id, Instant::now());
        }
    }

    /// Rich-first & Bot API 10.2 ephemeral-aware card delivery matching
    /// `origin/v6:src/util/TelegramRichCard.ts:deliverRichCard`.
    #[allow(clippy::too_many_arguments)]
    pub async fn deliver_rich_card_ref(
        &self,
        chat_id: i64,
        html: &str,
        rich_html: Option<&str>,
        rich_payload: Option<&Value>,
        edit_ref: Option<&CardMessageRef>,
        opts: &SendOptions,
        compatibility: bool,
    ) -> Result<RichCardResult, TelegramError> {
        let rich_val = if !compatibility {
            if let Some(p) = rich_payload {
                Some(p.clone())
            } else {
                let rh = rich_html
                    .map(str::to_string)
                    .unwrap_or_else(|| auto_html_to_rich_html(html));
                Some(json!({
                    "html": format_outgoing_text(&rh, opts.raw_wechat_content),
                    "skip_entity_detection": true,
                }))
            }
        } else {
            None
        };

        let is_group = chat_id < 0;
        let edit_eph_id = edit_ref.and_then(|r| r.ephemeral_message_id.filter(|&id| id > 0));
        let eph_uid = opts
            .ephemeral_user_id
            .or_else(|| edit_ref.and_then(|r| r.ephemeral_user_id))
            .filter(|&u| u > 0);
        let want_ephemeral = !compatibility
            && is_group
            && eph_uid.is_some()
            && (edit_eph_id.is_some() || (edit_ref.is_none() && opts.ephemeral_user_id.is_some()))
            && self.allows_ephemeral(chat_id);

        if want_ephemeral && let Some(receiver_uid) = eph_uid {
            if let Some(eph_id) = edit_eph_id {
                if self.allows_rich(chat_id)
                    && let Some(rv) = &rich_val
                {
                    match self
                        .edit_ephemeral_rich_payload(chat_id, receiver_uid, eph_id, rv, opts)
                        .await
                    {
                        Ok(_) => {
                            return Ok(RichCardResult {
                                message_id: Some(eph_id),
                                ephemeral: true,
                            });
                        }
                        Err(ref e) if is_not_modified_err(e) => {
                            return Ok(RichCardResult {
                                message_id: Some(eph_id),
                                ephemeral: true,
                            });
                        }
                        Err(ref e) if is_rich_rejected_err(e) => {
                            self.reject_rich(chat_id);
                        }
                        Err(ref e) if is_ephemeral_rejected_err(e) => {
                            self.reject_ephemeral(chat_id);
                        }
                        Err(_) => {}
                    }
                }
                if self.allows_ephemeral(chat_id) {
                    match self
                        .edit_ephemeral_text(chat_id, receiver_uid, eph_id, html, opts)
                        .await
                    {
                        Ok(_) => {
                            return Ok(RichCardResult {
                                message_id: Some(eph_id),
                                ephemeral: true,
                            });
                        }
                        Err(ref e) if is_not_modified_err(e) => {
                            return Ok(RichCardResult {
                                message_id: Some(eph_id),
                                ephemeral: true,
                            });
                        }
                        Err(ref e) if is_ephemeral_rejected_err(e) => {
                            self.reject_ephemeral(chat_id);
                        }
                        Err(_) => {}
                    }
                }
                // NEVER leak an existing ephemeral group card into a public group message on
                // transient edit failure (`v6:TelegramRichCard.ts:356-445`). If ephemeral is still
                // allowed, send a fresh ephemeral card instead; otherwise fail closed.
                if self.allows_ephemeral(chat_id) {
                    let mut eph_opts = opts.clone();
                    eph_opts.ephemeral_user_id = Some(receiver_uid);
                    if self.allows_rich(chat_id)
                        && let Some(rv) = &rich_val
                        && let Ok(sent) = self.send_rich_payload(chat_id, rv, &eph_opts).await
                    {
                        return Ok(RichCardResult {
                            message_id: sent.any_message_id(),
                            ephemeral: true,
                        });
                    }
                    if let Ok(sent) = self.send_message(chat_id, html, &eph_opts).await {
                        return Ok(RichCardResult {
                            message_id: sent.any_message_id(),
                            ephemeral: true,
                        });
                    }
                }
                return Ok(RichCardResult {
                    message_id: Some(eph_id),
                    ephemeral: true,
                });
            } else if edit_ref.is_none() {
                let mut eph_opts = opts.clone();
                eph_opts.ephemeral_user_id = Some(receiver_uid);
                if self.allows_rich(chat_id)
                    && let Some(rv) = &rich_val
                {
                    match self.send_rich_payload(chat_id, rv, &eph_opts).await {
                        Ok(sent) => {
                            return Ok(RichCardResult {
                                message_id: sent.any_message_id(),
                                ephemeral: true,
                            });
                        }
                        Err(ref e) if is_rich_rejected_err(e) => {
                            self.reject_rich(chat_id);
                        }
                        Err(ref e) if is_ephemeral_rejected_err(e) => {
                            self.reject_ephemeral(chat_id);
                        }
                        Err(_) => {}
                    }
                }
                if self.allows_ephemeral(chat_id) {
                    match self.send_message(chat_id, html, &eph_opts).await {
                        Ok(sent) => {
                            return Ok(RichCardResult {
                                message_id: sent.any_message_id(),
                                ephemeral: true,
                            });
                        }
                        Err(ref e) if is_ephemeral_rejected_err(e) => {
                            self.reject_ephemeral(chat_id);
                        }
                        Err(_) => {}
                    }
                }
            }
        }

        // Regular (non-ephemeral) delivery / edit path — strip ephemeral_user_id so fallbacks never resend it.
        // Note: `v6` (`TelegramDisplayPolicy.ts` / `TelegramKeyboard.ts`) preserves Bot API 9.4 button `style`
        // in `compatible` mode as well, only disabling `customEmoji`, `richMessage`, and `ephemeral`.
        let mut regular_opts = opts.clone();
        regular_opts.ephemeral_user_id = None;
        let regular_edit_id = edit_ref.and_then(|r| r.message_id.filter(|&id| id > 0));

        if !compatibility
            && self.allows_rich(chat_id)
            && let Some(rv) = &rich_val
        {
            if let Some(mid) = regular_edit_id {
                match self.edit_rich_payload(chat_id, mid, rv, &regular_opts).await {
                    Ok(_) => {
                        return Ok(RichCardResult {
                            message_id: Some(mid),
                            ephemeral: false,
                        });
                    }
                    Err(ref e) if is_not_modified_err(e) => {
                        return Ok(RichCardResult {
                            message_id: Some(mid),
                            ephemeral: false,
                        });
                    }
                    Err(ref e) if is_rich_rejected_err(e) => {
                        self.reject_rich(chat_id);
                    }
                    Err(ref e) if is_uneditable_err(e) => {
                        // On uneditable transition (e.g. photo -> rich), retry `sendRichMessage`
                        // and clean up the old message before ever downgrading to plain HTML
                        // (`v6:TelegramRichCard.ts:386-399`).
                        match self.send_rich_payload(chat_id, rv, &regular_opts).await {
                            Ok(sent) => {
                                let _ = self.delete_message(chat_id, mid).await;
                                return Ok(RichCardResult {
                                    message_id: sent.any_message_id(),
                                    ephemeral: false,
                                });
                            }
                            Err(ref e) if is_rich_rejected_err(e) => {
                                self.reject_rich(chat_id);
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    Err(e) => return Err(e),
                }
            } else {
                match self.send_rich_payload(chat_id, rv, &regular_opts).await {
                    Ok(sent) => {
                        return Ok(RichCardResult {
                            message_id: sent.any_message_id(),
                            ephemeral: false,
                        });
                    }
                    Err(ref e) if is_rich_rejected_err(e) => {
                        self.reject_rich(chat_id);
                    }
                    Err(e) => return Err(e),
                }
            }
        }

        if let Some(mid) = regular_edit_id {
            match self.edit_message_text(chat_id, mid, html, &regular_opts).await {
                Ok(_) => {
                    return Ok(RichCardResult {
                        message_id: Some(mid),
                        ephemeral: false,
                    });
                }
                Err(ref e) if is_not_modified_err(e) => {
                    return Ok(RichCardResult {
                        message_id: Some(mid),
                        ephemeral: false,
                    });
                }
                Err(ref e) if is_uneditable_err(e) => {}
                Err(e) => return Err(e),
            }
        }
        let sent = match self.send_message(chat_id, html, &regular_opts).await {
            Ok(msg) => msg,
            Err(err @ TelegramError::Api { code: 400, .. }) => {
                // Match `v6:TelegramRichCard.ts:490-509`: fall back to plain text ONLY when
                // Telegram rejects the HTML payload (HTTP 400), never on timeouts or 429/403.
                let plain = Self::strip_html_to_plain(html);
                if plain.is_empty() {
                    return Err(err);
                }
                match self.send_plain_message(chat_id, &plain, &regular_opts).await {
                    Ok(msg) => msg,
                    Err(_) => return Err(err),
                }
            }
            Err(err) => return Err(err),
        };
        if let Some(old_mid) = regular_edit_id {
            let _ = self.delete_message(chat_id, old_mid).await;
        }
        Ok(RichCardResult {
            message_id: sent.any_message_id(),
            ephemeral: false,
        })
    }

/// Strips HTML tags and decodes common HTML entities for plain-text fallback when Telegram rejects HTML markup.
pub(super) fn strip_html_to_plain(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
        .trim()
        .to_string()
}

    /// Rich-first Bot UI card delivery matching `origin/v6:src/util/TelegramRichCard.ts`.
    /// Tries `sendRichMessage` / `editMessageText({ rich_message })`, transparently falling back
    /// to standard HTML `sendMessage` / `editMessageText` if rich messages are unsupported.
    #[allow(clippy::too_many_arguments)]
    pub async fn deliver_rich_card(
        &self,
        chat_id: i64,
        html: &str,
        rich_html: Option<&str>,
        rich_payload: Option<&Value>,
        edit_message_id: Option<i64>,
        opts: &SendOptions,
        compatibility: bool,
    ) -> Result<i64, TelegramError> {
        let edit_ref = edit_message_id
            .filter(|&mid| mid > 0)
            .map(|mid| CardMessageRef::regular(chat_id, mid));
        let res = self
            .deliver_rich_card_ref(
                chat_id,
                html,
                rich_html,
                rich_payload,
                edit_ref.as_ref(),
                opts,
                compatibility,
            )
            .await?;
        Ok(res.message_id.unwrap_or(0))
    }

}


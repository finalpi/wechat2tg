use super::*;

impl TelegramClient {
    pub async fn send_photo(
        &self,
        chat_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .part("photo", part);
        form = apply_media_form_opts(form, caption_html, opts, true);
        self.post_multipart("sendPhoto", form).await
    }

    pub async fn send_voice(
        &self,
        chat_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        duration_sec: Option<u32>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .part("voice", part);
        if let Some(dur) = duration_sec {
            form = form.text("duration", dur.to_string());
        }
        form = apply_media_form_opts(form, caption_html, opts, false);
        self.post_multipart("sendVoice", form).await
    }

    pub async fn send_document(
        &self,
        chat_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .part("document", part);
        form = apply_media_form_opts(form, caption_html, opts, false);
        self.post_multipart("sendDocument", form).await
    }

    pub async fn send_video(
        &self,
        chat_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        duration_sec: Option<u32>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.send_video_full(
            chat_id,
            file_name,
            bytes,
            duration_sec,
            None,
            None,
            None,
            None,
            caption_html,
            opts,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_video_full(
        &self,
        chat_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        duration_sec: Option<u32>,
        width: Option<u32>,
        height: Option<u32>,
        thumbnail: Option<Vec<u8>>,
        cover: Option<Vec<u8>>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .text("supports_streaming", "true")
            .part("video", part);
        if let Some(dur) = duration_sec {
            form = form.text("duration", dur.to_string());
        }
        if let Some(w) = width.filter(|v| *v > 0) {
            form = form.text("width", w.to_string());
        }
        if let Some(h) = height.filter(|v| *v > 0) {
            form = form.text("height", h.to_string());
        }
        if let Some(thumb) = thumbnail.filter(|b| !b.is_empty()) {
            let tpart = Part::bytes(thumb)
                .file_name("thumb.jpg".to_string())
                .mime_str("image/jpeg")
                .map_err(|e| TelegramError::Transport(e.to_string()))?;
            form = form.text("thumbnail", "attach://video_thumb").part("video_thumb", tpart);
        }
        if let Some(cov) = cover.filter(|b| !b.is_empty()) {
            let cpart = Part::bytes(cov)
                .file_name("cover.jpg".to_string())
                .mime_str("image/jpeg")
                .map_err(|e| TelegramError::Transport(e.to_string()))?;
            form = form.text("cover", "attach://video_cover").part("video_cover", cpart);
        }
        form = apply_media_form_opts(form, caption_html, opts, true);
        self.post_multipart("sendVideo", form).await
    }

    pub async fn send_animation(
        &self,
        chat_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .part("animation", part);
        form = apply_media_form_opts(form, caption_html, opts, true);
        self.post_multipart("sendAnimation", form).await
    }

    pub async fn send_sticker(
        &self,
        chat_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .part("sticker", part);
        form = apply_media_form_opts(form, None, opts, false);
        self.post_multipart("sendSticker", form).await
    }

    pub async fn send_venue(
        &self,
        chat_id: i64,
        latitude: f64,
        longitude: f64,
        title: &str,
        address: &str,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let mut body = json!({
            "chat_id": chat_id,
            "latitude": latitude,
            "longitude": longitude,
            "title": title,
            "address": address,
        });
        apply_json_send_opts(&mut body, opts);
        self.post_json("sendVenue", &body).await
    }

    pub async fn send_location(
        &self,
        chat_id: i64,
        latitude: f64,
        longitude: f64,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let mut body = json!({
            "chat_id": chat_id,
            "latitude": latitude,
            "longitude": longitude,
        });
        apply_json_send_opts(&mut body, opts);
        self.post_json("sendLocation", &body).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn edit_message_media_video(
        &self,
        chat_id: i64,
        message_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        duration_sec: Option<u32>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        self.edit_message_media_video_full(
            chat_id,
            message_id,
            file_name,
            bytes,
            duration_sec,
            None,
            None,
            None,
            None,
            caption_html,
            opts,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn edit_message_media_video_full(
        &self,
        chat_id: i64,
        message_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        duration_sec: Option<u32>,
        width: Option<u32>,
        height: Option<u32>,
        thumbnail: Option<Vec<u8>>,
        cover: Option<Vec<u8>>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        self.pace_chat(chat_id).await;
        let mut media = json!({
            "type": "video",
            "media": "attach://video_file",
            "supports_streaming": true,
        });
        if let Some(dur) = duration_sec {
            media["duration"] = json!(dur);
        }
        if let Some(w) = width.filter(|&v| v > 0) {
            media["width"] = json!(w);
        }
        if let Some(h) = height.filter(|&v| v > 0) {
            media["height"] = json!(h);
        }
        let has_thumb = thumbnail.as_ref().is_some_and(|b| !b.is_empty());
        let has_cover = cover.as_ref().is_some_and(|b| !b.is_empty());
        if has_thumb {
            media["thumbnail"] = json!("attach://thumb_file");
        }
        if has_cover {
            media["cover"] = json!("attach://cover_file");
        }
        if let Some(cap) = caption_html
            && !cap.is_empty()
        {
            media["caption"] = json!(format_outgoing_text(cap, opts.raw_wechat_content));
            media["parse_mode"] = json!("HTML");
            media["show_caption_above_media"] = json!(true);
        }
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .text("message_id", message_id.to_string())
            .text("media", media.to_string())
            .part("video_file", part);
        if let Some(tb) = thumbnail.filter(|b| !b.is_empty()) {
            form = form.part("thumb_file", Part::bytes(tb).file_name("thumb.jpg"));
        }
        if let Some(cb) = cover.filter(|b| !b.is_empty()) {
            form = form.part("cover_file", Part::bytes(cb).file_name("cover.jpg"));
        }
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            form = form.text("reply_markup", markup.to_string());
        } else {
            form = form.text("reply_markup", json!({ "inline_keyboard": [] }).to_string());
        }
        self.post_multipart("editMessageMedia", form).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn edit_message_media_photo(
        &self,
        chat_id: i64,
        message_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        self.pace_chat(chat_id).await;
        let mut media = json!({
            "type": "photo",
            "media": "attach://photo_file",
        });
        if let Some(cap) = caption_html
            && !cap.is_empty()
        {
            media["caption"] = json!(format_outgoing_text(cap, opts.raw_wechat_content));
            media["parse_mode"] = json!("HTML");
            media["show_caption_above_media"] = json!(true);
        }
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .text("message_id", message_id.to_string())
            .text("media", media.to_string())
            .part("photo_file", part);
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            form = form.text("reply_markup", markup.to_string());
        } else {
            form = form.text("reply_markup", json!({ "inline_keyboard": [] }).to_string());
        }
        self.post_multipart("editMessageMedia", form).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn edit_message_media_document(
        &self,
        chat_id: i64,
        message_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        self.pace_chat(chat_id).await;
        let mut media = json!({
            "type": "document",
            "media": "attach://doc_file",
        });
        if let Some(cap) = caption_html
            && !cap.is_empty()
        {
            media["caption"] = json!(format_outgoing_text(cap, opts.raw_wechat_content));
            media["parse_mode"] = json!("HTML");
        }
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .text("message_id", message_id.to_string())
            .text("media", media.to_string())
            .part("doc_file", part);
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            form = form.text("reply_markup", markup.to_string());
        } else {
            form = form.text("reply_markup", json!({ "inline_keyboard": [] }).to_string());
        }
        self.post_multipart("editMessageMedia", form).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn edit_message_media_animation(
        &self,
        chat_id: i64,
        message_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        self.pace_chat(chat_id).await;
        let mut media = json!({
            "type": "animation",
            "media": "attach://anim_file",
        });
        if let Some(cap) = caption_html
            && !cap.is_empty()
        {
            media["caption"] = json!(format_outgoing_text(cap, opts.raw_wechat_content));
            media["parse_mode"] = json!("HTML");
            media["show_caption_above_media"] = json!(true);
        }
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .text("message_id", message_id.to_string())
            .text("media", media.to_string())
            .part("anim_file", part);
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            form = form.text("reply_markup", markup.to_string());
        } else {
            form = form.text("reply_markup", json!({ "inline_keyboard": [] }).to_string());
        }
        self.post_multipart("editMessageMedia", form).await
    }

    /// Edits an existing Telegram photo/video/animation in-place by its `file_id`,
    /// applying native `has_spoiler: true` and an updated HTML caption (zero re-upload).
    pub async fn edit_message_media_spoiler(
        &self,
        chat_id: i64,
        message_id: i64,
        media_kind: &str,
        file_id: &str,
        caption_html: &str,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        self.pace_chat(chat_id).await;
        let mut media = json!({
            "type": media_kind,
            "media": file_id,
            "has_spoiler": true,
            "caption": format_outgoing_text(caption_html, opts.raw_wechat_content),
            "parse_mode": "HTML",
            "show_caption_above_media": true,
        });
        if media_kind == "video" {
            media["supports_streaming"] = json!(true);
        }
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "media": media,
        });
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            body["reply_markup"] = markup;
        }
        self.post_json("editMessageMedia", &body).await
    }

    pub async fn get_file(&self, file_id: &str) -> Result<TgFile, TelegramError> {
        self.post_json("getFile", &json!({ "file_id": file_id }))
            .await
    }

    /// Downloads a Telegram file with bounded backoff retry on transient network drops (e.g. ECONNRESET)
    /// and guarantees the Bot Token is never leaked in logs or error messages.
    pub async fn download_file_bytes(
        &self,
        file_id: &str,
    ) -> Result<(String, Vec<u8>), TelegramError> {
        let file = self.get_file(file_id).await?;
        let path = file.file_path.ok_or_else(|| TelegramError::Api {
            code: 400,
            description: "Telegram getFile returned no file_path".into(),
        })?;
        let url = self.file_url(&path);
        let delays = [Duration::from_millis(500), Duration::from_millis(1500)];

        for attempt in 0..=delays.len() {
            match self.http.get(&url).send().await {
                Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                    Ok(bytes) => {
                        let name = path.rsplit('/').next().unwrap_or("file.bin").to_string();
                        return Ok((name, bytes.to_vec()));
                    }
                    Err(err) => {
                        let safe = self.redact(&err.to_string());
                        if attempt < delays.len() {
                            warn!(attempt = attempt + 1, err = %safe, "transient Telegram file read failure, retrying");
                            tokio::time::sleep(delays[attempt]).await;
                            continue;
                        }
                        return Err(TelegramError::Transport(safe));
                    }
                },
                Ok(resp) => {
                    let status = resp.status().as_u16() as i64;
                    if status >= 500 && attempt < delays.len() {
                        warn!(
                            attempt = attempt + 1,
                            status, "Telegram file server error, retrying"
                        );
                        tokio::time::sleep(delays[attempt]).await;
                        continue;
                    }
                    return Err(TelegramError::Api {
                        code: status,
                        description: format!("file download HTTP {status}"),
                    });
                }
                Err(err) => {
                    let safe = self.redact(&err.to_string());
                    if attempt < delays.len() {
                        warn!(attempt = attempt + 1, err = %safe, "transient Telegram file download error, retrying");
                        tokio::time::sleep(delays[attempt]).await;
                        continue;
                    }
                    return Err(TelegramError::Transport(safe));
                }
            }
        }
        unreachable!()
    }

}


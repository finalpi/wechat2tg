use crate::MtprotoConfig;
use crate::events::{MtprotoEvent, MtprotoRole};
use crate::session::BridgeMtprotoSession;
use anyhow::{Context, Result, anyhow, bail};
use bridge_storage::BridgeStore;
use grammers_client::Client;
use grammers_client::parsers::parse_html_message;
use grammers_client::update::Update;
use grammers_mtsender::{SenderPool, UpdatesConfiguration};
use grammers_session::Session;
use grammers_session::types::{PeerId, PeerKind, PeerRef};
use grammers_tl_types as tl;
use std::io::Cursor;
use std::sync::Arc;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

/// Metadata + raw bytes returned when fetching message media over Bot MTProto
/// (used for >20 MiB downloads and `StickerCollectionHistory` parity).
#[derive(Debug, Clone)]
pub struct DownloadedMtprotoMedia {
    pub bytes: Vec<u8>,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
    pub is_photo: bool,
    pub is_animated: bool,
}

/// Bot-authenticated MTProto client (replaces `BotMTProtoClient` + `TelegramApiMessageSender`).
///
/// Primary responsibilities:
/// - Download files > 20 MiB when Telegram Bot API HTTP `getFile` rejects them.
/// - Upload and send files > 50 MiB (up to 2 GiB) using 4-worker `SaveBigFilePart`.
/// - Delete messages via MTProto and stream `MessageDeleted` events for WeChat revoke sync.
#[derive(Clone)]
pub struct BotMtprotoClient {
    client: Client,
    session: Arc<BridgeMtprotoSession>,
    bot_id: i64,
    bot_username: Option<String>,
}

impl BotMtprotoClient {
    /// Connects the Bot MTProto session, signs in via `bot_token` if needed,
    /// persists the session to `BridgeStore`, and spawns the update listener.
    pub async fn connect_and_start(
        cfg: &MtprotoConfig,
        bot_token: &str,
        store: Arc<dyn BridgeStore>,
        event_tx: mpsc::Sender<MtprotoEvent>,
    ) -> Result<Self> {
        let (session, _imported) = BridgeMtprotoSession::load_or_import_legacy(
            "bot",
            store,
            cfg.legacy_bot_session_dir.as_deref(),
            cfg.legacy_bot_string_session.as_deref(),
        )
        .await?;
        let session = Arc::new(session);
        let pool = SenderPool::with_configuration(
            Arc::clone(&session),
            cfg.api_id,
            cfg.connection_params("bot"),
        );
        let client = Client::new(pool.handle);
        let runner = pool.runner;
        let updates_rx = pool.updates;

        tokio::spawn(async move {
            runner.run().await;
            warn!("Bot MTProto SenderPoolRunner exited");
        });

        let (bot_id, bot_username) = if client.is_authorized().await? {
            let me = client.get_me().await?;
            let id = me.id().bare_id().unwrap_or(0);
            let username = me.username().map(ToString::to_string);
            info!(bot_id = id, username = ?username, "Bot MTProto session restored");
            (id, username)
        } else {
            let me = client
                .bot_sign_in(bot_token, &cfg.api_hash)
                .await
                .map_err(|e| anyhow!("Bot MTProto sign-in failed: {e}"))?;
            session.save_now().await?;
            let id = me.id().bare_id().unwrap_or(0);
            let username = me.username().map(ToString::to_string);
            info!(bot_id = id, username = ?username, "Bot MTProto signed in and persisted");
            (id, username)
        };

        // Spawn Bot MTProto update listener (captures MessageDeleted for WeChat revoke sync).
        let stream_client = client.clone();
        tokio::spawn(async move {
            let mut stream = match stream_client
                .stream_updates(updates_rx, UpdatesConfiguration { catch_up: false })
                .await
            {
                Ok(s) => s,
                Err(err) => {
                    warn!(%err, "failed to attach Bot MTProto update stream");
                    return;
                }
            };
            loop {
                match stream.next().await {
                    Ok(Update::MessageDeleted(del)) => {
                        let chat_id = del.channel_id().and_then(|cid| {
                            PeerId::channel(cid).and_then(|p| p.bot_api_dialog_id())
                        });
                        let ids = del.into_messages();
                        if !ids.is_empty() {
                            let _ = event_tx
                                .send(MtprotoEvent::MessagesDeleted {
                                    source: MtprotoRole::Bot,
                                    chat_id,
                                    message_ids: ids,
                                })
                                .await;
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        warn!(%err, "Bot MTProto update stream error");
                        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    }
                }
            }
        });

        Ok(Self {
            client,
            session,
            bot_id,
            bot_username,
        })
    }

    pub fn bot_id(&self) -> i64 {
        self.bot_id
    }

    pub fn bot_username(&self) -> Option<&str> {
        self.bot_username.as_deref()
    }

    pub fn session_peer_count(&self) -> usize {
        self.session.peer_count()
    }

    async fn resolve_peer_ref(&self, chat_id: i64) -> Result<PeerRef> {
        let peer_id = PeerId::from_bot_api_dialog_id(chat_id)
            .with_context(|| format!("invalid Telegram dialog ID: {chat_id}"))?;
        if let Some(peer_ref) = self
            .session
            .peer_ref(peer_id)
            .await
            .map_err(|e| anyhow!("{e}"))?
        {
            return Ok(peer_ref);
        }
        // For basic chats and ambient bot peers, ambient auth works directly.
        if peer_id.kind() == PeerKind::Chat {
            return Ok(peer_id.to_ambient_ref());
        }
        Ok(peer_id.to_ambient_ref())
    }

    /// Downloads media attached to `(chat_id, message_id)` directly over MTProto (bypasses 20 MiB Bot API cap).
    /// Recover entities only when the fetched message still matches the
    /// authorized update. Never infer a custom document from plain Unicode.
    pub async fn custom_spans(
        &self,
        chat: i64,
        mid: i32,
        sender: i64,
        expected: &str,
    ) -> Result<Vec<(usize, usize, String)>> {
        let peer = self.resolve_peer_ref(chat).await?;
        let m = self
            .client
            .get_messages_by_id(peer, &[mid])
            .await?
            .into_iter()
            .flatten()
            .next()
            .context("message absent")?;
        if m.id() != mid
            || m.peer_id().bot_api_dialog_id() != Some(chat)
            || m.sender().and_then(|p| p.id().bare_id()) != Some(sender)
            || m.text() != expected
        {
            return Ok(vec![]);
        }
        let tl::enums::Message::Message(raw) = &m.raw else {
            return Ok(vec![]);
        };
        if raw.noforwards {
            return Ok(vec![]);
        }
        Ok(raw
            .entities
            .iter()
            .flatten()
            .filter_map(|e| match e {
                tl::enums::MessageEntity::CustomEmoji(v) if v.offset >= 0 && v.length > 0 => {
                    Some((
                        v.offset as usize,
                        v.length as usize,
                        v.document_id.to_string(),
                    ))
                }
                _ => None,
            })
            .collect())
    }

    pub async fn download_message_media(&self, chat_id: i64, message_id: i32) -> Result<Vec<u8>> {
        Ok(self
            .fetch_message_media_with_meta(chat_id, message_id)
            .await?
            .bytes)
    }

    pub async fn download_doc_to(
        &self,
        chat_id: i64,
        message_id: i32,
        path: &std::path::Path,
        expected: u64,
    ) -> Result<()> {
        use tokio::io::AsyncWriteExt;
        let peer = self.resolve_peer_ref(chat_id).await?;
        let msg = self
            .client
            .get_messages_by_id(peer, &[message_id])
            .await?
            .into_iter()
            .flatten()
            .next()
            .context("missing Telegram document")?;
        match &msg.raw {
            tl::enums::Message::Message(raw)
                if !raw.noforwards
                    && matches!(&raw.media,Some(tl::enums::MessageMedia::Document(d)) if d.ttl_seconds.is_none()) =>
                {}
            _ => bail!("protected or unavailable file"),
        }
        let media = msg.media().context("missing document")?;
        let mut file = tokio::fs::File::create_new(path).await?;
        let mut chunks = self.client.iter_download(&media);
        let mut len = 0;
        while let Some(chunk) = chunks.next().await? {
            len += chunk.len() as u64;
            if len > expected || len > 1024 * 1024 * 1024 {
                bail!("invalid file length");
            }
            file.write_all(&chunk).await?;
        }
        if len != expected {
            bail!("truncated Telegram file");
        }
        file.flush().await?;
        Ok(())
    }

    /// Downloads media + metadata (`mime_type`, `file_name`, `is_photo`, `is_animated`)
    /// from `(chat_id, message_id)` via Bot MTProto, respecting `noforwards` and TTL guards.
    pub async fn fetch_message_media_with_meta(
        &self,
        chat_id: i64,
        message_id: i32,
    ) -> Result<DownloadedMtprotoMedia> {
        Ok(self.fetch_checked_media(chat_id, message_id, None).await?.0)
    }

    pub async fn historical_sticker(
        &self,
        chat_id: i64,
        message_id: i32,
        owner: i64,
    ) -> Result<(Vec<u8>, Option<i64>)> {
        let (media, topic) = self
            .fetch_checked_media(chat_id, message_id, Some(owner))
            .await?;
        Ok((media.bytes, topic))
    }

    async fn fetch_checked_media(
        &self,
        chat_id: i64,
        message_id: i32,
        sticker_owner: Option<i64>,
    ) -> Result<(DownloadedMtprotoMedia, Option<i64>)> {
        let peer = self.resolve_peer_ref(chat_id).await?;
        let msgs = self
            .client
            .get_messages_by_id(peer, &[message_id])
            .await
            .map_err(|e| anyhow!("MTProto get_messages_by_id failed: {e}"))?;
        let msg = msgs
            .into_iter()
            .flatten()
            .next()
            .with_context(|| format!("MTProto message {chat_id}/{message_id} not found"))?;

        let mut topic = None;
        if let Some(owner) = sticker_owner {
            if owner <= 0
                || msg.id() != message_id
                || msg.peer_id().bot_api_dialog_id() != Some(chat_id)
                || !msg
                    .sender_id()
                    .and_then(|id| id.bot_api_dialog_id())
                    .is_some_and(|id| id == owner || id == self.bot_id)
            {
                bail!("untrusted historical media");
            }
            if let tl::enums::Message::Message(raw) = &msg.raw
                && let Some(tl::enums::MessageReplyHeader::Header(hdr)) = &raw.reply_to
                && hdr.forum_topic
            {
                topic = hdr.reply_to_top_id.or(hdr.reply_to_msg_id).map(i64::from);
            }
        }
        let (is_photo, is_animated, mime_type, file_name) = match &msg.raw {
            tl::enums::Message::Message(raw) => {
                if raw.noforwards {
                    bail!("MTProto message {chat_id}/{message_id} has noforwards enabled");
                }
                match raw.media.as_ref() {
                    Some(tl::enums::MessageMedia::Photo(p)) => {
                        if p.ttl_seconds.is_some() {
                            bail!("MTProto photo has TTL self-destruct");
                        }
                        (true, false, Some("image/jpeg".to_string()), None)
                    }
                    Some(tl::enums::MessageMedia::Document(d)) => {
                        if d.ttl_seconds.is_some() {
                            bail!("MTProto document has TTL self-destruct");
                        }
                        let mut mime = None;
                        let mut fname = None;
                        let mut animated = false;
                        if let Some(tl::enums::Document::Document(doc)) = &d.document {
                            mime = Some(doc.mime_type.clone());
                            for attr in &doc.attributes {
                                match attr {
                                    tl::enums::DocumentAttribute::Filename(f) => {
                                        fname = Some(f.file_name.clone());
                                    }
                                    tl::enums::DocumentAttribute::Animated => {
                                        animated = true;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        (false, animated, mime, fname)
                    }
                    _ => (false, false, None, None),
                }
            }
            _ => (false, false, None, None),
        };

        if sticker_owner.is_some()
            && !is_photo
            && !is_animated
            && !matches!(
                mime_type.as_deref(),
                Some("image/jpeg" | "image/png" | "image/webp" | "image/gif" | "video/webm")
            )
        {
            bail!("not a sticker");
        }
        let media = msg
            .media()
            .with_context(|| format!("MTProto message {chat_id}/{message_id} has no media"))?;

        let mut bytes = Vec::new();
        let mut iter = self.client.iter_download(&media);
        while let Some(chunk) = iter
            .next()
            .await
            .map_err(|e| anyhow!("MTProto download chunk failed: {e}"))?
        {
            if sticker_owner.is_some() && bytes.len() + chunk.len() > 20 * 1024 * 1024 {
                bail!("sticker too large");
            }
            bytes.extend_from_slice(&chunk);
        }
        debug!(
            chat_id,
            message_id,
            size = bytes.len(),
            "downloaded media via Bot MTProto"
        );
        Ok((
            DownloadedMtprotoMedia {
                bytes,
                file_name,
                mime_type,
                is_photo,
                is_animated,
            },
            topic,
        ))
    }

    /// Uploads and sends a large file (up to 2 GiB) via Bot MTProto, supporting Forum topics and reply threads.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_large_file(
        &self,
        chat_id: i64,
        topic_id: Option<i32>,
        reply_to_msg_id: Option<i32>,
        file_name: &str,
        bytes: Vec<u8>,
        caption_html: Option<&str>,
        as_photo: bool,
    ) -> Result<i32> {
        let size = bytes.len();
        self.send_large_stream(
            chat_id,
            topic_id,
            reply_to_msg_id,
            file_name,
            Cursor::new(bytes),
            size,
            caption_html,
            as_photo,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_large_stream<S: tokio::io::AsyncRead + Unpin>(
        &self,
        chat_id: i64,
        topic_id: Option<i32>,
        reply_to_msg_id: Option<i32>,
        file_name: &str,
        cursor: S,
        size: usize,
        caption_html: Option<&str>,
        as_photo: bool,
    ) -> Result<i32> {
        self.send_large_stream_with_video_meta(
            chat_id,
            topic_id,
            reply_to_msg_id,
            file_name,
            cursor,
            size,
            caption_html,
            as_photo,
            None,
            None,
            None,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_large_stream_with_video_meta<S: tokio::io::AsyncRead + Unpin>(
        &self,
        chat_id: i64,
        topic_id: Option<i32>,
        reply_to_msg_id: Option<i32>,
        file_name: &str,
        mut cursor: S,
        size: usize,
        caption_html: Option<&str>,
        as_photo: bool,
        duration_sec: Option<u32>,
        width: Option<u32>,
        height: Option<u32>,
        thumb_jpeg: Option<Vec<u8>>,
    ) -> Result<i32> {
        let peer = self.resolve_peer_ref(chat_id).await?;
        let safe_name = file_name
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("file.bin")
            .to_string();

        let uploaded = self
            .client
            .upload_stream(&mut cursor, size, safe_name.clone())
            .await
            .map_err(|e| anyhow!("MTProto upload_stream failed: {e}"))?;

        let mime = guess_mime(&safe_name);
        let is_video = mime.starts_with("video/");
        let uploaded_thumb = if is_video
            && let Some(tb) = thumb_jpeg.filter(|b| !b.is_empty() && b.len() <= 200 * 1024)
        {
            let tlen = tb.len();
            self.client
                .upload_stream(&mut Cursor::new(tb), tlen, "thumb.jpg".to_string())
                .await
                .ok()
                .map(|u| u.raw)
        } else {
            None
        };

        let media = if as_photo && size <= 5 * 1024 * 1024 {
            tl::enums::InputMedia::UploadedPhoto(tl::types::InputMediaUploadedPhoto {
                spoiler: false,
                live_photo: false,
                file: uploaded.raw,
                stickers: None,
                ttl_seconds: None,
                video: None,
            })
        } else {
            let mut attrs = vec![tl::enums::DocumentAttribute::Filename(
                tl::types::DocumentAttributeFilename {
                    file_name: safe_name,
                },
            )];
            if is_video {
                attrs.push(tl::enums::DocumentAttribute::Video(
                    tl::types::DocumentAttributeVideo {
                        round_message: false,
                        supports_streaming: true,
                        nosound: false,
                        duration: duration_sec.unwrap_or(0) as f64,
                        w: width.unwrap_or(0) as i32,
                        h: height.unwrap_or(0) as i32,
                        preload_prefix_size: None,
                        video_start_ts: None,
                        video_codec: None,
                    },
                ));
            }
            tl::enums::InputMedia::UploadedDocument(tl::types::InputMediaUploadedDocument {
                nosound_video: false,
                force_file: !as_photo && !is_video,
                spoiler: false,
                file: uploaded.raw,
                thumb: uploaded_thumb,
                mime_type: mime.to_string(),
                attributes: attrs,
                stickers: None,
                ttl_seconds: None,
                video_cover: None,
                video_timestamp: None,
            })
        };

        let (message, entities) = match caption_html.filter(|s| !s.is_empty()) {
            Some(html) => {
                let (plain, ents) = parse_html_message(html);
                (plain, if ents.is_empty() { None } else { Some(ents) })
            }
            None => (String::new(), None),
        };

        let reply_to = match (topic_id, reply_to_msg_id) {
            (Some(top), Some(reply)) => Some(tl::enums::InputReplyTo::Message(
                tl::types::InputReplyToMessage {
                    reply_to_msg_id: reply,
                    top_msg_id: Some(top),
                    reply_to_peer_id: None,
                    quote_text: None,
                    quote_entities: None,
                    quote_offset: None,
                    quote_rich: None,
                    monoforum_peer_id: None,
                    todo_item_id: None,
                    poll_option: None,
                },
            )),
            (Some(top), None) => Some(tl::enums::InputReplyTo::Message(
                tl::types::InputReplyToMessage {
                    reply_to_msg_id: top,
                    top_msg_id: Some(top),
                    reply_to_peer_id: None,
                    quote_text: None,
                    quote_entities: None,
                    quote_offset: None,
                    quote_rich: None,
                    monoforum_peer_id: None,
                    todo_item_id: None,
                    poll_option: None,
                },
            )),
            (None, Some(reply)) => Some(tl::enums::InputReplyTo::Message(
                tl::types::InputReplyToMessage {
                    reply_to_msg_id: reply,
                    top_msg_id: None,
                    reply_to_peer_id: None,
                    quote_text: None,
                    quote_entities: None,
                    quote_offset: None,
                    quote_rich: None,
                    monoforum_peer_id: None,
                    todo_item_id: None,
                    poll_option: None,
                },
            )),
            (None, None) => None,
        };

        let random_id = generate_random_i64();
        let updates = self
            .client
            .invoke(&tl::functions::messages::SendMedia {
                silent: false,
                background: false,
                clear_draft: false,
                noforwards: false,
                update_stickersets_order: false,
                invert_media: !message.is_empty() && (as_photo || is_video),
                allow_paid_floodskip: false,
                peer: peer.into(),
                reply_to,
                media,
                message,
                random_id,
                reply_markup: None,
                entities,
                schedule_date: None,
                schedule_repeat_period: None,
                send_as: None,
                quick_reply_shortcut: None,
                effect: None,
                allow_paid_stars: None,
                suggested_post: None,
            })
            .await
            .map_err(|e| anyhow!("MTProto messages.sendMedia failed: {e}"))?;

        extract_sent_msg_id(&updates, random_id)
            .ok_or_else(|| anyhow!("MTProto sendMedia returned no message id"))
    }

    pub async fn delete_messages(&self, chat_id: i64, msg_ids: &[i32]) -> Result<()> {
        if msg_ids.is_empty() {
            return Ok(());
        }
        let peer = self.resolve_peer_ref(chat_id).await?;
        self.client
            .delete_messages(peer, msg_ids)
            .await
            .map_err(|e| anyhow!("MTProto delete_messages failed: {e}"))?;
        Ok(())
    }

    pub async fn ensure_ready(&self) -> Result<()> {
        if !self.client.is_authorized().await? {
            bail!("Bot MTProto client is not authorized");
        }
        Ok(())
    }
}

pub(crate) fn extract_sent_msg_id(updates: &tl::enums::Updates, random_id: i64) -> Option<i32> {
    let list = match updates {
        tl::enums::Updates::Updates(u) => &u.updates,
        tl::enums::Updates::Combined(u) => &u.updates,
        tl::enums::Updates::UpdateShortSentMessage(u) => return Some(u.id),
        tl::enums::Updates::UpdateShortMessage(u) => return Some(u.id),
        tl::enums::Updates::UpdateShortChatMessage(u) => return Some(u.id),
        _ => return None,
    };
    for upd in list {
        if let tl::enums::Update::MessageId(m) = upd
            && m.random_id == random_id
        {
            return Some(m.id);
        }
    }
    for upd in list {
        match upd {
            tl::enums::Update::NewMessage(m) => {
                if let tl::enums::Message::Message(inner) = &m.message {
                    return Some(inner.id);
                }
            }
            tl::enums::Update::NewChannelMessage(m) => {
                if let tl::enums::Message::Message(inner) = &m.message {
                    return Some(inner.id);
                }
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn generate_random_i64() -> i64 {
    let bytes = uuid::Uuid::new_v4();
    let arr: [u8; 8] = bytes.as_bytes()[..8].try_into().unwrap_or([0; 8]);
    i64::from_le_bytes(arr)
}

fn guess_mime(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".mp4") {
        "video/mp4"
    } else if lower.ends_with(".mp3") {
        "audio/mpeg"
    } else if lower.ends_with(".ogg") || lower.ends_with(".opus") {
        "audio/ogg"
    } else if lower.ends_with(".pdf") {
        "application/pdf"
    } else if lower.ends_with(".zip") {
        "application/zip"
    } else {
        "application/octet-stream"
    }
}

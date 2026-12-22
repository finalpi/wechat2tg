use crate::MtprotoConfig;
use crate::events::{MtprotoEvent, MtprotoRole};
use crate::session::BridgeMtprotoSession;
use anyhow::{Context, Result, anyhow, bail};
use bridge_storage::BridgeStore;
use grammers_client::Client;
use grammers_client::parsers::parse_html_message;
use grammers_client::update::Update;
use grammers_mtsender::{SenderPool, SenderPoolHandle, UpdatesConfiguration};
use grammers_session::Session;
use grammers_session::types::{PeerAuth, PeerId, PeerInfo, PeerKind, PeerRef};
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
    pool_handle: SenderPoolHandle,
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
        let pool_handle = pool.handle.thin.clone();
        let client = Client::new(pool.handle);
        let runner = pool.runner;
        let updates_rx = pool.updates;

        tokio::spawn(async move {
            runner.run().await;
            warn!("Bot MTProto SenderPoolRunner exited");
        });

        const STARTUP_RPC_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
        let is_auth = tokio::time::timeout(STARTUP_RPC_TIMEOUT, client.is_authorized())
            .await
            .map_err(|_| anyhow!("Bot MTProto is_authorized timed out"))??;
        let (bot_id, bot_username) = if is_auth {
            let me = tokio::time::timeout(STARTUP_RPC_TIMEOUT, client.get_me())
                .await
                .map_err(|_| anyhow!("Bot MTProto get_me timed out"))??;
            let id = me.id().bare_id().unwrap_or(0);
            let username = me.username().map(ToString::to_string);
            info!(bot_id = id, username = ?username, "Bot MTProto session restored");
            (id, username)
        } else {
            let me = tokio::time::timeout(
                STARTUP_RPC_TIMEOUT,
                client.bot_sign_in(bot_token, &cfg.api_hash),
            )
            .await
            .map_err(|_| anyhow!("Bot MTProto sign-in timed out"))?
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
            pool_handle,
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

    fn disconnect_all_dcs(&self) {
        for dc in 1..=5 {
            let _ = self.pool_handle.disconnect_from_dc(dc);
        }
    }

    async fn export_auth_to_dc(&self, target_dc: i32) -> Result<()> {
        let home_dc = self
            .session
            .home_dc_id()
            .map_err(|e| anyhow!("MTProto session home_dc_id failed: {e}"))?;
        if target_dc == home_dc {
            bail!("AUTH_KEY_UNREGISTERED on home DC {home_dc}");
        }
        let tl::enums::auth::ExportedAuthorization::Authorization(exported) = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            self.client.invoke(&tl::functions::auth::ExportAuthorization {
                dc_id: target_dc,
            }),
        )
        .await
        .map_err(|_| anyhow!("MTProto ExportAuthorization timed out for DC {target_dc}"))?
        .map_err(|e| anyhow!("MTProto ExportAuthorization failed for DC {target_dc}: {e}"))?;

        tokio::time::timeout(
            std::time::Duration::from_secs(20),
            self.client.invoke_in_dc(
                target_dc,
                &tl::functions::auth::ImportAuthorization {
                    id: exported.id,
                    bytes: exported.bytes,
                },
            ),
        )
        .await
        .map_err(|_| anyhow!("MTProto ImportAuthorization timed out for DC {target_dc}"))?
        .map_err(|e| anyhow!("MTProto ImportAuthorization failed for DC {target_dc}: {e}"))?;
        Ok(())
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
        // Basic groups never require an access_hash.
        if peer_id.kind() == PeerKind::Chat {
            return Ok(peer_id.to_ambient_ref());
        }
        // Cache miss on supergroup/channel or user: resolve real `access_hash` over MTProto
        // (`v6`/GramJS `getInputEntity` parity) so fresh sessions / imported StringSessions /
        // newly created Forum supergroups never send `access_hash = 0`.
        match peer_id.kind() {
            PeerKind::Channel => {
                let bare = peer_id.bare_id_unchecked();
                if let Ok(chats) = self
                    .client
                    .invoke(&tl::functions::channels::GetChannels {
                        id: vec![tl::enums::InputChannel::Channel(tl::types::InputChannel {
                            channel_id: bare,
                            access_hash: 0,
                        })],
                    })
                    .await
                {
                    let chat_list = match chats {
                        tl::enums::messages::Chats::Chats(c) => c.chats,
                        tl::enums::messages::Chats::Slice(c) => c.chats,
                    };
                    for chat in chat_list {
                        if let tl::enums::Chat::Channel(ch) = chat
                            && ch.id == bare
                            && let Some(hash) = ch.access_hash.filter(|&h| h != 0)
                        {
                            let auth = PeerAuth::from_hash(hash);
                            let _ = self
                                .session
                                .cache_peer(PeerInfo::Channel {
                                    id: ch.id,
                                    auth: Some(auth),
                                    kind: None,
                                })
                                .await;
                            return Ok(PeerRef { id: peer_id, auth });
                        }
                    }
                }
            }
            PeerKind::User => {
                let bare = peer_id.bare_id_unchecked();
                if let Ok(users) = self
                    .client
                    .invoke(&tl::functions::users::GetUsers {
                        id: vec![tl::enums::InputUser::User(tl::types::InputUser {
                            user_id: bare,
                            access_hash: 0,
                        })],
                    })
                    .await
                {
                    for user in users {
                        if let tl::enums::User::User(u) = user
                            && u.id == bare
                            && let Some(hash) = u.access_hash.filter(|&h| h != 0)
                        {
                            let auth = PeerAuth::from_hash(hash);
                            let _ = self
                                .session
                                .cache_peer(PeerInfo::User {
                                    id: u.id,
                                    auth: Some(auth),
                                    bot: Some(u.bot),
                                    is_self: Some(u.is_self),
                                })
                                .await;
                            return Ok(PeerRef { id: peer_id, auth });
                        }
                    }
                }
            }
            PeerKind::Chat => {}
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
        self.download_doc_to_with_progress(chat_id, message_id, path, expected, None)
            .await
    }

    pub async fn download_doc_to_with_progress(
        &self,
        chat_id: i64,
        message_id: i32,
        path: &std::path::Path,
        expected: u64,
        progress: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
    ) -> Result<()> {
        use grammers_client::InvocationError;
        use tokio::io::AsyncWriteExt;

        const META_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(25);
        const CHUNK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
        const CHUNK_SIZE: i32 = 512 * 1024;
        const MAX_CHUNK_RETRIES: u8 = 3;

        // Fetch message + document location with timeout and stale-connection reconnect retry.
        let mut fetched_msg = None;
        let mut last_meta_err: Option<anyhow::Error> = None;
        for attempt in 0..2 {
            let fut = async {
                let peer = self.resolve_peer_ref(chat_id).await?;
                self.client
                    .get_messages_by_id(peer, &[message_id])
                    .await
                    .map_err(|e| anyhow!("MTProto get_messages_by_id failed: {e}"))
            };
            match tokio::time::timeout(META_TIMEOUT, fut).await {
                Ok(Ok(msgs)) => {
                    fetched_msg = msgs.into_iter().flatten().next();
                    break;
                }
                Ok(Err(err)) => {
                    warn!(attempt = attempt + 1, chat_id, message_id, %err, "MTProto document metadata fetch failed");
                    last_meta_err = Some(err);
                }
                Err(_) => {
                    warn!(attempt = attempt + 1, chat_id, message_id, "MTProto document metadata fetch timed out; reconnecting");
                    last_meta_err = Some(anyhow!(if crate::is_default_language_en() {
                        "Timed out fetching Telegram file metadata via MTProto"
                    } else {
                        "MTProto 获取 Telegram 文件信息超时"
                    }));
                }
            }
            self.disconnect_all_dcs();
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        let msg = match fetched_msg {
            Some(m) => m,
            None => {
                if let Some(err) = last_meta_err {
                    return Err(err);
                }
                bail!("missing Telegram document");
            }
        };

        let doc = match &msg.raw {
            tl::enums::Message::Message(raw)
                if !raw.noforwards =>
            {
                match &raw.media {
                    Some(tl::enums::MessageMedia::Document(d)) if d.ttl_seconds.is_none() => {
                        match &d.document {
                            Some(tl::enums::Document::Document(doc)) => doc.clone(),
                            _ => bail!("missing Telegram document payload"),
                        }
                    }
                    _ => bail!("protected or unavailable file"),
                }
            }
            _ => bail!("protected or unavailable file"),
        };

        let target_size = if doc.size > 0 {
            doc.size as u64
        } else {
            expected
        };
        if target_size > 1024 * 1024 * 1024 {
            bail!("invalid file length");
        }

        let location = tl::enums::InputFileLocation::InputDocumentFileLocation(
            tl::types::InputDocumentFileLocation {
                id: doc.id,
                access_hash: doc.access_hash,
                file_reference: doc.file_reference.clone(),
                thumb_size: String::new(),
            },
        );
        let mut dc = if doc.dc_id > 0 {
            doc.dc_id
        } else {
            self.session
                .home_dc_id()
                .map_err(|e| anyhow!("MTProto home_dc_id failed: {e}"))?
        };
        let mut authed_dcs: std::collections::HashSet<i32> = std::collections::HashSet::new();
        let mut file = tokio::fs::File::create(path).await?;
        let mut offset: i64 = 0;
        let mut len: u64 = 0;

        while target_size == 0 || len < target_size {
            let mut migrate_hops = 0u8;
            let mut retry_count = 0u8;

            let chunk = loop {
                let req = tl::functions::upload::GetFile {
                    precise: true,
                    cdn_supported: false,
                    location: location.clone(),
                    offset,
                    limit: CHUNK_SIZE,
                };
                match tokio::time::timeout(CHUNK_TIMEOUT, self.client.invoke_in_dc(dc, &req)).await {
                    Ok(Ok(tl::enums::upload::File::File(f))) => {
                        break f.bytes;
                    }
                    Ok(Ok(tl::enums::upload::File::CdnRedirect(_))) => {
                        bail!("unexpected Telegram CDN redirect during document download");
                    }
                    Ok(Err(InvocationError::Rpc(rpc))) if rpc.code == 303 => {
                        migrate_hops += 1;
                        if migrate_hops > 4 {
                            bail!("too many Telegram FILE_MIGRATE redirects");
                        }
                        let Some(next_dc) = rpc.value.map(|v| v as i32) else {
                            bail!("Telegram FILE_MIGRATE missing target DC: {rpc}");
                        };
                        debug!(chat_id, message_id, from_dc = dc, to_dc = next_dc, "MTProto download switching DC");
                        dc = next_dc;
                        continue;
                    }
                    Ok(Err(InvocationError::Rpc(rpc))) if rpc.name == "AUTH_KEY_UNREGISTERED" => {
                        if !authed_dcs.insert(dc) {
                            bail!("MTProto DC {dc} rejected authorization repeatedly: {rpc}");
                        }
                        self.export_auth_to_dc(dc).await?;
                        continue;
                    }
                    Ok(Err(InvocationError::Rpc(rpc))) if rpc.code == 420 => {
                        let wait_sec = rpc.value.unwrap_or(5).clamp(1, 30) as u64;
                        warn!(chat_id, message_id, dc, offset, wait_sec, "MTProto download flood wait");
                        tokio::time::sleep(std::time::Duration::from_secs(wait_sec)).await;
                        continue;
                    }
                    Ok(Err(err)) => {
                        retry_count += 1;
                        if retry_count > MAX_CHUNK_RETRIES {
                            return Err(anyhow!("MTProto download chunk failed at offset {offset} (DC {dc}): {err}"));
                        }
                        warn!(chat_id, message_id, dc, offset, retry_count, %err, "MTProto download chunk error; reconnecting DC");
                        let _ = self.pool_handle.disconnect_from_dc(dc);
                        tokio::time::sleep(std::time::Duration::from_millis(600 * u64::from(retry_count))).await;
                    }
                    Err(_) => {
                        retry_count += 1;
                        if retry_count > MAX_CHUNK_RETRIES {
                            if crate::is_default_language_en() {
                                bail!("Timed out downloading from Telegram (offset={offset}, DC={dc}). Please try again later");
                            }
                            bail!("从 Telegram 下载超时（offset={offset}, DC={dc}），请稍后重试");
                        }
                        warn!(chat_id, message_id, dc, offset, retry_count, "MTProto download chunk timed out; disconnecting stale DC");
                        let _ = self.pool_handle.disconnect_from_dc(dc);
                        tokio::time::sleep(std::time::Duration::from_millis(600 * u64::from(retry_count))).await;
                    }
                }
            };

            if chunk.is_empty() {
                break;
            }
            let chunk_len = chunk.len();
            len += chunk_len as u64;
            if (target_size > 0 && len > target_size) || len > 1024 * 1024 * 1024 {
                bail!("invalid file length");
            }
            file.write_all(&chunk).await?;
            offset += chunk_len as i64;
            if let Some(counter) = &progress {
                counter.store(len, std::sync::atomic::Ordering::Relaxed);
            }
            if chunk_len < CHUNK_SIZE as usize {
                break;
            }
        }
        if target_size > 0 && len != target_size {
            bail!("truncated Telegram file ({len} / {target_size} bytes)");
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
            let trusted_sender = msg
                .sender_id()
                .and_then(|id| id.bot_api_dialog_id())
                .is_some_and(|id| id == owner || id == self.bot_id)
                || (msg.outgoing() && chat_id == owner);
            if owner <= 0
                || msg.id() != message_id
                || msg.peer_id().bot_api_dialog_id() != Some(chat_id)
                || !trusted_sender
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
            && mime_type.as_deref() == Some("application/x-tgsticker")
        {
            if let Some(tid) = topic {
                bail!("tgs_unsupported:topic={tid}");
            }
            bail!("tgs_unsupported");
        }
        if sticker_owner.is_some()
            && !is_photo
            && !is_animated
            && !matches!(
                mime_type.as_deref(),
                Some("image/jpeg" | "image/png" | "image/webp" | "image/gif" | "video/webm")
            )
        {
            if let Some(tid) = topic {
                bail!("not a sticker:topic={tid}");
            }
            bail!("not a sticker");
        }
        let media = msg
            .media()
            .with_context(|| format!("MTProto message {chat_id}/{message_id} has no media"))?;

        let mut bytes = Vec::new();
        let mut iter = self.client.iter_download(&media);
        while let Some(chunk) = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            iter.next(),
        )
        .await
        .map_err(|_| {
            self.disconnect_all_dcs();
            anyhow!("MTProto download chunk timed out for {chat_id}/{message_id}")
        })?
        .map_err(|e| anyhow!("MTProto download chunk failed: {e}"))?
        {
            if sticker_owner.is_some() && bytes.len() + chunk.len() > 20 * 1024 * 1024 {
                if let Some(tid) = topic {
                    bail!("sticker too large:topic={tid}");
                }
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
    pub async fn send_large_file_checked(
        &self,
        chat_id: i64,
        topic_id: Option<i32>,
        reply_to_msg_id: Option<i32>,
        file_name: &str,
        bytes: Vec<u8>,
        caption_html: Option<&str>,
        fallback_caption_html: Option<&str>,
        as_photo: bool,
    ) -> Result<(i32, bool)> {
        let size = bytes.len();
        self.send_large_stream_checked(
            chat_id,
            topic_id,
            reply_to_msg_id,
            file_name,
            Cursor::new(bytes),
            size,
            caption_html,
            fallback_caption_html,
            as_photo,
            false,
            None,
            None,
            None,
            None,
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
        let (msg_id, _) = self
            .send_large_stream_checked(
                chat_id,
                topic_id,
                reply_to_msg_id,
                file_name,
                cursor,
                size,
                caption_html,
                None,
                as_photo,
                false,
                None,
                None,
                None,
                None,
            )
            .await?;
        Ok(msg_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_large_stream_with_video_meta<S: tokio::io::AsyncRead + Unpin>(
        &self,
        chat_id: i64,
        topic_id: Option<i32>,
        reply_to_msg_id: Option<i32>,
        file_name: &str,
        cursor: S,
        size: usize,
        caption_html: Option<&str>,
        as_photo: bool,
        duration_sec: Option<u32>,
        width: Option<u32>,
        height: Option<u32>,
        thumb_jpeg: Option<Vec<u8>>,
    ) -> Result<i32> {
        let (msg_id, _) = self
            .send_large_stream_checked(
                chat_id,
                topic_id,
                reply_to_msg_id,
                file_name,
                cursor,
                size,
                caption_html,
                None,
                as_photo,
                true,
                duration_sec,
                width,
                height,
                thumb_jpeg,
            )
            .await?;
        Ok(msg_id)
    }

    /// Uploads and sends a large media/document stream via Bot MTProto, downgrading `<tg-emoji>`
    /// captions to `fallback_caption_html` on both RPC rejection and silent `missingEntities`
    /// stripping. Returns `(message_id, custom_emoji_rejected_or_stripped)`.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_large_stream_checked<S: tokio::io::AsyncRead + Unpin>(
        &self,
        chat_id: i64,
        topic_id: Option<i32>,
        reply_to_msg_id: Option<i32>,
        file_name: &str,
        mut cursor: S,
        size: usize,
        caption_html: Option<&str>,
        fallback_caption_html: Option<&str>,
        as_photo: bool,
        as_video: bool,
        duration_sec: Option<u32>,
        width: Option<u32>,
        height: Option<u32>,
        thumb_jpeg: Option<Vec<u8>>,
    ) -> Result<(i32, bool)> {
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
        // Only treat uploads as streaming video when caller explicitly requested video
        // (matching `v6`: `forceDocument: !isStreamingVideo`), never turning large `.mp4`
        // file attachments into `0x0 / 0:00` streaming video widgets.
        let is_video = as_video;
        // Photos > 5 MiB must be uploaded as forced documents (matching `v6:TelegramApiMessageSender.ts:165-168`).
        let is_photo = as_photo && size <= 5 * 1024 * 1024;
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

        let media = if is_photo {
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
                force_file: !is_photo && !is_video,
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
                let (plain, ents) = parse_caption_html_with_custom_emoji(html);
                (plain, if ents.is_empty() { None } else { Some(ents) })
            }
            None => (String::new(), None),
        };
        let has_custom_emoji = entities.as_ref().is_some_and(|list| {
            list.iter()
                .any(|e| matches!(e, tl::enums::MessageEntity::CustomEmoji(_)))
        });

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
        let peer_tl: tl::enums::InputPeer = peer.into();
        let first_res = self
            .client
            .invoke(&tl::functions::messages::SendMedia {
                silent: false,
                background: false,
                clear_draft: false,
                noforwards: false,
                update_stickersets_order: false,
                invert_media: !message.is_empty() && (is_photo || is_video),
                allow_paid_floodskip: false,
                peer: peer_tl.clone(),
                reply_to: reply_to.clone(),
                media: media.clone(),
                message: message.clone(),
                random_id,
                reply_markup: None,
                entities: entities.clone(),
                schedule_date: None,
                schedule_repeat_period: None,
                send_as: None,
                quick_reply_shortcut: None,
                effect: None,
                allow_paid_stars: None,
                suggested_post: None,
            })
            .await;

        let build_fallback = |fb_html: Option<&str>,
                              orig_msg: &str,
                              orig_ents: &Option<Vec<tl::enums::MessageEntity>>|
         -> (String, Option<Vec<tl::enums::MessageEntity>>) {
            if let Some(html) = fb_html.filter(|s| !s.is_empty()) {
                let (plain, ents) = parse_caption_html_with_custom_emoji(html);
                let ents: Vec<tl::enums::MessageEntity> = ents
                    .into_iter()
                    .filter(|e| !matches!(e, tl::enums::MessageEntity::CustomEmoji(_)))
                    .collect();
                (plain, (!ents.is_empty()).then_some(ents))
            } else {
                let stripped = orig_ents.as_ref().map(|list| {
                    list.iter()
                        .filter(|e| !matches!(e, tl::enums::MessageEntity::CustomEmoji(_)))
                        .cloned()
                        .collect::<Vec<_>>()
                });
                (orig_msg.to_string(), stripped.filter(|v| !v.is_empty()))
            }
        };

        let (updates, used_random_id, mut emoji_stripped) = match first_res {
            Ok(u) => (u, random_id, false),
            Err(err)
                if has_custom_emoji && is_mtproto_custom_emoji_rejected(&err.to_string()) =>
            {
                // Reuse the already-uploaded `media` with fallback HTML (`[alias]` / `.webp` links)
                // instead of keeping raw surrogate glyphs (`v6:TelegramPresentation.ts:60`).
                let (fb_message, fb_entities) =
                    build_fallback(fallback_caption_html, &message, &entities);
                let retry_id = generate_random_i64();
                let u = self
                    .client
                    .invoke(&tl::functions::messages::SendMedia {
                        silent: false,
                        background: false,
                        clear_draft: false,
                        noforwards: false,
                        update_stickersets_order: false,
                        invert_media: !fb_message.is_empty() && (is_photo || is_video),
                        allow_paid_floodskip: false,
                        peer: peer_tl.clone(),
                        reply_to,
                        media,
                        message: fb_message,
                        random_id: retry_id,
                        reply_markup: None,
                        entities: fb_entities,
                        schedule_date: None,
                        schedule_repeat_period: None,
                        send_as: None,
                        quick_reply_shortcut: None,
                        effect: None,
                        allow_paid_stars: None,
                        suggested_post: None,
                    })
                    .await
                    .map_err(|e| anyhow!("MTProto messages.sendMedia fallback failed: {e}"))?;
                (u, retry_id, true)
            }
            Err(e) => return Err(anyhow!("MTProto messages.sendMedia failed: {e}")),
        };

        let msg_id = extract_sent_msg_id(&updates, used_random_id)
            .ok_or_else(|| anyhow!("MTProto sendMedia returned no message id"))?;
        // Detect silent Telegram `missingEntities` stripping on `200 OK` and immediately edit
        // the caption to readable `[alias]` / `.webp` fallback HTML (`v6:TelegramBotClient.ts:873`).
        if has_custom_emoji && !emoji_stripped && !updates_preserved_custom_emoji(&updates, msg_id) {
            emoji_stripped = true;
            if let Some(fb_html) = fallback_caption_html.filter(|s| !s.is_empty()) {
                let (fb_message, fb_entities) = build_fallback(Some(fb_html), &message, &entities);
                let _ = self
                    .client
                    .invoke(&tl::functions::messages::EditMessage {
                        no_webpage: true,
                        invert_media: !fb_message.is_empty() && (is_photo || is_video),
                        peer: peer_tl,
                        id: msg_id,
                        message: Some(fb_message),
                        media: None,
                        reply_markup: None,
                        entities: fb_entities,
                        schedule_date: None,
                        schedule_repeat_period: None,
                        quick_reply_shortcut_id: None,
                        rich_message: None,
                    })
                    .await;
            }
        }
        Ok((msg_id, emoji_stripped))
    }

    /// Uploads and replaces an existing Telegram media message in-place via Bot MTProto
    /// (`messages.EditMessage`), supporting up to 2 GiB files, streaming videos, photos,
    /// and OGG voice notes without changing the message's chronological position or deleting it.
    /// Returns `custom_emoji_rejected_or_stripped`.
    #[allow(clippy::too_many_arguments)]
    pub async fn edit_large_stream_checked<S: tokio::io::AsyncRead + Unpin>(
        &self,
        chat_id: i64,
        message_id: i32,
        file_name: &str,
        mut cursor: S,
        size: usize,
        caption_html: Option<&str>,
        fallback_caption_html: Option<&str>,
        as_photo: bool,
        as_video: bool,
        duration_sec: Option<u32>,
        width: Option<u32>,
        height: Option<u32>,
        thumb_jpeg: Option<Vec<u8>>,
    ) -> Result<bool> {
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
        let is_video = as_video;
        let is_photo = as_photo && size <= 5 * 1024 * 1024;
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

        let media = if is_photo {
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
                force_file: !is_photo && !is_video,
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

        self.edit_uploaded_media_checked(
            peer,
            message_id,
            media,
            caption_html,
            fallback_caption_html,
            is_photo || is_video,
            None,
        )
        .await
    }

    /// Uploads and replaces an existing Telegram media message in-place with an OGG Opus voice note
    /// via Bot MTProto (`messages.EditMessage`), optionally attaching callback buttons (e.g. voice-to-text).
    #[allow(clippy::too_many_arguments)]
    pub async fn edit_large_voice_checked(
        &self,
        chat_id: i64,
        message_id: i32,
        file_name: &str,
        bytes: Vec<u8>,
        duration_sec: u32,
        caption_html: Option<&str>,
        callback_buttons: Option<Vec<(String, String)>>,
    ) -> Result<bool> {
        let peer = self.resolve_peer_ref(chat_id).await?;
        let safe_name = if file_name.trim().is_empty() {
            "voice.ogg".to_string()
        } else {
            file_name.to_string()
        };
        let size = bytes.len();
        let uploaded = self
            .client
            .upload_stream(&mut Cursor::new(bytes), size, safe_name.clone())
            .await
            .map_err(|e| anyhow!("MTProto voice upload_stream failed: {e}"))?;

        let attrs = vec![
            tl::enums::DocumentAttribute::Audio(tl::types::DocumentAttributeAudio {
                voice: true,
                duration: duration_sec.max(1) as i32,
                title: None,
                performer: None,
                waveform: None,
            }),
            tl::enums::DocumentAttribute::Filename(tl::types::DocumentAttributeFilename {
                file_name: safe_name,
            }),
        ];
        let media = tl::enums::InputMedia::UploadedDocument(tl::types::InputMediaUploadedDocument {
            nosound_video: false,
            force_file: false,
            spoiler: false,
            file: uploaded.raw,
            thumb: None,
            mime_type: "audio/ogg".to_string(),
            attributes: attrs,
            stickers: None,
            ttl_seconds: None,
            video_cover: None,
            video_timestamp: None,
        });

        let markup = callback_buttons.and_then(|btns| {
            let buttons = btns
                .into_iter()
                .map(|(text, data)| {
                    tl::enums::KeyboardInlineButton::Button(tl::types::KeyboardInlineButton {
                        style: None,
                        text,
                        r#type: tl::enums::InlineButtonType::Callback(
                            tl::types::InlineButtonTypeCallback {
                                requires_password: false,
                                data: data.into_bytes(),
                            },
                        ),
                    })
                })
                .collect::<Vec<_>>();
            if buttons.is_empty() {
                None
            } else {
                Some(tl::enums::ReplyMarkup::ReplyInlineMarkup(
                    tl::types::ReplyInlineMarkup {
                        force_reply: false,
                        rows: vec![tl::enums::KeyboardInlineButtonRow::Row(
                            tl::types::KeyboardInlineButtonRow { buttons },
                        )],
                    },
                ))
            }
        });

        self.edit_uploaded_media_checked(
            peer,
            message_id,
            media,
            caption_html,
            None,
            false,
            markup,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn edit_uploaded_media_checked(
        &self,
        peer: PeerRef,
        message_id: i32,
        media: tl::enums::InputMedia,
        caption_html: Option<&str>,
        fallback_caption_html: Option<&str>,
        invert_media_allowed: bool,
        reply_markup: Option<tl::enums::ReplyMarkup>,
    ) -> Result<bool> {
        let (message, entities) = match caption_html.filter(|s| !s.is_empty()) {
            Some(html) => {
                let (plain, ents) = parse_caption_html_with_custom_emoji(html);
                (plain, if ents.is_empty() { None } else { Some(ents) })
            }
            None => (String::new(), None),
        };
        let has_custom_emoji = entities.as_ref().is_some_and(|list| {
            list.iter()
                .any(|e| matches!(e, tl::enums::MessageEntity::CustomEmoji(_)))
        });
        let peer_tl: tl::enums::InputPeer = peer.into();
        // Telegram MTProto rejects `ReplyInlineMarkup` with empty rows (`400 REPLY_MARKUP_INVALID`).
        // Omit `reply_markup` when empty so `messages.EditMessage` replaces the media in-place;
        // callers clear any residual inline buttons via Bot API `editMessageReplyMarkup`.
        let effective_markup = sanitize_mtproto_reply_markup(reply_markup);

        let first_res = self
            .client
            .invoke(&tl::functions::messages::EditMessage {
                no_webpage: true,
                invert_media: !message.is_empty() && invert_media_allowed,
                peer: peer_tl.clone(),
                id: message_id,
                message: Some(message.clone()),
                media: Some(media.clone()),
                reply_markup: effective_markup.clone(),
                entities: entities.clone(),
                schedule_date: None,
                schedule_repeat_period: None,
                quick_reply_shortcut_id: None,
                rich_message: None,
            })
            .await;

        let build_fallback = |fb_html: Option<&str>,
                              orig_msg: &str,
                              orig_ents: &Option<Vec<tl::enums::MessageEntity>>|
         -> (String, Option<Vec<tl::enums::MessageEntity>>) {
            if let Some(html) = fb_html.filter(|s| !s.is_empty()) {
                let (plain, ents) = parse_caption_html_with_custom_emoji(html);
                let ents: Vec<tl::enums::MessageEntity> = ents
                    .into_iter()
                    .filter(|e| !matches!(e, tl::enums::MessageEntity::CustomEmoji(_)))
                    .collect();
                (plain, (!ents.is_empty()).then_some(ents))
            } else {
                let stripped = orig_ents.as_ref().map(|list| {
                    list.iter()
                        .filter(|e| !matches!(e, tl::enums::MessageEntity::CustomEmoji(_)))
                        .cloned()
                        .collect::<Vec<_>>()
                });
                (orig_msg.to_string(), stripped.filter(|v| !v.is_empty()))
            }
        };

        let (updates, mut emoji_stripped) = match first_res {
            Ok(u) => (u, false),
            Err(err)
                if has_custom_emoji && is_mtproto_custom_emoji_rejected(&err.to_string()) =>
            {
                let (fb_message, fb_entities) =
                    build_fallback(fallback_caption_html, &message, &entities);
                let u = self
                    .client
                    .invoke(&tl::functions::messages::EditMessage {
                        no_webpage: true,
                        invert_media: !fb_message.is_empty() && invert_media_allowed,
                        peer: peer_tl.clone(),
                        id: message_id,
                        message: Some(fb_message),
                        media: Some(media),
                        reply_markup: effective_markup.clone(),
                        entities: fb_entities,
                        schedule_date: None,
                        schedule_repeat_period: None,
                        quick_reply_shortcut_id: None,
                        rich_message: None,
                    })
                    .await
                    .map_err(|e| anyhow!("MTProto messages.editMessage fallback failed: {e}"))?;
                (u, true)
            }
            Err(e) => return Err(anyhow!("MTProto messages.editMessage failed: {e}")),
        };

        if has_custom_emoji && !emoji_stripped && !updates_preserved_custom_emoji(&updates, message_id) {
            emoji_stripped = true;
            if let Some(fb_html) = fallback_caption_html.filter(|s| !s.is_empty()) {
                let (fb_message, fb_entities) = build_fallback(Some(fb_html), &message, &entities);
                let _ = self
                    .client
                    .invoke(&tl::functions::messages::EditMessage {
                        no_webpage: true,
                        invert_media: !fb_message.is_empty() && invert_media_allowed,
                        peer: peer_tl,
                        id: message_id,
                        message: Some(fb_message),
                        media: None,
                        reply_markup: effective_markup,
                        entities: fb_entities,
                        schedule_date: None,
                        schedule_repeat_period: None,
                        quick_reply_shortcut_id: None,
                        rich_message: None,
                    })
                    .await;
            }
        }
        Ok(emoji_stripped)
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

/// Returns `true` when the `Updates` response for `msg_id` preserved at least one
/// `MessageEntity::CustomEmoji` (or when Telegram returned a short update without message entities
/// so we cannot prove stripping).
fn updates_preserved_custom_emoji(updates: &tl::enums::Updates, msg_id: i32) -> bool {
    let list = match updates {
        tl::enums::Updates::Updates(u) => &u.updates,
        tl::enums::Updates::Combined(u) => &u.updates,
        _ => return true,
    };
    let mut saw_message = false;
    for upd in list {
        let msg = match upd {
            tl::enums::Update::NewMessage(m) => Some(&m.message),
            tl::enums::Update::NewChannelMessage(m) => Some(&m.message),
            tl::enums::Update::EditMessage(m) => Some(&m.message),
            tl::enums::Update::EditChannelMessage(m) => Some(&m.message),
            _ => None,
        };
        if let Some(tl::enums::Message::Message(inner)) = msg
            && inner.id == msg_id
        {
            saw_message = true;
            if inner.entities.as_ref().is_some_and(|ents| {
                ents.iter()
                    .any(|e| matches!(e, tl::enums::MessageEntity::CustomEmoji(_)))
            }) {
                return true;
            }
        }
    }
    !saw_message
}

pub(crate) fn generate_random_i64() -> i64 {
    let bytes = uuid::Uuid::new_v4();
    let arr: [u8; 8] = bytes.as_bytes()[..8].try_into().unwrap_or([0; 8]);
    i64::from_le_bytes(arr)
}

fn parse_caption_html_with_custom_emoji(html: &str) -> (String, Vec<tl::enums::MessageEntity>) {
    // 1. Unwrap `<tg-time ...>inner</tg-time>` into its human-readable fallback text.
    let unwrapped = unwrap_tg_time_tags(html);
    // 2. Replace `<tg-emoji emoji-id="ID">fallback</tg-emoji>` with unique PUA placeholders so
    // `grammers_client::parsers::parse_html_message` preserves all surrounding HTML entities.
    let mut tokens: Vec<(String, i64, String)> = Vec::new();
    let mut rewritten = String::with_capacity(unwrapped.len());
    let mut rest = unwrapped.as_str();
    while let Some(start) = rest.find("<tg-emoji") {
        rewritten.push_str(&rest[..start]);
        let after_open = &rest[start + "<tg-emoji".len()..];
        let Some(gt) = after_open.find('>') else {
            rewritten.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let attrs = &after_open[..gt];
        let after_tag = &after_open[gt + 1..];
        let Some(close) = after_tag.find("</tg-emoji>") else {
            rewritten.push_str(&rest[start..start + "<tg-emoji".len() + gt + 1]);
            rest = after_tag;
            continue;
        };
        let inner = &after_tag[..close];
        let doc_id = extract_attr_digits(attrs, "emoji-id");
        if let Some(id) = doc_id
            && !inner.is_empty()
        {
            let marker = format!("\u{E000}TGE{}\u{E001}", tokens.len());
            rewritten.push_str(&marker);
            tokens.push((marker, id, decode_basic_html(inner)));
        } else {
            rewritten.push_str(inner);
        }
        rest = &after_tag[close + "</tg-emoji>".len()..];
    }
    rewritten.push_str(rest);

    let (mut plain, mut entities) = parse_html_message(&rewritten);
    if tokens.is_empty() {
        return (plain, entities);
    }

    for (marker, document_id, fallback) in tokens {
        let Some(byte_pos) = plain.find(&marker) else {
            continue;
        };
        let pos_u16 = plain[..byte_pos].encode_utf16().count() as i32;
        let marker_u16 = marker.encode_utf16().count() as i32;
        let fallback_u16 = fallback.encode_utf16().count() as i32;
        let delta = fallback_u16 - marker_u16;
        plain.replace_range(byte_pos..byte_pos + marker.len(), &fallback);
        if delta != 0 {
            for ent in &mut entities {
                if let Some((off, len)) = entity_span_mut(ent) {
                    if *off >= pos_u16 + marker_u16 {
                        *off += delta;
                    } else if *off <= pos_u16 && *off + *len >= pos_u16 + marker_u16 {
                        *len += delta;
                    }
                }
            }
        }
        entities.push(tl::enums::MessageEntity::CustomEmoji(
            tl::types::MessageEntityCustomEmoji {
                offset: pos_u16,
                length: fallback_u16,
                document_id,
            },
        ));
    }
    entities.sort_by_key(entity_offset);
    (plain, entities)
}

fn unwrap_tg_time_tags(input: &str) -> String {
    if !input.contains("<tg-time") {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("<tg-time") {
        out.push_str(&rest[..start]);
        let after = &rest[start + "<tg-time".len()..];
        let Some(gt) = after.find('>') else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let body = &after[gt + 1..];
        if let Some(close) = body.find("</tg-time>") {
            out.push_str(&body[..close]);
            rest = &body[close + "</tg-time>".len()..];
        } else {
            out.push_str(body);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

fn extract_attr_digits(attrs: &str, name: &str) -> Option<i64> {
    let needle = format!("{name}=");
    let pos = attrs.find(&needle)?;
    let val = &attrs[pos + needle.len()..];
    let mut chars = val.chars();
    let quote = chars.next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let digits: String = chars.take_while(|&c| c != quote).collect();
    digits.parse::<i64>().ok()
}

fn decode_basic_html(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

fn entity_span_mut(ent: &mut tl::enums::MessageEntity) -> Option<(&mut i32, &mut i32)> {
    Some(match ent {
        tl::enums::MessageEntity::Unknown(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::Mention(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::Hashtag(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::BotCommand(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::Url(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::Email(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::Bold(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::Italic(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::Code(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::Pre(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::TextUrl(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::MentionName(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::InputMessageEntityMentionName(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::Phone(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::Cashtag(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::Underline(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::Strike(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::BankCard(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::Spoiler(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::CustomEmoji(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::Blockquote(e) => (&mut e.offset, &mut e.length),
        tl::enums::MessageEntity::FormattedDate(e) => (&mut e.offset, &mut e.length),
        _ => return None,
    })
}

fn entity_offset(ent: &tl::enums::MessageEntity) -> i32 {
    match ent {
        tl::enums::MessageEntity::Unknown(e) => e.offset,
        tl::enums::MessageEntity::Mention(e) => e.offset,
        tl::enums::MessageEntity::Hashtag(e) => e.offset,
        tl::enums::MessageEntity::BotCommand(e) => e.offset,
        tl::enums::MessageEntity::Url(e) => e.offset,
        tl::enums::MessageEntity::Email(e) => e.offset,
        tl::enums::MessageEntity::Bold(e) => e.offset,
        tl::enums::MessageEntity::Italic(e) => e.offset,
        tl::enums::MessageEntity::Code(e) => e.offset,
        tl::enums::MessageEntity::Pre(e) => e.offset,
        tl::enums::MessageEntity::TextUrl(e) => e.offset,
        tl::enums::MessageEntity::MentionName(e) => e.offset,
        tl::enums::MessageEntity::InputMessageEntityMentionName(e) => e.offset,
        tl::enums::MessageEntity::Phone(e) => e.offset,
        tl::enums::MessageEntity::Cashtag(e) => e.offset,
        tl::enums::MessageEntity::Underline(e) => e.offset,
        tl::enums::MessageEntity::Strike(e) => e.offset,
        tl::enums::MessageEntity::BankCard(e) => e.offset,
        tl::enums::MessageEntity::Spoiler(e) => e.offset,
        tl::enums::MessageEntity::CustomEmoji(e) => e.offset,
        tl::enums::MessageEntity::Blockquote(e) => e.offset,
        tl::enums::MessageEntity::FormattedDate(e) => e.offset,
        _ => i32::MAX,
    }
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

fn is_mtproto_custom_emoji_rejected(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("premium_account_required")
        || lower.contains("custom_emoji_not_allowed")
        || lower.contains("custom_emoji_invalid")
        || lower.contains("document_invalid")
        || lower.contains("custom emoji")
}

/// Drops empty `ReplyInlineMarkup` structures (0 rows or only empty rows) before calling
/// MTProto `messages.EditMessage`, since Telegram rejects empty inline keyboards with
/// `400 REPLY_MARKUP_INVALID`.
fn sanitize_mtproto_reply_markup(
    markup: Option<tl::enums::ReplyMarkup>,
) -> Option<tl::enums::ReplyMarkup> {
    match markup {
        Some(tl::enums::ReplyMarkup::ReplyInlineMarkup(mut inline)) => {
            inline.rows.retain(|row| match row {
                tl::enums::KeyboardInlineButtonRow::Row(r) => !r.buttons.is_empty(),
            });
            if inline.rows.is_empty() {
                None
            } else {
                Some(tl::enums::ReplyMarkup::ReplyInlineMarkup(inline))
            }
        }
        other => other,
    }
}

#[cfg(test)]
mod reply_markup_tests {
    use super::*;

    #[test]
    fn empty_inline_markup_is_omitted_for_mtproto_edit() {
        assert!(sanitize_mtproto_reply_markup(None).is_none());
        let empty = tl::enums::ReplyMarkup::ReplyInlineMarkup(tl::types::ReplyInlineMarkup {
            force_reply: false,
            rows: Vec::new(),
        });
        assert!(sanitize_mtproto_reply_markup(Some(empty)).is_none());

        let empty_row = tl::enums::ReplyMarkup::ReplyInlineMarkup(tl::types::ReplyInlineMarkup {
            force_reply: false,
            rows: vec![tl::enums::KeyboardInlineButtonRow::Row(
                tl::types::KeyboardInlineButtonRow {
                    buttons: Vec::new(),
                },
            )],
        });
        assert!(sanitize_mtproto_reply_markup(Some(empty_row)).is_none());

        let valid = tl::enums::ReplyMarkup::ReplyInlineMarkup(tl::types::ReplyInlineMarkup {
            force_reply: false,
            rows: vec![tl::enums::KeyboardInlineButtonRow::Row(
                tl::types::KeyboardInlineButtonRow {
                    buttons: vec![tl::enums::KeyboardInlineButton::Button(
                        tl::types::KeyboardInlineButton {
                            style: None,
                            text: "转文字".into(),
                            r#type: tl::enums::InlineButtonType::Callback(
                                tl::types::InlineButtonTypeCallback {
                                    requires_password: false,
                                    data: b"wvt:1".to_vec(),
                                },
                            ),
                        },
                    )],
                },
            )],
        });
        assert!(sanitize_mtproto_reply_markup(Some(valid)).is_some());
    }
}

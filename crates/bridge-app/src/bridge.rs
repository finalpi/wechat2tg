use crate::config::AppConfig;
use anyhow::Result;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use bridge_core::{
    AccountSession, Binding, CanonicalMessage, Contact, ContactKind, InlinePhotoPayload,
    MessageContent, MessageLink, OutboxItem, TelegramDeliveryPayload, escape_html,
    format_quote_html, render_record_compat_html, render_record_rich_html, split_telegram_html,
};
use bridge_media::{MediaConverter, prepare_record_preview_jpeg, render_qr_png};
use bridge_storage::{BridgeStore, NewOutboxItem};
use chrono::Utc;
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use telegram::{RichMediaAttachment, SendOptions, TelegramClient, TelegramError, TgMessage};
use telegram_mtproto::{BotMtprotoClient, MtprotoEvent, UserAuthStep, UserMtprotoClient};
use tokio::sync::{Mutex, RwLock};
use tracing::{debug, error, info, warn};
use wechat_pad::{
    RawAddMsg, WechatPadClient, extract_openim_push_nick, extract_qr_link, normalize_add_msg,
};

const MAX_RECENT_IDS: usize = 8192;
const MAX_OUTBOX_ATTEMPTS: i32 = 8;
const BOT_API_DOWNLOAD_SAFE_BYTES: u64 = 19 * 1024 * 1024;
const BOT_API_UPLOAD_SAFE_BYTES: usize = 45 * 1024 * 1024;
const OFFICIAL_FORUM_KV_KEY: &str = "official_forum_chat_id";

pub struct Bridge {
    pub cfg: AppConfig,
    pub store: Arc<dyn BridgeStore>,
    pub wx: WechatPadClient,
    pub tg: TelegramClient,
    pub bot_id: i64,
    pub bot_username: Option<String>,
    pub bot_mtproto: Option<BotMtprotoClient>,
    pub user_mtproto: Option<UserMtprotoClient>,
    pub media: MediaConverter,
    active_wxid: RwLock<Option<String>>,
    recent_ids: Mutex<(HashSet<String>, VecDeque<String>)>,
    group_create_lock: Mutex<()>,
    started_at: i64,
}

impl Bridge {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cfg: AppConfig,
        store: Arc<dyn BridgeStore>,
        wx: WechatPadClient,
        tg: TelegramClient,
        bot_id: i64,
        bot_username: Option<String>,
        bot_mtproto: Option<BotMtprotoClient>,
        user_mtproto: Option<UserMtprotoClient>,
        media: MediaConverter,
    ) -> Arc<Self> {
        Arc::new(Self {
            cfg,
            store,
            wx,
            tg,
            bot_id,
            bot_username,
            bot_mtproto,
            user_mtproto,
            media,
            active_wxid: RwLock::new(None),
            recent_ids: Mutex::new((HashSet::new(), VecDeque::new())),
            group_create_lock: Mutex::new(()),
            started_at: Utc::now().timestamp(),
        })
    }

    pub async fn active_wxid(&self) -> Option<String> {
        self.active_wxid.read().await.clone()
    }

    pub async fn restore_or_prompt_login(&self) -> Result<()> {
        let candidate = match self.store.get_session().await? {
            Some(s) => Some(s),
            None => self.cfg.wx_wxid.as_ref().map(|wxid| AccountSession {
                wxid: wxid.clone(),
                nickname: String::new(),
                device_type: self.cfg.wx_device_type.clone(),
                device_id: self.cfg.wx_device_id.clone().unwrap_or_default(),
                device_name: self.cfg.wx_device_name.clone().unwrap_or_default(),
                updated_at: Utc::now().timestamp(),
            }),
        };

        if let Some(mut session) = candidate {
            info!(wxid = %session.wxid, "found persisted/configured WeChat session, verifying via HeartBeat/AutoAuth");
            // Never call /Msg/Sync here so offline messages are not dropped before handlers start.
            let alive = match self.wx.heartbeat(&session.wxid).await {
                Ok(resp) if resp.code == 0 && resp.success => true,
                Ok(resp) => {
                    warn!(code = resp.code, msg = %resp.message, "heartbeat rejected, trying TwiceAutoAuth");
                    if let Ok(reauth) = self.wx.twice_auto_auth(&session.wxid).await
                        && reauth.code == 0
                        && reauth.success
                    {
                        true
                    } else {
                        warn!("TwiceAutoAuth failed, trying LoginAwaken (phone confirm)");
                        let _ = self.wx.awaken_login(&session.wxid).await;
                        false
                    }
                }
                Err(err) => {
                    warn!(%err, "failed to reach wx2tg-server during startup session check");
                    false
                }
            };

            if alive {
                // Capture exact server-cached Deviceid_str & DeviceName so future logins never change device fingerprint.
                if let Ok(Some((dev_id, dev_name))) = self.wx.get_cache_info(&session.wxid).await {
                    if !dev_id.is_empty() {
                        session.device_id = dev_id;
                    }
                    if !dev_name.is_empty() {
                        session.device_name = dev_name;
                    }
                }
                session.updated_at = Utc::now().timestamp();
                let _ = self.store.save_session(&session).await;
                *self.active_wxid.write().await = Some(session.wxid.clone());
                let _ = self.wx.enable_auto_heartbeat(&session.wxid).await;
                info!(
                    wxid = %session.wxid,
                    device_type = %session.device_type,
                    device_name = %session.device_name,
                    "WeChat session restored with preserved device identity"
                );
                self.spawn_background_directory_sync(session.wxid);
                return Ok(());
            }
        }
        if self.cfg.tg_owner_id != 0 {
            let _ = self
                .tg
                .send_message(
                    self.cfg.tg_owner_id,
                    "微信尚未登录（或需要在手机端确认唤醒登录），如需扫码请发送 /login。",
                    &SendOptions::default(),
                )
                .await;
        }
        Ok(())
    }

    /// Resolves the stable `(DeviceID, DeviceName)` pair strictly matching `wx2tg-puppet`:
    /// 1. Explicit `WX_DEVICE_ID` / `WX_DEVICE_NAME` env override (for seamless migration from v6).
    /// 2. Persisted `account_session` fingerprint when `device_type` matches.
    /// 3. Empty strings `("", "")` on fresh first login so `wx2tg-server` generates a protocol-native
    ///    device fingerprint (NEVER a fabricated random ID).
    async fn resolve_stable_device_identity(&self) -> (String, String) {
        if self.cfg.wx_device_id.is_some() || self.cfg.wx_device_name.is_some() {
            return (
                self.cfg.wx_device_id.clone().unwrap_or_default(),
                self.cfg.wx_device_name.clone().unwrap_or_default(),
            );
        }
        if let Ok(Some(saved)) = self.store.get_session().await
            && saved.device_type.eq_ignore_ascii_case(&self.cfg.wx_device_type)
        {
            return (saved.device_id, saved.device_name);
        }
        (String::new(), String::new())
    }

    /// Initiates QR login flow reusing the exact persisted DeviceID/DeviceName and sends QR PNG.
    pub async fn start_qr_login(self: &Arc<Self>, notify_chat_id: i64) -> Result<()> {
        let (device_id, device_name) = self.resolve_stable_device_identity().await;
        let qr = self
            .wx
            .get_qr(&self.cfg.wx_device_type, &device_id, &device_name)
            .await?;

        let png = if let Some(inner_link) = extract_qr_link(&qr.qr_url) {
            render_qr_png(&inner_link)?
        } else if !qr.qr_base64.is_empty() {
            let clean = qr.qr_base64.split(',').next_back().unwrap_or(&qr.qr_base64);
            B64.decode(clean)?
        } else if !qr.qr_url.is_empty() {
            render_qr_png(&qr.qr_url)?
        } else {
            anyhow::bail!("wx2tg-server returned empty QR code");
        };

        self.tg
            .send_photo(
                notify_chat_id,
                "wechat-login-qr.png",
                png,
                Some("请使用微信扫描二维码登录（有效约 4 分钟；已保留原设备标识）。"),
                &SendOptions::default(),
            )
            .await?;

        let bridge = Arc::clone(self);
        let uuid = qr.uuid;
        tokio::spawn(async move {
            for _ in 0..120 {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let Ok(resp) = bridge.wx.check_qr(&uuid).await else {
                    continue;
                };
                if resp.code == 0
                    && resp.success
                    && let Some(data) = resp.data
                {
                    let status = data.get("status").and_then(|v| v.as_i64()).unwrap_or(0);
                    if status == 2
                        && let Some(wxid) = data
                            .pointer("/acctSectResp/userName")
                            .or_else(|| data.get("userName"))
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                    {
                        let nickname = data
                            .pointer("/acctSectResp/nickName")
                            .or_else(|| data.get("nickName"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        // Immediately fetch and persist server-cached Deviceid_str & DeviceName
                        // matching wx2tg-puppet's loginSuccess() behavior.
                        let (cached_id, cached_name) = bridge
                            .wx
                            .get_cache_info(wxid)
                            .await
                            .ok()
                            .flatten()
                            .unwrap_or((device_id.clone(), device_name.clone()));
                        let session = AccountSession {
                            wxid: wxid.to_string(),
                            nickname: nickname.clone(),
                            device_type: bridge.cfg.wx_device_type.clone(),
                            device_id: cached_id,
                            device_name: cached_name,
                            updated_at: Utc::now().timestamp(),
                        };
                        let _ = bridge.store.save_session(&session).await;
                        *bridge.active_wxid.write().await = Some(wxid.to_string());
                        let _ = bridge.wx.enable_auto_heartbeat(wxid).await;
                        let _ = bridge
                            .tg
                            .send_message(
                                notify_chat_id,
                                &format!(
                                    "微信登录成功：<b>{}</b> (<code>{}</code>)\n设备：<code>{}</code> / <code>{}</code>",
                                    escape_html(&nickname),
                                    escape_html(wxid),
                                    escape_html(&session.device_type),
                                    escape_html(&session.device_name),
                                ),
                                &SendOptions::default(),
                            )
                            .await;
                        bridge.spawn_background_directory_sync(wxid.to_string());
                        return;
                    } else if status == 4 {
                        let _ = bridge
                            .tg
                            .send_message(
                                notify_chat_id,
                                "二维码已过期或已取消，请重新发送 /login。",
                                &SendOptions::default(),
                            )
                            .await;
                        return;
                    }
                }
            }
        });
        Ok(())
    }

    pub fn spawn_background_directory_sync(&self, wxid: String) {
        let wx = self.wx.clone();
        let store = Arc::clone(&self.store);
        tokio::spawn(async move {
            let mut wx_seq = 0i64;
            let mut room_seq = 0i64;
            for page in 0..50 {
                let Ok(resp) = wx.get_contact_list(&wxid, wx_seq, room_seq).await else {
                    break;
                };
                if resp.code != 0 || !resp.success {
                    break;
                }
                let Some(data) = resp.data else { break };
                let ids: Vec<String> = data
                    .get("ContactUsernameList")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                if ids.is_empty() {
                    break;
                }
                for chunk in ids.chunks(20) {
                    if let Ok((contacts, rooms)) = wx.get_contact_details(&wxid, chunk).await {
                        for c in contacts {
                            let _ = store.upsert_contact(&c).await;
                        }
                        for r in rooms {
                            let _ = store.upsert_room(&r).await;
                        }
                    }
                }
                let next_wx = data
                    .get("CurrentWxcontactSeq")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(wx_seq);
                let next_room = data
                    .get("CurrentChatRoomContactSeq")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(room_seq);
                let cont = data
                    .get("CountinueFlag")
                    .or_else(|| data.get("ContinueFlag"))
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                debug!(page, count = ids.len(), next_wx, next_room, cont, "contact sync batch done");
                if cont == 0 || (next_wx == wx_seq && next_room == room_seq) {
                    break;
                }
                wx_seq = next_wx;
                room_seq = next_room;
            }
            info!(%wxid, "background contact/room directory sync finished");
        });
    }

    pub async fn sync_once(&self) {
        let Some(wxid) = self.active_wxid().await else {
            return;
        };
        match self.wx.sync_messages(&wxid).await {
            Ok(resp) if resp.code == 0 && resp.success => {
                if let Some(msgs) = resp.data.and_then(|d| d.add_msgs) {
                    self.handle_raw_wechat_batch(&wxid, msgs).await;
                }
            }
            Ok(resp) if resp.code == -13 => {
                warn!("WeChat Sync returned -13, triggering auto-auth recovery");
                let _ = self.wx.twice_auto_auth(&wxid).await;
            }
            Ok(resp) => {
                debug!(code = resp.code, msg = %resp.message, "WeChat Sync non-zero response");
            }
            Err(err) => {
                warn!(%err, "WeChat Sync HTTP call failed");
            }
        }
    }

    pub async fn handle_raw_wechat_batch(&self, wxid: &str, msgs: Vec<RawAddMsg>) {
        for raw in msgs {
            if !self.mark_seen(&raw).await {
                continue;
            }
            let msg = normalize_add_msg(wxid, &raw);
            if let Err(err) = self.process_wechat_message(wxid, msg).await {
                error!(new_msg_id = %raw.new_msg_id, %err, "failed to process inbound WeChat message");
            }
        }
    }

    async fn mark_seen(&self, raw: &RawAddMsg) -> bool {
        let key = if raw.new_msg_id != "0" && !raw.new_msg_id.is_empty() {
            raw.new_msg_id.clone()
        } else {
            format!(
                "{}:{}:{}:{}",
                raw.msg_id,
                raw.from_user_name.string,
                raw.to_user_name.string,
                raw.create_time
            )
        };
        let mut guard = self.recent_ids.lock().await;
        if guard.0.contains(&key) {
            return false;
        }
        guard.0.insert(key.clone());
        guard.1.push_back(key);
        while guard.1.len() > MAX_RECENT_IDS {
            if let Some(old) = guard.1.pop_front() {
                guard.0.remove(&old);
            }
        }
        true
    }

    async fn process_wechat_message(&self, self_wxid: &str, msg: CanonicalMessage) -> Result<()> {
        // Ignore historical backlog older than startup time (with 30s grace).
        if msg.create_time > 0 && msg.create_time < self.started_at - 30 {
            return Ok(());
        }
        if msg.is_self && !self.cfg.forward_self_messages {
            return Ok(());
        }
        if msg.conversation_id == "filehelper" || msg.conversation_id.is_empty() {
            return Ok(());
        }

        // Safely cache private @openim contact info without ever breaking group @openim messages.
        if !msg.is_room && msg.sender_id.ends_with("@openim") {
            let push_nick = extract_openim_push_nick(msg.push_content.as_deref()).unwrap_or_default();
            let _ = self
                .store
                .upsert_contact(&Contact {
                    wxid: msg.sender_id.clone(),
                    nickname: push_nick,
                    remark: String::new(),
                    alias: String::new(),
                    avatar_url: String::new(),
                    verify_flag: Some(0),
                    kind: ContactKind::Enterprise,
                    updated_at: Utc::now().timestamp(),
                })
                .await;
        }

        let Some(binding) = self.resolve_or_create_binding(&msg).await? else {
            debug!(conv = %msg.conversation_id, "no Telegram binding for conversation; skipping");
            return Ok(());
        };
        if !binding.enabled {
            return Ok(());
        }

        let sender_display = self.resolve_sender_name(self_wxid, &msg).await;
        let prefix = format!("<b>{}: </b>", escape_html(&sender_display));

        let mut reply_to_tg = None;
        let payload = match &msg.content {
            MessageContent::Text { text } => TelegramDeliveryPayload::HtmlText {
                html: format!("{prefix}\n{}", escape_html(text)),
            },
            MessageContent::Quote {
                text,
                refer_msg_id,
                refer_sender_name,
                refer_content,
                ..
            } => {
                if !refer_msg_id.is_empty()
                    && let Ok(Some(link)) = self.store.find_link_by_wx_msg_id(refer_msg_id).await
                    && link.tg_chat_id == binding.tg_chat_id
                    && link.tg_topic_id == binding.tg_topic_id
                {
                    reply_to_tg = Some(link.tg_message_id);
                }
                let html = if reply_to_tg.is_some() {
                    format!("{prefix}\n{}", escape_html(text))
                } else {
                    let q = format_quote_html(refer_sender_name, &escape_html(refer_content));
                    format!("{prefix}\n{q}\n{}", escape_html(text))
                };
                TelegramDeliveryPayload::HtmlText { html }
            }
            MessageContent::ChatRecord { record, .. } => {
                let mut inline_photos = Vec::new();
                let mut embedded_ids = HashSet::new();
                for att in record.attachments.iter().filter(|a| a.kind == "image").take(6) {
                    if let Ok(raw_img) = self
                        .wx
                        .cdn_download_record_image(
                            self_wxid,
                            &att.cdn_key,
                            &att.cdn_url,
                            &att.data_id,
                            att.data_len,
                            &att.full_md5,
                        )
                        .await
                        && let Ok(jpeg) = prepare_record_preview_jpeg(&raw_img)
                    {
                        embedded_ids.insert(att.id.clone());
                        inline_photos.push(InlinePhotoPayload {
                            id: att.id.clone(),
                            file_name: format!("img_{}.jpg", att.id),
                            data_b64: B64.encode(&jpeg),
                        });
                    }
                }
                let rich_html = render_record_rich_html(record, &embedded_ids, Some(&prefix));
                let compat_html = format!("{prefix}\n{}", render_record_compat_html(record));
                TelegramDeliveryPayload::RichRecord {
                    rich_html,
                    compat_html,
                    inline_photos,
                }
            }
            MessageContent::Image { length, .. } => {
                match self
                    .wx
                    .download_image(self_wxid, &msg.conversation_id, msg.msg_id, *length)
                    .await
                {
                    Ok(bytes) if !bytes.is_empty() => TelegramDeliveryPayload::Photo {
                        caption_html: Some(prefix),
                        file_name: format!("{}.jpg", msg.new_msg_id),
                        data_b64: B64.encode(&bytes),
                    },
                    _ => TelegramDeliveryPayload::HtmlText {
                        html: format!("{prefix}\n[图片]"),
                    },
                }
            }
            MessageContent::Voice {
                duration_ms,
                buf_id,
                length,
                ..
            } => {
                match self
                    .wx
                    .download_voice(
                        self_wxid,
                        &msg.conversation_id,
                        msg.msg_id,
                        buf_id,
                        *length,
                    )
                    .await
                {
                    Ok(raw_voice) if !raw_voice.is_empty() => {
                        match self.media.wechat_voice_to_ogg(&raw_voice).await {
                            Ok(ogg) => TelegramDeliveryPayload::Voice {
                                caption_html: Some(prefix),
                                file_name: format!("{}.ogg", msg.new_msg_id),
                                duration_sec: Some((*duration_ms / 1000).max(1)),
                                data_b64: B64.encode(&ogg),
                            },
                            Err(err) => {
                                warn!(%err, "failed to transcode WeChat voice to OGG");
                                TelegramDeliveryPayload::HtmlText {
                                    html: format!("{prefix}\n[语音] {}\"", (*duration_ms / 1000).max(1)),
                                }
                            }
                        }
                    }
                    _ => TelegramDeliveryPayload::HtmlText {
                        html: format!("{prefix}\n[语音] {}\"", (*duration_ms / 1000).max(1)),
                    },
                }
            }
            MessageContent::Link {
                title,
                description,
                url,
            } => {
                let title_html = if url.starts_with("http://") || url.starts_with("https://") {
                    format!("<a href=\"{}\">{}</a>", escape_html(url), escape_html(title))
                } else {
                    escape_html(title)
                };
                let desc = if description.trim().is_empty() {
                    String::new()
                } else {
                    format!("\n<i>{}</i>", escape_html(description.trim()))
                };
                TelegramDeliveryPayload::HtmlText {
                    html: format!("{prefix}\n[链接] {title_html}{desc}"),
                }
            }
            MessageContent::MiniApp { title } => TelegramDeliveryPayload::HtmlText {
                html: format!("{prefix}\n[小程序] {}", escape_html(title)),
            },
            MessageContent::File { title, .. } => TelegramDeliveryPayload::HtmlText {
                html: format!("{prefix}\n[文件] {}", escape_html(title)),
            },
            MessageContent::Video { duration_sec, .. } => TelegramDeliveryPayload::HtmlText {
                html: format!("{prefix}\n[视频] {duration_sec}s"),
            },
            MessageContent::Revoke { replace_text, .. } => TelegramDeliveryPayload::HtmlText {
                html: format!("<i>{}</i>", escape_html(replace_text)),
            },
            MessageContent::Unsupported { label, .. } => TelegramDeliveryPayload::HtmlText {
                html: format!("{prefix}\n{}", escape_html(label)),
            },
        };

        let item = NewOutboxItem {
            dedup_key: format!("wx2tg:{}:{}", binding.tg_chat_id, msg.new_msg_id),
            wx_msg_id: msg.new_msg_id,
            wx_conversation_id: msg.conversation_id,
            tg_chat_id: binding.tg_chat_id,
            tg_topic_id: binding.tg_topic_id,
            reply_to_tg_msg_id: reply_to_tg,
            payload_json: serde_json::to_string(&payload)?,
        };
        self.store.enqueue_outbox(&item).await?;
        Ok(())
    }

    async fn resolve_or_create_binding(&self, msg: &CanonicalMessage) -> Result<Option<Binding>> {
        if let Some(b) = self.store.get_binding_by_wxid(&msg.conversation_id).await? {
            return Ok(Some(b));
        }
        let _guard = self.group_create_lock.lock().await;
        if let Some(b) = self.store.get_binding_by_wxid(&msg.conversation_id).await? {
            return Ok(Some(b));
        }

        let (title, avatar_url, is_official) = self
            .conversation_meta(&msg.conversation_id, msg.is_room)
            .await;

        // 1. Official Account Forum auto-topic (when enabled + User MTProto authorized)
        if is_official
            && self.cfg.official_account_forum_enabled
            && let Some(user_mtp) = &self.user_mtproto
            && user_mtp.is_authorized().await
        {
            match self.ensure_official_forum_chat_id(user_mtp).await {
                Ok(forum_chat_id) => match user_mtp.create_forum_topic(forum_chat_id, &title).await
                {
                    Ok(topic_id) => {
                        let binding = Binding {
                            wxid: msg.conversation_id.clone(),
                            tg_chat_id: forum_chat_id,
                            tg_topic_id: Some(i64::from(topic_id)),
                            title,
                            is_room: false,
                            enabled: true,
                            forward_others: false,
                            avatar_hash: String::new(),
                            updated_at: Utc::now().timestamp(),
                        };
                        self.store.upsert_binding(&binding).await?;
                        return Ok(Some(binding));
                    }
                    Err(err) => {
                        warn!(%err, wxid = %msg.conversation_id, "failed to create official-account topic");
                    }
                },
                Err(err) => warn!(%err, "failed to prepare official-account forum"),
            }
        }

        // 2. Auto-create dedicated Telegram group via User MTProto (parity with original v6)
        if self.cfg.auto_create_group
            && let Some(user_mtp) = &self.user_mtproto
            && user_mtp.is_authorized().await
        {
            match user_mtp
                .create_bound_group(
                    &title,
                    self.cfg.tg_owner_id,
                    self.bot_id,
                    self.bot_username.as_deref(),
                )
                .await
            {
                Ok(chat_id) => {
                    let binding = Binding {
                        wxid: msg.conversation_id.clone(),
                        tg_chat_id: chat_id,
                        tg_topic_id: None,
                        title: title.clone(),
                        is_room: msg.is_room,
                        enabled: true,
                        forward_others: false,
                        avatar_hash: String::new(),
                        updated_at: Utc::now().timestamp(),
                    };
                    self.store.upsert_binding(&binding).await?;

                    // Best-effort folder organization & avatar sync without blocking message delivery.
                    if self.cfg.auto_organize_folder {
                        let um = user_mtp.clone();
                        tokio::spawn(async move {
                            let _ = um.add_chat_to_folder(chat_id).await;
                        });
                    }
                    if self.cfg.auto_sync_group_meta && !avatar_url.is_empty() {
                        let um = user_mtp.clone();
                        let wx = self.wx.clone();
                        tokio::spawn(async move {
                            if let Ok(bytes) = wx.download_url_bytes(&avatar_url).await {
                                let _ = um.update_group_avatar(chat_id, bytes).await;
                            }
                        });
                    }
                    return Ok(Some(binding));
                }
                Err(err) => {
                    warn!(%err, wxid = %msg.conversation_id, "User MTProto auto-create group failed; falling back");
                }
            }
        }

        // 3. Forum Topic mode via Bot API
        let Some(forum_chat_id) = self.cfg.tg_forum_chat_id else {
            return Ok(None);
        };
        let topic = self.tg.create_forum_topic(forum_chat_id, &title).await?;
        let binding = Binding {
            wxid: msg.conversation_id.clone(),
            tg_chat_id: forum_chat_id,
            tg_topic_id: Some(topic.message_thread_id),
            title,
            is_room: msg.is_room,
            enabled: true,
            forward_others: false,
            avatar_hash: String::new(),
            updated_at: Utc::now().timestamp(),
        };
        self.store.upsert_binding(&binding).await?;
        Ok(Some(binding))
    }

    async fn conversation_meta(&self, wxid: &str, is_room: bool) -> (String, String, bool) {
        if is_room {
            match self.store.get_room(wxid).await.ok().flatten() {
                Some(r) => (r.display_name().to_string(), r.avatar_url, false),
                None => (wxid.to_string(), String::new(), false),
            }
        } else {
            match self.store.get_contact(wxid).await.ok().flatten() {
                Some(c) => (
                    c.display_name().to_string(),
                    c.avatar_url,
                    c.kind == ContactKind::Official,
                ),
                None => (wxid.to_string(), String::new(), false),
            }
        }
    }

    async fn ensure_official_forum_chat_id(&self, user_mtp: &UserMtprotoClient) -> Result<i64> {
        if let Some(raw) = self.store.get_kv(OFFICIAL_FORUM_KV_KEY).await?
            && let Ok(chat_id) = raw.parse::<i64>()
        {
            return Ok(chat_id);
        }
        let chat_id = user_mtp
            .create_official_forum(
                "WeChat Official Accounts",
                self.bot_id,
                self.bot_username.as_deref(),
            )
            .await?;
        self.store
            .set_kv(OFFICIAL_FORUM_KV_KEY, &chat_id.to_string())
            .await?;
        Ok(chat_id)
    }

    async fn resolve_sender_name(&self, self_wxid: &str, msg: &CanonicalMessage) -> String {
        if msg.is_self {
            if let Ok(Some(s)) = self.store.get_session().await
                && !s.nickname.trim().is_empty()
            {
                return s.nickname;
            }
            return "我".into();
        }
        if msg.is_room {
            if let Ok(Some(m)) = self
                .store
                .get_room_member(&msg.conversation_id, &msg.sender_id)
                .await
            {
                let name = m.best_name();
                if !name.is_empty() && name != msg.sender_id {
                    return name.to_string();
                }
            }
            if let Ok(members) = self
                .wx
                .get_chatroom_members(self_wxid, &msg.conversation_id)
                .await
                && !members.is_empty()
            {
                let _ = self.store.upsert_room_members(&members).await;
                if let Some(m) = members.iter().find(|m| m.wxid == msg.sender_id) {
                    return m.best_name().to_string();
                }
            }
        }
        if let Ok(Some(c)) = self.store.get_contact(&msg.sender_id).await {
            return c.display_name().to_string();
        }
        msg.sender_id.clone()
    }

    /// Processes due outbox items with persistent retry & backoff.
    pub async fn drain_outbox_once(&self) {
        let now = Utc::now().timestamp();
        let items = match self.store.claim_due_outbox(now, 10).await {
            Ok(list) => list,
            Err(err) => {
                error!(%err, "failed to claim due outbox items");
                return;
            }
        };
        for item in items {
            if let Err(err) = self.deliver_outbox_item(&item).await {
                let err_msg = err.to_string();
                if err.is_retryable() && item.attempts < MAX_OUTBOX_ATTEMPTS {
                    let delay = err.retry_delay_secs(item.attempts) as i64;
                    warn!(outbox_id = item.id, attempts = item.attempts, delay, err = %err_msg, "retrying outbox delivery");
                    let _ = self
                        .store
                        .mark_outbox_retry(item.id, Utc::now().timestamp() + delay, &err_msg)
                        .await;
                } else {
                    error!(outbox_id = item.id, attempts = item.attempts, err = %err_msg, "outbox delivery permanently failed");
                    let _ = self.store.mark_outbox_failed(item.id, &err_msg).await;
                }
            }
        }
    }

    async fn deliver_outbox_item(&self, item: &OutboxItem) -> Result<(), TelegramError> {
        let payload: TelegramDeliveryPayload = serde_json::from_str(&item.payload_json)
            .map_err(|e| TelegramError::Api {
                code: 400,
                description: format!("corrupt outbox payload: {e}"),
            })?;
        let opts = SendOptions {
            topic_id: item.tg_topic_id,
            reply_to_message_id: item.reply_to_tg_msg_id,
        };

        let sent = match payload {
            TelegramDeliveryPayload::HtmlText { html } => {
                let mut last = None;
                for chunk in split_telegram_html(&html, 4096) {
                    last = Some(self.tg.send_message(item.tg_chat_id, &chunk, &opts).await?);
                }
                last.unwrap()
            }
            TelegramDeliveryPayload::RichRecord {
                rich_html,
                compat_html,
                inline_photos,
            } => {
                if self.cfg.rich_messages_enabled {
                    let attachments: Vec<RichMediaAttachment> = inline_photos
                        .into_iter()
                        .filter_map(|p| {
                            Some(RichMediaAttachment {
                                id: p.id,
                                file_name: p.file_name,
                                bytes: B64.decode(p.data_b64).ok()?,
                            })
                        })
                        .collect();
                    match self
                        .tg
                        .send_rich_message(item.tg_chat_id, &rich_html, &attachments, &opts)
                        .await
                    {
                        Ok(m) => m,
                        Err(TelegramError::RichUnsupported { .. }) => {
                            let mut last = None;
                            for chunk in split_telegram_html(&compat_html, 4096) {
                                last = Some(
                                    self.tg.send_message(item.tg_chat_id, &chunk, &opts).await?,
                                );
                            }
                            last.unwrap()
                        }
                        Err(err) => return Err(err),
                    }
                } else {
                    let mut last = None;
                    for chunk in split_telegram_html(&compat_html, 4096) {
                        last = Some(self.tg.send_message(item.tg_chat_id, &chunk, &opts).await?);
                    }
                    last.unwrap()
                }
            }
            TelegramDeliveryPayload::Photo {
                caption_html,
                file_name,
                data_b64,
            } => {
                let bytes = B64.decode(data_b64).unwrap_or_default();
                if bytes.len() > BOT_API_UPLOAD_SAFE_BYTES
                    && let Some(bot_mtp) = &self.bot_mtproto
                {
                    let msg_id = bot_mtp
                        .send_large_file(
                            item.tg_chat_id,
                            item.tg_topic_id.map(|v| v as i32),
                            item.reply_to_tg_msg_id.map(|v| v as i32),
                            &file_name,
                            bytes,
                            caption_html.as_deref(),
                            true,
                        )
                        .await
                        .map_err(|e| TelegramError::Transport(e.to_string()))?;
                    synthetic_tg_message(msg_id, item.tg_chat_id)
                } else {
                    self.tg
                        .send_photo(
                            item.tg_chat_id,
                            &file_name,
                            bytes,
                            caption_html.as_deref(),
                            &opts,
                        )
                        .await?
                }
            }
            TelegramDeliveryPayload::Voice {
                caption_html,
                file_name,
                duration_sec,
                data_b64,
            } => {
                let bytes = B64.decode(data_b64).unwrap_or_default();
                self.tg
                    .send_voice(
                        item.tg_chat_id,
                        &file_name,
                        bytes,
                        duration_sec,
                        caption_html.as_deref(),
                        &opts,
                    )
                    .await?
            }
            TelegramDeliveryPayload::Document {
                caption_html,
                file_name,
                data_b64,
            } => {
                let bytes = B64.decode(data_b64).unwrap_or_default();
                if bytes.len() > BOT_API_UPLOAD_SAFE_BYTES
                    && let Some(bot_mtp) = &self.bot_mtproto
                {
                    let msg_id = bot_mtp
                        .send_large_file(
                            item.tg_chat_id,
                            item.tg_topic_id.map(|v| v as i32),
                            item.reply_to_tg_msg_id.map(|v| v as i32),
                            &file_name,
                            bytes,
                            caption_html.as_deref(),
                            false,
                        )
                        .await
                        .map_err(|e| TelegramError::Transport(e.to_string()))?;
                    synthetic_tg_message(msg_id, item.tg_chat_id)
                } else {
                    self.tg
                        .send_document(
                            item.tg_chat_id,
                            &file_name,
                            bytes,
                            caption_html.as_deref(),
                            &opts,
                        )
                        .await?
                }
            }
        };

        let _ = self.store.mark_outbox_sent(item.id).await;
        let _ = self
            .store
            .save_message_link(&MessageLink {
                wx_msg_id: item.wx_msg_id.clone(),
                wx_conversation_id: item.wx_conversation_id.clone(),
                wx_sender_id: String::new(),
                wx_client_msg_id: None,
                tg_chat_id: item.tg_chat_id,
                tg_topic_id: item.tg_topic_id,
                tg_message_id: sent.message_id,
                created_at: Utc::now().timestamp(),
            })
            .await;
        Ok(())
    }

    /// Handles MTProto real-time events from Bot/User sessions (delete -> WeChat revoke, forward others).
    pub async fn handle_mtproto_event(&self, event: MtprotoEvent) {
        match event {
            MtprotoEvent::MessagesDeleted {
                chat_id,
                message_ids,
                ..
            } => {
                let Some(chat_id) = chat_id else {
                    return;
                };
                let Some(self_wxid) = self.active_wxid().await else {
                    return;
                };
                for msg_id in message_ids {
                    let Ok(Some(link)) = self.store.find_link_by_tg(chat_id, i64::from(msg_id)).await
                    else {
                        continue;
                    };
                    if link.wx_sender_id != self_wxid {
                        continue;
                    }
                    let Some(client_msg_id) = link.wx_client_msg_id else {
                        continue;
                    };
                    match self
                        .wx
                        .revoke_msg(
                            &self_wxid,
                            &link.wx_conversation_id,
                            &link.wx_msg_id,
                            client_msg_id,
                            link.created_at,
                        )
                        .await
                    {
                        Ok(()) => info!(
                            wx_msg_id = %link.wx_msg_id,
                            tg_chat_id = chat_id,
                            tg_msg_id = msg_id,
                            "mirrored Telegram deletion -> WeChat revoke"
                        ),
                        Err(err) => warn!(
                            %err,
                            wx_msg_id = %link.wx_msg_id,
                            "WeChat revoke failed for deleted Telegram message"
                        ),
                    }
                }
            }
            MtprotoEvent::OtherUserGroupMessage {
                chat_id,
                topic_id,
                message_id,
                sender_user_id,
                text,
            } => {
                if sender_user_id == self.bot_id || sender_user_id == self.cfg.tg_owner_id {
                    return;
                }
                let Ok(Some(binding)) = self.store.get_binding_by_tg(chat_id, topic_id).await
                else {
                    return;
                };
                if !binding.forward_others {
                    return;
                }
                let Some(wxid) = self.active_wxid().await else {
                    return;
                };
                if let Ok(receipt) = self.wx.send_text(&wxid, &binding.wxid, &text, "").await
                    && !receipt.new_msg_id.is_empty()
                    && receipt.new_msg_id != "0"
                {
                    let _ = self
                        .store
                        .save_message_link(&MessageLink {
                            wx_msg_id: receipt.new_msg_id,
                            wx_conversation_id: binding.wxid,
                            wx_sender_id: wxid,
                            wx_client_msg_id: receipt.client_msg_id,
                            tg_chat_id: chat_id,
                            tg_topic_id: topic_id,
                            tg_message_id: i64::from(message_id),
                            created_at: Utc::now().timestamp(),
                        })
                        .await;
                }
            }
        }
    }

    async fn download_tg_media(
        &self,
        chat_id: i64,
        message_id: i64,
        file_id: &str,
        file_size: Option<u64>,
        fallback_name: &str,
    ) -> Result<(String, Vec<u8>)> {
        if file_size.is_some_and(|s| s > BOT_API_DOWNLOAD_SAFE_BYTES)
            && let Some(bot_mtp) = &self.bot_mtproto
        {
            let bytes = bot_mtp
                .download_message_media(chat_id, message_id as i32)
                .await?;
            return Ok((fallback_name.to_string(), bytes));
        }

        match self.tg.download_file_bytes(file_id).await {
            Ok(res) => Ok(res),
            Err(err) => {
                let desc = err.to_string().to_ascii_lowercase();
                if desc.contains("too big")
                    && let Some(bot_mtp) = &self.bot_mtproto
                {
                    let bytes = bot_mtp
                        .download_message_media(chat_id, message_id as i32)
                        .await?;
                    return Ok((fallback_name.to_string(), bytes));
                }
                Err(anyhow::anyhow!("{err}"))
            }
        }
    }

    /// Handles an incoming Telegram message (commands or bound conversation reply -> WeChat).
    pub async fn handle_telegram_message(self: &Arc<Self>, msg: TgMessage) {
        if msg.from.as_ref().is_some_and(|u| u.is_bot) {
            return;
        }
        let sender_id = msg.from.as_ref().map(|u| u.id).unwrap_or(0);
        if self.cfg.tg_owner_id != 0 && sender_id != self.cfg.tg_owner_id {
            return;
        }

        if let Some(text) = msg.text.as_deref()
            && text.starts_with('/')
        {
            self.handle_command(&msg, text).await;
            return;
        }

        let binding = match self
            .store
            .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
            .await
        {
            Ok(Some(b)) => b,
            _ => return,
        };
        let Some(wxid) = self.active_wxid().await else {
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    "微信未登录，请先执行 /login。",
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        reply_to_message_id: Some(msg.message_id),
                    },
                )
                .await;
            return;
        };

        let send_result = if let Some(text) = msg.text.as_deref() {
            self.wx.send_text(&wxid, &binding.wxid, text, "").await
        } else if let Some(photos) = &msg.photo
            && let Some(best) = photos.last()
        {
            match self
                .download_tg_media(msg.chat.id, msg.message_id, &best.file_id, best.file_size, "photo.jpg")
                .await
            {
                Ok((_, bytes)) => self.wx.send_image(&wxid, &binding.wxid, &bytes).await,
                Err(e) => Err(e),
            }
        } else if let Some(voice) = &msg.voice {
            match self
                .download_tg_media(msg.chat.id, msg.message_id, &voice.file_id, voice.file_size, "voice.ogg")
                .await
            {
                Ok((_, ogg)) => match self.media.ogg_to_mp3(&ogg).await {
                    Ok(mp3) => {
                        self.wx
                            .send_voice(
                                &wxid,
                                &binding.wxid,
                                &mp3,
                                voice.duration.max(1) * 1000,
                                2,
                            )
                            .await
                    }
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            }
        } else if let Some(doc) = &msg.document {
            let fallback_name = doc.file_name.as_deref().unwrap_or("file.bin");
            match self
                .download_tg_media(
                    msg.chat.id,
                    msg.message_id,
                    &doc.file_id,
                    doc.file_size,
                    fallback_name,
                )
                .await
            {
                Ok((resolved_name, bytes)) => {
                    let fname = doc.file_name.as_deref().unwrap_or(&resolved_name);
                    self.wx.send_file(&wxid, &binding.wxid, fname, bytes).await
                }
                Err(e) => Err(e),
            }
        } else {
            return;
        };

        match send_result {
            Ok(receipt) => {
                if !receipt.new_msg_id.is_empty() && receipt.new_msg_id != "0" {
                    let _ = self
                        .store
                        .save_message_link(&MessageLink {
                            wx_msg_id: receipt.new_msg_id,
                            wx_conversation_id: binding.wxid,
                            wx_sender_id: wxid,
                            wx_client_msg_id: receipt.client_msg_id,
                            tg_chat_id: msg.chat.id,
                            tg_topic_id: msg.message_thread_id,
                            tg_message_id: msg.message_id,
                            created_at: Utc::now().timestamp(),
                        })
                        .await;
                }
            }
            Err(err) => {
                warn!(%err, "failed to send Telegram message to WeChat");
                let _ = self
                    .tg
                    .send_message(
                        msg.chat.id,
                        &format!("发送失败：{}", escape_html(&err.to_string())),
                        &SendOptions {
                            topic_id: msg.message_thread_id,
                            reply_to_message_id: Some(msg.message_id),
                        },
                    )
                    .await;
            }
        }
    }

    async fn handle_command(self: &Arc<Self>, msg: &TgMessage, raw: &str) {
        let mut parts = raw.trim().splitn(2, char::is_whitespace);
        let cmd = parts
            .next()
            .unwrap_or("")
            .split('@')
            .next()
            .unwrap_or("");
        let arg = parts.next().unwrap_or("").trim();
        let opts = SendOptions {
            topic_id: msg.message_thread_id,
            reply_to_message_id: Some(msg.message_id),
        };

        let reply_text = match cmd {
            "/start" | "/help" => {
                "<b>wechat2tg-rs (v6 Rust 重构版)</b>\n\n\
                 <b>微信与会话</b>\n\
                 • /login — 获取微信扫码二维码\n\
                 • /status — 查看微信 + Telegram Bot/User MTProto 状态\n\
                 • /contacts [关键词] — 查询联系人\n\
                 • /rooms [关键词] — 查询微信群\n\
                 • /bind &lt;wxid&gt; — 将当前聊天/话题绑定到指定微信会话\n\
                 • /unbind [delete] — 解绑当前会话（加 delete 同步退出/删除 TG 群）\n\
                 • /forwardothers &lt;on|off&gt; — 开关转发群内他人消息到微信\n\n\
                 <b>Telegram API (MTProto)</b>\n\
                 • /tglogin &lt;手机号&gt; — 登录 Telegram 个人账号（如 +86138...）\n\
                 • /tgcode &lt;验证码&gt; — 提交 Telegram 登录验证码\n\
                 • /tg2fa &lt;密码&gt; — 提交 Telegram 两步验证密码\n\
                 • /tglogout — 退出并清除 Telegram User 会话\n\
                 • /creategroup &lt;wxid&gt; — 自动创建独立 TG 群并绑定\n\
                 • /createforum [名称] — 创建公众号/话题 Forum 超级群"
                    .to_string()
            }
            "/login" => {
                if let Err(err) = self.start_qr_login(msg.chat.id).await {
                    format!("获取登录二维码失败：{}", escape_html(&err.to_string()))
                } else {
                    return;
                }
            }
            "/status" => {
                let wx = self.active_wxid().await.unwrap_or_else(|| "未登录".into());
                let bindings = self.store.list_bindings().await.map(|v| v.len()).unwrap_or(0);
                let bot_mtp_status = match &self.bot_mtproto {
                    Some(b) => match b.ensure_ready().await {
                        Ok(()) => "已连接（支持 2GB 大文件与撤回同步）".to_string(),
                        Err(_) => "未授权".to_string(),
                    },
                    None => "未启用（未配置 TG_API_ID / TG_API_HASH）".to_string(),
                };
                let user_mtp_status = match &self.user_mtproto {
                    Some(u) if u.is_authorized().await => u
                        .me_summary()
                        .await
                        .unwrap_or_else(|| "已登录".to_string()),
                    Some(_) => "未登录（使用 /tglogin +手机号 登录）".to_string(),
                    None => "未启用（未配置 TG_API_ID / TG_API_HASH）".to_string(),
                };
                format!(
                    "<b>运行状态</b>\n\
                     • 微信账号：<code>{}</code>\n\
                     • Bot MTProto：{}\n\
                     • User MTProto：{}\n\
                     • 已绑定会话：<b>{}</b>\n\
                     • 自动建群：{} | 富文本模式：{}",
                    escape_html(&wx),
                    escape_html(&bot_mtp_status),
                    escape_html(&user_mtp_status),
                    bindings,
                    if self.cfg.auto_create_group { "开启" } else { "关闭" },
                    if self.cfg.rich_messages_enabled { "开启" } else { "兼容" }
                )
            }
            "/tglogin" => match &self.user_mtproto {
                None => "未配置 TG_API_ID / TG_API_HASH，无法启用 Telegram User MTProto。".into(),
                Some(u) => {
                    if arg.is_empty() {
                        "用法：<code>/tglogin +8613800138000</code>".into()
                    } else {
                        match u.request_login_code(arg).await {
                            Ok(UserAuthStep::CodeSent { phone }) => format!(
                                "验证码已发送至 <code>{}</code>，请在 Telegram 客户端查收后执行：<code>/tgcode 验证码</code>",
                                escape_html(&phone)
                            ),
                            Ok(_) => "已登录。".into(),
                            Err(e) => format!("发送验证码失败：{}", escape_html(&e.to_string())),
                        }
                    }
                }
            },
            "/tgcode" => match &self.user_mtproto {
                None => "未配置 TG_API_ID / TG_API_HASH。".into(),
                Some(u) => {
                    if arg.is_empty() {
                        "用法：<code>/tgcode 12345</code>".into()
                    } else {
                        match u.submit_code(arg).await {
                            Ok(UserAuthStep::SignedIn {
                                user_id,
                                display_name,
                            }) => {
                                if self.cfg.auto_organize_folder {
                                    let um = u.clone();
                                    let bid = self.bot_id;
                                    let buname = self.bot_username.clone();
                                    tokio::spawn(async move {
                                        let _ = um.ensure_primary_folder(bid, buname.as_deref()).await;
                                    });
                                }
                                format!(
                                    "Telegram User MTProto 登录成功：<b>{}</b> (<code>{}</code>)",
                                    escape_html(&display_name),
                                    user_id
                                )
                            }
                            Ok(UserAuthStep::PasswordRequired { hint }) => format!(
                                "账号已开启两步验证{}，请执行：<code>/tg2fa 你的密码</code>",
                                hint.map(|h| format!("（提示：{}）", escape_html(&h)))
                                    .unwrap_or_default()
                            ),
                            Ok(_) => "请继续完成登录。".into(),
                            Err(e) => format!("验证码验证失败：{}", escape_html(&e.to_string())),
                        }
                    }
                }
            },
            "/tg2fa" => match &self.user_mtproto {
                None => "未配置 TG_API_ID / TG_API_HASH。".into(),
                Some(u) => {
                    if arg.is_empty() {
                        "用法：<code>/tg2fa 你的两步验证密码</code>".into()
                    } else {
                        match u.submit_2fa_password(arg).await {
                            Ok(UserAuthStep::SignedIn {
                                user_id,
                                display_name,
                            }) => {
                                if self.cfg.auto_organize_folder {
                                    let um = u.clone();
                                    let bid = self.bot_id;
                                    let buname = self.bot_username.clone();
                                    tokio::spawn(async move {
                                        let _ = um.ensure_primary_folder(bid, buname.as_deref()).await;
                                    });
                                }
                                format!(
                                    "Telegram User MTProto 登录成功：<b>{}</b> (<code>{}</code>)",
                                    escape_html(&display_name),
                                    user_id
                                )
                            }
                            Ok(_) => "验证完成。".into(),
                            Err(e) => format!("两步验证失败：{}", escape_html(&e.to_string())),
                        }
                    }
                }
            },
            "/tglogout" => match &self.user_mtproto {
                None => "未启用 Telegram User MTProto。".into(),
                Some(u) => match u.sign_out().await {
                    Ok(()) => "已退出并清除 Telegram User MTProto 会话。".into(),
                    Err(e) => format!("退出失败：{}", escape_html(&e.to_string())),
                },
            },
            "/creategroup" => match &self.user_mtproto {
                None => "未配置 TG_API_ID / TG_API_HASH，无法自动建群。".into(),
                Some(u) if !u.is_authorized().await => {
                    "请先使用 /tglogin 登录 Telegram 个人账号。".into()
                }
                Some(u) => {
                    if arg.is_empty() {
                        "用法：<code>/creategroup wxid_xxx</code> 或 <code>/creategroup 123@chatroom</code>".into()
                    } else {
                        let is_room = arg.ends_with("@chatroom");
                        let (title, avatar_url, _) = self.conversation_meta(arg, is_room).await;
                        match u
                            .create_bound_group(
                                &title,
                                self.cfg.tg_owner_id,
                                self.bot_id,
                                self.bot_username.as_deref(),
                            )
                            .await
                        {
                            Ok(chat_id) => {
                                let binding = Binding {
                                    wxid: arg.to_string(),
                                    tg_chat_id: chat_id,
                                    tg_topic_id: None,
                                    title: title.clone(),
                                    is_room,
                                    enabled: true,
                                    forward_others: false,
                                    avatar_hash: String::new(),
                                    updated_at: Utc::now().timestamp(),
                                };
                                let _ = self.store.upsert_binding(&binding).await;
                                if self.cfg.auto_organize_folder {
                                    let um = u.clone();
                                    tokio::spawn(async move {
                                        let _ = um.add_chat_to_folder(chat_id).await;
                                    });
                                }
                                if self.cfg.auto_sync_group_meta && !avatar_url.is_empty() {
                                    let um = u.clone();
                                    let wx = self.wx.clone();
                                    tokio::spawn(async move {
                                        if let Ok(bytes) = wx.download_url_bytes(&avatar_url).await {
                                            let _ = um.update_group_avatar(chat_id, bytes).await;
                                        }
                                    });
                                }
                                format!(
                                    "已创建独立 Telegram 群并绑定 <b>{}</b> (<code>{}</code> → <code>{}</code>)",
                                    escape_html(&title),
                                    escape_html(arg),
                                    chat_id
                                )
                            }
                            Err(e) => format!("创建群组失败：{}", escape_html(&e.to_string())),
                        }
                    }
                }
            },
            "/createforum" => match &self.user_mtproto {
                None => "未配置 TG_API_ID / TG_API_HASH。".into(),
                Some(u) if !u.is_authorized().await => {
                    "请先使用 /tglogin 登录 Telegram 个人账号。".into()
                }
                Some(u) => {
                    let title = if arg.is_empty() {
                        "WeChat Official Accounts"
                    } else {
                        arg
                    };
                    match u
                        .create_official_forum(title, self.bot_id, self.bot_username.as_deref())
                        .await
                    {
                        Ok(chat_id) => {
                            let _ = self
                                .store
                                .set_kv(OFFICIAL_FORUM_KV_KEY, &chat_id.to_string())
                                .await;
                            format!(
                                "已创建 Forum 超级群 <b>{}</b> (<code>{}</code>) 并授予机器人管理员权限。",
                                escape_html(title),
                                chat_id
                            )
                        }
                        Err(e) => format!("创建 Forum 失败：{}", escape_html(&e.to_string())),
                    }
                }
            },
            "/forwardothers" => {
                match self
                    .store
                    .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                    .await
                {
                    Ok(Some(mut b)) => {
                        let enable = match arg.to_ascii_lowercase().as_str() {
                            "on" | "1" | "true" => true,
                            "off" | "0" | "false" => false,
                            _ => {
                                let status = if b.forward_others { "开启" } else { "关闭" };
                                let _ = self
                                    .tg
                                    .send_message(
                                        msg.chat.id,
                                        &format!("当前群转发他人消息：<b>{status}</b>\n用法：<code>/forwardothers on</code> 或 <code>/forwardothers off</code>"),
                                        &opts,
                                    )
                                    .await;
                                return;
                            }
                        };
                        b.forward_others = enable;
                        b.updated_at = Utc::now().timestamp();
                        let _ = self.store.upsert_binding(&b).await;
                        format!(
                            "已{}转发本群他人消息到微信 <code>{}</code>",
                            if enable { "开启" } else { "关闭" },
                            escape_html(&b.wxid)
                        )
                    }
                    _ => "当前会话尚未绑定微信对象。".into(),
                }
            }
            "/contacts" => {
                let q = (!arg.is_empty()).then_some(arg);
                match self.store.list_contacts(q, 20).await {
                    Ok(list) if !list.is_empty() => {
                        let lines: Vec<String> = list
                            .iter()
                            .map(|c| {
                                format!(
                                    "• <b>{}</b>  <code>{}</code>",
                                    escape_html(c.display_name()),
                                    escape_html(&c.wxid)
                                )
                            })
                            .collect();
                        format!("<b>联系人（最多 20 条）</b>\n{}", lines.join("\n"))
                    }
                    _ => "未找到匹配的联系人。".into(),
                }
            }
            "/rooms" => {
                let q = (!arg.is_empty()).then_some(arg);
                match self.store.list_rooms(q, 20).await {
                    Ok(list) if !list.is_empty() => {
                        let lines: Vec<String> = list
                            .iter()
                            .map(|r| {
                                format!(
                                    "• <b>{}</b>  <code>{}</code>",
                                    escape_html(r.display_name()),
                                    escape_html(&r.chatroom_id)
                                )
                            })
                            .collect();
                        format!("<b>微信群（最多 20 条）</b>\n{}", lines.join("\n"))
                    }
                    _ => "未找到匹配的微信群。".into(),
                }
            }
            "/bind" => {
                if arg.is_empty() {
                    "用法：<code>/bind wxid_xxx</code> 或 <code>/bind 12345@chatroom</code>".into()
                } else {
                    let is_room = arg.ends_with("@chatroom");
                    let (title, _, _) = self.conversation_meta(arg, is_room).await;
                    let binding = Binding {
                        wxid: arg.to_string(),
                        tg_chat_id: msg.chat.id,
                        tg_topic_id: msg.message_thread_id,
                        title: title.clone(),
                        is_room,
                        enabled: true,
                        forward_others: false,
                        avatar_hash: String::new(),
                        updated_at: Utc::now().timestamp(),
                    };
                    match self.store.upsert_binding(&binding).await {
                        Ok(()) => format!(
                            "已将当前会话绑定到 <b>{}</b> (<code>{}</code>)",
                            escape_html(&title),
                            escape_html(arg)
                        ),
                        Err(e) => format!("绑定失败：{}", escape_html(&e.to_string())),
                    }
                }
            }
            "/unbind" => {
                match self
                    .store
                    .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                    .await
                {
                    Ok(Some(b)) => {
                        let _ = self.store.delete_binding(&b.wxid).await;
                        if arg.eq_ignore_ascii_case("delete")
                            && msg.message_thread_id.is_none()
                            && msg.chat.id < 0
                            && let Some(u) = &self.user_mtproto
                            && u.is_authorized().await
                        {
                            let _ = u.delete_or_quit_group(msg.chat.id).await;
                        }
                        format!("已解绑 <code>{}</code>", escape_html(&b.wxid))
                    }
                    _ => "当前会话尚未绑定任何微信对象。".into(),
                }
            }
            _ => return,
        };

        let _ = self.tg.send_message(msg.chat.id, &reply_text, &opts).await;
    }
}

fn synthetic_tg_message(message_id: i32, chat_id: i64) -> TgMessage {
    TgMessage {
        message_id: i64::from(message_id),
        message_thread_id: None,
        from: None,
        chat: telegram::TgChat {
            id: chat_id,
            kind: String::new(),
            title: None,
            is_forum: None,
        },
        date: Utc::now().timestamp(),
        text: None,
        caption: None,
        photo: None,
        voice: None,
        document: None,
        reply_to_message: None,
    }
}

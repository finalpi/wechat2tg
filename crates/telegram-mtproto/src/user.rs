use crate::MtprotoConfig;
use crate::bot::generate_random_i64;
use crate::events::{MtprotoEvent, MtprotoRole};
use crate::session::BridgeMtprotoSession;
use anyhow::{Context, Result, anyhow, bail};
use bridge_storage::BridgeStore;
use grammers_client::client::{LoginToken, PasswordToken};
use grammers_client::update::Update;
use grammers_client::{Client, SignInError};
use grammers_mtsender::{InvocationError, SenderPool, SenderPoolHandle, UpdatesConfiguration};
use grammers_session::Session;
use grammers_session::types::{PeerAuth, PeerId, PeerInfo, PeerKind, PeerRef};
use grammers_session::updates::UpdatesLike;
use grammers_tl_types as tl;
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, mpsc};
use tracing::{debug, info, warn};

const AUTH_RPC_TIMEOUT: Duration = Duration::from_secs(10);
const AUTH_REPROBE_TIMEOUT: Duration = Duration::from_secs(5);
const AUTH_REPROBE_COOLDOWN: Duration = Duration::from_secs(15);
const ARCHIVE_RPC_TIMEOUT: Duration = Duration::from_secs(12);

/// Snapshot of a Telegram group/channel dialog across Main (`folder_id = 0`) and Archived (`folder_id = 1`).
#[derive(Debug, Clone)]
pub struct DialogFolderSnapshot {
    pub chat_id: i64,
    pub archived: bool,
    pub pinned: bool,
    pub last_message_date: i64,
    pub title: String,
    /// True only for active (not deactivated/left/kicked/migrated) basic groups.
    pub is_active_basic_group: bool,
    /// Reported participant count from `Chat.participants_count` (when available).
    pub participants_count: Option<i32>,
}

/// Result of submitting a Telegram login code or 2FA password.
#[derive(Debug, Clone)]
pub enum UserAuthStep {
    CodeSent { phone: String },
    PasswordRequired { hint: Option<String> },
    SignedIn { user_id: i64, display_name: String },
}

enum PendingAuth {
    None,
    AwaitingCode(LoginToken),
    AwaitingPassword(PasswordToken),
}

struct MetadataCooldown {
    blocked_until: Option<Instant>,
}

#[derive(Clone, Copy)]
struct FolderCaps {
    chats: usize,
    folders: Option<usize>,
    expires: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ServiceNoticeKind {
    Title,
    Avatar,
}

/// User-authenticated MTProto client (replaces `UserMTProtoClient`,
/// `TelegramGroupOperateService`, `TelegramChatFolderService`, and `GramJsOfficialForumTelegram`).
#[derive(Clone)]
pub struct UserMtprotoClient {
    client: Client,
    pool_handle: SenderPoolHandle,
    session: Arc<BridgeMtprotoSession>,
    api_hash: String,
    expected_owner: Option<i64>,
    store: Arc<dyn BridgeStore>,
    pending_auth: Arc<Mutex<PendingAuth>>,
    updates_rx: Arc<Mutex<Option<mpsc::Receiver<UpdatesLike>>>>,
    event_tx: mpsc::Sender<MtprotoEvent>,
    self_user_id: Arc<Mutex<Option<i64>>>,
    authorized: Arc<AtomicBool>,
    auth_probe_needed: Arc<AtomicBool>,
    last_auth_probe: Arc<Mutex<Option<Instant>>>,
    metadata_cooldown: Arc<Mutex<MetadataCooldown>>,
    folder_lock: Arc<Mutex<()>>,
    folder_caps: Arc<Mutex<Option<FolderCaps>>>,
}

impl UserMtprotoClient {
    /// Connects the User MTProto SenderPool, restores any persisted session from `BridgeStore`,
    /// and if already authorized spawns the background update listener automatically.
    pub async fn connect(
        cfg: &MtprotoConfig,
        store: Arc<dyn BridgeStore>,
        event_tx: mpsc::Sender<MtprotoEvent>,
    ) -> Result<Self> {
        Self::connect_for(cfg, store, event_tx, None).await
    }
    pub async fn connect_for(
        cfg: &MtprotoConfig,
        store: Arc<dyn BridgeStore>,
        event_tx: mpsc::Sender<MtprotoEvent>,
        expected_owner: Option<i64>,
    ) -> Result<Self> {
        let owner_store = store.clone();
        let (session, _imported) = BridgeMtprotoSession::load_or_import_legacy(
            "user",
            store,
            cfg.legacy_user_session_dir.as_deref(),
            cfg.legacy_user_string_session.as_deref(),
        )
        .await?;
        let session = Arc::new(session);
        let pool = SenderPool::with_configuration(
            Arc::clone(&session),
            cfg.api_id,
            cfg.connection_params("user"),
        );
        let pool_handle = pool.handle.thin.clone();
        let client = Client::new(pool.handle);
        let runner = pool.runner;
        let updates_rx = pool.updates;

        tokio::spawn(async move {
            runner.run().await;
            warn!("User MTProto SenderPoolRunner exited");
        });

        let this = Self {
            client,
            pool_handle,
            session,
            api_hash: cfg.api_hash.clone(),
            expected_owner,
            store: owner_store,
            pending_auth: Arc::new(Mutex::new(PendingAuth::None)),
            updates_rx: Arc::new(Mutex::new(Some(updates_rx))),
            event_tx,
            self_user_id: Arc::new(Mutex::new(None)),
            authorized: Arc::new(AtomicBool::new(false)),
            auth_probe_needed: Arc::new(AtomicBool::new(false)),
            last_auth_probe: Arc::new(Mutex::new(None)),
            metadata_cooldown: Arc::new(Mutex::new(MetadataCooldown {
                blocked_until: None,
            })),
            folder_lock: Arc::new(Mutex::new(())),
            folder_caps: Arc::new(Mutex::new(None)),
        };

        match tokio::time::timeout(AUTH_RPC_TIMEOUT, this.client.is_authorized()).await {
            Ok(Ok(true)) => {
                this.authorized.store(true, Ordering::Release);
                if let Ok(Ok(me)) =
                    tokio::time::timeout(AUTH_RPC_TIMEOUT, this.client.get_me()).await
                {
                    let uid = me.id().bare_id().unwrap_or(0);
                    *this.self_user_id.lock().await = Some(uid);
                    info!(user_id = uid, "User MTProto session restored");
                }
                this.spawn_update_listener().await;
                let warm_clone = this.clone();
                tokio::spawn(async move {
                    if let Err(err) = warm_clone.warm_dialog_cache(200).await {
                        debug!(%err, "dialog peer cache warm-up finished with warning");
                    }
                });
            }
            Ok(Ok(false)) => {
                info!("User MTProto connected (not logged in yet; use /tglogin <phone>)");
            }
            Ok(Err(err)) => {
                this.auth_probe_needed.store(true, Ordering::Release);
                warn!(%err, "failed to check initial User MTProto auth status");
            }
            Err(_) => {
                this.auth_probe_needed.store(true, Ordering::Release);
                this.disconnect_all_dcs();
                warn!("initial User MTProto auth status check timed out; will re-probe lazily");
            }
        }

        Ok(this)
    }

    pub fn disconnect_all_dcs(&self) {
        for dc in 1..=5 {
            let _ = self.pool_handle.disconnect_from_dc(dc);
        }
    }

    pub async fn has_server_authorization(&self) -> Result<bool> {
        match tokio::time::timeout(AUTH_RPC_TIMEOUT, self.client.is_authorized()).await {
            Ok(Ok(auth)) => {
                self.authorized.store(auth, Ordering::Release);
                self.auth_probe_needed.store(false, Ordering::Release);
                Ok(auth)
            }
            Ok(Err(err)) => Err(err.into()),
            Err(_) => {
                self.disconnect_all_dcs();
                bail!("User MTProto authorization check timed out");
            }
        }
    }

    pub async fn is_authorized(&self) -> bool {
        if !self.authorized.load(Ordering::Acquire) {
            if !self.auth_probe_needed.load(Ordering::Acquire) {
                return false;
            }
            {
                let mut last = self.last_auth_probe.lock().await;
                if last.is_some_and(|t| t.elapsed() < AUTH_REPROBE_COOLDOWN) {
                    return false;
                }
                *last = Some(Instant::now());
            }
            match tokio::time::timeout(AUTH_REPROBE_TIMEOUT, self.client.is_authorized()).await {
                Ok(Ok(true)) => {
                    self.authorized.store(true, Ordering::Release);
                    self.auth_probe_needed.store(false, Ordering::Release);
                    let _ = self.self_user_id().await;
                    self.spawn_update_listener().await;
                }
                Ok(Ok(false)) => {
                    self.auth_probe_needed.store(false, Ordering::Release);
                    return false;
                }
                Ok(Err(err)) => {
                    debug!(%err, "lazy User MTProto auth re-probe failed");
                    return false;
                }
                Err(_) => {
                    self.disconnect_all_dcs();
                    warn!("lazy User MTProto auth re-probe timed out; disconnected stale DCs");
                    return false;
                }
            }
        }
        match self.expected_owner {
            Some(owner) => self.self_user_id().await == Some(owner),
            None => true,
        }
    }

    pub fn session_peer_count(&self) -> usize {
        self.session.peer_count()
    }

    /// Returns whether the logged-in Telegram owner account has Telegram Premium (`Some(bool)`).
    pub async fn is_self_premium(&self) -> Option<bool> {
        let me = match tokio::time::timeout(AUTH_RPC_TIMEOUT, self.client.get_me()).await {
            Ok(Ok(me)) => me,
            Ok(Err(_)) => return None,
            Err(_) => {
                self.disconnect_all_dcs();
                return None;
            }
        };
        let tl::enums::User::User(raw) = &me.raw else {
            return None;
        };
        Some(raw.premium)
    }

    pub async fn self_user_id(&self) -> Option<i64> {
        if let Some(id) = *self.self_user_id.lock().await {
            return Some(id);
        }
        match tokio::time::timeout(AUTH_RPC_TIMEOUT, self.client.get_me()).await {
            Ok(Ok(me)) => {
                let id = me.id().bare_id();
                *self.self_user_id.lock().await = id;
                id
            }
            Ok(Err(_)) => None,
            Err(_) => {
                self.disconnect_all_dcs();
                warn!("User MTProto get_me timed out; disconnected stale DCs");
                None
            }
        }
    }

    pub async fn me_summary(&self) -> Option<String> {
        let me = match tokio::time::timeout(AUTH_RPC_TIMEOUT, self.client.get_me()).await {
            Ok(Ok(me)) => me,
            Ok(Err(_)) => return None,
            Err(_) => {
                self.disconnect_all_dcs();
                return None;
            }
        };
        let uid = me.id().bare_id().unwrap_or(0);
        let name = me.full_name();
        if let Some(u) = me.username() {
            Some(format!("{name} (@{u}, id={uid})"))
        } else {
            Some(format!("{name} (id={uid})"))
        }
    }

    /// Step 1 of interactive Telegram User login: requests a verification code via Telegram/SMS.
    pub async fn request_login_code(&self, phone: &str) -> Result<UserAuthStep> {
        let normalized = phone.trim().to_string();
        if normalized.is_empty() {
            if crate::is_default_language_en() {
                bail!("Phone number cannot be empty, e.g. /tglogin +8613800138000");
            }
            bail!("手机号不能为空，例如 /tglogin +8613800138000");
        }
        let token = self
            .client
            .request_login_code(&normalized, &self.api_hash)
            .await
            .map_err(|e| anyhow!("request_login_code failed: {e}"))?;
        *self.pending_auth.lock().await = PendingAuth::AwaitingCode(token);
        Ok(UserAuthStep::CodeSent { phone: normalized })
    }

    /// Step 2: submits the verification code received via Telegram or SMS.
    pub async fn submit_code(&self, code: &str) -> Result<UserAuthStep> {
        let token = {
            let mut guard = self.pending_auth.lock().await;
            match std::mem::replace(&mut *guard, PendingAuth::None) {
                PendingAuth::AwaitingCode(t) => t,
                other => {
                    *guard = other;
                    if crate::is_default_language_en() {
                        bail!("Please run /tglogin <phone> first to request a verification code");
                    }
                    bail!("请先执行 /tglogin <手机号> 获取验证码");
                }
            }
        };

        match self.client.sign_in(&token, code.trim()).await {
            Ok(user) => {
                let uid = user.id().bare_id().unwrap_or(0);
                if self.expected_owner.is_some_and(|owner| owner != uid) {
                    self.sign_out().await?;
                    if crate::is_default_language_en() {
                        bail!("Signed-in Telegram account does not match the bot owner; aborted");
                    }
                    bail!("登录的 Telegram 账号与机器人主人不一致，已中止");
                }
                self.store.set_kv("tg-user-signed-out", "0").await?;
                self.session.save_now().await?;
                *self.self_user_id.lock().await = Some(uid);
                self.authorized.store(true, Ordering::Release);
                self.auth_probe_needed.store(false, Ordering::Release);
                self.spawn_update_listener().await;
                let warm = self.clone();
                tokio::spawn(async move {
                    let _ = warm.warm_dialog_cache(200).await;
                });
                Ok(UserAuthStep::SignedIn {
                    user_id: uid,
                    display_name: user.full_name(),
                })
            }
            Err(SignInError::PasswordRequired(pw_token)) => {
                let hint = pw_token.hint().map(ToString::to_string);
                *self.pending_auth.lock().await = PendingAuth::AwaitingPassword(pw_token);
                Ok(UserAuthStep::PasswordRequired { hint })
            }
            Err(SignInError::InvalidCode) => {
                *self.pending_auth.lock().await = PendingAuth::AwaitingCode(token);
                if crate::is_default_language_en() {
                    bail!("Verification code is invalid or expired. Please enter /tgcode <code> again")
                }
                bail!("验证码无效或已过期，请重新输入 /tgcode <验证码>")
            }
            Err(SignInError::SignUpRequired) => {
                if crate::is_default_language_en() {
                    bail!("This phone number is not registered on Telegram")
                }
                bail!("该手机号尚未注册 Telegram 账号")
            }
            Err(err) => {
                if crate::is_default_language_en() {
                    bail!("Telegram sign-in failed: {err}")
                }
                bail!("Telegram 登录失败: {err}")
            }
        }
    }

    /// Step 3 (only if 2FA enabled): submits the Telegram cloud password.
    pub async fn submit_2fa_password(&self, password: &str) -> Result<UserAuthStep> {
        let pw_token = {
            let mut guard = self.pending_auth.lock().await;
            match std::mem::replace(&mut *guard, PendingAuth::None) {
                PendingAuth::AwaitingPassword(t) => t,
                other => {
                    *guard = other;
                    if crate::is_default_language_en() {
                        bail!("No 2FA password required right now. Please run /tglogin and /tgcode first");
                    }
                    bail!("当前无需输入 2FA 密码，请先执行 /tglogin 与 /tgcode");
                }
            }
        };

        match self
            .client
            .check_password(pw_token, password.as_bytes())
            .await
        {
            Ok(user) => {
                let uid = user.id().bare_id().unwrap_or(0);
                if self.expected_owner.is_some_and(|owner| owner != uid) {
                    self.sign_out().await?;
                    if crate::is_default_language_en() {
                        bail!("Signed-in Telegram account does not match the bot owner; aborted");
                    }
                    bail!("登录的 Telegram 账号与机器人主人不一致，已中止");
                }
                self.store.set_kv("tg-user-signed-out", "0").await?;
                self.session.save_now().await?;
                *self.self_user_id.lock().await = Some(uid);
                self.authorized.store(true, Ordering::Release);
                self.auth_probe_needed.store(false, Ordering::Release);
                self.spawn_update_listener().await;
                let warm = self.clone();
                tokio::spawn(async move {
                    let _ = warm.warm_dialog_cache(200).await;
                });
                Ok(UserAuthStep::SignedIn {
                    user_id: uid,
                    display_name: user.full_name(),
                })
            }
            Err(SignInError::InvalidPassword(retry_token)) => {
                *self.pending_auth.lock().await = PendingAuth::AwaitingPassword(retry_token);
                if crate::is_default_language_en() {
                    bail!("Incorrect 2FA password. Please enter /tg2fa <password> again")
                }
                bail!("2FA 密码错误，请重新输入 /tg2fa <密码>")
            }
            Err(err) => {
                if crate::is_default_language_en() {
                    bail!("2FA verification failed: {err}")
                }
                bail!("2FA 验证失败: {err}")
            }
        }
    }

    /// Returns the current interactive auth step (`"idle" | "awaiting_code" | "awaiting_password"`)
    /// and optional 2FA password hint.
    pub async fn pending_auth_info(&self) -> (&'static str, Option<String>) {
        let guard = self.pending_auth.lock().await;
        match &*guard {
            PendingAuth::None => ("idle", None),
            PendingAuth::AwaitingCode(_) => ("awaiting_code", None),
            PendingAuth::AwaitingPassword(t) => ("awaiting_password", t.hint().map(ToString::to_string)),
        }
    }

    /// Cancels any in-progress interactive login attempt.
    pub async fn cancel_pending_auth(&self) {
        *self.pending_auth.lock().await = PendingAuth::None;
    }

    /// Signs out and clears the persisted User MTProto session.
    pub async fn sign_out(&self) -> Result<()> {
        self.store.set_kv("tg-user-signed-out", "1").await?;
        let _ = tokio::time::timeout(AUTH_RPC_TIMEOUT, self.client.sign_out()).await;
        self.authorized.store(false, Ordering::Release);
        self.auth_probe_needed.store(false, Ordering::Release);
        *self.self_user_id.lock().await = None;
        *self.pending_auth.lock().await = PendingAuth::None;
        self.session.clear().await?;
        Ok(())
    }

    /// Walks recent dialogs to warm `BridgeMtprotoSession`'s peer access-hash cache.
    pub async fn warm_dialog_cache(&self, limit: usize) -> Result<usize> {
        let mut dialogs = self.client.iter_dialogs();
        let mut count = 0usize;
        while count < limit {
            match dialogs.next().await {
                Ok(Some(_)) => count += 1,
                Ok(None) => break,
                Err(err) => {
                    warn!(%err, count, "iter_dialogs interrupted");
                    break;
                }
            }
        }
        self.session.save_now().await?;
        debug!(count, "warmed User MTProto dialog peer cache");
        Ok(count)
    }

    async fn spawn_update_listener(&self) {
        let rx_opt = self.updates_rx.lock().await.take();
        let Some(updates_rx) = rx_opt else {
            return;
        };
        let stream_client = self.client.clone();
        let event_tx = self.event_tx.clone();
        let self_uid = self.self_user_id.clone();

        tokio::spawn(async move {
            let mut stream = match stream_client
                .stream_updates(updates_rx, UpdatesConfiguration { catch_up: false })
                .await
            {
                Ok(s) => s,
                Err(err) => {
                    warn!(%err, "failed to start User MTProto update stream");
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
                                    source: MtprotoRole::User,
                                    chat_id,
                                    message_ids: ids,
                                })
                                .await;
                        }
                    }
                    Ok(Update::NewMessage(msg)) => {
                        let chat_id = match msg.peer_id().bot_api_dialog_id() {
                            Some(id) if id < 0 => id,
                            _ => continue,
                        };
                        let sender_peer = msg.sender();
                        let sender_uid = match sender_peer.as_ref().and_then(|p| p.id().bare_id()) {
                            Some(id) => id,
                            None => continue,
                        };
                        let mine = *self_uid.lock().await;
                        if Some(sender_uid) == mine {
                            continue;
                        }
                        let sender_name = sender_peer
                            .as_ref()
                            .and_then(|p| {
                                p.name()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .or_else(|| p.username().map(str::trim).filter(|s| !s.is_empty()))
                            })
                            .map(ToString::to_string);
                        let location = extract_geo_location(&msg.raw);
                        let has_media = msg.media().is_some() && location.is_none();
                        let raw_text = msg.text().to_string();
                        let trimmed_text = raw_text.trim();
                        if trimmed_text.is_empty() && location.is_none() && !has_media {
                            continue;
                        }
                        if trimmed_text.starts_with('/') && location.is_none() && !has_media {
                            continue;
                        }
                        let custom_spans = extract_custom_emoji_spans(&msg.raw);
                        let topic_id = extract_topic_id(&msg.raw);
                        let _ = event_tx
                            .send(MtprotoEvent::OtherUserGroupMessage {
                                chat_id,
                                topic_id,
                                message_id: msg.id(),
                                sender_user_id: sender_uid,
                                sender_name,
                                text: raw_text,
                                custom_spans,
                                location,
                                has_media,
                            })
                            .await;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        warn!(%err, "User MTProto update stream error");
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                }
            }
        });
    }

    /// Downloads binary media from a group message via User MTProto (used by `forward_others`
    /// when Telegram Bot privacy mode hides non-owner group media from Bot API).
    pub async fn download_group_message_media(
        &self,
        chat_id: i64,
        message_id: i32,
        max_bytes: usize,
    ) -> Result<crate::events::DownloadedGroupMedia> {
        let peer = self.resolve_peer_ref(chat_id).await?;
        let msgs = self
            .client
            .get_messages_by_id(peer, &[message_id])
            .await
            .map_err(|e| anyhow!("User MTProto get_messages_by_id failed: {e}"))?;
        let msg = msgs
            .into_iter()
            .flatten()
            .next()
            .with_context(|| format!("User MTProto message {chat_id}/{message_id} not found"))?;
        let (kind, file_name, mime_type, duration_sec) = match &msg.raw {
            tl::enums::Message::Message(raw) => match raw.media.as_ref() {
                Some(tl::enums::MessageMedia::Photo(p)) if p.ttl_seconds.is_none() => (
                    "photo".to_string(),
                    "photo.jpg".to_string(),
                    "image/jpeg".to_string(),
                    0u32,
                ),
                Some(tl::enums::MessageMedia::Document(d)) if d.ttl_seconds.is_none() => {
                    let mut mime = String::new();
                    let mut fname = String::new();
                    let mut is_sticker = false;
                    let mut is_voice = false;
                    let mut is_video = false;
                    let mut is_anim = false;
                    let mut dur = 0u32;
                    if let Some(tl::enums::Document::Document(doc)) = &d.document {
                        mime = doc.mime_type.clone();
                        for attr in &doc.attributes {
                            match attr {
                                tl::enums::DocumentAttribute::Filename(f) => {
                                    fname = f.file_name.clone();
                                }
                                tl::enums::DocumentAttribute::Sticker(_) => is_sticker = true,
                                tl::enums::DocumentAttribute::Animated => is_anim = true,
                                tl::enums::DocumentAttribute::Audio(a) => {
                                    if a.voice {
                                        is_voice = true;
                                    }
                                    dur = a.duration.max(0) as u32;
                                }
                                tl::enums::DocumentAttribute::Video(v) => {
                                    is_video = true;
                                    dur = v.duration.max(0.0).round() as u32;
                                }
                                _ => {}
                            }
                        }
                    }
                    let kind = if is_sticker || mime == "image/webp" {
                        "sticker"
                    } else if is_voice {
                        "voice"
                    } else if is_anim || mime == "image/gif" {
                        "animation"
                    } else if is_video || mime.starts_with("video/") {
                        "video"
                    } else if mime.starts_with("image/") {
                        "photo"
                    } else {
                        "document"
                    };
                    if fname.is_empty() {
                        fname = match kind {
                            "sticker" => match mime.as_str() {
                                "video/webm" => "sticker.webm".into(),
                                "application/x-tgsticker" => "sticker.tgs".into(),
                                _ => "sticker.webp".into(),
                            },
                            "voice" => "voice.ogg".into(),
                            "video" => "video.mp4".into(),
                            "animation" => {
                                if mime == "image/gif" {
                                    "anim.gif".into()
                                } else {
                                    "anim.mp4".into()
                                }
                            }
                            "photo" => {
                                if mime == "image/png" {
                                    "image.png".into()
                                } else {
                                    "image.jpg".into()
                                }
                            }
                            _ => "file.bin".into(),
                        };
                    }
                    (kind.to_string(), fname, mime, dur)
                }
                _ => bail!("User MTProto message has unsupported or TTL media"),
            },
            _ => bail!("User MTProto message has no media"),
        };
        let media = msg
            .media()
            .with_context(|| format!("User MTProto message {chat_id}/{message_id} has no media"))?;
        let mut bytes = Vec::new();
        let mut iter = self.client.iter_download(&media);
        while let Some(chunk) = iter
            .next()
            .await
            .map_err(|e| anyhow!("User MTProto download failed: {e}"))?
        {
            if bytes.len().saturating_add(chunk.len()) > max_bytes {
                bail!("User MTProto media exceeds size limit");
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(crate::events::DownloadedGroupMedia {
            kind,
            file_name,
            mime_type,
            duration_sec,
            bytes,
        })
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
        if peer_id.kind() == PeerKind::Chat {
            return Ok(peer_id.to_ambient_ref());
        }
        // Populate cache from dialogs (main + archived) if missing access_hash after restart.
        let _ = self.warm_dialog_cache(300).await;
        if let Some(peer_ref) = self
            .session
            .peer_ref(peer_id)
            .await
            .map_err(|e| anyhow!("{e}"))?
        {
            return Ok(peer_ref);
        }
        let _ = self.list_dialogs_in_folder(1).await;
        if let Some(peer_ref) = self
            .session
            .peer_ref(peer_id)
            .await
            .map_err(|e| anyhow!("{e}"))?
        {
            return Ok(peer_ref);
        }
        Ok(peer_id.to_ambient_ref())
    }

    async fn resolve_input_user(
        &self,
        user_id: i64,
        username: Option<&str>,
    ) -> Result<tl::enums::InputUser> {
        if let Some(uname) = username.filter(|u| !u.trim().is_empty())
            && let Ok(Some(peer)) = self
                .client
                .resolve_username(uname.trim().trim_start_matches('@'))
                .await
            && let Some(peer_ref) = peer.to_ref().await.ok().flatten()
            && peer_ref.id.kind() == PeerKind::User
        {
            return Ok(tl::enums::InputUser::User(tl::types::InputUser {
                user_id: peer_ref.id.bare_id_unchecked(),
                access_hash: peer_ref.auth.hash(),
            }));
        }

        let peer_ref = self.resolve_peer_ref(user_id).await?;
        if peer_ref.id.kind() != PeerKind::User {
            bail!("Telegram peer {user_id} is not a User");
        }
        Ok(tl::enums::InputUser::User(tl::types::InputUser {
            user_id: peer_ref.id.bare_id_unchecked(),
            access_hash: peer_ref.auth.hash(),
        }))
    }

    async fn resolve_input_channel(&self, chat_id: i64) -> Result<tl::enums::InputChannel> {
        let peer_ref = self.resolve_peer_ref(chat_id).await?;
        if peer_ref.id.kind() != PeerKind::Channel {
            bail!("chat {chat_id} is not a Telegram supergroup/channel");
        }
        Ok(tl::enums::InputChannel::Channel(tl::types::InputChannel {
            channel_id: peer_ref.id.bare_id_unchecked(),
            access_hash: peer_ref.auth.hash(),
        }))
    }

    // -------------------------------------------------------------------------
    // Dedicated Group Operations (parity with TelegramGroupOperateService.ts)
    // -------------------------------------------------------------------------

    /// Creates a new dedicated Telegram group (`messages.createChat`) with the Owner + Bot,
    /// promotes the Bot to group admin, and returns the Bot API dialog ID (`-chat_id`).
    pub async fn create_bound_group(
        &self,
        title: &str,
        owner_id: i64,
        bot_id: i64,
        bot_username: Option<&str>,
    ) -> Result<i64> {
        let safe_title = if title.trim().is_empty() {
            if crate::is_default_language_en() {
                "Untitled".to_string()
            } else {
                "未命名".to_string()
            }
        } else {
            title.trim().chars().take(128).collect()
        };

        let bot_input = self.resolve_input_user(bot_id, bot_username).await?;
        let mut users = vec![bot_input.clone()];
        if let Some(my_id) = self.self_user_id().await
            && owner_id > 0
            && owner_id != my_id
            && let Ok(owner_input) = self.resolve_input_user(owner_id, None).await
        {
            users.push(owner_input);
        }

        let tl::enums::messages::InvitedUsers::Users(invited) = self
            .client
            .invoke(&tl::functions::messages::CreateChat {
                users,
                title: safe_title.clone(),
                ttl_period: None,
            })
            .await
            .map_err(|e| anyhow!("messages.createChat failed: {e}"))?;

        let raw_chat_id = extract_created_chat_id(&invited.updates)
            .ok_or_else(|| anyhow!("messages.createChat returned no chat id"))?;

        // Promote bot to admin so it can receive all messages and manage the group.
        if let Err(err) = self
            .client
            .invoke(&tl::functions::messages::EditChatAdmin {
                chat_id: raw_chat_id,
                user_id: bot_input,
                is_admin: true,
            })
            .await
        {
            warn!(raw_chat_id, %err, "EditChatAdmin for bot failed (group still usable)");
        }

        let bot_api_chat_id = -raw_chat_id;
        info!(chat_id = bot_api_chat_id, title = %safe_title, "created dedicated Telegram bound group");
        Ok(bot_api_chat_id)
    }

    /// Updates a bound group's title (supports both basic Chat and supergroup Channel),
    /// honoring FloodWait cooldowns without blocking message forwarding.
    pub async fn update_group_title(&self, chat_id: i64, title: &str) -> Result<Vec<i32>> {
        if self.in_metadata_cooldown().await {
            return Ok(Vec::new());
        }
        let safe_title: String = title.trim().chars().take(128).collect();
        if safe_title.is_empty() {
            return Ok(Vec::new());
        }

        let peer_id = PeerId::from_bot_api_dialog_id(chat_id)
            .with_context(|| format!("invalid chat_id {chat_id}"))?;

        let result = match peer_id.kind() {
            PeerKind::Chat => {
                self.client
                    .invoke(&tl::functions::messages::EditChatTitle {
                        chat_id: peer_id.bare_id_unchecked(),
                        title: safe_title,
                    })
                    .await
            }
            PeerKind::Channel => {
                let channel = self.resolve_input_channel(chat_id).await?;
                self.client
                    .invoke(&tl::functions::channels::EditTitle {
                        channel,
                        title: safe_title,
                    })
                    .await
            }
            PeerKind::User => return Ok(Vec::new()),
        };

        match result {
            Ok(updates) => Ok(extract_service_notice_ids(
                &updates,
                chat_id,
                ServiceNoticeKind::Title,
            )),
            Err(err) => {
                if err.to_string().contains("CHAT_NOT_MODIFIED") {
                    return Ok(Vec::new());
                }
                self.record_flood_wait(&err).await;
                Err(anyhow!("update_group_title failed: {err}"))
            }
        }
    }

    /// Uploads and updates a bound group's avatar photo (supports both Chat and Channel).
    pub async fn update_group_avatar(&self, chat_id: i64, png_bytes: Vec<u8>) -> Result<Vec<i32>> {
        if self.in_metadata_cooldown().await || png_bytes.is_empty() {
            return Ok(Vec::new());
        }
        let peer_id = PeerId::from_bot_api_dialog_id(chat_id)
            .with_context(|| format!("invalid chat_id {chat_id}"))?;

        let size = png_bytes.len();
        let mut cursor = Cursor::new(png_bytes);
        let uploaded = self
            .client
            .upload_stream(&mut cursor, size, "avatar.jpg".to_string())
            .await
            .map_err(|e| anyhow!("avatar upload_stream failed: {e}"))?;

        let photo =
            tl::enums::InputChatPhoto::InputChatUploadedPhoto(tl::types::InputChatUploadedPhoto {
                file: Some(uploaded.raw),
                video: None,
                video_start_ts: None,
                video_emoji_markup: None,
            });

        let result = match peer_id.kind() {
            PeerKind::Chat => {
                self.client
                    .invoke(&tl::functions::messages::EditChatPhoto {
                        chat_id: peer_id.bare_id_unchecked(),
                        photo,
                    })
                    .await
            }
            PeerKind::Channel => {
                let channel = self.resolve_input_channel(chat_id).await?;
                self.client
                    .invoke(&tl::functions::channels::EditPhoto { channel, photo })
                    .await
            }
            PeerKind::User => return Ok(Vec::new()),
        };

        match result {
            Ok(updates) => {
                debug!(chat_id, bytes = size, "updated Telegram group avatar");
                Ok(extract_service_notice_ids(
                    &updates,
                    chat_id,
                    ServiceNoticeKind::Avatar,
                ))
            }
            Err(err) => {
                self.record_flood_wait(&err).await;
                warn!(chat_id, %err, "update_group_avatar failed");
                Err(anyhow!("update_group_avatar failed: {err}"))
            }
        }
    }

    /// Deletes or leaves a bound Telegram group on unbind.
    pub async fn delete_or_quit_group(&self, chat_id: i64) -> Result<()> {
        let peer_id = PeerId::from_bot_api_dialog_id(chat_id)
            .with_context(|| format!("invalid chat_id {chat_id}"))?;
        match peer_id.kind() {
            PeerKind::Chat => {
                self.client
                    .invoke(&tl::functions::messages::DeleteChat {
                        chat_id: peer_id.bare_id_unchecked(),
                    })
                    .await
                    .map_err(|e| anyhow!("messages.deleteChat failed: {e}"))?;
            }
            PeerKind::Channel => {
                let channel = self.resolve_input_channel(chat_id).await?;
                self.client
                    .invoke(&tl::functions::channels::LeaveChannel { channel })
                    .await
                    .map_err(|e| anyhow!("channels.leaveChannel failed: {e}"))?;
            }
            PeerKind::User => {}
        }
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Chat Folder Organizer (`WeChat`, `WeChat 2`, ...)
    // Parity with TelegramChatFolderService.ts
    // -------------------------------------------------------------------------

    /// Ensures the primary `WeChat` chat folder exists and pins the bridge bot inside it.
    pub async fn ensure_primary_folder(
        &self,
        bot_id: i64,
        bot_username: Option<&str>,
    ) -> Result<()> {
        let _guard = self.folder_lock.lock().await;
        let peer = if let Some(u) = bot_username.filter(|s| !s.trim().is_empty())
            && let Ok(Some(p)) = self
                .client
                .resolve_username(u.trim().trim_start_matches('@'))
                .await
            && let Some(r) = p.to_ref().await.ok().flatten()
        {
            r.into()
        } else {
            self.resolve_peer_ref(bot_id).await?.into()
        };
        self.place_peer_in_wechat_folder(peer, true).await
    }

    /// Best-effort places a bound Telegram group into `WeChat` / `WeChat 2` / ... folder.
    pub async fn add_chat_to_folder(&self, chat_id: i64) -> Result<()> {
        let _guard = self.folder_lock.lock().await;
        let peer: tl::enums::InputPeer = self.resolve_peer_ref(chat_id).await?.into();
        self.place_peer_in_wechat_folder(peer, false).await
    }

    async fn get_folder_caps(&self) -> FolderCaps {
        {
            let guard = self.folder_caps.lock().await;
            if let Some(caps) = *guard
                && caps.expires > Instant::now()
            {
                return caps;
            }
        }
        let mut chats = 100usize;
        let mut folders: Option<usize> = None;
        if let Ok(tl::enums::help::AppConfig::Config(cfg)) = self
            .client
            .invoke(&tl::functions::help::GetAppConfig { hash: 0 })
            .await
            && let tl::enums::Jsonvalue::JsonObject(obj) = cfg.config
        {
            let suffix = if self.is_self_premium().await == Some(true) {
                "premium"
            } else {
                "default"
            };
            let chats_key = format!("dialog_filters_chats_limit_{suffix}");
            let folders_key = format!("dialog_filters_limit_{suffix}");
            for tl::enums::JsonobjectValue::JsonObjectValue(kv) in obj.value {
                if let tl::enums::Jsonvalue::JsonNumber(n) = kv.value
                    && n.value.is_finite()
                    && n.value >= 0.0
                {
                    let v = n.value as usize;
                    if kv.key == chats_key && v >= 1 {
                        chats = v;
                    } else if kv.key == folders_key {
                        folders = Some(v);
                    }
                }
            }
        }
        let caps = FolderCaps {
            chats,
            folders,
            expires: Instant::now() + Duration::from_secs(5 * 60),
        };
        *self.folder_caps.lock().await = Some(caps);
        caps
    }

    async fn place_peer_in_wechat_folder(
        &self,
        peer: tl::enums::InputPeer,
        primary: bool,
    ) -> Result<()> {
        let tl::enums::messages::DialogFilters::Filters(resp) = self
            .client
            .invoke(&tl::functions::messages::GetDialogFilters {})
            .await
            .map_err(|e| anyhow!("GetDialogFilters failed: {e}"))?;

        let peer_key = input_peer_key(&peer);
        let mut managed: Vec<tl::types::DialogFilter> = Vec::new();
        let mut used_ids: HashSet<i32> = HashSet::new();
        let mut used_titles: HashSet<String> = HashSet::new();
        let mut custom_count = 0usize;

        let mut has_primary_wechat_chatlist = false;
        for f in resp.filters {
            match f {
                tl::enums::DialogFilter::Filter(df) => {
                    custom_count += 1;
                    let title = dialog_filter_title(&df.title);
                    used_ids.insert(df.id);
                    used_titles.insert(title.clone());
                    if wechat_folder_ordinal(&title).is_some() {
                        managed.push(df);
                    }
                }
                tl::enums::DialogFilter::Chatlist(cl) => {
                    custom_count += 1;
                    let title = dialog_filter_title(&cl.title);
                    used_ids.insert(cl.id);
                    used_titles.insert(title.clone());
                    if title == "WeChat" {
                        has_primary_wechat_chatlist = true;
                    }
                    if wechat_folder_ordinal(&title).is_some()
                        && cl
                            .include_peers
                            .iter()
                            .chain(cl.pinned_peers.iter())
                            .any(|p| input_peer_key(p) == peer_key)
                    {
                        return Ok(());
                    }
                }
                tl::enums::DialogFilter::Default => {}
            }
        }

        managed.sort_by_key(|f| wechat_folder_ordinal(&dialog_filter_title(&f.title)).unwrap_or(0));

        // Do not alter an existing primary "WeChat" managed folder during startup bootstrap;
        // if a shareable Chatlist owns "WeChat", create "WeChat 2" unless already in a managed folder
        // (`v6:TelegramChatFolderService.ts:107-113, 139-148`).
        if primary {
            let already_in_managed = managed.iter().any(|f| {
                f.include_peers
                    .iter()
                    .chain(f.pinned_peers.iter())
                    .any(|p| input_peer_key(p) == peer_key)
            });
            if already_in_managed
                || managed
                    .iter()
                    .any(|f| dialog_filter_title(&f.title) == "WeChat")
            {
                return Ok(());
            }
            if has_primary_wechat_chatlist && !managed.is_empty() {
                return Ok(());
            }
        }

        // Respect explicit user exclusion.
        if managed.iter().any(|f| {
            f.exclude_peers
                .iter()
                .any(|p| input_peer_key(p) == peer_key)
        }) {
            return Ok(());
        }

        // Already present in one of the WeChat folders.
        if managed.iter().any(|f| {
            f.include_peers
                .iter()
                .chain(f.pinned_peers.iter())
                .any(|p| input_peer_key(p) == peer_key)
        }) {
            return Ok(());
        }

        let caps = self.get_folder_caps().await;

        // Try appending to an existing managed folder below `caps.chats`.
        if !primary {
            for folder in &managed {
                let unique_peers: HashSet<(u8, i64)> = folder
                    .include_peers
                    .iter()
                    .chain(folder.pinned_peers.iter())
                    .map(input_peer_key)
                    .collect();
                if unique_peers.len() >= caps.chats {
                    continue;
                }
                let folder_title = dialog_filter_title(&folder.title);
                let mut updated = folder.clone();
                updated.include_peers.push(peer.clone());
                match self
                    .client
                    .invoke(&tl::functions::messages::UpdateDialogFilter {
                        id: updated.id,
                        filter: Some(tl::enums::DialogFilter::Filter(updated)),
                    })
                    .await
                {
                    Ok(_) => {
                        debug!(folder = %folder_title, "placed bound group in Telegram folder");
                        return Ok(());
                    }
                    Err(err)
                        if err.is("DIALOG_FILTER_INCLUDE_TOO_MUCH")
                            || err.is("FILTER_INCLUDE_TOO_MUCH") =>
                    {
                        debug!(folder = %folder_title, "Telegram folder is full; trying next");
                        continue;
                    }
                    Err(err) => {
                        warn!(%err, folder = %folder_title, "UpdateDialogFilter failed");
                        return Ok(());
                    }
                }
            }
        }

        if caps.folders.is_some_and(|max| custom_count >= max) {
            return Ok(());
        }

        // Create a new `WeChat` / `WeChat N` folder.
        let Some(new_id) = (2..=255).find(|id| !used_ids.contains(id)) else {
            return Ok(());
        };
        let mut title = "WeChat".to_string();
        let mut n = 1u32;
        while used_titles.contains(&title) {
            n += 1;
            title = format!("WeChat {n}");
        }

        let new_filter = tl::types::DialogFilter {
            contacts: false,
            non_contacts: false,
            groups: false,
            broadcasts: false,
            bots: false,
            exclude_muted: false,
            exclude_read: false,
            exclude_archived: false,
            title_noanimate: false,
            id: new_id,
            title: tl::enums::TextWithEntities::Entities(tl::types::TextWithEntities {
                text: title.clone(),
                entities: Vec::new(),
            }),
            emoticon: None,
            color: None,
            pinned_peers: if primary {
                vec![peer.clone()]
            } else {
                Vec::new()
            },
            include_peers: vec![peer],
            exclude_peers: Vec::new(),
        };

        match self
            .client
            .invoke(&tl::functions::messages::UpdateDialogFilter {
                id: new_id,
                filter: Some(tl::enums::DialogFilter::Filter(new_filter)),
            })
            .await
        {
            Ok(_) => info!(folder = %title, id = new_id, "created Telegram WeChat folder"),
            Err(err) => debug!(%err, "skipped creating Telegram folder"),
        }
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Official Account Forum (parity with OfficialAccountForumAdapters.ts)
    // -------------------------------------------------------------------------

    /// Creates a private Forum supergroup (`megagroup: true, forum: true`) for Official Accounts
    /// or Topic-mode bridging, invites the Bot, promotes it with topic/invite/delete rights,
    /// and returns the Bot API dialog ID (`-100...`).
    pub async fn create_official_forum(
        &self,
        title: &str,
        bot_id: i64,
        bot_username: Option<&str>,
    ) -> Result<i64> {
        self.create_official_forum_with_folder(title, bot_id, bot_username, true)
            .await
    }

    /// Creates a private Forum supergroup (`megagroup: true, forum: true`), invites the Bot,
    /// promotes it with topic/invite/delete rights, optionally organizes it into the WeChat folder,
    /// and returns the Bot API dialog ID (`-100...`).
    pub async fn create_official_forum_with_folder(
        &self,
        title: &str,
        bot_id: i64,
        bot_username: Option<&str>,
        organize_folder: bool,
    ) -> Result<i64> {
        let updates = self
            .client
            .invoke(&tl::functions::channels::CreateChannel {
                broadcast: false,
                megagroup: true,
                for_import: false,
                forum: true,
                title: title.trim().chars().take(128).collect(),
                about: "WeChat official-account / bridge forum".to_string(),
                geo_point: None,
                address: None,
                ttl_period: None,
            })
            .await
            .map_err(|e| anyhow!("channels.createChannel failed: {e}"))?;

        let (channel_id, access_hash) = extract_created_channel(&updates)
            .ok_or_else(|| anyhow!("CreateChannel returned no supergroup"))?;
        let chat_id = PeerId::channel(channel_id)
            .and_then(|p| p.bot_api_dialog_id())
            .ok_or_else(|| anyhow!("invalid channel id {channel_id}"))?;

        let input_channel = tl::enums::InputChannel::Channel(tl::types::InputChannel {
            channel_id,
            access_hash,
        });
        let bot_user = self.resolve_input_user(bot_id, bot_username).await?;

        let _ = self
            .client
            .invoke(&tl::functions::channels::InviteToChannel {
                channel: input_channel.clone(),
                users: vec![bot_user.clone()],
            })
            .await;

        self.client
            .invoke(&tl::functions::channels::EditAdmin {
                channel: input_channel,
                user_id: bot_user,
                admin_rights: tl::enums::ChatAdminRights::Rights(tl::types::ChatAdminRights {
                    change_info: false,
                    post_messages: false,
                    edit_messages: false,
                    delete_messages: true,
                    ban_users: false,
                    invite_users: true,
                    pin_messages: false,
                    add_admins: false,
                    anonymous: false,
                    manage_call: false,
                    other: false,
                    manage_topics: true,
                    post_stories: false,
                    edit_stories: false,
                    delete_stories: false,
                    manage_direct_messages: false,
                    manage_ranks: false,
                    manage_linked_peers: false,
                    manage_welcome_messages: false,
                }),
                rank: Some("WeChat Bridge".to_string()),
            })
            .await
            .map_err(|e| anyhow!("channels.editAdmin for forum failed: {e}"))?;

        if organize_folder {
            let _ = self.add_chat_to_folder(chat_id).await;
        }
        info!(chat_id, title, "created Forum supergroup with bot admin");
        Ok(chat_id)
    }

    /// Verifies that an existing forum supergroup has the Bot invited and promoted with
    /// `manage_topics`, `invite_users`, and `delete_messages` (`v6:ensureForumReady`).
    pub async fn ensure_forum_ready(
        &self,
        chat_id: i64,
        bot_id: i64,
        bot_username: Option<&str>,
    ) -> Result<()> {
        let input_channel = self.resolve_input_channel(chat_id).await?;
        let bot_user = self.resolve_input_user(bot_id, bot_username).await?;
        let _ = self
            .client
            .invoke(&tl::functions::channels::InviteToChannel {
                channel: input_channel.clone(),
                users: vec![bot_user.clone()],
            })
            .await;
        self.client
            .invoke(&tl::functions::channels::EditAdmin {
                channel: input_channel,
                user_id: bot_user,
                admin_rights: tl::enums::ChatAdminRights::Rights(tl::types::ChatAdminRights {
                    change_info: false,
                    post_messages: false,
                    edit_messages: false,
                    delete_messages: true,
                    ban_users: false,
                    invite_users: true,
                    pin_messages: false,
                    add_admins: false,
                    anonymous: false,
                    manage_call: false,
                    other: false,
                    manage_topics: true,
                    post_stories: false,
                    edit_stories: false,
                    delete_stories: false,
                    manage_direct_messages: false,
                    manage_ranks: false,
                    manage_linked_peers: false,
                    manage_welcome_messages: false,
                }),
                rank: Some("WeChat Bridge".to_string()),
            })
            .await
            .map_err(|e| anyhow!("ensure_forum_ready channels.editAdmin failed: {e}"))?;
        Ok(())
    }

    /// Creates a Forum Topic inside a supergroup via MTProto `messages.createForumTopic`.
    pub async fn create_forum_topic(&self, chat_id: i64, title: &str) -> Result<i32> {
        self.create_topic_with_id(chat_id, title, generate_random_i64())
            .await
    }

    pub async fn create_topic_with_id(
        &self,
        chat_id: i64,
        title: &str,
        random_id: i64,
    ) -> Result<i32> {
        let peer: tl::enums::InputPeer = self.resolve_peer_ref(chat_id).await?.into();
        let updates = self
            .client
            .invoke(&tl::functions::messages::CreateForumTopic {
                title_missing: false,
                peer,
                title: title.trim().chars().take(128).collect(),
                icon_color: None,
                icon_emoji_id: None,
                random_id,
                send_as: None,
            })
            .await
            .map_err(|e| anyhow!("messages.createForumTopic failed: {e}"))?;

        extract_created_topic_id(&updates, random_id)
            .ok_or_else(|| anyhow!("CreateForumTopic returned no topic service-message id"))
    }

    /// Edits a Forum Topic title / closed / hidden state via `messages.editForumTopic`.
    pub async fn edit_forum_topic(
        &self,
        chat_id: i64,
        topic_id: i32,
        title: Option<&str>,
        closed: Option<bool>,
        hidden: Option<bool>,
    ) -> Result<()> {
        let peer: tl::enums::InputPeer = self.resolve_peer_ref(chat_id).await?.into();
        let safe_title = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(128).collect());
        self.client
            .invoke(&tl::functions::messages::EditForumTopic {
                peer,
                topic_id,
                title: safe_title,
                icon_emoji_id: None,
                closed,
                hidden,
            })
            .await
            .map_err(|e| anyhow!("messages.editForumTopic failed: {e}"))?;
        Ok(())
    }

    /// Moves Telegram chats into the Archived folder (`folder_id = 1`) or back to Main (`folder_id = 0`).
    /// Parity with `TelegramAutoArchiveService.ts`.
    pub async fn archive_chats(&self, chat_ids: &[i64], archive: bool) -> Result<()> {
        if chat_ids.is_empty() {
            return Ok(());
        }
        let folder_id = if archive { 1 } else { 0 };
        let fut = async {
            let mut folder_peers = Vec::with_capacity(chat_ids.len());
            for &chat_id in chat_ids {
                let peer: tl::enums::InputPeer = self.resolve_peer_ref(chat_id).await?.into();
                folder_peers.push(tl::enums::InputFolderPeer::Peer(
                    tl::types::InputFolderPeer { peer, folder_id },
                ));
            }
            self.client
                .invoke(&tl::functions::folders::EditPeerFolders { folder_peers })
                .await
                .map_err(|e| anyhow!("folders.editPeerFolders failed: {e}"))?;
            Ok::<(), anyhow::Error>(())
        };
        match tokio::time::timeout(ARCHIVE_RPC_TIMEOUT, fut).await {
            Ok(res) => res,
            Err(_) => {
                self.disconnect_all_dcs();
                bail!("folders.editPeerFolders timed out; disconnected stale MTProto DCs");
            }
        }
    }

    /// Reads the account's Telegram folder limit from `help.getAppConfig`.
    /// Parity with `TelegramChatFolderService.ts`.
    pub async fn get_dialog_filters_limit(&self) -> Result<usize> {
        let resp = self
            .client
            .invoke(&tl::functions::help::GetAppConfig { hash: 0 })
            .await
            .map_err(|e| anyhow!("help.getAppConfig failed: {e}"))?;
        if let tl::enums::help::AppConfig::Config(cfg) = resp
            && let tl::enums::Jsonvalue::JsonObject(obj) = cfg.config
        {
            let mut default_limit: Option<usize> = None;
            let mut premium_limit: Option<usize> = None;
            for tl::enums::JsonobjectValue::JsonObjectValue(kv) in obj.value {
                if let tl::enums::Jsonvalue::JsonNumber(n) = kv.value {
                    let v = n.value as usize;
                    if v > 0 {
                        if kv.key == "dialog_filters_limit_default" {
                            default_limit = Some(v);
                        } else if kv.key == "dialog_filters_limit_premium" {
                            premium_limit = Some(v);
                        }
                    }
                }
            }
            let is_premium = self.is_self_premium().await;
            let chosen = if is_premium == Some(true) {
                premium_limit.or(default_limit)
            } else {
                default_limit.or(premium_limit)
            };
            if let Some(lim) = chosen {
                return Ok(lim);
            }
        }
        Ok(10)
    }

    /// Checks whether `user_id` is currently a participant of a supergroup/channel (`channels.getParticipant`).
    pub async fn is_user_in_channel(
        &self,
        chat_id: i64,
        user_id: i64,
        username: Option<&str>,
    ) -> Result<bool> {
        let channel = self.resolve_input_channel(chat_id).await?;
        let user = self.resolve_input_user(user_id, username).await?;
        let participant = match user {
            tl::enums::InputUser::User(u) => tl::enums::InputPeer::User(tl::types::InputPeerUser {
                user_id: u.user_id,
                access_hash: u.access_hash,
            }),
            tl::enums::InputUser::UserSelf => tl::enums::InputPeer::PeerSelf,
            _ => bail!("cannot convert InputUser to InputPeer"),
        };
        match self
            .client
            .invoke(&tl::functions::channels::GetParticipant {
                channel,
                participant,
            })
            .await
        {
            Ok(_) => Ok(true),
            Err(err) if err.is("USER_NOT_PARTICIPANT") => Ok(false),
            Err(err) => Err(anyhow!("channels.getParticipant failed: {err}")),
        }
    }

    /// Lists group/channel dialogs explicitly inside Telegram folder `0` (Main) or `1` (Archived).
    /// Unlike `iter_dialogs()` (which passes `folder_id: None` and omits individual archived chats),
    /// calling `messages.getDialogs` with `folder_id: Some(1)` enumerates every archived chat and
    /// caches its peer `access_hash` in the session so `archive_chats(..., false)` always resolves.
    async fn list_dialogs_in_folder(&self, folder_id: i32) -> Result<Vec<DialogFolderSnapshot>> {
        let mut req = tl::functions::messages::GetDialogs {
            exclude_pinned: false,
            folder_id: Some(folder_id),
            offset_date: 0,
            offset_id: 0,
            offset_peer: tl::enums::InputPeer::Empty,
            limit: 100,
            hash: 0,
        };
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut cached_any = false;

        for _page in 0..30 {
            let resp = self
                .client
                .invoke(&req)
                .await
                .map_err(|e| anyhow!("messages.getDialogs(folder={folder_id}) failed: {e}"))?;
            let (dialogs, messages, users, chats, last_chunk) = match resp {
                tl::enums::messages::Dialogs::Dialogs(d) => {
                    (d.dialogs, d.messages, d.users, d.chats, true)
                }
                tl::enums::messages::Dialogs::Slice(d) => {
                    let done = d.dialogs.len() < req.limit as usize;
                    (d.dialogs, d.messages, d.users, d.chats, done)
                }
                tl::enums::messages::Dialogs::NotModified(_) => break,
            };

            let mut titles: HashMap<i64, String> = HashMap::new();
            let mut active_basic: HashMap<i64, (bool, Option<i32>)> = HashMap::new();
            let mut input_peers: HashMap<i64, tl::enums::InputPeer> = HashMap::new();

            for user in users {
                if let tl::enums::User::User(u) = user {
                    input_peers.insert(
                        u.id,
                        tl::enums::InputPeer::User(tl::types::InputPeerUser {
                            user_id: u.id,
                            access_hash: u.access_hash.unwrap_or(0),
                        }),
                    );
                }
            }
            for chat in chats {
                match chat {
                    tl::enums::Chat::Chat(c) => {
                        if let Some(bot_id) =
                            PeerId::chat(c.id).and_then(|p| p.bot_api_dialog_id())
                        {
                            titles.insert(bot_id, c.title.clone());
                            let is_active = !c.deactivated
                                && !c.left
                                && c.migrated_to.is_none();
                            active_basic.insert(bot_id, (is_active, Some(c.participants_count)));
                            input_peers.insert(
                                bot_id,
                                tl::enums::InputPeer::Chat(tl::types::InputPeerChat {
                                    chat_id: c.id,
                                }),
                            );
                            if self
                                .session
                                .cache_peer(PeerInfo::Chat { id: c.id })
                                .await
                                .is_ok()
                            {
                                cached_any = true;
                            }
                        }
                    }
                    tl::enums::Chat::Channel(ch) => {
                        if let Some(bot_id) =
                            PeerId::channel(ch.id).and_then(|p| p.bot_api_dialog_id())
                        {
                            titles.insert(bot_id, ch.title.clone());
                            input_peers.insert(
                                bot_id,
                                tl::enums::InputPeer::Channel(tl::types::InputPeerChannel {
                                    channel_id: ch.id,
                                    access_hash: ch.access_hash.unwrap_or(0),
                                }),
                            );
                            if self
                                .session
                                .cache_peer(PeerInfo::Channel {
                                    id: ch.id,
                                    auth: ch.access_hash.map(PeerAuth::from_hash),
                                    kind: None,
                                })
                                .await
                                .is_ok()
                            {
                                cached_any = true;
                            }
                        }
                    }
                    _ => {}
                }
            }

            let mut msg_dates: HashMap<(i64, i32), i64> = HashMap::new();
            for msg in messages {
                match msg {
                    tl::enums::Message::Message(m) => {
                        if let Some(pid) = tl_peer_to_bot_api_id(&m.peer_id) {
                            msg_dates.insert((pid, m.id), i64::from(m.date));
                        }
                    }
                    tl::enums::Message::Service(m) => {
                        if let Some(pid) = tl_peer_to_bot_api_id(&m.peer_id) {
                            msg_dates.insert((pid, m.id), i64::from(m.date));
                        }
                    }
                    tl::enums::Message::Empty(_) => {}
                }
            }

            let mut next_date = 0i32;
            let mut next_id = 0i32;
            let mut next_peer: Option<tl::enums::InputPeer> = None;

            for dialog in &dialogs {
                let tl::enums::Dialog::Dialog(d) = dialog else {
                    continue;
                };
                let Some(bot_id) = tl_peer_to_bot_api_id(&d.peer) else {
                    continue;
                };
                let msg_date = msg_dates
                    .get(&(bot_id, d.top_message))
                    .copied()
                    .unwrap_or(0);
                if let Some(ip) = input_peers.get(&bot_id) {
                    if msg_date > 0 {
                        next_date = msg_date as i32;
                        next_id = d.top_message;
                    }
                    next_peer = Some(ip.clone());
                }
                if bot_id < 0 && seen.insert(bot_id) {
                    let (is_active_basic_group, participants_count) =
                        active_basic.get(&bot_id).copied().unwrap_or((false, None));
                    out.push(DialogFolderSnapshot {
                        chat_id: bot_id,
                        archived: folder_id == 1 || d.folder_id == Some(1),
                        pinned: d.pinned,
                        last_message_date: msg_date,
                        title: titles.get(&bot_id).cloned().unwrap_or_default(),
                        is_active_basic_group,
                        participants_count,
                    });
                }
            }

            if last_chunk || dialogs.is_empty() {
                break;
            }
            let Some(offset_peer) = next_peer else {
                break;
            };
            req.exclude_pinned = true;
            req.offset_date = next_date;
            req.offset_id = next_id;
            req.offset_peer = offset_peer;
        }

        if cached_any {
            let _ = self.session.save_now().await;
        }
        Ok(out)
    }

    /// Snapshot of all group/channel dialogs across both Main (`folder_id = 0`) and Archived (`folder_id = 1`).
    pub async fn dialog_snapshots(&self) -> Result<Vec<DialogFolderSnapshot>> {
        let mut by_id: HashMap<i64, DialogFolderSnapshot> = HashMap::new();
        for snap in self.list_dialogs_in_folder(0).await? {
            by_id.insert(snap.chat_id, snap);
        }
        match self.list_dialogs_in_folder(1).await {
            Ok(archived) => {
                for snap in archived {
                    by_id.insert(snap.chat_id, snap);
                }
            }
            Err(err) => {
                warn!(%err, "failed to list archived Telegram dialogs (folder_id=1)");
            }
        }
        Ok(by_id.into_values().collect())
    }

    /// Snapshot (Bot API id, archived) for dialogs across both Main and Archived folders.
    pub async fn dialog_folders(&self) -> Result<Vec<(i64, bool)>> {
        Ok(self
            .dialog_snapshots()
            .await?
            .into_iter()
            .map(|d| (d.chat_id, d.archived))
            .collect())
    }

    pub async fn orphan_dialogs(&self) -> Result<Vec<(i64, bool, String)>> {
        Ok(self
            .dialog_snapshots()
            .await?
            .into_iter()
            .map(|d| (d.chat_id, d.archived, d.title))
            .collect())
    }

    /// Lists member user IDs of a basic Telegram group (`messages.getFullChat`).
    pub async fn get_basic_chat_member_ids(&self, chat_id: i64) -> Result<Vec<i64>> {
        Ok(self.basic_participants(chat_id).await?.0)
    }
    pub async fn basic_participants(&self, chat_id: i64) -> Result<(Vec<i64>, Option<i64>)> {
        let mut creator = None;
        let peer_id = PeerId::from_bot_api_dialog_id(chat_id)
            .with_context(|| format!("invalid chat_id {chat_id}"))?;
        if peer_id.kind() != PeerKind::Chat {
            bail!("chat {chat_id} is not a basic group");
        }
        let tl::enums::messages::ChatFull::Full(full) = self
            .client
            .invoke(&tl::functions::messages::GetFullChat {
                chat_id: peer_id.bare_id_unchecked(),
            })
            .await
            .map_err(|e| anyhow!("messages.getFullChat failed: {e}"))?;
        let mut ids = Vec::new();
        if let tl::enums::ChatFull::Full(chat_full) = full.full_chat
            && let tl::enums::ChatParticipants::Participants(parts) = chat_full.participants
        {
            for p in parts.participants {
                let uid = match p {
                    tl::enums::ChatParticipant::Participant(x) => x.user_id,
                    tl::enums::ChatParticipant::Creator(x) => {
                        creator = Some(x.user_id);
                        x.user_id
                    }
                    tl::enums::ChatParticipant::Admin(x) => x.user_id,
                };
                ids.push(uid);
            }
        }
        Ok((ids, creator))
    }

    async fn in_metadata_cooldown(&self) -> bool {
        self.metadata_cooldown
            .lock()
            .await
            .blocked_until
            .is_some_and(|until| Instant::now() < until)
    }

    async fn record_flood_wait(&self, err: &InvocationError) {
        if let InvocationError::Rpc(rpc) = err
            && rpc.code == 420
        {
            let secs = rpc.value.unwrap_or(60).max(5) as u64;
            self.metadata_cooldown.lock().await.blocked_until =
                Some(Instant::now() + Duration::from_secs(secs));
            warn!(
                secs,
                "Telegram FloodWait on group metadata sync; pausing metadata updates"
            );
        }
    }
}

fn dialog_filter_title(t: &tl::enums::TextWithEntities) -> String {
    match t {
        tl::enums::TextWithEntities::Entities(e) => e.text.clone(),
    }
}

fn wechat_folder_ordinal(title: &str) -> Option<u64> {
    if title == "WeChat" {
        return Some(1);
    }
    let suffix = title.strip_prefix("WeChat ")?;
    let n: u64 = suffix.parse().ok()?;
    (n >= 2).then_some(n)
}

fn input_peer_key(p: &tl::enums::InputPeer) -> (u8, i64) {
    match p {
        tl::enums::InputPeer::User(u) => (1, u.user_id),
        tl::enums::InputPeer::Chat(c) => (2, c.chat_id),
        tl::enums::InputPeer::Channel(c) => (3, c.channel_id),
        tl::enums::InputPeer::UserFromMessage(u) => (1, u.user_id),
        tl::enums::InputPeer::ChannelFromMessage(c) => (3, c.channel_id),
        _ => (0, 0),
    }
}

fn extract_created_chat_id(updates: &tl::enums::Updates) -> Option<i64> {
    let chats = match updates {
        tl::enums::Updates::Updates(u) => &u.chats,
        tl::enums::Updates::Combined(u) => &u.chats,
        _ => return None,
    };
    for c in chats {
        if let tl::enums::Chat::Chat(chat) = c {
            return Some(chat.id);
        }
    }
    None
}

fn extract_created_channel(updates: &tl::enums::Updates) -> Option<(i64, i64)> {
    let chats = match updates {
        tl::enums::Updates::Updates(u) => &u.chats,
        tl::enums::Updates::Combined(u) => &u.chats,
        _ => return None,
    };
    for c in chats {
        if let tl::enums::Chat::Channel(ch) = c
            && ch.megagroup
        {
            return Some((ch.id, ch.access_hash.unwrap_or(0)));
        }
    }
    None
}

fn extract_created_topic_id(updates: &tl::enums::Updates, random_id: i64) -> Option<i32> {
    let list = match updates {
        tl::enums::Updates::Updates(u) => &u.updates,
        tl::enums::Updates::Combined(u) => &u.updates,
        _ => return None,
    };
    for u in list {
        if let tl::enums::Update::NewChannelMessage(m) = u
            && let tl::enums::Message::Service(s) = &m.message
            && matches!(s.action, tl::enums::MessageAction::TopicCreate(_))
        {
            return Some(s.id);
        }
    }
    for u in list {
        if let tl::enums::Update::MessageId(m) = u
            && m.random_id == random_id
        {
            return Some(m.id);
        }
    }
    None
}

fn extract_service_notice_ids(
    updates: &tl::enums::Updates,
    expected_chat_id: i64,
    kind: ServiceNoticeKind,
) -> Vec<i32> {
    let mut ids = Vec::new();
    let mut inspect = |u: &tl::enums::Update| {
        let msg = match u {
            tl::enums::Update::NewMessage(m) => &m.message,
            tl::enums::Update::NewChannelMessage(m) => &m.message,
            _ => return,
        };
        if let tl::enums::Message::Service(s) = msg
            && tl_peer_to_bot_api_id(&s.peer_id) == Some(expected_chat_id)
        {
            let matched = match kind {
                ServiceNoticeKind::Title => {
                    matches!(s.action, tl::enums::MessageAction::ChatEditTitle(_))
                }
                ServiceNoticeKind::Avatar => {
                    matches!(s.action, tl::enums::MessageAction::ChatEditPhoto(_))
                }
            };
            if matched {
                ids.push(s.id);
            }
        }
    };
    match updates {
        tl::enums::Updates::Updates(u) => {
            for item in &u.updates {
                inspect(item);
            }
        }
        tl::enums::Updates::Combined(u) => {
            for item in &u.updates {
                inspect(item);
            }
        }
        tl::enums::Updates::UpdateShort(short) => {
            inspect(&short.update);
        }
        _ => {}
    }
    ids
}

fn tl_peer_to_bot_api_id(peer: &tl::enums::Peer) -> Option<i64> {
    match peer {
        tl::enums::Peer::User(u) => Some(u.user_id),
        tl::enums::Peer::Chat(c) => PeerId::chat(c.chat_id).and_then(|p| p.bot_api_dialog_id()),
        tl::enums::Peer::Channel(ch) => {
            PeerId::channel(ch.channel_id).and_then(|p| p.bot_api_dialog_id())
        }
    }
}

fn extract_topic_id(raw: &tl::enums::Update) -> Option<i64> {
    let msg = match raw {
        tl::enums::Update::NewMessage(m) => &m.message,
        tl::enums::Update::NewChannelMessage(m) => &m.message,
        _ => return None,
    };
    if let tl::enums::Message::Message(m) = msg
        && let Some(tl::enums::MessageReplyHeader::Header(hdr)) = &m.reply_to
        && hdr.forum_topic
    {
        return hdr.reply_to_top_id.or(hdr.reply_to_msg_id).map(i64::from);
    }
    None
}

fn extract_custom_emoji_spans(raw: &tl::enums::Update) -> Vec<(usize, usize, String)> {
    let msg = match raw {
        tl::enums::Update::NewMessage(m) => &m.message,
        tl::enums::Update::NewChannelMessage(m) => &m.message,
        _ => return Vec::new(),
    };
    let tl::enums::Message::Message(m) = msg else {
        return Vec::new();
    };
    m.entities
        .as_deref()
        .into_iter()
        .flatten()
        .filter_map(|e| match e {
            tl::enums::MessageEntity::CustomEmoji(c) => Some((
                usize::try_from(c.offset).ok()?,
                usize::try_from(c.length).ok()?,
                c.document_id.to_string(),
            )),
            _ => None,
        })
        .collect()
}

fn extract_geo_location(
    raw: &tl::enums::Update,
) -> Option<(f64, f64, Option<String>, Option<String>)> {
    let msg = match raw {
        tl::enums::Update::NewMessage(m) => &m.message,
        tl::enums::Update::NewChannelMessage(m) => &m.message,
        _ => return None,
    };
    let tl::enums::Message::Message(m) = msg else {
        return None;
    };
    match m.media.as_ref()? {
        tl::enums::MessageMedia::Geo(g) => {
            if let tl::enums::GeoPoint::Point(p) = &g.geo {
                Some((p.lat, p.long, None, None))
            } else {
                None
            }
        }
        tl::enums::MessageMedia::GeoLive(g) => {
            if let tl::enums::GeoPoint::Point(p) = &g.geo {
                Some((p.lat, p.long, None, None))
            } else {
                None
            }
        }
        tl::enums::MessageMedia::Venue(v) => {
            if let tl::enums::GeoPoint::Point(p) = &v.geo {
                let title = (!v.title.trim().is_empty()).then(|| v.title.clone());
                let addr = (!v.address.trim().is_empty()).then(|| v.address.clone());
                Some((p.lat, p.long, title, addr))
            } else {
                None
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wechat_folder_ordinals_match_original_rules() {
        assert_eq!(wechat_folder_ordinal("WeChat"), Some(1));
        assert_eq!(wechat_folder_ordinal("WeChat 2"), Some(2));
        assert_eq!(wechat_folder_ordinal("WeChat 10"), Some(10));
        assert_eq!(wechat_folder_ordinal("WeChat 1"), None);
        assert_eq!(wechat_folder_ordinal("WeChat 0"), None);
        assert_eq!(wechat_folder_ordinal("Work"), None);
    }
}

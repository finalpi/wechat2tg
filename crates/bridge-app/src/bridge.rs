use crate::config::AppConfig;
use crate::interactions::{
    DirectoryKind, DirectoryScope, InteractionStore, PendingCallbackAction, PendingTextPrompt,
    TgAuthInteractiveState, render_forward_status_card, render_receive_status_card,
    render_settings_card,
};
use anyhow::Result;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use bridge_core::{
    AccountSession, Binding, BlacklistEntry, BotRuntimeConfig, CanonicalMessage, Contact,
    ContactKind, InboxMessage, InlinePhotoPayload, MessageContent, MessageLink, OutboxButton,
    OutboxItem, ParsedMiniProgram, SelfMentionDetection, TelegramDeliveryPayload,
    TelegramSenderStreak, detect_wechat_self_mention, escape_html,
    format_quote_html, is_official_verify_flag, link_wechat_self_mentions_html,
    render_mini_program_html,
};
use bridge_media::{
    MediaConverter, compute_avatar_dhash, dhash_distance, large_wechat_avatar_url,
    pad_small_image_for_wechat, prepare_group_avatar_jpeg, prepare_record_preview_jpeg,
    prepare_static_sticker_png, render_qr_png,
};
use bridge_storage::{BridgeStore, NewOutboxItem};
use bridge_webui::{WebUiEvent, WebUiState};
use chrono::Utc;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use telegram::{
    InlineButton, InlineKeyboardMarkup, InlineQueryResultArticle, RichMediaAttachment, SendOptions,
    TelegramClient, TelegramError, TgCallbackQuery, TgInlineQuery, TgMessage,
    set_bot_ui_emoji_enabled,
};
use telegram_mtproto::{BotMtprotoClient, MtprotoEvent, UserAuthStep, UserMtprotoClient};
use tokio::sync::{Mutex, RwLock};
use tracing::{debug, error, info, warn};
use wechat_pad::{
    RawAddMsg, WechatPadClient, extract_openim_push_nick, extract_qr_link, normalize_add_msg,
};

const MAX_RECENT_IDS: usize = 8192;
const BOT_API_DOWNLOAD_SAFE_BYTES: u64 = 19 * 1024 * 1024;
const BOT_API_UPLOAD_SAFE_BYTES: usize = 45 * 1024 * 1024;

/// In-memory cache & rate-limit state for authoritative server `VerifyFlag` classification
/// (mirrors `origin/v6:src/service/WechatAccountClassificationService.ts`).
#[derive(Default)]
struct AccountClassifierState {
    account: String,
    directory_next: i64,
    directory_offset: usize,
    directory_flags: HashMap<String, i32>,
    /// `wxid -> (Option<verify_flag>, timestamp_secs)` for cooldown on unresolved lookups.
    completed: HashMap<String, (Option<i32>, i64)>,
}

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
    pub webui_state: Option<Arc<WebUiState>>,
    pub(crate) runtime_cfg: Arc<RwLock<BotRuntimeConfig>>,
    pub(crate) sender_streak: TelegramSenderStreak,
    pub(crate) interactions: Mutex<InteractionStore>,
    owner_id: std::sync::atomic::AtomicI64,
    active_wxid: Arc<RwLock<Option<String>>>,
    recent_ids: Mutex<(HashSet<String>, VecDeque<String>)>,
    pub(crate) group_create_lock: Arc<RwLock<()>>,
    classifier_state: Mutex<AccountClassifierState>,
    directory_backfill_lock: Mutex<()>,
    pub(crate) started_at: i64,
    pub(crate) wechat_connected_at: std::sync::atomic::AtomicI64,
    archived: Mutex<HashSet<i64>>,
    archive_trigger: Arc<tokio::sync::Notify>,
    archived_initialized: std::sync::atomic::AtomicBool,
    archive_flood_until: std::sync::atomic::AtomicI64,
    hb_failures: std::sync::atomic::AtomicU32,
    sync_failures: std::sync::atomic::AtomicU32,
    offline_alerted: std::sync::atomic::AtomicBool,
    recovery_lock: Mutex<()>,
    recovery_backoff_until: std::sync::atomic::AtomicI64,
    /// Per-conversation outbound echo barrier preventing WeChat self-echo arrival from
    /// racing ahead of `journal_telegram` receipt persistence (`v6` parity).
    outbound_send_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

fn auto_archived_state_path() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("STORAGE_DIR").unwrap_or_else(|| "storage".into()))
        .join("auto-archived-chats.json")
}

fn load_auto_archived_state() -> HashSet<i64> {
    let path = auto_archived_state_path();
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return HashSet::new();
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return HashSet::new();
    };
    let arr = val
        .as_array()
        .or_else(|| val.get("chatIds").and_then(|v| v.as_array()));
    let Some(items) = arr else {
        return HashSet::new();
    };
    items
        .iter()
        .filter_map(|v| v.as_i64())
        .filter(|&id| id < 0)
        .collect()
}

fn save_auto_archived_state(chat_ids: &HashSet<i64>) {
    let path = auto_archived_state_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut sorted: Vec<i64> = chat_ids.iter().copied().filter(|&id| id < 0).collect();
    sorted.sort_unstable();
    let payload = serde_json::json!({ "chatIds": sorted });
    let Ok(text) = serde_json::to_string_pretty(&payload) else {
        return;
    };
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &path).or_else(|_| {
            let _ = std::fs::remove_file(&path);
            std::fs::rename(&tmp, &path)
        });
    }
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
        webui_state: Option<Arc<WebUiState>>,
        runtime_cfg: Arc<RwLock<BotRuntimeConfig>>,
        archive_trigger: Arc<tokio::sync::Notify>,
    ) -> Arc<Self> {
        let initial_owner = cfg.tg_owner_id;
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
            webui_state,
            runtime_cfg,
            sender_streak: TelegramSenderStreak::default(),
            interactions: Mutex::new(InteractionStore::default()),
            owner_id: std::sync::atomic::AtomicI64::new(initial_owner),
            active_wxid: Arc::new(RwLock::new(None)),
            recent_ids: Mutex::new((HashSet::new(), VecDeque::new())),
            group_create_lock: Arc::new(RwLock::new(())),
            classifier_state: Mutex::new(AccountClassifierState::default()),
            directory_backfill_lock: Mutex::new(()),
            started_at: Utc::now().timestamp(),
            wechat_connected_at: std::sync::atomic::AtomicI64::new(Utc::now().timestamp()),
            archived: Mutex::new(load_auto_archived_state()),
            archive_trigger,
            archived_initialized: std::sync::atomic::AtomicBool::new(false),
            archive_flood_until: std::sync::atomic::AtomicI64::new(0),
            hb_failures: std::sync::atomic::AtomicU32::new(0),
            sync_failures: std::sync::atomic::AtomicU32::new(0),
            offline_alerted: std::sync::atomic::AtomicBool::new(false),
            recovery_lock: Mutex::new(()),
            recovery_backoff_until: std::sync::atomic::AtomicI64::new(0),
            outbound_send_locks: Mutex::new(HashMap::new()),
        })
    }

    pub(crate) async fn conversation_send_lock(&self, wxid: &str) -> Arc<Mutex<()>> {
        let mut map = self.outbound_send_locks.lock().await;
        if map.len() > 2048 {
            map.retain(|_, v| Arc::strong_count(v) > 1);
        }
        Arc::clone(
            map.entry(wxid.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    async fn cancel_active_qr_login(&self) {
        let old = {
            let mut inter = self.interactions.lock().await;
            if let Some(flag) = inter.qr_poll_cancel.take() {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            inter.active_qr_chat.take()
        };
        if let Some((chat_id, msg_id, _)) = old
            && msg_id > 0
        {
            let _ = self.tg.delete_message(chat_id, msg_id).await;
        }
    }

    pub(crate) fn owner_id(&self) -> i64 {
        self.owner_id.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) async fn claim_owner(&self, chat_id: i64) -> bool {
        if chat_id <= 0 {
            return false;
        }
        if self
            .owner_id
            .compare_exchange(
                0,
                chat_id,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_err()
        {
            return self.owner_id() == chat_id;
        }
        let snapshot = {
            let mut cfg = self.runtime_cfg.write().await;
            cfg.chat_id = chat_id;
            cfg.bot_id = self.bot_id;
            cfg.clone()
        };
        let _ = self.store.save_v6_bot_config(&snapshot).await;
        info!(owner_id = chat_id, "claimed Telegram bot owner on first private interaction");
        true
    }

    pub(crate) fn trigger_auto_archive_sweep(&self) {
        self.archive_trigger.notify_one();
    }

    /// Loads persisted `v6` `configuration` row (botUiEmoji, collapseConsecutiveSender, etc.)
    /// and registers clickable Telegram bot commands.
    pub async fn init_runtime_config(&self) {
        if let Ok(Some(mut loaded)) = self.store.get_v6_bot_config().await {
            loaded.forum_topics_mode = self.cfg.forum_mode(&loaded.forum_topics_mode);
            if self.owner_id() == 0 && loaded.chat_id > 0 {
                self.owner_id
                    .store(loaded.chat_id, std::sync::atomic::Ordering::SeqCst);
            }
            loaded.chat_id = self.owner_id();
            loaded.bot_id = self.bot_id;
            set_bot_ui_emoji_enabled(loaded.bot_ui_emoji);
            debug!(
                bot_ui_emoji = loaded.bot_ui_emoji,
                collapse_sender = loaded.collapse_consecutive_sender,
                self_message = loaded.self_message,
                receive_official = loaded.receive_public_account,
                "loaded v6 runtime configuration"
            );
            *self.runtime_cfg.write().await = loaded;
        }
        if let Some(wui) = &self.webui_state {
            wui.hydrate_automation().await;
        }
        let commands =
            crate::commands::welcome::commands_for(&self.runtime_cfg.read().await.language);
        let _ = self.tg.set_my_commands(&commands).await;
    }

    pub fn active_wxid_handle(&self) -> Arc<tokio::sync::RwLock<Option<String>>> {
        Arc::clone(&self.active_wxid)
    }

    pub async fn active_wxid(&self) -> Option<String> {
        self.active_wxid.read().await.clone()
    }

    pub async fn restore_or_prompt_login(self: &Arc<Self>) -> Result<()> {
        if self.store.get_kv("wx-signed-out").await?.as_deref() == Some("1") {
            self.store.clear_session().await?;
            return Ok(());
        }
        let candidate = match self.store.get_session().await? {
            Some(s) => Some(s),
            None => {
                let discovered = match self.cfg.wx_wxid.clone() {
                    Some(w) => Some(w),
                    None => self.store.discover_legacy_v6_wxid().await.ok().flatten(),
                };
                discovered.map(|wxid| AccountSession {
                    wxid,
                    nickname: String::new(),
                    device_type: self.cfg.wx_device_type.clone(),
                    device_id: self.cfg.wx_device_id.clone().unwrap_or_default(),
                    device_name: self.cfg.wx_device_name.clone().unwrap_or_default(),
                    updated_at: Utc::now().timestamp(),
                })
            }
        };

        if let Some(mut session) = candidate {
            debug!(wxid = %session.wxid, "found persisted/configured WeChat session, verifying via HeartBeat/AutoAuth");
            // Never call /Msg/Sync here so offline messages are not dropped before handlers start.
            let alive = match self.wx.heartbeat_alive(&session.wxid).await {
                Ok(true) => true,
                Ok(false) => {
                    warn!("heartbeat rejected, trying TwiceAutoAuth");
                    if let Ok(reauth) = self.wx.twice_auto_auth(&session.wxid).await
                        && self.verify_reauth_live(&session.wxid, &reauth).await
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
                let previous = self
                    .store
                    .get_kv("account-owner")
                    .await?
                    .unwrap_or_else(|| session.wxid.clone());
                anyhow::ensure!(
                    previous == session.wxid,
                    "Account identity changed, refusing to send messages"
                );
                self.store.set_kv("account-owner", &session.wxid).await?;
                self.store.save_session(&session).await?;
                *self.active_wxid.write().await = Some(session.wxid.clone());
                self.wechat_connected_at
                    .store(session.updated_at, std::sync::atomic::Ordering::Relaxed);
                crate::notify::wechat_online(true);
                if let Some(ref wui) = self.webui_state {
                    wui.publish_event(WebUiEvent::StatusChanged {
                        wechat_logged_in: true,
                    });
                }
                let _ = self.wx.enable_auto_heartbeat(&session.wxid).await;
                info!(
                    wxid = %session.wxid,
                    device_type = %session.device_type,
                    device_name = %session.device_name,
                    "WeChat session restored with preserved device identity"
                );
                let owner = self.owner_id();
                if owner != 0 {
                    let en = self
                        .runtime_cfg
                        .read()
                        .await
                        .language
                        .starts_with("en");
                    let online_html = if en {
                        "🟢 <b>Service reconnected</b> · WeChat &amp; Telegram online"
                    } else {
                        "🟢 <b>服务已重新上线</b> · 微信与 Telegram 已恢复连接"
                    };
                    let compat = self.compatible_display(owner).await
                        || !self.cfg.rich_messages_enabled;
                    let _ = self
                        .tg
                        .deliver_rich_card_ref(
                            owner,
                            online_html,
                            None,
                            None,
                            None,
                            &SendOptions::default(),
                            compat,
                        )
                        .await;
                }
                // Always sync WeChat contacts/rooms/members (`sync_wechat` only gates TG group metadata updates, `v6` parity).
                self.spawn_background_directory_sync(session.wxid);
                return Ok(());
            }
        }
        let owner = self.owner_id();
        if owner != 0 {
            let _ = self
                .tg
                .send_message(
                    owner,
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
            && saved
                .device_type
                .eq_ignore_ascii_case(&self.cfg.wx_device_type)
            && (!saved.device_id.is_empty() || !saved.device_name.is_empty())
        {
            return (saved.device_id, saved.device_name);
        }
        let kv_type = self
            .store
            .get_kv("v6-device-type")
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        if !kv_type.trim().is_empty()
            && !kv_type.trim().eq_ignore_ascii_case(&self.cfg.wx_device_type)
        {
            return (String::new(), String::new());
        }
        let kv_id = self
            .store
            .get_kv("v6-device-id")
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let kv_name = self
            .store
            .get_kv("v6-device-name")
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        (kv_id, kv_name)
    }

    /// Initiates QR login flow reusing the exact persisted DeviceID/DeviceName and sends QR PNG.
    pub async fn start_qr_login(self: &Arc<Self>, notify_chat_id: i64) -> Result<()> {
        // Single-flight QR login dedup (`v6` parity): avoid parallel polling loops and duplicate QRs.
        {
            let mut inter = self.interactions.lock().await;
            if let Some((chat, _, started)) = inter.active_qr_chat {
                if started.elapsed() < Duration::from_secs(360) && chat == notify_chat_id {
                    drop(inter);
                    let en = self.runtime_cfg.read().await.language.starts_with("en");
                    let _ = self
                        .tg
                        .send_message(
                            notify_chat_id,
                            if en {
                                "A login QR code is already active above. Please scan it or wait for it to expire."
                            } else {
                                "上方已有等待扫描的登录二维码，请直接扫码或稍后重试。"
                            },
                            &SendOptions::default(),
                        )
                        .await;
                    return Ok(());
                }
                inter.active_qr_chat = None;
            }
            inter.active_qr_chat = Some((notify_chat_id, 0, std::time::Instant::now()));
        }
        let (device_id, device_name) = self.resolve_stable_device_identity().await;
        let qr = match self
            .wx
            .get_qr(&self.cfg.wx_device_type, &device_id, &device_name)
            .await
        {
            Ok(q) => q,
            Err(err) => {
                self.interactions.lock().await.active_qr_chat = None;
                return Err(err);
            }
        };

        let png = match if let Some(inner_link) = extract_qr_link(&qr.qr_url) {
            render_qr_png(&inner_link)
        } else if !qr.qr_base64.is_empty() {
            let clean = qr.qr_base64.split(',').next_back().unwrap_or(&qr.qr_base64);
            B64.decode(clean).map_err(Into::into)
        } else if !qr.qr_url.is_empty() {
            render_qr_png(&qr.qr_url)
        } else {
            Err(anyhow::anyhow!("wx2tg-server returned empty QR code"))
        } {
            Ok(p) => p,
            Err(err) => {
                self.interactions.lock().await.active_qr_chat = None;
                return Err(err);
            }
        };

        let en_qr = self.runtime_cfg.read().await.language.starts_with("en");
        let qr_caption = if en_qr {
            "Please scan the QR code to log in, the first login may take some time, please be patient"
        } else {
            "请扫描二维码登录,第一次登录加载时间较长，请耐心等待"
        };
        let qr_msg = match self
            .tg
            .send_photo(
                notify_chat_id,
                "wechat-login-qr.png",
                png,
                Some(qr_caption),
                &SendOptions::default(),
            )
            .await
        {
            Ok(m) => m,
            Err(err) => {
                self.interactions.lock().await.active_qr_chat = None;
                return Err(err.into());
            }
        };
        let qr_msg_id = qr_msg.message_id;
        let cancel_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let mut inter = self.interactions.lock().await;
            if let Some(prev) = inter.qr_poll_cancel.replace(Arc::clone(&cancel_flag)) {
                prev.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            inter.active_qr_chat = Some((notify_chat_id, qr_msg_id, std::time::Instant::now()));
        }

        let bridge = Arc::clone(self);
        let uuid = qr.uuid;
        let qr_caption_owned = qr_caption.to_string();
        tokio::spawn(async move {
            bridge
                .poll_qr_login_loop(
                    notify_chat_id,
                    qr_msg_id,
                    uuid,
                    device_id,
                    device_name,
                    qr_caption_owned,
                    Arc::clone(&cancel_flag),
                )
                .await;
            let mut inter = bridge.interactions.lock().await;
            if inter
                .active_qr_chat
                .is_some_and(|(c, m, _)| c == notify_chat_id && m == qr_msg_id)
            {
                inter.active_qr_chat = None;
            }
            if inter
                .qr_poll_cancel
                .as_ref()
                .is_some_and(|f| Arc::ptr_eq(f, &cancel_flag))
            {
                inter.qr_poll_cancel = None;
            }
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn poll_qr_login_loop(
        self: &Arc<Self>,
        notify_chat_id: i64,
        qr_msg_id: i64,
        mut uuid: String,
        device_id: String,
        device_name: String,
        qr_caption_owned: String,
        cancel_flag: Arc<std::sync::atomic::AtomicBool>,
    ) {
        let bridge = self;
        let mut refreshes = 0u8;
        let mut qr_issued_at = std::time::Instant::now();
        for _ in 0..360 {
            if cancel_flag.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
            if cancel_flag.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            let mut need_refresh = qr_issued_at.elapsed() >= Duration::from_secs(240);
            if !need_refresh {
                let Ok(resp) = bridge.wx.check_qr(&uuid).await else {
                    continue;
                };
                if !resp.success || resp.code != 0 {
                    if resp.message.contains("验证码") || resp.message.contains("风控") {
                        let _ = bridge.tg.delete_message(notify_chat_id, qr_msg_id).await;
                        let en = bridge.runtime_cfg.read().await.language.starts_with("en");
                        let fail_msg = if en {
                            "Login failed. You can try the following solutions:\n1. Try logging in with the ipadX protocol\n2. Set the WX_PROXY_HOST environment variable to proxy login from a common location\n3. After logging in from a common location, migrate the Redis login data to the server (risky)"
                        } else {
                            "登录失败，可以尝试以下方案登录：\n1.使用 ipadX 协议尝试登录\n2.配置使用微信代理环境变量 WX_PROXY_HOST 代理到常用地登录\n3.在常用地登录后，迁移 Redis 登录的数据到服务器（存在风险）"
                        };
                        let _ = bridge
                            .tg
                            .send_message(notify_chat_id, fail_msg, &SendOptions::default())
                            .await;
                        return;
                    }
                    if resp.message.contains("未找到登录信息")
                        || resp.message.contains("登录上下文不存在")
                        || resp.message.contains("数据不存在")
                        || resp.message.contains("重新获取二维码")
                        || resp.message.contains("过期")
                        || resp.message.contains("失效")
                        || resp.message.contains("超时")
                    {
                        need_refresh = true;
                    }
                } else if let Some(data) = resp.data {
                    let status = data.get("status").and_then(|v| v.as_i64()).unwrap_or(0);
                    let login_completed = status == 2 || resp.message.contains("登录成功");
                    if login_completed
                        && let Some(wxid) = data
                            .pointer("/acctSectResp/userName")
                            .or_else(|| data.pointer("/acctSectResp/UserName"))
                            .or_else(|| data.get("userName"))
                            .or_else(|| data.get("UserName"))
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                    {
                        let nickname = data
                            .pointer("/acctSectResp/nickName")
                            .or_else(|| data.pointer("/acctSectResp/NickName"))
                            .or_else(|| data.get("nickName"))
                            .or_else(|| data.get("NickName"))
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
                        if bridge
                            .cfg
                            .wx_wxid
                            .as_deref()
                            .is_some_and(|expected| expected != wxid)
                            || bridge
                                .store
                                .get_kv("account-owner")
                                .await
                                .ok()
                                .flatten()
                                .is_some_and(|old| old != wxid)
                            || bridge
                                .store
                                .get_kv("v6-wxid")
                                .await
                                .ok()
                                .flatten()
                                .is_some_and(|old| old != wxid)
                        {
                            let _ = bridge.tg.delete_message(notify_chat_id, qr_msg_id).await;
                            let _ = bridge
                                .tg
                                .send_message(
                                    notify_chat_id,
                                    "扫码账号和原有会话不同，已停止接管。请使用原微信账号。",
                                    &SendOptions::default(),
                                )
                                .await;
                            return;
                        }
                        if bridge.store.set_kv("account-owner", wxid).await.is_err()
                            || bridge.store.save_session(&session).await.is_err()
                        {
                            return;
                        }
                        if bridge.store.set_kv("wx-signed-out", "0").await.is_err() {
                            return;
                        }
                        *bridge.interactions.lock().await = InteractionStore::default();
                        *bridge.active_wxid.write().await = Some(wxid.to_string());
                        bridge.wechat_connected_at.store(
                            Utc::now().timestamp(),
                            std::sync::atomic::Ordering::Relaxed,
                        );
                        bridge
                            .offline_alerted
                            .store(false, std::sync::atomic::Ordering::Relaxed);
                        bridge
                            .hb_failures
                            .store(0, std::sync::atomic::Ordering::Relaxed);
                        bridge
                            .sync_failures
                            .store(0, std::sync::atomic::Ordering::Relaxed);
                        crate::notify::wechat_online(true);
                        if let Some(ref wui) = bridge.webui_state {
                            wui.publish_event(WebUiEvent::StatusChanged {
                                wechat_logged_in: true,
                            });
                        }
                        let _ = bridge.wx.enable_auto_heartbeat(wxid).await;
                        let _ = bridge.tg.delete_message(notify_chat_id, qr_msg_id).await;
                        {
                            let mut cfg = bridge.runtime_cfg.write().await;
                            if !cfg.onboarding_completed {
                                cfg.onboarding_completed = true;
                                let snapshot = cfg.clone();
                                drop(cfg);
                                let _ = bridge.store.save_v6_bot_config(&snapshot).await;
                            }
                        }
                        bridge.send_wechat_login_ready_card(notify_chat_id).await;
                        bridge.spawn_background_directory_sync(wxid.to_string());
                        return;
                    } else if status == 4 {
                        let _ = bridge.tg.delete_message(notify_chat_id, qr_msg_id).await;
                        let _ = bridge
                            .tg
                            .send_message(
                                notify_chat_id,
                                "已取消扫码登录，如需重新登录请发送 /login。",
                                &SendOptions::default(),
                            )
                            .await;
                        return;
                    } else if status == 3 {
                        need_refresh = true;
                    }
                }
            }
            if need_refresh {
                if refreshes < 3
                    && let Ok(next_qr) = bridge
                        .wx
                        .get_qr(&bridge.cfg.wx_device_type, &device_id, &device_name)
                        .await
                {
                    let next_png = if let Some(inner_link) = extract_qr_link(&next_qr.qr_url) {
                        render_qr_png(&inner_link).ok()
                    } else if !next_qr.qr_base64.is_empty() {
                        let clean = next_qr
                            .qr_base64
                            .split(',')
                            .next_back()
                            .unwrap_or(&next_qr.qr_base64);
                        B64.decode(clean).ok()
                    } else if !next_qr.qr_url.is_empty() {
                        render_qr_png(&next_qr.qr_url).ok()
                    } else {
                        None
                    };
                    if let Some(bytes) = next_png
                        && bridge
                            .tg
                            .edit_message_media_photo(
                                notify_chat_id,
                                qr_msg_id,
                                "wechat-login-qr.png",
                                bytes,
                                Some(&qr_caption_owned),
                                &SendOptions::default(),
                            )
                            .await
                            .is_ok()
                    {
                        refreshes += 1;
                        uuid = next_qr.uuid;
                        qr_issued_at = std::time::Instant::now();
                        continue;
                    }
                }
                let _ = bridge.tg.delete_message(notify_chat_id, qr_msg_id).await;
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
        let _ = bridge.tg.delete_message(notify_chat_id, qr_msg_id).await;
        let _ = bridge
            .tg
            .send_message(
                notify_chat_id,
                "二维码已过期，请重新发送 /login 获取新的登录二维码。",
                &SendOptions::default(),
            )
            .await;
    }

    fn build_tg_numpad_card(digits: &str, en: bool) -> (String, InlineKeyboardMarkup) {
        let mut padded = digits.to_string();
        while padded.len() < 6 {
            padded.push('_');
        }
        let title = if en {
            "Please enter the verification code you received"
        } else {
            "请输入你收到的验证码"
        };
        let html = format!("<b>{}</b>\n\n<code>{}</code>", escape_html(title), escape_html(&padded));
        let kb = InlineKeyboardMarkup {
            rows: vec![
                vec![
                    InlineButton::callback("1", "num-1"),
                    InlineButton::callback("2", "num-2"),
                    InlineButton::callback("3", "num-3"),
                ],
                vec![
                    InlineButton::callback("4", "num-4"),
                    InlineButton::callback("5", "num-5"),
                    InlineButton::callback("6", "num-6"),
                ],
                vec![
                    InlineButton::callback("7", "num-7"),
                    InlineButton::callback("8", "num-8"),
                    InlineButton::callback("9", "num-9"),
                ],
                vec![
                    InlineButton::callback("⌫ 删除", "num-100").with_style("danger"),
                    InlineButton::callback("0", "num-0"),
                    InlineButton::callback("✅ 提交", "num-#").with_style("primary"),
                ],
            ],
        };
        (html, kb)
    }

    /// Starts the exact `v6` interactive Telegram User MTProto login flow (phone -> 4×3 numpad -> 2FA -> optional WeChat QR chain).
    pub(crate) async fn start_interactive_tg_login(self: &Arc<Self>, chat_id: i64, chain_wx: bool) {
        let en = self.runtime_cfg.read().await.language.starts_with("en");
        let Some(user) = self.user_mtproto.as_ref() else {
            if chain_wx {
                if let Err(e) = self.start_qr_login(chat_id).await {
                    let _ = self
                        .tg
                        .send_message(
                            chat_id,
                            &format!("获取登录二维码失败：{}", escape_html(&e.to_string())),
                            &SendOptions::default(),
                        )
                        .await;
                }
            } else {
                let _ = self
                    .tg
                    .send_message(
                        chat_id,
                        "未配置 TG_API_ID / TG_API_HASH，无法启用 Telegram User MTProto。",
                        &SendOptions::default(),
                    )
                    .await;
            }
            return;
        };
        if user.is_authorized().await {
            if chain_wx {
                let ok_text = if en {
                    "✅ Telegram account connected! Preparing your WeChat QR code…"
                } else {
                    "✅ Telegram 账号登录成功！正在为你准备微信登录二维码…"
                };
                let _ = self
                    .tg
                    .send_message(chat_id, ok_text, &SendOptions::default())
                    .await;
                if let Err(e) = self.start_qr_login(chat_id).await {
                    let _ = self
                        .tg
                        .send_message(
                            chat_id,
                            &format!("获取登录二维码失败：{}", escape_html(&e.to_string())),
                            &SendOptions::default(),
                        )
                        .await;
                }
            } else {
                let _ = self
                    .tg
                    .send_message(chat_id, "已登录。", &SendOptions::default())
                    .await;
            }
            return;
        }
        let prompt_text = if en {
            "Please log in to the Telegram client first, please enter your Telegram account phone number (need to include country code, for example: +8613355558888)"
        } else {
            "请先登录 Telegram 客户端，请输入你的 Telegram 账户的手机号码（需要带国家区号，例如：+8613355558888）"
        };
        let sent_id = self
            .tg
            .send_message(chat_id, prompt_text, &SendOptions::default())
            .await
            .ok()
            .map(|m| m.message_id);
        self.interactions.lock().await.tg_auth_state = Some(TgAuthInteractiveState::AwaitingPhone {
            prompt_msg_id: sent_id,
            chain_wx,
            created: std::time::Instant::now(),
        });
        if let Some(pid) = sent_id {
            self.spawn_tg_auth_timeout(chat_id, pid);
        }
    }

    fn spawn_tg_auth_timeout(self: &Arc<Self>, chat_id: i64, prompt_msg_id: i64) {
        let service = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(300)).await;
            let should_delete = {
                let mut inter = service.interactions.lock().await;
                let matches_prompt = match inter.tg_auth_state.as_ref() {
                    Some(TgAuthInteractiveState::AwaitingPhone {
                        prompt_msg_id: Some(pid),
                        created,
                        ..
                    })
                    | Some(TgAuthInteractiveState::AwaitingPassword {
                        prompt_msg_id: Some(pid),
                        created,
                        ..
                    }) if *pid == prompt_msg_id && created.elapsed() >= Duration::from_secs(295) => true,
                    Some(TgAuthInteractiveState::AwaitingCode {
                        prompt_msg_id: pid,
                        created,
                        ..
                    }) if *pid == prompt_msg_id && created.elapsed() >= Duration::from_secs(295) => true,
                    _ => false,
                };
                if matches_prompt {
                    inter.tg_auth_state = None;
                }
                matches_prompt
            };
            if should_delete {
                let _ = service.tg.delete_message(chat_id, prompt_msg_id).await;
            }
        });
    }

    async fn handle_tg_auth_text(self: &Arc<Self>, msg: &TgMessage) -> bool {
        if msg.chat.kind != "private" || msg.chat.id != self.owner_id() {
            return false;
        }
        let Some(raw_text) = msg.text.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let state = {
            let mut inter = self.interactions.lock().await;
            let expired = inter.tg_auth_state.as_ref().is_some_and(|s| {
                let created = match s {
                    TgAuthInteractiveState::AwaitingPhone { created, .. }
                    | TgAuthInteractiveState::AwaitingCode { created, .. }
                    | TgAuthInteractiveState::AwaitingPassword { created, .. } => *created,
                };
                created.elapsed() > Duration::from_secs(300)
            });
            if expired {
                inter.tg_auth_state = None;
                return false;
            }
            if matches!(inter.tg_auth_state, Some(TgAuthInteractiveState::AwaitingCode { .. })) {
                return false;
            }
            inter.tg_auth_state.take()
        };
        let Some(state) = state else {
            return false;
        };
        let Some(user) = self.user_mtproto.as_ref() else {
            return true;
        };
        let en = self.runtime_cfg.read().await.language.starts_with("en");
        // Always delete the user's phone/password message from chat history matching `v6`.
        let _ = self.tg.delete_message(msg.chat.id, msg.message_id).await;
        match state {
            TgAuthInteractiveState::AwaitingPhone {
                prompt_msg_id,
                chain_wx,
                ..
            } => {
                if let Some(pid) = prompt_msg_id {
                    let _ = self.tg.delete_message(msg.chat.id, pid).await;
                }
                match user.request_login_code(raw_text).await {
                    Ok(UserAuthStep::CodeSent { .. }) => {
                        let (html, kb) = Self::build_tg_numpad_card("", en);
                        let compat = self.compatible_display(msg.chat.id).await
                            || !self.cfg.rich_messages_enabled;
                        if let Ok(mid) = self
                            .tg
                            .deliver_rich_card(
                                msg.chat.id,
                                &html,
                                None,
                                None,
                                None,
                                &SendOptions {
                                    reply_markup: Some(kb),
                                    ..Default::default()
                                },
                                compat,
                            )
                            .await
                        {
                            self.interactions.lock().await.tg_auth_state =
                                Some(TgAuthInteractiveState::AwaitingCode {
                                    prompt_msg_id: mid,
                                    digits: String::new(),
                                    chain_wx,
                                    created: std::time::Instant::now(),
                                });
                            self.spawn_tg_auth_timeout(msg.chat.id, mid);
                        }
                    }
                    Ok(UserAuthStep::SignedIn { .. }) => {
                        self.finish_interactive_tg_login(msg.chat.id, chain_wx).await;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        let sent_id = self
                            .tg
                            .send_message(
                                msg.chat.id,
                                &format!(
                                    "发送验证码失败：{}，请重新输入手机号（带国家区号）或发送 /cancel 取消。",
                                    escape_html(&e.to_string())
                                ),
                                &SendOptions::default(),
                            )
                            .await
                            .ok()
                            .map(|m| m.message_id);
                        self.interactions.lock().await.tg_auth_state =
                            Some(TgAuthInteractiveState::AwaitingPhone {
                                prompt_msg_id: sent_id,
                                chain_wx,
                                created: std::time::Instant::now(),
                            });
                        if let Some(pid) = sent_id {
                            self.spawn_tg_auth_timeout(msg.chat.id, pid);
                        }
                    }
                }
            }
            TgAuthInteractiveState::AwaitingPassword {
                prompt_msg_id,
                chain_wx,
                ..
            } => {
                if let Some(pid) = prompt_msg_id {
                    let _ = self.tg.delete_message(msg.chat.id, pid).await;
                }
                match user.submit_2fa_password(raw_text).await {
                    Ok(UserAuthStep::SignedIn { .. }) => {
                        self.finish_interactive_tg_login(msg.chat.id, chain_wx).await;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        let sent_id = self
                            .tg
                            .send_message(
                                msg.chat.id,
                                &format!(
                                    "两步验证失败：{}，请重新输入你的二步验证密码（发送 /cancel 取消）：",
                                    escape_html(&e.to_string())
                                ),
                                &SendOptions::default(),
                            )
                            .await
                            .ok()
                            .map(|m| m.message_id);
                        self.interactions.lock().await.tg_auth_state =
                            Some(TgAuthInteractiveState::AwaitingPassword {
                                prompt_msg_id: sent_id,
                                chain_wx,
                                created: std::time::Instant::now(),
                            });
                        if let Some(pid) = sent_id {
                            self.spawn_tg_auth_timeout(msg.chat.id, pid);
                        }
                    }
                }
            }
            TgAuthInteractiveState::AwaitingCode { .. } => {}
        }
        true
    }

    async fn handle_tg_auth_numpad(self: &Arc<Self>, cb: &TgCallbackQuery, key: &str) {
        let Some(m) = cb.message.as_ref() else {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        };
        let en = self.runtime_cfg.read().await.language.starts_with("en");
        let card_ref = m.card_ref(Some(cb.from.id));
        let compat = self.compatible_display(m.chat.id).await || !self.cfg.rich_messages_enabled;
        let state = {
            let mut inter = self.interactions.lock().await;
            match inter.tg_auth_state.as_mut() {
                Some(TgAuthInteractiveState::AwaitingCode {
                    prompt_msg_id,
                    digits,
                    chain_wx,
                    created,
                }) if created.elapsed() <= Duration::from_secs(300) => {
                    if key == "#" {
                        let code = digits.clone();
                        let pid = *prompt_msg_id;
                        let chain = *chain_wx;
                        if code.is_empty() {
                            drop(inter);
                            let _ = self
                                .tg
                                .answer_callback_query(&cb.id, Some("请先输入验证码"), false)
                                .await;
                            return;
                        }
                        Some((pid, code, chain, true))
                    } else {
                        if key == "100" {
                            digits.pop();
                        } else if key.len() == 1
                            && key.bytes().all(|b| b.is_ascii_digit())
                            && digits.len() < 6
                        {
                            digits.push_str(key);
                        }
                        Some((*prompt_msg_id, digits.clone(), *chain_wx, false))
                    }
                }
                _ => {
                    inter.tg_auth_state = None;
                    None
                }
            }
        };
        let Some((pid, code, chain_wx, submit)) = state else {
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("验证码输入已过期，请重新发送 /login。"), true)
                .await;
            return;
        };
        if !submit {
            let (html, kb) = Self::build_tg_numpad_card(&code, en);
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    None,
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        let Some(user) = self.user_mtproto.as_ref() else {
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("未启用 User MTProto"), true)
                .await;
            return;
        };
        let _ = self.tg.answer_callback_query(&cb.id, Some("正在验证…"), false).await;
        match user.submit_code(&code).await {
            Ok(UserAuthStep::SignedIn { .. }) => {
                self.interactions.lock().await.tg_auth_state = None;
                let _ = self.tg.delete_message(m.chat.id, pid).await;
                self.finish_interactive_tg_login(m.chat.id, chain_wx).await;
            }
            Ok(UserAuthStep::PasswordRequired { hint }) => {
                let _ = self.tg.delete_message(m.chat.id, pid).await;
                let base = if en {
                    "Please enter your two-step verification password:"
                } else {
                    "请输入你的二步验证密码:"
                };
                let prompt = if let Some(h) = hint.filter(|s| !s.trim().is_empty()) {
                    format!("{base}（提示：{}）", escape_html(h.trim()))
                } else {
                    base.to_string()
                };
                let sent_id = self
                    .tg
                    .send_message(m.chat.id, &prompt, &SendOptions::default())
                    .await
                    .ok()
                    .map(|x| x.message_id);
                self.interactions.lock().await.tg_auth_state =
                    Some(TgAuthInteractiveState::AwaitingPassword {
                        prompt_msg_id: sent_id,
                        chain_wx,
                        created: std::time::Instant::now(),
                    });
                if let Some(new_pid) = sent_id {
                    self.spawn_tg_auth_timeout(m.chat.id, new_pid);
                }
            }
            Ok(_) => {}
            Err(e) => {
                if let Some(TgAuthInteractiveState::AwaitingCode { digits, .. }) =
                    self.interactions.lock().await.tg_auth_state.as_mut()
                {
                    digits.clear();
                }
                let (html, kb) = Self::build_tg_numpad_card("", en);
                let err_html = format!("{html}\n\n<i>❌ {}</i>", escape_html(&e.to_string()));
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        m.chat.id,
                        &err_html,
                        None,
                        None,
                        Some(&card_ref),
                        &SendOptions {
                            reply_markup: Some(kb),
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
            }
        }
    }

    async fn finish_interactive_tg_login(self: &Arc<Self>, chat_id: i64, chain_wx: bool) {
        if let Some(u) = &self.user_mtproto
            && self.cfg.auto_organize_folder
        {
            let um = u.clone();
            let bid = self.bot_id;
            let buname = self.bot_username.clone();
            tokio::spawn(async move {
                let _ = um.ensure_primary_folder(bid, buname.as_deref()).await;
            });
        }
        let en = self.runtime_cfg.read().await.language.starts_with("en");
        if chain_wx && self.active_wxid().await.is_none() {
            let ok_text = if en {
                "✅ Telegram account connected! Preparing your WeChat QR code…"
            } else {
                "✅ Telegram 账号登录成功！正在为你准备微信登录二维码…"
            };
            let _ = self
                .tg
                .send_message(chat_id, ok_text, &SendOptions::default())
                .await;
            if let Err(e) = self.start_qr_login(chat_id).await {
                let _ = self
                    .tg
                    .send_message(
                        chat_id,
                        &format!("获取登录二维码失败：{}", escape_html(&e.to_string())),
                        &SendOptions::default(),
                    )
                    .await;
            }
        } else {
            let ok_text = if en {
                "✅ Telegram account connected!"
            } else {
                "✅ Telegram 账号登录成功！"
            };
            let _ = self
                .tg
                .send_message(chat_id, ok_text, &SendOptions::default())
                .await;
        }
    }

    pub(crate) async fn run_directory_sync_now(&self, wxid: &str) {
        sync_directory_task(&self.wx, &self.store, wxid).await;
    }

    pub fn spawn_background_directory_sync(self: &Arc<Self>, wxid: String) {
        let bridge = Arc::clone(self);
        tokio::spawn(async move {
            sync_directory_task(&bridge.wx, &bridge.store, &wxid).await;
            // Sync Telegram bound group titles/avatars after startup directory sync (`v6` `syncWechat` parity).
            if bridge.cfg.auto_sync_group_meta
                && bridge.runtime_cfg.read().await.sync_wechat
                && let Ok(bindings) = bridge.store.list_bindings().await
            {
                for b in bindings {
                    if !b.enabled || b.tg_chat_id >= 0 {
                        continue;
                    }
                    let (new_title, avatar_url) =
                        bridge.conversation_meta(&b.wxid, b.is_room).await;
                    if !new_title.trim().is_empty() && new_title != b.wxid {
                        let _ = bridge
                            .sync_telegram_binding_metadata(&b, &new_title, &avatar_url, false)
                            .await;
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                }
            }
        });
    }

    pub async fn periodic_directory_sync(&self) {
        if let Some(wxid) = self.active_wxid().await {
            sync_directory_task(&self.wx, &self.store, &wxid).await;
        }
    }

    /// Confirms `TwiceAutoAuth` truly restored a live WeChat session by checking BOTH outer
    /// envelope (`Code == 0 && Success == true`), inner `Data.BaseResponse.ret == 0`, AND a
    /// follow-up `HeartBeat` probe (`v6:wx2tg-puppet:recoverLogin` / `inspectSession` parity).
    async fn verify_reauth_live(
        &self,
        wxid: &str,
        reauth: &wechat_pad::ApiResponse<serde_json::Value>,
    ) -> bool {
        if reauth.code != 0 || !reauth.success {
            return false;
        }
        if let Some(ret) = reauth
            .data
            .as_ref()
            .and_then(|d| d.get("BaseResponse").or_else(|| d.get("baseResponse")))
            .and_then(|b| b.get("ret").or_else(|| b.get("Ret")))
            .and_then(|v| v.as_i64())
            && ret != 0
        {
            return false;
        }
        self.wx.heartbeat_alive(wxid).await.unwrap_or(false)
    }

    async fn handle_wechat_session_loss(self: &Arc<Self>, wxid: &str, reason: &str) {
        let Ok(_recovery_guard) = self.recovery_lock.try_lock() else {
            return;
        };
        let now_ts = Utc::now().timestamp();
        if self
            .recovery_backoff_until
            .load(std::sync::atomic::Ordering::Relaxed)
            > now_ts
        {
            return;
        }
        self.recovery_backoff_until
            .store(now_ts + 60, std::sync::atomic::Ordering::Relaxed);
        warn!(%wxid, %reason, "WeChat session loss detected, attempting TwiceAutoAuth recovery");
        let confirmed_expired = match self.wx.twice_auto_auth(wxid).await {
            Ok(result) if self.verify_reauth_live(wxid, &result).await => {
                self.hb_failures
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.sync_failures
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.offline_alerted
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                crate::notify::wechat_online(true);
                info!(%wxid, "WeChat session recovered via TwiceAutoAuth");
                return;
            }
            Ok(result) => {
                // Only treat as confirmed expired from explicit upstream auth error codes/messages,
                // never from our own internal `reason` string (`v6` parity).
                matches!(result.code, -13 | -100)
                    || result.message.contains("退出")
                    || result.message.contains("下线")
                    || result.message.contains("重新登录")
                    || result.message.contains("未登录")
            }
            Err(_) => false,
        };
        if confirmed_expired {
            let mut active = self.active_wxid.write().await;
            if active.as_deref() == Some(wxid) {
                *active = None;
            }
        }
        crate::notify::wechat_online(false);
        if let Some(ref wui) = self.webui_state {
            wui.publish_event(WebUiEvent::StatusChanged {
                wechat_logged_in: false,
            });
        }
        let owner = self.owner_id();
        if !self
            .offline_alerted
            .swap(true, std::sync::atomic::Ordering::Relaxed)
            && owner != 0
        {
            let _ = self
                .tg
                .send_message(
                    owner,
                    &format!(
                        "⚠️ <b>微信连接已断开</b>\n原因：<code>{}</code>\n\n请发送 /relogin 尝试自动恢复，或发送 /login 重新扫码登录。",
                        escape_html(reason)
                    ),
                    &SendOptions::default(),
                )
                .await;
            if confirmed_expired {
                let _ = self.start_qr_login(owner).await;
            }
        }
    }

    pub async fn wechat_heartbeat_tick(self: &Arc<Self>) {
        let Some(wxid) = self.active_wxid().await else {
            // Automatic background recovery for temporary boot wx2tg-server outages and
            // phone-confirmed `LoginAwaken` sessions (`v6` parity).
            if self
                .store
                .get_kv("wx-signed-out")
                .await
                .ok()
                .flatten()
                .as_deref()
                == Some("1")
            {
                return;
            }
            let now_ts = Utc::now().timestamp();
            if self
                .recovery_backoff_until
                .load(std::sync::atomic::Ordering::Relaxed)
                > now_ts
            {
                return;
            }
            let Ok(_guard) = self.recovery_lock.try_lock() else {
                return;
            };
            let candidate = match self.store.get_session().await.ok().flatten() {
                Some(s) => Some(s),
                None => {
                    let discovered = match self.cfg.wx_wxid.clone() {
                        Some(w) => Some(w),
                        None => self.store.discover_legacy_v6_wxid().await.ok().flatten(),
                    };
                    discovered.map(|wxid| AccountSession {
                        wxid,
                        nickname: String::new(),
                        device_type: self.cfg.wx_device_type.clone(),
                        device_id: self.cfg.wx_device_id.clone().unwrap_or_default(),
                        device_name: self.cfg.wx_device_name.clone().unwrap_or_default(),
                        updated_at: now_ts,
                    })
                }
            };
            let Some(mut session) = candidate else {
                return;
            };
            self.recovery_backoff_until
                .store(now_ts + 60, std::sync::atomic::Ordering::Relaxed);
            let alive = match self.wx.heartbeat_alive(&session.wxid).await {
                Ok(true) => true,
                Ok(false) => match self.wx.twice_auto_auth(&session.wxid).await {
                    Ok(r) => self.verify_reauth_live(&session.wxid, &r).await,
                    Err(_) => false,
                },
                Err(_) => false,
            };
            if alive {
                if let Ok(Some(owner)) = self.store.get_kv("account-owner").await
                    && !owner.is_empty()
                    && owner != session.wxid
                {
                    return;
                }
                if let Ok(Some((dev_id, dev_name))) = self.wx.get_cache_info(&session.wxid).await {
                    if !dev_id.is_empty() {
                        session.device_id = dev_id;
                    }
                    if !dev_name.is_empty() {
                        session.device_name = dev_name;
                    }
                }
                session.updated_at = now_ts;
                let _ = self.store.set_kv("account-owner", &session.wxid).await;
                let _ = self.store.save_session(&session).await;
                *self.active_wxid.write().await = Some(session.wxid.clone());
                self.wechat_connected_at
                    .store(now_ts, std::sync::atomic::Ordering::Relaxed);
                self.hb_failures
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.sync_failures
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.offline_alerted
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                crate::notify::wechat_online(true);
                if let Some(ref wui) = self.webui_state {
                    wui.publish_event(WebUiEvent::StatusChanged {
                        wechat_logged_in: true,
                    });
                }
                let _ = self.wx.enable_auto_heartbeat(&session.wxid).await;
                info!(wxid = %session.wxid, "WeChat session auto-recovered in background watchdog");
                let owner = self.owner_id();
                if owner != 0 {
                    let en = self.runtime_cfg.read().await.language.starts_with("en");
                    let _ = self
                        .tg
                        .send_message(
                            owner,
                            if en {
                                "🟢 <b>WeChat reconnected automatically</b>"
                            } else {
                                "🟢 <b>微信会话已自动恢复上线</b>"
                            },
                            &SendOptions::default(),
                        )
                        .await;
                }
                self.spawn_background_directory_sync(session.wxid);
            }
            return;
        };
        match self.wx.heartbeat_alive(&wxid).await {
            Ok(true) => {
                self.hb_failures
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.offline_alerted
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                crate::notify::wechat_online(true);
            }
            Ok(false) => {
                let n = self
                    .hb_failures
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1;
                if n >= 3 {
                    self.handle_wechat_session_loss(&wxid, "心跳检测失败，会话已失效")
                        .await;
                }
            }
            Err(err) => {
                let n = self
                    .hb_failures
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1;
                warn!(%err, failures = n, "WeChat heartbeat HTTP check failed");
                if n >= 5 {
                    self.handle_wechat_session_loss(&wxid, "连续心跳请求超时或服务端不可达")
                        .await;
                }
            }
        }
    }

    pub async fn sync_once(self: &Arc<Self>) {
        let Some(wxid) = self.active_wxid().await else {
            return;
        };
        match self.wx.sync_messages(&wxid).await {
            Ok(resp) if resp.code == 0 && resp.success => {
                self.sync_failures
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.offline_alerted
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                crate::notify::wechat_online(true);
                if let Some(msgs) = resp.data.and_then(|d| d.add_msgs) {
                    self.handle_raw_wechat_batch(&wxid, msgs).await;
                }
            }
            Ok(resp)
                if matches!(resp.code, -13 | -100)
                    || resp.message.contains("退出")
                    || resp.message.contains("下线")
                    || resp.message.contains("重新登录")
                    || resp.message.contains("未登录") =>
            {
                // Verify with heartbeat before declaring session lost (`v6` parity).
                if self.wx.heartbeat_alive(&wxid).await.unwrap_or(false) {
                    debug!(code = resp.code, "Sync returned auth-like error while HeartBeat is alive; keeping session online");
                    return;
                }
                let reason = format!("Sync code {}: {}", resp.code, resp.message);
                self.handle_wechat_session_loss(&wxid, &reason).await;
            }
            Ok(resp) => {
                let n = self
                    .sync_failures
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1;
                debug!(code = resp.code, msg = %resp.message, failures = n, "WeChat Sync non-zero response");
                if n >= 10 {
                    let reason = format!("Sync 连续异常({n}): {}", resp.message);
                    self.handle_wechat_session_loss(&wxid, &reason).await;
                }
            }
            Err(err) => {
                let n = self
                    .sync_failures
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1;
                warn!(%err, failures = n, "WeChat Sync HTTP call failed");
                if n >= 10 {
                    self.handle_wechat_session_loss(&wxid, "Sync 连续请求失败")
                        .await;
                }
            }
        }
    }

    pub async fn handle_raw_wechat_batch(&self, wxid: &str, msgs: Vec<RawAddMsg>) {
        for raw in msgs {
            // Skip WeChat internal status-notify / read-receipt / sync-op / HandOff / silent VoIP control messages (`v6:message-visibility.ts`).
            if matches!(raw.msg_type, 51 | 52 | 53 | 9999)
                || is_control_wechat_message(raw.msg_type, &raw.content.string)
            {
                continue;
            }
            if self.active_wxid.read().await.as_deref() != Some(wxid) {
                return;
            }
            if !self.mark_seen(&raw).await {
                continue;
            }
            let mut msg = normalize_add_msg(wxid, &raw);
            if msg.new_msg_id.is_empty() || msg.new_msg_id == "0" {
                msg.new_msg_id = format!(
                    "local:{}:{}:{}",
                    msg.conversation_id, msg.msg_id, msg.create_time
                );
            }
            let mention_detection =
                detect_wechat_self_mention(raw.msg_source.as_deref(), wxid);
            if let Err(err) = self
                .process_wechat_message(wxid, msg, mention_detection)
                .await
            {
                let mut seen = self.recent_ids.lock().await;
                let key = Self::seen_key(&raw);
                seen.0.remove(&key);
                seen.1.retain(|k| k != &key);
                error!(new_msg_id = %raw.new_msg_id, %err, "failed to process inbound WeChat message");
            }
        }
    }

    fn seen_key(raw: &RawAddMsg) -> String {
        if raw.new_msg_id != "0" && !raw.new_msg_id.is_empty() {
            raw.new_msg_id.clone()
        } else {
            format!(
                "{}:{}:{}:{}",
                raw.msg_id, raw.from_user_name.string, raw.to_user_name.string, raw.create_time
            )
        }
    }

    async fn mark_seen(&self, raw: &RawAddMsg) -> bool {
        let key = Self::seen_key(raw);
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

    fn dispatch_automation(
        &self,
        wui: &Arc<WebUiState>,
        ev: bridge_automation::V6Event,
        self_wxid: &str,
    ) {
        let wui_bg = Arc::clone(wui);
        let exec = WechatAutomationExecutor {
            tg: self.tg.clone(),
            bot_id: self.bot_id,
            wx: self.wx.clone(),
            store: Arc::clone(&self.store),
            webui_state: Arc::clone(wui),
            self_wxid: self_wxid.to_string(),
        };
        tokio::spawn(async move {
            wui_bg.hydrate_automation().await;
            let store_bg = Arc::clone(&wui_bg.store);
            let auto_bg = Arc::clone(&wui_bg.automation);
            wui_bg
                .automation
                .receive_event(ev, &exec, move |raw_json| {
                    let s = Arc::clone(&store_bg);
                    let a = Arc::clone(&auto_bg);
                    async move {
                        if let Err(err) = s.set_app_setting("automations", &raw_json).await {
                            warn!(%err, "failed to persist automation state to DB");
                        }
                        a.write_mirror_file(&crate::config::storage_root().join("automations.json"));
                    }
                })
                .await;
        });
    }

    async fn process_wechat_message(
        &self,
        self_wxid: &str,
        msg: CanonicalMessage,
        mention_detection: SelfMentionDetection,
    ) -> Result<()> {
        // Ignore empty-label internal protocol messages (e.g. MsgType 10002 functionmsg / red-dot)
        if matches!(&msg.content, MessageContent::Unsupported { label, .. } if label.trim().is_empty())
        {
            return Ok(());
        }
        if let MessageContent::Revoke { target_msg_id, .. } = &msg.content
            && !target_msg_id.is_empty()
            && target_msg_id != "0"
        {
            self.store
                .cancel_pending_message(&msg.conversation_id, target_msg_id)
                .await?;
            if let Some(ref wui) = self.webui_state
                && let Ok(Some(orig)) = self
                    .store
                    .get_inbox_by_remote(&msg.conversation_id, target_msg_id)
                    .await
            {
                wui.publish_event(WebUiEvent::Message {
                    message: Box::new(orig),
                });
            }
        }
        // Per-conversation echo barrier: wait for any in-flight TG->WeChat send on this
        // conversation to persist its receipt before checking `message_links` / `inbox`.
        if msg.is_self && !msg.conversation_id.is_empty() {
            let lock = self.conversation_send_lock(&msg.conversation_id).await;
            let _barrier = lock.lock().await;
        }
        // Backlog is valid. Replayed callbacks already delivered before restart
        // must not replay automation, interactive actions or Telegram delivery.
        if !msg.new_msg_id.is_empty()
            && msg.new_msg_id != "0"
            && let Some(link) = self.store.find_link_by_wx_msg_id(&msg.new_msg_id).await?
            && link.wx_conversation_id == msg.conversation_id
        {
            return Ok(());
        }
        if let MessageContent::Revoke { target_msg_id, .. } = &msg.content
            && !target_msg_id.is_empty()
        {
            // Suppress duplicate Telegram/inbox recall notice when `/revoke` or WebUI revoke
            // already delivered the Telegram recall notice for `target_msg_id` (`v6` parity).
            let already_synced = self
                .store
                .get_inbox_by_remote(&msg.conversation_id, target_msg_id)
                .await?
                .is_some_and(|t| t.revoke_telegram_status.as_deref() == Some("synced"));
            let notice_exists = self
                .store
                .get_inbox_by_remote(&msg.conversation_id, &format!("revoke:{target_msg_id}"))
                .await?
                .is_some();
            if already_synced || notice_exists {
                return Ok(());
            }
        }
        if let Some(row) = self
            .store
            .get_inbox_by_remote(&msg.conversation_id, &msg.new_msg_id)
            .await?
            && (row.revoke_status.as_deref() == Some("revoked")
                || matches!(
                    row.telegram_status.as_deref(),
                    Some("synced" | "unknown" | "queued" | "syncing" | "pending" | "failed")
                ))
        {
            return Ok(());
        }
        let rt_cfg = self.runtime_cfg.read().await.clone();
        // Historical startup cutoff (`v6:WechatClient.ts:599-602`): do not forward pre-login WeChat replay bursts
        // to Telegram, while still recording them in WebUI inbox as `excluded`.
        let login_cutoff = self
            .wechat_connected_at
            .load(std::sync::atomic::Ordering::Relaxed);
        if msg.create_time > 0
            && msg.create_time < login_cutoff - 5
            && !matches!(msg.content, MessageContent::FriendRequest { .. })
        {
            let sender_display = self.resolve_sender_name(self_wxid, &msg).await;
            let _ = self
                .record_inbox_message_with_status(
                    self_wxid,
                    &msg,
                    &sender_display,
                    msg.is_self,
                    None,
                    "excluded",
                )
                .await;
            return Ok(());
        }
        // Reconcile pending transfer receipts (pay_sub_type == 3) even when `self_message=false`,
        // strictly verifying own receipt + conversation + amount + transactionId + payer (`v6:TransferService.ts`).
        if let MessageContent::Transfer {
            pay_sub_type: 3,
            transfer_id,
            transaction_id,
            fee_desc,
            pay_memo,
            invalid_time,
            payer_username,
            receiver_username,
        } = &msg.content
        {
            let parsed_receipt = bridge_core::ParsedTransfer {
                transfer_id: transfer_id.clone(),
                transaction_id: transaction_id.clone(),
                fee_desc: fee_desc.clone(),
                pay_memo: pay_memo.clone(),
                pay_sub_type: 3,
                invalid_time: invalid_time.clone(),
                payer_username: payer_username.clone(),
                receiver_username: receiver_username.clone(),
            };
            let is_own_receipt = msg.is_self
                && msg.sender_id == self_wxid
                && receiver_username.trim() == self_wxid
                && parsed_receipt.is_received_receipt();
            if is_own_receipt {
                let tid_trim = transfer_id.trim();
                let tf_key = format!("tf-state:{self_wxid}:{tid_trim}");
                let existing_state = self
                    .store
                    .get_kv(&tf_key)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
                let fee_norm = fee_desc.trim().replace('￥', "¥");
                let receipt_payer = if !payer_username.trim().is_empty() {
                    payer_username.trim()
                } else if !msg.is_room {
                    msg.conversation_id.as_str()
                } else {
                    ""
                };
                let matches_existing = existing_state.as_ref().is_none_or(|st| {
                    let stored_conv = st
                        .get("conversation")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let stored_tx = st
                        .get("transactionId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let stored_payer = st.get("payer").and_then(|v| v.as_str()).unwrap_or("");
                    let stored_fee = st
                        .get("feeDesc")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .replace('￥', "¥");
                    (stored_conv.is_empty() || stored_conv == msg.conversation_id)
                        && (stored_tx.is_empty() || stored_tx == transaction_id.trim())
                        && (stored_payer.is_empty()
                            || receipt_payer.is_empty()
                            || stored_payer == receipt_payer)
                        && (stored_fee.is_empty() || stored_fee == fee_norm)
                });
                if matches_existing {
                    let mut state = existing_state.unwrap_or_else(|| serde_json::json!({}));
                    let summary = if fee_norm.is_empty() {
                        "✅ 已收款".to_string()
                    } else {
                        format!("✅ 已收款 {fee_norm}")
                    };
                    let mut target_tg = match (
                        state.get("chatId").and_then(|v| v.as_i64()),
                        state.get("msgId").and_then(|v| v.as_i64()),
                    ) {
                        (Some(cid), Some(mid)) if mid > 0 => Some((cid, mid)),
                        _ => None,
                    };
                    if target_tg.is_none()
                        && let Some(orig_wx_id) = state
                            .get("wxMsgId")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                        && let Ok(Some(link)) = self.store.find_link_by_wx_msg_id(orig_wx_id).await
                    {
                        target_tg = Some((link.tg_chat_id, link.tg_message_id));
                        state["chatId"] = serde_json::json!(link.tg_chat_id);
                        state["msgId"] = serde_json::json!(link.tg_message_id);
                    }
                    state["status"] = serde_json::json!("received");
                    state["detail"] = serde_json::json!(summary);
                    if !fee_norm.is_empty() {
                        state["feeDesc"] = serde_json::json!(fee_norm);
                    }
                    let _ = self.store.set_kv(&tf_key, &state.to_string()).await;
                    if let Some((cid, mid)) = target_tg {
                        let cb_data = if 7 + tid_trim.len() <= 64 {
                            format!("tfs:kv:{tid_trim}")
                        } else {
                            let st_tok = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::StatusAlert {
                                    text: summary.clone(),
                                },
                            );
                            format!("tfs:{st_tok}")
                        };
                        let _ = self
                            .tg
                            .edit_message_reply_markup(
                                cid,
                                mid,
                                Some(&InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback(&summary, cb_data),
                                ])),
                            )
                            .await;
                    }
                    let reserve_key = format!("transfer:{self_wxid}:{tid_trim}");
                    let _ = self.store.reserve_send(&reserve_key, &msg.conversation_id).await;
                    let _ = self.store.complete_send(&reserve_key, "received").await;
                }
            }
        }
        // Intercept inbound "New Friend Added" system notices even when `self_message=false`
        // (matching `v6:WechatFriendRemarkService.ts`), sending a profile card + `[✏️ 修改备注]`.
        if !msg.is_room
            && (!msg.conversation_id.contains('@') || msg.conversation_id.ends_with("@openim"))
            && !msg.conversation_id.starts_with("gh_")
            && msg.conversation_id != "app"
            && !msg.conversation_id.ends_with("@app")
            && msg.conversation_id != "filehelper"
            && msg.conversation_id != self_wxid
        {
            let maybe_notice = match &msg.content {
                MessageContent::Text { text } | MessageContent::Pat { text } => {
                    is_new_friend_added_notice(text).then(|| text.trim().to_string())
                }
                _ => None,
            };
            if let Some(notice_text) = maybe_notice
                && self
                    .is_official_account(self_wxid, &msg.conversation_id, false)
                    .await
                    == Some(false)
            {
                let sender_display = self.resolve_sender_name(self_wxid, &msg).await;
                let blacklisted = self
                    .store
                    .list_blacklist()
                    .await
                    .map(|bl| bl.iter().any(|e| e.wxid == msg.conversation_id))
                    .unwrap_or(false);
                if blacklisted {
                    let _ = self
                        .record_inbox_message_with_status(
                            self_wxid,
                            &msg,
                            &sender_display,
                            false,
                            None,
                            "excluded",
                        )
                        .await;
                    return Ok(());
                }
                let notice_inbox_id = self
                    .record_inbox_message(self_wxid, &msg, &sender_display, false, None)
                    .await;
                let existing = self.store.get_binding_by_wxid(&msg.conversation_id).await.ok().flatten();
                let resolved_binding = if let Some(b) = existing {
                    Some(b)
                } else if self.cfg.auto_create_group {
                    self.resolve_or_create_binding(self_wxid, &msg, Some(false), &rt_cfg)
                        .await
                        .ok()
                        .flatten()
                } else {
                    None
                };
                let target_route = match resolved_binding {
                    Some(b) if b.enabled => {
                        self.unarchive_if_needed(&b).await;
                        Some((b.tg_chat_id, b.tg_topic_id))
                    }
                    Some(_) => None,
                    None if self.cfg.auto_create_group => {
                        let owner_chat = if self.owner_id() != 0 {
                            self.owner_id()
                        } else {
                            rt_cfg.chat_id
                        };
                        (owner_chat != 0).then_some((owner_chat, None))
                    }
                    None => None,
                };
                if let Some((target_chat, target_topic)) = target_route {
                    let sent = self
                        .send_new_friend_card(
                            target_chat,
                            target_topic,
                            self_wxid,
                            &msg.conversation_id,
                            &notice_text,
                        )
                        .await;
                    if sent
                        && let Some(row_id) = notice_inbox_id
                        && let Ok(Some(mut row)) = self.store.get_inbox_message(row_id).await
                    {
                        row.telegram_status = Some("synced".into());
                        let _ = self.store.insert_inbox_message(&row).await;
                        if let Some(ref wui) = self.webui_state {
                            wui.publish_event(WebUiEvent::Message {
                                message: Box::new(row),
                            });
                        }
                    }
                }
                return Ok(());
            }
        }
        if msg.conversation_id.is_empty() {
            return Ok(());
        }
        let is_own_solitaire = matches!(msg.content, MessageContent::Solitaire { .. });
        let skip_self_tg = msg.is_self && !rt_cfg.self_message && !is_own_solitaire;
        // `v6:WechatClient.ts:650-653` unconditionally excludes `filehelper` from Telegram forwarding.
        let skip_filehelper_tg = msg.conversation_id == "filehelper";
        if skip_self_tg || skip_filehelper_tg {
            // Still persist mobile self-messages & filehelper entries to WebUI inbox (`excluded`), matching `v6`.
            let sender_display = self.resolve_sender_name(self_wxid, &msg).await;
            let _ = self
                .record_inbox_message_with_status(
                    self_wxid,
                    &msg,
                    &sender_display,
                    msg.is_self,
                    None,
                    "excluded",
                )
                .await;
            return Ok(());
        }

        // Friend verification requests (MsgType=37, conversation_id="fmessage") go directly to the
        // owner's private chat with an Accept button (never blocked by official-account VerifyFlag!).
        if let MessageContent::FriendRequest {
            from_username,
            from_nickname,
            content,
            encrypt_username,
            ticket,
            scene,
            ..
        } = &msg.content
        {
            let owner_chat = if self.owner_id() != 0 {
                self.owner_id()
            } else {
                rt_cfg.chat_id
            };
            if owner_chat != 0 {
                let en = rt_cfg.language.starts_with("en");
                let token = self.interactions.lock().await.register_callback(
                    PendingCallbackAction::FriendRequest {
                        from_username: from_username.clone(),
                        encrypt_username: encrypt_username.clone(),
                        ticket: ticket.clone(),
                        scene: *scene,
                        nickname: from_nickname.clone(),
                    },
                );
                // Persist friend request token in KV so Accept button survives restarts (`v6` parity).
                let fr_json = serde_json::json!({
                    "fromUsername": from_username,
                    "encryptUsername": encrypt_username,
                    "ticket": ticket,
                    "scene": scene,
                    "nickname": from_nickname,
                });
                let _ = self
                    .store
                    .set_kv(&format!("fr-pending:{token}"), &fr_json.to_string())
                    .await;
                let hello = if content.trim().is_empty() {
                    "—"
                } else {
                    content.trim()
                };
                let html = if en {
                    format!(
                        "👋 <b>{}</b> wants to add you as a friend\n\n<blockquote>{}</blockquote>",
                        escape_html(from_nickname),
                        escape_html(hello)
                    )
                } else {
                    format!(
                        "👋 <b>{}</b> 请求添加您为好友\n\n<blockquote>{}</blockquote>",
                        escape_html(from_nickname),
                        escape_html(hello)
                    )
                };
                let kb = InlineKeyboardMarkup::single_row(vec![
                    InlineButton::callback(
                        if en { "✅ Accept" } else { "✅ 接受" },
                        format!("fr:{token}"),
                    )
                    .with_style("success"),
                ]);
                let _ = self
                    .tg
                    .send_message(
                        owner_chat,
                        &html,
                        &SendOptions {
                            reply_markup: Some(kb),
                            ..Default::default()
                        },
                    )
                    .await;
            }
            return Ok(());
        }

        // Safely cache private @openim contact info without ever breaking group @openim messages
        // or wiping any existing stored remark/alias/avatar.
        if !msg.is_room && msg.sender_id.ends_with("@openim") {
            let push_nick =
                extract_openim_push_nick(msg.push_content.as_deref()).unwrap_or_default();
            let existing = self.store.get_contact(&msg.sender_id).await.ok().flatten();
            let nickname = if !push_nick.is_empty() {
                push_nick
            } else {
                existing
                    .as_ref()
                    .map(|c| c.nickname.clone())
                    .unwrap_or_default()
            };
            let remark = existing
                .as_ref()
                .map(|c| c.remark.clone())
                .unwrap_or_default();
            let alias = existing
                .as_ref()
                .map(|c| c.alias.clone())
                .unwrap_or_default();
            let avatar_url = existing
                .as_ref()
                .map(|c| c.avatar_url.clone())
                .unwrap_or_default();
            let _ = self
                .store
                .upsert_contact(&Contact {
                    wxid: msg.sender_id.clone(),
                    nickname,
                    remark,
                    alias,
                    avatar_url,
                    verify_flag: Some(0),
                    kind: ContactKind::Enterprise,
                    updated_at: Utc::now().timestamp(),
                })
                .await;
        }

        let sender_display = self.resolve_sender_name(self_wxid, &msg).await;

        // Exact v6 official-account filtering (`WechatClient.ts:654-666` &
        // `docs/official-account-classification.md`):
        // Uses server `VerifyFlag` (`(flag & 8) != 0`), NEVER username prefix guessing.
        // Returns 3-state `Option<bool>`: `Some(true)` = official, `Some(false)` = personal/enterprise/room,
        // `None` = unknown (VerifyFlag unavailable).
        let mut official = self
            .is_official_account(self_wxid, &msg.conversation_id, msg.is_room)
            .await;

        // Preserve legacy `@app` service-notice aggregation outside topic modes (`v6:WechatClient.ts:672`)
        // BEFORE blacklist check so blacklisting `"app"` reliably catches folded `@app` notices.
        let full_forum_enabled = self
            .forum_for(official != Some(false), msg.is_room, &rt_cfg.forum_topics_mode)
            .is_some();
        let mut msg = msg;
        if msg.conversation_id.contains("@app") && !(full_forum_enabled && official != Some(false))
        {
            msg.conversation_id = "app".into();
            official = Some(true);
        }

        // Evaluate Automation rules BEFORE blacklist / official / Telegram filtering (`v6:WechatClient.ts:612`)
        // so muted/blacklisted rooms remain silent in Telegram while JS automation scripts still execute.
        if !msg.is_self
            && msg.is_room
            && msg.create_time >= login_cutoff - 30
            && let Some(wui) = &self.webui_state
        {
            let v6_event = match &msg.content {
                MessageContent::Text { text } => Some(bridge_automation::V6Event {
                    id: msg.new_msg_id.clone(),
                    source: "wechat".into(),
                    account_id: self_wxid.to_string(),
                    group_id: msg.conversation_id.clone(),
                    topic_id: None,
                    event_type: "message.received".into(),
                    text: text.clone(),
                    sender: bridge_automation::V6Sender {
                        id: msg.sender_id.clone(),
                        name: sender_display.clone(),
                    },
                    timestamp: msg.create_time * 1000,
                    is_self: false,
                    solitaire: None,
                }),
                MessageContent::Solitaire {
                    raw_text, raw_xml, ..
                } => {
                    let native = bridge_core::parse_native_solitaire(raw_xml, self_wxid);
                    Some(bridge_automation::V6Event {
                        id: msg.new_msg_id.clone(),
                        source: "wechat".into(),
                        account_id: self_wxid.to_string(),
                        group_id: msg.conversation_id.clone(),
                        topic_id: None,
                        event_type: "solitaire.received".into(),
                        text: raw_text.clone(),
                        sender: bridge_automation::V6Sender {
                            id: msg.sender_id.clone(),
                            name: sender_display.clone(),
                        },
                        timestamp: msg.create_time * 1000,
                        is_self: false,
                        solitaire: Some(bridge_automation::V6SolitaireInfo {
                            id: native.id.clone(),
                            title: raw_text.clone(),
                            message_id: msg.new_msg_id.clone(),
                            entry_count: native.entry_count,
                            joined: Some(native.joined),
                        }),
                    })
                }
                _ => None,
            };
            if let Some(ev) = v6_event {
                self.dispatch_automation(wui, ev, self_wxid);
            }
        }

        // Check blacklist by conversation_id only (matching v6: never hide group messages just
        // because one sender is blacklisted privately), and record into WebUI inbox with
        // `telegram_status = "excluded"` BEFORE stopping Telegram delivery!
        let is_blacklisted = self
            .store
            .list_blacklist()
            .await
            .map(|bl| bl.iter().any(|e| e.wxid == msg.conversation_id))
            .unwrap_or(false);
        if is_blacklisted {
            let _ = self
                .record_inbox_message_with_status(
                    self_wxid,
                    &msg,
                    &sender_display,
                    false,
                    None,
                    "excluded",
                )
                .await;
            return Ok(());
        }

        // When `receivePublicAccount=false`, BOTH confirmed official AND unknown accounts are blocked;
        // persist to WebUI inbox with `telegram_status = "excluded"` (not stuck in `pending`).
        let skip_official = (official != Some(false) && !rt_cfg.receive_public_account)
            || (official == Some(true)
                && rt_cfg.only_receive_official_notify
                && !msg.raw_content.contains("<notify_msg"));

        // Always record into shared WebUI `inbox` table and push live SSE event
        // (works identically whether or not a Telegram binding exists).
        let inbox_row_id = if skip_official {
            self.record_inbox_message_with_status(
                self_wxid,
                &msg,
                &sender_display,
                false,
                None,
                "excluded",
            )
            .await
        } else {
            self.record_inbox_message(self_wxid, &msg, &sender_display, false, None)
                .await
        };

        if skip_official {
            debug!(
                conv = %msg.conversation_id,
                ?official,
                "skipping official/unclassified account message per receivePublicAccount/onlyReceiveOfficialNotify"
            );
            return Ok(());
        }

        let Some(binding) = self
            .resolve_or_create_binding(self_wxid, &msg, official, &rt_cfg)
            .await?
        else {
            debug!(conv = %msg.conversation_id, "no Telegram binding for conversation; skipping");
            return Ok(());
        };
        if !binding.enabled {
            if let Some(id) = inbox_row_id
                && let Ok(Some(mut row)) = self.store.get_inbox_message(id).await
            {
                row.telegram_status = Some("excluded".into());
                let _ = self.store.insert_inbox_message(&row).await;
            }
            return Ok(());
        }

        if !matches!(msg.content, MessageContent::Revoke { .. }) {
            self.unarchive_if_needed(&binding).await;
        }
        // Resolve Telegram native reply target up-front so sender-streak collapse knows
        // whether this message is a native reply (and inbound WeChat revokes reply natively
        // without destroying the original saved Telegram message, matching `v6:telegram-recall.ts`).
        let mut target_tg_chat_id = binding.tg_chat_id;
        let mut target_tg_topic_id = binding.tg_topic_id;
        let mut reply_to_tg = None;
        match &msg.content {
            MessageContent::Quote { refer_msg_id, .. } if !refer_msg_id.is_empty() => {
                if let Ok(Some(link)) = self.store.find_link_by_wx_msg_id(refer_msg_id).await
                    && link.tg_chat_id == binding.tg_chat_id
                    && link.tg_topic_id == binding.tg_topic_id
                {
                    reply_to_tg = Some(link.tg_message_id);
                }
            }
            MessageContent::Revoke { target_msg_id, .. } if !target_msg_id.is_empty() => {
                if let Ok(Some(link)) = self.store.find_link_by_wx_msg_id(target_msg_id).await
                    && link.wx_conversation_id == msg.conversation_id
                {
                    // Follow the original delivered chat/topic if the route was folded/extracted since delivery (`v6` parity).
                    target_tg_chat_id = link.tg_chat_id;
                    target_tg_topic_id = link.tg_topic_id;
                    reply_to_tg = Some(link.tg_message_id);
                }
            }
            _ => {}
        }

        let raw_prefix = self
            .sender_label(
                msg.is_room,
                official == Some(true),
                msg.is_self,
                &sender_display,
                &binding.title,
                &msg.sender_id,
            )
            .await;
        // Match `v6:TelegramSenderStreak`: evaluate and update consecutive sender collapsing at
        // actual Telegram delivery time (not ingest time), exclude rich/card payloads (`ChatRecord`,
        // `OfficialArticles`, `RedPacket`), and reset streak on headerless/boundary payloads (`Sticker`,
        // `FriendCard`, `Location`, `Pat`, `Revoke`).
        let resets_streak = matches!(
            msg.content,
            MessageContent::Sticker { .. }
                | MessageContent::FriendCard { .. }
                | MessageContent::Location { .. }
                | MessageContent::Pat { .. }
                | MessageContent::Revoke { .. }
        );
        let has_sender_prefix = !raw_prefix.is_empty();
        let streak_collapsible = has_sender_prefix
            && !resets_streak
            && !matches!(
                msg.content,
                MessageContent::FriendRequest { .. }
                    | MessageContent::ChatRecord { .. }
                    | MessageContent::OfficialArticles { .. }
                    | MessageContent::RedPacket { .. }
            );
        let streak_meta = bridge_core::DeliveryStreakMeta {
            sender_id: msg.sender_id.clone(),
            prefix: raw_prefix.clone(),
            collapsible: streak_collapsible,
            resets: resets_streak,
            has_header: has_sender_prefix && !resets_streak,
        };
        let prefix = raw_prefix;
        let self_mention_names = if msg.is_room
            && (mention_detection.mentioned_self || mention_detection.mentioned_all)
        {
            self.resolve_self_mention_names(self_wxid, &msg.conversation_id)
                .await
        } else {
            Vec::new()
        };
        let owner_for_mention = self.owner_id();
        let link_mentions = |escaped_body: String| -> String {
            if msg.is_room && (mention_detection.mentioned_self || mention_detection.mentioned_all)
            {
                let name_refs: Vec<&str> = self_mention_names.iter().map(String::as_str).collect();
                link_wechat_self_mentions_html(
                    &escaped_body,
                    owner_for_mention,
                    &name_refs,
                    &mention_detection,
                )
            } else {
                escaped_body
            }
        };
        let template = self
            .template("MESSAGE_DISPLAY", "#[identity]#[br]#[body]")
            .await;
        let with_prefix = |body: &str| {
            crate::templates::body(
                if template.trim().is_empty() {
                    "#[identity]#[br]#[body]"
                } else {
                    &template
                },
                &prefix,
                body,
                &sender_display,
            )
        };
        let payload = match &msg.content {
            MessageContent::Text { text } => {
                let body = link_mentions(escape_html(text));
                TelegramDeliveryPayload::HtmlText {
                    html: with_prefix(&body),
                    buttons: Vec::new(),
                    enable_link_preview: contains_http_url(text),
                    raw_wechat_content: true,
                }
            }
            MessageContent::Solitaire {
                title, raw_text, ..
            } => {
                let mut buttons = Vec::new();
                if !msg.new_msg_id.trim().is_empty() && msg.new_msg_id.trim().parse::<u64>().is_ok()
                {
                    let mut guard = self.interactions.lock().await;
                    let tok = guard.register_callback(PendingCallbackAction::SolitaireJoin {
                        to_wxid: msg.conversation_id.clone(),
                        new_msg_id: msg.new_msg_id.clone(),
                        title: title.clone(),
                    });
                    guard.latest_solitaire.insert(
                        (binding.tg_chat_id, binding.tg_topic_id),
                        (
                            msg.conversation_id.clone(),
                            msg.new_msg_id.clone(),
                            title.clone(),
                        ),
                    );
                    let en = rt_cfg.language.starts_with("en");
                    buttons.push(vec![
                        OutboxButton {
                            text: if en { "🙋 Join solitaire" } else { "🙋 参与接龙" }.into(),
                            callback_data: Some(format!("sl:{tok}")),
                            url: None,
                            copy_text: None,
                            style: Some("primary".into()),
                        },
                        OutboxButton {
                            text: if en { "✏️ Custom" } else { "✏️ 自定义" }.into(),
                            callback_data: Some(format!("slc:{tok}")),
                            url: None,
                            copy_text: None,
                            style: None,
                        },
                    ]);
                }
                let body = link_mentions(escape_html(raw_text));
                TelegramDeliveryPayload::HtmlText {
                    html: with_prefix(&body),
                    buttons,
                    enable_link_preview: false,
                    raw_wechat_content: true,
                }
            }
            MessageContent::Quote {
                text,
                refer_sender_id,
                refer_sender_name,
                refer_content,
                ..
            } => {
                let reply_html = link_mentions(escape_html(text));
                let body = if reply_to_tg.is_some() {
                    reply_html
                } else {
                    let is_self_refer = !refer_sender_id.trim().is_empty()
                        && refer_sender_id.trim() == self_wxid;
                    let resolved_refer = if is_self_refer && !msg.is_room {
                        "我".to_string()
                    } else if msg.is_room
                        || !self
                            .template("CONTACT_MESSAGE_GROUP", "")
                            .await
                            .trim()
                            .is_empty()
                    {
                        self.resolve_quote_sender_name(&msg, refer_sender_id, refer_sender_name)
                            .await
                    } else {
                        String::new()
                    };
                    let custom_quote = self
                        .format_quote_display(&resolved_refer, refer_content, &reply_html)
                        .await;
                    if let Some(rendered) = custom_quote {
                        rendered
                    } else {
                        let q = format_quote_html(&resolved_refer, &escape_html(refer_content));
                        format!("{q}\n{reply_html}")
                    }
                };
                TelegramDeliveryPayload::HtmlText {
                    html: with_prefix(&body),
                    buttons: Vec::new(),
                    enable_link_preview: contains_http_url(text)
                        || contains_http_url(refer_content),
                    raw_wechat_content: true,
                }
            }
            MessageContent::ChatRecord { record, .. } => {
                // Pre-check rich/compat & size limits BEFORE downloading inline previews + enforce
                // v6 budgets (<=150 rows, <=30k rich HTML, max 6 embedded from up to 12 candidates,
                // 512px emoji / 1280px photo, <=3 MiB per preview, <=12 MiB total).
                let display_opt = (!template.trim().is_empty()).then_some(template.as_str());
                let prefix_opt = (!prefix.is_empty()).then_some(prefix.as_str());
                let allow_rich_previews = self.cfg.rich_messages_enabled
                    && !self.compatible_display(binding.tg_chat_id).await
                    && !self.tg.is_rich_rejected(binding.tg_chat_id)
                    && record.entries.len() <= 150
                    && bridge_core::try_render_record_rich_html_with_display(
                        record,
                        &HashSet::new(),
                        prefix_opt,
                        display_opt,
                    )
                    .is_some();
                let mut inline_photos = Vec::new();
                let mut embedded_ids = HashSet::new();
                if allow_rich_previews {
                    let mut total_preview_bytes = 0usize;
                    for att in record
                        .attachments
                        .iter()
                        .filter(|a| a.kind == "image" || a.kind == "emoji")
                        .take(12)
                    {
                        if inline_photos.len() >= 6 || total_preview_bytes >= 12 * 1024 * 1024 {
                            break;
                        }
                        let raw_opt = if att.kind == "emoji" {
                            let cdn_res = if !att.cdn_url.is_empty()
                                && !att.cdn_key.is_empty()
                                && !att.cdn_url.starts_with("http://")
                                && !att.cdn_url.starts_with("https://")
                            {
                                self.wx
                                    .cdn_download_record_image(
                                        self_wxid,
                                        &att.cdn_key,
                                        &att.cdn_url,
                                        &att.data_id,
                                        att.data_len,
                                        &att.full_md5,
                                    )
                                    .await
                                    .ok()
                                    .filter(|b| {
                                        !b.is_empty()
                                            && b.len() <= 5 * 1024 * 1024
                                            && wechat_pad::aes128::has_plain_image_magic(b)
                                    })
                            } else {
                                None
                            };
                            match cdn_res {
                                Some(b) => Some(b),
                                None => self
                                    .wx
                                    .download_emoji_candidates(
                                        self_wxid,
                                        &att.full_md5,
                                        &att.cdn_url,
                                        &att.encrypt_url,
                                        &att.cdn_key,
                                        &att.tp_url,
                                        &att.auth_key,
                                        &att.extern_url,
                                        &att.thumb_url,
                                    )
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty() && b.len() <= 5 * 1024 * 1024),
                            }
                        } else {
                            self.wx
                                .cdn_download_record_image(
                                    self_wxid,
                                    &att.cdn_key,
                                    &att.cdn_url,
                                    &att.data_id,
                                    att.data_len,
                                    &att.full_md5,
                                )
                                .await
                                .ok()
                                .filter(|b| !b.is_empty() && b.len() <= 5 * 1024 * 1024)
                        };
                        let jpeg_res = raw_opt.as_deref().and_then(|raw_img| {
                            if att.kind == "emoji" {
                                bridge_media::prepare_record_preview_jpeg_bounded(raw_img, 512).ok()
                            } else {
                                prepare_record_preview_jpeg(raw_img).ok()
                            }
                        });
                        if let Some(jpeg) = jpeg_res
                            && jpeg.len() <= 3 * 1024 * 1024
                            && total_preview_bytes + jpeg.len() <= 12 * 1024 * 1024
                        {
                            total_preview_bytes += jpeg.len();
                            embedded_ids.insert(att.id.clone());
                            inline_photos.push(InlinePhotoPayload {
                                id: att.id.clone(),
                                file_name: format!("img_{}.jpg", att.id),
                                data_b64: B64.encode(&jpeg),
                            });
                        }
                    }
                }
                let rich_html_opt = if allow_rich_previews {
                    bridge_core::try_render_record_rich_html_with_display(
                        record,
                        &embedded_ids,
                        prefix_opt,
                        display_opt,
                    )
                    .filter(|h| h.len() <= 32_000 && bridge_core::visible_utf16_len(h) <= 32_768)
                } else {
                    None
                };
                let rich_html = rich_html_opt.clone().unwrap_or_default();
                let compat_html = with_prefix(&bridge_core::render_record_compat_html_with_display(
                    record,
                    display_opt,
                ));
                let build_record_buttons = |hide_embedded: bool| -> Vec<Vec<OutboxButton>> {
                    let Some(row) = inbox_row_id else {
                        return Vec::new();
                    };
                    let candidates: Vec<(usize, &bridge_core::RecordAttachmentRef)> = record
                        .attachments
                        .iter()
                        .enumerate()
                        .filter(|(_, att)| !(hide_embedded && embedded_ids.contains(&att.id)))
                        .take(50)
                        .collect();
                    let mut totals: HashMap<&str, usize> = HashMap::new();
                    for (_, att) in &candidates {
                        *totals.entry(att.kind.as_str()).or_insert(0) += 1;
                    }
                    let mut seen: HashMap<&str, usize> = HashMap::new();
                    candidates
                        .into_iter()
                        .map(|(n, att)| {
                            let seq = {
                                let c = seen.entry(att.kind.as_str()).or_insert(0);
                                *c += 1;
                                *c
                            };
                            let many = totals.get(att.kind.as_str()).copied().unwrap_or(0) > 1;
                            let label = match att.kind.as_str() {
                                "image" => {
                                    if many {
                                        format!("📥 下载图片 {seq}")
                                    } else {
                                        "📥 下载图片".into()
                                    }
                                }
                                "emoji" => {
                                    if many {
                                        format!("📥 下载表情 {seq}")
                                    } else {
                                        "📥 下载表情".into()
                                    }
                                }
                                "video" => {
                                    if many {
                                        format!("📥 下载视频 {seq}")
                                    } else {
                                        "📥 下载视频".into()
                                    }
                                }
                                _ => {
                                    let short: String =
                                        att.file_name.trim().chars().take(24).collect();
                                    if !short.is_empty() {
                                        format!("📥 下载文件 {short}")
                                    } else if many {
                                        format!("📥 下载文件 {seq}")
                                    } else {
                                        "📥 下载文件".into()
                                    }
                                }
                            };
                            vec![OutboxButton {
                                text: label,
                                callback_data: Some(format!("record:{row}:{n}")),
                                url: None,
                                copy_text: None,
                                style: Some("primary".into()),
                            }]
                        })
                        .collect()
                };
                let mut nested_btns = Vec::new();
                if !record.nested_records.is_empty() {
                    let mut inter = self.interactions.lock().await;
                    for (idx, nr) in record.nested_records.iter().take(6).enumerate() {
                        let cb_data = if let Some(row_id) = inbox_row_id {
                            format!("chrn:row:{row_id}:{idx}")
                        } else {
                            let tok = inter.register_callback(PendingCallbackAction::NestedRecord {
                                title: nr.title.clone(),
                                raw_xml: nr.raw_xml.clone(),
                                conversation: msg.conversation_id.clone(),
                            });
                            format!("chrn:{tok}")
                        };
                        let short: String = nr.title.chars().take(22).collect();
                        nested_btns.push(vec![OutboxButton {
                            text: format!("{}展开聊天记录 · {short}", telegram::bot_ui_prefix("📂 ")),
                            callback_data: Some(cb_data),
                            url: None,
                            copy_text: None,
                            style: Some("primary".into()),
                        }]);
                    }
                }
                let hide_embedded = self.cfg.rich_messages_enabled
                    && !rich_html.is_empty()
                    && !inline_photos.is_empty();
                let mut buttons = build_record_buttons(hide_embedded);
                let mut fallback_buttons = build_record_buttons(false);
                buttons.extend(nested_btns.iter().cloned());
                fallback_buttons.extend(nested_btns);
                TelegramDeliveryPayload::RichRecord {
                    buttons,
                    fallback_buttons,
                    rich_html,
                    compat_html,
                    inline_photos,
                }
            }
            MessageContent::Image {
                aes_key,
                cdn_url,
                hd_url,
                thumb_url,
                hd_length,
                tp_url,
                tp_mid_url,
                tp_thumb_url,
                tp_thumb_aes_key,
                tp_auth_key,
                length,
                ..
            } => {
                let mut downloaded: Result<Vec<u8>> = Err(anyhow::anyhow!("not downloaded yet"));
                // 1. WeCom / Enterprise `tp*` fallback chain: HD (when !compression) -> Mid -> Thumb (`v6` parity).
                if !tp_auth_key.is_empty() {
                    let mut tp_candidates: Vec<(&str, &str)> = Vec::new();
                    if !rt_cfg.compression && !tp_url.is_empty() {
                        tp_candidates.push((tp_url.as_str(), aes_key.as_str()));
                    }
                    if !tp_mid_url.is_empty() {
                        tp_candidates.push((tp_mid_url.as_str(), aes_key.as_str()));
                    }
                    if rt_cfg.compression && !tp_url.is_empty() {
                        tp_candidates.push((tp_url.as_str(), aes_key.as_str()));
                    }
                    if !tp_thumb_url.is_empty() {
                        let thumb_key = if !tp_thumb_aes_key.is_empty() {
                            tp_thumb_aes_key.as_str()
                        } else {
                            aes_key.as_str()
                        };
                        tp_candidates.push((tp_thumb_url.as_str(), thumb_key));
                    }
                    for (u, k) in tp_candidates {
                        if let Ok(b) = self.wx.download_tp_media(u, tp_auth_key, k, false).await
                            && !b.is_empty()
                        {
                            downloaded = Ok(b);
                            break;
                        }
                    }
                }
                // 2. Standard CDN fallback chain: HD (when !compression) -> Mid -> Thumb (`v6` parity).
                if downloaded.is_err() && !aes_key.is_empty() {
                    let mut cdn_candidates: Vec<&str> = Vec::new();
                    if !rt_cfg.compression && !hd_url.is_empty() {
                        cdn_candidates.push(hd_url.as_str());
                    }
                    if !cdn_url.is_empty() {
                        cdn_candidates.push(cdn_url.as_str());
                    }
                    if rt_cfg.compression && !hd_url.is_empty() {
                        cdn_candidates.push(hd_url.as_str());
                    }
                    if !thumb_url.is_empty() {
                        cdn_candidates.push(thumb_url.as_str());
                    }
                    for u in cdn_candidates {
                        if let Ok(b) = self.wx.cdn_download_image(self_wxid, aes_key, u).await
                            && !b.is_empty()
                        {
                            downloaded = Ok(b);
                            break;
                        }
                    }
                }
                // 3. Pad `/Tools/DownloadImg` fallback with matching length (HD vs mid).
                if downloaded.is_err() {
                    let dl_to = if !msg.is_room && !msg.is_self {
                        self_wxid
                    } else {
                        &msg.conversation_id
                    };
                    let want_hd = !rt_cfg.compression && *hd_length > 0 && *hd_length >= *length;
                    let dl_len = if want_hd { *hd_length } else { *length };
                    downloaded = self
                        .wx
                        .download_image(self_wxid, dl_to, msg.msg_id, dl_len)
                        .await;
                    if let Err(ref err) = downloaded
                        && err.to_string().contains("(-13)")
                        && let Ok(reauth) = self.wx.twice_auto_auth(self_wxid).await
                        && reauth.code == 0
                        && reauth.success
                    {
                        debug!(wxid = %self_wxid, "recovered -13 session via TwiceAutoAuth, retrying image download");
                        downloaded = self
                            .wx
                            .download_image(self_wxid, dl_to, msg.msg_id, dl_len)
                            .await;
                    }
                    if downloaded.is_err() && want_hd && *length > 0 && *length != dl_len {
                        downloaded = self
                            .wx
                            .download_image(self_wxid, dl_to, msg.msg_id, *length)
                            .await;
                    }
                    if downloaded.is_err() && dl_to != msg.conversation_id {
                        downloaded = self
                            .wx
                            .download_image(self_wxid, &msg.conversation_id, msg.msg_id, *length)
                            .await;
                    }
                    if downloaded.is_err() && dl_to != self_wxid {
                        downloaded = self
                            .wx
                            .download_image(self_wxid, self_wxid, msg.msg_id, *length)
                            .await;
                    }
                }
                if downloaded.is_err() && !aes_key.is_empty() && !cdn_url.is_empty() {
                    downloaded = self
                        .wx
                        .cdn_download_media(self_wxid, 2, aes_key, cdn_url, *length, "")
                        .await;
                }
                match downloaded {
                    Ok(bytes) if !bytes.is_empty() => {
                        self.attach_media_to_inbox(inbox_row_id, &bytes).await;
                        TelegramDeliveryPayload::Photo {
                            caption_html: (!prefix.is_empty()).then_some(prefix),
                            file_name: format!("{}.jpg", msg.new_msg_id),
                            data_b64: B64.encode(&bytes),
                            buttons: Vec::new(),
                        }
                    }
                    Err(err) => {
                        warn!(%err, msg_id = msg.msg_id, len = *length, "failed to download WeChat image");
                        let cb_key = if let Some(row_id) = inbox_row_id {
                            format!("wmr:row:{row_id}")
                        } else {
                            let tok = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::MediaRetry {
                                    conversation: msg.conversation_id.clone(),
                                    kind: "image".into(),
                                    raw_msg_id: msg.msg_id,
                                    raw_xml: msg.raw_content.clone(),
                                    prefix_html: prefix.clone(),
                                },
                            );
                            format!("wmr:{tok}")
                        };
                        TelegramDeliveryPayload::HtmlText {
                            html: with_prefix("[图片]\n下载失败，可点击下方按钮重试。"),
                            buttons: vec![vec![OutboxButton {
                                text: "🔄 重试下载".into(),
                                callback_data: Some(cb_key),
                                url: None,
                                copy_text: None,
                                style: Some("primary".into()),
                            }]],
                            enable_link_preview: false,
                            raw_wechat_content: false,
                        }
                    }
                    Ok(_) => TelegramDeliveryPayload::HtmlText {
                        html: with_prefix("[图片]"),
                        buttons: Vec::new(),
                        enable_link_preview: false,
                        raw_wechat_content: false,
                    },
                }
            }
            MessageContent::Voice {
                duration_ms,
                buf_id,
                length,
                ..
            } => {
                // Register manual `🎙 微信语音转文字` inline button (v6 WechatVoiceButton parity).
                // When `auto_transcript` is enabled, we also kick off async transcription right after
                // voice delivery so audio arrives immediately without a 20s stall!
                let mut voice_buttons = Vec::new();
                if !msg.new_msg_id.is_empty() && msg.new_msg_id.parse::<i64>().is_ok_and(|v| v > 0)
                {
                    let cb_data = if let Some(row_id) = inbox_row_id {
                        // Deterministic DB row ID survives bridge restarts (`v6` parity).
                        format!("wvt:{row_id}")
                    } else {
                        let tok = self.interactions.lock().await.register_callback(
                            PendingCallbackAction::VoiceTranscript {
                                talker: msg.conversation_id.clone(),
                                new_msg_id: msg.new_msg_id.clone(),
                                inbox_row_id,
                            },
                        );
                        format!("wvt:{tok}")
                    };
                    voice_buttons.push(vec![OutboxButton {
                        text: "🎙 微信语音转文字".into(),
                        callback_data: Some(cb_data),
                        url: None,
                        copy_text: None,
                        style: Some("primary".into()),
                    }]);
                }
                let auto_talker = (rt_cfg.auto_transcript && !msg.new_msg_id.is_empty())
                    .then(|| msg.conversation_id.clone());
                let voice_from = if !msg.sender_id.is_empty() {
                    msg.sender_id.as_str()
                } else {
                    msg.conversation_id.as_str()
                };
                let mut dl_res = self
                    .wx
                    .download_voice(self_wxid, voice_from, msg.msg_id, buf_id, *length)
                    .await;
                if !matches!(&dl_res, Ok(b) if !b.is_empty()) && voice_from != msg.conversation_id {
                    dl_res = self
                        .wx
                        .download_voice(self_wxid, &msg.conversation_id, msg.msg_id, buf_id, *length)
                        .await;
                }
                match dl_res {
                    Ok(raw_voice) if !raw_voice.is_empty() => {
                        match self.media.wechat_voice_to_ogg(&raw_voice).await {
                            Ok(ogg) => {
                                self.attach_media_to_inbox(inbox_row_id, &ogg).await;
                                TelegramDeliveryPayload::Voice {
                                    caption_html: (!prefix.is_empty()).then_some(prefix),
                                    file_name: format!("{}.ogg", msg.new_msg_id),
                                    duration_sec: Some((*duration_ms / 1000).max(1)),
                                    data_b64: B64.encode(&ogg),
                                    buttons: voice_buttons,
                                    auto_transcript_talker: auto_talker,
                                    auto_transcript_inbox_id: inbox_row_id,
                                }
                            }
                            Err(err) => {
                                warn!(%err, "failed to transcode WeChat voice to OGG");
                                let retry_cb = if let Some(row_id) = inbox_row_id {
                                    format!("wmr:row:{row_id}")
                                } else {
                                    let tok = self.interactions.lock().await.register_callback(
                                        PendingCallbackAction::MediaRetry {
                                            conversation: msg.conversation_id.clone(),
                                            kind: "voice".into(),
                                            raw_msg_id: msg.msg_id,
                                            raw_xml: msg.raw_content.clone(),
                                            prefix_html: prefix.clone(),
                                        },
                                    );
                                    format!("wmr:{tok}")
                                };
                                let mut btns = voice_buttons;
                                btns.push(vec![OutboxButton {
                                    text: "🔄 重试下载".into(),
                                    callback_data: Some(retry_cb),
                                    url: None,
                                    copy_text: None,
                                    style: Some("primary".into()),
                                }]);
                                TelegramDeliveryPayload::HtmlText {
                                    html: with_prefix(&format!(
                                        "[语音] {}\"\n下载失败，可点击下方按钮重试。",
                                        (*duration_ms / 1000).max(1)
                                    )),
                                    buttons: btns,
                                    enable_link_preview: false,
                                    raw_wechat_content: false,
                                }
                            }
                        }
                    }
                    _ => {
                        let retry_cb = if let Some(row_id) = inbox_row_id {
                            format!("wmr:row:{row_id}")
                        } else {
                            let tok = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::MediaRetry {
                                    conversation: msg.conversation_id.clone(),
                                    kind: "voice".into(),
                                    raw_msg_id: msg.msg_id,
                                    raw_xml: msg.raw_content.clone(),
                                    prefix_html: prefix.clone(),
                                },
                            );
                            format!("wmr:{tok}")
                        };
                        let mut btns = voice_buttons;
                        btns.push(vec![OutboxButton {
                            text: "🔄 重试下载".into(),
                            callback_data: Some(retry_cb),
                            url: None,
                            copy_text: None,
                            style: Some("primary".into()),
                        }]);
                        TelegramDeliveryPayload::HtmlText {
                            html: with_prefix(&format!(
                                "[语音] {}\"\n下载失败，可点击下方按钮重试。",
                                (*duration_ms / 1000).max(1)
                            )),
                            buttons: btns,
                            enable_link_preview: false,
                            raw_wechat_content: false,
                        }
                    }
                }
            }
            MessageContent::Video {
                duration_sec,
                length,
                width,
                height,
                thumb_b64,
                aes_key,
                cdn_url,
                tp_url,
                tp_auth_key,
                ..
            } => {
                let mut downloaded: Result<Vec<u8>> = Err(anyhow::anyhow!("not downloaded yet"));
                if !tp_url.is_empty() && !tp_auth_key.is_empty() {
                    downloaded = self
                        .wx
                        .download_tp_media(tp_url, tp_auth_key, aes_key, false)
                        .await;
                }
                if downloaded.is_err() {
                    let dl_to = if !msg.is_room && !msg.is_self {
                        self_wxid
                    } else {
                        &msg.conversation_id
                    };
                    downloaded = self
                        .wx
                        .download_video(self_wxid, dl_to, msg.msg_id, *length)
                        .await;
                    if downloaded.is_err() && dl_to != msg.conversation_id {
                        downloaded = self
                            .wx
                            .download_video(self_wxid, &msg.conversation_id, msg.msg_id, *length)
                            .await;
                    }
                }
                if downloaded.is_err() && !aes_key.is_empty() && !cdn_url.is_empty() {
                    downloaded = self
                        .wx
                        .cdn_download_media(self_wxid, 4, aes_key, cdn_url, *length, "")
                        .await;
                }
                match downloaded {
                    Ok(bytes) if !bytes.is_empty() => {
                        self.attach_media_to_inbox(inbox_row_id, &bytes).await;
                        let (probed_w, probed_h, probed_dur) =
                            match self.media.probe_video_info(&bytes).await {
                                Some((w, h, d)) => (Some(w), Some(h), d),
                                None => (None, None, None),
                            };
                        // Prefer WeChat XML `cdnthumbwidth`/`cdnthumbheight` over raw container dims for rotated portrait videos (`v6` parity).
                        let final_w = (*width > 0).then_some(*width).or(probed_w);
                        let final_h = (*height > 0).then_some(*height).or(probed_h);
                        let final_dur = (*duration_sec > 0)
                            .then_some(*duration_sec)
                            .or(probed_dur);
                        let raw_thumb = (!thumb_b64.is_empty())
                            .then(|| B64.decode(thumb_b64).ok())
                            .flatten()
                            .filter(|b| !b.is_empty());
                        // Prefer WeChat inline thumb (`v6:VideoCover.ts`) before spawning ffmpeg.
                        let cover_jpeg = match raw_thumb
                            .as_deref()
                            .and_then(bridge_media::prepare_video_cover_jpeg)
                        {
                            Some(hd) => Some(hd),
                            None => self
                                .media
                                .extract_video_cover_jpeg(&bytes)
                                .await
                                .ok()
                                .or_else(|| raw_thumb.clone()),
                        };
                        let thumb_jpeg = cover_jpeg
                            .as_deref()
                            .or(raw_thumb.as_deref())
                            .and_then(bridge_media::prepare_video_thumb_jpeg);
                        if bytes.len() > BOT_API_UPLOAD_SAFE_BYTES
                            && self.bot_mtproto.is_some()
                            && let Ok(sid) = Ok::<String, anyhow::Error>(uuid::Uuid::new_v4().to_string())
                            && let Ok(path) = spool_path(&sid)
                            && tokio::fs::create_dir_all(path.parent().unwrap()).await.is_ok()
                            && tokio::fs::write(&path, &bytes).await.is_ok()
                        {
                            TelegramDeliveryPayload::SpoolVideo {
                                caption_html: (!prefix.is_empty()).then_some(prefix),
                                file_name: format!("{}.mp4", msg.new_msg_id),
                                spool_id: sid,
                                duration_sec: final_dur,
                                width: final_w,
                                height: final_h,
                                thumb_b64: thumb_jpeg.or(cover_jpeg).map(|t| B64.encode(t)),
                            }
                        } else {
                            TelegramDeliveryPayload::Video {
                                caption_html: (!prefix.is_empty()).then_some(prefix),
                                file_name: format!("{}.mp4", msg.new_msg_id),
                                duration_sec: final_dur,
                                width: final_w,
                                height: final_h,
                                thumb_b64: thumb_jpeg.map(|t| B64.encode(t)),
                                cover_b64: cover_jpeg.map(|c| B64.encode(c)),
                                data_b64: B64.encode(&bytes),
                            }
                        }
                    }
                    _ => {
                        let cb_key = if let Some(row_id) = inbox_row_id {
                            format!("wmr:row:{row_id}")
                        } else {
                            let tok = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::MediaRetry {
                                    conversation: msg.conversation_id.clone(),
                                    kind: "video".into(),
                                    raw_msg_id: msg.msg_id,
                                    raw_xml: msg.raw_content.clone(),
                                    prefix_html: prefix.clone(),
                                },
                            );
                            format!("wmr:{tok}")
                        };
                        TelegramDeliveryPayload::HtmlText {
                            html: with_prefix(&format!("[视频] {duration_sec}s\n下载失败，可点击下方按钮重试。")),
                            buttons: vec![vec![OutboxButton {
                                text: "🔄 重试下载".into(),
                                callback_data: Some(cb_key),
                                url: None,
                                copy_text: None,
                                style: Some("primary".into()),
                            }]],
                            enable_link_preview: false,
                            raw_wechat_content: false,
                        }
                    }
                }
            }
            MessageContent::File {
                title,
                attach_id,
                total_len,
                aes_key,
                cdn_url,
                tp_url,
                tp_auth_key,
                ..
            } => {
                let display_title = if title.trim().is_empty() {
                    "未命名文件"
                } else {
                    title.trim()
                };
                let size_str = format_byte_size(*total_len);
                let cb_key = if let Some(row_id) = inbox_row_id {
                    format!("wfd:row:{row_id}")
                } else {
                    let tok = self.interactions.lock().await.register_callback(
                        PendingCallbackAction::FileDownload {
                            conversation: msg.conversation_id.clone(),
                            raw_msg_id: msg.msg_id,
                            new_msg_id: msg.new_msg_id.clone(),
                            title: display_title.to_string(),
                            attach_id: attach_id.clone(),
                            total_len: *total_len,
                            aes_key: aes_key.clone(),
                            cdn_url: cdn_url.clone(),
                            tp_url: tp_url.clone(),
                            tp_auth_key: tp_auth_key.clone(),
                            xml: msg.raw_content.clone(),
                            prefix_html: prefix.clone(),
                        },
                    );
                    format!("wfd:{tok}")
                };
                let card_body = format!(
                    "{}<b>{}</b>\n大小：<code>{}</code>",
                    telegram::bot_ui_prefix("📄 "),
                    escape_html(display_title),
                    escape_html(&size_str)
                );
                TelegramDeliveryPayload::HtmlText {
                    html: with_prefix(&card_body),
                    buttons: vec![vec![OutboxButton {
                        text: "📥 下载文件".into(),
                        callback_data: Some(cb_key),
                        url: None,
                        copy_text: None,
                        style: Some("primary".into()),
                    }]],
                    enable_link_preview: false,
                    raw_wechat_content: true,
                }
            }
            MessageContent::Sticker {
                md5,
                cdn_url,
                encrypt_url,
                aes_key,
                tp_url,
                tp_auth_key,
                extern_url,
                thumb_url,
                ..
            } => {
                match self
                    .wx
                    .download_emoji_candidates(
                        self_wxid,
                        md5,
                        cdn_url,
                        encrypt_url,
                        aes_key,
                        tp_url,
                        tp_auth_key,
                        extern_url,
                        thumb_url,
                    )
                    .await
                {
                    Ok(bytes) if !bytes.is_empty() => {
                        self.attach_media_to_inbox(inbox_row_id, &bytes).await;
                        let stem = if md5.is_empty() { &msg.new_msg_id } else { md5 };
                        let is_gif = bytes.starts_with(b"GIF8");
                        let is_webp = bytes.len() >= 12
                            && &bytes[0..4] == b"RIFF"
                            && &bytes[8..12] == b"WEBP";
                        // Match v6 (`TelegramMedia.ts`): proven static stickers (PNG, JPEG,
                        // single-frame GIF, static WebP) render as white-background PNG Photos;
                        // animated GIF/WebP render via sendAnimation so group sender headers
                        // appear cleanly above them (`show_caption_above_media`).
                        if let Some(static_png) = prepare_static_sticker_png(&bytes) {
                            TelegramDeliveryPayload::Photo {
                                caption_html: (!prefix.is_empty()).then_some(prefix),
                                file_name: format!("{stem}.png"),
                                data_b64: B64.encode(&static_png),
                                buttons: Vec::new(),
                            }
                        } else if is_gif {
                            TelegramDeliveryPayload::Animation {
                                caption_html: (!prefix.is_empty()).then_some(prefix),
                                file_name: format!("{stem}.gif"),
                                data_b64: B64.encode(&bytes),
                            }
                        } else if is_webp {
                            if let Ok(gif) = self.media.animated_webp_to_gif(&bytes).await
                                && !gif.is_empty()
                            {
                                TelegramDeliveryPayload::Animation {
                                    caption_html: (!prefix.is_empty()).then_some(prefix),
                                    file_name: format!("{stem}.gif"),
                                    data_b64: B64.encode(&gif),
                                }
                            } else {
                                TelegramDeliveryPayload::Sticker {
                                    file_name: format!("{stem}.webp"),
                                    data_b64: B64.encode(&bytes),
                                }
                            }
                        } else {
                            let ext = if bytes.starts_with(b"\x89PNG") {
                                "png"
                            } else {
                                "jpg"
                            };
                            TelegramDeliveryPayload::Photo {
                                caption_html: (!prefix.is_empty()).then_some(prefix),
                                file_name: format!("{stem}.{ext}"),
                                data_b64: B64.encode(&bytes),
                                buttons: Vec::new(),
                            }
                        }
                    }
                    _ => {
                        let cb_key = if let Some(row_id) = inbox_row_id {
                            format!("wmr:row:{row_id}")
                        } else {
                            let tok = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::MediaRetry {
                                    conversation: msg.conversation_id.clone(),
                                    kind: "emoji".into(),
                                    raw_msg_id: msg.msg_id,
                                    raw_xml: msg.raw_content.clone(),
                                    prefix_html: prefix.clone(),
                                },
                            );
                            format!("wmr:{tok}")
                        };
                        TelegramDeliveryPayload::HtmlText {
                            html: with_prefix("[表情]\n下载失败，可点击下方按钮重试。"),
                            buttons: vec![vec![OutboxButton {
                                text: "🔄 重试下载".into(),
                                callback_data: Some(cb_key),
                                url: None,
                                copy_text: None,
                                style: Some("primary".into()),
                            }]],
                            enable_link_preview: false,
                            raw_wechat_content: false,
                        }
                    }
                }
            }
            MessageContent::Location {
                wgs84_lat,
                wgs84_lon,
                poi_name,
                label,
                ..
            } => {
                let poi = poi_name.trim();
                let addr = label.trim();
                let coords = format!("{wgs84_lat:.6}, {wgs84_lon:.6}");
                let (title, address) = if poi.is_empty() && addr.is_empty() {
                    // Empty POI & address -> deliver via native sendLocation (`v6` parity).
                    (String::new(), String::new())
                } else {
                    let base_title = if !poi.is_empty() { poi } else { addr };
                    // Match v6: strip HTML tags from formatted sender prefix for Venue card title.
                    let plain_prefix = strip_html_for_plain(&prefix);
                    let venue_sender = if !plain_prefix.is_empty() {
                        plain_prefix
                    } else {
                        sender_display.trim().to_string()
                    };
                    let title = if msg.is_room && has_sender_prefix && !venue_sender.is_empty() {
                        format!("{venue_sender} · {base_title}")
                    } else {
                        base_title.to_string()
                    };
                    let address = if !addr.is_empty() {
                        addr.to_string()
                    } else {
                        coords.clone()
                    };
                    (title, address)
                };
                let mut row = Vec::new();
                if !poi.is_empty() {
                    row.push(OutboxButton {
                        text: "📋 复制地名".into(),
                        callback_data: None,
                        url: None,
                        copy_text: Some(clip_utf8(poi, 256)),
                        style: None,
                    });
                }
                if !addr.is_empty() && addr != poi {
                    row.push(OutboxButton {
                        text: "📋 复制地址".into(),
                        callback_data: None,
                        url: None,
                        copy_text: Some(clip_utf8(addr, 256)),
                        style: None,
                    });
                }
                if row.is_empty() {
                    row.push(OutboxButton {
                        text: "📋 复制坐标".into(),
                        callback_data: None,
                        url: None,
                        copy_text: Some(clip_utf8(&coords, 256)),
                        style: None,
                    });
                }
                TelegramDeliveryPayload::Venue {
                    latitude: *wgs84_lat,
                    longitude: *wgs84_lon,
                    title,
                    address,
                    buttons: vec![row],
                }
            }
            MessageContent::Link {
                title,
                description,
                url,
                ..
            } => {
                // Match `v6:src/webui/articles.ts:articleText`
                let label = if title.trim().is_empty() {
                    url.as_str()
                } else {
                    title.as_str()
                };
                let title_html = if starts_with_http_url(url) {
                    format!(
                        "<a href=\"{}\">{}</a>",
                        escape_html(url.trim()),
                        escape_html(label)
                    )
                } else {
                    escape_html(label)
                };
                let desc = if description.trim().is_empty() {
                    String::new()
                } else {
                    format!("\n<blockquote>{}</blockquote>", escape_html(description.trim()))
                };
                TelegramDeliveryPayload::HtmlText {
                    html: with_prefix(&format!("{title_html}{desc}")),
                    buttons: Vec::new(),
                    enable_link_preview: true,
                    raw_wechat_content: true,
                }
            }
            MessageContent::OfficialArticles { articles } => {
                let shown: Vec<&bridge_core::OfficialArticleItem> = articles.iter().take(20).collect();
                let compat_blocks: Vec<String> = shown
                    .iter()
                    .map(|a| {
                        let label = if a.title.trim().is_empty() {
                            a.url.as_str()
                        } else {
                            a.title.as_str()
                        };
                        let head = if starts_with_http_url(&a.url) {
                            format!(
                                "<a href=\"{}\">{}</a>",
                                escape_html(a.url.trim()),
                                escape_html(label)
                            )
                        } else {
                            escape_html(label)
                        };
                        if a.digest.trim().is_empty() {
                            head
                        } else {
                            format!("{head}\n<blockquote>{}</blockquote>", escape_html(a.digest.trim()))
                        }
                    })
                    .collect();
                let compat_html = with_prefix(&compat_blocks.join("\n\n"));
                let mut rich_blocks: Vec<serde_json::Value> = Vec::new();
                let mut inline_photos = Vec::new();
                if self.cfg.rich_messages_enabled
                    && !self.compatible_display(binding.tg_chat_id).await
                    && !self.tg.is_rich_rejected(binding.tg_chat_id)
                {
                    let mut pending = tokio::task::JoinSet::new();
                    for (idx, article) in shown.iter().take(10).enumerate() {
                        let url = article.cover_url.clone();
                        pending.spawn(async move { (idx, crate::channels::article_cover(&url).await) });
                    }
                    while let Some(result) = pending.join_next().await {
                        let Ok((idx, Some(bytes))) = result else {
                            continue;
                        };
                        inline_photos.push(InlinePhotoPayload {
                            id: format!("article_cover_{idx}"),
                            file_name: format!("article-{idx}.jpg"),
                            data_b64: B64.encode(bytes),
                        });
                    }
                    let has_photo = |idx: usize| {
                        let expected = format!("article_cover_{idx}");
                        inline_photos.iter().any(|p| p.id == expected)
                    };
                    // Exact `origin/v6:src/util/TelegramArticleMessage.ts` Bot API 10.1+ Rich JSON schema:
                    // `RichText = string | { type: "url", text, url } | RichText[]`
                    // `Photo = { type: "photo", photo: { type: "photo", media: "attach://article_cover_N" }, caption: { text: RichText } }`
                    // `Collage = { type: "collage", blocks: Photo[] }`
                    let build_title_node =
                        |article: &bridge_core::OfficialArticleItem| -> serde_json::Value {
                            let label = if article.title.trim().is_empty() {
                                article.url.as_str()
                            } else {
                                article.title.as_str()
                            };
                            if starts_with_http_url(&article.url) {
                                serde_json::json!({
                                    "type": "url",
                                    "text": label,
                                    "url": article.url.trim()
                                })
                            } else {
                                serde_json::json!(label)
                            }
                        };
                    let build_photo_block = |idx: usize| -> serde_json::Value {
                        let article = shown[idx];
                        let title_node = build_title_node(article);
                        let caption_text = if article.digest.trim().is_empty() {
                            title_node
                        } else {
                            serde_json::json!([title_node, "\n", article.digest.trim()])
                        };
                        serde_json::json!({
                            "type": "photo",
                            "photo": {
                                "type": "photo",
                                "media": format!("attach://article_cover_{idx}")
                            },
                            "caption": {
                                "text": caption_text
                            }
                        })
                    };
                    if !inline_photos.is_empty() {
                        if !prefix.is_empty() {
                            let plain_prefix = strip_html_for_plain(&prefix);
                            let label_src = if !plain_prefix.is_empty() {
                                plain_prefix
                            } else {
                                sender_display.trim().to_string()
                            };
                            if !label_src.is_empty() {
                                let clipped_sender: String = label_src.chars().take(200).collect();
                                rich_blocks.push(serde_json::json!({
                                    "type": "paragraph",
                                    "text": clipped_sender
                                }));
                            }
                        }
                        let mut collage: Vec<serde_json::Value> = Vec::new();
                        let flush_collage =
                            |blocks: &mut Vec<serde_json::Value>,
                             col: &mut Vec<serde_json::Value>| {
                                if col.len() == 1 {
                                    blocks.push(col.remove(0));
                                } else if !col.is_empty() {
                                    blocks.push(serde_json::json!({
                                        "type": "collage",
                                        "blocks": std::mem::take(col)
                                    }));
                                }
                            };
                        for (i, article) in shown.iter().enumerate() {
                            if i == 0 || !has_photo(i) {
                                flush_collage(&mut rich_blocks, &mut collage);
                                if has_photo(i) {
                                    rich_blocks.push(build_photo_block(i));
                                } else {
                                    rich_blocks.push(serde_json::json!({
                                        "type": "paragraph",
                                        "text": build_title_node(article)
                                    }));
                                    if !article.digest.trim().is_empty() {
                                        rich_blocks.push(serde_json::json!({
                                            "type": "paragraph",
                                            "text": article.digest.trim()
                                        }));
                                    }
                                }
                            } else {
                                collage.push(build_photo_block(i));
                            }
                        }
                        flush_collage(&mut rich_blocks, &mut collage);
                    }
                }
                if !inline_photos.is_empty() && !rich_blocks.is_empty() {
                    let blocks_json = serde_json::json!({
                        "blocks": rich_blocks,
                        "skip_entity_detection": true
                    })
                    .to_string();
                    TelegramDeliveryPayload::RichRecord {
                        rich_html: blocks_json,
                        compat_html,
                        inline_photos,
                        buttons: Vec::new(),
                        fallback_buttons: Vec::new(),
                    }
                } else {
                    TelegramDeliveryPayload::HtmlText {
                        html: compat_html,
                        buttons: Vec::new(),
                        enable_link_preview: true,
                        raw_wechat_content: true,
                    }
                }
            }
            MessageContent::MiniApp {
                app_name,
                title,
                description,
                web_url,
            } => {
                let mp = ParsedMiniProgram {
                    app_name: app_name.clone(),
                    title: title.clone(),
                    description: description.clone(),
                    web_url: web_url.clone(),
                    ..Default::default()
                };
                let card_html = render_mini_program_html(&mp);
                let buttons = match web_url {
                    Some(u) => vec![vec![OutboxButton {
                        text: "🔗 打开页面".into(),
                        callback_data: None,
                        url: Some(u.clone()),
                        copy_text: None,
                        style: Some("primary".into()),
                    }]],
                    None => Vec::new(),
                };
                TelegramDeliveryPayload::HtmlText {
                    html: with_prefix(&card_html),
                    buttons,
                    enable_link_preview: web_url.is_some(),
                    raw_wechat_content: true,
                }
            }
            MessageContent::Channels {
                nickname,
                description,
                cover_url,
                object_id,
                duration_sec,
                is_live,
            } => {
                let can_resolve = !(*is_live) && !object_id.trim().is_empty();
                let buttons = if can_resolve {
                    inbox_row_id
                        .map(|id| {
                            vec![vec![OutboxButton {
                                text: "▶️ 解析视频".into(),
                                callback_data: Some(format!("channel:{id}")),
                                url: None,
                                copy_text: None,
                                style: Some("primary".into()),
                            }]]
                        })
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let body = bridge_core::format_channels_body_html_ex(
                    nickname,
                    description,
                    *duration_sec,
                    *is_live,
                    true,
                    920,
                );
                let caption = with_prefix(if body.is_empty() { "[视频号]" } else { &body });
                if !cover_url.is_empty()
                    && let Some(bytes) = crate::channels::cover(cover_url).await
                    && !bytes.is_empty()
                {
                    TelegramDeliveryPayload::Photo {
                        caption_html: Some(caption),
                        file_name: format!("ch_{}.jpg", msg.new_msg_id),
                        data_b64: B64.encode(&bytes),
                        buttons,
                    }
                } else {
                    TelegramDeliveryPayload::HtmlText {
                        html: caption,
                        buttons,
                        enable_link_preview: false,
                        raw_wechat_content: true,
                    }
                }
            }
            MessageContent::RedPacket {
                send_id,
                native_url,
                wishing,
                title,
                scene_id,
                is_wecom,
                cover_url,
                xml,
            } => {
                // MsgType 10000 plain red-packet notice (`收到红包，请在手机上查看`) carries empty xml & send_id (`v6:WechatRedPacket.ts:108-109`).
                if xml.trim().is_empty() && send_id.trim().is_empty() {
                    let notice = if !title.trim().is_empty() {
                        title.trim()
                    } else {
                        "收到红包，请在微信客户端查看。"
                    };
                    let rp_line = format!("{}{}", telegram::bot_ui_prefix("🧧 "), escape_html(notice));
                    TelegramDeliveryPayload::HtmlText {
                        html: with_prefix(&rp_line),
                        buttons: Vec::new(),
                        enable_link_preview: false,
                        raw_wechat_content: true,
                    }
                } else {
                    let wishing_text = if !wishing.is_empty() {
                        wishing.as_str()
                    } else if !title.is_empty() {
                        title.as_str()
                    } else {
                        "微信红包"
                    };
                    let is_wecom_rp = *is_wecom || scene_id.trim() == "1005";
                    // Self-sent red packets are only claimable in normal WeChat groups (`@chatroom`), not `@im.chatroom` or 1-on-1 (`v6` parity).
                    let claimable_by_xml = bridge_core::parse_red_packet_xml(xml)
                        .is_some_and(|rp| rp.is_claimable());
                    let has_receive_url = native_url
                        .trim()
                        .starts_with("wxpay://c2cbizmessagehandler/hongbao/receivehongbao");
                    let can_claim_rp = (!msg.is_self || msg.conversation_id.ends_with("@chatroom"))
                        && !is_wecom_rp
                        && !send_id.trim().is_empty()
                        && has_receive_url
                        && claimable_by_xml;
                    let buttons = if can_claim_rp {
                        let cb_data = if let Some(row_id) = inbox_row_id {
                            format!("rp:row:{row_id}")
                        } else {
                            let token = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::RedPacket {
                                    xml: xml.clone(),
                                    send_id: send_id.clone(),
                                    conversation: msg.conversation_id.clone(),
                                    scene_id: scene_id.clone(),
                                },
                            );
                            format!("rp:{token}")
                        };
                        vec![vec![OutboxButton {
                            text: "🧧 拆红包".into(),
                            callback_data: Some(cb_data),
                            url: None,
                            copy_text: None,
                            style: Some("danger".into()),
                        }]]
                    } else {
                        Vec::new()
                    };
                    let note = if is_wecom_rp {
                        "\n企微群红包暂不支持代领，请在微信领取"
                    } else {
                        ""
                    };
                    let rp_line = format!(
                        "{}<b>{}</b>{note}",
                        telegram::bot_ui_prefix("🧧 "),
                        escape_html(wishing_text)
                    );
                    let caption = with_prefix(&rp_line);
                    let normalized_cover = if bridge_core::visible_utf16_len(&caption) <= 1024
                        && let Some(cover) = cover_url
                    {
                        crate::channels::red_packet_cover(cover).await
                    } else {
                        None
                    };
                    if let Some(jpeg) = normalized_cover {
                        TelegramDeliveryPayload::Photo {
                            caption_html: Some(caption),
                            file_name: format!("rp_{}.jpg", msg.new_msg_id),
                            data_b64: B64.encode(&jpeg),
                            buttons,
                        }
                    } else {
                        TelegramDeliveryPayload::HtmlText {
                            html: caption,
                            buttons,
                            enable_link_preview: false,
                            raw_wechat_content: true,
                        }
                    }
                }
            }
            MessageContent::Transfer {
                transfer_id,
                transaction_id,
                fee_desc,
                pay_memo,
                pay_sub_type,
                invalid_time,
                payer_username,
                receiver_username,
            } => {
                // Unparseable 49/2000 transfer fallback (`v6:TransferMessage.ts`).
                let fee_norm = fee_desc.trim().replace('￥', "¥");
                if fee_norm.is_empty() && *pay_sub_type == 0 {
                    let fallback = format!(
                        "{}<b>转账</b>\n<i>请在微信查看详情（当前消息缺少可安全操作的转账信息）。</i>",
                        telegram::bot_ui_prefix("💰 ")
                    );
                    TelegramDeliveryPayload::HtmlText {
                        html: with_prefix(&fallback),
                        buttons: Vec::new(),
                        enable_link_preview: false,
                        raw_wechat_content: true,
                    }
                } else {
                // Exact parity with `v6:src/util/WechatTransfer.ts` & `TransferMessage.ts`:
                // require strict 10-digit invalidTime, identifier regexes, explicit receiver == self,
                // envelope-consistent payer, and unexpired timestamp before offering claim button.
                let parsed_tf = bridge_core::ParsedTransfer {
                    transfer_id: transfer_id.clone(),
                    transaction_id: transaction_id.clone(),
                    fee_desc: fee_desc.clone(),
                    pay_memo: pay_memo.clone(),
                    pay_sub_type: *pay_sub_type,
                    invalid_time: invalid_time.clone(),
                    payer_username: payer_username.clone(),
                    receiver_username: receiver_username.clone(),
                };
                let is_explicit_receiver = !receiver_username.trim().is_empty()
                    && receiver_username.trim() == self_wxid;
                let is_expired = parsed_tf.is_expired(Utc::now().timestamp());
                let envelope_payer = if msg.is_room {
                    msg.sender_id.as_str()
                } else {
                    msg.conversation_id.as_str()
                };
                let payer_matches_envelope = payer_username.trim().is_empty()
                    || payer_username.trim() == envelope_payer;
                let label = match *pay_sub_type {
                    3 => "收款通知",
                    4 => "请在微信查看",
                    1 if msg.is_self => "已转出",
                    1 if msg.is_room && !is_explicit_receiver => "群内转账",
                    1 => "收到转账",
                    _ => "请在微信查看",
                };
                let mut text = if !fee_norm.is_empty() {
                    format!(
                        "{}<b>{label}</b>  <code>{}</code>",
                        telegram::bot_ui_prefix("💰 "),
                        escape_html(&fee_norm)
                    )
                } else {
                    format!("{}<b>{label}</b>", telegram::bot_ui_prefix("💰 "))
                };
                if !pay_memo.is_empty() {
                    text.push_str(&format!("\n<i>{}</i>", escape_html(pay_memo)));
                }
                let mut buttons = Vec::new();
                if parsed_tf.is_claimable()
                    && !msg.is_self
                    && is_explicit_receiver
                    && payer_matches_envelope
                    && !is_expired
                {
                    let payer = if !payer_username.trim().is_empty() {
                        payer_username.trim().to_string()
                    } else {
                        envelope_payer.to_string()
                    };
                    if !payer.is_empty() && payer != self_wxid {
                        // Persist pending transfer state immediately so mobile WeChat receipt
                        // (`pay_sub_type == 3`) can reconcile & edit this Telegram card even before any button click.
                        let tf_key = format!("tf-state:{self_wxid}:{}", transfer_id.trim());
                        let _ = self
                            .store
                            .set_kv(
                                &tf_key,
                                &serde_json::json!({
                                    "status": "pending",
                                    "wxMsgId": msg.new_msg_id,
                                    "conversation": msg.conversation_id,
                                    "chatId": target_tg_chat_id,
                                    "payer": payer,
                                    "transactionId": transaction_id.trim(),
                                    "feeDesc": fee_norm,
                                })
                                .to_string(),
                            )
                            .await;
                        let cb_data = if let Some(row_id) = inbox_row_id {
                            format!("tr:row:{row_id}")
                        } else {
                            let token = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::Transfer {
                                    payer,
                                    transfer_id: transfer_id.clone(),
                                    transaction_id: transaction_id.clone(),
                                    invalid_time: invalid_time.clone(),
                                    fee_desc: fee_norm.clone(),
                                },
                            );
                            format!("tr:{token}")
                        };
                        let btn_text = if fee_norm.is_empty() {
                            "✅ 接收转账".into()
                        } else {
                            format!("✅ 接收转账 {fee_norm}")
                        };
                        buttons.push(vec![OutboxButton {
                            text: btn_text,
                            callback_data: Some(cb_data),
                            url: None,
                            copy_text: None,
                            style: Some("success".into()),
                        }]);
                    }
                }
                TelegramDeliveryPayload::HtmlText {
                    html: with_prefix(&text),
                    buttons,
                    enable_link_preview: false,
                    raw_wechat_content: true,
                }
                }
            }
            MessageContent::FriendCard {
                username,
                nickname,
                alias,
                province,
                city,
                avatar_url,
                antispam_ticket,
                scene,
            } => {
                let mut lines = vec![format!(
                    "推荐联系人：<b>{}</b>",
                    escape_html(nickname)
                )];
                if !alias.is_empty() {
                    lines.push(format!("微信号：<code>{}</code>", escape_html(alias)));
                }
                let region = format!("{province} {city}").trim().to_string();
                if !region.is_empty() {
                    lines.push(format!("地区：{}", escape_html(&region)));
                }
                let buttons = if !username.trim().is_empty() {
                    let cb_data = if let Some(row_id) = inbox_row_id {
                        format!("af:row:{row_id}")
                    } else {
                        let token = self.interactions.lock().await.register_callback(
                            PendingCallbackAction::AddFriendCard {
                                username: username.clone(),
                                antispam_ticket: antispam_ticket.clone(),
                                scene: *scene,
                            },
                        );
                        format!("af:{token}")
                    };
                    vec![vec![OutboxButton {
                        text: "➕ 添加为好友".into(),
                        callback_data: Some(cb_data),
                        url: None,
                        copy_text: None,
                        style: Some("success".into()),
                    }]]
                } else {
                    Vec::new()
                };
                let caption = with_prefix(&lines.join("\n"));
                if bridge_core::visible_utf16_len(&caption) <= 1024
                    && !avatar_url.trim().is_empty()
                    && let Ok(bytes) = self.wx.download_url_bytes(avatar_url).await
                    && !bytes.is_empty()
                {
                    TelegramDeliveryPayload::Photo {
                        caption_html: Some(caption),
                        file_name: "head.png".into(),
                        data_b64: B64.encode(&bytes),
                        buttons,
                    }
                } else {
                    TelegramDeliveryPayload::HtmlText {
                        html: caption,
                        buttons,
                        enable_link_preview: false,
                        raw_wechat_content: true,
                    }
                }
            }
            MessageContent::FriendRequest {
                from_username,
                from_nickname,
                content,
                encrypt_username,
                ticket,
                scene,
                ..
            } => {
                let token = self.interactions.lock().await.register_callback(
                    PendingCallbackAction::FriendRequest {
                        from_username: from_username.clone(),
                        encrypt_username: encrypt_username.clone(),
                        ticket: ticket.clone(),
                        scene: *scene,
                        nickname: from_nickname.clone(),
                    },
                );
                let hello = if content.trim().is_empty() {
                    "—"
                } else {
                    content.trim()
                };
                let text = format!(
                    "👋 <b>{}</b> 请求添加您为好友\n\n<blockquote>{}</blockquote>",
                    escape_html(from_nickname),
                    escape_html(hello)
                );
                TelegramDeliveryPayload::HtmlText {
                    html: text,
                    buttons: vec![vec![OutboxButton {
                        text: "✅ 接受".into(),
                        callback_data: Some(format!("fr:{token}")),
                        url: None,
                        copy_text: None,
                        style: Some("success".into()),
                    }]],
                    enable_link_preview: false,
                    raw_wechat_content: false,
                }
            }
            MessageContent::Pat { text } => {
                let resolved = if let Some((tpl, from_u, patted_u)) =
                    bridge_core::parse_pat_details_xml(&msg.raw_content)
                {
                    let from_name = self
                        .resolve_pat_name(&msg.conversation_id, &from_u, self_wxid)
                        .await;
                    let patted_name = self
                        .resolve_pat_name(&msg.conversation_id, &patted_u, self_wxid)
                        .await;
                    tpl.replace(&format!("${{{from_u}}}"), &from_name)
                        .replace(&format!("${{{patted_u}}}"), &patted_name)
                } else {
                    text.clone()
                };
                TelegramDeliveryPayload::HtmlText {
                    html: format!("<i>{}</i>", escape_html(&resolved)),
                    buttons: Vec::new(),
                    enable_link_preview: false,
                    raw_wechat_content: true,
                }
            }
            MessageContent::CallStatus { text } => {
                let body = if text.trim().is_empty() {
                    "[视频/语音]".to_string()
                } else {
                    format!("[视频/语音] {}", escape_html(text.trim()))
                };
                TelegramDeliveryPayload::HtmlText {
                    html: with_prefix(&body),
                    buttons: Vec::new(),
                    enable_link_preview: false,
                    raw_wechat_content: false,
                }
            }
            MessageContent::Revoke { replace_text, .. } => {
                let text = if replace_text.trim().is_empty() {
                    "消息已撤回"
                } else {
                    replace_text.trim()
                };
                TelegramDeliveryPayload::HtmlText {
                    html: escape_html(text),
                    buttons: Vec::new(),
                    enable_link_preview: false,
                    raw_wechat_content: true,
                }
            }
            MessageContent::Unsupported { label, .. } => TelegramDeliveryPayload::HtmlText {
                html: with_prefix(&escape_html(label)),
                buttons: Vec::new(),
                enable_link_preview: false,
                raw_wechat_content: true,
            },
        };

        let dedup_key = match &msg.content {
            MessageContent::Revoke { target_msg_id, .. } if !target_msg_id.is_empty() => {
                // Prefix `"recall:"` activates the SQL `"recall"` lane barrier so recall notices
                // wait for earlier media uploads in the same chat and preserve original routes.
                format!("recall:{target_tg_chat_id}:{target_msg_id}")
            }
            _ => format!("wx2tg:{target_tg_chat_id}:{}", msg.new_msg_id),
        };
        let envelope = bridge_core::OutboxPayloadEnvelope {
            payload,
            streak: Some(streak_meta),
        };
        let item = NewOutboxItem {
            dedup_key,
            wx_msg_id: msg.new_msg_id,
            wx_conversation_id: msg.conversation_id,
            tg_chat_id: target_tg_chat_id,
            tg_topic_id: target_tg_topic_id,
            reply_to_tg_msg_id: reply_to_tg,
            payload_json: serde_json::to_string(&envelope)?,
        };
        let queued = self.store.enqueue_outbox(&item).await;
        if !matches!(&queued, Ok(Some(_))) {
            let sid = match &envelope.payload {
                TelegramDeliveryPayload::SpoolDocument { spool_id, .. }
                | TelegramDeliveryPayload::SpoolVideo { spool_id, .. } => Some(spool_id.as_str()),
                _ => None,
            };
            if let Some(spool_id) = sid
                && let Ok(path) = spool_path(spool_id)
            {
                let _ = tokio::fs::remove_file(path).await;
            }
        }
        queued?;
        Ok(())
    }

    async fn attach_media_to_inbox(&self, inbox_id: Option<i64>, bytes: &[u8]) {
        let Some(id) = inbox_id else {
            return;
        };
        if let Ok(Some(mut row)) = self.store.get_inbox_message(id).await {
            let kind = row.msg_type.as_deref().unwrap_or("file");
            let name = if kind == "file" {
                row.body.as_str()
            } else {
                ""
            };
            let att_id =
                match bridge_webui::cache_telegram_media(self.store.as_ref(), bytes, name, kind)
                    .await
                {
                    Ok(id) => id,
                    Err(error) => {
                        warn!(%error,"could not persist inbound media");
                        return;
                    }
                };
            row.attachment_id = Some(att_id);
            let _ = self.store.insert_inbox_message(&row).await;
            if let Some(wui) = &self.webui_state {
                wui.publish_event(WebUiEvent::Message {
                    message: Box::new(row),
                });
            }
        }
    }

    async fn record_inbox_message(
        &self,
        self_wxid: &str,
        msg: &CanonicalMessage,
        sender_name: &str,
        outgoing: bool,
        attachment_id: Option<String>,
    ) -> Option<i64> {
        self.record_inbox_message_with_status(
            self_wxid,
            msg,
            sender_name,
            outgoing,
            attachment_id,
            "skipped",
        )
        .await
    }

    async fn record_inbox_message_with_status(
        &self,
        self_wxid: &str,
        msg: &CanonicalMessage,
        sender_name: &str,
        outgoing: bool,
        attachment_id: Option<String>,
        telegram_status: &str,
    ) -> Option<i64> {
        let (msg_type, body, details_val) = match &msg.content {
            MessageContent::Text { text } => ("text", text.clone(), None),
            MessageContent::Quote {
                text,
                refer_msg_id,
                refer_sender_name,
                refer_content,
                ..
            } => (
                "quote",
                text.clone(),
                Some(serde_json::json!({
                    "replyTo": {
                        "remoteId": refer_msg_id,
                        "name": refer_sender_name,
                        "preview": refer_content,
                    }
                })),
            ),
            MessageContent::Image { .. } => ("image", String::new(), None),
            MessageContent::Voice { duration_ms, .. } => (
                "voice",
                String::new(),
                Some(
                    serde_json::json!({ "title": format!("语音 {}\"", (*duration_ms / 1000).max(1)) }),
                ),
            ),
            MessageContent::Video { duration_sec, .. } => (
                "video",
                String::new(),
                Some(serde_json::json!({ "title": format!("视频 {duration_sec}s") })),
            ),
            MessageContent::ChatRecord { record, .. } => {
                let title = record
                    .title
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "聊天记录".into());
                (
                    "chat_histroy",
                    title.clone(),
                    Some(serde_json::json!({ "title": title })),
                )
            }
            MessageContent::Channels {
                nickname,
                description,
                ..
            } => (
                "video_channel",
                if !description.is_empty() {
                    description.clone()
                } else {
                    nickname.clone()
                },
                Some(serde_json::json!({ "title": nickname, "description": description })),
            ),
            MessageContent::File {
                title, total_len, ..
            } => (
                "file",
                title.clone(),
                Some(serde_json::json!({ "title": title, "size": total_len })),
            ),
            MessageContent::Location {
                poi_name, label, ..
            } => (
                "location",
                if !poi_name.is_empty() {
                    poi_name.clone()
                } else {
                    label.clone()
                },
                Some(serde_json::json!({ "title": poi_name, "description": label })),
            ),
            MessageContent::MiniApp {
                app_name,
                title,
                description,
                web_url,
            } => (
                "miniapp",
                title.clone(),
                Some(serde_json::json!({
                    "title": title,
                    "description": if !description.is_empty() { description } else { app_name },
                    "url": web_url,
                })),
            ),
            MessageContent::RedPacket {
                wishing,
                title,
                native_url,
                scene_id,
                is_wecom,
                cover_url,
                ..
            } => {
                let rp_title = if !wishing.trim().is_empty() {
                    wishing.trim()
                } else if !title.trim().is_empty() {
                    title.trim()
                } else {
                    "微信红包"
                };
                let can_open =
                    !native_url.trim().is_empty() && !*is_wecom && scene_id.trim() != "1005";
                let rp_obj = serde_json::json!({
                    "title": rp_title,
                    "canOpen": can_open,
                });
                let _ = cover_url;
                (
                    "red_packet",
                    rp_title.to_string(),
                    Some(serde_json::json!({ "redPacket": rp_obj })),
                )
            }
            MessageContent::Transfer {
                fee_desc, pay_memo, ..
            } => (
                "transfer",
                fee_desc.clone(),
                Some(serde_json::json!({ "title": fee_desc, "description": pay_memo })),
            ),
            MessageContent::Link {
                title,
                description,
                url,
                cover_url,
            } => {
                let mut obj = serde_json::json!({
                    "title": title,
                    "description": description,
                    "url": url,
                });
                if !cover_url.trim().is_empty()
                    && let Some(map) = obj.as_object_mut()
                {
                    map.insert("coverUrl".into(), serde_json::json!(cover_url.trim()));
                }
                ("link", title.clone(), Some(obj))
            }
            MessageContent::OfficialArticles { articles } => {
                let first_title = articles
                    .first()
                    .map(|a| a.title.clone())
                    .unwrap_or_else(|| "[公众号文章]".into());
                let mapped: Vec<serde_json::Value> = articles
                    .iter()
                    .map(|a| {
                        serde_json::json!({
                            "title": a.title,
                            "description": a.digest,
                            "url": a.url,
                        })
                    })
                    .collect();
                (
                    "link",
                    first_title,
                    Some(serde_json::json!({ "articles": mapped })),
                )
            }
            MessageContent::Sticker { .. } => ("emoji", String::new(), None),
            MessageContent::Revoke {
                target_msg_id,
                replace_text,
            } => {
                let reply_to = if !target_msg_id.is_empty() {
                    let orig = if let Ok(Some(orig_id)) = self
                        .store
                        .find_inbox_id(&msg.conversation_id, target_msg_id)
                        .await
                    {
                        self.store.get_inbox_message(orig_id).await.ok().flatten()
                    } else {
                        None
                    };
                    if let Some(orig) = orig {
                        let reply_name = orig
                            .sender_name
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .or(orig.sender_id.as_deref())
                            .unwrap_or(sender_name)
                            .chars()
                            .take(200)
                            .collect::<String>();
                        let preview = {
                            let b = orig.body.trim();
                            if !b.is_empty() {
                                b.chars().take(500).collect::<String>()
                            } else {
                                match orig.msg_type.as_deref() {
                                    Some("image") => "[图片]".into(),
                                    Some("video") => "[视频]".into(),
                                    Some("voice") => "[语音]".into(),
                                    Some("audio") => "[音频]".into(),
                                    Some("emoji" | "sticker") => "[表情]".into(),
                                    Some("file") => "[文件]".into(),
                                    Some("link" | "official_account" | "article") => "[链接]".into(),
                                    Some("chat_histroy") => "[聊天记录]".into(),
                                    Some("location") => "[位置]".into(),
                                    Some("red_packet") => "[红包]".into(),
                                    Some("transfer") => "[转账]".into(),
                                    _ => "[消息]".into(),
                                }
                            }
                        };
                        Some(serde_json::json!({
                            "replyTo": {
                                "id": orig.id,
                                "remoteId": target_msg_id,
                                "wxId": msg.conversation_id,
                                "name": reply_name,
                                "preview": preview,
                            }
                        }))
                    } else {
                        Some(serde_json::json!({
                            "replyTo": {
                                "remoteId": target_msg_id,
                                "wxId": msg.conversation_id,
                                "name": sender_name,
                                "preview": "[消息]",
                            }
                        }))
                    }
                } else {
                    None
                };
                ("revoke_notice", replace_text.clone(), reply_to)
            }
            MessageContent::Pat { text } => ("system", text.clone(), None),
            MessageContent::Unsupported { label, .. } => ("system", label.clone(), None),
            _ => ("other", msg.raw_content.chars().take(200).collect(), None),
        };
        let raw_to_username = if msg.is_self || msg.is_room {
            msg.conversation_id.as_str()
        } else {
            self_wxid
        };
        let source_json = serde_json::json!({
            "MsgId": msg.msg_id.to_string(),
            "NewMsgId": msg.new_msg_id,
            "FromUserName": msg.sender_id,
            "ToUserName": raw_to_username,
            "SelfWxid": self_wxid,
            "CreateTime": msg.create_time,
            "xml": msg.raw_content,
        })
        .to_string();
        let inbox_remote_id = match &msg.content {
            MessageContent::Revoke { target_msg_id, .. } if !target_msg_id.is_empty() => {
                Some(format!("revoke:{target_msg_id}"))
            }
            _ => Some(msg.new_msg_id.clone()),
        };
        let mut row = InboxMessage {
            id: 0,
            request_id: None,
            wxid: msg.conversation_id.clone(),
            remote_id: inbox_remote_id,
            sender_id: Some(msg.sender_id.clone()),
            sender_name: Some(sender_name.to_string()),
            body,
            direction: if outgoing || msg.is_self {
                "outgoing".into()
            } else {
                "incoming".into()
            },
            msg_type: Some(msg_type.into()),
            status: if outgoing || msg.is_self {
                "submitted".into()
            } else {
                "received".into()
            },
            timestamp: if msg.create_time > 0 {
                msg.create_time
            } else {
                Utc::now().timestamp()
            },
            attachment_id,
            telegram_status: Some(
                if matches!(msg.content, MessageContent::Revoke { .. }) {
                    "excluded".into()
                } else {
                    telegram_status.into()
                },
            ),
            source: Some(source_json),
            details: details_val.map(|v| v.to_string()),
            body_format: None,
            hidden: 0,
            revoke_status: None,
            revoked_at: None,
            revoke_telegram_status: None,
        };
        if let Ok(id) = self.store.insert_inbox_message(&row).await {
            row.id = id;
            if let Some(wui) = &self.webui_state {
                wui.publish_event(WebUiEvent::Message {
                    message: Box::new(row),
                });
            }
            Some(id)
        } else {
            None
        }
    }

    /// Authoritative 3-state official-account classifier matching `origin/v6`:
    /// `docs/official-account-classification.md` & `src/service/WechatAccountClassificationService.ts`.
    ///
    /// Rules:
    /// - NEVER guesses from `gh_` or other username prefixes.
    /// - `@chatroom` / `@im.chatroom` and `@openim` are `Some(false)` (no network lookup).
    /// - Legacy aggregated service notice `"app"` is `Some(true)`.
    /// - All other accounts use server `VerifyFlag` bit `0x8` (`(flag & 8) != 0`):
    ///   1. Local DB `contacts.verify_flag` (if non-null)
    ///   2. In-memory `directory_flags` / `completed` cache
    ///   3. `POST /Directory/Query` (`Kind="contact"`) paginated backfill (with TTL/cooldown)
    ///   4. Fallback `POST /Friend/GetContractDetail` (`Data.ContactList[i].VerifyFlag`, with 30s retry cooldown)
    ///   5. If still unavailable => `None` (unknown — NEVER defaulted to `false`!)
    pub(crate) async fn is_official_account(
        &self,
        self_wxid: &str,
        wxid: &str,
        is_room: bool,
    ) -> Option<bool> {
        if wxid.is_empty()
            || is_room
            || wxid.ends_with("@chatroom")
            || wxid.ends_with("@im.chatroom")
            || wxid.ends_with("@openim")
        {
            return Some(false);
        }
        if wxid == "app" {
            return Some(true);
        }

        // 1. Local DB cache (`contacts.verify_flag`)
        if let Ok(Some(c)) = self.store.get_contact(wxid).await
            && let Some(res) = is_official_verify_flag(c.verify_flag)
        {
            return Some(res);
        }

        let now = Utc::now().timestamp();
        let (need_directory, allow_detail) = {
            let mut st = self.classifier_state.lock().await;
            if !self_wxid.is_empty() && st.account != self_wxid {
                st.account = self_wxid.to_string();
                st.directory_next = 0;
                st.directory_offset = 0;
                st.directory_flags.clear();
                st.completed.clear();
            }
            if let Some(&flag) = st.directory_flags.get(wxid) {
                return is_official_verify_flag(Some(flag));
            }
            if let Some(&(Some(flag), _)) = st.completed.get(wxid) {
                return is_official_verify_flag(Some(flag));
            }
            let need_dir = !self_wxid.is_empty() && now >= st.directory_next;
            let allow_det = match st.completed.get(wxid) {
                Some(&(None, at)) => now - at >= 30,
                _ => !self_wxid.is_empty(),
            };
            (need_dir, allow_det)
        };

        // 2. Bulk backfill from `POST /Directory/Query` (single-flight, max 4 pages x 500, 1.5s/page)
        if need_directory {
            let _dir_guard = self.directory_backfill_lock.lock().await;
            let (should_run, mut offset) = {
                let st = self.classifier_state.lock().await;
                if let Some(&flag) = st.directory_flags.get(wxid) {
                    return is_official_verify_flag(Some(flag));
                }
                (
                    Utc::now().timestamp() >= st.directory_next,
                    st.directory_offset,
                )
            };
            if should_run {
                if offset == 0 {
                    self.classifier_state.lock().await.directory_flags.clear();
                }
                let mut failed = false;
                let mut finished = false;
                for _page in 0..4 {
                    match self
                        .wx
                        .query_directory_contacts(
                            self_wxid,
                            500,
                            offset,
                            Duration::from_millis(1500),
                        )
                        .await
                    {
                        Ok(page) => {
                            if !page.flags.is_empty() {
                                let _ = self.store.backfill_contact_verify_flags(&page.flags).await;
                                let mut st = self.classifier_state.lock().await;
                                for (id, f) in page.flags {
                                    st.directory_flags.insert(id, f);
                                }
                            }
                            offset += page.raw_count;
                            if page.raw_count == 0 || offset >= page.total {
                                finished = true;
                                break;
                            }
                        }
                        Err(_) => {
                            failed = true;
                            break;
                        }
                    }
                }
                let done_now = Utc::now().timestamp();
                let mut st = self.classifier_state.lock().await;
                if failed {
                    st.directory_next = done_now + 30;
                } else if finished {
                    st.directory_offset = 0;
                    st.directory_next = done_now + 60;
                } else {
                    st.directory_offset = offset;
                    st.directory_next = done_now + 1;
                }
                if let Some(&flag) = st.directory_flags.get(wxid) {
                    return is_official_verify_flag(Some(flag));
                }
            }
        }

        // 3. Fallback: `POST /Friend/GetContractDetail` with 3.5s foreground timeout & 30s retry cooldown
        if allow_detail {
            let fetched = tokio::time::timeout(
                Duration::from_millis(3500),
                self.wx.get_contact_details(self_wxid, &[wxid.to_string()]),
            )
            .await;
            let now2 = Utc::now().timestamp();
            if let Ok(Ok((contacts, _))) = fetched
                && let Some(c) = contacts.into_iter().next()
            {
                let vf = c.verify_flag;
                let _ = self.store.upsert_contact(&c).await;
                self.classifier_state
                    .lock()
                    .await
                    .completed
                    .insert(wxid.to_string(), (vf, now2));
                return is_official_verify_flag(vf);
            }
            self.classifier_state
                .lock()
                .await
                .completed
                .insert(wxid.to_string(), (None, now2));
        }

        // Unknown (`None`): caller MUST fail closed on filtering and refrain from creating unverified topics/groups.
        None
    }

    /// Auto-creates a Telegram binding for `wxid` when WebUI sends a message in coexist mode
    /// with `AUTO_CREATE_GROUPS=true` (`v6` parity).
    pub(crate) async fn ensure_binding_for_wxid_webui(&self, wxid: &str) -> Result<Option<Binding>> {
        if let Some(b) = self.store.get_binding_by_wxid(wxid).await? {
            return Ok(Some(b));
        }
        if !self.cfg.auto_create_group {
            return Ok(None);
        }
        let Some(self_wxid) = self.active_wxid().await else {
            return Ok(None);
        };
        let is_room = wxid.ends_with("@chatroom") || wxid.ends_with("@im.chatroom");
        let official = self.is_official_account(&self_wxid, wxid, is_room).await;
        let rt_cfg = self.runtime_cfg.read().await.clone();
        let synthetic = CanonicalMessage {
            msg_id: 0,
            new_msg_id: String::new(),
            conversation_id: wxid.to_string(),
            sender_id: self_wxid.clone(),
            is_room,
            is_self: true,
            create_time: Utc::now().timestamp(),
            content: MessageContent::Text {
                text: String::new(),
            },
            push_content: None,
            raw_content: String::new(),
        };
        self.resolve_or_create_binding(&self_wxid, &synthetic, official, &rt_cfg)
            .await
    }

    async fn resolve_or_create_binding(
        &self,
        self_wxid: &str,
        msg: &CanonicalMessage,
        official: Option<bool>,
        rt_cfg: &BotRuntimeConfig,
    ) -> Result<Option<Binding>> {
        if msg.conversation_id.is_empty() || msg.conversation_id == self_wxid {
            return Ok(None);
        }
        if let Some(b) = self.store.get_binding_by_wxid(&msg.conversation_id).await? {
            return Ok(Some(b));
        }
        let _guard = self.group_create_lock.write().await;
        if let Some(b) = self.store.get_binding_by_wxid(&msg.conversation_id).await? {
            // Existing destinations only move on an explicit /fold or /popout.
            return Ok(Some(b));
        }
        if !self.cfg.auto_create_group {
            return Ok(None);
        }
        // Only block auto-recreation on hard conflicts (ambiguous/legacy conflict), NOT ordinary /unbind.
        if self.store.is_binding_conflict(&msg.conversation_id).await? {
            return Ok(None);
        }
        // Only fail closed on unclassified (`official == None`) when the active forum mode
        // depends on official classification (`official_only`/`categorized`). In `off` and
        // `unified` modes (and for `"app"`), routing does not depend on `official` (`v6` parity).
        let mode = self.cfg.forum_mode(&rt_cfg.forum_topics_mode);
        let official_resolved = match official {
            Some(v) => v,
            None if msg.conversation_id == "app" => true,
            None if mode == "off" || mode == "unified" => false,
            None => return Ok(None),
        };
        let prev_standalone = self
            .store
            .get_kv(&format!("route:standalone:{}", msg.conversation_id))
            .await
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<Binding>(&raw).ok());
        let (title, avatar_url) = self
            .conversation_meta(&msg.conversation_id, msg.is_room)
            .await;
        if let Some(category) = self.forum_for(official_resolved, msg.is_room, &rt_cfg.forum_topics_mode) {
            let (chat, topic) = self
                .new_topic(category, &title, &msg.conversation_id)
                .await?;
            let binding = Binding {
                wxid: msg.conversation_id.clone(),
                tg_chat_id: chat,
                tg_topic_id: Some(topic),
                title: title.clone(),
                is_room: msg.is_room,
                enabled: prev_standalone.as_ref().map(|p| p.enabled).unwrap_or(true),
                forward_others: prev_standalone
                    .as_ref()
                    .map(|p| p.forward_others)
                    .unwrap_or(false),
                avatar_hash: String::new(),
                updated_at: Utc::now().timestamp(),
            };
            self.store.upsert_binding(&binding).await?;
            let _ = self
                .store
                .set_kv(&format!("active-topic:{}", binding.wxid), category)
                .await;
            if let Ok(raw_b) = serde_json::to_string(&binding) {
                let _ = self
                    .store
                    .set_kv(&format!("route:{category}:{}", binding.wxid), &raw_b)
                    .await;
            }
            if official_resolved {
                self.store
                    .upsert_official_topic(&binding.wxid, chat, topic, &title)
                    .await?;
            }
            return Ok(Some(binding));
        }

        // 2. Auto-create dedicated Telegram group via User MTProto (parity with original v6)
        if let Some(user_mtp) = &self.user_mtproto
            && user_mtp.is_authorized().await
        {
            match user_mtp
                .create_bound_group(
                    &title,
                    self.owner_id(),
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
                    if self.cfg.auto_sync_group_meta {
                        self.spawn_sync_group_avatar(user_mtp.clone(), binding.clone(), avatar_url)
                            .await;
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

    /// Synchronizes a bound Telegram group's title & full-res JPEG avatar (or Forum Topic title)
    /// from WeChat metadata, honoring `deleteTitleNotices` and `deleteAvatarNotices`.
    pub(crate) async fn sync_telegram_binding_metadata(
        &self,
        binding: &Binding,
        new_title: &str,
        avatar_url: &str,
        force_avatar: bool,
    ) -> bool {
        self.sync_telegram_binding_metadata_opts(binding, new_title, avatar_url, force_avatar, false)
            .await
    }

    pub(crate) async fn sync_telegram_binding_metadata_opts(
        &self,
        binding: &Binding,
        new_title: &str,
        avatar_url: &str,
        force_avatar: bool,
        force_title: bool,
    ) -> bool {
        let mut updated = binding.clone();
        let mut synced_tg = false;
        let rt_cfg = self.runtime_cfg.read().await.clone();
        let clean_title = new_title.trim();

        if let Some(tid) = binding.tg_topic_id {
            if !clean_title.is_empty() && (force_title || clean_title != binding.title) {
                match self
                    .tg
                    .edit_forum_topic(binding.tg_chat_id, tid, clean_title)
                    .await
                {
                    Ok(_) => {
                        synced_tg = true;
                    }
                    Err(err) if err.to_string().contains("TOPIC_NOT_MODIFIED") => {}
                    Err(_) => {}
                }
                if clean_title != binding.title {
                    updated.title = clean_title.to_string();
                    updated.updated_at = Utc::now().timestamp();
                    let _ = self.store.update_binding(&updated).await;
                }
            }
            return synced_tg;
        }

        if binding.tg_chat_id >= 0 {
            return false;
        }
        let Some(user_mtp) = &self.user_mtproto else {
            return false;
        };
        if !user_mtp.is_authorized().await {
            return false;
        }

        // 1. Sync Telegram group title (+ delete title notice if enabled)
        if !clean_title.is_empty() && (force_title || clean_title != binding.title) {
            match user_mtp
                .update_group_title(binding.tg_chat_id, clean_title)
                .await
            {
                Ok(notice_ids) => {
                    synced_tg = true;
                    if clean_title != binding.title {
                        updated.title = clean_title.to_string();
                        updated.updated_at = Utc::now().timestamp();
                        let _ = self.store.update_binding(&updated).await;
                    }
                    if rt_cfg.delete_title_notices {
                        crate::notices::cleanup(
                            self.store.as_ref(),
                            &self.tg,
                            binding,
                            true,
                            &notice_ids,
                        )
                        .await;
                    }
                }
                Err(err) => {
                    warn!(chat_id = binding.tg_chat_id, %err, "sync update_group_title failed");
                }
            }
        }

        // 2. Sync Telegram group avatar (full-res `/0` + RGB JPEG + dHash dedup + notice cleanup)
        let mut url = avatar_url.trim().to_string();
        if url.is_empty()
            && let Some(self_wxid) = self.active_wxid().await
            && let Ok((contacts, rooms)) = self
                .wx
                .get_contact_details(&self_wxid, std::slice::from_ref(&binding.wxid))
                .await
        {
            if let Some(r) = rooms.into_iter().next() {
                url = r.avatar_url.clone();
                let _ = self.store.upsert_room(&r).await;
            } else if let Some(c) = contacts.into_iter().next() {
                url = c.avatar_url.clone();
                let _ = self.store.upsert_contact(&c).await;
            }
        }
        if !url.is_empty() {
            let hi_res = large_wechat_avatar_url(&url);
            let raw = match self.wx.download_url_bytes(&hi_res).await {
                Ok(b) if !b.is_empty() => Some(b),
                _ => self
                    .wx
                    .download_url_bytes(&url)
                    .await
                    .ok()
                    .filter(|b| !b.is_empty()),
            };
            if let Some(raw_bytes) = raw {
                // Compute dHash on raw source bytes before JPEG re-encoding (`v6:GroupAvatar.ts` parity).
                let new_dhash = compute_avatar_dhash(&raw_bytes).unwrap_or_default();
                let mut unchanged = !force_avatar
                    && !new_dhash.is_empty()
                    && !updated.avatar_hash.is_empty()
                    && dhash_distance(&updated.avatar_hash, &new_dhash).is_some_and(|d| d <= 4);
                // Compare directly against Telegram's current group photo to avoid redundant EditPhoto + notices
                // when migrating/re-syncing an unchanged avatar (`v6:GroupAvatar.ts` parity).
                if !unchanged
                    && !force_avatar
                    && let Some(tg_photo) = self.tg.get_chat_photo_bytes(binding.tg_chat_id).await
                    && bridge_media::avatars_similar(&raw_bytes, &tg_photo)
                {
                    unchanged = true;
                    if !new_dhash.is_empty() && updated.avatar_hash != new_dhash {
                        updated.avatar_hash = new_dhash.clone();
                        updated.updated_at = Utc::now().timestamp();
                        let _ = self.store.update_binding(&updated).await;
                    }
                }
                if !unchanged {
                    let jpeg = prepare_group_avatar_jpeg(&raw_bytes).unwrap_or(raw_bytes);
                    match user_mtp.update_group_avatar(binding.tg_chat_id, jpeg).await {
                        Ok(notice_ids) => {
                            synced_tg = true;
                            if !new_dhash.is_empty() {
                                updated.avatar_hash = new_dhash;
                                updated.updated_at = Utc::now().timestamp();
                                let _ = self.store.update_binding(&updated).await;
                            }
                            if binding.is_room || rt_cfg.delete_avatar_notices {
                                crate::notices::cleanup(
                                    self.store.as_ref(),
                                    &self.tg,
                                    binding,
                                    false,
                                    &notice_ids,
                                )
                                .await;
                            }
                        }
                        Err(err) => {
                            warn!(chat_id = binding.tg_chat_id, %err, "sync update_group_avatar failed");
                        }
                    }
                }
            }
        }
        synced_tg
    }

    async fn unarchive_chat_id_if_needed(&self, tg_chat_id: i64, is_topic: bool) {
        if is_topic || tg_chat_id >= 0 {
            return;
        }
        if self
            .store
            .managed_forum_ids()
            .await
            .is_ok_and(|ids| ids.contains(&tg_chat_id))
        {
            return;
        }
        let now_ts = Utc::now().timestamp();
        if self
            .archive_flood_until
            .load(std::sync::atomic::Ordering::Relaxed)
            > now_ts
        {
            return;
        }
        // Always unarchive previously auto-archived chats when they become active, even if
        // `auto_archive` was later toggled off — never drop tracking while User MTProto is offline!
        let Some(user) = &self.user_mtproto else {
            return;
        };
        if !user.is_authorized().await {
            return;
        }
        let was_archived = self.archived.lock().await.remove(&tg_chat_id);
        if was_archived {
            match user.archive_chats(&[tg_chat_id], false).await {
                Ok(()) => {
                    let snapshot = self.archived.lock().await.clone();
                    save_auto_archived_state(&snapshot);
                    info!(chat_id = tg_chat_id, "auto-unarchived active Telegram chat");
                }
                Err(err) => {
                    if let Some(wait) = crate::commands::parse_flood_wait_secs(&err.to_string()) {
                        let backoff = (wait as i64).saturating_add(10).max(60);
                        self.archive_flood_until.store(
                            Utc::now().timestamp() + backoff,
                            std::sync::atomic::Ordering::Relaxed,
                        );
                    }
                    self.archived.lock().await.insert(tg_chat_id);
                    warn!(chat_id = tg_chat_id, %err, "auto-unarchive failed");
                }
            }
        }
    }

    async fn unarchive_if_needed(&self, b: &Binding) {
        if b.tg_topic_id.is_some() || !b.enabled {
            return;
        }
        self.unarchive_chat_id_if_needed(b.tg_chat_id, false).await;
    }

    pub async fn run_auto_archive_sweep(&self) {
        if !self.runtime_cfg.read().await.auto_archive {
            return;
        }
        let now_ts = Utc::now().timestamp();
        if self
            .archive_flood_until
            .load(std::sync::atomic::Ordering::Relaxed)
            > now_ts
        {
            return;
        }
        let Some(user) = &self.user_mtproto else {
            return;
        };
        if !user.is_authorized().await {
            return;
        }
        let days = bridge_webui::v6_setting(self.store.as_ref(), "AUTO_ARCHIVE_DAYS")
            .await
            .ok()
            .flatten()
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|n| (1..=36500).contains(n))
            .unwrap_or(7);
        let cutoff = now_ts - days * 86400;
        let dialogs = match user.dialog_snapshots().await {
            Ok(d) => d,
            Err(err) => {
                let s = err.to_string();
                if let Some(wait) = crate::commands::parse_flood_wait_secs(&s) {
                    let backoff = (wait as i64).saturating_add(10).max(60);
                    self.archive_flood_until.store(
                        Utc::now().timestamp() + backoff,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                }
                warn!(%err, "auto-archive sweep failed to list Telegram dialogs");
                return;
            }
        };
        let by_chat: HashMap<i64, _> = dialogs.into_iter().map(|d| (d.chat_id, d)).collect();
        let Ok(bindings) = self.store.list_bindings().await else {
            return;
        };
        // Only exclude managed Forum supergroups (NEVER exclude retired/standalone chats).
        let managed_forums: HashSet<i64> = self
            .store
            .managed_forum_ids()
            .await
            .unwrap_or_default()
            .into_iter()
            .collect();
        let bound_chat_ids: HashSet<i64> = bindings.iter().map(|b| b.tg_chat_id).collect();
        let superseded_standalone: HashSet<i64> = {
            let mut set = HashSet::new();
            for b in &bindings {
                if b.tg_topic_id.is_some()
                    && let Ok(Some(raw)) = self
                        .store
                        .get_kv(&format!("route:standalone:{}", b.wxid))
                        .await
                    && let Ok(old_b) = serde_json::from_str::<Binding>(&raw)
                {
                    set.insert(old_b.tg_chat_id);
                }
            }
            set
        };
        const MAX_ARCHIVE_PER_SWEEP: usize = 100;
        let mut archive_candidates: Vec<(i64, i64)> = Vec::new();
        let mut restore = Vec::new();
        let eligible_unarchive_ids: HashSet<i64> = bindings
            .iter()
            .filter(|b| {
                b.tg_topic_id.is_none()
                    && !managed_forums.contains(&b.tg_chat_id)
                    && b.enabled
                    && !superseded_standalone.contains(&b.tg_chat_id)
            })
            .map(|b| b.tg_chat_id)
            .collect();
        // Preserve previously tracked eligible chats that weren't returned in a partial snapshot.
        let mut tracked: HashSet<i64> = self
            .archived
            .lock()
            .await
            .iter()
            .copied()
            .filter(|id| !by_chat.contains_key(id) && eligible_unarchive_ids.contains(id))
            .collect();
        for b in &bindings {
            if b.tg_topic_id.is_some() || managed_forums.contains(&b.tg_chat_id) {
                continue;
            }
            let Some(snap) = by_chat.get(&b.tg_chat_id) else {
                continue;
            };
            // Match `v6:TelegramAutoArchiveService.ts:107-108,470`: rely on Telegram dialog
            // timestamp (`snap.last_message_date`) so muted/blacklisted WebUI rows and
            // `self_message=false` mobile chats never suppress archiving or falsely unarchive.
            let last_active = snap.last_message_date;
            if snap.archived {
                if eligible_unarchive_ids.contains(&b.tg_chat_id) {
                    tracked.insert(b.tg_chat_id);
                    if last_active >= cutoff && restore.len() < MAX_ARCHIVE_PER_SWEEP {
                        restore.push(b.tg_chat_id);
                    }
                }
            } else if !snap.pinned && last_active > 0 && last_active < cutoff {
                archive_candidates.push((last_active, b.tg_chat_id));
            }
        }
        // Sort oldest-inactive first before capping at MAX_ARCHIVE_PER_SWEEP (`v6:TelegramAutoArchiveService.ts:107-112`).
        archive_candidates.sort_by_key(|&(ts, _)| ts);
        let archive: Vec<i64> = archive_candidates
            .into_iter()
            .take(MAX_ARCHIVE_PER_SWEEP)
            .map(|(_, id)| id)
            .collect();
        // Also auto-archive inactive 2-member orphan basic groups (`v6` parity),
        // without adding unbound orphans into `tracked` (`auto-archived-chats.json`).
        let owner_id = self.owner_id();
        let mut orphan_archive = Vec::new();
        let mut orphan_candidates: Vec<_> = by_chat
            .values()
            .filter(|snap| {
                !snap.archived
                    && !snap.pinned
                    && snap.is_active_basic_group
                    && matches!(snap.participants_count, Some(2) | None)
                    && snap.chat_id < 0
                    && snap.chat_id > -1_000_000_000_000
                    && !bound_chat_ids.contains(&snap.chat_id)
                    && !managed_forums.contains(&snap.chat_id)
                    && snap.last_message_date > 0
                    && snap.last_message_date < cutoff
            })
            .collect();
        orphan_candidates.sort_by_key(|snap| snap.last_message_date);
        let orphan_budget = MAX_ARCHIVE_PER_SWEEP.saturating_sub(archive.len());
        for snap in orphan_candidates.into_iter().take(orphan_budget) {
            if archive.len() + orphan_archive.len() >= MAX_ARCHIVE_PER_SWEEP {
                break;
            }
            match user.basic_participants(snap.chat_id).await {
                Ok((ids, _))
                    if ids.len() == 2
                        && ids.contains(&self.bot_id)
                        && ids.contains(&owner_id) =>
                {
                    orphan_archive.push(snap.chat_id);
                }
                Err(err) => {
                    if let Some(wait) = crate::commands::parse_flood_wait_secs(&err.to_string()) {
                        let backoff = (wait as i64).saturating_add(10).max(60);
                        self.archive_flood_until.store(
                            Utc::now().timestamp() + backoff,
                            std::sync::atomic::Ordering::Relaxed,
                        );
                        break;
                    }
                }
                _ => {}
            }
        }
        let mut archived_ok = 0usize;
        let mut flood_hit = false;
        for ids in archive.chunks(20) {
            match user.archive_chats(ids, true).await {
                Ok(()) => {
                    archived_ok += ids.len();
                    tracked.extend(ids.iter().copied().filter(|id| eligible_unarchive_ids.contains(id)));
                }
                Err(err) => {
                    let s = err.to_string();
                    warn!(%err, count = ids.len(), "auto-archive batch failed");
                    if let Some(wait) = crate::commands::parse_flood_wait_secs(&s) {
                        let backoff = (wait as i64).saturating_add(10).max(60);
                        self.archive_flood_until.store(
                            Utc::now().timestamp() + backoff,
                            std::sync::atomic::Ordering::Relaxed,
                        );
                        flood_hit = true;
                        break;
                    }
                }
            }
        }
        if !flood_hit {
            for ids in orphan_archive.chunks(20) {
                match user.archive_chats(ids, true).await {
                    Ok(()) => archived_ok += ids.len(),
                    Err(err) => {
                        let s = err.to_string();
                        warn!(%err, count = ids.len(), "auto-archive orphan batch failed");
                        if let Some(wait) = crate::commands::parse_flood_wait_secs(&s) {
                            let backoff = (wait as i64).saturating_add(10).max(60);
                            self.archive_flood_until.store(
                                Utc::now().timestamp() + backoff,
                                std::sync::atomic::Ordering::Relaxed,
                            );
                            flood_hit = true;
                            break;
                        }
                    }
                }
            }
        }
        let mut unarchived_ok = 0usize;
        if !flood_hit {
            let remaining_budget = MAX_ARCHIVE_PER_SWEEP.saturating_sub(archived_ok);
            for ids in restore
                .iter()
                .take(remaining_budget)
                .copied()
                .collect::<Vec<_>>()
                .chunks(20)
            {
                match user.archive_chats(ids, false).await {
                    Ok(()) => {
                        unarchived_ok += ids.len();
                        for id in ids {
                            tracked.remove(id);
                        }
                    }
                    Err(err) => {
                        let s = err.to_string();
                        warn!(%err, count = ids.len(), "auto-unarchive batch failed");
                        if let Some(wait) = crate::commands::parse_flood_wait_secs(&s) {
                            let backoff = (wait as i64).saturating_add(10).max(60);
                            self.archive_flood_until.store(
                                Utc::now().timestamp() + backoff,
                                std::sync::atomic::Ordering::Relaxed,
                            );
                            break;
                        }
                    }
                }
            }
        }
        if archived_ok > 0 || unarchived_ok > 0 || !tracked.is_empty() {
            info!(
                archived = archived_ok,
                unarchived = unarchived_ok,
                tracked = tracked.len(),
                "auto-archive sweep finished"
            );
        }
        tracked.retain(|id| eligible_unarchive_ids.contains(id));
        save_auto_archived_state(&tracked);
        *self.archived.lock().await = tracked;
        self.archived_initialized
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Downloads the WeChat contact/room avatar (upgrading to `/0` full-res and fetching from
    /// WeChat if uncached), normalizes to RGB JPEG, uploads to Telegram via `EditChatPhoto`,
    /// stores its dHash, and optionally cleans up the service notice.
    pub(crate) async fn spawn_sync_group_avatar(
        &self,
        user_mtp: UserMtprotoClient,
        mut binding: Binding,
        avatar_url: String,
    ) {
        let wx = self.wx.clone();
        let store = Arc::clone(&self.store);
        let tg = self.tg.clone();
        let self_wxid = self.active_wxid().await.unwrap_or_default();
        let delete_notices = binding.is_room || self.runtime_cfg.read().await.delete_avatar_notices;
        let routes = self.group_create_lock.clone();
        tokio::spawn(async move {
            let mut url = avatar_url;
            if url.trim().is_empty()
                && !self_wxid.is_empty()
                && let Ok((contacts, rooms)) = wx
                    .get_contact_details(&self_wxid, std::slice::from_ref(&binding.wxid))
                    .await
            {
                if let Some(r) = rooms.into_iter().next() {
                    url = r.avatar_url.clone();
                    let _ = store.upsert_room(&r).await;
                } else if let Some(c) = contacts.into_iter().next() {
                    url = c.avatar_url.clone();
                    let _ = store.upsert_contact(&c).await;
                }
            }
            if url.trim().is_empty() {
                return;
            }
            let hi_res = large_wechat_avatar_url(&url);
            let raw = match wx.download_url_bytes(&hi_res).await {
                Ok(b) if !b.is_empty() => b,
                _ => match wx.download_url_bytes(&url).await {
                    Ok(b) if !b.is_empty() => b,
                    Err(err) => {
                        warn!(wxid = %binding.wxid, %err, "failed to download WeChat group avatar");
                        return;
                    }
                    _ => return,
                },
            };
            let new_dhash = compute_avatar_dhash(&raw).unwrap_or_default();
            let unchanged = !new_dhash.is_empty()
                && !binding.avatar_hash.is_empty()
                && dhash_distance(&binding.avatar_hash, &new_dhash).is_some_and(|d| d <= 4);
            if unchanged {
                return;
            }
            if let Some(tg_photo) = tg.get_chat_photo_bytes(binding.tg_chat_id).await
                && bridge_media::avatars_similar(&raw, &tg_photo)
            {
                if !new_dhash.is_empty() && binding.avatar_hash != new_dhash {
                    binding.avatar_hash = new_dhash;
                    let _ = store.update_binding(&binding).await;
                }
                return;
            }
            let jpeg = prepare_group_avatar_jpeg(&raw).unwrap_or(raw);
            let _route = routes.read().await;
            if !matches!(store.get_binding_by_tg(binding.tg_chat_id,binding.tg_topic_id).await,Ok(Some(current)) if current.wxid==binding.wxid)
            {
                return;
            }
            match user_mtp.update_group_avatar(binding.tg_chat_id, jpeg).await {
                Ok(notice_ids) => {
                    if !new_dhash.is_empty() {
                        binding.avatar_hash = new_dhash;
                        let _ = store.update_binding(&binding).await;
                    }
                    if delete_notices {
                        crate::notices::cleanup(store.as_ref(), &tg, &binding, false, &notice_ids)
                            .await;
                    }
                }
                Err(err) => {
                    warn!(chat_id = binding.tg_chat_id, wxid = %binding.wxid, %err, "failed to set Telegram group avatar");
                }
            }
        });
    }

    pub(crate) async fn conversation_meta(&self, wxid: &str, is_room: bool) -> (String, String) {
        if !is_room && wxid == "app" {
            return ("服务通知".to_string(), String::new());
        }
        if is_room {
            match self.store.get_room(wxid).await.ok().flatten() {
                Some(r) => (
                    self.group_title(true, &r.name, &r.remark, r.display_name())
                        .await,
                    r.avatar_url,
                ),
                None => (wxid.to_string(), String::new()),
            }
        } else {
            match self.store.get_contact(wxid).await.ok().flatten() {
                Some(c) => (
                    self.group_title(false, &c.nickname, &c.remark, c.display_name())
                        .await,
                    c.avatar_url,
                ),
                None => (wxid.to_string(), String::new()),
            }
        }
    }

    async fn resolve_sender_name(&self, self_wxid: &str, msg: &CanonicalMessage) -> String {
        if msg.is_self {
            if msg.is_room
                && let Ok(Some(m)) = self
                    .store
                    .get_room_member(&msg.conversation_id, self_wxid)
                    .await
            {
                let name = m.best_name();
                if !name.is_empty() && name != self_wxid {
                    return name.to_string();
                }
            }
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
                    let name = m.best_name();
                    if !name.is_empty() && name != msg.sender_id {
                        return name.to_string();
                    }
                }
            }
        }
        if let Ok(Some(c)) = self.store.get_contact(&msg.sender_id).await {
            let name = c.display_name();
            if !name.is_empty() && name != msg.sender_id {
                return name.to_string();
            }
        }
        msg.sender_id.clone()
    }

    async fn resolve_quote_sender_name(
        &self,
        msg: &CanonicalMessage,
        refer_sender_id: &str,
        refer_sender_name: &str,
    ) -> String {
        let raw_name = refer_sender_name.trim();
        let raw_id = refer_sender_id.trim();
        if !raw_name.is_empty() && raw_name != raw_id {
            return raw_name.to_string();
        }
        if !raw_id.is_empty() {
            if let Ok(Some(c)) = self.store.get_contact(raw_id).await {
                let name = c.display_name();
                if !name.is_empty() && name != raw_id {
                    return name.to_string();
                }
            }
            if msg.is_room
                && let Ok(Some(m)) = self
                    .store
                    .get_room_member(&msg.conversation_id, raw_id)
                    .await
            {
                let name = m.best_name();
                if !name.is_empty() && name != raw_id {
                    return name.to_string();
                }
            }
        }
        if !raw_name.is_empty() {
            raw_name.to_string()
        } else {
            raw_id.to_string()
        }
    }

    async fn resolve_self_mention_names(&self, self_wxid: &str, room_wxid: &str) -> Vec<String> {
        let mut names = Vec::new();
        if let Ok(Some(member)) = self.store.get_room_member(room_wxid, self_wxid).await {
            for candidate in [member.display_name.trim(), member.nickname.trim()] {
                if !candidate.is_empty() && candidate != self_wxid {
                    names.push(candidate.to_string());
                }
            }
        }
        if let Ok(Some(session)) = self.store.get_session().await {
            let nick = session.nickname.trim();
            if !nick.is_empty() && nick != self_wxid {
                names.push(nick.to_string());
            }
        }
        if let Ok(Some(contact)) = self.store.get_contact(self_wxid).await {
            for candidate in [contact.nickname.trim(), contact.remark.trim()] {
                if !candidate.is_empty() && candidate != self_wxid {
                    names.push(candidate.to_string());
                }
            }
        }
        names
    }

    /// Processes due outbox items with persistent retry & backoff.
    pub async fn drain_outbox_once(self: &Arc<Self>, pool: &mut tokio::task::JoinSet<()>) {
        while let Some(result) = pool.try_join_next() {
            if let Err(e) = result {
                error!(%e,"delivery worker failed");
            }
        }
        let available = 8usize.saturating_sub(pool.len());
        if available == 0 {
            return;
        }
        let now = Utc::now().timestamp();
        let items = match self.store.claim_due_outbox(now, available as i64).await {
            Ok(list) => list,
            Err(err) => {
                error!(%err, "failed to claim due outbox items");
                return;
            }
        };
        for item in items {
            let bridge = Arc::clone(self);
            pool.spawn(async move { bridge.send_claimed(item).await });
        }
    }

    async fn recover_dead_topic(&self, item: &mut OutboxItem, err_desc: &str) -> bool {
        let Some(old_tid) = item.tg_topic_id else {
            return false;
        };
        let _guard = self.group_create_lock.write().await;
        let Ok(Some(mut binding)) = self
            .store
            .get_binding_by_tg(item.tg_chat_id, Some(old_tid))
            .await
        else {
            return false;
        };
        if binding.wxid != item.wx_conversation_id {
            return false;
        }
        let lower = err_desc.to_ascii_lowercase();
        let forum_deleted = lower.contains("chat not found")
            || lower.contains("bot was kicked")
            || lower.contains("bot is not a member")
            || lower.contains("group chat was deactivated")
            || (lower.contains("supergroup") && lower.contains("deactivated"))
            || lower.contains("channel_invalid")
            || lower.contains("channel_private")
            || lower.contains("chat_id_invalid");
        let rt_mode = self.runtime_cfg.read().await.forum_topics_mode.clone();
        let old_chat_id = item.tg_chat_id;
        // Prefer the dead forum's exact stored category (`forum:*` / `official_forum_chat_id` / `active-topic:{wxid}`)
        // before falling back to live `is_official_account` classification (`v6:ChatForumService.ts:347-370`).
        let mut stored_cat: Option<&'static str> = None;
        for key in ["official", "room", "contact", "unified"] {
            if let Ok(Some(v)) = self.store.get_kv(&format!("forum:{key}")).await
                && v.trim().parse::<i64>().ok() == Some(old_chat_id)
            {
                stored_cat = Some(key);
                break;
            }
        }
        if stored_cat.is_none()
            && self
                .store
                .get_official_forum_chat_id()
                .await
                .ok()
                .flatten()
                == Some(old_chat_id)
        {
            stored_cat = Some("official");
        }
        if stored_cat.is_none()
            && let Ok(Some(active_cat)) = self
                .store
                .get_kv(&format!("active-topic:{}", binding.wxid))
                .await
        {
            stored_cat = match active_cat.trim() {
                "official" => Some("official"),
                "room" => Some("room"),
                "contact" => Some("contact"),
                "unified" => Some("unified"),
                _ => None,
            };
        }
        let official = if stored_cat == Some("official")
            || binding.wxid == "app"
            || binding.wxid.ends_with("@app")
        {
            true
        } else if binding.is_room || binding.wxid.ends_with("@openim") {
            false
        } else {
            let cached = self
                .store
                .get_contact(&binding.wxid)
                .await
                .ok()
                .flatten()
                .and_then(|c| is_official_verify_flag(c.verify_flag));
            if let Some(f) = cached {
                f
            } else if let Some(wx) = self.active_wxid().await {
                self.is_official_account(&wx, &binding.wxid, false).await == Some(true)
            } else {
                false
            }
        };
        let cat = stored_cat
            .or_else(|| self.forum_for(official, binding.is_room, &rt_mode))
            .unwrap_or(if official { "official" } else { "unified" });
        if forum_deleted {
            // Respect explicitly pinned `*_FORUM_CHAT_ID` settings: never silently replace a user-pinned forum.
            let env_key = format!(
                "{}_FORUM_CHAT_ID",
                if cat == "official" {
                    "OFFICIAL_ACCOUNT".to_string()
                } else {
                    cat.to_uppercase()
                }
            );
            let pinned_id = bridge_webui::v6_setting(self.store.as_ref(), &env_key)
                .await
                .ok()
                .flatten()
                .and_then(|s| s.trim().parse::<i64>().ok())
                .or_else(|| (cat == "unified").then_some(self.cfg.tg_forum_chat_id).flatten());
            if pinned_id == Some(old_chat_id) {
                warn!(
                    chat_id = old_chat_id,
                    env_key = %env_key,
                    "configured pinned forum chat is unreachable; refusing to silently replace it"
                );
                return false;
            }
            for key in ["contact", "room", "official", "unified"] {
                let kv_key = format!("forum:{key}");
                if let Ok(Some(v)) = self.store.get_kv(&kv_key).await
                    && v.parse::<i64>().ok() == Some(item.tg_chat_id)
                {
                    let _ = self.store.set_kv(&kv_key, "").await;
                }
            }
            if self
                .store
                .get_official_forum_chat_id()
                .await
                .ok()
                .flatten()
                == Some(item.tg_chat_id)
            {
                let _ = self.store.save_official_forum_chat_id(0).await;
            }
        }
        if let Some(account) = self.active_wxid().await {
            let intent_key = format!("topic-intent:{account}:{}:{}", item.tg_chat_id, binding.wxid);
            let _ = self.store.set_kv(&intent_key, "").await;
        }
        let Ok((new_chat, new_topic)) = self.new_topic(cat, &binding.title, &binding.wxid).await
        else {
            return false;
        };
        binding.tg_chat_id = new_chat;
        binding.tg_topic_id = Some(new_topic);
        binding.updated_at = Utc::now().timestamp();
        if self.store.upsert_binding(&binding).await.is_err() {
            return false;
        }
        let _ = self
            .store
            .set_kv(&format!("active-topic:{}", binding.wxid), cat)
            .await;
        if let Ok(raw_b) = serde_json::to_string(&binding) {
            let _ = self
                .store
                .set_kv(&format!("route:{cat}:{}", binding.wxid), &raw_b)
                .await;
        }
        if official {
            let _ = self
                .store
                .upsert_official_topic(&binding.wxid, new_chat, new_topic, &binding.title)
                .await;
        }
        let _ = self
            .store
            .update_outbox_destination(item.id, new_chat, Some(new_topic))
            .await;
        if forum_deleted && new_chat != old_chat_id {
            // Clean up sibling bindings pointing at the deleted forum chat so future messages recreate topics cleanly,
            // while preserving any folded `route:standalone:{wxid}` snapshot for `/orphans` protection & `/popout`.
            if let Ok(all_bindings) = self.store.list_bindings().await {
                for sib in all_bindings {
                    if sib.tg_chat_id == old_chat_id && sib.wxid != binding.wxid {
                        let stand_key = format!("route:standalone:{}", sib.wxid);
                        let prev_stand = self.store.get_kv(&stand_key).await.ok().flatten();
                        let _ = self.store.delete_binding(&sib.wxid).await;
                        if let Some(account) = self.active_wxid().await {
                            let sib_intent =
                                format!("topic-intent:{account}:{old_chat_id}:{}", sib.wxid);
                            let _ = self.store.set_kv(&sib_intent, "").await;
                        }
                        if let Some(raw) = prev_stand.filter(|s| !s.trim().is_empty()) {
                            let _ = self.store.set_kv(&stand_key, &raw).await;
                        }
                    }
                }
            }
        }
        item.tg_chat_id = new_chat;
        item.tg_topic_id = Some(new_topic);
        item.reply_to_tg_msg_id = None;
        warn!(
            wxid = %binding.wxid,
            old_topic = old_tid,
            new_chat,
            new_topic,
            "recovered deleted/closed Telegram forum topic automatically"
        );
        if forum_deleted && new_chat != old_chat_id {
            let owner = self.owner_id();
            if owner > 0 {
                let _ = self
                    .tg
                    .send_message(
                        owner,
                        &format!(
                            "⚠️ 原话题群不可用（<code>{}</code>），已自动重建新话题群（<code>{}</code>）并迁移「<b>{}</b>」。",
                            old_chat_id,
                            new_chat,
                            escape_html(&binding.title)
                        ),
                        &SendOptions::default(),
                    )
                    .await;
            }
        }
        true
    }

    async fn send_claimed(&self, mut item: OutboxItem) {
        let mut outcome = self.deliver_outbox_item(&item).await;
        // If another concurrent item just rebuilt a dead topic/binding, follow the new enabled route once
        // (never rewrite original-route `recall:` items).
        if !item.dedup_key.starts_with("recall:")
            && let Err(TelegramError::Api { code: 409, .. }) = outcome
            && let Ok(Some(fresh)) = self
                .store
                .get_binding_by_wxid(&item.wx_conversation_id)
                .await
            && fresh.enabled
            && (fresh.tg_chat_id != item.tg_chat_id || fresh.tg_topic_id != item.tg_topic_id)
        {
            item.tg_chat_id = fresh.tg_chat_id;
            item.tg_topic_id = fresh.tg_topic_id;
            item.reply_to_tg_msg_id = None;
            let _ = self
                .store
                .update_outbox_destination(item.id, fresh.tg_chat_id, fresh.tg_topic_id)
                .await;
            outcome = self.deliver_outbox_item(&item).await;
        }
        if let Err(TelegramError::Api {
            code: 400 | 403,
            ref description,
        }) = outcome
        {
            let lower = description.to_ascii_lowercase();
            if let Some(tid) = item.tg_topic_id {
                if lower.contains("topic_closed") {
                    if self.tg.reopen_forum_topic(item.tg_chat_id, tid).await.is_ok() {
                        outcome = self.deliver_outbox_item(&item).await;
                    }
                } else if lower.contains("message thread not found")
                    || lower.contains("topic_deleted")
                    || lower.contains("chat not found")
                    || lower.contains("bot was kicked")
                    || lower.contains("bot is not a member")
                    || lower.contains("group chat was deactivated")
                    || (lower.contains("supergroup") && lower.contains("deactivated"))
                    || lower.contains("channel_invalid")
                    || lower.contains("channel_private")
                    || lower.contains("chat_id_invalid")
                {
                    let desc_owned = description.clone();
                    if self.recover_dead_topic(&mut item, &desc_owned).await {
                        outcome = self.deliver_outbox_item(&item).await;
                    }
                }
            } else if item.tg_chat_id < 0
                && (lower.contains("bot was kicked")
                    || lower.contains("bot is not a member")
                    || lower.contains("chat not found")
                    || lower.contains("group chat was deactivated")
                    || (lower.contains("supergroup") && lower.contains("deactivated")))
            {
                let _g = self.group_create_lock.write().await;
                if let Ok(Some(cur)) = self
                    .store
                    .get_binding_by_tg(item.tg_chat_id, None)
                    .await
                    && cur.wxid == item.wx_conversation_id
                {
                    let _ = self.store.delete_binding(&cur.wxid).await;
                    self.forget_route(&cur).await;
                    warn!(
                        wxid = %cur.wxid,
                        chat_id = item.tg_chat_id,
                        "deleted dead standalone Telegram group binding after 403/deactivated"
                    );
                }
            }
        }
        if outcome.is_ok() && !item.dedup_key.starts_with("recall:") {
            self.unarchive_chat_id_if_needed(item.tg_chat_id, item.tg_topic_id.is_some())
                .await;
        }
        if let Err(err) = outcome {
            crate::notify::telegram_delivery_failure(item.attempts.max(1) as u32);
            let err_msg = err.to_string();
            if err.delivery_uncertain() {
                warn!(
                    outbox_id = item.id,
                    "Telegram delivery unconfirmed; pausing automatic replay"
                );
                self.sender_streak.reset(item.tg_chat_id, item.tg_topic_id);
                if let Err(e) = self.store.mark_outbox_unknown(item.id, &err_msg).await {
                    error!(%e,"could not save uncertain Telegram delivery");
                } else {
                    let target_remote = item
                        .dedup_key
                        .strip_prefix("recall:")
                        .and_then(|rest| rest.rsplit_once(':').map(|(_, id)| id))
                        .filter(|id| !id.is_empty() && *id != "0")
                        .unwrap_or(item.wx_msg_id.as_str());
                    let row_opt = self
                        .store
                        .get_inbox_by_remote(&item.wx_conversation_id, target_remote)
                        .await
                        .ok()
                        .flatten();
                    if let (Some(wui), Some(row)) = (&self.webui_state, &row_opt) {
                        wui.publish_event(WebUiEvent::Message {
                            message: Box::new(row.clone()),
                        });
                    }
                    if let Ok(
                        TelegramDeliveryPayload::SpoolDocument { spool_id, file_name, .. }
                        | TelegramDeliveryPayload::SpoolVideo { spool_id, file_name, .. },
                    ) = serde_json::from_str(&item.payload_json)
                    {
                        if let Ok(path) = spool_path(&spool_id) {
                            let _ = tokio::fs::remove_file(path).await;
                        }
                        if let Some(row) = row_opt {
                            let notice_opts = SendOptions {
                                topic_id: item.tg_topic_id,
                                reply_markup: Some(InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback(
                                        "🔄 重试下载",
                                        format!("wmr:{}", row.id),
                                    )
                                    .with_style("primary"),
                                ])),
                                ..Default::default()
                            };
                            let _ = self
                                .tg
                                .send_message(
                                    item.tg_chat_id,
                                    &format!(
                                        "⚠️ <b>大文件上传状态未确认</b>（{}），请核对后再决定是否重试。",
                                        escape_html(&file_name)
                                    ),
                                    &notice_opts,
                                )
                                .await;
                        }
                    }
                }
            } else if let Some(delay) = crate::delivery::retry_in(
                &err,
                item.attempts,
                self.cfg.tg_retries,
                self.cfg.tg_retry_delay_ms,
            ) {
                warn!(outbox_id = item.id, attempts = item.attempts, delay, err = %err_msg, "retrying outbox delivery");
                let _ = self
                    .store
                    .mark_outbox_retry(
                        item.id,
                        Utc::now().timestamp().saturating_add(delay),
                        &err_msg,
                    )
                    .await;
            } else {
                error!(outbox_id = item.id, attempts = item.attempts, err = %err_msg, "outbox delivery permanently failed");
                self.sender_streak.reset(item.tg_chat_id, item.tg_topic_id);
                if self
                    .store
                    .mark_outbox_failed(item.id, &err_msg)
                    .await
                    .is_ok()
                {
                    let target_remote = item
                        .dedup_key
                        .strip_prefix("recall:")
                        .and_then(|rest| rest.rsplit_once(':').map(|(_, id)| id))
                        .filter(|id| !id.is_empty() && *id != "0")
                        .unwrap_or(item.wx_msg_id.as_str());
                    let row_opt = self
                        .store
                        .get_inbox_by_remote(&item.wx_conversation_id, target_remote)
                        .await
                        .ok()
                        .flatten();
                    if let (Some(wui), Some(row)) = (&self.webui_state, &row_opt) {
                        wui.publish_event(WebUiEvent::Message {
                            message: Box::new(row.clone()),
                        });
                    }
                    if let Ok(
                        TelegramDeliveryPayload::SpoolDocument { spool_id, file_name, .. }
                        | TelegramDeliveryPayload::SpoolVideo { spool_id, file_name, .. },
                    ) = serde_json::from_str(&item.payload_json)
                    {
                        if let Ok(path) = spool_path(&spool_id) {
                            let _ = tokio::fs::remove_file(path).await;
                        }
                        if let Some(row) = row_opt {
                            let notice_opts = SendOptions {
                                topic_id: item.tg_topic_id,
                                reply_markup: Some(InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback(
                                        "🔄 重试下载",
                                        format!("wmr:{}", row.id),
                                    )
                                    .with_style("primary"),
                                ])),
                                ..Default::default()
                            };
                            let _ = self
                                .tg
                                .send_message(
                                    item.tg_chat_id,
                                    &format!(
                                        "⚠️ <b>大文件上传失败</b>（{}），可点击下方按钮重新下载发送。",
                                        escape_html(&file_name)
                                    ),
                                    &notice_opts,
                                )
                                .await;
                        }
                    }
                }
            }
        }
    }

    async fn deliver_outbox_item(&self, item: &OutboxItem) -> Result<(), TelegramError> {
        let _route = self.group_create_lock.read().await;
        self.ensure_sending(item).await?;
        if !item.dedup_key.starts_with("recall:")
            && !item.wx_msg_id.is_empty()
            && item.wx_msg_id != "0"
            && self
                .store
                .get_inbox_by_remote(&item.wx_conversation_id, &item.wx_msg_id)
                .await
                .ok()
                .flatten()
                .is_some_and(|row| row.telegram_status.as_deref() == Some("synced"))
        {
            let _ = self.store.mark_outbox_sent(item.id).await;
            return Ok(());
        }
        let current = self
            .store
            .get_binding_by_tg(item.tg_chat_id, item.tg_topic_id)
            .await
            .map_err(|_| TelegramError::Preparation("binding lookup failed".into()))?;
        let route_allowed = if item.dedup_key.starts_with("recall:") {
            // Recall notices intentionally follow the original delivered chat/topic even after
            // fold/popout (`v6:TelegramBotClient.ts:1283-1291`), as long as the conversation exists.
            current.is_some_and(|b| b.wxid == item.wx_conversation_id && b.enabled)
                || self
                    .store
                    .get_binding_by_wxid(&item.wx_conversation_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|b| b.enabled)
        } else {
            current.is_some_and(|b| b.wxid == item.wx_conversation_id && b.enabled)
        };
        if !route_allowed {
            return Err(TelegramError::Api {
                code: 409,
                description: "destination changed or disabled".into(),
            });
        }
        let mut envelope: bridge_core::OutboxPayloadEnvelope =
            serde_json::from_str(&item.payload_json).map_err(|e| TelegramError::Api {
                code: 400,
                description: format!("corrupt outbox payload: {e}"),
            })?;
        let compatible = self.compatible_display(item.tg_chat_id).await;
        // For recall notices queued while the original message was still uploading (`'sending'`),
        // dynamically re-resolve `message_links` at delivery time (`v6:TelegramBotClient.ts:1285-1290`)
        // so the recall notice natively replies to the just-delivered Telegram message.
        let resolved_reply_id = if item.reply_to_tg_msg_id.is_some() {
            item.reply_to_tg_msg_id
        } else if let Some(target_msg_id) = item
            .dedup_key
            .strip_prefix("recall:")
            .and_then(|rest| rest.rsplit_once(':').map(|(_, id)| id))
            .filter(|id| !id.is_empty() && *id != "0")
        {
            self.store
                .find_link_by_wx_msg_id(target_msg_id)
                .await
                .ok()
                .flatten()
                .filter(|l| {
                    l.tg_chat_id == item.tg_chat_id
                        && l.tg_topic_id == item.tg_topic_id
                        && l.tg_message_id > 0
                })
                .map(|l| l.tg_message_id)
        } else {
            None
        };
        let delivery_streak = envelope.streak.clone();
        if let Some(ref meta) = delivery_streak
            && meta.collapsible
            && self.sender_streak.should_collapse(
                item.tg_chat_id,
                item.tg_topic_id,
                &meta.sender_id,
                &meta.prefix,
                resolved_reply_id.is_some(),
                self.runtime_cfg.read().await.collapse_consecutive_sender,
            )
        {
            envelope.strip_streak_prefix(&meta.prefix);
        }
        let payload = envelope.payload;
        let base_opts = SendOptions {
            topic_id: item.tg_topic_id,
            reply_to_message_id: resolved_reply_id,
            reply_markup: None,
            disable_link_preview: Some(true),
            raw_wechat_content: true,
            ..Default::default()
        };

        let emoji_enabled_cfg = bridge_webui::v6_setting(
            self.store.as_ref(),
            "WECHAT_CUSTOM_EMOJI_ENABLED",
        )
        .await
        .ok()
        .flatten()
        .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no"))
        .unwrap_or(true);
        let use_custom_emoji = self
            .effective_custom_emoji_for_chat(item.tg_chat_id, !compatible && emoji_enabled_cfg)
            .await;
        let fallback_links = self.resolve_emoji_fallback_links().await;
        let render_caption_fallback = |c: &str| -> String {
            let fb = bridge_core::render_wechat_emoji_fallback_html(c, fallback_links);
            if bridge_core::visible_utf16_len(&fb) > 1024 {
                bridge_core::strip_telegram_custom_emoji(c)
            } else {
                fb
            }
        };
        let render_caption = |cap: Option<String>| -> Option<String> {
            cap.map(|c| {
                let rendered = bridge_core::render_wechat_emoji_html_with_fallback(
                    &c,
                    use_custom_emoji,
                    fallback_links,
                    Some(1024),
                );
                if rendered.contains("<tg-emoji") && bridge_core::visible_utf16_len(&rendered) > 1024
                {
                    bridge_core::strip_telegram_custom_emoji(&rendered)
                } else {
                    rendered
                }
            })
        };
        let split_long_caption = |cap: Option<String>| -> (Option<String>, Option<String>) {
            match cap {
                Some(c) if bridge_core::visible_utf16_len(&c) > 1024 => (None, Some(c)),
                other => (other, None),
            }
        };

        let mut delivered_path = None;
        let sent = match payload {
            TelegramDeliveryPayload::SpoolDocument {
                caption_html,
                file_name,
                spool_id,
            } => {
                let path = spool_path(&spool_id).map_err(|e| TelegramError::Api {
                    code: 400,
                    description: e.to_string(),
                })?;
                let bot = self
                    .bot_mtproto
                    .as_ref()
                    .ok_or_else(|| TelegramError::Preparation("Bot MTProto offline".into()))?;
                let file = tokio::fs::File::open(&path)
                    .await
                    .map_err(|e| TelegramError::Preparation(e.to_string()))?;
                let size = file
                    .metadata()
                    .await
                    .map_err(|e| TelegramError::Preparation(e.to_string()))?
                    .len() as usize;
                let (caption_rendered, overflow_caption) =
                    split_long_caption(render_caption(caption_html));
                let caption_fb = caption_rendered.as_deref().map(&render_caption_fallback);
                let (id, emoji_stripped) = bot
                    .send_large_stream_checked(
                        item.tg_chat_id,
                        item.tg_topic_id.map(|n| n as i32),
                        resolved_reply_id.map(|n| n as i32),
                        &file_name,
                        file,
                        size,
                        caption_rendered.as_deref(),
                        caption_fb.as_deref(),
                        false,
                        false,
                        None,
                        None,
                        None,
                        None,
                    )
                    .await
                    .map_err(|e| classify_mtproto_upload_error(&e))?;
                if emoji_stripped {
                    self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                    let cache_json = self.tg.export_custom_emoji_cache().to_string();
                    let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                }
                delivered_path = Some(path);
                let sent_msg = synthetic_tg_message(id, item.tg_chat_id);
                if let Some(over) = overflow_caption {
                    let mut text_opts = base_opts.clone();
                    text_opts.reply_to_message_id = Some(sent_msg.message_id);
                    let _ = self
                        .deliver_text_parts(item, &over, &text_opts, use_custom_emoji)
                        .await;
                }
                sent_msg
            }
            TelegramDeliveryPayload::SpoolVideo {
                caption_html,
                file_name,
                spool_id,
                duration_sec,
                width,
                height,
                thumb_b64,
            } => {
                let path = spool_path(&spool_id).map_err(|e| TelegramError::Api {
                    code: 400,
                    description: e.to_string(),
                })?;
                let bot = self
                    .bot_mtproto
                    .as_ref()
                    .ok_or_else(|| TelegramError::Preparation("Bot MTProto offline".into()))?;
                let file = tokio::fs::File::open(&path)
                    .await
                    .map_err(|e| TelegramError::Preparation(e.to_string()))?;
                let size = file
                    .metadata()
                    .await
                    .map_err(|e| TelegramError::Preparation(e.to_string()))?
                    .len() as usize;
                let thumb = thumb_b64.and_then(|s| B64.decode(s).ok());
                let (caption_rendered, overflow_caption) =
                    split_long_caption(render_caption(caption_html));
                let caption_fb = caption_rendered.as_deref().map(&render_caption_fallback);
                let (id, emoji_stripped) = bot
                    .send_large_stream_checked(
                        item.tg_chat_id,
                        item.tg_topic_id.map(|n| n as i32),
                        resolved_reply_id.map(|n| n as i32),
                        &file_name,
                        file,
                        size,
                        caption_rendered.as_deref(),
                        caption_fb.as_deref(),
                        false,
                        true,
                        duration_sec,
                        width,
                        height,
                        thumb,
                    )
                    .await
                    .map_err(|e| classify_mtproto_upload_error(&e))?;
                if emoji_stripped {
                    self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                    let cache_json = self.tg.export_custom_emoji_cache().to_string();
                    let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                }
                delivered_path = Some(path);
                let sent_msg = synthetic_tg_message(id, item.tg_chat_id);
                if let Some(over) = overflow_caption {
                    let mut text_opts = base_opts.clone();
                    text_opts.reply_to_message_id = Some(sent_msg.message_id);
                    let _ = self
                        .deliver_text_parts(item, &over, &text_opts, use_custom_emoji)
                        .await;
                }
                sent_msg
            }
            TelegramDeliveryPayload::HtmlText {
                html,
                buttons,
                enable_link_preview,
                raw_wechat_content,
            } => {
                let mut opts = base_opts.clone();
                opts.reply_markup = outbox_buttons_to_markup(&buttons);
                opts.disable_link_preview = Some(!enable_link_preview);
                opts.raw_wechat_content = raw_wechat_content;
                self.deliver_text_parts(item, &html, &opts, use_custom_emoji)
                    .await?
            }
            TelegramDeliveryPayload::RichRecord {
                buttons,
                fallback_buttons,
                rich_html,
                compat_html,
                inline_photos,
            } => {
                let mut rich_opts = base_opts.clone();
                rich_opts.reply_markup = outbox_buttons_to_markup(&buttons);
                let mut fallback_opts = base_opts.clone();
                let fb_btns = if fallback_buttons.is_empty() {
                    &buttons
                } else {
                    &fallback_buttons
                };
                fallback_opts.reply_markup = outbox_buttons_to_markup(fb_btns);
                if compat_html.to_ascii_lowercase().contains("<a href=\"http") {
                    fallback_opts.disable_link_preview = Some(false);
                }
                let started = self
                    .store
                    .get_kv(&crate::delivery::checkpoint_key(item.id))
                    .await
                    .map_err(crate::delivery::preparation)?
                    .is_some_and(|s| !s.is_empty());
                if self.cfg.rich_messages_enabled
                    && !rich_html.is_empty()
                    && !compatible
                    && !started
                    && !self.tg.is_rich_rejected(item.tg_chat_id)
                {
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
                        .send_rich_message(item.tg_chat_id, &rich_html, &attachments, &rich_opts)
                        .await
                    {
                        Ok(m) => m,
                        Err(ref err) if telegram::is_rich_rejected_err(err) => {
                            self.tg.reject_rich(item.tg_chat_id);
                            self.deliver_text_parts(
                                item,
                                &compat_html,
                                &fallback_opts,
                                use_custom_emoji,
                            )
                            .await?
                        }
                        Err(TelegramError::Api { code: 400, .. })
                            if rich_html.contains("<tg-time") =>
                        {
                            let stripped = bridge_core::strip_tg_time_tags(&rich_html);
                            match self
                                .tg
                                .send_rich_message(
                                    item.tg_chat_id,
                                    &stripped,
                                    &attachments,
                                    &rich_opts,
                                )
                                .await
                            {
                                Ok(m) => m,
                                Err(
                                    TelegramError::RichUnsupported { .. }
                                    | TelegramError::Api { code: 400, .. },
                                ) => {
                                    self.deliver_text_parts(
                                        item,
                                        &compat_html,
                                        &fallback_opts,
                                        use_custom_emoji,
                                    )
                                    .await?
                                }
                                Err(err) => return Err(err),
                            }
                        }
                        Err(
                            TelegramError::RichUnsupported { .. }
                            | TelegramError::Api { code: 400, .. },
                        ) => {
                            self.deliver_text_parts(
                                item,
                                &compat_html,
                                &fallback_opts,
                                use_custom_emoji,
                            )
                            .await?
                        }
                        Err(err) => return Err(err),
                    }
                } else {
                    self.deliver_text_parts(item, &compat_html, &fallback_opts, use_custom_emoji)
                        .await?
                }
            }
            TelegramDeliveryPayload::Photo {
                caption_html,
                file_name,
                data_b64,
                buttons,
            } => {
                let mut opts = base_opts.clone();
                opts.reply_markup = outbox_buttons_to_markup(&buttons);
                let (caption_rendered, overflow_caption) =
                    split_long_caption(render_caption(caption_html));
                let bytes = B64.decode(data_b64).unwrap_or_default();
                let sent_msg = if bytes.len() > BOT_API_UPLOAD_SAFE_BYTES
                    && let Some(bot_mtp) = &self.bot_mtproto
                {
                    let caption_fb = caption_rendered.as_deref().map(&render_caption_fallback);
                    let (msg_id, emoji_stripped) = bot_mtp
                        .send_large_file_checked(
                            item.tg_chat_id,
                            item.tg_topic_id.map(|v| v as i32),
                            resolved_reply_id.map(|v| v as i32),
                            &file_name,
                            bytes,
                            caption_rendered.as_deref(),
                            caption_fb.as_deref(),
                            false,
                        )
                        .await
                        .map_err(|e| classify_mtproto_upload_error(&e))?;
                    if emoji_stripped {
                        self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                        let cache_json = self.tg.export_custom_emoji_cache().to_string();
                        let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                    }
                    synthetic_tg_message(msg_id, item.tg_chat_id)
                } else if bytes.len() > 5 * 1024 * 1024 {
                    // Photos > 5 MiB exceed Telegram Bot API sendPhoto limits; fall back to sendDocument cleanly.
                    match self
                        .tg
                        .send_document(
                            item.tg_chat_id,
                            &file_name,
                            bytes.clone(),
                            caption_rendered.as_deref(),
                            &opts,
                        )
                        .await
                    {
                        Ok(m) => {
                            if let Some(ref c) = caption_rendered
                                && self.tg.observe_custom_emoji_result(item.tg_chat_id, c, &m)
                            {
                                let cache_json = self.tg.export_custom_emoji_cache().to_string();
                                let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                                let fb = render_caption_fallback(c);
                                let _ = self
                                    .tg
                                    .edit_message_caption_with_pos(
                                        item.tg_chat_id,
                                        m.message_id,
                                        &fb,
                                        &opts,
                                        false,
                                    )
                                    .await;
                            }
                            m
                        }
                        Err(ref err)
                            if telegram::is_custom_emoji_rejected_err(err)
                                && caption_rendered
                                    .as_deref()
                                    .is_some_and(|c| c.contains("<tg-emoji")) =>
                        {
                            self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                            let cache_json = self.tg.export_custom_emoji_cache().to_string();
                            let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                            let fb = caption_rendered.as_deref().map(&render_caption_fallback);
                            self.tg
                                .send_document(
                                    item.tg_chat_id,
                                    &file_name,
                                    bytes,
                                    fb.as_deref(),
                                    &opts,
                                )
                                .await?
                        }
                        Err(err) => return Err(err),
                    }
                } else {
                    match self
                        .tg
                        .send_photo(
                            item.tg_chat_id,
                            &file_name,
                            bytes.clone(),
                            caption_rendered.as_deref(),
                            &opts,
                        )
                        .await
                    {
                        Ok(m) => {
                            if let Some(ref c) = caption_rendered
                                && self.tg.observe_custom_emoji_result(item.tg_chat_id, c, &m)
                            {
                                let cache_json = self.tg.export_custom_emoji_cache().to_string();
                                let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                                let fb = render_caption_fallback(c);
                                let _ = self
                                    .tg
                                    .edit_message_caption(item.tg_chat_id, m.message_id, &fb, &opts)
                                    .await;
                            }
                            m
                        }
                        Err(ref err)
                            if telegram::is_custom_emoji_rejected_err(err)
                                && caption_rendered
                                    .as_deref()
                                    .is_some_and(|c| c.contains("<tg-emoji")) =>
                        {
                            self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                            let cache_json = self.tg.export_custom_emoji_cache().to_string();
                            let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                            let fb = caption_rendered.as_deref().map(&render_caption_fallback);
                            self.tg
                                .send_photo(
                                    item.tg_chat_id,
                                    &file_name,
                                    bytes,
                                    fb.as_deref(),
                                    &opts,
                                )
                                .await?
                        }
                        Err(err) => return Err(err),
                    }
                };
                if let Some(over) = overflow_caption {
                    let mut text_opts = base_opts.clone();
                    text_opts.reply_to_message_id = Some(sent_msg.message_id);
                    let _ = self
                        .deliver_text_parts(item, &over, &text_opts, use_custom_emoji)
                        .await;
                }
                sent_msg
            }
            TelegramDeliveryPayload::Voice {
                caption_html,
                file_name,
                duration_sec,
                data_b64,
                buttons,
                auto_transcript_talker,
                auto_transcript_inbox_id,
            } => {
                let mut opts = base_opts.clone();
                opts.reply_markup = outbox_buttons_to_markup(&buttons);
                let (caption_rendered, overflow_caption) =
                    split_long_caption(render_caption(caption_html));
                let bytes = B64.decode(data_b64).unwrap_or_default();
                let sent_voice = match self
                    .tg
                    .send_voice(
                        item.tg_chat_id,
                        &file_name,
                        bytes.clone(),
                        duration_sec,
                        caption_rendered.as_deref(),
                        &opts,
                    )
                    .await
                {
                    Ok(m) => {
                        if let Some(ref c) = caption_rendered
                            && self.tg.observe_custom_emoji_result(item.tg_chat_id, c, &m)
                        {
                            let cache_json = self.tg.export_custom_emoji_cache().to_string();
                            let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                            let fb = render_caption_fallback(c);
                            let _ = self
                                .tg
                                .edit_message_caption_with_pos(
                                    item.tg_chat_id,
                                    m.message_id,
                                    &fb,
                                    &opts,
                                    false,
                                )
                                .await;
                        }
                        m
                    }
                    Err(ref err)
                        if telegram::is_custom_emoji_rejected_err(err)
                            && caption_rendered
                                .as_deref()
                                .is_some_and(|c| c.contains("<tg-emoji")) =>
                    {
                        self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                        let cache_json = self.tg.export_custom_emoji_cache().to_string();
                        let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                        let fb = caption_rendered.as_deref().map(&render_caption_fallback);
                        self.tg
                            .send_voice(
                                item.tg_chat_id,
                                &file_name,
                                bytes.clone(),
                                duration_sec,
                                fb.as_deref(),
                                &opts,
                            )
                            .await?
                    }
                    Err(err) => return Err(err),
                };
                if let Some(over) = overflow_caption {
                    let mut text_opts = base_opts.clone();
                    text_opts.reply_to_message_id = Some(sent_voice.message_id);
                    let _ = self
                        .deliver_text_parts(item, &over, &text_opts, use_custom_emoji)
                        .await;
                }
                if auto_transcript_talker.is_some() {
                    let tg = self.tg.clone();
                    let store = self.store.clone();
                    let webui = self.webui_state.clone();
                    let chat_id = item.tg_chat_id;
                    let topic_id = item.tg_topic_id;
                    let voice_msg_id = sent_voice.message_id;
                    let orig_cap_html = caption_rendered.clone().unwrap_or_default();
                    let orig_kb = opts.reply_markup.clone();
                    let ogg_bytes = bytes;
                    tokio::spawn(async move {
                        let provider = bridge_webui::v6_setting(
                            store.as_ref(),
                            "VOICE_TRANSCRIPT_PROVIDER",
                        )
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "auto".into())
                        .trim()
                        .to_ascii_lowercase();
                        // Never auto-call WeChat voice_to_text on every inbound voice (`v6` risk-control rule);
                        // automatic transcription uses Tencent Cloud ASR only, while WeChat native remains manual via button.
                        if provider == "wechat" {
                            return;
                        }
                        let tencent_id = bridge_webui::v6_setting(
                            store.as_ref(),
                            "TENCENT_SECRET_ID",
                        )
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                        let tencent_key = bridge_webui::v6_setting(
                            store.as_ref(),
                            "TENCENT_SECRET_KEY",
                        )
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                        if tencent_id.trim().is_empty() || tencent_key.trim().is_empty() {
                            return;
                        }
                        match crate::tencent_asr::transcribe_tencent_asr(
                            tencent_id.trim(),
                            tencent_key.trim(),
                            &ogg_bytes,
                            "ogg-opus",
                        )
                        .await
                        {
                            Ok(text) if !text.trim().is_empty() => {
                                let cleaned = text.trim();
                                let next_cap = if orig_cap_html.trim().is_empty() {
                                    escape_html(cleaned)
                                } else {
                                    format!("{}\n{}", orig_cap_html.trim(), escape_html(cleaned))
                                };
                                let edited = bridge_core::visible_utf16_len(&next_cap) <= 1024
                                    && tg
                                        .edit_message_caption_with_pos(
                                            chat_id,
                                            voice_msg_id,
                                            &next_cap,
                                            &SendOptions {
                                                reply_markup: orig_kb.clone(),
                                                raw_wechat_content: true,
                                                ..Default::default()
                                            },
                                            false,
                                        )
                                        .await
                                        .is_ok();
                                if !edited {
                                    let reply_opts = SendOptions {
                                        topic_id,
                                        reply_to_message_id: Some(voice_msg_id),
                                        disable_link_preview: Some(true),
                                        raw_wechat_content: true,
                                        ..Default::default()
                                    };
                                    let _ = tg
                                        .send_message(
                                            chat_id,
                                            &escape_html(cleaned),
                                            &reply_opts,
                                        )
                                        .await;
                                }
                                if let Some(id) = auto_transcript_inbox_id
                                    && let Ok(Some(mut row)) =
                                        store.get_inbox_message(id).await
                                {
                                    row.body = cleaned.to_string();
                                    let _ = store.insert_inbox_message(&row).await;
                                    if let Some(wui) = webui {
                                        wui.publish_event(WebUiEvent::Message {
                                            message: Box::new(row),
                                        });
                                    }
                                }
                            }
                            Ok(_) => {}
                            Err(err) => {
                                warn!(%err, "Tencent ASR auto-transcript failed; manual WeChat voice button remains available");
                            }
                        }
                    });
                }
                sent_voice
            }
            TelegramDeliveryPayload::Video {
                caption_html,
                file_name,
                duration_sec,
                width,
                height,
                thumb_b64,
                cover_b64,
                data_b64,
            } => {
                let (caption_rendered, overflow_caption) =
                    split_long_caption(render_caption(caption_html));
                let bytes = B64.decode(data_b64).unwrap_or_default();
                let thumb_bytes = thumb_b64.and_then(|s| B64.decode(s).ok());
                let cover_bytes = cover_b64.and_then(|s| B64.decode(s).ok());
                let sent_msg = if bytes.len() > BOT_API_UPLOAD_SAFE_BYTES
                    && let Some(bot_mtp) = &self.bot_mtproto
                {
                    let tmp_path = std::env::temp_dir()
                        .join(format!("wx-vid-out-{}.mp4", uuid::Uuid::new_v4()));
                    let written = bytes.len();
                    tokio::fs::write(&tmp_path, &bytes)
                        .await
                        .map_err(|e| TelegramError::Preparation(e.to_string()))?;
                    let file = tokio::fs::File::open(&tmp_path)
                        .await
                        .map_err(|e| TelegramError::Preparation(e.to_string()))?;
                    let caption_fb = caption_rendered.as_deref().map(&render_caption_fallback);
                    let res = bot_mtp
                        .send_large_stream_checked(
                            item.tg_chat_id,
                            item.tg_topic_id.map(|v| v as i32),
                            resolved_reply_id.map(|v| v as i32),
                            &file_name,
                            file,
                            written,
                            caption_rendered.as_deref(),
                            caption_fb.as_deref(),
                            false,
                            true,
                            duration_sec,
                            width,
                            height,
                            thumb_bytes.clone().or_else(|| cover_bytes.clone()),
                        )
                        .await
                        .map_err(|e| classify_mtproto_upload_error(&e));
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    let (msg_id, emoji_stripped) = res?;
                    if emoji_stripped {
                        self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                        let cache_json = self.tg.export_custom_emoji_cache().to_string();
                        let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                    }
                    synthetic_tg_message(msg_id, item.tg_chat_id)
                } else {
                    match self
                        .tg
                        .send_video_full(
                            item.tg_chat_id,
                            &file_name,
                            bytes.clone(),
                            duration_sec,
                            width,
                            height,
                            thumb_bytes.clone(),
                            cover_bytes.clone(),
                            caption_rendered.as_deref(),
                            &base_opts,
                        )
                        .await
                    {
                        Ok(m) => {
                            if let Some(ref c) = caption_rendered
                                && self.tg.observe_custom_emoji_result(item.tg_chat_id, c, &m)
                            {
                                let cache_json = self.tg.export_custom_emoji_cache().to_string();
                                let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                                let fb = render_caption_fallback(c);
                                let _ = self
                                    .tg
                                    .edit_message_caption(
                                        item.tg_chat_id,
                                        m.message_id,
                                        &fb,
                                        &base_opts,
                                    )
                                    .await;
                            }
                            m
                        }
                        Err(ref err)
                            if telegram::is_custom_emoji_rejected_err(err)
                                && caption_rendered
                                    .as_deref()
                                    .is_some_and(|c| c.contains("<tg-emoji")) =>
                        {
                            self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                            let cache_json = self.tg.export_custom_emoji_cache().to_string();
                            let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                            let fb = caption_rendered.as_deref().map(&render_caption_fallback);
                            self.tg
                                .send_video_full(
                                    item.tg_chat_id,
                                    &file_name,
                                    bytes,
                                    duration_sec,
                                    width,
                                    height,
                                    thumb_bytes,
                                    cover_bytes,
                                    fb.as_deref(),
                                    &base_opts,
                                )
                                .await?
                        }
                        Err(err) => return Err(err),
                    }
                };
                if let Some(over) = overflow_caption {
                    let mut text_opts = base_opts.clone();
                    text_opts.reply_to_message_id = Some(sent_msg.message_id);
                    let _ = self
                        .deliver_text_parts(item, &over, &text_opts, use_custom_emoji)
                        .await;
                }
                sent_msg
            }
            TelegramDeliveryPayload::Animation {
                caption_html,
                file_name,
                data_b64,
            } => {
                let (caption_rendered, overflow_caption) =
                    split_long_caption(render_caption(caption_html));
                let bytes = B64.decode(data_b64).unwrap_or_default();
                let sent_msg = match self
                    .tg
                    .send_animation(
                        item.tg_chat_id,
                        &file_name,
                        bytes.clone(),
                        caption_rendered.as_deref(),
                        &base_opts,
                    )
                    .await
                {
                    Ok(m) => {
                        if let Some(ref c) = caption_rendered
                            && self.tg.observe_custom_emoji_result(item.tg_chat_id, c, &m)
                        {
                            let cache_json = self.tg.export_custom_emoji_cache().to_string();
                            let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                            let fb = render_caption_fallback(c);
                            let _ = self
                                .tg
                                .edit_message_caption(item.tg_chat_id, m.message_id, &fb, &base_opts)
                                .await;
                        }
                        m
                    }
                    Err(ref err)
                        if telegram::is_custom_emoji_rejected_err(err)
                            && caption_rendered
                                .as_deref()
                                .is_some_and(|c| c.contains("<tg-emoji")) =>
                    {
                        self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                        let cache_json = self.tg.export_custom_emoji_cache().to_string();
                        let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                        let fb = caption_rendered.as_deref().map(&render_caption_fallback);
                        self.tg
                            .send_animation(
                                item.tg_chat_id,
                                &file_name,
                                bytes,
                                fb.as_deref(),
                                &base_opts,
                            )
                            .await?
                    }
                    Err(err) => return Err(err),
                };
                if let Some(over) = overflow_caption {
                    let mut text_opts = base_opts.clone();
                    text_opts.reply_to_message_id = Some(sent_msg.message_id);
                    let _ = self
                        .deliver_text_parts(item, &over, &text_opts, use_custom_emoji)
                        .await;
                }
                sent_msg
            }
            TelegramDeliveryPayload::Sticker {
                file_name,
                data_b64,
            } => {
                let bytes = B64.decode(data_b64).unwrap_or_default();
                self.tg
                    .send_sticker(item.tg_chat_id, &file_name, bytes, &base_opts)
                    .await?
            }
            TelegramDeliveryPayload::Venue {
                latitude,
                longitude,
                title,
                address,
                buttons,
            } => {
                let mut opts = base_opts.clone();
                opts.reply_markup = outbox_buttons_to_markup(&buttons);
                if title.trim().is_empty() && address.trim().is_empty() {
                    self.tg
                        .send_location(item.tg_chat_id, latitude, longitude, &opts)
                        .await?
                } else {
                    self.tg
                        .send_venue(
                            item.tg_chat_id,
                            latitude,
                            longitude,
                            &title,
                            &address,
                            &opts,
                        )
                        .await?
                }
            }
            TelegramDeliveryPayload::Document {
                caption_html,
                file_name,
                data_b64,
            } => {
                let (caption_rendered, overflow_caption) =
                    split_long_caption(render_caption(caption_html));
                let bytes = B64.decode(data_b64).unwrap_or_default();
                let sent_msg = if bytes.len() > BOT_API_UPLOAD_SAFE_BYTES
                    && let Some(bot_mtp) = &self.bot_mtproto
                {
                    let caption_fb = caption_rendered.as_deref().map(&render_caption_fallback);
                    let (msg_id, emoji_stripped) = bot_mtp
                        .send_large_file_checked(
                            item.tg_chat_id,
                            item.tg_topic_id.map(|v| v as i32),
                            resolved_reply_id.map(|v| v as i32),
                            &file_name,
                            bytes,
                            caption_rendered.as_deref(),
                            caption_fb.as_deref(),
                            false,
                        )
                        .await
                        .map_err(|e| classify_mtproto_upload_error(&e))?;
                    if emoji_stripped {
                        self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                        let cache_json = self.tg.export_custom_emoji_cache().to_string();
                        let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                    }
                    synthetic_tg_message(msg_id, item.tg_chat_id)
                } else {
                    match self
                        .tg
                        .send_document(
                            item.tg_chat_id,
                            &file_name,
                            bytes.clone(),
                            caption_rendered.as_deref(),
                            &base_opts,
                        )
                        .await
                    {
                        Ok(m) => {
                            if let Some(ref c) = caption_rendered
                                && self.tg.observe_custom_emoji_result(item.tg_chat_id, c, &m)
                            {
                                let cache_json = self.tg.export_custom_emoji_cache().to_string();
                                let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                                let fb = render_caption_fallback(c);
                                let _ = self
                                    .tg
                                    .edit_message_caption_with_pos(
                                        item.tg_chat_id,
                                        m.message_id,
                                        &fb,
                                        &base_opts,
                                        false,
                                    )
                                    .await;
                            }
                            m
                        }
                        Err(ref err)
                            if telegram::is_custom_emoji_rejected_err(err)
                                && caption_rendered
                                    .as_deref()
                                    .is_some_and(|c| c.contains("<tg-emoji")) =>
                        {
                            self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                            let cache_json = self.tg.export_custom_emoji_cache().to_string();
                            let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                            let fb = caption_rendered.as_deref().map(&render_caption_fallback);
                            self.tg
                                .send_document(
                                    item.tg_chat_id,
                                    &file_name,
                                    bytes,
                                    fb.as_deref(),
                                    &base_opts,
                                )
                                .await?
                        }
                        Err(err) => return Err(err),
                    }
                };
                if let Some(over) = overflow_caption {
                    let mut text_opts = base_opts.clone();
                    text_opts.reply_to_message_id = Some(sent_msg.message_id);
                    let _ = self
                        .deliver_text_parts(item, &over, &text_opts, use_custom_emoji)
                        .await;
                }
                sent_msg
            }
        };

        if sent.message_id <= 0 || sent.chat.id != item.tg_chat_id {
            return Err(TelegramError::Transport(
                "missing or mismatched Telegram receipt".into(),
            ));
        }
        self.remember_sticker(&sent).await;
        if sent
            .entities
            .iter()
            .chain(sent.caption_entities.iter())
            .flatten()
            .any(|e| e.custom_emoji_id.is_some())
        {
            let _ = self
                .store
                .set_app_setting(
                    "telegram-emoji-confirmed-at",
                    &Utc::now().timestamp_millis().to_string(),
                )
                .await;
        }
        let inbox_row = self
            .store
            .get_inbox_by_remote(&item.wx_conversation_id, &item.wx_msg_id)
            .await
            .ok()
            .flatten();
        let wx_sender_id = inbox_row
            .as_ref()
            .and_then(|r| r.sender_id.clone())
            .unwrap_or_default();
        let src_json = inbox_row
            .as_ref()
            .and_then(|r| r.source.as_deref())
            .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
        let parse_wx_client_id = |v: &serde_json::Value| -> Option<i64> {
            let n = v
                .as_i64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))?;
            let normalized = if n < 0 && n >= i64::from(i32::MIN) {
                i64::from((n as i32) as u32)
            } else {
                n
            };
            (normalized > 0).then_some(normalized)
        };
        let wx_client_msg_id = src_json.as_ref().and_then(|v| {
            v.get("ClientMsgId")
                .and_then(parse_wx_client_id)
                .or_else(|| v.get("MsgId").and_then(parse_wx_client_id))
        });
        let raw_created = src_json
            .as_ref()
            .and_then(|v| {
                v.get("CreateTime").and_then(|t| {
                    t.as_i64()
                        .or_else(|| t.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
                })
            })
            .filter(|&t| t > 0)
            .or_else(|| inbox_row.as_ref().map(|r| r.timestamp).filter(|&t| t > 0))
            .unwrap_or_else(|| Utc::now().timestamp());
        let created_at = if raw_created > 100_000_000_000 {
            raw_created / 1000
        } else {
            raw_created
        };
        self.store
            .save_message_link(&MessageLink {
                wx_msg_id: item.wx_msg_id.clone(),
                wx_conversation_id: item.wx_conversation_id.clone(),
                wx_sender_id,
                wx_client_msg_id,
                tg_chat_id: item.tg_chat_id,
                tg_topic_id: item.tg_topic_id,
                tg_message_id: sent.message_id,
                created_at,
            })
            .await
            .map_err(|_| {
                TelegramError::Transport("failed to persist Telegram message link".into())
            })?;
        self.store
            .mark_outbox_sent(item.id)
            .await
            .map_err(|_| TelegramError::Transport("failed to commit Telegram delivery".into()))?;
        if let Some(ref meta) = delivery_streak {
            if meta.resets {
                self.sender_streak.reset(item.tg_chat_id, item.tg_topic_id);
            } else if meta.has_header {
                self.sender_streak.record(
                    item.tg_chat_id,
                    item.tg_topic_id,
                    &meta.sender_id,
                    &meta.prefix,
                );
            }
        }
        if let Some(ref wui) = self.webui_state {
            let sse_remote = item
                .dedup_key
                .strip_prefix("recall:")
                .and_then(|rest| rest.rsplit_once(':').map(|(_, id)| id))
                .filter(|id| !id.is_empty() && *id != "0")
                .unwrap_or(item.wx_msg_id.as_str());
            if let Ok(Some(updated_row)) = self
                .store
                .get_inbox_by_remote(&item.wx_conversation_id, sse_remote)
                .await
            {
                wui.publish_event(WebUiEvent::Message {
                    message: Box::new(updated_row),
                });
            } else if let Some(row) = inbox_row {
                wui.publish_event(WebUiEvent::Message {
                    message: Box::new(row),
                });
            }
        }
        crate::notify::telegram_delivery(true);
        if let Some(path) = delivered_path {
            let _ = tokio::fs::remove_file(path).await;
        }
        if item.payload_json.len() > 4096 {
            let _ = self
                .store
                .set_kv(&crate::delivery::checkpoint_key(item.id), "")
                .await;
        }
        Ok(())
    }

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
                    let Ok(Some(link)) =
                        self.store.find_link_by_tg(chat_id, i64::from(msg_id)).await
                    else {
                        continue;
                    };
                    if link.wx_sender_id != self_wxid
                        || link.wx_msg_id.is_empty()
                        || !self
                            .store
                            .get_binding_by_tg(chat_id, link.tg_topic_id)
                            .await
                            .ok()
                            .flatten()
                            .is_some_and(|b| b.wxid == link.wx_conversation_id)
                    {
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
                sender_name,
                text,
                custom_spans,
                location,
                has_media,
            } => {
                if sender_user_id == self.bot_id || sender_user_id == self.owner_id() {
                    return;
                }
                let _route = self.group_create_lock.read().await;
                let Ok(Some(binding)) = self.store.get_binding_by_tg(chat_id, topic_id).await
                else {
                    return;
                };
                if !binding.forward_others || text.starts_with('/') {
                    return;
                }
                let Some(wxid) = self.active_wxid().await else {
                    return;
                };
                self.unarchive_if_needed(&binding).await;
                self.sender_streak.reset(chat_id, topic_id);
                let _ = sender_name;
                if let Some((lat, lon, title, addr)) = location {
                    if !self
                        .reserve_part(chat_id, i64::from(message_id), &binding.wxid, "location")
                        .await
                    {
                        return;
                    }
                    let label_title = title
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("位置")
                        .to_string();
                    let label_addr = addr.unwrap_or_default();
                    let conv_lock = self.conversation_send_lock(&binding.wxid).await;
                    let _echo_guard = conv_lock.lock().await;
                    let send_res = self
                        .wx
                        .share_location(&wxid, &binding.wxid, lat, lon, &label_title, &label_addr)
                        .await;
                    let receipt = send_res.as_ref().cloned().unwrap_or_default();
                    let confirmed = receipt.new_msg_id.parse::<u64>().is_ok_and(|id| id > 0);
                    crate::notify::wechat_delivery(confirmed);
                    let definite_fail = send_res
                        .as_ref()
                        .err()
                        .is_some_and(is_definite_wechat_send_rejection);
                    self.journal_telegram_with_failure(
                        &binding,
                        i64::from(message_id),
                        &wxid,
                        "location",
                        "location",
                        &label_title,
                        None,
                        &receipt,
                        definite_fail,
                    )
                    .await;
                    drop(_echo_guard);
                    if !confirmed {
                        let notice = match send_res {
                            Err(e) if definite_fail => {
                                format!("❌ 转发群成员位置失败：{}", escape_html(&e.to_string()))
                            }
                            _ => "位置发送结果未确认，请先在微信中核对，避免重复发送。".into(),
                        };
                        let _ = self
                            .tg
                            .send_message(
                                chat_id,
                                &notice,
                                &SendOptions {
                                    topic_id,
                                    reply_to_message_id: Some(i64::from(message_id)),
                                    ..Default::default()
                                },
                            )
                            .await;
                    }
                    return;
                }
                if has_media
                    && let Some(user_mtp) = &self.user_mtproto
                    && self
                        .reserve_part(chat_id, i64::from(message_id), &binding.wxid, "media")
                        .await
                {
                    match user_mtp
                        .download_group_message_media(chat_id, message_id, 50 * 1024 * 1024)
                        .await
                    {
                        Ok(dl) if !dl.bytes.is_empty() => {
                            let conv_lock = self.conversation_send_lock(&binding.wxid).await;
                            let _echo_guard = conv_lock.lock().await;
                            let (journal_kind, attachment, send_res) = match dl.kind.as_str() {
                                "photo" => {
                                    let att = self
                                        .cache_inbound_file(&dl.bytes, &dl.file_name, "image")
                                        .await;
                                    let padded = pad_small_image_for_wechat(&dl.bytes, &dl.file_name)
                                        .unwrap_or(dl.bytes);
                                    (
                                        "image",
                                        att,
                                        self.wx.send_image(&wxid, &binding.wxid, &padded).await,
                                    )
                                }
                                "sticker" => {
                                    let ext = dl
                                        .file_name
                                        .rsplit_once('.')
                                        .map(|(_, e)| e)
                                        .filter(|e| !e.is_empty())
                                        .unwrap_or(match dl.mime_type.as_str() {
                                            "video/webm" => "webm",
                                            "application/x-tgsticker" => "tgs",
                                            _ => "webp",
                                        });
                                    match self.media.sticker_to_gif(&dl.bytes, ext).await {
                                        Ok(gif) => {
                                            let att = self
                                                .cache_inbound_file(&gif, "sticker.gif", "image")
                                                .await;
                                            (
                                                "emoji",
                                                att,
                                                self.wx
                                                    .send_emoji_bytes(&wxid, &binding.wxid, &gif)
                                                    .await,
                                            )
                                        }
                                        Err(e) => ("emoji", None, Err(e)),
                                    }
                                }
                                "voice" => {
                                    let att = self
                                        .cache_inbound_file(&dl.bytes, &dl.file_name, "voice")
                                        .await;
                                    let res = match self.media.audio_to_silk(&dl.bytes, "ogg").await
                                    {
                                        Ok((silk, dur_ms)) => {
                                            let ms = dur_ms
                                                .max(u64::from(dl.duration_sec.max(1)) * 1000)
                                                .min(u64::from(u32::MAX))
                                                as u32;
                                            self.wx
                                                .send_voice(&wxid, &binding.wxid, &silk, ms, 4)
                                                .await
                                        }
                                        Err(silk_err) => {
                                            warn!(%silk_err, "OtherUserGroupMessage SILK encode failed; falling back to MP3");
                                            match self.media.ogg_to_mp3(&dl.bytes).await {
                                                Ok(mp3) => {
                                                    self.wx
                                                        .send_voice(
                                                            &wxid,
                                                            &binding.wxid,
                                                            &mp3,
                                                            dl.duration_sec.max(1) * 1000,
                                                            2,
                                                        )
                                                        .await
                                                }
                                                Err(e) => Err(e),
                                            }
                                        }
                                    };
                                    ("voice", att, res)
                                }
                                "video" => {
                                    let att = self
                                        .cache_inbound_file(&dl.bytes, &dl.file_name, "video")
                                        .await;
                                    let res = if dl.bytes.len() <= 25 * 1024 * 1024 {
                                        let thumb = self
                                            .media
                                            .extract_video_thumbnail_jpeg(&dl.bytes)
                                            .await
                                            .unwrap_or_default();
                                        self.wx
                                            .send_video(
                                                &wxid,
                                                &binding.wxid,
                                                &dl.bytes,
                                                &thumb,
                                                dl.duration_sec.max(1),
                                            )
                                            .await
                                    } else {
                                        self.wx
                                            .send_file(&wxid, &binding.wxid, &dl.file_name, dl.bytes)
                                            .await
                                    };
                                    ("video", att, res)
                                }
                                "animation" => {
                                    let is_gif = dl.mime_type.eq_ignore_ascii_case("image/gif")
                                        || dl.bytes.starts_with(b"GIF8")
                                        || dl.file_name.to_ascii_lowercase().ends_with(".gif");
                                    if is_gif && dl.bytes.len() <= 1024 * 1024 {
                                        let att = self
                                            .cache_inbound_file(&dl.bytes, &dl.file_name, "image")
                                            .await;
                                        (
                                            "emoji",
                                            att,
                                            self.wx
                                                .send_emoji_bytes(&wxid, &binding.wxid, &dl.bytes)
                                                .await,
                                        )
                                    } else if dl.bytes.len() <= 25 * 1024 * 1024 {
                                        let conv_ext = if is_gif { "gif" } else { "mp4" };
                                        match self.media.sticker_to_gif(&dl.bytes, conv_ext).await {
                                            Ok(gif) if !gif.is_empty() && gif.len() <= 1024 * 1024 => {
                                                let att = self
                                                    .cache_inbound_file(&gif, "animation.gif", "image")
                                                    .await;
                                                (
                                                    "emoji",
                                                    att,
                                                    self.wx
                                                        .send_emoji_bytes(&wxid, &binding.wxid, &gif)
                                                        .await,
                                                )
                                            }
                                            _ if is_gif => {
                                                let att = self
                                                    .cache_inbound_file(&dl.bytes, &dl.file_name, "file")
                                                    .await;
                                                let res = self
                                                    .wx
                                                    .send_file(&wxid, &binding.wxid, &dl.file_name, dl.bytes)
                                                    .await;
                                                ("file", att, res)
                                            }
                                            _ => {
                                                let att = self
                                                    .cache_inbound_file(&dl.bytes, &dl.file_name, "video")
                                                    .await;
                                                let thumb = self
                                                    .media
                                                    .extract_video_thumbnail_jpeg(&dl.bytes)
                                                    .await
                                                    .unwrap_or_default();
                                                let res = self
                                                    .wx
                                                    .send_video(
                                                        &wxid,
                                                        &binding.wxid,
                                                        &dl.bytes,
                                                        &thumb,
                                                        dl.duration_sec.max(1),
                                                    )
                                                    .await;
                                                ("video", att, res)
                                            }
                                        }
                                    } else {
                                        let att = self
                                            .cache_inbound_file(&dl.bytes, &dl.file_name, "file")
                                            .await;
                                        let res = self
                                            .wx
                                            .send_file(&wxid, &binding.wxid, &dl.file_name, dl.bytes)
                                            .await;
                                        ("file", att, res)
                                    }
                                }
                                _ => {
                                    let att = self
                                        .cache_inbound_file(&dl.bytes, &dl.file_name, "file")
                                        .await;
                                    (
                                        "file",
                                        att,
                                        self.wx
                                            .send_file(&wxid, &binding.wxid, &dl.file_name, dl.bytes)
                                            .await,
                                    )
                                }
                            };
                            let receipt = send_res.as_ref().cloned().unwrap_or_default();
                            let confirmed = receipt.new_msg_id.parse::<u64>().is_ok_and(|id| id > 0);
                            crate::notify::wechat_delivery(confirmed);
                            let definite_fail = send_res
                                .as_ref()
                                .err()
                                .is_some_and(is_definite_wechat_send_rejection);
                            self.journal_telegram_with_failure(
                                &binding,
                                i64::from(message_id),
                                &wxid,
                                "media",
                                journal_kind,
                                "",
                                attachment,
                                &receipt,
                                definite_fail,
                            )
                            .await;
                            drop(_echo_guard);
                            if !confirmed {
                                let err_text = match send_res {
                                    Err(e) if definite_fail => format!(
                                        "❌ 转发群成员媒体失败：{}",
                                        escape_html(&e.to_string())
                                    ),
                                    _ => "未拿到微信发送回执，请先在微信核对，避免重复发送。".into(),
                                };
                                let _ = self
                                    .tg
                                    .send_message(
                                        chat_id,
                                        &err_text,
                                        &SendOptions {
                                            topic_id,
                                            reply_to_message_id: Some(i64::from(message_id)),
                                            ..Default::default()
                                        },
                                    )
                                    .await;
                            }
                        }
                        Err(err) => {
                            warn!(%err, chat_id, message_id, "failed to download OtherUserGroupMessage media");
                            let _ = self
                                .store
                                .complete_send(
                                    &format!("telegram:{}:{chat_id}:{message_id}:media", self.bot_id),
                                    "failed",
                                )
                                .await;
                        }
                        Ok(_) => {
                            let _ = self
                                .store
                                .complete_send(
                                    &format!("telegram:{}:{chat_id}:{message_id}:media", self.bot_id),
                                    "failed",
                                )
                                .await;
                        }
                    }
                }
                if text.trim().is_empty() {
                    return;
                }
                if !self
                    .reserve_part(chat_id, i64::from(message_id), &binding.wxid, "text")
                    .await
                {
                    return;
                }
                let restored = if custom_spans.is_empty() {
                    text
                } else {
                    bridge_core::restore_wechat_aliases(&text, custom_spans)
                };
                // Match Node `v6`: relay other Telegram group members' text as-is without prepending `name: `.
                let outbound = restored;
                let conv_lock = self.conversation_send_lock(&binding.wxid).await;
                let _echo_guard = conv_lock.lock().await;
                let send_res = self.wx.send_text(&wxid, &binding.wxid, &outbound, "").await;
                let receipt = send_res.as_ref().cloned().unwrap_or_default();
                let confirmed = receipt.new_msg_id.parse::<u64>().is_ok_and(|id| id > 0);
                crate::notify::wechat_delivery(confirmed);
                let definite_fail = send_res
                    .as_ref()
                    .err()
                    .is_some_and(is_definite_wechat_send_rejection);
                self.journal_telegram_with_failure(
                    &binding,
                    i64::from(message_id),
                    &wxid,
                    "text",
                    "text",
                    &outbound,
                    None,
                    &receipt,
                    definite_fail,
                )
                .await;
                drop(_echo_guard);
                if !confirmed {
                    let err_text = match send_res {
                        Err(e) if definite_fail => {
                            format!("❌ 发送失败：{}", escape_html(&e.to_string()))
                        }
                        _ => "未拿到微信发送回执，请先在微信核对，避免重复发送。".into(),
                    };
                    let _ = self
                        .tg
                        .send_message(
                            chat_id,
                            &err_text,
                            &SendOptions {
                                topic_id,
                                reply_to_message_id: Some(i64::from(message_id)),
                                ..Default::default()
                            },
                        )
                        .await;
                }
            }
        }
    }

    async fn send_tg_file(
        &self,
        wxid: &str,
        to: &str,
        msg: &TgMessage,
        name: &str,
        size: u64,
    ) -> Result<wechat_pad::SendReceipt> {
        anyhow::ensure!(size <= 1024 * 1024 * 1024, "微信文件上限 1 GiB");
        let path = spool_path(&uuid::Uuid::new_v4().to_string())?;
        tokio::fs::create_dir_all(path.parent().unwrap()).await?;
        let progress_opts = SendOptions {
            topic_id: msg.message_thread_id,
            reply_to_message_id: Some(msg.message_id),
            disable_notification: true,
            ..Default::default()
        };
        let size_lbl = format_byte_size(size);
        let progress_msg_id = self
            .tg
            .send_message(
                msg.chat.id,
                &format!(
                    "⏳ 正在从 Telegram 下载大文件…\n<code>{}</code> ({})",
                    escape_html(name),
                    escape_html(&size_lbl)
                ),
                &progress_opts,
            )
            .await
            .ok()
            .map(|m| m.message_id);
        let result = async {
            self.bot_mtproto
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("MTProto unavailable"))?
                .download_doc_to(msg.chat.id, msg.message_id as i32, &path, size)
                .await?;
            if let Some(pid) = progress_msg_id {
                let _ = self
                    .tg
                    .edit_message_text(
                        msg.chat.id,
                        pid,
                        &format!(
                            "⏳ 正在上传文件到微信…\n<code>{}</code> ({})",
                            escape_html(name),
                            escape_html(&size_lbl)
                        ),
                        &SendOptions::default(),
                    )
                    .await;
            }
            self.wx.send_file_path(wxid, to, name, &path).await
        }
        .await;
        if let Some(pid) = progress_msg_id {
            let _ = self.tg.delete_message(msg.chat.id, pid).await;
        }
        let _ = tokio::fs::remove_file(path).await;
        result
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
    async fn restore_entities(
        &self,
        m: &TgMessage,
        text: &str,
        entities: Option<&[telegram::TgMessageEntity]>,
    ) -> String {
        let mut spans: Vec<_> = entities
            .into_iter()
            .flatten()
            .filter(|e| e.kind == "custom_emoji")
            .filter_map(|e| Some((e.offset, e.length, e.custom_emoji_id.clone()?)))
            .collect();
        if spans.is_empty()
            && !m.has_protected_content
            && bridge_core::may_have_pack_emoji(text)
            && let (Some(bot), Some(sender)) = (&self.bot_mtproto, &m.from)
            && let Ok(Ok(found)) = tokio::time::timeout(
                Duration::from_millis(1500),
                bot.custom_spans(m.chat.id, m.message_id as i32, sender.id, text),
            )
            .await
        {
            spans = found;
        }
        bridge_core::restore_wechat_aliases(text, spans)
    }

    pub(crate) async fn resolve_member_mention_name(
        &self,
        room_wxid: &str,
        member_wxid: &str,
        remote_msg_id: Option<&str>,
    ) -> String {
        if let Ok(Some(m)) = self.store.get_room_member(room_wxid, member_wxid).await {
            let best = m.best_name().trim();
            if !best.is_empty() && best != member_wxid {
                return best.to_string();
            }
        }
        if let Ok(Some(c)) = self.store.get_contact(member_wxid).await {
            let best = c.display_name().trim();
            if !best.is_empty() && best != member_wxid {
                return best.to_string();
            }
        }
        if let Some(rid) = remote_msg_id.filter(|s| !s.is_empty() && *s != "0")
            && let Ok(Some(row)) = self.store.get_inbox_by_remote(room_wxid, rid).await
            && let Some(raw_name) = row.sender_name.as_deref()
        {
            let plain = strip_html_for_plain(raw_name);
            let trimmed = plain.trim();
            if !trimmed.is_empty() && trimmed != member_wxid {
                return trimmed.to_string();
            }
        }
        member_wxid.to_string()
    }

    pub async fn handle_telegram_message(self: &Arc<Self>, msg: TgMessage) {
        // Match `v6:TelegramBotClient.ts:240-244`: every incoming Telegram message (including commands)
        // resets the consecutive-sender streak for its chat/topic.
        self.sender_streak.reset(msg.chat.id, msg.message_thread_id);
        // Old commands must never run after a cutover. Ordinary messages have
        // their own durable idempotency key and may be delivered from backlog.
        if msg.date < self.started_at - 30
            && msg.text.as_deref().is_some_and(|t| t.starts_with('/'))
        {
            if msg.from.as_ref().is_some_and(|u| u.id == self.owner_id()) {
                let _ = self
                    .tg
                    .send_message(
                        msg.chat.id,
                        "切换前的操作未执行，请核对后重新发命令。",
                        &SendOptions {
                            topic_id: msg.message_thread_id,
                            reply_to_message_id: Some(msg.message_id),
                            ..Default::default()
                        },
                    )
                    .await;
            }
            return;
        }
        if msg.from.as_ref().is_some_and(|u| u.is_bot) {
            return;
        }
        let sender_id = msg.from.as_ref().map(|u| u.id).unwrap_or(0);
        let cmd_text_opt = msg
            .text
            .as_deref()
            .filter(|t| t.starts_with('/'))
            .or_else(|| {
                msg.caption
                    .as_deref()
                    .map(str::trim)
                    .filter(|c| c.starts_with("/follow"))
            });
        // Fresh install without TG_OWNER_ID: only explicit /login or /flogin auto-claims owner;
        // /start and /help remain viewable unbound until the user starts onboarding (`v6` parity).
        let cmd_base = cmd_text_opt
            .and_then(|raw| raw.split_whitespace().next())
            .and_then(|c| c.split('@').next());
        let unbound_private_onboarding_cmd = self.owner_id() == 0
            && msg.chat.kind == "private"
            && msg.chat.id > 0
            && sender_id == msg.chat.id
            && matches!(cmd_base, Some("/start" | "/help"));
        if self.owner_id() == 0
            && msg.chat.kind == "private"
            && msg.chat.id > 0
            && sender_id == msg.chat.id
            && matches!(cmd_base, Some("/login" | "/flogin"))
        {
            self.claim_owner(msg.chat.id).await;
        }
        let is_owner = self.owner_id() > 0 && sender_id == self.owner_id();
        if is_owner
            && let Some(u) = msg.from.as_ref()
        {
            self.interactions.lock().await.owner_is_premium = Some(u.is_premium.unwrap_or(false));
        }
        if let Some(text) = cmd_text_opt {
            if is_owner || unbound_private_onboarding_cmd {
                let command = text.split_whitespace().next().unwrap_or("");
                if let Some((_, name)) = command.split_once('@')
                    && !self
                        .bot_username
                        .as_deref()
                        .is_some_and(|own| own.eq_ignore_ascii_case(name))
                {
                    return;
                }
                if matches!(
                    command.split('@').next(),
                    Some(
                        "/tglogin"
                            | "/tgcode"
                            | "/tg2fa"
                            | "/login"
                            | "/flogin"
                            | "/relogin"
                            | "/logout"
                            | "/tglogout"
                    )
                ) && msg.chat.kind != "private"
                {
                    let en = self.runtime_cfg.read().await.language.starts_with("en");
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "This command cannot be used in groups"
                            } else {
                                "该命令无法在群组中使用"
                            },
                            &SendOptions {
                                topic_id: msg.message_thread_id,
                                ..Default::default()
                            },
                        )
                        .await;
                    return;
                }
                Box::pin(self.handle_command(&msg, text)).await;
            } else if msg.chat.kind == "private" {
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                let _ = self
                    .tg
                    .send_message(
                        msg.chat.id,
                        if en {
                            "Sorry, you are not authorized to interact with this bot."
                        } else {
                            "抱歉，您无权与此机器人交互。"
                        },
                        &SendOptions::default(),
                    )
                    .await;
            }
            return;
        }

        if !is_owner && msg.chat.kind == "private" {
            let en = self.runtime_cfg.read().await.language.starts_with("en");
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    if en {
                        "Sorry, you are not authorized to interact with this bot."
                    } else {
                        "抱歉，您无权与此机器人交互。"
                    },
                    &SendOptions::default(),
                )
                .await;
            return;
        }

        if is_owner {
            self.remember_sticker(&msg).await;
        }
        // Interactive Telegram User MTProto login (phone / 2FA) in owner DM runs BEFORE binding check!
        if is_owner && msg.date >= self.started_at - 30 && self.handle_tg_auth_text(&msg).await {
            return;
        }
        if is_owner
            && msg.date >= self.started_at - 30
            && Box::pin(self.handle_pending_command(&msg)).await
        {
            return;
        }
        // Handle Blacklist Add / Search pending text prompts BEFORE binding check so owner private chat works!
        if is_owner
            && msg.date >= self.started_at - 30
            && let Some(raw_input) = msg.text.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            let bl_prompt = {
                let scope_k = (msg.chat.id, msg.message_thread_id);
                let mut interactions = self.interactions.lock().await;
                if interactions.is_pending_prompt_fresh(&scope_k)
                    && matches!(
                        interactions.pending_prompts.get(&scope_k),
                        Some(
                            PendingTextPrompt::BlacklistAdd { .. }
                                | PendingTextPrompt::BlacklistSearch { .. }
                                | PendingTextPrompt::BlacklistEditNote { .. }
                                | PendingTextPrompt::BlacklistEditName { .. }
                        )
                    )
                {
                    interactions.take_pending_prompt(&scope_k)
                } else {
                    None
                }
            };
            if let Some(prompt) = bl_prompt {
                match prompt {
                    PendingTextPrompt::BlacklistAdd { panel_msg_id } => {
                        let (q_raw, note_raw) = raw_input
                            .split_once('|')
                            .map(|(a, b)| (a.trim(), b.trim()))
                            .unwrap_or((raw_input.trim(), ""));
                        let q = q_raw;
                        let note_str: String = note_raw.chars().take(200).collect();
                        let exact_id = is_likely_raw_wxid(q);
                        let mut matches: Vec<(String, String, i32)> = Vec::new();
                        if !exact_id {
                            let mut seen_ids = std::collections::HashSet::new();
                            if let Ok(rooms) = self.store.list_rooms(Some(q), 20).await {
                                for r in rooms {
                                    if seen_ids.insert(r.chatroom_id.clone()) {
                                        matches.push((r.chatroom_id.clone(), r.display_name().to_string(), 1));
                                    }
                                }
                            }
                            if let Ok(contacts) = self.store.list_contacts(Some(q), 20).await {
                                for c in contacts {
                                    if c.wxid.ends_with("@chatroom") || c.wxid.ends_with("@im.chatroom") {
                                        continue;
                                    }
                                    if seen_ids.insert(c.wxid.clone()) {
                                        let kind = crate::commands::classify_blacklist_kind(
                                            &c.wxid,
                                            c.verify_flag,
                                        );
                                        matches.push((c.wxid.clone(), c.display_name().to_string(), kind));
                                    }
                                }
                            }
                            let q_low = q.to_ascii_lowercase();
                            if let Ok(bindings) = self.store.list_bindings().await {
                                for b in bindings {
                                    if seen_ids.contains(&b.wxid) {
                                        continue;
                                    }
                                    let name = if b.title.trim().is_empty() {
                                        b.wxid.clone()
                                    } else {
                                        b.title.trim().to_string()
                                    };
                                    if b.wxid.to_ascii_lowercase().contains(&q_low)
                                        || name.to_ascii_lowercase().contains(&q_low)
                                    {
                                        seen_ids.insert(b.wxid.clone());
                                        let kind = if b.is_room {
                                            1
                                        } else {
                                            crate::commands::classify_blacklist_kind(&b.wxid, None)
                                        };
                                        matches.push((b.wxid, name, kind));
                                    }
                                }
                            }
                        }
                        if !exact_id && !matches.is_empty() {
                            let sess_tok = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
                            {
                                let mut inter = self.interactions.lock().await;
                                inter.blacklist_pick_sessions.insert(
                                    sess_tok.clone(),
                                    crate::interactions::BlacklistCandidateSession {
                                        query: q.to_string(),
                                        note: note_str.clone(),
                                        candidates: matches,
                                        include_research: true,
                                        created: std::time::Instant::now(),
                                    },
                                );
                            }
                            self.show_blacklist_candidate_picker(
                                msg.chat.id,
                                msg.message_thread_id,
                                &sess_tok,
                                1,
                                panel_msg_id,
                            )
                            .await;
                            return;
                        }
                        let (target_wxid, target_title, target_kind) = if let Some((id, name, kind)) =
                            matches.into_iter().next()
                        {
                            (id, name, kind)
                        } else if exact_id {
                            let is_room =
                                q.ends_with("@chatroom") || q.ends_with("@im.chatroom");
                            let (title, _) = self.conversation_meta(q, is_room).await;
                            let verify_flag = self
                                .store
                                .get_contact(q)
                                .await
                                .ok()
                                .flatten()
                                .and_then(|c| c.verify_flag);
                            let kind = crate::commands::classify_blacklist_kind(q, verify_flag);
                            (q.to_string(), title, kind)
                        } else {
                            let html = format!(
                                "<b>添加黑名单</b>\n\n未在通讯录中找到匹配「<code>{}</code>」的群聊或联系人。\n\n<i>可先发送 /sync 同步通讯录，或点击下方按分类浏览，也可直接输入完整微信 ID（如 <code>wxid_...</code> / <code>...@chatroom</code>）。</i>",
                                escape_html(q)
                            );
                            let kb = InlineKeyboardMarkup {
                                rows: vec![
                                    vec![
                                        InlineButton::callback("👥 浏览群聊", "bl:ab:room:0"),
                                        InlineButton::callback("👤 浏览好友", "bl:ab:contact:0"),
                                        InlineButton::callback("📰 浏览公众号", "bl:ab:official:0"),
                                    ],
                                    vec![
                                        InlineButton::callback("重新输入", "bl:add"),
                                        InlineButton::callback("‹ 返回列表", "bl:list"),
                                    ],
                                ],
                            };
                            let compat = self.compatible_display(msg.chat.id).await
                                || !self.cfg.rich_messages_enabled;
                            let _ = self
                                .tg
                                .deliver_rich_card(
                                    msg.chat.id,
                                    &html,
                                    None,
                                    None,
                                    panel_msg_id,
                                    &SendOptions {
                                        topic_id: msg.message_thread_id,
                                        reply_markup: Some(kb),
                                        ..Default::default()
                                    },
                                    compat,
                                )
                                .await;
                            return;
                        };
                        let now = Utc::now().timestamp_millis();
                        let _ = self
                            .store
                            .upsert_blacklist(&BlacklistEntry {
                                wxid: target_wxid.clone(),
                                name: target_title,
                                kind: target_kind,
                                note: note_str,
                                source: "telegram".into(),
                                created_at: now,
                                updated_at: now,
                            })
                            .await;
                        if let Ok(Some(mut b)) = self.store.get_binding_by_wxid(&target_wxid).await
                            && b.enabled
                        {
                            b.enabled = false;
                            b.updated_at = Utc::now().timestamp();
                            let _ = self.store.update_binding(&b).await;
                        }
                        self.show_blacklist_detail_card(
                            msg.chat.id,
                            msg.message_thread_id,
                            &target_wxid,
                            panel_msg_id,
                        )
                        .await;
                        return;
                    }
                    PendingTextPrompt::BlacklistSearch { panel_msg_id } => {
                        {
                            let mut guard = self.interactions.lock().await;
                            let st = guard
                                .blacklist_views
                                .entry((msg.chat.id, msg.message_thread_id))
                                .or_default();
                            st.query = if raw_input == "-" {
                                String::new()
                            } else {
                                raw_input.to_string()
                            };
                            st.page = 1;
                        }
                        self.show_blacklist_card(msg.chat.id, msg.message_thread_id, panel_msg_id)
                            .await;
                        return;
                    }
                    PendingTextPrompt::BlacklistEditNote { wxid, panel_msg_id } => {
                        let new_note = if raw_input == "-" {
                            String::new()
                        } else {
                            raw_input.chars().take(200).collect()
                        };
                        if let Ok(list) = self.store.list_blacklist().await
                            && let Some(mut item) = list.into_iter().find(|e| e.wxid == wxid)
                        {
                            item.note = new_note;
                            item.updated_at = Utc::now().timestamp_millis();
                            let _ = self.store.upsert_blacklist(&item).await;
                        }
                        self.show_blacklist_detail_card(
                            msg.chat.id,
                            msg.message_thread_id,
                            &wxid,
                            panel_msg_id,
                        )
                        .await;
                        return;
                    }
                    PendingTextPrompt::BlacklistEditName { wxid, panel_msg_id } => {
                        let new_name: String = raw_input.chars().take(80).collect();
                        if !new_name.is_empty()
                            && let Ok(list) = self.store.list_blacklist().await
                            && let Some(mut item) = list.into_iter().find(|e| e.wxid == wxid)
                        {
                            item.name = new_name;
                            item.updated_at = Utc::now().timestamp_millis();
                            let _ = self.store.upsert_blacklist(&item).await;
                        }
                        self.show_blacklist_detail_card(
                            msg.chat.id,
                            msg.message_thread_id,
                            &wxid,
                            panel_msg_id,
                        )
                        .await;
                        return;
                    }
                    PendingTextPrompt::SolitaireJoinCustom { .. } => {}
                }
            }
        }
        // Evaluate Telegram automation rules BEFORE binding lookup (`v6:TelegramBotClient.ts:269`)
        // so unbound chats/groups also fire matching Telegram automation rules, even while WeChat is offline.
        if msg.from.as_ref().is_none_or(|u| !u.is_bot)
            && msg.date >= self.started_at - 30
            && let (Some(wui), Some(text)) = (&self.webui_state, msg.text.as_ref())
        {
            let account = self.active_wxid().await.unwrap_or_default();
            self.dispatch_automation(
                wui,
                bridge_automation::V6Event {
                    id: msg.message_id.to_string(),
                    source: "telegram".into(),
                    account_id: self.bot_id.to_string(),
                    group_id: msg.chat.id.to_string(),
                    topic_id: msg.message_thread_id.map(|id| id.to_string()),
                    event_type: "message.received".into(),
                    text: text.clone(),
                    sender: bridge_automation::V6Sender {
                        id: sender_id.to_string(),
                        name: msg
                            .from
                            .as_ref()
                            .map(|u| u.first_name.clone())
                            .unwrap_or_default(),
                    },
                    timestamp: msg.date * 1000,
                    is_self: false,
                    solitaire: None,
                },
                &account,
            );
        }
        let _route = self.group_create_lock.read().await;
        let binding = match self
            .store
            .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
            .await
        {
            Ok(Some(b)) => b,
            _ => return,
        };
        if !is_owner && !binding.forward_others {
            return;
        }
        let Some(wxid) = self.active_wxid().await else {
            let en = self.is_en().await;
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    if en {
                        "Please log in to WeChat first"
                    } else {
                        "微信未登录，请先执行 /login。"
                    },
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        reply_to_message_id: Some(msg.message_id),
                        ..Default::default()
                    },
                )
                .await;
            return;
        };

        // Replies to stale messages must never target the newly bound conversation.
        if let Some(reply) = msg.real_reply()
            && let Ok(Some(link)) = self
                .store
                .find_link_by_tg(msg.chat.id, reply.message_id)
                .await
            && (link.wx_conversation_id != binding.wxid
                || link.tg_topic_id != msg.message_thread_id)
        {
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    "原消息与当前绑定不一致，已取消发送。",
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        ..Default::default()
                    },
                )
                .await;
            return;
        }
        // Restore custom Telegram emojis back to WeChat `[xxx]` aliases BEFORE any early-return
        // caption relay or prompt check so captions/prompts always get restored text.
        let mut msg = msg;
        if let Some(text) = msg.text.take() {
            msg.text = Some(
                self.restore_entities(&msg, &text, msg.entities.as_deref())
                    .await,
            );
        }
        if let Some(caption) = msg.caption.take() {
            msg.caption = Some(
                self.restore_entities(&msg, &caption, msg.caption_entities.as_deref())
                    .await,
            );
        }
        // Take pending text prompts BEFORE reserving send_journal so prompt replies never poison send_journal.
        let pending = if is_owner
            && msg
                .text
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
        {
            let mut interactions = self.interactions.lock().await;
            interactions.take_pending_prompt(&(msg.chat.id, msg.message_thread_id))
        } else {
            None
        };
        if let (Some(prompt), Some(text)) = (pending, msg.text.as_deref()) {
            if !prompt.applies_to(&binding) {
                self.stale_command(&msg).await;
                return;
            }
            let en = self.is_en().await;
            let reply = match prompt {
                PendingTextPrompt::BlacklistAdd { .. }
                | PendingTextPrompt::BlacklistSearch { .. }
                | PendingTextPrompt::BlacklistEditNote { .. }
                | PendingTextPrompt::BlacklistEditName { .. } => return,
                PendingTextPrompt::SolitaireJoinCustom {
                    to_wxid,
                    new_msg_id,
                    title,
                } => {
                    match self
                        .wx
                        .send_solitaire_join(&wxid, &to_wxid, text.trim(), &new_msg_id)
                        .await
                    {
                        wechat_pad::SolitaireOutcome::Joined {
                            title: updated_title,
                            new_msg_id: updated_id,
                        } => {
                            if let Some(updated) = updated_title {
                                self.send_solitaire_update(
                                    msg.chat.id,
                                    msg.message_thread_id,
                                    &to_wxid,
                                    &updated,
                                    updated_id.as_deref().unwrap_or(&new_msg_id),
                                )
                                .await;
                                return;
                            }
                            if en {
                                format!(
                                    "Joined solitaire \"{}\": <b>{}</b>",
                                    escape_html(&title),
                                    escape_html(text.trim())
                                )
                            } else {
                                format!(
                                    "已参与接龙「{}」：<b>{}</b>",
                                    escape_html(&title),
                                    escape_html(text.trim())
                                )
                            }
                        }
                        wechat_pad::SolitaireOutcome::Rejected { reason } => {
                            if en {
                                format!("WeChat rejected the entry: {}", escape_html(&reason))
                            } else {
                                format!("微信没有接受：{}", escape_html(&reason))
                            }
                        }
                        wechat_pad::SolitaireOutcome::Unknown => {
                            if en {
                                "No confirmation received from WeChat. Please check WeChat.".into()
                            } else {
                                "没收到微信确认，请到微信看一眼。".into()
                            }
                        }
                    }
                }
            };
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    &reply,
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        reply_to_message_id: Some(msg.message_id),
                        ..Default::default()
                    },
                )
                .await;
            return;
        }
        // Reject >1 GiB video/document locally BEFORE reserving send_journal.
        if let Some(video) = &msg.video
            && let Some(size) = video.file_size
            && size > 1_073_741_824
        {
            let fname = video.file_name.as_deref().unwrap_or("video.mp4");
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    &format!(
                        "视频超过微信 1GB 发送上限，无法发送到微信\n{}",
                        escape_html(fname)
                    ),
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        reply_to_message_id: Some(msg.message_id),
                        ..Default::default()
                    },
                )
                .await;
            return;
        }
        if let Some(doc) = &msg.document
            && let Some(size) = doc.file_size
            && size > 1_073_741_824
        {
            let fname = doc.file_name.as_deref().unwrap_or("file.bin");
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    &format!(
                        "文件超过微信 1GB 发送上限，无法发送到微信\n{}",
                        escape_html(fname)
                    ),
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        reply_to_message_id: Some(msg.message_id),
                        ..Default::default()
                    },
                )
                .await;
            return;
        }

        // The media and its caption are two independent WeChat submissions.
        // Never consume the caption reservation during an MTProto media event.
        let part = crate::journal::part(&msg);
        if !self
            .reserve_part(msg.chat.id, msg.message_id, &binding.wxid, part)
            .await
        {
            if part == "media"
                && self
                    .store
                    .find_inbox_by_request(&format!(
                        "telegram:{}:{}:media",
                        msg.chat.id, msg.message_id
                    ))
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|row| row.wxid == binding.wxid)
            {
                self.relay_caption(&msg, &binding, &wxid).await;
            }
            return;
        }
        let send_journal_key = format!("telegram:{}:{}:{}:{part}", self.bot_id, msg.chat.id, msg.message_id);

        // Reset consecutive-sender streak when owner replies from Telegram
        self.sender_streak.reset(msg.chat.id, msg.message_thread_id);

        self.unarchive_if_needed(&binding).await;
        let conv_lock = self.conversation_send_lock(&binding.wxid).await;
        let _echo_guard = conv_lock.lock().await;
        let mut did_mention = false;
        let mut attachment = None;
        let send_result = if let Some(text) = msg.text.as_deref() {
            // Match Node `v6`: do not prepend Telegram username on `forward_others` relays.
            let other_prefix = String::new();
            // Check pending @ mention selection
            let pending_at = if is_owner {
                let mut g = self.interactions.lock().await;
                let pending = g
                    .pending_mentions
                    .remove(&(msg.chat.id, msg.message_thread_id));
                if let Some(ref p) = pending
                    && let Some(ref tid) = p.ticket_id
                {
                    g.command_cards.remove(tid);
                }
                pending
            } else {
                None
            };
            if let Some(at) = pending_at {
                if at.room_wxid != binding.wxid {
                    let _ = self.store.complete_send(&send_journal_key, "aborted").await;
                    if let Some(panel_ref) = at.panel_ref.as_ref() {
                        let _ = self.tg.delete_card_by_ref(panel_ref).await;
                    }
                    return;
                }
                let prefix = at
                    .at_labels
                    .iter()
                    .map(|n| format!("@{n}\u{2005}"))
                    .collect::<Vec<_>>()
                    .join("");
                let full_text = format!("{prefix}{text}");
                let at_csv = at.at_wxids.join(",");
                did_mention = !at_csv.is_empty();
                let res = self
                    .wx
                    .send_text(&wxid, &binding.wxid, &full_text, &at_csv)
                    .await;
                if let Some(panel_ref) = at.panel_ref.as_ref() {
                    if res.is_ok() {
                        let labels_display = at
                            .at_labels
                            .iter()
                            .map(|n| format!("@{n}"))
                            .collect::<Vec<_>>()
                            .join(" ");
                        let preview: String = text.trim().chars().take(80).collect();
                        let done_html = if preview.is_empty() {
                            format!("✅ 已发送给 <b>{}</b>", escape_html(&labels_display))
                        } else {
                            format!(
                                "✅ 已发送给 <b>{}</b>：{}",
                                escape_html(&labels_display),
                                escape_html(&preview)
                            )
                        };
                        let compat = self.compatible_display(msg.chat.id).await
                            || !self.cfg.rich_messages_enabled;
                        let _ = self
                            .tg
                            .deliver_rich_card_ref(
                                msg.chat.id,
                                &done_html,
                                None,
                                None,
                                Some(panel_ref),
                                &SendOptions {
                                    topic_id: msg.message_thread_id,
                                    ..Default::default()
                                },
                                compat,
                            )
                            .await;
                    } else {
                        let _ = self.tg.delete_card_by_ref(panel_ref).await;
                    }
                }
                res
            } else if binding.wxid.ends_with("@chatroom")
                && let Some(reply) = msg.real_reply()
                && let Some(rest_at) = text.trim_start().strip_prefix('@')
                && (rest_at.is_empty()
                    || rest_at.starts_with(char::is_whitespace)
                    || rest_at.starts_with('\u{2005}'))
            {
                // Reply-mention shorthand: replying to someone with "@ 收到" or "@"
                let link_opt = self
                    .store
                    .find_link_by_tg(msg.chat.id, reply.message_id)
                    .await
                    .ok()
                    .flatten();
                match link_opt {
                    Some(link) if !link.wx_sender_id.is_empty() && link.wx_sender_id != wxid => {
                        did_mention = true;
                        let body = rest_at.trim();
                        let display = self
                            .resolve_member_mention_name(
                                &binding.wxid,
                                &link.wx_sender_id,
                                Some(&link.wx_msg_id),
                            )
                            .await;
                        let full_text = if body.is_empty() {
                            format!("{other_prefix}@{display}\u{2005}")
                        } else {
                            format!("{other_prefix}@{display}\u{2005}{body}")
                        };
                        self.wx
                            .send_text(&wxid, &binding.wxid, &full_text, &link.wx_sender_id)
                            .await
                    }
                    Some(link) if link.wx_sender_id == wxid => {
                        let _ = self.store.complete_send(&send_journal_key, "aborted").await;
                        let _ = self
                            .tg
                            .send_message(
                                msg.chat.id,
                                "这条消息是你自己发的，无法回复 @ 自己。",
                                &SendOptions {
                                    topic_id: msg.message_thread_id,
                                    reply_to_message_id: Some(msg.message_id),
                                    ..Default::default()
                                },
                            )
                            .await;
                        return;
                    }
                    _ => {
                        let _ = self.store.complete_send(&send_journal_key, "aborted").await;
                        let _ = self
                            .tg
                            .send_message(
                                msg.chat.id,
                                "未找到被回复消息对应的微信群成员，请改用 @昵称 或 /at 选人。",
                                &SendOptions {
                                    topic_id: msg.message_thread_id,
                                    reply_to_message_id: Some(msg.message_id),
                                    ..Default::default()
                                },
                            )
                            .await;
                        return;
                    }
                }
            } else if binding.wxid.ends_with("@chatroom") && text.contains('@') {
                // Direct `@所有人` / `@all` / `@成员名` in bound rooms takes precedence over quote
                // (so replying with `@Alice hello` resolves `@Alice` cleanly, matching v6!).
                let mut members = self
                    .store
                    .list_room_members(&binding.wxid)
                    .await
                    .unwrap_or_default();
                if members.is_empty()
                    && let Ok((fetched, _)) = self
                        .wx
                        .get_chatroom_members_with_avatars(&wxid, &binding.wxid)
                        .await
                    && !fetched.is_empty()
                {
                    let _ = self.store.upsert_room_members(&fetched).await;
                    members = fetched;
                }
                let (resolved_text, at_csv) =
                    match resolve_direct_room_mentions_detailed(text, &members, &wxid) {
                        Ok(res) => res,
                        Err(disambig) => {
                            let _ = self.store.complete_send(&send_journal_key, "aborted").await;
                            self.open_at_disambiguation(
                                &msg,
                                &wxid,
                                &binding.wxid,
                                text,
                                disambig.resolved_prefix,
                                disambig.resolved_ids,
                                &disambig.token,
                                disambig.remaining,
                                disambig.candidates,
                            )
                            .await;
                            return;
                        }
                    };
                if !at_csv.is_empty() {
                    did_mention = true;
                    let out_text = format!("{other_prefix}{resolved_text}");
                    self.wx
                        .send_text(&wxid, &binding.wxid, &out_text, &at_csv)
                        .await
                } else if let Some(reply) = msg.real_reply()
                    && let Ok(Some(link)) = self
                        .store
                        .find_link_by_tg(msg.chat.id, reply.message_id)
                        .await
                    && link.wx_conversation_id == binding.wxid
                    && link.tg_topic_id == msg.message_thread_id
                    && link.wx_msg_id.trim().parse::<u64>().is_ok_and(|n| n > 0)
                {
                    let inbox_row = self
                        .store
                        .get_inbox_by_remote(&binding.wxid, &link.wx_msg_id)
                        .await
                        .ok()
                        .flatten();
                    let orig_type = inbox_row
                        .as_ref()
                        .and_then(|r| r.msg_type.as_deref())
                        .and_then(inbox_msg_type_to_wx_refer_type)
                        .unwrap_or_else(|| infer_tg_reply_wx_type(reply));
                    let refer_display_name = self
                        .resolve_quote_reply_sender_name(&wxid, &binding, &link.wx_sender_id)
                        .await;
                    let refer_chatusr = if link.wx_sender_id.trim().is_empty() {
                        binding.wxid.as_str()
                    } else {
                        link.wx_sender_id.as_str()
                    };
                    let refer_content = if orig_type != 1
                        && let Some(raw_xml) = inbox_row
                            .as_ref()
                            .and_then(|r| bridge_webui::extract_source_xml(r.source.as_deref()))
                    {
                        raw_xml
                    } else if let Some(body) = inbox_row
                        .map(|r| r.body)
                        .filter(|b| !b.trim().is_empty())
                    {
                        body
                    } else {
                        let raw = reply
                            .text
                            .as_deref()
                            .or(reply.caption.as_deref())
                            .unwrap_or("[消息]");
                        raw.strip_prefix(&format!("{refer_display_name}:\n"))
                            .or_else(|| raw.strip_prefix(&format!("{refer_display_name}: ")))
                            .unwrap_or(raw)
                            .to_string()
                    };
                    let out_text = format!("{other_prefix}{text}");
                    self.wx
                        .send_quote_reply_typed(
                            &wxid,
                            &binding.wxid,
                            &out_text,
                            orig_type,
                            &link.wx_msg_id,
                            refer_chatusr,
                            &refer_display_name,
                            &refer_content,
                        )
                        .await
                } else {
                    let out_text = format!("{other_prefix}{text}");
                    self.wx.send_text(&wxid, &binding.wxid, &out_text, "").await
                }
            } else if let Some(reply) = msg.real_reply()
                && let Ok(Some(link)) = self
                    .store
                    .find_link_by_tg(msg.chat.id, reply.message_id)
                    .await
                && link.wx_conversation_id == binding.wxid
                && link.tg_topic_id == msg.message_thread_id
                && link.wx_msg_id.trim().parse::<u64>().is_ok_and(|n| n > 0)
            {
                // Native WeChat quote/reply (outer Type 49, inner appmsg type 57)
                let inbox_row = self
                    .store
                    .get_inbox_by_remote(&binding.wxid, &link.wx_msg_id)
                    .await
                    .ok()
                    .flatten();
                let orig_type = inbox_row
                    .as_ref()
                    .and_then(|r| r.msg_type.as_deref())
                    .and_then(inbox_msg_type_to_wx_refer_type)
                    .unwrap_or_else(|| infer_tg_reply_wx_type(reply));
                let refer_display_name = self
                    .resolve_quote_reply_sender_name(&wxid, &binding, &link.wx_sender_id)
                    .await;
                let refer_chatusr = if link.wx_sender_id.trim().is_empty() {
                    binding.wxid.as_str()
                } else {
                    link.wx_sender_id.as_str()
                };
                let refer_content = if orig_type != 1
                    && let Some(raw_xml) = inbox_row
                        .as_ref()
                        .and_then(|r| bridge_webui::extract_source_xml(r.source.as_deref()))
                {
                    raw_xml
                } else if let Some(body) = inbox_row
                    .map(|m| m.body)
                    .filter(|b| !b.trim().is_empty())
                {
                    body
                } else {
                    let raw = reply
                        .text
                        .as_deref()
                        .or(reply.caption.as_deref())
                        .unwrap_or("[消息]");
                    if binding.is_room {
                        raw.strip_prefix(&format!("{refer_display_name}:\n"))
                            .or_else(|| raw.strip_prefix(&format!("{refer_display_name}: ")))
                            .unwrap_or(raw)
                            .to_string()
                    } else {
                        raw.to_string()
                    }
                };
                let out_text = format!("{other_prefix}{text}");
                self.wx
                    .send_quote_reply_typed(
                        &wxid,
                        &binding.wxid,
                        &out_text,
                        orig_type,
                        &link.wx_msg_id,
                        refer_chatusr,
                        &refer_display_name,
                        &refer_content,
                    )
                    .await
            } else {
                let out_text = format!("{other_prefix}{text}");
                self.wx.send_text(&wxid, &binding.wxid, &out_text, "").await
            }
        } else if let Some(contact) = &msg.contact {
            let full_name = match contact.last_name.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(last) => format!("{} {}", contact.first_name, last),
                None => contact.first_name.clone(),
            };
            let card_text = format!("[联系人] {}\n电话: {}", full_name.trim(), contact.phone_number);
            self.wx.send_text(&wxid, &binding.wxid, &card_text, "").await
        } else if let Some(venue) = &msg.venue {
            self.wx
                .share_location(
                    &wxid,
                    &binding.wxid,
                    venue.location.latitude,
                    venue.location.longitude,
                    &venue.title,
                    &venue.address,
                )
                .await
        } else if let Some(loc) = &msg.location {
            self.wx
                .share_location(
                    &wxid,
                    &binding.wxid,
                    loc.latitude,
                    loc.longitude,
                    "位置",
                    "",
                )
                .await
        } else if let Some(photos) = &msg.photo
            && let Some(best) = photos.last()
        {
            match self
                .download_tg_media(
                    msg.chat.id,
                    msg.message_id,
                    &best.file_id,
                    best.file_size,
                    "photo.jpg",
                )
                .await
            {
                Ok((name, bytes)) => {
                    attachment = self.cache_inbound_file(&bytes, &name, "image").await;
                    let padded = pad_small_image_for_wechat(&bytes, &name).unwrap_or(bytes);
                    self.wx.send_image(&wxid, &binding.wxid, &padded).await
                }
                Err(e) => Err(e),
            }
        } else if let Some(voice) = &msg.voice {
            match self
                .download_tg_media(
                    msg.chat.id,
                    msg.message_id,
                    &voice.file_id,
                    voice.file_size,
                    "voice.ogg",
                )
                .await
            {
                Ok((_, ogg)) => {
                    attachment = self.cache_inbound_file(&ogg, "voice.ogg", "voice").await;
                    match self.media.audio_to_silk(&ogg, "ogg").await {
                        Ok((silk, dur_ms)) => {
                            let ms = dur_ms
                                .max(u64::from(voice.duration.max(1)) * 1000)
                                .min(u64::from(u32::MAX)) as u32;
                            self.wx.send_voice(&wxid, &binding.wxid, &silk, ms, 4).await
                        }
                        Err(silk_err) => {
                            warn!(%silk_err, "SILK v3 encode failed; falling back to MP3 voice");
                            match self.media.ogg_to_mp3(&ogg).await {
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
                            }
                        }
                    }
                }
                Err(e) => Err(e),
            }
        } else if let Some(video) = &msg.video
            && let Some(size) = video.file_size
            && size > 25 * 1024 * 1024
            && self.bot_mtproto.is_some()
        {
            // Videos > 25 MiB exceed WeChat native video limit and fall back to file transfer;
            // 20-25 MiB videos download via MTProto below and send as native WeChat video (`v6` parity).
            let fname = video.file_name.as_deref().unwrap_or("video.mp4");
            self.send_tg_file(&wxid, &binding.wxid, &msg, fname, size)
                .await
        } else if let Some(video) = &msg.video {
            let fname = video.file_name.as_deref().unwrap_or("video.mp4");
            match self
                .download_tg_media(
                    msg.chat.id,
                    msg.message_id,
                    &video.file_id,
                    video.file_size,
                    fname,
                )
                .await
            {
                Ok((_, bytes)) => {
                    attachment = self.cache_inbound_file(&bytes, fname, "video").await;
                    let thumb = self
                        .media
                        .extract_video_thumbnail_jpeg(&bytes)
                        .await
                        .unwrap_or_default();
                    self.wx
                        .send_video(&wxid, &binding.wxid, &bytes, &thumb, video.duration.max(1))
                        .await
                }
                Err(e) => Err(e),
            }
        } else if let Some(anim) = &msg.animation {
            let fname = anim.file_name.as_deref().unwrap_or("anim.mp4");
            match self
                .download_tg_media(
                    msg.chat.id,
                    msg.message_id,
                    &anim.file_id,
                    anim.file_size,
                    fname,
                )
                .await
            {
                Ok((_, bytes)) => {
                    let is_gif = anim
                        .mime_type
                        .as_deref()
                        .is_some_and(|m| m.eq_ignore_ascii_case("image/gif"))
                        || bytes.starts_with(b"GIF8")
                        || fname.to_ascii_lowercase().ends_with(".gif");
                    if is_gif && bytes.len() <= 1024 * 1024 {
                        attachment = self.cache_inbound_file(&bytes, fname, "image").await;
                        self.wx.send_emoji_bytes(&wxid, &binding.wxid, &bytes).await
                    } else {
                        let conv_ext = if is_gif { "gif" } else { "mp4" };
                        match self.media.sticker_to_gif(&bytes, conv_ext).await {
                            Ok(gif) if !gif.is_empty() && gif.len() <= 1024 * 1024 => {
                                attachment = self
                                    .cache_inbound_file(&gif, "animation.gif", "image")
                                    .await;
                                self.wx.send_emoji_bytes(&wxid, &binding.wxid, &gif).await
                            }
                            _ if is_gif => {
                                attachment = self.cache_inbound_file(&bytes, fname, "file").await;
                                self.wx.send_file(&wxid, &binding.wxid, fname, bytes).await
                            }
                            _ => {
                                // Long/large Telegram animations fall back to WeChat video (<=25 MiB) or file (`v6` parity).
                                if bytes.len() <= 25 * 1024 * 1024 {
                                    attachment = self.cache_inbound_file(&bytes, fname, "video").await;
                                    let thumb = self
                                        .media
                                        .extract_video_thumbnail_jpeg(&bytes)
                                        .await
                                        .unwrap_or_default();
                                    let dur = self
                                        .media
                                        .probe_video_info(&bytes)
                                        .await
                                        .and_then(|(_, _, d)| d)
                                        .unwrap_or(1)
                                        .max(1);
                                    self.wx
                                        .send_video(&wxid, &binding.wxid, &bytes, &thumb, dur)
                                        .await
                                } else {
                                    attachment = self.cache_inbound_file(&bytes, fname, "file").await;
                                    self.wx.send_file(&wxid, &binding.wxid, fname, bytes).await
                                }
                            }
                        }
                    }
                }
                Err(e) => Err(e),
            }
        } else if let Some(sticker) = &msg.sticker {
            let ext = if sticker.is_video {
                "webm"
            } else if sticker.is_animated {
                "tgs"
            } else {
                "webp"
            };
            let fname = format!("sticker.{ext}");
            let safe_uid = sticker
                .file_unique_id
                .as_deref()
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 128
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                });
            let cache_path = safe_uid.map(|uid| {
                crate::config::storage_root()
                    .join("save-files")
                    .join(format!("{uid}.gif"))
            });
            let cached_gif = match &cache_path {
                Some(p) => tokio::fs::read(p)
                    .await
                    .ok()
                    .filter(|b| !b.is_empty() && b.len() <= 1024 * 1024),
                None => None,
            };
            if let Some(gif) = cached_gif {
                attachment = self
                    .cache_inbound_file(&gif, "animation.gif", "image")
                    .await;
                self.wx.send_emoji_bytes(&wxid, &binding.wxid, &gif).await
            } else {
                match self
                    .download_tg_media(
                        msg.chat.id,
                        msg.message_id,
                        &sticker.file_id,
                        sticker.file_size,
                        &fname,
                    )
                    .await
                {
                    Ok((_, bytes)) => match self.media.sticker_to_gif(&bytes, ext).await {
                        Ok(gif) => {
                            if let Some(ref p) = cache_path
                                && gif.len() <= 1024 * 1024
                            {
                                if let Some(parent) = p.parent() {
                                    let _ = tokio::fs::create_dir_all(parent).await;
                                }
                                let _ = tokio::fs::write(p, &gif).await;
                            }
                            attachment = self
                                .cache_inbound_file(&gif, "animation.gif", "image")
                                .await;
                            self.wx.send_emoji_bytes(&wxid, &binding.wxid, &gif).await
                        }
                        Err(_) => {
                            let _ = self.store.complete_send(&send_journal_key, "aborted").await;
                            let en = self.is_en().await;
                            let _ = self
                                .tg
                                .send_message(
                                    msg.chat.id,
                                    if en {
                                        "Failed to convert sticker"
                                    } else {
                                        "表情转换失败"
                                    },
                                    &SendOptions {
                                        topic_id: msg.message_thread_id,
                                        reply_to_message_id: Some(msg.message_id),
                                        ..Default::default()
                                    },
                                )
                                .await;
                            return;
                        }
                    },
                    Err(e) => Err(e),
                }
            }
        } else if let Some(vnote) = &msg.video_note {
            match self
                .download_tg_media(
                    msg.chat.id,
                    msg.message_id,
                    &vnote.file_id,
                    vnote.file_size,
                    "video_note.mp4",
                )
                .await
            {
                Ok((_, bytes)) => {
                    attachment = self
                        .cache_inbound_file(&bytes, "video_note.mp4", "video")
                        .await;
                    let thumb = self
                        .media
                        .extract_video_thumbnail_jpeg(&bytes)
                        .await
                        .unwrap_or_default();
                    self.wx
                        .send_video(&wxid, &binding.wxid, &bytes, &thumb, vnote.duration.max(1))
                        .await
                }
                Err(e) => Err(e),
            }
        } else if let Some(audio) = &msg.audio
            && let Some(size) = audio.file_size
            && size > BOT_API_DOWNLOAD_SAFE_BYTES
            && self.bot_mtproto.is_some()
        {
            let fallback = audio
                .file_name
                .clone()
                .or_else(|| audio.title.as_ref().map(|t| format!("{t}.mp3")))
                .unwrap_or_else(|| "audio.mp3".into());
            self.send_tg_file(&wxid, &binding.wxid, &msg, &fallback, size)
                .await
        } else if let Some(audio) = &msg.audio {
            let fallback = audio
                .file_name
                .clone()
                .or_else(|| audio.title.as_ref().map(|t| format!("{t}.mp3")))
                .unwrap_or_else(|| "audio.mp3".into());
            match self
                .download_tg_media(
                    msg.chat.id,
                    msg.message_id,
                    &audio.file_id,
                    audio.file_size,
                    &fallback,
                )
                .await
            {
                Ok((resolved_name, bytes)) => {
                    let fname = audio.file_name.as_deref().unwrap_or(&resolved_name);
                    attachment = self.cache_inbound_file(&bytes, fname, "file").await;
                    self.wx.send_file(&wxid, &binding.wxid, fname, bytes).await
                }
                Err(e) => Err(e),
            }
        } else if let Some(doc) = &msg.document
            && let Some(size) = doc.file_size
            && size > BOT_API_DOWNLOAD_SAFE_BYTES
            && self.bot_mtproto.is_some()
        {
            self.send_tg_file(
                &wxid,
                &binding.wxid,
                &msg,
                doc.file_name.as_deref().unwrap_or("file.bin"),
                size,
            )
            .await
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
                    let ext_lower = fname
                        .rsplit('.')
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let mime_lower = doc
                        .mime_type
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    // Convert uncompressed image/GIF/MP4 Telegram documents into native WeChat media (`v6` parity).
                    if (matches!(ext_lower.as_str(), "jpg" | "jpeg" | "png" | "bmp" | "webp")
                        || matches!(
                            mime_lower.as_str(),
                            "image/jpeg" | "image/png" | "image/bmp" | "image/x-ms-bmp" | "image/webp"
                        ))
                        && bytes.len() <= 10 * 1024 * 1024
                    {
                        let (img_bytes, img_name) = if matches!(ext_lower.as_str(), "bmp" | "webp")
                            || matches!(
                                mime_lower.as_str(),
                                "image/bmp" | "image/x-ms-bmp" | "image/webp"
                            )
                        {
                            match self.media.convert_image_to_png(&bytes, &ext_lower).await {
                                Ok(png) if !png.is_empty() => (png, "image.png"),
                                _ => (bytes, fname),
                            }
                        } else {
                            (bytes, fname)
                        };
                        attachment = self.cache_inbound_file(&img_bytes, img_name, "image").await;
                        let padded =
                            pad_small_image_for_wechat(&img_bytes, img_name).unwrap_or(img_bytes);
                        self.wx.send_image(&wxid, &binding.wxid, &padded).await
                    } else if (ext_lower == "gif" || mime_lower == "image/gif")
                        && bytes.len() <= 5 * 1024 * 1024
                    {
                        if bytes.len() <= 1024 * 1024 {
                            attachment = self.cache_inbound_file(&bytes, fname, "image").await;
                            self.wx.send_emoji_bytes(&wxid, &binding.wxid, &bytes).await
                        } else if let Ok(gif) = self.media.sticker_to_gif(&bytes, "gif").await
                            && !gif.is_empty()
                            && gif.len() <= 1024 * 1024
                        {
                            attachment = self.cache_inbound_file(&gif, fname, "image").await;
                            self.wx.send_emoji_bytes(&wxid, &binding.wxid, &gif).await
                        } else {
                            attachment = self.cache_inbound_file(&bytes, fname, "file").await;
                            self.wx.send_file(&wxid, &binding.wxid, fname, bytes).await
                        }
                    } else if (ext_lower == "mp4" || mime_lower == "video/mp4")
                        && bytes.len() <= 25 * 1024 * 1024
                    {
                        attachment = self.cache_inbound_file(&bytes, fname, "video").await;
                        let thumb = self
                            .media
                            .extract_video_thumbnail_jpeg(&bytes)
                            .await
                            .unwrap_or_default();
                        let dur = self
                            .media
                            .probe_video_info(&bytes)
                            .await
                            .and_then(|(_, _, d)| d)
                            .unwrap_or(1)
                            .max(1);
                        self.wx
                            .send_video(&wxid, &binding.wxid, &bytes, &thumb, dur)
                            .await
                    } else {
                        attachment = self.cache_inbound_file(&bytes, fname, "file").await;
                        self.wx.send_file(&wxid, &binding.wxid, fname, bytes).await
                    }
                }
                Err(e) => Err(e),
            }
        } else {
            let _ = self.store.complete_send(&send_journal_key, "aborted").await;
            return;
        };

        let kind = if msg.text.is_some() || msg.contact.is_some() {
            "text"
        } else if msg.photo.is_some() {
            "image"
        } else if msg.voice.is_some() {
            "voice"
        } else if msg.video.is_some() || msg.video_note.is_some() {
            "video"
        } else if msg.location.is_some() || msg.venue.is_some() {
            "location"
        } else if msg.sticker.is_some() || msg.animation.is_some() {
            "emoji"
        } else {
            "file"
        };
        let mut definite_rejection: Option<String> = None;
        let receipt = match send_result {
            Ok(receipt) => receipt,
            Err(err) => {
                let s = err.to_string();
                let lower = s.to_ascii_lowercase();
                warn!(%err, "Telegram to WeChat submission failed or unconfirmed");
                if is_definite_wechat_send_rejection(&err) {
                    definite_rejection = Some(s.clone());
                }
                if s.contains("(-13)")
                    || s.contains("(-100)")
                    || s.contains("未登录")
                    || s.contains("已离线")
                    || s.contains("重新登录")
                    || lower.contains("session")
                    || lower.contains("token")
                {
                    let b_loss = Arc::clone(self);
                    let w_loss = wxid.clone();
                    let r_loss = s;
                    tokio::spawn(async move {
                        b_loss.handle_wechat_session_loss(&w_loss, &r_loss).await;
                    });
                }
                wechat_pad::SendReceipt::default()
            }
        };
        let confirmed = receipt.new_msg_id.parse::<u64>().is_ok_and(|id| id > 0);
        crate::notify::wechat_delivery(confirmed);
        self.journal_telegram_with_failure(
            &binding,
            msg.message_id,
            &wxid,
            part,
            kind,
            msg.text.as_deref().unwrap_or_default(),
            attachment,
            &receipt,
            definite_rejection.is_some(),
        )
        .await;
        if !confirmed && definite_rejection.is_some() {
            let _ = self.store.complete_send(&send_journal_key, "failed").await;
        }
        drop(_echo_guard);
        if confirmed && did_mention {
            let _ = self
                .tg
                .set_message_reaction(msg.chat.id, msg.message_id, "👌")
                .await;
        }
        if !confirmed {
            let en = self.is_en().await;
            let err_text = if let Some(reason) = definite_rejection {
                if en {
                    format!("❌ Send failed: {}", escape_html(&reason))
                } else {
                    format!("❌ 发送失败：{}", escape_html(&reason))
                }
            } else if kind == "location" {
                if en {
                    "Location delivery unconfirmed. Please check WeChat before retrying.".into()
                } else {
                    "位置发送结果未确认，请先在微信中核对，避免重复发送。".into()
                }
            } else if en {
                "WeChat send receipt not received. Please check WeChat before retrying.".into()
            } else {
                "未拿到微信发送回执，请先在微信核对，避免重复发送。".into()
            };
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    &err_text,
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        reply_to_message_id: Some(msg.message_id),
                        ..Default::default()
                    },
                )
                .await;
        }
        if part == "media" {
            self.relay_caption(&msg, &binding, &wxid).await;
        }
    }

    pub async fn handle_callback_query(self: &Arc<Self>, cb: TgCallbackQuery) {
        let data = cb.data.as_deref().unwrap_or("");
        let owner_id = self.owner_id();
        let unbound_private_onboarding = owner_id <= 0
            && data.starts_with("ob:")
            && cb
                .message
                .as_ref()
                .is_some_and(|m| m.chat.kind == "private" && m.chat.id == cb.from.id);
        if !unbound_private_onboarding && (owner_id <= 0 || cb.from.id != owner_id) {
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("无权限"), true)
                .await;
            return;
        }
        {
            let mut inter = self.interactions.lock().await;
            inter.owner_is_premium = Some(cb.from.is_premium.unwrap_or(false));
            inter.prune_callbacks();
        }
        if let Some(key) = data.strip_prefix("num-") {
            self.handle_tg_auth_numpad(&cb, key).await;
            return;
        }
        if let Some(op) = data.strip_prefix("mom:") {
            Box::pin(self.moment_action(&cb, op)).await;
            return;
        }
        let msg = cb.message.as_ref();
        if data == "gm:cancel" {
            if let Some(m) = msg {
                let mut inter = self.interactions.lock().await;
                inter.command_prompts.remove(&(m.chat.id, m.message_thread_id));
                inter.clear_pending_prompt(&(m.chat.id, m.message_thread_id));
                drop(inter);
                let is_bound = m.chat.id < 0
                    && self
                        .store
                        .get_binding_by_tg(m.chat.id, m.message_thread_id)
                        .await
                        .ok()
                        .flatten()
                        .is_some();
                if is_bound {
                    let card_ref = m.card_ref(Some(cb.from.id));
                    self.show_group_panel_card_ref(
                        m.chat.id,
                        m.message_thread_id,
                        Some(&card_ref),
                        None,
                    )
                    .await;
                } else {
                    let _ = self.tg.dismiss_rich_card(m, Some(cb.from.id), None).await;
                }
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("已取消"), false)
                .await;
            return;
        }
        if data == "ga:c" {
            if let Some(m) = msg {
                let _ = self
                    .tg
                    .edit_message_text(m.chat.id, m.message_id, "<i>已取消操作。</i>", &SendOptions::default())
                    .await;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("已取消"), false)
                .await;
            return;
        }
        if matches!(
            data.split(':').next(),
            Some(
                "ga" | "rpc"
                    | "rpx"
                    | "wof"
                    | "wofc"
                    | "atm"
                    | "atp"
                    | "ata"
                    | "atg"
                    | "atd"
                    | "atr"
                    | "us"
                    | "of"
                    | "ro"
            )
        ) || matches!(data, "message" | "forward")
            || (data.starts_with("gm:") && data.matches(':').count() == 1)
        {
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some("旧卡片已失效，请重新打开相应菜单。涉及转账、红包请先在微信确认状态。"),
                    true,
                )
                .await;
            return;
        }
        if let Some(tok) = data.strip_prefix("chrna:") {
            let action = self.interactions.lock().await.callbacks.get(tok).cloned();
            if let Some(PendingCallbackAction::RecordAttachment { att, conversation }) = action {
                let Some(m) = msg else {
                    return;
                };
                let bound_ok = self
                    .store
                    .get_binding_by_tg(m.chat.id, m.message_thread_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|b| b.enabled && b.wxid == conversation);
                if !bound_ok {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("当前绑定已更改。"), true)
                        .await;
                    return;
                }
                let service = self.clone();
                let cb_owned = cb.clone();
                tokio::spawn(async move {
                    if let Err(err) = service.download_record_item(&cb_owned, &att).await {
                        let _ = service
                            .tg
                            .answer_callback_query(
                                &cb_owned.id,
                                Some(&format!("附件下载失败：{}", clip_utf8(&err.to_string(), 140))),
                                true,
                            )
                            .await;
                    }
                });
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("附件记录已过期，请在微信查看。"), true)
                .await;
            return;
        }
        if let Some(tok) = data.strip_prefix("chrn:") {
            let action = if let Some(rest) = tok.strip_prefix("row:")
                && let Some((row_s, idx_s)) = rest.split_once(':')
                && let (Ok(row_id), Ok(idx)) = (row_s.parse::<i64>(), idx_s.parse::<usize>())
                && let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
                && let Some(raw_xml) = bridge_webui::extract_source_xml(row.source.as_deref())
                && let Some(app) = bridge_core::parse_app_msg(&raw_xml)
            {
                let top = bridge_core::parse_chat_record_top_level(&app.record_item);
                top.nested_records
                    .get(idx)
                    .map(|nr| PendingCallbackAction::NestedRecord {
                        title: nr.title.clone(),
                        raw_xml: nr.raw_xml.clone(),
                        conversation: row.wxid,
                    })
            } else {
                self.interactions.lock().await.callbacks.get(tok).cloned()
            };
            if let Some(PendingCallbackAction::NestedRecord {
                title,
                raw_xml,
                conversation,
            }) = action
            {
                let Some(m) = msg else {
                    return;
                };
                if !conversation.is_empty() {
                    let bound_ok = self
                        .store
                        .get_binding_by_tg(m.chat.id, m.message_thread_id)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|b| b.enabled && b.wxid == conversation);
                    if !bound_ok {
                        let _ = self
                            .tg
                            .answer_callback_query(&cb.id, Some("当前绑定已更改。"), true)
                            .await;
                        return;
                    }
                }
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                let parsed = bridge_core::parse_chat_record_top_level(&raw_xml);
                let build_chrn_kb = |embedded: &std::collections::HashSet<String>| {
                    let parsed_ref = &parsed;
                    let conv = conversation.clone();
                    let interactions = &self.interactions;
                    let embedded = embedded.clone();
                    async move {
                        let mut rows: Vec<Vec<InlineButton>> = Vec::new();
                        let remaining: Vec<_> = parsed_ref
                            .attachments
                            .iter()
                            .filter(|a| !embedded.contains(&a.id))
                            .take(20)
                            .collect();
                        if !remaining.is_empty() {
                            let mut totals: HashMap<&str, usize> = HashMap::new();
                            for att in &remaining {
                                *totals.entry(att.kind.as_str()).or_insert(0) += 1;
                            }
                            let mut seen: HashMap<&str, usize> = HashMap::new();
                            let mut inter = interactions.lock().await;
                            for att in remaining {
                                let seq = {
                                    let c = seen.entry(att.kind.as_str()).or_insert(0);
                                    *c += 1;
                                    *c
                                };
                                let many = totals.get(att.kind.as_str()).copied().unwrap_or(0) > 1;
                                let label = match att.kind.as_str() {
                                    "image" => if many { format!("📥 下载图片 {seq}") } else { "📥 下载图片".into() },
                                    "emoji" => if many { format!("📥 下载表情 {seq}") } else { "📥 下载表情".into() },
                                    "video" => if many { format!("📥 下载视频 {seq}") } else { "📥 下载视频".into() },
                                    _ => {
                                        let short: String = att.file_name.trim().chars().take(24).collect();
                                        if !short.is_empty() {
                                            format!("📥 下载文件 {short}")
                                        } else if many {
                                            format!("📥 下载文件 {seq}")
                                        } else {
                                            "📥 下载文件".into()
                                        }
                                    }
                                };
                                let atok = inter.register_callback(PendingCallbackAction::RecordAttachment {
                                    att: att.clone(),
                                    conversation: conv.clone(),
                                });
                                rows.push(vec![
                                    InlineButton::callback(label, format!("chrna:{atok}"))
                                        .with_style("primary"),
                                ]);
                            }
                        }
                        if !parsed_ref.nested_records.is_empty() {
                            let mut inter = interactions.lock().await;
                            for nr in parsed_ref.nested_records.iter().take(6) {
                                let ntok = inter.register_callback(PendingCallbackAction::NestedRecord {
                                    title: nr.title.clone(),
                                    raw_xml: nr.raw_xml.clone(),
                                    conversation: conv.clone(),
                                });
                                let short: String = nr.title.chars().take(22).collect();
                                rows.push(vec![
                                    InlineButton::callback(
                                        format!("{}展开聊天记录 · {short}", telegram::bot_ui_prefix("📂 ")),
                                        format!("chrn:{ntok}"),
                                    )
                                    .with_style("primary"),
                                ]);
                            }
                        }
                        (!rows.is_empty()).then_some(InlineKeyboardMarkup { rows })
                    }
                };
                let compat = self.compatible_display(m.chat.id).await;
                let display_tpl = self
                    .template("MESSAGE_DISPLAY", "#[identity]#[br]#[body]")
                    .await;
                let display_opt = (!display_tpl.trim().is_empty()).then_some(display_tpl.as_str());
                let emoji_enabled_cfg = bridge_webui::v6_setting(
                    self.store.as_ref(),
                    "WECHAT_CUSTOM_EMOJI_ENABLED",
                )
                .await
                .ok()
                .flatten()
                .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no"))
                .unwrap_or(true);
                let use_custom_emoji = self
                    .effective_custom_emoji_for_chat(m.chat.id, !compat && emoji_enabled_cfg)
                    .await;
                let fallback_links = self.resolve_emoji_fallback_links().await;
                let use_rich = self.cfg.rich_messages_enabled
                    && !compat
                    && !self.tg.is_rich_rejected(m.chat.id)
                    && parsed.entries.len() <= 150
                    && bridge_core::try_render_record_rich_html_with_display(
                        &parsed,
                        &std::collections::HashSet::new(),
                        None,
                        display_opt,
                    )
                    .is_some();
                let mut embedded_ids = std::collections::HashSet::new();
                let mut rich_attachments: Vec<RichMediaAttachment> = Vec::new();
                if use_rich
                    && let Some(wxid) = self.active_wxid().await
                {
                    let mut total_bytes = 0usize;
                    for att in parsed
                        .attachments
                        .iter()
                        .filter(|a| a.kind == "image" || a.kind == "emoji")
                        .take(12)
                    {
                        if rich_attachments.len() >= 6 || total_bytes >= 12 * 1024 * 1024 {
                            break;
                        }
                        let raw_opt = if att.kind == "emoji" {
                            let cdn_res = if !att.cdn_url.is_empty()
                                && !att.cdn_key.is_empty()
                                && !att.cdn_url.starts_with("http://")
                                && !att.cdn_url.starts_with("https://")
                            {
                                self.wx
                                    .cdn_download_record_image(
                                        &wxid,
                                        &att.cdn_key,
                                        &att.cdn_url,
                                        &att.data_id,
                                        att.data_len,
                                        &att.full_md5,
                                    )
                                    .await
                                    .ok()
                                    .filter(|b| {
                                        !b.is_empty()
                                            && b.len() <= 5 * 1024 * 1024
                                            && wechat_pad::aes128::has_plain_image_magic(b)
                                    })
                            } else {
                                None
                            };
                            match cdn_res {
                                Some(b) => Some(b),
                                None => self
                                    .wx
                                    .download_emoji_candidates(
                                        &wxid,
                                        &att.full_md5,
                                        &att.cdn_url,
                                        &att.encrypt_url,
                                        &att.cdn_key,
                                        &att.tp_url,
                                        &att.auth_key,
                                        &att.extern_url,
                                        &att.thumb_url,
                                    )
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty() && b.len() <= 5 * 1024 * 1024),
                            }
                        } else {
                            self.wx
                                .cdn_download_record_image(
                                    &wxid,
                                    &att.cdn_key,
                                    &att.cdn_url,
                                    &att.data_id,
                                    att.data_len,
                                    &att.full_md5,
                                )
                                .await
                                .ok()
                                .filter(|b| !b.is_empty() && b.len() <= 5 * 1024 * 1024)
                        };
                        let jpeg_res = raw_opt.as_deref().and_then(|raw_img| {
                            if att.kind == "emoji" {
                                bridge_media::prepare_record_preview_jpeg_bounded(raw_img, 512).ok()
                            } else {
                                prepare_record_preview_jpeg(raw_img).ok()
                            }
                        });
                        if let Some(jpeg) = jpeg_res
                            && jpeg.len() <= 3 * 1024 * 1024
                            && total_bytes + jpeg.len() <= 12 * 1024 * 1024
                        {
                            total_bytes += jpeg.len();
                            embedded_ids.insert(att.id.clone());
                            rich_attachments.push(RichMediaAttachment {
                                id: att.id.clone(),
                                file_name: format!("img_{}.jpg", att.id),
                                bytes: jpeg,
                            });
                        }
                    }
                }
                let mut sent_rich = false;
                if use_rich
                    && let Some(rich_raw) = bridge_core::try_render_record_rich_html_with_display(
                        &parsed,
                        &embedded_ids,
                        None,
                        display_opt,
                    )
                    .filter(|h| h.len() <= 32_000)
                {
                    let rich_html = bridge_core::render_wechat_emoji_html_with_fallback(
                        &rich_raw,
                        use_custom_emoji,
                        fallback_links,
                        None,
                    );
                    if bridge_core::visible_utf16_len(&rich_html) <= 32_768 {
                        let rich_kb = build_chrn_kb(&embedded_ids).await;
                        let rich_opts = SendOptions {
                            topic_id: m.message_thread_id,
                            reply_to_message_id: Some(m.message_id),
                            reply_markup: rich_kb,
                            raw_wechat_content: true,
                            ..Default::default()
                        };
                        match self
                            .tg
                            .send_rich_message(m.chat.id, &rich_html, &rich_attachments, &rich_opts)
                            .await
                        {
                            Ok(_) => sent_rich = true,
                            Err(ref err) if telegram::is_rich_rejected_err(err) => {
                                self.tg.reject_rich(m.chat.id);
                            }
                            Err(TelegramError::Api { code: 400, .. })
                                if rich_html.contains("<tg-time") =>
                            {
                                let no_time = bridge_core::strip_tg_time_tags(&rich_html);
                                if self
                                    .tg
                                    .send_rich_message(
                                        m.chat.id,
                                        &no_time,
                                        &rich_attachments,
                                        &rich_opts,
                                    )
                                    .await
                                    .is_ok()
                                {
                                    sent_rich = true;
                                }
                            }
                            Err(_) => {}
                        }
                    }
                }
                if !sent_rich {
                    let kb = build_chrn_kb(&std::collections::HashSet::new()).await;
                    let raw_compat = format!(
                        "<b>{}{}</b>\n\n{}",
                        telegram::bot_ui_prefix("📂 "),
                        escape_html(&title),
                        bridge_core::render_record_compat_html_with_display(&parsed, display_opt)
                    );
                    let rendered = bridge_core::render_wechat_emoji_html_with_fallback(
                        &raw_compat,
                        use_custom_emoji,
                        fallback_links,
                        None,
                    );
                    let parts = bridge_core::split_telegram_html(&rendered, 4096);
                    let last_idx = parts.len().saturating_sub(1);
                    for (i, part) in parts.into_iter().enumerate() {
                        let part_opts = SendOptions {
                            topic_id: m.message_thread_id,
                            reply_to_message_id: Some(m.message_id),
                            reply_markup: if i == last_idx { kb.clone() } else { None },
                            raw_wechat_content: true,
                            ..Default::default()
                        };
                        match self.tg.send_message(m.chat.id, &part, &part_opts).await {
                            Ok(sent_m) => {
                                if self.tg.observe_custom_emoji_result(m.chat.id, &part, &sent_m) {
                                    let cache_json = self.tg.export_custom_emoji_cache().to_string();
                                    let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                                    let fb = bridge_core::render_wechat_emoji_fallback_html(
                                        &part,
                                        fallback_links,
                                    );
                                    let safe_fb = if bridge_core::visible_utf16_len(&fb) > 4096 {
                                        bridge_core::strip_telegram_custom_emoji(&part)
                                    } else {
                                        fb
                                    };
                                    let _ = self
                                        .tg
                                        .edit_message_text(m.chat.id, sent_m.message_id, &safe_fb, &part_opts)
                                        .await;
                                }
                            }
                            Err(ref err)
                                if telegram::is_custom_emoji_rejected_err(err)
                                    && part.contains("<tg-emoji") =>
                            {
                                self.tg.mark_custom_emoji_rejected(m.chat.id);
                                let cache_json = self.tg.export_custom_emoji_cache().to_string();
                                let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                                let fb = bridge_core::render_wechat_emoji_fallback_html(
                                    &part,
                                    fallback_links,
                                );
                                let safe_fb = if bridge_core::visible_utf16_len(&fb) > 4096 {
                                    bridge_core::strip_telegram_custom_emoji(&part)
                                } else {
                                    fb
                                };
                                match self.tg.send_message(m.chat.id, &safe_fb, &part_opts).await {
                                    Ok(_) => {}
                                    Err(TelegramError::Api { code: 400, .. })
                                        if safe_fb.contains("<tg-time") =>
                                    {
                                        let no_time = bridge_core::strip_tg_time_tags(&safe_fb);
                                        let _ = self
                                            .tg
                                            .send_message(m.chat.id, &no_time, &part_opts)
                                            .await;
                                    }
                                    Err(_) => {}
                                }
                            }
                            Err(TelegramError::Api { code: 400, .. })
                                if part.contains("<tg-time") =>
                            {
                                let no_time = bridge_core::strip_tg_time_tags(&part);
                                let _ = self.tg.send_message(m.chat.id, &no_time, &part_opts).await;
                            }
                            Err(_) => {}
                        }
                    }
                }
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("嵌套聊天记录已过期，请在微信查看。"), true)
                .await;
            return;
        }
        if let Some(tok) = data.strip_prefix("wfd:") {
            let action = if let Some(row_str) = tok.strip_prefix("row:")
                && let Ok(row_id) = row_str.parse::<i64>()
                && let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
            {
                let src_val = row
                    .source
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
                let raw_xml = bridge_webui::extract_source_xml(row.source.as_deref())
                    .unwrap_or_default();
                let parsed = bridge_core::parse_app_msg(&raw_xml).unwrap_or_default();
                let raw_msg_id = src_val
                    .as_ref()
                    .and_then(|v| v.get("MsgId"))
                    .and_then(|v| v.as_str().and_then(|s| s.parse::<i64>().ok()).or_else(|| v.as_i64()))
                    .unwrap_or(0);
                let new_msg_id = row
                    .remote_id
                    .clone()
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        src_val
                            .as_ref()
                            .and_then(|v| v.get("NewMsgId").and_then(|s| s.as_str()))
                            .map(str::to_string)
                    })
                    .unwrap_or_default();
                let title = if !parsed.title.trim().is_empty() {
                    parsed.title.trim().to_string()
                } else if !row.body.trim().is_empty() {
                    row.body.trim().to_string()
                } else {
                    "未命名文件".to_string()
                };
                let is_room = row.wxid.ends_with("@chatroom") || row.wxid.ends_with("@im.chatroom");
                let prefix_html = if is_room
                    && let Some(sn) = row.sender_name.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    format!("<a href=\"https://wx.invalid\">{}</a>", escape_html(sn))
                } else {
                    String::new()
                };
                Some(PendingCallbackAction::FileDownload {
                    conversation: row.wxid,
                    raw_msg_id,
                    new_msg_id,
                    title,
                    attach_id: parsed.attach_id,
                    total_len: parsed.total_len,
                    aes_key: parsed.aes_key,
                    cdn_url: parsed.cdn_attach_url,
                    tp_url: parsed.tp_url,
                    tp_auth_key: parsed.tp_auth_key,
                    xml: raw_xml,
                    prefix_html,
                })
            } else {
                self.interactions.lock().await.callbacks.get(tok).cloned()
            };
            if let Some(PendingCallbackAction::FileDownload {
                conversation,
                raw_msg_id,
                new_msg_id,
                title,
                attach_id,
                total_len,
                aes_key,
                cdn_url,
                tp_url,
                tp_auth_key,
                xml,
                prefix_html,
            }) = action
            {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("微信未登录"), true)
                        .await;
                    return;
                };
                let Some(m) = cb.message.clone() else {
                    return;
                };
                let bound_ok = self
                    .store
                    .get_binding_by_tg(m.chat.id, m.message_thread_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|b| b.wxid == conversation);
                if !bound_ok {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("当前绑定已更改。"), true)
                        .await;
                    return;
                }
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("正在下载文件…"), false)
                    .await;
                let busy_kb = InlineKeyboardMarkup::single_row(vec![
                    InlineButton::callback("⏳ 正在下载…", "noop"),
                ]);
                let _ = self
                    .tg
                    .edit_message_reply_markup(m.chat.id, m.message_id, Some(&busy_kb))
                    .await;
                let service = self.clone();
                let tok_owned = tok.to_string();
                tokio::spawn(async move {
                    let file_name = if title.trim().is_empty() {
                        format!("{new_msg_id}.bin")
                    } else {
                        title.clone()
                    };
                    let size_str = format_byte_size(total_len);
                    let render_card_status = |status_html: &str| -> String {
                        if prefix_html.is_empty() {
                            format!(
                                "{}<b>{}</b>\n大小：<code>{}</code>\n\n{}",
                                telegram::bot_ui_prefix("📄 "),
                                escape_html(&file_name),
                                escape_html(&size_str),
                                status_html
                            )
                        } else {
                            format!(
                                "{prefix_html}\n{}<b>{}</b>\n大小：<code>{}</code>\n\n{}",
                                telegram::bot_ui_prefix("📄 "),
                                escape_html(&file_name),
                                escape_html(&size_str),
                                status_html
                            )
                        }
                    };
                    let cap = (!prefix_html.is_empty()).then_some(prefix_html.as_str());
                    let send_opts = SendOptions {
                        topic_id: m.message_thread_id,
                        reply_to_message_id: Some(m.message_id),
                        raw_wechat_content: true,
                        ..Default::default()
                    };
                    let mut fail_reason = String::new();
                    let delivered_mid: Option<i64> = if total_len > BOT_API_UPLOAD_SAFE_BYTES as u64 {
                        if let Some(bot_mtp) = &service.bot_mtproto
                            && total_len <= 2 * 1024 * 1024 * 1024
                            && let Ok(path) = spool_path(&uuid::Uuid::new_v4().to_string())
                        {
                            let _ = tokio::fs::create_dir_all(path.parent().unwrap()).await;
                            // Background progress bar poller while streaming large files to disk (`v6` parity).
                            let prog_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                            let prog_flag = std::sync::Arc::clone(&prog_done);
                            let prog_svc = service.clone();
                            let prog_path = path.clone();
                            let prog_chat = m.chat.id;
                            let prog_mid = m.message_id;
                            let prog_name = file_name.clone();
                            let prog_size_str = size_str.clone();
                            let prog_prefix = prefix_html.clone();
                            let prog_handle = tokio::spawn(async move {
                                let mut last_pct: usize = 0;
                                while !prog_flag.load(std::sync::atomic::Ordering::Relaxed) {
                                    tokio::time::sleep(Duration::from_secs(2)).await;
                                    if prog_flag.load(std::sync::atomic::Ordering::Relaxed) {
                                        break;
                                    }
                                    let raw_tmp = prog_path.with_extension("tp.enc");
                                    let written = tokio::fs::metadata(&prog_path)
                                        .await
                                        .map(|md| md.len())
                                        .unwrap_or(0)
                                        .max(
                                            tokio::fs::metadata(&raw_tmp)
                                                .await
                                                .map(|md| md.len())
                                                .unwrap_or(0),
                                        );
                                    if total_len > 0 && written > 0 {
                                        let pct = ((written * 100) / total_len).min(99) as usize;
                                        if pct >= last_pct + 10 {
                                            last_pct = pct;
                                            let filled = (pct / 10).min(10);
                                            let bar = format!(
                                                "{}{}",
                                                "█".repeat(filled),
                                                "░".repeat(10 - filled)
                                            );
                                            let mb_done = written as f64 / (1024.0 * 1024.0);
                                            let mb_all = total_len as f64 / (1024.0 * 1024.0);
                                            let status_line = format!(
                                                "⏳ 下载中 <code>[{bar}] {pct}% ({mb_done:.1} / {mb_all:.1} MB)</code>"
                                            );
                                            let body = if prog_prefix.is_empty() {
                                                format!(
                                                    "{}<b>{}</b>\n大小：<code>{}</code>\n\n{status_line}",
                                                    telegram::bot_ui_prefix("📄 "),
                                                    escape_html(&prog_name),
                                                    escape_html(&prog_size_str),
                                                )
                                            } else {
                                                format!(
                                                    "{prog_prefix}\n{}<b>{}</b>\n大小：<code>{}</code>\n\n{status_line}",
                                                    telegram::bot_ui_prefix("📄 "),
                                                    escape_html(&prog_name),
                                                    escape_html(&prog_size_str),
                                                )
                                            };
                                            let kb = InlineKeyboardMarkup::single_row(vec![
                                                InlineButton::callback(
                                                    format!("⏳ 下载中 {pct}%"),
                                                    "noop",
                                                ),
                                            ]);
                                            let _ = prog_svc
                                                .tg
                                                .edit_message_text(
                                                    prog_chat,
                                                    prog_mid,
                                                    &body,
                                                    &SendOptions {
                                                        reply_markup: Some(kb),
                                                        raw_wechat_content: true,
                                                        ..Default::default()
                                                    },
                                                )
                                                .await;
                                        }
                                    }
                                }
                            });
                            let mut streamed = false;
                            if !tp_url.is_empty() && !tp_auth_key.is_empty() {
                                match service
                                    .wx
                                    .download_tp_media_to_file(
                                        &tp_url,
                                        &tp_auth_key,
                                        &aes_key,
                                        false,
                                        &path,
                                    )
                                    .await
                                {
                                    Ok(n) if n > 0 => streamed = true,
                                    Err(e) => fail_reason = e.to_string(),
                                    _ => {}
                                }
                            }
                            if !streamed && !xml.trim().is_empty() {
                                match service
                                    .wx
                                    .download_file_message_to_file(
                                        &wxid,
                                        &conversation,
                                        raw_msg_id,
                                        &new_msg_id,
                                        &xml,
                                        &path,
                                    )
                                    .await
                                {
                                    Ok(n) if n > 0 => streamed = true,
                                    Err(e) => fail_reason = e.to_string(),
                                    _ => {}
                                }
                            }
                            if !streamed {
                                let _ = tokio::fs::remove_file(&path).await;
                                if let Ok(mut f) = tokio::fs::File::create_new(&path).await {
                                    let parsed_app = bridge_core::parse_app_msg(&xml);
                                    let app_id = parsed_app
                                        .as_ref()
                                        .map(|a| a.app_id.as_str())
                                        .unwrap_or("");
                                    let effective_msg_id = if new_msg_id.is_empty() || new_msg_id == "0" {
                                        parsed_app
                                            .as_ref()
                                            .map(|a| a.overwrite_new_msg_id.as_str())
                                            .unwrap_or("")
                                    } else {
                                        new_msg_id.as_str()
                                    };
                                    match service
                                        .wx
                                        .stream_attachment_with_appid(
                                            &wxid,
                                            app_id,
                                            &conversation,
                                            effective_msg_id,
                                            &attach_id,
                                            total_len,
                                            &mut f,
                                        )
                                        .await
                                    {
                                        Ok(_) => streamed = true,
                                        Err(e) => fail_reason = e.to_string(),
                                    }
                                }
                            }
                            prog_done.store(true, std::sync::atomic::Ordering::Relaxed);
                            let _ = prog_handle.await;
                            let sent_id = if streamed
                                && let Ok(f) = tokio::fs::File::open(&path).await
                                && let Ok(meta) = f.metadata().await
                                && meta.len() > 0
                            {
                                let uploading_kb = InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback("⏳ 正在上传到 Telegram…", "noop"),
                                ]);
                                let uploading_text = render_card_status("⏳ 正在上传到 Telegram…");
                                let _ = service
                                    .tg
                                    .edit_message_text(
                                        m.chat.id,
                                        m.message_id,
                                        &uploading_text,
                                        &SendOptions {
                                            reply_markup: Some(uploading_kb),
                                            raw_wechat_content: true,
                                            ..Default::default()
                                        },
                                    )
                                    .await;
                                match bot_mtp
                                    .send_large_stream(
                                        m.chat.id,
                                        m.message_thread_id.map(|v| v as i32),
                                        Some(m.message_id as i32),
                                        &file_name,
                                        f,
                                        meta.len() as usize,
                                        cap,
                                        false,
                                    )
                                    .await
                                {
                                    Ok(id) => Some(i64::from(id)),
                                    Err(e) => {
                                        fail_reason = e.to_string();
                                        None
                                    }
                                }
                            } else {
                                None
                            };
                            let _ = tokio::fs::remove_file(&path).await;
                            sent_id
                        } else {
                            fail_reason = if total_len > 2 * 1024 * 1024 * 1024 {
                                "文件超过 2 GiB 上限".into()
                            } else {
                                "超过 45 MiB 需启用 Bot MTProto 才能上传".into()
                            };
                            None
                        }
                    } else {
                        let mut downloaded: Result<Vec<u8>> = Err(anyhow::anyhow!("not downloaded"));
                        if !tp_url.is_empty() && !tp_auth_key.is_empty() {
                            downloaded = service
                                .wx
                                .download_tp_media(&tp_url, &tp_auth_key, &aes_key, false)
                                .await;
                        }
                        if downloaded.is_err() {
                            downloaded = service
                                .wx
                                .download_file_v6(
                                    &wxid,
                                    &conversation,
                                    raw_msg_id,
                                    &new_msg_id,
                                    &xml,
                                    &attach_id,
                                    total_len,
                                )
                                .await;
                        }
                        if downloaded.is_err() && !aes_key.is_empty() && !cdn_url.is_empty() {
                            downloaded = service
                                .wx
                                .cdn_download_media(&wxid, 8, &aes_key, &cdn_url, total_len, "")
                                .await;
                        }
                        if downloaded.is_err() && !aes_key.is_empty() && !cdn_url.is_empty() {
                            downloaded = service
                                .wx
                                .cdn_download_media(&wxid, 5, &aes_key, &cdn_url, total_len, "")
                                .await;
                        }
                        match downloaded {
                            Ok(bytes) if !bytes.is_empty() => {
                                if let Ok(Some(row)) = service
                                    .store
                                    .get_inbox_by_remote(&conversation, &new_msg_id)
                                    .await
                                {
                                    service.attach_media_to_inbox(Some(row.id), &bytes).await;
                                }
                                let uploading_kb = InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback("⏳ 正在上传到 Telegram…", "noop"),
                                ]);
                                let _ = service
                                    .tg
                                    .edit_message_reply_markup(
                                        m.chat.id,
                                        m.message_id,
                                        Some(&uploading_kb),
                                    )
                                    .await;
                                // Route >45 MiB files through Bot MTProto even when XML `totallen == 0` (`v6` parity).
                                if bytes.len() > BOT_API_UPLOAD_SAFE_BYTES {
                                    if let Some(bot_mtp) = &service.bot_mtproto {
                                        match bot_mtp
                                            .send_large_file(
                                                m.chat.id,
                                                m.message_thread_id.map(|v| v as i32),
                                                Some(m.message_id as i32),
                                                &file_name,
                                                bytes,
                                                cap,
                                                false,
                                            )
                                            .await
                                        {
                                            Ok(id) => Some(i64::from(id)),
                                            Err(e) => {
                                                fail_reason = e.to_string();
                                                None
                                            }
                                        }
                                    } else {
                                        fail_reason = "超过 45 MiB 需启用 Bot MTProto 才能上传".into();
                                        None
                                    }
                                } else {
                                    match service
                                        .tg
                                        .send_document(m.chat.id, &file_name, bytes, cap, &send_opts)
                                        .await
                                    {
                                        Ok(sent_m) => Some(sent_m.message_id),
                                        Err(e) => {
                                            fail_reason = e.to_string();
                                            None
                                        }
                                    }
                                }
                            }
                            Ok(_) => {
                                fail_reason = "下载内容为空".into();
                                None
                            }
                            Err(e) => {
                                fail_reason = e.to_string();
                                None
                            }
                        }
                    };
                    if let Some(new_mid) = delivered_mid {
                        if let Ok(Some(mut orig_link)) =
                            service.store.find_link_by_tg(m.chat.id, m.message_id).await
                        {
                            orig_link.tg_message_id = new_mid;
                            let _ = service.store.save_message_link(&orig_link).await;
                        }
                        if !tok_owned.starts_with("row:") {
                            service.interactions.lock().await.callbacks.remove(&tok_owned);
                        }
                        if service.tg.delete_message(m.chat.id, m.message_id).await.is_err() {
                            let empty_kb = InlineKeyboardMarkup { rows: Vec::new() };
                            let _ = service
                                .tg
                                .edit_message_reply_markup(m.chat.id, m.message_id, Some(&empty_kb))
                                .await;
                        }
                    } else {
                        let retry_kb = InlineKeyboardMarkup::single_row(vec![
                            InlineButton::callback("🔄 重试下载", format!("wfd:{tok_owned}"))
                                .with_style("primary"),
                        ]);
                        let size_str = format_byte_size(total_len);
                        let err_line = if fail_reason.trim().is_empty() {
                            "下载失败，请在微信客户端查看或稍后重试。".to_string()
                        } else {
                            format!(
                                "下载失败：{}",
                                escape_html(
                                    &fail_reason.trim().chars().take(120).collect::<String>()
                                )
                            )
                        };
                        let head = if prefix_html.is_empty() {
                            format!(
                                "{}<b>{}</b>\n大小：<code>{}</code>\n\n<i>{}</i>",
                                telegram::bot_ui_prefix("📄 "),
                                escape_html(&file_name),
                                escape_html(&size_str),
                                err_line
                            )
                        } else {
                            format!(
                                "{prefix_html}\n{}<b>{}</b>\n大小：<code>{}</code>\n\n<i>{}</i>",
                                telegram::bot_ui_prefix("📄 "),
                                escape_html(&file_name),
                                escape_html(&size_str),
                                err_line
                            )
                        };
                        let edit_opts = SendOptions {
                            reply_markup: Some(retry_kb.clone()),
                            raw_wechat_content: true,
                            ..Default::default()
                        };
                        if service
                            .tg
                            .edit_message_text(m.chat.id, m.message_id, &head, &edit_opts)
                            .await
                            .is_err()
                        {
                            let _ = service
                                .tg
                                .edit_message_reply_markup(m.chat.id, m.message_id, Some(&retry_kb))
                                .await;
                        }
                    }
                });
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("原文件下载记录已过期，请在微信查看。"), true)
                .await;
            return;
        }
        if let Some(wx_msg_id) = data.strip_prefix("wch:") {
            let resolved_row = {
                let _guard = self.group_create_lock.read().await;
                if let Some(m) = cb.message.as_ref()
                    && wx_msg_id.parse::<u64>().is_ok_and(|v| v > 0)
                    && let Ok(Some(binding)) = self
                        .store
                        .get_binding_by_tg(m.chat.id, m.message_thread_id)
                        .await
                {
                    self.store
                        .find_inbox_id(&binding.wxid, wx_msg_id)
                        .await
                        .ok()
                        .flatten()
                } else {
                    None
                }
            };
            let Some(row_id) = resolved_row else {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some("旧卡片找不到原记录，或当前绑定已变更。请打开原聊天查看。"),
                        true,
                    )
                    .await;
                return;
            };
            let service = self.clone();
            let retry_cb = format!("wch:{wx_msg_id}");
            tokio::spawn(async move {
                if let Err(err) = service.channel_download(&cb, row_id).await
                    && let Some(m) = cb.message
                {
                    service
                        .restore_channel_error_card(&m, row_id, &retry_cb, &err)
                        .await;
                }
            });
            return;
        }
        if matches!(
            data.split(':').next(),
            Some("chr" | "chrw" | "chrf" | "chrfw")
        ) {
            let _guard = self.group_create_lock.read().await;
            if self.legacy_media(&cb, data).await.is_err() {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some("旧卡片找不到原记录，或当前绑定已变更。请打开原聊天查看。"),
                        true,
                    )
                    .await;
            }
            return;
        }
        if let Some((row, n)) = data.strip_prefix("record:").and_then(|s| s.split_once(':'))
            && let (Ok(row), Ok(n)) = (row.parse::<i64>(), n.parse::<usize>())
        {
            let service = self.clone();
            tokio::spawn(async move {
                if service.record_attachment(&cb, row, n).await.is_err() {
                    let _ = service
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some("附件失效或超过传输限制，请在微信查看。"),
                            true,
                        )
                        .await;
                    if let Some(m) = cb.message {
                        let _ = service
                            .tg
                            .send_message(
                                m.chat.id,
                                "附件失效或超过传输限制，请在微信查看。",
                                &SendOptions {
                                    topic_id: m.message_thread_id,
                                    reply_to_message_id: Some(m.message_id),
                                    ..Default::default()
                                },
                            )
                            .await;
                    }
                }
            });
            return;
        }
        if let Some(id) = data
            .strip_prefix("channel:")
            .and_then(|s| s.parse::<i64>().ok())
        {
            let service = self.clone();
            let retry_cb = format!("channel:{id}");
            tokio::spawn(async move {
                if let Err(err) = service.channel_download(&cb, id).await
                    && let Some(m) = cb.message
                {
                    service
                        .restore_channel_error_card(&m, id, &retry_cb, &err)
                        .await;
                }
            });
            return;
        }

        // Media download failure retry (`wmr:row:<inbox_id>` or `wmr:<token>`)
        if let Some(tok) = data.strip_prefix("wmr:") {
            let mut row_id_opt = None;
            let mut sender_id_opt: Option<String> = None;
            let mut is_self_row = false;
            let action = if let Some(row_str) = tok.strip_prefix("row:")
                && let Ok(row_id) = row_str.parse::<i64>()
                && let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
            {
                row_id_opt = Some(row_id);
                sender_id_opt = row.sender_id.clone();
                is_self_row = row.direction == "outgoing";
                let src_val = row
                    .source
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
                let raw_xml = bridge_webui::extract_source_xml(row.source.as_deref())
                    .unwrap_or_default();
                let raw_msg_id = src_val
                    .as_ref()
                    .and_then(|v| v.get("MsgId"))
                    .and_then(|v| v.as_str().and_then(|s| s.parse::<i64>().ok()).or_else(|| v.as_i64()))
                    .unwrap_or(0);
                let kind = row.msg_type.clone().unwrap_or_default();
                let is_room = row.wxid.ends_with("@chatroom") || row.wxid.ends_with("@im.chatroom");
                let prefix_html = if is_room
                    && let Some(sn) = row.sender_name.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    format!("<a href=\"https://wx.invalid\">{}</a>", escape_html(sn))
                } else {
                    String::new()
                };
                Some(PendingCallbackAction::MediaRetry {
                    conversation: row.wxid,
                    kind,
                    raw_msg_id,
                    raw_xml,
                    prefix_html,
                })
            } else {
                self.interactions.lock().await.callbacks.get(tok).cloned()
            };
            if let Some(PendingCallbackAction::MediaRetry {
                conversation,
                kind,
                raw_msg_id,
                raw_xml,
                prefix_html,
            }) = action
            {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("微信未登录"), true)
                        .await;
                    return;
                };
                let Some(m) = cb.message.as_ref().cloned() else {
                    return;
                };
                let bound_ok = self
                    .store
                    .get_binding_by_tg(m.chat.id, m.message_thread_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|b| b.wxid == conversation);
                if !bound_ok {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("当前绑定已更改。"), true)
                        .await;
                    return;
                }
                let active_key = format!("{}:{}", m.chat.id, m.message_id);
                {
                    let mut inter = self.interactions.lock().await;
                    if !inter.wmr_active.insert(active_key.clone()) {
                        drop(inter);
                        let _ = self
                            .tg
                            .answer_callback_query(&cb.id, Some("正在重试下载中，请稍候…"), false)
                            .await;
                        return;
                    }
                }
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("正在重试下载…"), false)
                    .await;
                let busy_kb = InlineKeyboardMarkup::single_row(vec![
                    InlineButton::callback("⏳ 正在重试下载…", "noop"),
                ]);
                let _ = self
                    .tg
                    .edit_message_reply_markup(m.chat.id, m.message_id, Some(&busy_kb))
                    .await;
                let service = self.clone();
                let tok_owned = tok.to_string();
                let remaining_kb = remaining_markup_without_prefix(m.reply_markup.as_ref(), "wmr:");
                tokio::spawn(async move {
                    let chat_id = m.chat.id;
                    let msg_id = m.message_id;
                    let topic_id = m.message_thread_id;
                    let is_room =
                        conversation.ends_with("@chatroom") || conversation.ends_with("@im.chatroom");
                    let cap = (!prefix_html.is_empty()).then_some(prefix_html.as_str());
                    let send_opts = SendOptions {
                        topic_id,
                        reply_to_message_id: Some(msg_id),
                        raw_wechat_content: true,
                        ..Default::default()
                    };
                    let compression = service.runtime_cfg.read().await.compression;
                    let mut sent_mid: Option<i64> = None;
                    let mut downloaded_for_inbox: Option<Vec<u8>> = None;
                    match kind.as_str() {
                        "image" => {
                            let tp_hd = extract_xml_attr_simple(&raw_xml, "tphdurl").unwrap_or_default();
                            let tp_mid = extract_xml_attr_simple(&raw_xml, "tpurl").unwrap_or_default();
                            let tp_thumb = extract_xml_attr_simple(&raw_xml, "tpthumburl").unwrap_or_default();
                            let tp_thumb_aes = extract_xml_attr_simple(&raw_xml, "tpthumbaeskey").unwrap_or_default();
                            let tp_auth_key = extract_xml_attr_simple(&raw_xml, "tpauthkey").unwrap_or_default();
                            let aes_key = extract_xml_attr_simple(&raw_xml, "aeskey").unwrap_or_default();
                            let hd_url = extract_xml_attr_simple(&raw_xml, "cdnbigimgurl").unwrap_or_default();
                            let mid_url = extract_xml_attr_simple(&raw_xml, "cdnmidimgurl").unwrap_or_default();
                            let thumb_url = extract_xml_attr_simple(&raw_xml, "cdnthumburl").unwrap_or_default();
                            let length: u64 = extract_xml_attr_simple(&raw_xml, "length")
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0);
                            let hd_length: u64 = extract_xml_attr_simple(&raw_xml, "hdlength")
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0);
                            let mut bytes: Option<Vec<u8>> = None;
                            if !tp_auth_key.is_empty() {
                                let mut tp_cands: Vec<(&str, &str)> = Vec::new();
                                if !compression && !tp_hd.is_empty() {
                                    tp_cands.push((tp_hd.as_str(), aes_key.as_str()));
                                }
                                if !tp_mid.is_empty() {
                                    tp_cands.push((tp_mid.as_str(), aes_key.as_str()));
                                }
                                if compression && !tp_hd.is_empty() {
                                    tp_cands.push((tp_hd.as_str(), aes_key.as_str()));
                                }
                                if !tp_thumb.is_empty() {
                                    let k = if tp_thumb_aes.is_empty() {
                                        aes_key.as_str()
                                    } else {
                                        tp_thumb_aes.as_str()
                                    };
                                    tp_cands.push((tp_thumb.as_str(), k));
                                }
                                for (u, k) in tp_cands {
                                    if let Ok(b) = service
                                        .wx
                                        .download_tp_media(u, &tp_auth_key, k, false)
                                        .await
                                        && !b.is_empty()
                                    {
                                        bytes = Some(b);
                                        break;
                                    }
                                }
                            }
                            if bytes.is_none() && !aes_key.is_empty() {
                                let mut cdn_cands: Vec<&str> = Vec::new();
                                if !compression && !hd_url.is_empty() {
                                    cdn_cands.push(hd_url.as_str());
                                }
                                if !mid_url.is_empty() {
                                    cdn_cands.push(mid_url.as_str());
                                }
                                if compression && !hd_url.is_empty() {
                                    cdn_cands.push(hd_url.as_str());
                                }
                                if !thumb_url.is_empty() {
                                    cdn_cands.push(thumb_url.as_str());
                                }
                                for u in cdn_cands {
                                    if let Ok(b) = service.wx.cdn_download_image(&wxid, &aes_key, u).await
                                        && !b.is_empty()
                                    {
                                        bytes = Some(b);
                                        break;
                                    }
                                }
                            }
                            if bytes.is_none() {
                                let dl_to = if !is_room && !is_self_row {
                                    wxid.as_str()
                                } else {
                                    conversation.as_str()
                                };
                                let want_hd = !compression && hd_length > 0 && hd_length >= length;
                                let dl_len = if want_hd { hd_length } else { length };
                                let mut r = service.wx.download_image(&wxid, dl_to, raw_msg_id, dl_len).await;
                                if let Err(ref err) = r
                                    && err.to_string().contains("(-13)")
                                    && let Ok(reauth) = service.wx.twice_auto_auth(&wxid).await
                                    && reauth.code == 0
                                    && reauth.success
                                {
                                    r = service.wx.download_image(&wxid, dl_to, raw_msg_id, dl_len).await;
                                }
                                if r.is_err() && want_hd && length > 0 && length != dl_len {
                                    r = service.wx.download_image(&wxid, dl_to, raw_msg_id, length).await;
                                }
                                if r.is_err() && dl_to != conversation {
                                    r = service
                                        .wx
                                        .download_image(&wxid, &conversation, raw_msg_id, length)
                                        .await;
                                }
                                if r.is_err() && dl_to != wxid {
                                    r = service.wx.download_image(&wxid, &wxid, raw_msg_id, length).await;
                                }
                                bytes = r.ok().filter(|b| !b.is_empty());
                            }
                            if bytes.is_none() && !aes_key.is_empty() && !mid_url.is_empty() {
                                bytes = service
                                    .wx
                                    .cdn_download_media(&wxid, 2, &aes_key, &mid_url, length, "")
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty());
                            }
                            if let Some(b) = bytes {
                                downloaded_for_inbox = Some(b.clone());
                                if b.len() > BOT_API_UPLOAD_SAFE_BYTES
                                    && let Some(bot_mtp) = &service.bot_mtproto
                                {
                                    sent_mid = bot_mtp
                                        .send_large_file(
                                            chat_id,
                                            topic_id.map(|v| v as i32),
                                            Some(msg_id as i32),
                                            "retry.jpg",
                                            b,
                                            cap,
                                            false,
                                        )
                                        .await
                                        .ok()
                                        .map(i64::from);
                                } else if b.len() > 5 * 1024 * 1024 {
                                    sent_mid = service
                                        .tg
                                        .send_document(chat_id, "retry.jpg", b, cap, &send_opts)
                                        .await
                                        .ok()
                                        .map(|x| x.message_id);
                                } else {
                                    sent_mid = service
                                        .tg
                                        .send_photo(chat_id, "retry.jpg", b, cap, &send_opts)
                                        .await
                                        .ok()
                                        .map(|x| x.message_id);
                                }
                            }
                        }
                        "voice" => {
                            let buf_id = extract_xml_attr_simple(&raw_xml, "bufid").unwrap_or_default();
                            let vlen: u64 = extract_xml_attr_simple(&raw_xml, "length")
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0);
                            let dur_ms: u32 = extract_xml_attr_simple(&raw_xml, "voicelength")
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0);
                            let voice_from = sender_id_opt
                                .as_deref()
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .or_else(|| extract_xml_attr_simple(&raw_xml, "fromusername"))
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| conversation.clone());
                            let mut raw_voice = service
                                .wx
                                .download_voice(&wxid, &voice_from, raw_msg_id, &buf_id, vlen)
                                .await
                                .ok()
                                .filter(|b| !b.is_empty());
                            if raw_voice.is_none() && voice_from != conversation {
                                raw_voice = service
                                    .wx
                                    .download_voice(&wxid, &conversation, raw_msg_id, &buf_id, vlen)
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty());
                            }
                            if let Some(rv) = raw_voice
                                && let Ok(ogg) = service.media.wechat_voice_to_ogg(&rv).await
                                && !ogg.is_empty()
                            {
                                downloaded_for_inbox = Some(ogg.clone());
                                let voice_opts = SendOptions {
                                    topic_id,
                                    reply_to_message_id: Some(msg_id),
                                    raw_wechat_content: true,
                                    reply_markup: row_id_opt.map(|rid| {
                                        InlineKeyboardMarkup::single_row(vec![
                                            InlineButton::callback(
                                                "🎙 微信语音转文字",
                                                format!("wvt:{rid}"),
                                            )
                                            .with_style("primary"),
                                        ])
                                    }),
                                    ..Default::default()
                                };
                                sent_mid = service
                                    .tg
                                    .send_voice(
                                        chat_id,
                                        "voice.ogg",
                                        ogg,
                                        Some((dur_ms / 1000).max(1)),
                                        cap,
                                        &voice_opts,
                                    )
                                    .await
                                    .ok()
                                    .map(|x| x.message_id);
                            }
                        }
                        "video" => {
                            let tp_url = extract_xml_attr_simple(&raw_xml, "tpvideourl")
                                .filter(|s| !s.is_empty())
                                .or_else(|| extract_xml_attr_simple(&raw_xml, "tpurl"))
                                .unwrap_or_default();
                            let tp_auth_key = extract_xml_attr_simple(&raw_xml, "tpauthkey").unwrap_or_default();
                            let aes_key = extract_xml_attr_simple(&raw_xml, "aeskey").unwrap_or_default();
                            let cdn_url = extract_xml_attr_simple(&raw_xml, "cdnvideourl").unwrap_or_default();
                            let vlen: u64 = extract_xml_attr_simple(&raw_xml, "length")
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0);
                            let mut bytes = None;
                            if !tp_url.is_empty() && !tp_auth_key.is_empty() {
                                bytes = service
                                    .wx
                                    .download_tp_media(&tp_url, &tp_auth_key, &aes_key, false)
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty());
                            }
                            if bytes.is_none() {
                                let dl_to = if !is_room && !is_self_row {
                                    wxid.as_str()
                                } else {
                                    conversation.as_str()
                                };
                                bytes = service
                                    .wx
                                    .download_video(&wxid, dl_to, raw_msg_id, vlen)
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty());
                                if bytes.is_none() && dl_to != conversation {
                                    bytes = service
                                        .wx
                                        .download_video(&wxid, &conversation, raw_msg_id, vlen)
                                        .await
                                        .ok()
                                        .filter(|b| !b.is_empty());
                                }
                            }
                            if bytes.is_none() && !aes_key.is_empty() && !cdn_url.is_empty() {
                                bytes = service
                                    .wx
                                    .cdn_download_media(&wxid, 4, &aes_key, &cdn_url, vlen, "")
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty());
                            }
                            if let Some(b) = bytes {
                                downloaded_for_inbox = Some(b.clone());
                                let xml_w = extract_xml_attr_simple(&raw_xml, "cdnthumbwidth")
                                    .and_then(|s| s.parse::<u32>().ok())
                                    .filter(|&v| v > 0);
                                let xml_h = extract_xml_attr_simple(&raw_xml, "cdnthumbheight")
                                    .and_then(|s| s.parse::<u32>().ok())
                                    .filter(|&v| v > 0);
                                let xml_dur = extract_xml_attr_simple(&raw_xml, "playlength")
                                    .and_then(|s| s.parse::<u32>().ok())
                                    .filter(|&v| v > 0);
                                let (pw, ph, pd) = match service.media.probe_video_info(&b).await {
                                    Some((w, h, d)) => (xml_w.or(Some(w)), xml_h.or(Some(h)), xml_dur.or(d)),
                                    None => (xml_w, xml_h, xml_dur),
                                };
                                let cover = service.media.extract_video_cover_jpeg(&b).await.ok();
                                let thumb = cover
                                    .as_deref()
                                    .and_then(bridge_media::prepare_video_thumb_jpeg);
                                if b.len() > BOT_API_UPLOAD_SAFE_BYTES
                                    && let Some(bot_mtp) = &service.bot_mtproto
                                {
                                    let tmp = std::env::temp_dir().join(format!(
                                        "wx-wmr-vid-{}.mp4",
                                        uuid::Uuid::new_v4()
                                    ));
                                    if tokio::fs::write(&tmp, &b).await.is_ok()
                                        && let Ok(file) = tokio::fs::File::open(&tmp).await
                                    {
                                        sent_mid = bot_mtp
                                            .send_large_stream_with_video_meta(
                                                chat_id,
                                                topic_id.map(|v| v as i32),
                                                Some(msg_id as i32),
                                                "retry.mp4",
                                                file,
                                                b.len(),
                                                cap,
                                                false,
                                                pd,
                                                pw,
                                                ph,
                                                thumb.or(cover),
                                            )
                                            .await
                                            .ok()
                                            .map(i64::from);
                                    }
                                    let _ = tokio::fs::remove_file(&tmp).await;
                                } else {
                                    sent_mid = service
                                        .tg
                                        .send_video_full(
                                            chat_id, "retry.mp4", b, pd, pw, ph, thumb, cover, cap,
                                            &send_opts,
                                        )
                                        .await
                                        .ok()
                                        .map(|x| x.message_id);
                                }
                            }
                        }
                        "emoji" => {
                            let parsed = bridge_core::parse_sticker_xml(&raw_xml);
                            let bytes = if let Some(ref p) = parsed {
                                service
                                    .wx
                                    .download_emoji_candidates(
                                        &wxid,
                                        &p.md5,
                                        &p.cdn_url,
                                        &p.encrypt_url,
                                        &p.aes_key,
                                        &p.tp_url,
                                        &p.auth_key,
                                        &p.extern_url,
                                        &p.thumb_url,
                                    )
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty())
                            } else {
                                None
                            };
                            if let Some(b) = bytes {
                                downloaded_for_inbox = Some(b.clone());
                                if let Some(png) = prepare_static_sticker_png(&b) {
                                    sent_mid = service
                                        .tg
                                        .send_photo(chat_id, "emoji.png", png, cap, &send_opts)
                                        .await
                                        .ok()
                                        .map(|x| x.message_id);
                                } else if b.starts_with(b"GIF8") {
                                    sent_mid = service
                                        .tg
                                        .send_animation(chat_id, "emoji.gif", b, cap, &send_opts)
                                        .await
                                        .ok()
                                        .map(|x| x.message_id);
                                } else if b.len() >= 12
                                    && &b[0..4] == b"RIFF"
                                    && &b[8..12] == b"WEBP"
                                {
                                    if let Ok(gif) = service.media.animated_webp_to_gif(&b).await
                                        && !gif.is_empty()
                                    {
                                        sent_mid = service
                                            .tg
                                            .send_animation(
                                                chat_id, "emoji.gif", gif, cap, &send_opts,
                                            )
                                            .await
                                            .ok()
                                            .map(|x| x.message_id);
                                    } else {
                                        sent_mid = service
                                            .tg
                                            .send_sticker(chat_id, "emoji.webp", b, &send_opts)
                                            .await
                                            .ok()
                                            .map(|x| x.message_id);
                                    }
                                } else {
                                    sent_mid = service
                                        .tg
                                        .send_photo(chat_id, "emoji.png", b, cap, &send_opts)
                                        .await
                                        .ok()
                                        .map(|x| x.message_id);
                                }
                            }
                        }
                        _ => {}
                    }
                    service.interactions.lock().await.wmr_active.remove(&active_key);
                    if let Some(new_mid) = sent_mid {
                        if let Some(ref b) = downloaded_for_inbox {
                            service.attach_media_to_inbox(row_id_opt, b).await;
                        }
                        if !tok_owned.starts_with("row:") {
                            service.interactions.lock().await.callbacks.remove(&tok_owned);
                        }
                        if let Ok(Some(mut link)) =
                            service.store.find_link_by_tg(chat_id, msg_id).await
                        {
                            link.tg_message_id = new_mid;
                            let _ = service.store.save_message_link(&link).await;
                        }
                        if service.tg.delete_message(chat_id, msg_id).await.is_err() {
                            let _ = service
                                .tg
                                .edit_message_reply_markup(chat_id, msg_id, Some(&remaining_kb))
                                .await;
                        }
                    } else {
                        let mut retry_rows = remaining_kb.rows;
                        retry_rows.push(vec![
                            InlineButton::callback("🔄 重试下载", format!("wmr:{tok_owned}"))
                                .with_style("primary"),
                        ]);
                        let retry_kb = InlineKeyboardMarkup { rows: retry_rows };
                        let kind_label = match kind.as_str() {
                            "image" => "[图片]",
                            "voice" => "[语音]",
                            "video" => "[视频]",
                            "emoji" => "[表情]",
                            _ => "[媒体]",
                        };
                        let err_html = if prefix_html.is_empty() {
                            format!("{kind_label}\n重试下载失败，请在微信客户端查看或稍后再试。")
                        } else {
                            format!(
                                "{prefix_html}\n{kind_label}\n重试下载失败，请在微信客户端查看或稍后再试。"
                            )
                        };
                        if service
                            .tg
                            .edit_message_text(
                                chat_id,
                                msg_id,
                                &err_html,
                                &SendOptions {
                                    reply_markup: Some(retry_kb.clone()),
                                    raw_wechat_content: true,
                                    ..Default::default()
                                },
                            )
                            .await
                            .is_err()
                        {
                            let _ = service
                                .tg
                                .edit_message_reply_markup(chat_id, msg_id, Some(&retry_kb))
                                .await;
                        }
                    }
                });
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("原媒体下载记录已过期"), true)
                .await;
            return;
        }

        // Clickable Red Packet & Transfer status alert callbacks (`rps:<kv:id|tok>` / `tfs:<kv:id|tok>`)
        if let Some((prefix, status_key)) = data
            .strip_prefix("rps:")
            .map(|k| ("rps", k))
            .or_else(|| data.strip_prefix("tfs:").map(|k| ("tfs", k)))
        {
            let mut resolved = self
                .interactions
                .lock()
                .await
                .callbacks
                .get(status_key)
                .and_then(|act| match act {
                    PendingCallbackAction::StatusAlert { text } => Some(text.clone()),
                    _ => None,
                });
            if resolved.is_none()
                && let Some(item_id) = status_key.strip_prefix("kv:")
            {
                let wxid_opt = match self.active_wxid().await {
                    Some(w) => Some(w),
                    None => self
                        .store
                        .get_kv("account-owner")
                        .await
                        .ok()
                        .flatten()
                        .filter(|s| !s.trim().is_empty()),
                };
                if let Some(wxid) = wxid_opt {
                    let kv_key = if prefix == "rps" {
                        format!("rp-state:{wxid}:{item_id}")
                    } else {
                        format!("tf-state:{wxid}:{item_id}")
                    };
                    if let Ok(Some(raw)) = self.store.get_kv(&kv_key).await
                        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
                    {
                        let detail = val
                            .get("detail")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .or_else(|| {
                                val.get("status")
                                    .and_then(|v| v.as_str())
                                    .map(|st| match st {
                                        "received" => {
                                            let fee = val
                                                .get("feeDesc")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("");
                                            if fee.is_empty() {
                                                "✅ 已收款".to_string()
                                            } else {
                                                format!("✅ 已收款 {fee}")
                                            }
                                        }
                                        "unknown" => "结果待核实，请在微信客户端查看。".to_string(),
                                        "unavailable" => {
                                            "当前协议不支持直接收款，请在微信客户端查看。".to_string()
                                        }
                                        "failed" => "接收失败，请在微信客户端查看。".to_string(),
                                        other => other.to_string(),
                                    })
                            });
                        resolved = detail;
                    }
                }
            }
            let final_text = resolved.unwrap_or_else(|| {
                // Never echo raw hex callback tokens to the user after expiry/restart!
                let looks_like_token = status_key.starts_with("kv:")
                    || (!status_key.is_empty()
                        && status_key.len() <= 32
                        && status_key
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
                if looks_like_token || status_key.trim().is_empty() {
                    if prefix == "rps" {
                        "红包状态已过期，请在微信客户端查看。".to_string()
                    } else {
                        "转账状态已过期，请在微信客户端查看。".to_string()
                    }
                } else {
                    status_key.to_string()
                }
            });
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some(&final_text), true)
                .await;
            return;
        }

        let kind = data.split(':').next().unwrap_or("");
        let _route_guard = if matches!(
            kind,
            "sl" | "sj"
                | "slc"
                | "sjc"
                | "gm"
                | "op"
                | "tr"
                | "af"
                | "fr"
                | "wvt"
                | "forward"
                | "message"
                | "bl"
        ) {
            Some(self.group_create_lock.read().await)
        } else {
            None
        };
        // 1. Settings (`st:` / `cfg:` / `lang:switch`), `/message`, `/forward`, and Delete Friend (`df:`/`dfc:`)
        if self.handle_v6_toggle_callback(&cb, data).await {
            return;
        }
        // 1b. Paginated directory callbacks (`dl:<token>:...`)
        if data.starts_with("dl:") {
            self.handle_directory_callback(&cb, data).await;
            return;
        }
        // 1c. Forum mode card callbacks (`fm:...`)
        if data.starts_with("fm:") {
            self.handle_forum_callback(&cb, data).await;
            return;
        }
        // 1d. Blacklist interactive card callbacks (`bl:...`)
        if data.starts_with("bl:") {
            self.handle_blacklist_callback(&cb, data).await;
            return;
        }
        // 1e. Orphan group scan/archive/delete callbacks (`orp:...`)
        if data.starts_with("orp:") {
            self.handle_orphans_callback(&cb, data).await;
            return;
        }

        // 2. WeChat native Voice-to-Text (`wvt:<inbox_row_id_or_token>`)
        if let Some(tok) = data.strip_prefix("wvt:") {
            let mut resolved = if let Ok(row_id) = tok.parse::<i64>()
                && let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
                && let Some(remote_id) = row.remote_id.filter(|s| !s.is_empty())
            {
                Some((row.wxid, remote_id, Some(row_id)))
            } else if let Some(PendingCallbackAction::VoiceTranscript {
                talker,
                new_msg_id,
                inbox_row_id,
            }) = self.interactions.lock().await.callbacks.get(tok).cloned()
            {
                Some((talker, new_msg_id, inbox_row_id))
            } else {
                None
            };
            // Legacy 32-hex `wvt:<hash>` fallback: resolve via current Telegram message link -> inbox row.
            if resolved.is_none()
                && let Some(m) = cb.message.as_ref()
                && let Ok(Some(link)) = self.store.find_link_by_tg(m.chat.id, m.message_id).await
                && !link.wx_msg_id.is_empty()
            {
                let row_id = self
                    .store
                    .find_inbox_id(&link.wx_conversation_id, &link.wx_msg_id)
                    .await
                    .ok()
                    .flatten();
                resolved = Some((link.wx_conversation_id, link.wx_msg_id, row_id));
            }
            if let Some((talker, new_msg_id, inbox_row_id)) = resolved {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("微信未登录"), true)
                        .await;
                    return;
                };
                if let Some(m) = cb.message.as_ref() {
                    let bound_ok = self
                        .store
                        .get_binding_by_tg(m.chat.id, m.message_thread_id)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|b| b.wxid == talker);
                    if !bound_ok {
                        let _ = self
                            .tg
                            .answer_callback_query(&cb.id, Some("当前绑定已更改。"), true)
                            .await;
                        return;
                    }
                    let dedup_key = format!("{talker}:{new_msg_id}");
                    {
                        let mut inter = self.interactions.lock().await;
                        inter
                            .wvt_recent
                            .retain(|_, ts| ts.elapsed() < Duration::from_secs(600));
                        if inter.wvt_recent.contains_key(&dedup_key) {
                            drop(inter);
                            let _ = self
                                .tg
                                .answer_callback_query(
                                    &cb.id,
                                    Some("正在识别或已转写过该语音，请稍候。"),
                                    false,
                                )
                                .await;
                            return;
                        }
                        inter
                            .wvt_recent
                            .insert(dedup_key.clone(), std::time::Instant::now());
                    }
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("正在使用微信语音识别…"), false)
                        .await;
                    // Preserve any non-`wvt:` inline buttons on this message when clearing the button.
                    let remaining_kb = remaining_markup_without_prefix(m.reply_markup.as_ref(), "wvt:");
                    let service = self.clone();
                    let chat_id = m.chat.id;
                    let msg_id = m.message_id;
                    let topic_id = m.message_thread_id;
                    let retry_cb = format!("wvt:{tok}");
                    let busy_kb = InlineKeyboardMarkup::single_row(vec![
                        InlineButton::callback("⏳ 正在识别…", "noop"),
                    ]);
                    let _ = service
                        .tg
                        .edit_message_reply_markup(chat_id, msg_id, Some(&busy_kb))
                        .await;
                    tokio::spawn(async move {
                        match service.wx.voice_to_text(&wxid, &talker, &new_msg_id).await {
                            Ok(text) if !text.trim().is_empty() => {
                                let cleaned = text.trim();
                                let opts = SendOptions {
                                    topic_id,
                                    reply_to_message_id: Some(msg_id),
                                    reply_markup: None,
                                    disable_link_preview: Some(true),
                                    raw_wechat_content: true,
                                    ..Default::default()
                                };
                                let _ = service
                                    .tg
                                    .send_message(chat_id, &escape_html(cleaned), &opts)
                                    .await;
                                let _ = service
                                    .tg
                                    .edit_message_reply_markup(chat_id, msg_id, Some(&remaining_kb))
                                    .await;
                                if let Some(id) = inbox_row_id
                                    && let Ok(Some(mut row)) =
                                        service.store.get_inbox_message(id).await
                                {
                                    row.body = cleaned.to_string();
                                    let _ = service.store.insert_inbox_message(&row).await;
                                    if let Some(ref wui) = service.webui_state {
                                        wui.publish_event(WebUiEvent::Message {
                                            message: Box::new(row),
                                        });
                                    }
                                }
                            }
                            Ok(_) | Err(_) => {
                                // Allow immediate retry after failure.
                                service.interactions.lock().await.wvt_recent.remove(&dedup_key);
                                let mut retry_rows = remaining_kb.rows;
                                retry_rows.push(vec![InlineButton::callback(
                                    "🔄 转写未完成 · 点击重试",
                                    retry_cb,
                                )
                                .with_style("primary")]);
                                let retry_kb = InlineKeyboardMarkup { rows: retry_rows };
                                let _ = service
                                    .tg
                                    .edit_message_reply_markup(chat_id, msg_id, Some(&retry_kb))
                                    .await;
                            }
                        }
                    });
                }
            } else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("原语音记录已过期，请在微信查看。"), true)
                    .await;
            }
            return;
        }

        // 3. Red Packet open (`rp:<token>` / `rp:row:<id>` / `rpo:<token>`) via exact v6 `/TenPay/AutoHongBao`
        if let Some(tok) = data
            .strip_prefix("rp:")
            .or_else(|| data.strip_prefix("rpo:"))
        {
            // Peek before removing so offline/wrong-binding clicks don't destroy the token!
            let action = if let Some(row_s) = tok.strip_prefix("row:")
                && let Ok(row_id) = row_s.parse::<i64>()
                && let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
                && let Some(raw_xml) = bridge_webui::extract_source_xml(row.source.as_deref())
                && let Some(rp) = bridge_core::parse_red_packet_xml(&raw_xml)
                && rp.is_claimable()
            {
                Some(PendingCallbackAction::RedPacket {
                    xml: raw_xml,
                    send_id: rp.send_id,
                    conversation: row.wxid,
                    scene_id: rp.scene_id,
                })
            } else {
                self.interactions.lock().await.callbacks.get(tok).cloned()
            };
            if let Some(PendingCallbackAction::RedPacket {
                xml,
                send_id,
                conversation,
                scene_id,
                ..
            }) = action
            {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("微信未登录"), true)
                        .await;
                    return;
                };
                let allowed = if let Some(m) = msg {
                    let _g = self.group_create_lock.read().await;
                    self.store
                        .get_binding_by_tg(m.chat.id, m.message_thread_id)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|b| b.wxid == conversation)
                } else {
                    false
                };
                if !allowed {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("当前绑定已更改。"), true)
                        .await;
                    return;
                }
                if send_id.is_empty() {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("红包参数无效，请在微信查看。"), true)
                        .await;
                    return;
                }
                let rp_state_key = format!("rp-state:{wxid}:{send_id}");
                let already_v6_claimed = self
                    .store
                    .get_v6_red_packet_state(&wxid, &send_id)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    .is_some_and(|v| v.get("state").and_then(|s| s.as_str()) != Some("ready"));
                if already_v6_claimed {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some("请在微信核对领取状态，不能重复提交。"),
                            true,
                        )
                        .await;
                    return;
                }
                let inflight_key = format!("{wxid}:{send_id}");
                {
                    let mut inter = self.interactions.lock().await;
                    if !inter.rp_in_flight.insert(inflight_key.clone()) {
                        drop(inter);
                        let _ = self
                            .tg
                            .answer_callback_query(&cb.id, Some("正在拆红包中，请稍候…"), false)
                            .await;
                        return;
                    }
                }
                // Strictly single-attempt idempotent key (`v6:RedPacketService.ts` — NEVER mint `:try{N}` retries).
                let request = format!("packet:{wxid}:{send_id}");
                if !matches!(
                    self.store.reserve_send(&request, &conversation).await,
                    Ok(bridge_storage::SendReservation::Fresh)
                ) {
                    self.interactions.lock().await.rp_in_flight.remove(&inflight_key);
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some("请在微信核对领取状态，不能重复提交。"),
                            true,
                        )
                        .await;
                    return;
                }
                // Resolve real wx_msg_id (`remoteId`) from Telegram link & persist `'opening'`
                // state BEFORE calling Pad so a crash mid-open can never allow duplicate claims.
                let rp_remote_id = if let Some(m) = msg {
                    self.store
                        .find_link_by_tg(m.chat.id, m.message_id)
                        .await
                        .ok()
                        .flatten()
                        .map(|l| l.wx_msg_id)
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                let opening_kv = serde_json::json!({
                    "state": "opening",
                    "canOpen": false,
                    "conversation": conversation,
                    "remoteId": rp_remote_id,
                    "updatedAt": Utc::now().timestamp_millis(),
                });
                let _ = self.store.set_kv(&rp_state_key, &opening_kv.to_string()).await;
                let _ = self
                    .store
                    .upsert_v6_red_packet_state(
                        &wxid,
                        &send_id,
                        &conversation,
                        &rp_remote_id,
                        self.owner_id(),
                        "opening",
                        None,
                        None,
                    )
                    .await;
                // Acknowledge callback immediately so Telegram doesn't time out during the 1-2s delay.
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("正在拆红包..."), false)
                    .await;
                let jitter_ms = 1000 + (Utc::now().timestamp_subsec_millis() as u64 % 1500);
                tokio::time::sleep(Duration::from_millis(jitter_ms)).await;
                let outcome = self
                    .wx
                    .open_hong_bao(&wxid, &xml, &conversation, &send_id, &scene_id)
                    .await;
                self.interactions.lock().await.rp_in_flight.remove(&inflight_key);
                let btn_label = outcome.button_text();
                let detail_text = outcome.result_text();
                let (v6_state, v6_amount, v6_reason) = match &outcome {
                    wechat_pad::RedPacketOpenOutcome::Received { amount_fen } => {
                        ("received", Some(*amount_fen), None)
                    }
                    wechat_pad::RedPacketOpenOutcome::Unavailable { reason } => {
                        ("unavailable", None, Some(*reason))
                    }
                    wechat_pad::RedPacketOpenOutcome::Unknown => ("unknown", None, None),
                };
                let _ = self.store.complete_send(&request, &btn_label).await;
                let rp_state_val = serde_json::json!({
                    "state": v6_state,
                    "canOpen": false,
                    "amountFen": v6_amount,
                    "reason": v6_reason,
                    "conversation": conversation,
                    "remoteId": rp_remote_id,
                    "status": btn_label,
                    "detail": detail_text,
                    "updatedAt": Utc::now().timestamp_millis(),
                });
                let _ = self.store.set_kv(&rp_state_key, &rp_state_val.to_string()).await;
                let _ = self
                    .store
                    .upsert_v6_red_packet_state(
                        &wxid,
                        &send_id,
                        &conversation,
                        &rp_remote_id,
                        self.owner_id(),
                        v6_state,
                        v6_amount,
                        v6_reason,
                    )
                    .await;
                if !tok.starts_with("row:") {
                    self.interactions.lock().await.callbacks.remove(tok);
                }
                if let Some(m) = msg {
                    let mut rows = remaining_markup_without_prefixes(
                        m.reply_markup.as_ref(),
                        &["rp:", "rpo:", "rps:"],
                    )
                    .rows;
                    let cb_data = if 7 + send_id.len() <= 64 {
                        format!("rps:kv:{send_id}")
                    } else {
                        let st_tok = self.interactions.lock().await.register_callback(
                            PendingCallbackAction::StatusAlert {
                                text: detail_text,
                            },
                        );
                        format!("rps:{st_tok}")
                    };
                    rows.push(vec![InlineButton::callback(btn_label, cb_data)]);
                    let _ = self
                        .tg
                        .edit_message_reply_markup(
                            m.chat.id,
                            m.message_id,
                            Some(&InlineKeyboardMarkup { rows }),
                        )
                        .await;
                }
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("红包已处理或已失效，请在微信查看。"), true)
                .await;
            return;
        }

        // 3a. Business Card add friend (`af:<token>`)
        if let Some(tok) = data.strip_prefix("af:") {
            let Some(source) = msg else {
                return;
            };
            let link = self
                .store
                .find_link_by_tg(source.chat.id, source.message_id)
                .await
                .ok()
                .flatten();
            let binding = self
                .store
                .get_binding_by_tg(source.chat.id, source.message_thread_id)
                .await
                .ok()
                .flatten();
            if !matches!((link,binding),(Some(link),Some(b)) if link.tg_topic_id==source.message_thread_id && link.wx_conversation_id==b.wxid)
            {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("原名片不可用或绑定已改变。"), true)
                    .await;
                return;
            }
            let action = if let Some(row_s) = tok.strip_prefix("row:")
                && let Ok(row_id) = row_s.parse::<i64>()
                && let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
                && let Some(raw_xml) = bridge_webui::extract_source_xml(row.source.as_deref())
                && let Some(card) = bridge_core::parse_friend_card_xml(&raw_xml)
            {
                Some(PendingCallbackAction::AddFriendCard {
                    username: card.username,
                    antispam_ticket: card.antispam_ticket,
                    scene: card.scene,
                })
            } else {
                self.interactions.lock().await.callbacks.remove(tok)
            };
            let en = self.is_en().await;
            if let Some(PendingCallbackAction::AddFriendCard {
                username,
                antispam_ticket,
                scene,
            }) = action
            {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en { "Please log in to WeChat first" } else { "微信未登录" }),
                            true,
                        )
                        .await;
                    return;
                };
                let greeting = if en { "Hello" } else { "你好" };
                match self
                    .wx
                    .send_friend_request(&wxid, &username, &antispam_ticket, scene, greeting)
                    .await
                {
                    Ok(()) => {
                        if let Some(m) = msg {
                            let _ = self
                                .tg
                                .edit_message_reply_markup(m.chat.id, m.message_id, None)
                                .await;
                        }
                        let _ = self
                            .tg
                            .answer_callback_query(
                                &cb.id,
                                Some(if en {
                                    "✅ Friend request sent"
                                } else {
                                    "✅ 好友请求已发送"
                                }),
                                true,
                            )
                            .await;
                    }
                    Err(e) => {
                        let _ = self
                            .tg
                            .answer_callback_query(
                                &cb.id,
                                Some(&if en {
                                    format!("❌ Failed to add friend: {e}")
                                } else {
                                    format!("❌ 添加好友失败：{e}")
                                }),
                                true,
                            )
                            .await;
                    }
                }
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "No such user found"
                    } else {
                        "❌ 名片已处理或已过期"
                    }),
                    true,
                )
                .await;
            return;
        }

        // 3. Friend Request accept (`fr:<token>`)
        if let Some(tok) = data.strip_prefix("fr:") {
            if !msg.is_some_and(|m| m.chat.id == self.owner_id() && m.chat.kind == "private") {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("请在机器人私聊中处理好友请求。"), true)
                    .await;
                return;
            }
            let fr_kv_key = format!("fr-pending:{tok}");
            let action = match self.interactions.lock().await.callbacks.remove(tok) {
                Some(a) => Some(a),
                None => self
                    .store
                    .get_kv(&fr_kv_key)
                    .await
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty())
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    .map(|v| PendingCallbackAction::FriendRequest {
                        from_username: v
                            .get("fromUsername")
                            .or_else(|| v.get("from_username"))
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                        encrypt_username: v
                            .get("encryptUsername")
                            .or_else(|| v.get("encrypt_username"))
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                        ticket: v
                            .get("ticket")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                        scene: v.get("scene").and_then(|x| x.as_i64()).unwrap_or(3) as i32,
                        nickname: v
                            .get("nickname")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                    }),
            };
            if let Some(PendingCallbackAction::FriendRequest {
                from_username,
                encrypt_username,
                ticket,
                scene,
                nickname,
            }) = action
            {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("微信未登录"), true)
                        .await;
                    return;
                };
                match self
                    .wx
                    .pass_friend_verify(&wxid, &encrypt_username, &ticket, scene)
                    .await
                {
                    Ok(()) => {
                        let _ = self.store.set_kv(&fr_kv_key, "").await;
                        let _ = self
                            .tg
                            .answer_callback_query(&cb.id, Some("已通过好友请求"), false)
                            .await;
                        if let Some(m) = msg {
                            let profile = if !from_username.trim().is_empty() {
                                self.wx
                                    .get_contact_profile(&wxid, &from_username)
                                    .await
                                    .ok()
                                    .flatten()
                            } else {
                                None
                            };
                            let contact = if !from_username.trim().is_empty() {
                                if let Ok((contacts, _)) = self
                                    .wx
                                    .get_contact_details(&wxid, std::slice::from_ref(&from_username))
                                    .await
                                    && let Some(fresh) = contacts.into_iter().next()
                                {
                                    let _ = self.store.upsert_contact(&fresh).await;
                                    Some(fresh)
                                } else {
                                    self.store.get_contact(&from_username).await.ok().flatten()
                                }
                            } else {
                                None
                            };
                            let display_name = contact
                                .as_ref()
                                .map(|c| c.display_name().to_string())
                                .filter(|s| !s.trim().is_empty())
                                .or_else(|| {
                                    profile
                                        .as_ref()
                                        .map(|p| p.nickname.trim().to_string())
                                        .filter(|s| !s.is_empty())
                                })
                                .or_else(|| {
                                    let n = nickname.trim();
                                    (!n.is_empty()).then(|| n.to_string())
                                })
                                .unwrap_or_else(|| {
                                    if !from_username.trim().is_empty() {
                                        from_username.trim().to_string()
                                    } else {
                                        "新好友".to_string()
                                    }
                                });
                            let sex_tag = match profile.as_ref().map(|p| p.sex).unwrap_or(0) {
                                1 => " · 男",
                                2 => " · 女",
                                _ => "",
                            };
                            let mut meta = Vec::new();
                            if let Some(c) = contact.as_ref() {
                                if !c.remark.trim().is_empty()
                                    && !c.nickname.trim().is_empty()
                                    && c.remark.trim() != c.nickname.trim()
                                {
                                    meta.push(format!("昵称：{}", escape_html(c.nickname.trim())));
                                }
                                let id_val = if !c.alias.trim().is_empty() {
                                    c.alias.trim()
                                } else if let Some(a) = profile
                                    .as_ref()
                                    .map(|p| p.alias.trim())
                                    .filter(|s| !s.is_empty())
                                {
                                    a
                                } else if !from_username.trim().is_empty()
                                    && !from_username.contains('@')
                                {
                                    from_username.trim()
                                } else {
                                    ""
                                };
                                if !id_val.is_empty() {
                                    meta.push(format!("微信号：<code>{}</code>", escape_html(id_val)));
                                }
                            } else if !from_username.trim().is_empty()
                                && !from_username.contains('@')
                            {
                                meta.push(format!(
                                    "微信号：<code>{}</code>",
                                    escape_html(from_username.trim())
                                ));
                            }
                            if let Some(p) = profile.as_ref() {
                                if !p.region.trim().is_empty() {
                                    meta.push(format!("地区：{}", escape_html(p.region.trim())));
                                }
                                if !p.signature.trim().is_empty() {
                                    let sig: String = p.signature.trim().chars().take(140).collect();
                                    let suffix = if p.signature.trim().chars().count() > 140 {
                                        "…"
                                    } else {
                                        ""
                                    };
                                    meta.push(format!("签名：{}{suffix}", escape_html(&sig)));
                                }
                            }
                            let mut card_lines = vec![
                                format!("<b>{}</b>{sex_tag}", escape_html(&display_name)),
                                format!(
                                    "{}已通过好友验证，现在可以开始聊天了",
                                    telegram::bot_ui_prefix("✅ ")
                                ),
                            ];
                            if !meta.is_empty() {
                                card_lines.push(String::new());
                                card_lines.extend(meta);
                            }
                            let card_html = card_lines.join("\n");
                            let target_wxid = from_username.trim();
                            let remark_cb = if !target_wxid.is_empty()
                                && (!target_wxid.contains('@')
                                    || target_wxid.ends_with("@openim"))
                                && format!("rmk:{target_wxid}").len() <= 64
                            {
                                Some(format!("rmk:{target_wxid}"))
                            } else {
                                None
                            };
                            let reply_markup = remark_cb.map(|cb_data| {
                                InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback("✏️ 修改备注", cb_data)
                                        .with_style("primary"),
                                ])
                            });
                            let card_opts = SendOptions {
                                topic_id: m.message_thread_id,
                                reply_markup,
                                raw_wechat_content: true,
                                ..Default::default()
                            };
                            let avatar_url = contact
                                .as_ref()
                                .map(|c| c.avatar_url.trim().to_string())
                                .filter(|s| !s.is_empty())
                                .or_else(|| {
                                    profile
                                        .as_ref()
                                        .map(|p| p.avatar_url.trim().to_string())
                                        .filter(|s| !s.is_empty())
                                })
                                .unwrap_or_default();
                            let mut sent_photo = false;
                            if !avatar_url.is_empty()
                                && bridge_core::visible_utf16_len(&card_html) <= 1024
                                && let Ok(bytes) = self.wx.download_url_bytes(&avatar_url).await
                                && !bytes.is_empty()
                                && bytes.len() <= 5 * 1024 * 1024
                            {
                                sent_photo = self
                                    .tg
                                    .send_photo(
                                        m.chat.id,
                                        "friend-card.jpg",
                                        bytes,
                                        Some(&card_html),
                                        &card_opts,
                                    )
                                    .await
                                    .is_ok();
                            }
                            if !sent_photo {
                                let _ = self
                                    .tg
                                    .send_message(m.chat.id, &card_html, &card_opts)
                                    .await;
                            }
                            let _ = self.tg.delete_message(m.chat.id, m.message_id).await;
                        }
                    }
                    Err(e) => {
                        let _ = self
                            .tg
                            .answer_callback_query(&cb.id, Some("通过好友请求失败"), false)
                            .await;
                        if let Some(m) = msg {
                            let _ = self
                                .tg
                                .send_message(
                                    m.chat.id,
                                    &format!("通过好友请求失败：{}", escape_html(&e.to_string())),
                                    &SendOptions {
                                        topic_id: m.message_thread_id,
                                        ..Default::default()
                                    },
                                )
                                .await;
                        }
                    }
                }
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("好友请求已处理或已过期"), true)
                .await;
            if let Some(m) = msg {
                let _ = self.tg.delete_message(m.chat.id, m.message_id).await;
            }
            return;
        }

        // 3a. Friend remark quick button from New Friend Card (`rmk:<wxid>`)
        if let Some(target_wxid) = data.strip_prefix("rmk:") {
            let target_wxid = target_wxid.trim();
            let Some(m) = msg else {
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                return;
            };
            let allowed_chat = (m.chat.id == self.owner_id() && m.chat.kind == "private")
                || (m.chat.id < 0
                    && matches!(
                        self.store.get_binding_by_tg(m.chat.id, m.message_thread_id).await,
                        Ok(Some(b)) if b.wxid == target_wxid
                    ));
            if !allowed_chat {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("请在机器人私聊或对应好友群中修改备注。"), true)
                    .await;
                return;
            }
            let Some(account) = self.active_wxid().await else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("微信未登录"), true)
                    .await;
                return;
            };
            if target_wxid.is_empty() {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("无效的好友 ID"), true)
                    .await;
                return;
            }
            let scope = (m.chat.id, m.message_thread_id);
            {
                let mut state = self.interactions.lock().await;
                state.clear_pending_prompt(&scope);
                state.pending_mentions.remove(&scope);
                state.command_prompts.insert(
                    scope,
                    crate::commands::extra::CommandPrompt {
                        command: "/remark".into(),
                        subject: Some(target_wxid.to_string()),
                        account,
                        binding: None,
                        created: std::time::Instant::now(),
                        panel_ref: None,
                    },
                );
            }
            let display = self
                .store
                .get_contact(target_wxid)
                .await
                .ok()
                .flatten()
                .map(|c| c.display_name().to_string())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| target_wxid.to_string());
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("请输入新备注"), false)
                .await;
            let _ = self
                .tg
                .send_message(
                    m.chat.id,
                    &format!(
                        "请直接发送给 <b>{}</b> 设置的新备注（发送 <code>-</code> 清空备注，发送 <code>/cancel</code> 取消）。",
                        escape_html(&display)
                    ),
                    &SendOptions {
                        topic_id: m.message_thread_id,
                        reply_to_message_id: Some(m.message_id),
                        ..Default::default()
                    },
                )
                .await;
            return;
        }

        // 3b. Transfer accept (`tr:<token>` / `tr:row:<id>` / legacy `tfo:<token>`)
        if let Some(tok) = data
            .strip_prefix("tr:")
            .or_else(|| data.strip_prefix("tfo:"))
        {
            let active_wxid_opt = self.active_wxid().await;
            // Peek before removing so offline/wrong-binding clicks don't destroy the token!
            let (action, receiver_mismatch) = if let Some(row_s) = tok.strip_prefix("row:")
                && let Ok(row_id) = row_s.parse::<i64>()
                && let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
                && let Some(raw_xml) = bridge_webui::extract_source_xml(row.source.as_deref())
                && let Some(tf) = bridge_core::parse_transfer_xml(&raw_xml)
                && tf.is_claimable()
            {
                let envelope_payer = if row.wxid.ends_with("@chatroom") {
                    row.sender_id.as_deref().unwrap_or("")
                } else {
                    row.wxid.as_str()
                };
                let payer = if !tf.payer_username.trim().is_empty() {
                    if !envelope_payer.is_empty() && tf.payer_username.trim() != envelope_payer {
                        String::new()
                    } else {
                        tf.payer_username.trim().to_string()
                    }
                } else {
                    envelope_payer.to_string()
                };
                let recv_mismatch = active_wxid_opt.as_deref().is_some_and(|w| {
                    tf.receiver_username.trim().is_empty()
                        || tf.receiver_username.trim() != w
                        || payer == w
                });
                let act = (!payer.is_empty()).then_some(PendingCallbackAction::Transfer {
                    payer,
                    transfer_id: tf.transfer_id,
                    transaction_id: tf.transaction_id,
                    invalid_time: tf.invalid_time,
                    fee_desc: tf.fee_desc.trim().replace('￥', "¥"),
                });
                (act, recv_mismatch)
            } else {
                (
                    self.interactions.lock().await.callbacks.get(tok).cloned(),
                    false,
                )
            };
            if let Some(PendingCallbackAction::Transfer {
                payer,
                transfer_id,
                transaction_id,
                invalid_time,
                fee_desc,
            }) = action
            {
                let Some(wxid) = active_wxid_opt else {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("微信未登录"), true)
                        .await;
                    return;
                };
                if receiver_mismatch || payer == wxid {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("请在微信核对原转账。"), true)
                        .await;
                    return;
                }
                let fee_norm = fee_desc.trim().replace('￥', "¥");
                let inv = invalid_time.trim();
                let expired = inv.len() != 10
                    || !inv.bytes().all(|b| b.is_ascii_digit())
                    || inv.parse::<i64>().map(|exp| exp <= Utc::now().timestamp()).unwrap_or(true);
                if expired {
                    if !tok.starts_with("row:") {
                        self.interactions.lock().await.callbacks.remove(tok);
                    }
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("该转账已过期"), true)
                        .await;
                    if let Some(m) = msg {
                        let tf_key = format!("tf-state:{wxid}:{transfer_id}");
                        let mut state = self
                            .store
                            .get_kv(&tf_key)
                            .await
                            .ok()
                            .flatten()
                            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                            .filter(|v| v.is_object())
                            .unwrap_or_else(|| serde_json::json!({}));
                        if state.get("status").and_then(|v| v.as_str()) != Some("received") {
                            state["status"] = serde_json::json!("expired");
                            state["detail"] = serde_json::json!("该转账已过期，请在微信查看");
                            state["chatId"] = serde_json::json!(m.chat.id);
                            state["msgId"] = serde_json::json!(m.message_id);
                            state["feeDesc"] = serde_json::json!(fee_norm);
                            state["updatedAt"] = serde_json::json!(Utc::now().timestamp_millis());
                            let _ = self.store.set_kv(&tf_key, &state.to_string()).await;
                            let mut rows = remaining_markup_without_prefixes(
                                m.reply_markup.as_ref(),
                                &["tr:", "tfo:", "tfs:"],
                            )
                            .rows;
                            let cb_data = if !transfer_id.is_empty() && 7 + transfer_id.len() <= 64 {
                                format!("tfs:kv:{transfer_id}")
                            } else {
                                let st_tok = self.interactions.lock().await.register_callback(
                                    PendingCallbackAction::StatusAlert {
                                        text: "该转账已过期，请在微信查看".into(),
                                    },
                                );
                                format!("tfs:{st_tok}")
                            };
                            rows.push(vec![InlineButton::callback(
                                "接收失败 · 请在微信查看",
                                cb_data,
                            )]);
                            let _ = self
                                .tg
                                .edit_message_reply_markup(
                                    m.chat.id,
                                    m.message_id,
                                    Some(&InlineKeyboardMarkup { rows }),
                                )
                                .await;
                        }
                    }
                    return;
                }
                let allowed = if let Some(m) = msg {
                    let link = self
                        .store
                        .find_link_by_tg(m.chat.id, m.message_id)
                        .await
                        .ok()
                        .flatten();
                    self.store
                        .get_binding_by_tg(m.chat.id, m.message_thread_id)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|b| link.is_some_and(|l| l.wx_conversation_id == b.wxid))
                } else {
                    false
                };
                if !allowed {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("请在微信核对原转账。"), true)
                        .await;
                    return;
                }
                let request = format!("transfer:{wxid}:{transfer_id}");
                if transfer_id.is_empty()
                    || !matches!(
                        self.store.reserve_send(&request, &transaction_id).await,
                        Ok(bridge_storage::SendReservation::Fresh)
                    )
                {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some("请在微信核对转账状态，不能重复提交。"),
                            true,
                        )
                        .await;
                    return;
                }
                if !tok.starts_with("row:") {
                    self.interactions.lock().await.callbacks.remove(tok);
                }
                let tf_key = format!("tf-state:{wxid}:{transfer_id}");
                let outcome = self
                    .wx
                    .confirm_transfer(&wxid, &payer, &transfer_id, &transaction_id, &invalid_time)
                    .await;
                let (status_str, alert_msg, btn_label) = match outcome {
                    wechat_pad::TransferSubmitOutcome::SubmittedPendingReceipt => (
                        "unknown",
                        "收款请求已提交，结果待微信回执确认，请以微信客户端为准。",
                        "结果待核实 · 请在微信查看",
                    ),
                    wechat_pad::TransferSubmitOutcome::Unavailable(reason) => {
                        warn!(%reason, "confirm_transfer unavailable on current protocol");
                        (
                            "unavailable",
                            "当前协议不支持直接收款，请在微信客户端查看。",
                            "请在微信查看",
                        )
                    }
                    wechat_pad::TransferSubmitOutcome::Failed(reason) => {
                        warn!(%reason, "confirm_transfer rejected");
                        (
                            "failed",
                            "接收失败，请在微信客户端查看。",
                            "接收失败 · 请在微信查看",
                        )
                    }
                    wechat_pad::TransferSubmitOutcome::Unknown => {
                        warn!("confirm_transfer outcome unknown");
                        (
                            "unknown",
                            "结果待核实，请在微信客户端查看。",
                            "结果待核实 · 请在微信查看",
                        )
                    }
                };
                // Re-read `tf-state` before writing so an in-flight `pay_sub_type == 3` receipt
                // that already marked `status == "received"` is never clobbered.
                let latest_state = self
                    .store
                    .get_kv(&tf_key)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    .filter(|v| v.is_object());
                if latest_state
                    .as_ref()
                    .and_then(|s| s.get("status").and_then(|v| v.as_str()))
                    == Some("received")
                {
                    let _ = self.store.complete_send(&request, "received").await;
                    let detail = latest_state
                        .as_ref()
                        .and_then(|s| s.get("detail").and_then(|v| v.as_str()))
                        .unwrap_or("✅ 已收款");
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some(detail), true)
                        .await;
                    return;
                }
                let _ = self.store.complete_send(&request, status_str).await;
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(alert_msg), true)
                    .await;
                if let Some(m) = msg {
                    let mut state = latest_state.unwrap_or_else(|| serde_json::json!({}));
                    state["status"] = serde_json::json!(status_str);
                    state["detail"] = serde_json::json!(alert_msg);
                    state["chatId"] = serde_json::json!(m.chat.id);
                    state["msgId"] = serde_json::json!(m.message_id);
                    state["payer"] = serde_json::json!(payer);
                    state["transactionId"] = serde_json::json!(transaction_id);
                    state["feeDesc"] = serde_json::json!(fee_norm);
                    state["updatedAt"] = serde_json::json!(Utc::now().timestamp_millis());
                    let _ = self.store.set_kv(&tf_key, &state.to_string()).await;
                    let mut rows = remaining_markup_without_prefixes(
                        m.reply_markup.as_ref(),
                        &["tr:", "tfo:", "tfs:"],
                    )
                    .rows;
                    let cb_data = if 7 + transfer_id.len() <= 64 {
                        format!("tfs:kv:{transfer_id}")
                    } else {
                        let st_tok = self.interactions.lock().await.register_callback(
                            PendingCallbackAction::StatusAlert {
                                text: alert_msg.into(),
                            },
                        );
                        format!("tfs:{st_tok}")
                    };
                    rows.push(vec![InlineButton::callback(btn_label, cb_data)]);
                    let _ = self
                        .tg
                        .edit_message_reply_markup(
                            m.chat.id,
                            m.message_id,
                            Some(&InlineKeyboardMarkup { rows }),
                        )
                        .await;
                }
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("转账操作已处理或已过期"), false)
                .await;
            return;
        }

        // 3c. Quit WeChat group confirm (`qg:<token>`)
        if let Some(tok) = data.strip_prefix("qg:") {
            let action = self.interactions.lock().await.callbacks.get(tok).cloned();
            if let Some(PendingCallbackAction::QuitGroupConfirm { room_wxid, title }) = action {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("微信未登录"), true)
                        .await;
                    return;
                };
                let _guard = self.group_create_lock.write().await;
                let Some(m) = msg else { return };
                if !matches!(self.store.get_binding_by_tg(m.chat.id,m.message_thread_id).await, Ok(Some(b)) if b.is_room && b.wxid==room_wxid)
                {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("群绑定已改变，请重新操作"), true)
                        .await;
                    return;
                }
                self.interactions.lock().await.callbacks.remove(tok);
                match self.wx.quit_chatroom(&wxid, &room_wxid).await {
                    Ok(()) => {
                        if let Ok(Some(current)) = self.store.get_binding_by_wxid(&room_wxid).await
                        {
                            self.forget_route(&current).await;
                        }
                        let _ = self.store.delete_room(&room_wxid).await;
                        if let Some(ref wui) = self.webui_state {
                            wui.publish_event(WebUiEvent::Contacts);
                        }
                        if !matches!(self.store.delete_binding(&room_wxid).await, Ok(true)) {
                            let _ = self
                                .tg
                                .answer_callback_query(
                                    &cb.id,
                                    Some("微信已退群，但本地解绑失败，请核对绑定。"),
                                    true,
                                )
                                .await;
                            return;
                        }
                        let _ = self
                            .tg
                            .answer_callback_query(&cb.id, Some("已退出微信群并解除绑定"), false)
                            .await;
                        if let Some(m) = msg {
                            let card_ref = m.card_ref(Some(cb.from.id));
                            let compat = self.is_compat_mode(m.chat.id).await;
                            let done_html = format!(
                                "<b>✅ 已退出微信群聊</b>\n\n群聊：<code>{}</code> (<code>{}</code>)\n\n<i>已清理本地群缓存并解除绑定，Telegram 历史消息未删除。</i>",
                                escape_html(&title),
                                escape_html(&room_wxid)
                            );
                            let _ = self
                                .tg
                                .deliver_rich_card_ref(
                                    m.chat.id,
                                    &done_html,
                                    None,
                                    None,
                                    Some(&card_ref),
                                    &SendOptions {
                                        topic_id: m.message_thread_id,
                                        ..Default::default()
                                    },
                                    compat,
                                )
                                .await;
                        }
                    }
                    Err(e) => {
                        let _ = self
                            .tg
                            .answer_callback_query(&cb.id, Some(&format!("退群失败：{e}")), true)
                            .await;
                        if let Some(m) = msg {
                            let card_ref = m.card_ref(Some(cb.from.id));
                            let compat = self.is_compat_mode(m.chat.id).await;
                            let err_html = format!(
                                "<b>❌ 退出群聊失败</b>\n\n{}",
                                escape_html(&e.to_string())
                            );
                            let _ = self
                                .tg
                                .deliver_rich_card_ref(
                                    m.chat.id,
                                    &err_html,
                                    None,
                                    None,
                                    Some(&card_ref),
                                    &SendOptions {
                                        topic_id: m.message_thread_id,
                                        reply_markup: Some(InlineKeyboardMarkup::single_row(vec![
                                            InlineButton::callback("返回群管理", "gm:cancel"),
                                        ])),
                                        ..Default::default()
                                    },
                                    compat,
                                )
                                .await;
                        }
                    }
                }
                return;
            }
        }

        // 3d. Solitaire join (`sl:<token>` / legacy `sj:`) & custom join (`slc:<token>` / legacy `sjc:`)
        if let Some(tok) = data
            .strip_prefix("sl:")
            .or_else(|| data.strip_prefix("sj:"))
        {
            let en = self.is_en().await;
            let action = self.interactions.lock().await.callbacks.get(tok).cloned();
            if let Some(PendingCallbackAction::SolitaireJoin {
                to_wxid,
                new_msg_id,
                title,
            }) = action
            {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en { "WeChat is not logged in" } else { "微信未登录" }),
                            true,
                        )
                        .await;
                    return;
                };
                let Some(source) = msg else {
                    return;
                };
                if !self.bound_target(source, &to_wxid).await {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "This solitaire belongs to a different binding."
                            } else {
                                "接龙所属会话已改变，未参与"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                let entry =
                    resolve_self_solitaire_entry(self.store.as_ref(), &wxid, &to_wxid).await;
                if entry.trim().is_empty() {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Could not resolve your WeChat nickname; cancelled before sending."
                            } else {
                                "没取到你的微信昵称，已在发送前停下。"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                match self
                    .wx
                    .send_solitaire_join(&wxid, &to_wxid, &entry, &new_msg_id)
                    .await
                {
                    wechat_pad::SolitaireOutcome::Joined {
                        title: updated_title,
                        new_msg_id: updated_id,
                    } => {
                        if let Some(m) = msg {
                            if let Some(updated) = updated_title {
                                self.send_solitaire_update(
                                    m.chat.id,
                                    m.message_thread_id,
                                    &to_wxid,
                                    &updated,
                                    updated_id.as_deref().unwrap_or(&new_msg_id),
                                )
                                .await;
                            } else {
                                let joined_msg = if en {
                                    format!(
                                        "Joined solitaire \"{}\": <b>{}</b>",
                                        escape_html(&title),
                                        escape_html(&entry)
                                    )
                                } else {
                                    format!(
                                        "已参与接龙「{}」：<b>{}</b>",
                                        escape_html(&title),
                                        escape_html(&entry)
                                    )
                                };
                                let _ = self
                                    .tg
                                    .send_message(
                                        m.chat.id,
                                        &joined_msg,
                                        &SendOptions {
                                            topic_id: m.message_thread_id,
                                            ..Default::default()
                                        },
                                    )
                                    .await;
                            }
                        }
                    }
                    wechat_pad::SolitaireOutcome::Rejected { reason } => {
                        if let Some(m) = msg {
                            let rej_msg = if en {
                                format!("Rejected by WeChat: {}", escape_html(&reason))
                            } else {
                                format!("微信没有接受：{}", escape_html(&reason))
                            };
                            let _ = self
                                .tg
                                .send_message(
                                    m.chat.id,
                                    &rej_msg,
                                    &SendOptions {
                                        topic_id: m.message_thread_id,
                                        ..Default::default()
                                    },
                                )
                                .await;
                        }
                    }
                    wechat_pad::SolitaireOutcome::Unknown => {
                        if let Some(m) = msg {
                            let _ = self
                                .tg
                                .send_message(
                                    m.chat.id,
                                    if en {
                                        "No confirmation from WeChat. Please check in the WeChat client."
                                    } else {
                                        "没收到微信确认，请到微信看一眼。"
                                    },
                                    &SendOptions {
                                        topic_id: m.message_thread_id,
                                        ..Default::default()
                                    },
                                )
                                .await;
                        }
                    }
                }
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "This button has expired. Please tap the button on the solitaire message again."
                    } else {
                        "这个按钮过期了，请重新点接龙消息上的按钮。"
                    }),
                    true,
                )
                .await;
            return;
        }
        if let Some(tok) = data
            .strip_prefix("slc:")
            .or_else(|| data.strip_prefix("sjc:"))
        {
            let en = self.is_en().await;
            let action = self.interactions.lock().await.callbacks.get(tok).cloned();
            if let (
                Some(PendingCallbackAction::SolitaireJoin {
                    to_wxid,
                    new_msg_id,
                    title,
                }),
                Some(m),
            ) = (action, msg)
            {
                if !self.bound_target(m, &to_wxid).await {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "This solitaire belongs to a different binding."
                            } else {
                                "接龙所属会话已改变，未参与"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                self.interactions.lock().await.set_pending_prompt(
                    (m.chat.id, m.message_thread_id),
                    PendingTextPrompt::SolitaireJoinCustom {
                        to_wxid,
                        new_msg_id,
                        title: title.clone(),
                    },
                );
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                let _ = self
                    .tg
                    .send_message(
                        m.chat.id,
                        if en {
                            "Send your solitaire entry to submit."
                        } else {
                            "请输入接龙内容，发送即提交。"
                        },
                        &SendOptions {
                            topic_id: m.message_thread_id,
                            reply_to_message_id: Some(m.message_id),
                            force_reply: true,
                            ..Default::default()
                        },
                    )
                    .await;
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "This button has expired. Please tap the button on the solitaire message again."
                    } else {
                        "这个按钮过期了，请重新点接龙消息上的按钮。"
                    }),
                    true,
                )
                .await;
            return;
        }

        // 4. Group management prompts (`gm:at|refresh|rename|remark|nick|announce|quit|fremark:<room_wxid>`)
        if let Some(rest) = data.strip_prefix("gm:")
            && let Some((action, token)) = rest.split_once(':')
            && let Some(m) = msg
        {
            let Some(binding) = self.resolve_group_session(token, m).await else {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some("群管理菜单已过期或绑定已变化，请重新发送 /group。"),
                        true,
                    )
                    .await;
                return;
            };
            if action == "cancel" {
                {
                    let mut inter = self.interactions.lock().await;
                    inter.command_prompts.remove(&(m.chat.id, m.message_thread_id));
                    inter.clear_pending_prompt(&(m.chat.id, m.message_thread_id));
                }
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("已取消"), false)
                    .await;
                let card_ref = m.card_ref(Some(cb.from.id));
                self.show_group_panel_card_ref(
                    m.chat.id,
                    m.message_thread_id,
                    Some(&card_ref),
                    None,
                )
                .await;
                return;
            }
            if binding.is_room == (action == "fremark") {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("当前会话不支持此操作"), true)
                    .await;
                return;
            }
            let room_wxid = binding.wxid.as_str();
            if action == "at" || action == "invite" {
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                let edit_ref = (action == "invite").then(|| m.card_ref(Some(cb.from.id)));
                self.run_extra_with_ref(
                    m,
                    if action == "at" { "/at" } else { "/invite" },
                    "",
                    false,
                    edit_ref.as_ref(),
                )
                .await;
                return;
            }
            if action == "refresh" {
                let Some(account) = self.active_wxid().await else {
                    let en = self.is_en().await;
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en { "Please log in to WeChat first" } else { "请先登录微信" }),
                            true,
                        )
                        .await;
                    return;
                };
                let mut updated = false;
                if let Ok((_, rooms)) = self
                    .wx
                    .get_contact_details(&account, &[room_wxid.to_string()])
                    .await
                    && let Some(room) = rooms.iter().find(|r| r.chatroom_id == room_wxid)
                {
                    updated = self.store.upsert_room(room).await.is_ok();
                    if let Ok(Some(mut binding)) =
                        self.store.get_binding_by_tg(m.chat.id, m.message_thread_id).await
                    {
                        let formatted = self
                            .group_title(true, &room.name, &room.remark, &room.chatroom_id)
                            .await;
                        if !formatted.trim().is_empty() && binding.title != formatted {
                            binding.title = formatted;
                            binding.updated_at = Utc::now().timestamp();
                            let _ = self.store.update_binding(&binding).await;
                        }
                    }
                }
                let member_count = if let Ok((members, _)) = self
                    .wx
                    .get_chatroom_members_with_avatars(&account, room_wxid)
                    .await
                {
                    let cnt = members.len();
                    if self.store.upsert_room_members(&members).await.is_ok() {
                        Some(cnt)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let status = if let Some(cnt) = member_count {
                    format!("<i>已从微信同步最新群信息（群成员 {cnt} 人）</i>")
                } else if updated {
                    "<i>已刷新群信息</i>".to_string()
                } else {
                    "<i>部分群信息未能刷新，可能仍显示缓存。</i>".to_string()
                };
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("已刷新"), false)
                    .await;
                self.show_group_panel_card(
                    m.chat.id,
                    m.message_thread_id,
                    Some(m.message_id),
                    Some(&status),
                )
                .await;
                return;
            }
            if action == "quit" {
                let title = self
                    .store
                    .get_room(room_wxid)
                    .await
                    .ok()
                    .flatten()
                    .map(|r| r.display_name().to_string())
                    .unwrap_or_else(|| room_wxid.to_string());
                let qg_token = self.interactions.lock().await.register_callback(
                    PendingCallbackAction::QuitGroupConfirm {
                        room_wxid: room_wxid.into(),
                        title: title.clone(),
                    },
                );
                let kb = InlineKeyboardMarkup::single_row(vec![
                    InlineButton::callback("⚠️ 确认退出群聊", format!("qg:{qg_token}"))
                        .with_style("danger"),
                    InlineButton::callback("❌ 取消并返回", format!("gm:cancel:{token}")),
                ]);
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("请再次确认退出群聊"), false)
                    .await;
                let confirm_html = format!(
                    "<b>⚠️ 确认退出微信群聊？</b>\n\n目标群聊：<b>{}</b>\n微信群 ID：<code>{}</code>\n\n<i>退出后将无法再接收该群消息且不可撤销；本地绑定关系会同步解除，Telegram 已有历史记录不会被删除。</i>",
                    escape_html(&title),
                    escape_html(room_wxid)
                );
                let card_ref = m.card_ref(Some(cb.from.id));
                let compat =
                    self.compatible_display(m.chat.id).await || !self.cfg.rich_messages_enabled;
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        m.chat.id,
                        &confirm_html,
                        None,
                        None,
                        Some(&card_ref),
                        &SendOptions {
                            topic_id: m.message_thread_id,
                            reply_markup: Some(kb),
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
                return;
            }
            let Some(account) = self.active_wxid().await else {
                let en = self.is_en().await;
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en { "Please log in to WeChat first" } else { "请先登录微信" }),
                        true,
                    )
                    .await;
                return;
            };
            if matches!(action, "rename" | "announce") {
                let live_meta = self.wx.get_chatroom_meta(&account, room_wxid).await.ok();
                if let Some(ref meta) = live_meta
                    && !meta.owner_wxid.trim().is_empty()
                {
                    let _ = self
                        .store
                        .set_kv(&format!("room-owner:{room_wxid}"), meta.owner_wxid.trim())
                        .await;
                }
                let cached_owner = self
                    .store
                    .get_kv(&format!("room-owner:{room_wxid}"))
                    .await
                    .ok()
                    .flatten();
                let live_owner_known = live_meta
                    .as_ref()
                    .is_some_and(|meta| !meta.owner_wxid.trim().is_empty());
                let is_admin = live_meta
                    .as_ref()
                    .is_some_and(|meta| meta.is_admin || meta.owner_wxid == account)
                    || (!live_owner_known
                        && cached_owner.as_deref() == Some(account.as_str()));
                if !is_admin {
                    let alert = if action == "rename" {
                        "权限不足：仅群主或群管理员可以修改群名称"
                    } else {
                        "权限不足：仅群主或群管理员可以修改群公告"
                    };
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some(alert), true)
                        .await;
                    return;
                }
            }
            let (command, prompt_title, prompt_body) = match action {
                "remark" => (
                    "/remark",
                    "✏️ 修改群备注",
                    "请直接发送新的群备注（发送 <code>-</code> 清空，仅自己可见）。",
                ),
                "fremark" => (
                    "/remark",
                    "✏️ 修改好友备注",
                    "请直接发送新的好友备注（发送 <code>-</code> 清空备注）。",
                ),
                "nick" => (
                    "/nick",
                    "🪪 修改我的群昵称",
                    "请直接发送你在本群内的新昵称（发送 <code>-</code> 清空自定义昵称）。",
                ),
                "rename" => (
                    "/rename",
                    "🏷 修改群实际名称",
                    "请直接发送新的微信群实际名称（仅群主/管理员可操作）。",
                ),
                "announce" => (
                    "/announce",
                    "📢 修改群公告",
                    "请直接发送新的群公告内容（发送 <code>-</code> 清空，仅群主/管理员可操作）。",
                ),
                _ => {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("未知操作"), true)
                        .await;
                    return;
                }
            };
            let card_ref = m.card_ref(Some(cb.from.id));
            let target_label = if !binding.title.trim().is_empty() {
                binding.title.trim().to_string()
            } else {
                room_wxid.to_string()
            };
            let scope = (m.chat.id, m.message_thread_id);
            {
                let mut state = self.interactions.lock().await;
                state.clear_pending_prompt(&scope);
                state.pending_mentions.remove(&scope);
                state.command_prompts.insert(
                    scope,
                    crate::commands::extra::CommandPrompt {
                        command: command.into(),
                        subject: None,
                        account,
                        binding: Some(binding.wxid.clone()),
                        created: std::time::Instant::now(),
                        panel_ref: Some(card_ref.clone()),
                    },
                );
            }
            let prompt_html = format!(
                "<b>{prompt_title}</b>\n\n{prompt_body}\n\n<i>目标{}：{}</i>",
                if binding.is_room { "群" } else { "好友" },
                escape_html(&target_label)
            );
            let kb = InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                "❌ 取消并返回",
                format!("gm:cancel:{token}"),
            )]);
            let compat =
                self.compatible_display(m.chat.id).await || !self.cfg.rich_messages_enabled;
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &prompt_html,
                    None,
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        topic_id: m.message_thread_id,
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("请在输入框发送新内容"), false)
                .await;
            return;
        }

        if let Some(rest) = data.strip_prefix("op:") {
            Box::pin(self.handle_card(&cb, rest)).await;
            return;
        }
        if let Some(tok) = data.strip_prefix("atx:") {
            if self
                .interactions
                .lock()
                .await
                .callbacks
                .remove(tok)
                .is_none()
            {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("原操作已失效。"), false)
                    .await;
                return;
            }
            if let Some(m) = msg {
                let _ = self.tg.dismiss_rich_card(m, Some(cb.from.id), None).await;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("已取消"), false)
                .await;
            return;
        }

        let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
    }

    /// Handles `@bot #` (list recent rooms) and `@bot #<index>` (list room members) inline queries.
    pub async fn handle_inline_query(self: &Arc<Self>, iq: TgInlineQuery) {
        let owner_id = self.owner_id();
        if owner_id <= 0 || iq.from.id != owner_id {
            let _ = self.tg.answer_inline_query(&iq.id, &[], 5, true).await;
            return;
        }
        let q = iq.query.trim();
        let mut results: Vec<InlineQueryResultArticle> = Vec::new();

        if let Some(rest) = q.strip_prefix('#') {
            let mut rooms = self.store.list_rooms(None, 50).await.unwrap_or_default();
            // Sort rooms by most recent message activity
            if let Ok(convs) = self.store.list_inbox_conversations(None, 200).await {
                let ts_map: HashMap<String, i64> = convs
                    .into_iter()
                    .map(|c| (c.wxid, c.last_timestamp))
                    .collect();
                rooms.sort_by(|a, b| {
                    let ta = ts_map.get(&a.chatroom_id).copied().unwrap_or(0);
                    let tb = ts_map.get(&b.chatroom_id).copied().unwrap_or(0);
                    tb.cmp(&ta)
                });
            }
            rooms.truncate(30);
            if let Some((idx_part, filter)) =
                rest.split_once(char::is_whitespace).or(Some((rest, "")))
                && let Ok(num) = idx_part.parse::<usize>()
                && num >= 1
                && let Some(room) = rooms.get(num - 1)
            {
                let members = self
                    .store
                    .list_room_members(&room.chatroom_id)
                    .await
                    .unwrap_or_default();
                let filter_lower = filter.trim().to_ascii_lowercase();
                for (i, m) in members.iter().enumerate() {
                    let name = m.best_name();
                    if !filter_lower.is_empty()
                        && !name.to_ascii_lowercase().contains(&filter_lower)
                    {
                        continue;
                    }
                    results.push(InlineQueryResultArticle {
                        id: format!("m_{i}"),
                        title: format!("@{name}"),
                        description: Some(room.display_name().to_string()),
                        message_text_html: format!("@{}", escape_html(name)),
                        reply_markup: None,
                    });
                    if results.len() >= 25 {
                        break;
                    }
                }
            } else {
                let kw = rest.trim().to_ascii_lowercase();
                for (i, r) in rooms.iter().enumerate() {
                    let title = r.display_name();
                    if !kw.is_empty() && !title.to_ascii_lowercase().contains(&kw) {
                        continue;
                    }
                    results.push(InlineQueryResultArticle {
                        id: format!("r_{i}"),
                        title: format!("#{} {}", i + 1, title),
                        description: Some(format!("{} 位成员", r.member_count)),
                        message_text_html: format!("<b>{}</b>", escape_html(title)),
                        reply_markup: Some(InlineKeyboardMarkup::single_row(vec![
                            InlineButton::switch_inline_current(
                                "选择群成员",
                                format!("#{} ", i + 1),
                            ),
                        ])),
                    });
                    if results.len() >= 20 {
                        break;
                    }
                }
            }
        } else {
            let rooms = self
                .store
                .list_rooms((!q.is_empty()).then_some(q), 15)
                .await
                .unwrap_or_default();
            for (i, r) in rooms.iter().enumerate() {
                results.push(InlineQueryResultArticle {
                    id: format!("q_{i}"),
                    title: r.display_name().to_string(),
                    description: Some(r.chatroom_id.clone()),
                    message_text_html: format!("<b>{}</b>", escape_html(r.display_name())),
                    reply_markup: None,
                });
            }
        }

        let _ = self.tg.answer_inline_query(&iq.id, &results, 5, true).await;
    }

    async fn handle_command(self: &Arc<Self>, msg: &TgMessage, raw: &str) {
        let mut parts = raw.trim().splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("").split('@').next().unwrap_or("");
        let arg = parts.next().unwrap_or("").trim();
        let opts = SendOptions {
            topic_id: msg.message_thread_id,
            reply_to_message_id: Some(msg.message_id),
            ..Default::default()
        };

        let _route_guard = if matches!(
            cmd,
            "/revoke"
                | "/join"
                | "/solitaire"
                | "/rename"
                | "/remark"
                | "/nick"
                | "/announce"
                | "/at"
                | "/invite"
                | "/group"
                | "/message"
                | "/forward"
                | "/forwardothers"
                | "/quitgroup"
        ) {
            Some(self.group_create_lock.read().await)
        } else {
            None
        };
        let reply_text = match cmd {
            "/start" | "/help" => {
                if cmd == "/start" && self.welcome(msg).await {
                    return;
                }
                crate::commands::welcome::help_for(&self.runtime_cfg.read().await.language)
            }
            "/collect" | "/收藏表情" => {
                let text = match self.collect_reply(msg).await {
                    Ok(Some(t)) => t,
                    Ok(None) => return,
                    Err(e) => crate::commands::collection::sanitize_collection_error(&e),
                };
                let target_id = msg.real_reply().map(|r| r.message_id).unwrap_or(msg.message_id);
                let _ = self
                    .tg
                    .send_message(
                        msg.chat.id,
                        &text,
                        &SendOptions {
                            topic_id: msg.message_thread_id,
                            reply_to_message_id: Some(target_id),
                            disable_link_preview: Some(true),
                            ..Default::default()
                        },
                    )
                    .await;
                return;
            }
            "/cancel" => {
                let (removed_at, removed_cmd, removed_prompt) = {
                    let mut g = self.interactions.lock().await;
                    if msg.chat.kind == "private" && msg.chat.id == self.owner_id() {
                        g.tg_auth_state = None;
                    }
                    let pending_at = g
                        .pending_mentions
                        .remove(&(msg.chat.id, msg.message_thread_id));
                    let cmd_prompt = g
                        .command_prompts
                        .remove(&(msg.chat.id, msg.message_thread_id));
                    g.command_cards.retain(|_, card| !card.belongs_to(msg));
                    let text_prompt = g
                        .take_pending_prompt(&(msg.chat.id, msg.message_thread_id));
                    (pending_at, cmd_prompt, text_prompt)
                };
                if let Some(ref at) = removed_at
                    && let Some(ref panel_ref) = at.panel_ref
                {
                    let _ = self.tg.delete_card_by_ref(panel_ref).await;
                }
                if let Some(ref cp) = removed_cmd
                    && let Some(ref panel_ref) = cp.panel_ref
                {
                    self.show_group_panel_card_ref(
                        msg.chat.id,
                        msg.message_thread_id,
                        Some(panel_ref),
                        None,
                    )
                    .await;
                    return;
                }
                if let Some(
                    PendingTextPrompt::BlacklistAdd { panel_msg_id }
                    | PendingTextPrompt::BlacklistSearch { panel_msg_id }
                    | PendingTextPrompt::BlacklistEditNote { panel_msg_id, .. }
                    | PendingTextPrompt::BlacklistEditName { panel_msg_id, .. },
                ) = removed_prompt
                {
                    self.show_blacklist_card(msg.chat.id, msg.message_thread_id, panel_msg_id)
                        .await;
                    return;
                }
                if removed_at.is_some() {
                    "已取消 @ 群成员。".into()
                } else if let Some(cp) = removed_cmd {
                    match cp.command.as_str() {
                        "/remark" => "已取消修改备注。".into(),
                        "/nick" => "已取消修改群内昵称。".into(),
                        "/follow" => "已取消扫码关注。".into(),
                        _ => "已取消当前操作。".into(),
                    }
                } else {
                    "已取消当前操作。".into()
                }
            }
            "/settings" => {
                let cfg = self.runtime_cfg.read().await.clone();
                let (html, rich_html, kb) = render_settings_card(&cfg);
                let compat =
                    self.compatible_display(msg.chat.id).await || !self.cfg.rich_messages_enabled;
                let _ = self
                    .tg
                    .deliver_rich_card(
                        msg.chat.id,
                        &html,
                        Some(&rich_html),
                        None,
                        None,
                        &SendOptions {
                            topic_id: msg.message_thread_id,
                            reply_markup: Some(kb),
                            ephemeral_user_id: msg.from.as_ref().map(|u| u.id),
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
                return;
            }
            "/sync" => {
                self.handle_sync_command(msg, arg).await;
                return;
            }
            "/info" | "/member" => {
                if self.active_wxid().await.is_none() {
                    let en = self.is_en().await;
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Please log in to WeChat first."
                            } else {
                                "请先登录微信"
                            },
                            &opts,
                        )
                        .await;
                    return;
                }
                let Ok(Some(b)) = self
                    .store
                    .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                    .await
                else {
                    let en = self.is_en().await;
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "This chat or topic is not bound to any WeChat contact or group."
                            } else {
                                "当前群组或话题没有绑定微信联系人或微信群。"
                            },
                            &opts,
                        )
                        .await;
                    return;
                };
                if b.is_room {
                    self.show_directory_page(
                        msg.chat.id,
                        msg.from.as_ref().map(|u| u.id).unwrap_or(0),
                        msg.message_thread_id,
                        DirectoryKind::Gm,
                        arg,
                        1,
                        None,
                        self.is_compat_mode(msg.chat.id).await,
                        Some(b.wxid),
                        Some(b.title),
                        None,
                    )
                    .await;
                } else {
                    self.show_contact_detail_card(
                        msg.chat.id,
                        msg.message_thread_id,
                        &b.wxid,
                        Some(&b.title),
                        None,
                        None,
                        None,
                    )
                    .await;
                }
                return;
            }
            "/members" => {
                if self.active_wxid().await.is_none() {
                    let en = self.is_en().await;
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Please log in to WeChat first."
                            } else {
                                "请先登录微信"
                            },
                            &opts,
                        )
                        .await;
                    return;
                }
                let user_id = msg.from.as_ref().map(|u| u.id).unwrap_or(0);
                let compat = self.is_compat_mode(msg.chat.id).await;
                // Bare `/members` inside a bound WeChat group lists that group's members;
                // `/members <query>` switches to cross-group picker (`DirectoryKind::Gr`, matching `v6`).
                if arg.trim().is_empty()
                    && msg.chat.id < 0
                    && let Ok(Some(b)) = self
                        .store
                        .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                        .await
                    && b.is_room
                {
                    self.show_directory_page(
                        msg.chat.id,
                        user_id,
                        msg.message_thread_id,
                        DirectoryKind::Gm,
                        arg,
                        1,
                        None,
                        compat,
                        Some(b.wxid),
                        Some(b.title),
                        None,
                    )
                    .await;
                } else {
                    let q = arg.trim();
                    let matched_rooms = if !q.is_empty() {
                        self.store.list_rooms(Some(q), 20).await.unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    if !q.is_empty() && matched_rooms.is_empty() {
                        let q_low = q.to_ascii_lowercase();
                        let all_rooms = self.store.list_rooms(None, 500).await.unwrap_or_default();
                        let mut lines: Vec<String> = Vec::new();
                        for r in all_rooms {
                            if lines.len() >= 30 {
                                break;
                            }
                            let members = self
                                .store
                                .list_room_members(&r.chatroom_id)
                                .await
                                .unwrap_or_default();
                            for m in members {
                                let best = m.best_name();
                                if best.to_ascii_lowercase().contains(&q_low)
                                    || m.nickname.to_ascii_lowercase().contains(&q_low)
                                    || m.wxid.to_ascii_lowercase().contains(&q_low)
                                {
                                    lines.push(format!(
                                        "• <b>{}</b> (<code>{}</code>) — {}",
                                        escape_html(best),
                                        escape_html(&m.wxid),
                                        escape_html(r.display_name()),
                                    ));
                                    if lines.len() >= 30 {
                                        break;
                                    }
                                }
                            }
                        }
                        if !lines.is_empty() {
                            let html = format!(
                                "<b>跨群成员搜索</b>（<code>{}</code>，共 {} 条）\n\n{}",
                                escape_html(q),
                                lines.len(),
                                lines.join("\n")
                            );
                            let _ = self
                                .tg
                                .deliver_rich_card_ref(
                                    msg.chat.id,
                                    &html,
                                    None,
                                    None,
                                    None,
                                    &opts,
                                    compat,
                                )
                                .await;
                            return;
                        }
                    }
                    self.show_directory_page(
                        msg.chat.id,
                        user_id,
                        msg.message_thread_id,
                        DirectoryKind::Gr,
                        arg,
                        1,
                        None,
                        compat,
                        None,
                        None,
                        None,
                    )
                    .await;
                }
                return;
            }
            "/group" => {
                if !arg.is_empty() {
                    let (sub, rest) = arg
                        .split_once(char::is_whitespace)
                        .map(|(a, b)| (a.trim(), b.trim()))
                        .unwrap_or((arg.trim(), ""));
                    match sub.to_ascii_lowercase().as_str() {
                        "invite" | "邀请" => {
                            self.run_extra(msg, "/invite", rest, false).await;
                            return;
                        }
                        "announce" | "公告" => {
                            self.run_extra(msg, "/announce", rest, false).await;
                            return;
                        }
                        "remark" | "备注" => {
                            self.run_extra(msg, "/remark", rest, false).await;
                            return;
                        }
                        "name" | "rename" | "群名" => {
                            self.run_extra(msg, "/rename", rest, false).await;
                            return;
                        }
                        "nick" | "群昵称" => {
                            self.run_extra(msg, "/nick", rest, false).await;
                            return;
                        }
                        "quit" | "退群" | "退出" => {
                            if let Ok(Some(b)) = self
                                .store
                                .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                                .await
                                && b.is_room
                            {
                                let qg_token = self.interactions.lock().await.register_callback(
                                    PendingCallbackAction::QuitGroupConfirm {
                                        room_wxid: b.wxid.clone(),
                                        title: b.title.clone(),
                                    },
                                );
                                let kb = InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback(
                                        "⚠️ 确认退出群聊",
                                        format!("qg:{qg_token}"),
                                    )
                                    .with_style("danger"),
                                    InlineButton::callback("取消", "gm:cancel"),
                                ]);
                                let html = format!(
                                    "<b>⚠️ 确认退出微信群聊？</b>\n\n目标群聊：<b>{}</b>\n微信群 ID：<code>{}</code>\n\n<i>退出后将无法再接收该群消息且不可撤销；本地绑定关系会同步解除，Telegram 已有历史记录不会被删除。</i>",
                                    escape_html(&b.title),
                                    escape_html(&b.wxid)
                                );
                                let compat = self.compatible_display(msg.chat.id).await
                                    || !self.cfg.rich_messages_enabled;
                                let _ = self
                                    .tg
                                    .deliver_rich_card(
                                        msg.chat.id,
                                        &html,
                                        None,
                                        None,
                                        None,
                                        &SendOptions {
                                            topic_id: msg.message_thread_id,
                                            reply_markup: Some(kb),
                                            ..Default::default()
                                        },
                                        compat,
                                    )
                                    .await;
                                return;
                            }
                            let _ = self
                                .tg
                                .send_message(msg.chat.id, "当前会话尚未绑定微信群。", &opts)
                                .await;
                            return;
                        }
                        _ => {}
                    }
                }
                self.show_group_panel_card(msg.chat.id, msg.message_thread_id, None, None)
                    .await;
                return;
            }
            "/message" => {
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                if msg.chat.id >= 0 {
                    if en {
                        "Only supported in groups"
                    } else {
                        "仅支持群组中使用"
                    }
                    .into()
                } else if let Ok(Some(b)) = self
                    .store
                    .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                    .await
                {
                    let (html, rich_html, kb) = render_receive_status_card(
                        b.enabled,
                        &crate::commands::guard::toggle_key(&b),
                        en,
                    );
                    let compat = self.compatible_display(msg.chat.id).await
                        || !self.cfg.rich_messages_enabled;
                    let _ = self
                        .tg
                        .deliver_rich_card(
                            msg.chat.id,
                            &html,
                            Some(&rich_html),
                            None,
                            None,
                            &SendOptions {
                                topic_id: msg.message_thread_id,
                                reply_markup: Some(kb),
                                ephemeral_user_id: msg.from.as_ref().map(|u| u.id),
                                ..Default::default()
                            },
                            compat,
                        )
                        .await;
                    return;
                } else {
                    if en {
                        "This group is not bound yet"
                    } else {
                        "该群组暂未绑定"
                    }
                    .into()
                }
            }
            "/forward" => {
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                if msg.chat.id >= 0 {
                    if en {
                        "Only supported in groups"
                    } else {
                        "仅支持群组中使用"
                    }
                    .into()
                } else if let Ok(Some(b)) = self
                    .store
                    .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                    .await
                {
                    let (html, rich_html, kb) = render_forward_status_card(
                        b.forward_others,
                        &crate::commands::guard::toggle_key(&b),
                        en,
                    );
                    let compat = self.is_compat_mode(msg.chat.id).await;
                    let _ = self
                        .tg
                        .deliver_rich_card(
                            msg.chat.id,
                            &html,
                            Some(&rich_html),
                            None,
                            None,
                            &SendOptions {
                                topic_id: msg.message_thread_id,
                                reply_markup: Some(kb),
                                ephemeral_user_id: msg.from.as_ref().map(|u| u.id),
                                ..Default::default()
                            },
                            compat,
                        )
                        .await;
                    return;
                } else {
                    if en {
                        "This group is not bound yet"
                    } else {
                        "该群组暂未绑定"
                    }
                    .into()
                }
            }
            "/display" => {
                let en = self
                    .runtime_cfg
                    .read()
                    .await
                    .language
                    .starts_with("en");
                let mut policy = match bridge_webui::display_policy(self.store.as_ref()).await {
                    Ok(v) => v,
                    Err(_) => {
                        let err_msg = if en {
                            "Could not read display settings; no changes were made."
                        } else {
                            "无法读取展示配置，未作更改。"
                        };
                        let _ = self.tg.send_message(msg.chat.id, err_msg, &opts).await;
                        return;
                    }
                };
                let usage = "/display auto | compatible | enhanced | inherit\n/display global auto | compatible | enhanced | inherit";
                let tokens: Vec<&str> = arg.split_whitespace().collect();
                if !tokens.is_empty() {
                    let is_global = tokens[0].eq_ignore_ascii_case("global");
                    let mode_raw = if is_global {
                        tokens.get(1).copied().unwrap_or("")
                    } else {
                        tokens[0]
                    };
                    let mode = mode_raw.to_ascii_lowercase();
                    let expected_len = if is_global { 2 } else { 1 };
                    if tokens.len() != expected_len
                        || !matches!(
                            mode.as_str(),
                            "auto" | "compatible" | "enhanced" | "inherit"
                        )
                    {
                        let _ = self.tg.send_message(msg.chat.id, usage, &opts).await;
                        return;
                    }
                    if is_global {
                        policy["global"] = serde_json::json!(mode.as_str());
                    } else if let Some(chats) =
                        policy.get_mut("chats").and_then(|v| v.as_object_mut())
                    {
                        if mode == "inherit" {
                            chats.remove(&msg.chat.id.to_string());
                        } else {
                            chats.insert(msg.chat.id.to_string(), serde_json::json!(mode));
                        }
                    }
                    policy["revision"] =
                        serde_json::json!(Utc::now().timestamp_millis().to_string());
                    if bridge_webui::save_display_policy(self.store.as_ref(), &policy)
                        .await
                        .is_err()
                    {
                        let err_msg = if en {
                            "Could not save display settings. Previous settings remain active."
                        } else {
                            "展示设置保存失败，仍使用原设置。"
                        };
                        let _ = self.tg.send_message(msg.chat.id, err_msg, &opts).await;
                        return;
                    }
                }
                let effective_mode = self.resolve_display_mode(msg.chat.id).await.as_str();
                let rich = self.cfg.rich_messages_enabled
                    && !self.compatible_display(msg.chat.id).await
                    && !self.tg.is_rich_rejected(msg.chat.id);
                let owner_premium = match &self.user_mtproto {
                    Some(u) => u.is_self_premium().await,
                    None => None,
                }
                .or_else(|| {
                    self.interactions
                        .try_lock()
                        .ok()
                        .and_then(|g| g.owner_is_premium)
                });
                let owner_label = match (owner_premium, en) {
                    (Some(true), true) => "Premium",
                    (Some(true), false) => "Premium",
                    (Some(false), true) => "non-Premium",
                    (Some(false), false) => "非会员",
                    (None, true) => "unknown",
                    (None, false) => "未知",
                };
                let emoji_enabled_cfg = bridge_webui::v6_setting(
                    self.store.as_ref(),
                    "WECHAT_CUSTOM_EMOJI_ENABLED",
                )
                .await
                .ok()
                .flatten()
                .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no"))
                .unwrap_or(true);
                let emoji_label = if !emoji_enabled_cfg
                    || self.compatible_display(msg.chat.id).await
                    || self.tg.is_custom_emoji_rejected(msg.chat.id)
                {
                    if en { "unsupported" } else { "当前不支持" }
                } else if self.tg.is_custom_emoji_confirmed(msg.chat.id) {
                    if en { "supported" } else { "已确认支持" }
                } else if en {
                    "unknown"
                } else {
                    "尚未确认"
                };
                let text = if en {
                    format!(
                        "Display mode: {effective_mode}\nConfigured owner: {owner_label}\nCustom emoji capability: {emoji_label}\nRich layout: {}\nAuto enables rich layouts and ephemeral prompts with automatic fallback on rejection; custom emoji adapts to delivery results. Client versions cannot be detected.\n{usage}",
                        if rich { "enabled" } else { "compatible" }
                    )
                } else {
                    format!(
                        "当前会话展示：{effective_mode}\n已绑定主人：{owner_label}\n原生表情能力：{emoji_label}\n富媒体布局：{}\n自动模式默认启用富媒体布局与群内临时卡片（不支持时自动回退）；原生表情按实际发送结果动态识别。手动关闭与 compatible 优先。无法识别接收端版本。\n{usage}",
                        if rich { "增强" } else { "兼容" }
                    )
                };
                let _ = self.tg.send_message(msg.chat.id, &text, &opts).await;
                return;
            }
            "/relogin" => {
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                let candidate_wxid = match self.active_wxid().await {
                    Some(w) => Some(w),
                    None => self
                        .store
                        .get_session()
                        .await
                        .ok()
                        .flatten()
                        .map(|s| s.wxid)
                        .filter(|s| !s.trim().is_empty()),
                };
                if let Some(wxid) = candidate_wxid {
                    match self.wx.twice_auto_auth(&wxid).await {
                        Ok(r) if self.verify_reauth_live(&wxid, &r).await => {
                            *self.active_wxid.write().await = Some(wxid.clone());
                            self.wechat_connected_at.store(
                                Utc::now().timestamp(),
                                std::sync::atomic::Ordering::Relaxed,
                            );
                            crate::notify::wechat_online(true);
                            if let Some(ref wui) = self.webui_state {
                                wui.publish_event(WebUiEvent::StatusChanged {
                                    wechat_logged_in: true,
                                });
                            }
                            let _ = self.wx.enable_auto_heartbeat(&wxid).await;
                            self.send_wechat_login_ready_card(msg.chat.id).await;
                            return;
                        }
                        _ => {
                            *self.active_wxid.write().await = None;
                            let _ = self.store.clear_session().await;
                            crate::notify::wechat_online(false);
                            if let Some(ref wui) = self.webui_state {
                                wui.publish_event(WebUiEvent::StatusChanged {
                                    wechat_logged_in: false,
                                });
                            }
                            let fallback_msg = if en {
                                "Secondary login failed. Clearing stale session and requesting a fresh QR code…"
                            } else {
                                "二次登录失败，正在清理旧会话并重新获取登录二维码…"
                            };
                            let _ = self
                                .tg
                                .send_message(msg.chat.id, fallback_msg, &opts)
                                .await;
                            self.cancel_active_qr_login().await;
                            if let Err(e) = self.start_qr_login(msg.chat.id).await {
                                if en {
                                    format!(
                                        "Failed to fetch login QR code: {}",
                                        escape_html(&e.to_string())
                                    )
                                } else {
                                    format!("获取登录二维码失败：{}", escape_html(&e.to_string()))
                                }
                            } else {
                                return;
                            }
                        }
                    }
                } else if let Err(e) = self.start_qr_login(msg.chat.id).await {
                    if en {
                        format!(
                            "Failed to fetch login QR code: {}",
                            escape_html(&e.to_string())
                        )
                    } else {
                        format!("获取登录二维码失败：{}", escape_html(&e.to_string()))
                    }
                } else {
                    return;
                }
            }
            "/orphans" => {
                if arg.is_empty() {
                    self.show_orphans_card(msg.chat.id, None).await;
                    return;
                }
                self.orphan_groups(msg, arg)
                    .await
                    .unwrap_or_else(|e| escape_html(&e.to_string()))
            }
            "/quit" | "/unbind" => {
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                let delete = cmd == "/quit" || arg.eq_ignore_ascii_case("delete");
                match self.unbind_chat(msg, delete).await {
                    Ok(Some(reply)) => reply,
                    Ok(None) => return,
                    Err(e) => if en {
                        format!("Unbind failed: {}", escape_html(&e.to_string()))
                    } else {
                        format!("未完成解绑：{}", escape_html(&e.to_string()))
                    },
                }
            }
            "/popout" | "/fold" => {
                if arg.is_empty() {
                    let is_fold = cmd == "/fold";
                    let card = if !is_fold {
                        if let Some(tid) = msg.message_thread_id {
                            self.render_topic_switch_card(msg.chat.id, tid).await
                        } else {
                            None
                        }
                    } else if msg.chat.id < 0 && msg.message_thread_id.is_none() {
                        self.render_standalone_switch_card(msg.chat.id).await
                    } else {
                        None
                    };
                    if let Some((html, rich_html, kb)) = card {
                        let compat = self.compatible_display(msg.chat.id).await
                            || !self.cfg.rich_messages_enabled;
                        let _ = self
                            .tg
                            .deliver_rich_card(
                                msg.chat.id,
                                &html,
                                Some(&rich_html),
                                None,
                                None,
                                &SendOptions {
                                    topic_id: msg.message_thread_id,
                                    reply_markup: Some(kb),
                                    ..Default::default()
                                },
                                compat,
                            )
                            .await;
                        return;
                    }
                    if is_fold {
                        if msg.chat.id < 0 && msg.message_thread_id.is_none() {
                            "当前群尚未绑定微信会话。".into()
                        } else {
                            "请在已绑定的独立群内使用 /fold 将该群收进话题；或在话题内使用 /popout 提取为独立群。".into()
                        }
                    } else if msg.message_thread_id.is_some() {
                        "当前话题尚未绑定微信会话。".into()
                    } else {
                        "请在话题群的具体话题内使用 /popout 将该会话提取为独立群；或在独立群内使用 /fold 收入话题。".into()
                    }
                } else {
                    self.switch_route(msg, cmd == "/fold", arg)
                        .await
                        .unwrap_or_else(|e| format!("切换未完成：{}", escape_html(&e.to_string())))
                }
            }
            "/add" | "/follow" | "/location" | "/creategroup" | "/invite" | "/remark" | "/nick"
            | "/at" => {
                self.run_extra(msg, cmd, arg, false).await;
                return;
            }
            "/rename" | "/announce" => {
                self.run_extra(msg, cmd, arg, false).await;
                return;
            }
            "/quitgroup" => {
                if self.active_wxid().await.is_none() {
                    if self.is_en().await {
                        "Please log in to WeChat first".into()
                    } else {
                        "请先登录微信".into()
                    }
                } else if let Ok(Some(b)) = self
                    .store
                    .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                    .await
                    && b.is_room
                    && (b.wxid.ends_with("@chatroom") || b.wxid.ends_with("@im.chatroom"))
                {
                    let token = self.interactions.lock().await.register_callback(
                        PendingCallbackAction::QuitGroupConfirm {
                            room_wxid: b.wxid.clone(),
                            title: b.title.clone(),
                        },
                    );
                    let kb = InlineKeyboardMarkup::single_row(vec![
                        InlineButton::callback("⚠️ 确认退出群聊", format!("qg:{token}"))
                            .with_style("danger"),
                        InlineButton::callback("取消", "gm:cancel"),
                    ]);
                    let confirm_html = format!(
                        "<b>⚠️ 确认退出微信群聊？</b>\n\n目标群聊：<b>{}</b>\n微信群 ID：<code>{}</code>\n\n<i>退出后将无法再接收该群消息且不可撤销；本地绑定关系会同步解除，Telegram 已有历史记录不会被删除。</i>",
                        escape_html(&b.title),
                        escape_html(&b.wxid)
                    );
                    let compat = self.is_compat_mode(msg.chat.id).await;
                    let _ = self
                        .tg
                        .deliver_rich_card_ref(
                            msg.chat.id,
                            &confirm_html,
                            None,
                            None,
                            None,
                            &SendOptions {
                                topic_id: msg.message_thread_id,
                                reply_markup: Some(kb),
                                ..Default::default()
                            },
                            compat,
                        )
                        .await;
                    return;
                } else {
                    "当前会话尚未绑定微信群。".into()
                }
            }
            "/solitaire" => {
                let en = self.is_en().await;
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en { "WeChat is not logged in." } else { "微信未登录。" },
                            &opts,
                        )
                        .await;
                    return;
                };
                let parts_vec: Vec<&str> = arg.split('|').map(str::trim).collect();
                let title = parts_vec.first().copied().unwrap_or("");
                let first = parts_vec.get(1).copied().unwrap_or("");
                let tail = if parts_vec.len() > 2 {
                    let joined = parts_vec[2..].join(" | ");
                    (!joined.trim().is_empty()).then_some(joined)
                } else {
                    None
                };
                if title.is_empty() || first.is_empty() {
                    if en {
                        "Usage: <code>/solitaire Title | First entry | Footer</code>"
                    } else {
                        "用法：<code>/solitaire 标题 | 首条 | 尾注</code>"
                    }
                    .into()
                } else if let Ok(Some(b)) = self
                    .store
                    .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                    .await
                    && b.is_room
                {
                    match self
                        .wx
                        .send_solitaire_create(&wxid, &b.wxid, title, first, tail.as_deref())
                        .await
                    {
                        wechat_pad::SolitaireOutcome::Joined {
                            title: updated_title,
                            new_msg_id,
                        } => {
                            if let Some(updated) = updated_title {
                                self.send_solitaire_update(
                                    msg.chat.id,
                                    msg.message_thread_id,
                                    &b.wxid,
                                    &updated,
                                    new_msg_id.as_deref().unwrap_or(""),
                                )
                                .await;
                                return;
                            }
                            if en {
                                format!("Started solitaire \"<b>{}</b>\".", escape_html(title))
                            } else {
                                format!("已发起接龙「<b>{}</b>」。", escape_html(title))
                            }
                        }
                        wechat_pad::SolitaireOutcome::Rejected { reason } => {
                            if en {
                                format!("Rejected by WeChat: {}", escape_html(&reason))
                            } else {
                                format!("微信没有接受：{}", escape_html(&reason))
                            }
                        }
                        wechat_pad::SolitaireOutcome::Unknown => if en {
                            "No confirmation from WeChat. Please check in the WeChat client."
                        } else {
                            "没收到微信确认，请到微信看一眼。"
                        }
                        .into(),
                    }
                } else {
                    if en {
                        "This command can only be used inside a bound WeChat group chat."
                    } else {
                        "只能在已绑定微信群的群里发起。"
                    }
                    .into()
                }
            }
            "/join" => {
                let en = self.is_en().await;
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en { "WeChat is not logged in." } else { "微信未登录。" },
                            &opts,
                        )
                        .await;
                    return;
                };
                let target = {
                    let mut inter = self.interactions.lock().await;
                    let scope_key = (msg.chat.id, msg.message_thread_id);
                    if !arg.trim().is_empty() {
                        if let Some(PendingTextPrompt::SolitaireJoinCustom {
                            to_wxid,
                            new_msg_id,
                            title,
                        }) = inter.take_pending_prompt(&scope_key)
                        {
                            Some((to_wxid, new_msg_id, title))
                        } else {
                            inter.latest_solitaire.get(&scope_key).cloned()
                        }
                    } else if inter.is_pending_prompt_fresh(&scope_key)
                        && let Some(PendingTextPrompt::SolitaireJoinCustom {
                            to_wxid,
                            new_msg_id,
                            title,
                        }) = inter.pending_prompts.get(&scope_key)
                    {
                        Some((to_wxid.clone(), new_msg_id.clone(), title.clone()))
                    } else {
                        inter.latest_solitaire.get(&scope_key).cloned()
                    }
                };
                let Some((to_wxid, new_msg_id, title)) = target else {
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "No active solitaire found in this chat. Tap the button on a solitaire message first."
                            } else {
                                "还没找到可参与的接龙，请先在接龙消息上点按钮。"
                            },
                            &opts,
                        )
                        .await;
                    return;
                };
                if !self.bound_target(msg, &to_wxid).await {
                    self.stale_command(msg).await;
                    return;
                }
                if arg.is_empty() {
                    self.interactions.lock().await.set_pending_prompt(
                        (msg.chat.id, msg.message_thread_id),
                        PendingTextPrompt::SolitaireJoinCustom {
                            to_wxid,
                            new_msg_id,
                            title,
                        },
                    );
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Send your solitaire entry to submit."
                            } else {
                                "请输入接龙内容，发送即提交。"
                            },
                            &SendOptions {
                                topic_id: msg.message_thread_id,
                                reply_to_message_id: Some(msg.message_id),
                                force_reply: true,
                                ..Default::default()
                            },
                        )
                        .await;
                    return;
                }
                let entry = arg.to_string();
                if entry.trim().is_empty() {
                    if en { "Entry cannot be empty." } else { "内容不能为空。" }.into()
                } else {
                    match self
                        .wx
                        .send_solitaire_join(&wxid, &to_wxid, &entry, &new_msg_id)
                        .await
                    {
                        wechat_pad::SolitaireOutcome::Joined {
                            title: updated_title,
                            new_msg_id: updated_id,
                        } => {
                            if let Some(updated) = updated_title {
                                self.send_solitaire_update(
                                    msg.chat.id,
                                    msg.message_thread_id,
                                    &to_wxid,
                                    &updated,
                                    updated_id.as_deref().unwrap_or(&new_msg_id),
                                )
                                .await;
                                return;
                            }
                            if en {
                                format!(
                                    "Joined solitaire \"{}\": <b>{}</b>",
                                    escape_html(&title),
                                    escape_html(&entry)
                                )
                            } else {
                                format!(
                                    "已参与接龙「{}」：<b>{}</b>",
                                    escape_html(&title),
                                    escape_html(&entry)
                                )
                            }
                        }
                        wechat_pad::SolitaireOutcome::Rejected { reason } => {
                            if en {
                                format!("Rejected by WeChat: {}", escape_html(&reason))
                            } else {
                                format!("微信没有接受：{}", escape_html(&reason))
                            }
                        }
                        wechat_pad::SolitaireOutcome::Unknown => if en {
                            "No confirmation from WeChat. Please check in the WeChat client."
                        } else {
                            "没收到微信确认，请到微信看一眼。"
                        }
                        .into(),
                    }
                }
            }
            "/revoke" => {
                let en = self.is_en().await;
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Please log in to WeChat first"
                            } else {
                                "请先登录微信"
                            },
                            &opts,
                        )
                        .await;
                    return;
                };
                let Some(reply) = msg.real_reply() else {
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Please reply to the message you want to revoke"
                            } else {
                                "请回复需要撤回的消息"
                            },
                            &opts,
                        )
                        .await;
                    return;
                };
                match self
                    .store
                    .find_link_by_tg(msg.chat.id, reply.message_id)
                    .await
                {
                    Ok(Some(link)) => match self.revoke_owned(msg, &wxid, &link, en).await {
                        Ok(()) => if en {
                            "Revoke request sent"
                        } else {
                            "撤回请求已发送"
                        }
                        .into(),
                        Err(e) => if en {
                            format!("Revoke failed: {}", escape_html(&e.to_string()))
                        } else {
                            format!("撤回失败：{}", escape_html(&e.to_string()))
                        },
                    },
                    _ => if en { "Revoke failed" } else { "撤回失败" }.into(),
                }
            }
            "/logout" => {
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Please log in to WeChat first"
                            } else {
                                "请先登录微信"
                            },
                            &opts,
                        )
                        .await;
                    return;
                };
                self.cancel_active_qr_login().await;
                let logout_res = self.wx.logout(&wxid).await;
                let _ = self.store.set_kv("wx-signed-out", "1").await;
                let _ = self.store.clear_session().await;
                *self.active_wxid.write().await = None;
                crate::notify::wechat_online(false);
                if let Some(ref wui) = self.webui_state {
                    wui.publish_event(WebUiEvent::StatusChanged {
                        wechat_logged_in: false,
                    });
                }
                *self.interactions.lock().await = InteractionStore::default();
                match logout_res {
                    Ok(()) => if en {
                        "Logout successful"
                    } else {
                        "退出登录成功"
                    }
                    .into(),
                    Err(e) => if en {
                        format!(
                            "Local WeChat session cleared (server notice: {}). Run /login to sign in again.",
                            escape_html(&e.to_string())
                        )
                    } else {
                        format!(
                            "已清理本地微信会话（服务端提示：{}）。如需重新登录请执行 /login。",
                            escape_html(&e.to_string())
                        )
                    },
                }
            }
            "/ai" => {
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                let compat =
                    self.compatible_display(msg.chat.id).await || !self.cfg.rich_messages_enabled;
                let is_managed_forum = msg.chat.is_forum == Some(true)
                    || self
                        .store
                        .managed_forum_ids()
                        .await
                        .unwrap_or_default()
                        .contains(&msg.chat.id);
                if is_managed_forum {
                    let topic_bound = msg.message_thread_id.is_some()
                        && matches!(
                            self.store
                                .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                                .await,
                            Ok(Some(_))
                        );
                    if !topic_bound {
                        let _ = self
                            .tg
                            .send_message(
                                msg.chat.id,
                                if en {
                                    "Please use /ai inside a bound topic."
                                } else {
                                    "请在已绑定的话题中使用 /ai。"
                                },
                                &opts,
                            )
                            .await;
                        return;
                    }
                }
                if arg.is_empty() || arg.eq_ignore_ascii_case("help") {
                    let html = if en {
                        [
                            "<b>AI</b>",
                            "<code>/ai status</code>",
                            "<code>/ai [extra instruction]</code> — Generate reply suggestions from the current chat context",
                            "<code>/ai -n &lt;count&gt; [extra instruction]</code> / <code>--context &lt;count&gt;</code> — Use a custom context message count (1-200)",
                            "<code>/ai context &lt;count&gt;</code> — Save the default context message count (1-200)",
                            "",
                            "<i>Configure API URL / Key / Model in WebUI Settings → AI &amp; Voice or .env.</i>",
                        ]
                        .join("\n")
                    } else {
                        [
                            "<b>AI</b>",
                            "<code>/ai status</code>",
                            "<code>/ai 你的要求</code> — 结合当前聊天上下文生成回复建议",
                            "<code>/ai -n 20 你的要求</code> / <code>--context 20</code> — 本次临时指定参考上下文条数（1-200）",
                            "<code>/ai context 20</code> — 保存默认参考上下文条数（1-200）",
                            "",
                            "<i>可在 WebUI「设置 → AI 与语音」或 .env 中配置 API URL / Key / Model。</i>",
                        ]
                        .join("\n")
                    };
                    let _ = self
                        .tg
                        .deliver_rich_card_ref(
                            msg.chat.id,
                            &html,
                            None,
                            None,
                            None,
                            &opts,
                            compat,
                        )
                        .await;
                    return;
                }
                if arg.eq_ignore_ascii_case("status") {
                    let api_url = bridge_webui::v6_setting(self.store.as_ref(), "AI_API_URL")
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let api_key = bridge_webui::v6_setting(self.store.as_ref(), "AI_API_KEY")
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let model = bridge_webui::v6_setting(self.store.as_ref(), "AI_MODEL")
                        .await
                        .ok()
                        .flatten()
                        .filter(|v| !v.trim().is_empty())
                        .unwrap_or_else(|| "gpt-4o-mini".into());
                    let ctx_limit = self.effective_ai_context_limit().await;
                    let unset = if en { "Not configured" } else { "未配置" };
                    let configured = if en { "Configured" } else { "已配置" };
                    let html = [
                        "<b>AI Status</b>".to_string(),
                        format!(
                            "API Key：<code>{}</code>",
                            if api_key.trim().is_empty() { unset } else { configured }
                        ),
                        format!(
                            "API URL：<code>{}</code>",
                            escape_html(if api_url.trim().is_empty() {
                                unset
                            } else {
                                api_url.trim()
                            })
                        ),
                        format!("Model：<code>{}</code>", escape_html(model.trim())),
                        format!("Context：<code>{ctx_limit}</code>"),
                    ]
                    .join("\n");
                    let _ = self
                        .tg
                        .deliver_rich_card_ref(
                            msg.chat.id,
                            &html,
                            None,
                            None,
                            None,
                            &opts,
                            compat,
                        )
                        .await;
                    return;
                }
                let (limit, arg) = match self.ai_args(arg, en).await {
                    Ok((0, count)) => {
                        let saved_msg = if en {
                            format!("Default AI context message count saved as {count}")
                        } else {
                            format!("AI 默认上下文消息条数已保存为 {count}")
                        };
                        let _ = self.tg.send_message(msg.chat.id, &saved_msg, &opts).await;
                        return;
                    }
                    Ok(parsed) => parsed,
                    Err(e) => {
                        let _ = self
                            .tg
                            .send_message(msg.chat.id, &escape_html(&e.to_string()), &opts)
                            .await;
                        return;
                    }
                };
                let api_url = bridge_webui::v6_setting(self.store.as_ref(), "AI_API_URL")
                    .await
                    .ok()
                    .flatten()
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_default();
                let api_key = bridge_webui::v6_setting(self.store.as_ref(), "AI_API_KEY")
                    .await
                    .ok()
                    .flatten()
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_default();
                let model = bridge_webui::v6_setting(self.store.as_ref(), "AI_MODEL")
                    .await
                    .ok()
                    .flatten()
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_else(|| "gpt-4o-mini".into());
                if api_url.trim().is_empty() || api_key.trim().is_empty() {
                    if en {
                        "AI is not configured. Please set AI_API_KEY and AI_API_URL in WebUI Settings or .env first"
                    } else {
                        "AI 未配置，请先在 WebUI「设置 → AI 与语音」或 .env 中配置 AI_API_KEY 和 AI_API_URL"
                    }
                    .into()
                } else {
                    let history = if let Ok(Some(b)) = self
                        .store
                        .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                        .await
                    {
                        let fetch_limit = (limit.saturating_mul(3)).clamp(1, 600);
                        let rows = self
                            .store
                            .list_inbox_messages(&b.wxid, None, fetch_limit)
                            .await
                            .unwrap_or_default();
                        let mut filtered: Vec<String> = rows
                            .into_iter()
                            .filter(|m| !m.body.trim_start().starts_with('/'))
                            .filter_map(|m| {
                                let who = if m.direction == "outgoing" {
                                    if en { "Me" } else { "我" }
                                } else {
                                    m.sender_name.as_deref().unwrap_or(&m.direction)
                                };
                                let trimmed = m.body.trim();
                                let content = if !trimmed.is_empty() {
                                    trimmed.chars().take(1000).collect::<String>()
                                } else {
                                    match m.msg_type.as_deref().unwrap_or("") {
                                        "image" => "[图片]".to_string(),
                                        "voice" => "[语音]".to_string(),
                                        "video" => "[视频]".to_string(),
                                        "emoji" => "[表情]".to_string(),
                                        "file" => "[文件]".to_string(),
                                        "location" => "[位置]".to_string(),
                                        "link" => "[链接]".to_string(),
                                        "red_packet" => "[红包]".to_string(),
                                        "transfer" => "[转账]".to_string(),
                                        "channels" => "[视频号]".to_string(),
                                        "mini_app" => "[小程序]".to_string(),
                                        _ => return None,
                                    }
                                };
                                Some(format!("{who}: {content}"))
                            })
                            .collect();
                        let keep = (limit as usize).max(1);
                        if filtered.len() > keep {
                            filtered = filtered.split_off(filtered.len() - keep);
                        }
                        filtered.join("\n")
                    } else {
                        String::new()
                    };
                    let sys_prompt = if en {
                        "You are a concise, natural chat reply assistant. Match the style of 'Me' in the chat history."
                    } else {
                        "你是一个简洁、自然的中文聊天回复助手，请尽量贴合聊天记录中「我」的说话风格。"
                    };
                    let user_prompt = if !history.is_empty() && arg.is_empty() {
                        if en {
                            format!(
                                "Based on the recent chat history below, give 3 short, natural replies I can send directly, one per line without numbering or quotes:\n\n{history}"
                            )
                        } else {
                            format!(
                                "以下是最近的微信聊天记录，请模仿「我」的语气给出 3 条自然、简短可直接发送的回复建议，每条单独一行，不要带编号或引号：\n\n{history}"
                            )
                        }
                    } else if !history.is_empty() {
                        if en {
                            format!(
                                "{arg}\n\nBased on the recent chat history below, give 3 replies I can send directly, one per line without numbering or quotes:\n{history}"
                            )
                        } else {
                            format!(
                                "{arg}\n\n以下是最近聊天记录，请给出 3 条可直接发送的回复建议，每条单独一行，不要带编号或引号：\n{history}"
                            )
                        }
                    } else {
                        arg.to_string()
                    };
                    let placeholder = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Generating reply suggestions..."
                            } else {
                                "正在生成回复建议..."
                            },
                            &opts,
                        )
                        .await
                        .ok()
                        .map(|m| m.message_id);
                    let clean_url = api_url.trim().trim_end_matches('/');
                    let endpoint = if clean_url.ends_with("/chat/completions") {
                        clean_url.to_string()
                    } else {
                        format!("{clean_url}/chat/completions")
                    };
                    let http = reqwest::Client::builder()
                        .timeout(Duration::from_secs(60))
                        .redirect(reqwest::redirect::Policy::none())
                        .build()
                        .unwrap_or_default();
                    let ai_result: Result<serde_json::Value> = async {
                        let send_req = |use_completion_tokens: bool| {
                            let mut payload = serde_json::json!({
                                "model": model,
                                "temperature": 0.7,
                                "messages": [
                                    { "role": "system", "content": sys_prompt },
                                    { "role": "user", "content": user_prompt }
                                ]
                            });
                            if use_completion_tokens {
                                payload["max_completion_tokens"] = serde_json::json!(800);
                            } else {
                                payload["max_tokens"] = serde_json::json!(800);
                            }
                            http.post(&endpoint)
                                .bearer_auth(api_key.trim())
                                .json(&payload)
                                .send()
                        };
                        let mut resp = send_req(false).await?;
                        if resp.status().as_u16() == 400 {
                            let err_body = read_bounded_body(resp, 1024 * 1024).await?;
                            if err_body.contains("max_completion_tokens")
                                || err_body.contains("max_tokens")
                            {
                                resp = send_req(true).await?;
                            } else {
                                anyhow::bail!(
                                    "HTTP 400: {}",
                                    err_body.chars().take(240).collect::<String>()
                                );
                            }
                        }
                        let status = resp.status();
                        let raw_body = read_bounded_body(resp, 1024 * 1024).await?;
                        if !status.is_success() {
                            anyhow::bail!(
                                "HTTP {}: {}",
                                status.as_u16(),
                                raw_body.chars().take(240).collect::<String>()
                            );
                        }
                        Ok(serde_json::from_str::<serde_json::Value>(&raw_body)?)
                    }
                    .await;
                    let final_html = match ai_result {
                        Ok(v) => {
                            let content_val = v.pointer("/choices/0/message/content");
                            let reply_owned = if let Some(s) = content_val.and_then(|c| c.as_str()) {
                                s.trim().to_string()
                            } else if let Some(arr) = content_val.and_then(|c| c.as_array()) {
                                arr.iter()
                                    .filter_map(|p| {
                                        p.get("text")
                                            .and_then(|t| t.as_str())
                                            .or_else(|| p.as_str())
                                    })
                                    .collect::<Vec<_>>()
                                    .join("\n")
                                    .trim()
                                    .to_string()
                            } else {
                                String::new()
                            };
                            let reply = reply_owned.as_str();
                            if reply.is_empty() {
                                if en {
                                    "AI returned empty content."
                                } else {
                                    "AI 未返回文本内容。"
                                }
                                .into()
                            } else {
                                let lines: Vec<String> = reply
                                    .lines()
                                    .map(clean_ai_suggestion)
                                    .filter(|l| !l.is_empty())
                                    .map(|l| format!("<code>{}</code>", escape_html(&l)))
                                    .collect();
                                if lines.is_empty() {
                                    escape_html(reply)
                                } else {
                                    lines.join("\n")
                                }
                            }
                        }
                        Err(e) => {
                            if en {
                                format!("AI reply generation failed: {}", escape_html(&e.to_string()))
                            } else {
                                format!("AI 回复建议生成失败: {}", escape_html(&e.to_string()))
                            }
                        }
                    };
                    let edited = if let Some(pid) = placeholder {
                        self.tg
                            .edit_message_text(msg.chat.id, pid, &final_html, &SendOptions::default())
                            .await
                            .is_ok()
                    } else {
                        false
                    };
                    if !edited {
                        let _ = self.tg.send_message(msg.chat.id, &final_html, &opts).await;
                    }
                    return;
                }
            }
            "/blacklist" => {
                let mut sub = arg.splitn(2, char::is_whitespace);
                let action = sub.next().unwrap_or("").to_ascii_lowercase();
                let rest_arg = sub.next().unwrap_or("").trim();
                match action.as_str() {
                    "add" | "+" if !rest_arg.is_empty() => {
                        let (target, note) = rest_arg
                            .split_once(char::is_whitespace)
                            .map(|(a, b)| (a.trim(), b.trim()))
                            .unwrap_or((rest_arg, ""));
                        // Search cached contacts/rooms/bindings first so `/blacklist add 张三` never writes raw display name as wxid!
                        let exact_id = is_likely_raw_wxid(target);
                        let mut matches: Vec<(String, String, i32)> = Vec::new();
                        if !exact_id {
                            let mut seen_ids = std::collections::HashSet::new();
                            if let Ok(rooms) = self.store.list_rooms(Some(target), 20).await {
                                for r in rooms {
                                    if seen_ids.insert(r.chatroom_id.clone()) {
                                        matches.push((r.chatroom_id.clone(), r.display_name().to_string(), 1));
                                    }
                                }
                            }
                            if let Ok(contacts) = self.store.list_contacts(Some(target), 20).await {
                                for c in contacts {
                                    if c.wxid.ends_with("@chatroom") || c.wxid.ends_with("@im.chatroom") {
                                        continue;
                                    }
                                    if seen_ids.insert(c.wxid.clone()) {
                                        let kind = crate::commands::classify_blacklist_kind(
                                            &c.wxid,
                                            c.verify_flag,
                                        );
                                        matches.push((c.wxid.clone(), c.display_name().to_string(), kind));
                                    }
                                }
                            }
                            let q_low = target.to_ascii_lowercase();
                            if let Ok(bindings) = self.store.list_bindings().await {
                                for b in bindings {
                                    if seen_ids.contains(&b.wxid) {
                                        continue;
                                    }
                                    let name = if b.title.trim().is_empty() {
                                        b.wxid.clone()
                                    } else {
                                        b.title.trim().to_string()
                                    };
                                    if b.wxid.to_ascii_lowercase().contains(&q_low)
                                        || name.to_ascii_lowercase().contains(&q_low)
                                    {
                                        seen_ids.insert(b.wxid.clone());
                                        let kind = if b.is_room {
                                            1
                                        } else {
                                            crate::commands::classify_blacklist_kind(&b.wxid, None)
                                        };
                                        matches.push((b.wxid, name, kind));
                                    }
                                }
                            }
                        }
                        if !exact_id && !matches.is_empty() {
                            let note_str: String = note.chars().take(200).collect();
                            let sess_tok = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
                            {
                                let mut inter = self.interactions.lock().await;
                                inter.blacklist_pick_sessions.insert(
                                    sess_tok.clone(),
                                    crate::interactions::BlacklistCandidateSession {
                                        query: target.to_string(),
                                        note: note_str,
                                        candidates: matches,
                                        include_research: false,
                                        created: std::time::Instant::now(),
                                    },
                                );
                            }
                            self.show_blacklist_candidate_picker(
                                msg.chat.id,
                                msg.message_thread_id,
                                &sess_tok,
                                1,
                                None,
                            )
                            .await;
                            return;
                        }
                        let (resolved_wxid, resolved_title, resolved_kind) =
                            if let Some((id, name, kind)) = matches.into_iter().next() {
                                (id, name, kind)
                            } else if exact_id {
                                let is_room = target.ends_with("@chatroom")
                                    || target.ends_with("@im.chatroom");
                                let (title, _) = self.conversation_meta(target, is_room).await;
                                let verify_flag = self
                                    .store
                                    .get_contact(target)
                                    .await
                                    .ok()
                                    .flatten()
                                    .and_then(|c| c.verify_flag);
                                let kind =
                                    crate::commands::classify_blacklist_kind(target, verify_flag);
                                (target.to_string(), title, kind)
                            } else {
                                let _ = self
                                    .tg
                                    .send_message(
                                        msg.chat.id,
                                        &format!(
                                            "未在通讯录中找到匹配「<b>{}</b>」的联系人或群聊，请先发送 /sync 同步或直接传入微信 ID。",
                                            escape_html(target)
                                        ),
                                        &opts,
                                    )
                                    .await;
                                return;
                            };
                        let now = Utc::now().timestamp_millis();
                        let _ = self
                            .store
                            .upsert_blacklist(&BlacklistEntry {
                                wxid: resolved_wxid.clone(),
                                name: resolved_title,
                                kind: resolved_kind,
                                note: note.chars().take(200).collect(),
                                source: "telegram".into(),
                                created_at: now,
                                updated_at: now,
                            })
                            .await;
                        if let Ok(Some(mut b)) = self.store.get_binding_by_wxid(&resolved_wxid).await
                            && b.enabled
                        {
                            b.enabled = false;
                            b.updated_at = Utc::now().timestamp();
                            let _ = self.store.update_binding(&b).await;
                        }
                        self.show_blacklist_card(msg.chat.id, msg.message_thread_id, None)
                            .await;
                        return;
                    }
                    "del" | "delete" | "rm" | "remove" | "-" if !rest_arg.is_empty() => {
                        self.sync_disabled_bindings_into_blacklist().await;
                        let target = rest_arg;
                        let all = self.store.list_blacklist().await.unwrap_or_default();
                        let q_low = target.to_ascii_lowercase();
                        let exact = all.iter().find(|e| e.wxid == target);
                        let resolved = if let Some(entry) = exact {
                            Some(entry.wxid.clone())
                        } else {
                            let hits: Vec<&BlacklistEntry> = all
                                .iter()
                                .filter(|e| {
                                    e.wxid.to_ascii_lowercase().contains(&q_low)
                                        || e.name.to_ascii_lowercase().contains(&q_low)
                                })
                                .collect();
                            if hits.len() > 1 {
                                let mut kb_rows: Vec<Vec<InlineButton>> = {
                                    let mut inter = self.interactions.lock().await;
                                    hits.into_iter()
                                        .take(8)
                                        .map(|e| {
                                            let tok = inter.register_blacklist_target(&e.wxid);
                                            let label = if e.name.trim().is_empty() {
                                                e.wxid.as_str()
                                            } else {
                                                e.name.as_str()
                                            };
                                            vec![InlineButton::callback(
                                                format!(
                                                    "🔓 移出 {}",
                                                    label.chars().take(20).collect::<String>()
                                                ),
                                                format!("bl:rm:{tok}"),
                                            )]
                                        })
                                        .collect()
                                };
                                kb_rows.push(vec![InlineButton::callback("‹ 返回列表", "bl:list")]);
                                let html = format!(
                                    "<b>移出黑名单</b>\n\n找到多条匹配 <code>{}</code> 的黑名单记录，请点击要移出的条目：",
                                    escape_html(target)
                                );
                                let compat = self.is_compat_mode(msg.chat.id).await;
                                let _ = self
                                    .tg
                                    .deliver_rich_card(
                                        msg.chat.id,
                                        &html,
                                        None,
                                        None,
                                        None,
                                        &SendOptions {
                                            topic_id: msg.message_thread_id,
                                            reply_markup: Some(InlineKeyboardMarkup {
                                                rows: kb_rows,
                                            }),
                                            ..Default::default()
                                        },
                                        compat,
                                    )
                                    .await;
                                return;
                            }
                            hits.first().map(|e| e.wxid.clone())
                        };
                        let Some(resolved) = resolved else {
                            let _ = self
                                .tg
                                .send_message(
                                    msg.chat.id,
                                    &format!(
                                        "黑名单中未找到匹配「<b>{}</b>」的记录。",
                                        escape_html(target)
                                    ),
                                    &opts,
                                )
                                .await;
                            return;
                        };
                        let _ = self.store.delete_blacklist(&resolved).await;
                        if let Ok(Some(mut b)) = self.store.get_binding_by_wxid(&resolved).await
                            && !b.enabled
                        {
                            b.enabled = true;
                            b.updated_at = Utc::now().timestamp();
                            let _ = self.store.update_binding(&b).await;
                        }
                        self.show_blacklist_card(msg.chat.id, msg.message_thread_id, None)
                            .await;
                        return;
                    }
                    "" if msg.chat.id < 0 => {
                        self.show_blacklist_current_chat_card(
                            msg.chat.id,
                            msg.message_thread_id,
                            None,
                        )
                        .await;
                        return;
                    }
                    q if !q.is_empty() => {
                        {
                            let mut guard = self.interactions.lock().await;
                            let st = guard
                                .blacklist_views
                                .entry((msg.chat.id, msg.message_thread_id))
                                .or_default();
                            st.filter = "all".into();
                            st.query = arg.trim().to_string();
                            st.page = 1;
                        }
                        self.show_blacklist_card(msg.chat.id, msg.message_thread_id, None)
                            .await;
                        return;
                    }
                    _ => {
                        {
                            let mut guard = self.interactions.lock().await;
                            let st = guard
                                .blacklist_views
                                .entry((msg.chat.id, msg.message_thread_id))
                                .or_default();
                            st.query.clear();
                            st.page = 1;
                        }
                        self.show_blacklist_card(msg.chat.id, msg.message_thread_id, None)
                            .await;
                        return;
                    }
                }
            }
            "/moments" | "/savemoments" => {
                let _guard = self.group_create_lock.read().await;
                match Box::pin(self.moments_command(msg, cmd, arg)).await {
                    Ok(value) if value.is_empty() => return,
                    Ok(value) => value,
                    Err(e) => escape_html(&e.to_string()),
                }
            }
            "/qrcode" | "/getqr" => {
                let en = self.is_en().await;
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en { "Please log in to WeChat first" } else { "请先登录微信" },
                            &opts,
                        )
                        .await;
                    return;
                };
                match self.wx.get_user_qrcode(&wxid, 0).await {
                    Ok(bytes) if !bytes.is_empty() => {
                        let _ = self
                            .tg
                            .send_photo(
                                msg.chat.id,
                                "wechat_qr.png",
                                bytes,
                                Some(if en {
                                    "<b>My WeChat QR Code</b>"
                                } else {
                                    "<b>我的微信二维码名片</b>"
                                }),
                                &opts,
                            )
                            .await;
                        return;
                    }
                    Ok(_) | Err(_) => if en {
                        "❌ Failed to fetch WeChat QR code. Please try again later."
                    } else {
                        "❌ 获取微信二维码失败，请稍后重试"
                    }
                    .into(),
                }
            }
            "/flogin" => {
                // The v6 compatibility hook initializes the private owner, but
                // does not start a second, independent file-helper receiver.
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                if msg.chat.kind == "private" && self.owner_id() == 0 {
                    self.claim_owner(msg.chat.id).await;
                }
                if msg.chat.kind != "private" || msg.chat.id != self.owner_id() {
                    if en {
                        "This command cannot be used in groups."
                    } else {
                        "该命令无法在群组中使用"
                    }
                    .into()
                } else {
                    let current = self.runtime_cfg.read().await.clone();
                    match self.store.get_v6_bot_config().await {
                        Ok(None) => match self.store.save_v6_bot_config(&current).await {
                            Ok(()) => if en {
                                "Owner settings saved. Files are received with the WeChat session; no separate File Transfer login is needed."
                            } else {
                                "已保存主人设置。文件随微信会话接收，无需单独登录文件传输助手。"
                            }
                            .into(),
                            Err(_) => if en {
                                "Failed to save owner settings. Please check the database."
                            } else {
                                "无法保存主人设置，请检查数据库。"
                            }
                            .into(),
                        },
                        Ok(Some(mut prior)) if prior.chat_id == 0 => {
                            prior.chat_id = self.owner_id();
                            prior.bot_id = self.bot_id;
                            if self.store.save_v6_bot_config(&prior).await.is_ok() {
                                if en { "Owner settings saved." } else { "已保存主人设置。" }.into()
                            } else {
                                if en { "Failed to save owner settings." } else { "无法保存主人设置。" }.into()
                            }
                        }
                        Ok(Some(_)) => if en {
                            "Files are received with the WeChat session; no separate File Transfer login is needed."
                        } else {
                            "文件随微信会话接收，无需单独登录文件传输助手。"
                        }
                        .into(),
                        Err(_) => if en {
                            "Failed to read owner settings."
                        } else {
                            "无法读取主人设置。"
                        }
                        .into(),
                    }
                }
            }
            "/login" => {
                let force = matches!(
                    arg.trim().to_ascii_lowercase().as_str(),
                    "force" | "-f" | "--force"
                );
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                if msg.chat.kind == "private" && self.owner_id() == 0 {
                    self.claim_owner(msg.chat.id).await;
                }
                self.refresh_mini_app_menu(msg.chat.id).await;
                if !force
                    && let Some(wxid) = self.active_wxid().await
                    && self.wx.heartbeat_alive(&wxid).await.unwrap_or(false)
                {
                    return self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Already logged in. If the session is offline, send /relogin to reconnect or /login force to scan a new QR code."
                            } else {
                                "已登录，请勿重复登录。如实际已掉线无法发消息，请发送 /relogin 重连，或发送 /login force 强制重新扫码。"
                            },
                            &opts,
                        )
                        .await
                        .map(|_| ())
                        .unwrap_or(());
                }
                if force {
                    // Reset WeChat session BEFORE checking Telegram User MTProto login so `/login force` always clears stale WeChat auth (`v6` parity).
                    self.cancel_active_qr_login().await;
                    *self.active_wxid.write().await = None;
                    let _ = self.store.clear_session().await;
                }
                if let Some(u) = &self.user_mtproto
                    && !u.is_authorized().await
                {
                    self.start_interactive_tg_login(msg.chat.id, true).await;
                    return;
                }
                if let Err(err) = self.start_qr_login(msg.chat.id).await {
                    if en {
                        format!(
                            "Failed to fetch login QR code: {}",
                            escape_html(&err.to_string())
                        )
                    } else {
                        format!("获取登录二维码失败：{}", escape_html(&err.to_string()))
                    }
                } else {
                    return;
                }
            }
            "/status" => {
                let wx = self.active_wxid().await.unwrap_or_else(|| "未登录".into());
                let bindings = self
                    .store
                    .list_bindings()
                    .await
                    .map(|v| v.len())
                    .unwrap_or(0);
                let bot_mtp_status = match &self.bot_mtproto {
                    Some(b) => match b.ensure_ready().await {
                        Ok(()) => "已连接（支持 2GB 大文件与撤回同步）".to_string(),
                        Err(_) => "未授权".to_string(),
                    },
                    None => "未启用（未配置 TG_API_ID / TG_API_HASH）".to_string(),
                };
                let user_mtp_status = match &self.user_mtproto {
                    Some(u) if u.is_authorized().await => {
                        u.me_summary().await.unwrap_or_else(|| "已登录".to_string())
                    }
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
                    if self.cfg.auto_create_group {
                        "开启"
                    } else {
                        "关闭"
                    },
                    if self.cfg.rich_messages_enabled {
                        "开启"
                    } else {
                        "兼容"
                    }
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
                                        let _ =
                                            um.ensure_primary_folder(bid, buname.as_deref()).await;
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
                                        let _ =
                                            um.ensure_primary_folder(bid, buname.as_deref()).await;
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
            "/createtggroup" => match &self.user_mtproto {
                None => "未配置 TG_API_ID / TG_API_HASH，无法自动建群。".into(),
                Some(u) if !u.is_authorized().await => {
                    "请先使用 /tglogin 登录 Telegram 个人账号。".into()
                }
                Some(u) => {
                    if arg.is_empty() {
                        "用法：<code>/createtggroup wxid_xxx</code> 或 <code>/createtggroup 123@chatroom</code>".into()
                    } else {
                        let _guard = self.group_create_lock.write().await;
                        if !matches!(self.store.get_binding_by_wxid(arg).await, Ok(None)) {
                            let _ = self
                                .tg
                                .send_message(
                                    msg.chat.id,
                                    "目标已绑定或无法确认原绑定，未重复建群。",
                                    &opts,
                                )
                                .await;
                            return;
                        }
                        let is_room = arg.ends_with("@chatroom");
                        let (title, avatar_url) = self.conversation_meta(arg, is_room).await;
                        match u
                            .create_bound_group(
                                &title,
                                self.owner_id(),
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
                                if self.bind_route(&binding).await.is_err() {
                                    let _ = self
                                        .tg
                                        .send_message(
                                            msg.chat.id,
                                            "群组已创建，但保存绑定失败，请先核对绑定。",
                                            &opts,
                                        )
                                        .await;
                                    return;
                                }
                                if self.cfg.auto_organize_folder {
                                    let _ = u.add_chat_to_folder(chat_id).await;
                                }
                                if self.cfg.auto_sync_group_meta {
                                    self.spawn_sync_group_avatar(
                                        u.clone(),
                                        binding.clone(),
                                        avatar_url,
                                    )
                                    .await;
                                }
                                let jump_kb =
                                    self.build_chat_jump_url(chat_id, None).await.map(|url| {
                                        InlineKeyboardMarkup::single_row(vec![
                                            InlineButton::url("🚀 打开群组", url)
                                                .with_style("primary"),
                                        ])
                                    });
                                let html = format!(
                                    "<b>创建群组成功</b>\n\n<b>{}</b>（<code>{}</code>）",
                                    escape_html(&title),
                                    escape_html(arg),
                                );
                                let _ = self
                                    .tg
                                    .send_message(
                                        msg.chat.id,
                                        &html,
                                        &SendOptions {
                                            topic_id: msg.message_thread_id,
                                            reply_markup: jump_kb,
                                            ..Default::default()
                                        },
                                    )
                                    .await;
                                return;
                            }
                            Err(e) => format!("创建群组失败：{}", escape_html(&e.to_string())),
                        }
                    }
                }
            },
            "/forum" if arg.split_whitespace().next() == Some("migrate") => self
                .migrate_routes(msg, arg)
                .await
                .unwrap_or_else(|err| escape_html(&err.to_string())),
            "/forum" => {
                let compat =
                    self.compatible_display(msg.chat.id).await || !self.cfg.rich_messages_enabled;
                if arg.is_empty() && msg.chat.id < 0 {
                    let context_card = if let Some(tid) = msg.message_thread_id {
                        self.render_topic_switch_card(msg.chat.id, tid).await
                    } else {
                        self.render_standalone_switch_card(msg.chat.id).await
                    };
                    if let Some((html, rich_html, kb)) = context_card {
                        let _ = self
                            .tg
                            .deliver_rich_card(
                                msg.chat.id,
                                &html,
                                Some(&rich_html),
                                None,
                                None,
                                &SendOptions {
                                    topic_id: msg.message_thread_id,
                                    reply_markup: Some(kb),
                                    ..Default::default()
                                },
                                compat,
                            )
                            .await;
                        return;
                    }
                }
                if !arg.is_empty() {
                    let lower = arg.to_ascii_lowercase();
                    if let Some(next_mode) = match lower.as_str() {
                        "on" | "official" | "official_only" => Some("official_only"),
                        "off" => Some("off"),
                        "categorized" => Some("categorized"),
                        "unified" => Some("unified"),
                        _ => None,
                    } && let Err(e) = self.change_forum_mode(next_mode).await
                    {
                        let _ = self
                            .tg
                            .send_message(msg.chat.id, &escape_html(&e.to_string()), &opts)
                            .await;
                        return;
                    }
                }
                let (html, rich_html, kb) = self.render_forum_mode_card().await;
                let _ = self
                    .tg
                    .deliver_rich_card(
                        msg.chat.id,
                        &html,
                        Some(&rich_html),
                        None,
                        None,
                        &SendOptions {
                            topic_id: msg.message_thread_id,
                            reply_markup: Some(kb),
                            ephemeral_user_id: msg.from.as_ref().map(|u| u.id),
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
                return;
            }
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
                            let _ = self.store.save_official_forum_chat_id(chat_id).await;
                            let _ = self
                                .store
                                .set_kv("forum:official", &chat_id.to_string())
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
                        if self.store.update_binding(&b).await.is_err() {
                            let _ = self
                                .tg
                                .send_message(
                                    msg.chat.id,
                                    "绑定已改变或保存失败，请重新检查。",
                                    &opts,
                                )
                                .await;
                            return;
                        }
                        format!(
                            "已{}转发本群他人消息到微信 <code>{}</code>",
                            if enable { "开启" } else { "关闭" },
                            escape_html(&b.wxid)
                        )
                    }
                    _ => "当前会话尚未绑定微信对象。".into(),
                }
            }
            "/user" => {
                let compat = self.is_compat_mode(msg.chat.id).await;
                self.show_directory_page(
                    msg.chat.id,
                    msg.from.as_ref().map(|u| u.id).unwrap_or(0),
                    msg.message_thread_id,
                    DirectoryKind::Us,
                    arg,
                    1,
                    None,
                    compat,
                    None,
                    None,
                    None,
                )
                .await;
                return;
            }
            "/contacts" => {
                let compat = self.is_compat_mode(msg.chat.id).await;
                let en = self.is_en().await;
                if arg.is_empty()
                    && msg.chat.id < 0
                    && let Ok(Some(b)) = self
                        .store
                        .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                        .await
                    && !b.is_room
                {
                    if self.active_wxid().await.is_none() {
                        let _ = self
                            .tg
                            .send_message(
                                msg.chat.id,
                                if en {
                                    "Please log in to WeChat first."
                                } else {
                                    "请先登录微信"
                                },
                                &opts,
                            )
                            .await;
                        return;
                    }
                    let back_token = self
                        .interactions
                        .lock()
                        .await
                        .render_directory(
                            DirectoryScope {
                                chat_id: msg.chat.id,
                                user_id: msg.from.as_ref().map(|u| u.id).unwrap_or(0),
                                thread_id: msg.message_thread_id,
                                account_id: self.active_wxid().await,
                            },
                            DirectoryKind::Ct,
                            "",
                            1,
                            true,
                            &[],
                            None,
                            None,
                            None,
                            None,
                            compat,
                            en,
                        )
                        .state
                        .token;
                    self.show_contact_detail_card(
                        msg.chat.id,
                        msg.message_thread_id,
                        &b.wxid,
                        Some(&b.title),
                        None,
                        Some(&back_token),
                        None,
                    )
                    .await;
                    return;
                }
                self.show_directory_page(
                    msg.chat.id,
                    msg.from.as_ref().map(|u| u.id).unwrap_or(0),
                    msg.message_thread_id,
                    DirectoryKind::Ct,
                    arg,
                    1,
                    None,
                    compat,
                    None,
                    None,
                    None,
                )
                .await;
                return;
            }
            "/official" => {
                let compat = self.is_compat_mode(msg.chat.id).await;
                self.show_directory_page(
                    msg.chat.id,
                    msg.from.as_ref().map(|u| u.id).unwrap_or(0),
                    msg.message_thread_id,
                    DirectoryKind::Of,
                    arg,
                    1,
                    None,
                    compat,
                    None,
                    None,
                    None,
                )
                .await;
                return;
            }
            "/rooms" | "/room" => {
                let compat = self.is_compat_mode(msg.chat.id).await;
                self.show_directory_page(
                    msg.chat.id,
                    msg.from.as_ref().map(|u| u.id).unwrap_or(0),
                    msg.message_thread_id,
                    DirectoryKind::Ro,
                    arg,
                    1,
                    None,
                    compat,
                    None,
                    None,
                    None,
                )
                .await;
                return;
            }
            "/bind" => {
                let _guard = self.group_create_lock.write().await;
                let is_managed_forum_general = msg.message_thread_id.is_none()
                    && (msg.chat.is_forum == Some(true)
                        || self
                            .store
                            .managed_forum_ids()
                            .await
                            .map(|ids| ids.contains(&msg.chat.id))
                            .unwrap_or(false));
                if msg.chat.id >= 0 || is_managed_forum_general {
                    "请在目标群或具体话题内绑定。".into()
                } else if arg.is_empty() || arg.split_whitespace().count() != 1 {
                    "用法：<code>/bind wxid_xxx</code> 或 <code>/bind 12345@chatroom</code>".into()
                } else {
                    let is_room = arg.ends_with("@chatroom") || arg.ends_with("@im.chatroom");
                    let (title, avatar_url) = self.conversation_meta(arg, is_room).await;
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
                    match self.bind_route(&binding).await {
                        Ok(()) => {
                            self.sync_telegram_binding_metadata_opts(
                                &binding,
                                &title,
                                &avatar_url,
                                false,
                                true,
                            )
                            .await;
                            format!(
                                "已将当前会话绑定到 <b>{}</b> (<code>{}</code>)",
                                escape_html(&title),
                                escape_html(arg)
                            )
                        }
                        Err(e) => format!("绑定失败：{}", escape_html(&e.to_string())),
                    }
                }
            }
            _ => return,
        };

        let _ = self.tg.send_message(msg.chat.id, &reply_text, &opts).await;
    }
    /// Sends the updated solitaire list as a fresh formatted card with `[🙋 参与接龙, ✏️ 自定义]`
    /// buttons (exact mirror of `v6` `TelegramBotClient.sendSolitaireUpdate`).
    async fn send_solitaire_update(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        to_wxid: &str,
        updated_title: &str,
        new_msg_id: &str,
    ) {
        let html = format_solitaire_html(updated_title);
        let reply_markup = if !new_msg_id.trim().is_empty()
            && new_msg_id.trim().parse::<u64>().is_ok()
        {
            let en = self.runtime_cfg.read().await.language.starts_with("en");
            let mut guard = self.interactions.lock().await;
            let short_title = updated_title
                .lines()
                .nth(1)
                .unwrap_or(updated_title)
                .trim()
                .to_string();
            let tok = guard.register_callback(PendingCallbackAction::SolitaireJoin {
                to_wxid: to_wxid.to_string(),
                new_msg_id: new_msg_id.to_string(),
                title: short_title.clone(),
            });
            guard.latest_solitaire.insert(
                (chat_id, topic_id),
                (to_wxid.to_string(), new_msg_id.to_string(), short_title),
            );
            Some(InlineKeyboardMarkup::single_row(vec![
                InlineButton::callback(
                    if en { "🙋 Join solitaire" } else { "🙋 参与接龙" },
                    format!("sl:{tok}"),
                )
                .with_style("primary"),
                InlineButton::callback(
                    if en { "✏️ Custom" } else { "✏️ 自定义" },
                    format!("slc:{tok}"),
                ),
            ]))
        } else {
            None
        };
        let compat = self.compatible_display(chat_id).await || !self.cfg.rich_messages_enabled;
        let _ = self
            .tg
            .deliver_rich_card_ref(
                chat_id,
                &html,
                None,
                None,
                None,
                &SendOptions {
                    topic_id,
                    reply_markup,
                    raw_wechat_content: true,
                    ..Default::default()
                },
                compat,
            )
            .await;
    }
}

async fn sync_directory_task(wx: &WechatPadClient, store: &Arc<dyn BridgeStore>, wxid: &str) {
    let mut wx_seq = 0i64;
    let mut room_seq = 0i64;
    for page in 0..500 {
        let Ok(resp) = wx.get_contact_list(wxid, wx_seq, room_seq).await else {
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
            if let Ok((contacts, rooms, official_exts)) =
                wx.get_contact_details_with_ext(wxid, chunk).await
            {
                let _ = store.upsert_contacts_batch(&contacts).await;
                let _ = store.upsert_rooms_batch(&rooms).await;
                for (official_wxid, ext) in official_exts {
                    if let Some(st) = ext.service_type {
                        let _ = store
                            .set_app_setting(
                                &format!("official-service-type:{official_wxid}"),
                                &st.to_string(),
                            )
                            .await;
                    }
                    if let Some(menu) = ext.menu_json {
                        let _ = store
                            .set_app_setting(&format!("official-menu:{official_wxid}"), &menu)
                            .await;
                    }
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
        debug!(
            page,
            count = ids.len(),
            next_wx,
            next_room,
            cont,
            "contact sync batch done"
        );
        if cont == 0 || (next_wx == wx_seq && next_room == room_seq) {
            break;
        }
        wx_seq = next_wx;
        room_seq = next_room;
    }
    // Merge bound contacts/rooms that might not have appeared in GetContactList (`v6` parity).
    if let Ok(bindings) = store.list_bindings().await {
        let extra_ids: Vec<String> = bindings
            .iter()
            .map(|b| b.wxid.clone())
            .filter(|id| !id.trim().is_empty() && id != "app")
            .collect();
        for chunk in extra_ids.chunks(20) {
            if let Ok((contacts, rooms, official_exts)) =
                wx.get_contact_details_with_ext(wxid, chunk).await
            {
                let _ = store.upsert_contacts_batch(&contacts).await;
                let _ = store.upsert_rooms_batch(&rooms).await;
                for (official_wxid, ext) in official_exts {
                    if let Some(st) = ext.service_type {
                        let _ = store
                            .set_app_setting(
                                &format!("official-service-type:{official_wxid}"),
                                &st.to_string(),
                            )
                            .await;
                    }
                    if let Some(menu) = ext.menu_json {
                        let _ = store
                            .set_app_setting(&format!("official-menu:{official_wxid}"), &menu)
                            .await;
                    }
                }
            }
        }
    }
    // Sync members for all known rooms (both bound and unbound) and seed missing member contacts.
    let mut room_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Ok(bindings) = store.list_bindings().await {
        for b in bindings {
            if b.is_room && (b.wxid.ends_with("@chatroom") || b.wxid.ends_with("@im.chatroom")) {
                room_ids.insert(b.wxid);
            }
        }
    }
    if let Ok(rooms) = store.list_rooms(None, 2000).await {
        for r in rooms {
            if r.chatroom_id.ends_with("@chatroom") || r.chatroom_id.ends_with("@im.chatroom") {
                room_ids.insert(r.chatroom_id);
            }
        }
    }
    let existing_contacts: std::collections::HashSet<String> = store
        .list_contacts(None, 50_000)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.wxid)
        .collect();
    let mut seen_member_contacts: std::collections::HashSet<String> = std::collections::HashSet::new();
    for rid in room_ids {
        if let Ok((members, avatars)) = wx.get_chatroom_members_with_avatars(wxid, &rid).await {
            let _ = store.upsert_room_members(&members).await;
            let mut new_contacts = Vec::new();
            for m in &members {
                if !m.wxid.is_empty()
                    && !existing_contacts.contains(&m.wxid)
                    && seen_member_contacts.insert(m.wxid.clone())
                {
                    let nick = m.best_name();
                    if !nick.is_empty() && nick != m.wxid {
                        new_contacts.push(Contact {
                            wxid: m.wxid.clone(),
                            nickname: nick.to_string(),
                            remark: String::new(),
                            alias: String::new(),
                            avatar_url: avatars.get(&m.wxid).cloned().unwrap_or_default(),
                            kind: if m.wxid.ends_with("@openim") {
                                ContactKind::Enterprise
                            } else {
                                ContactKind::Personal
                            },
                            verify_flag: Some(0),
                            updated_at: Utc::now().timestamp(),
                        });
                    }
                }
            }
            if !new_contacts.is_empty() {
                let _ = store.upsert_contacts_batch(&new_contacts).await;
            }
        }
    }
    debug!(%wxid, "contact/room/member directory sync finished");
}

/// Resolves direct `@所有人` / `@all` / `@成员名` mentions in outgoing room text into
/// native WeChat `At` wxid CSV + `\u{2005}`-delimited text.
#[cfg(test)]
fn resolve_direct_room_mentions(
    text: &str,
    members: &[bridge_core::RoomMember],
    self_wxid: &str,
) -> Option<(String, String)> {
    resolve_direct_room_mentions_detailed(text, members, self_wxid).ok()
}

pub(crate) struct MentionDisambigError {
    pub resolved_prefix: String,
    pub resolved_ids: Vec<String>,
    pub token: String,
    pub remaining: String,
    pub candidates: Vec<(String, String)>,
}

type DirectMentionResolveResult = Result<(String, String), MentionDisambigError>;

fn trim_one_horizontal_space(s: &str) -> &str {
    s.strip_prefix(' ')
        .or_else(|| s.strip_prefix('\t'))
        .or_else(|| s.strip_prefix('\u{2005}'))
        .unwrap_or(s)
}

fn infer_tg_reply_wx_type(reply: &TgMessage) -> i32 {
    if reply.photo.is_some() {
        3
    } else if reply.voice.is_some() {
        34
    } else if reply.video.is_some() || reply.video_note.is_some() {
        43
    } else if reply.sticker.is_some() {
        47
    } else if reply.location.is_some() || reply.venue.is_some() {
        48
    } else if reply.document.is_some() {
        49
    } else {
        1
    }
}

fn format_byte_size(bytes: u64) -> String {
    if bytes == 0 {
        return "未知".into();
    }
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn extract_xml_attr_simple(xml: &str, name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let pat = format!("{name}={quote}");
        if let Some(idx) = xml.find(&pat) {
            let rest = &xml[idx + pat.len()..];
            if let Some(end) = rest.find(quote) {
                return Some(
                    rest[..end]
                        .replace("&amp;", "&")
                        .replace("&quot;", "\"")
                        .replace("&lt;", "<")
                        .replace("&gt;", ">"),
                );
            }
        }
    }
    None
}

fn starts_with_ignore_ascii_case<'a>(haystack: &'a str, needle: &str) -> Option<&'a str> {
    if haystack.len() < needle.len() {
        return None;
    }
    let mut h_chars = haystack.char_indices();
    for nc in needle.chars() {
        let (_, hc) = h_chars.next()?;
        if !hc.eq_ignore_ascii_case(&nc) {
            return None;
        }
    }
    let end = h_chars.next().map(|(i, _)| i).unwrap_or(haystack.len());
    Some(&haystack[..end])
}

fn is_valid_before_at(pre: &str) -> bool {
    pre.chars().last().is_none_or(|c| {
        c.is_whitespace() || "，。！？、；：（）()【】[]<>《》,;:!?\"'“”‘’".contains(c)
    })
}

fn is_valid_after_mention(after: &str) -> bool {
    after.chars().next().is_none_or(|c| {
        c.is_whitespace() || "，。！？、；：,;:!?）)]】》\"'“”‘’>}".contains(c)
    })
}

fn is_mention_token_stop(c: char) -> bool {
    c.is_whitespace() || "@，。！？、；：,;:!?）)]】》\"'“”‘’>}".contains(c)
}

pub(crate) fn resolve_direct_room_mentions_from(
    mut output: String,
    mut ids: Vec<String>,
    mut rest: &str,
    members: &[bridge_core::RoomMember],
    self_wxid: &str,
) -> DirectMentionResolveResult {
    while let Some((pre, tail)) = rest.split_once('@') {
        output.push_str(pre);
        rest = tail;
        if !is_valid_before_at(pre) {
            output.push('@');
            continue;
        }
        // Support quoted `@"Name With Spaces"` and `@“名字”` shorthand in addition to raw `@Name`
        let (quoted_inner, after_quote) = if let Some(qrest) = tail.strip_prefix('"')
            && let Some((inner, after)) = qrest.split_once('"')
            && !inner.trim().is_empty()
        {
            (Some(inner.trim()), Some(after))
        } else if let Some(qrest) = tail.strip_prefix('“')
            && let Some((inner, after)) = qrest.split_once('”')
            && !inner.trim().is_empty()
        {
            (Some(inner.trim()), Some(after))
        } else {
            (None, None)
        };
        if let Some(inner) = quoted_inner {
            if inner == "所有人" || inner.eq_ignore_ascii_case("all") {
                if !ids.iter().any(|existing| existing == "notify@all") {
                    ids.push("notify@all".to_string());
                }
                output.push_str("@所有人\u{2005}");
                rest = trim_one_horizontal_space(after_quote.unwrap_or(""));
                continue;
            }
            let mut exact: Vec<(&str, &str)> = Vec::new();
            let mut prefix: Vec<(&str, &str)> = Vec::new();
            let inner_lower = inner.to_lowercase();
            for m in members
                .iter()
                .filter(|m| !m.wxid.is_empty() && m.wxid != self_wxid)
            {
                let names = [
                    m.best_name(),
                    m.display_name.trim(),
                    m.nickname.trim(),
                    m.wxid.as_str(),
                ];
                if names
                    .iter()
                    .any(|n| !n.is_empty() && n.to_lowercase() == inner_lower)
                {
                    if !exact.iter().any(|(id, _)| *id == m.wxid.as_str()) {
                        exact.push((m.wxid.as_str(), m.best_name()));
                    }
                } else if !inner.is_empty()
                    && names
                        .iter()
                        .any(|n| !n.is_empty() && n.to_lowercase().starts_with(&inner_lower))
                    && !prefix.iter().any(|(id, _)| *id == m.wxid.as_str())
                {
                    prefix.push((m.wxid.as_str(), m.best_name()));
                }
            }
            let picked = if !exact.is_empty() { exact } else { prefix };
            if picked.len() == 1 {
                let (id, canon) = picked[0];
                if !ids.iter().any(|existing| existing == id) {
                    ids.push(id.to_string());
                }
                output.push('@');
                output.push_str(canon);
                output.push('\u{2005}');
                rest = trim_one_horizontal_space(after_quote.unwrap_or(""));
                continue;
            }
            if picked.len() > 1 {
                let candidates = picked
                    .into_iter()
                    .take(12)
                    .map(|(i, d)| (i.to_string(), d.to_string()))
                    .collect();
                return Err(MentionDisambigError {
                    resolved_prefix: output,
                    resolved_ids: ids,
                    token: inner.to_string(),
                    remaining: trim_one_horizontal_space(after_quote.unwrap_or("")).to_string(),
                    candidates,
                });
            }
            output.push('@');
            continue;
        }

        // Pass 1: exact longest match (including names with spaces/punctuation) + `@所有人`/`@all`
        let mut found: Vec<(&str, &str, &str, usize)> = Vec::new();
        for m in members
            .iter()
            .filter(|m| !m.wxid.is_empty() && m.wxid != self_wxid)
        {
            for name in [
                m.best_name(),
                m.display_name.trim(),
                m.nickname.trim(),
                m.wxid.as_str(),
            ] {
                if name.is_empty() {
                    continue;
                }
                if let Some(matched) = starts_with_ignore_ascii_case(tail, name) {
                    found.push((matched, m.wxid.as_str(), m.best_name(), matched.len()));
                }
            }
        }
        if tail.starts_with("所有人") {
            found.push(("所有人", "notify@all", "所有人", "所有人".len()));
        }
        if tail.get(..3).is_some_and(|v| v.eq_ignore_ascii_case("all")) {
            found.push((&tail[..3], "notify@all", "所有人", 3));
        }
        found.retain(|(_, _, _, consumed)| is_valid_after_mention(&tail[*consumed..]));
        if let Some(&(matched_tok, id, canon_name, consumed)) =
            found.iter().max_by_key(|(_, _, _, len)| *len)
        {
            if found
                .iter()
                .any(|(_, i, _, len)| *len == consumed && *i != id)
            {
                let mut seen = std::collections::HashSet::new();
                let candidates: Vec<(String, String)> = found
                    .iter()
                    .filter(|(_, _, _, len)| *len == consumed)
                    .filter(|(_, i, _, _)| seen.insert(*i))
                    .take(12)
                    .map(|(_, i, disp, _)| ((*i).to_string(), (*disp).to_string()))
                    .collect();
                return Err(MentionDisambigError {
                    resolved_prefix: output,
                    resolved_ids: ids,
                    token: matched_tok.to_string(),
                    remaining: trim_one_horizontal_space(&tail[consumed..]).to_string(),
                    candidates,
                });
            }
            if !ids.iter().any(|existing| existing == id) {
                ids.push(id.to_string());
            }
            output.push('@');
            output.push_str(canon_name);
            output.push('\u{2005}');
            rest = trim_one_horizontal_space(&tail[consumed..]);
            continue;
        }

        // Pass 2: delimited token non-empty prefix match on member names (`v6:TelegramGroupMentionService.ts:85-101`)
        let tok_end = tail
            .char_indices()
            .find(|(_, c)| is_mention_token_stop(*c))
            .map(|(i, _)| i)
            .unwrap_or(tail.len());
        let tok = &tail[..tok_end];
        if !tok.is_empty() {
            let tok_lower = tok.to_lowercase();
            let mut prefix_hits: Vec<(&str, &str)> = Vec::new();
            for m in members
                .iter()
                .filter(|m| !m.wxid.is_empty() && m.wxid != self_wxid)
            {
                let names = [m.best_name(), m.display_name.trim(), m.nickname.trim()];
                if names
                    .iter()
                    .any(|n| !n.is_empty() && n.to_lowercase().starts_with(&tok_lower))
                    && !prefix_hits.iter().any(|(i, _)| *i == m.wxid.as_str())
                {
                    prefix_hits.push((m.wxid.as_str(), m.best_name()));
                }
            }
            if prefix_hits.len() == 1 {
                let (id, canon) = prefix_hits[0];
                if !ids.iter().any(|existing| existing == id) {
                    ids.push(id.to_string());
                }
                output.push('@');
                output.push_str(canon);
                output.push('\u{2005}');
                rest = trim_one_horizontal_space(&tail[tok_end..]);
                continue;
            }
            if prefix_hits.len() > 1 {
                let candidates = prefix_hits
                    .into_iter()
                    .take(12)
                    .map(|(i, d)| (i.to_string(), d.to_string()))
                    .collect();
                return Err(MentionDisambigError {
                    resolved_prefix: output,
                    resolved_ids: ids,
                    token: tok.to_string(),
                    remaining: trim_one_horizontal_space(&tail[tok_end..]).to_string(),
                    candidates,
                });
            }
        }
        output.push('@');
    }
    output.push_str(rest);
    let at_csv = if ids.iter().any(|id| id == "notify@all") {
        "notify@all".to_string()
    } else {
        ids.join(",")
    };
    Ok((output, at_csv))
}

fn resolve_direct_room_mentions_detailed(
    text: &str,
    members: &[bridge_core::RoomMember],
    self_wxid: &str,
) -> DirectMentionResolveResult {
    resolve_direct_room_mentions_from(String::new(), Vec::new(), text, members, self_wxid)
}

fn format_solitaire_html(title: &str) -> String {
    let normalized = title.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = normalized.split('\n');
    let head = escape_html(lines.next().unwrap_or(""));
    let body = lines.collect::<Vec<_>>().join("\n");
    let body = body.trim();
    if body.is_empty() {
        format!("<b>{head}</b>")
    } else {
        format!(
            "<b>{head}</b>\n\n<blockquote>{}</blockquote>",
            escape_html(body)
        )
    }
}

struct WechatAutomationExecutor {
    tg: TelegramClient,
    bot_id: i64,
    wx: WechatPadClient,
    store: Arc<dyn BridgeStore>,
    webui_state: Arc<WebUiState>,
    self_wxid: String,
}

impl WechatAutomationExecutor {
    async fn record_and_mirror_wechat_send(
        &self,
        target_wxid: &str,
        new_msg_id: String,
        text: &str,
        request_id: Option<String>,
    ) {
        let mut msg_row = bridge_core::InboxMessage {
            id: 0,
            request_id,
            wxid: target_wxid.to_string(),
            remote_id: Some(new_msg_id.clone()),
            sender_id: Some(self.self_wxid.clone()),
            sender_name: Some("我".into()),
            body: text.to_string(),
            direction: "outgoing".into(),
            msg_type: Some("text".into()),
            status: "submitted".into(),
            timestamp: Utc::now().timestamp(),
            attachment_id: None,
            telegram_status: None,
            source: None,
            details: None,
            body_format: None,
            hidden: 0,
            revoke_status: None,
            revoked_at: None,
            revoke_telegram_status: None,
        };
        if let Ok(id) = self.store.insert_inbox_message(&msg_row).await
            && id > 0
        {
            msg_row.id = id;
            self.webui_state.publish_event(WebUiEvent::Message {
                message: Box::new(msg_row),
            });
        }
        if let Ok(Some(binding)) = self.store.get_binding_by_wxid(target_wxid).await
            && binding.enabled
        {
            let payload = TelegramDeliveryPayload::HtmlText {
                html: escape_html(text),
                buttons: Vec::new(),
                enable_link_preview: contains_http_url(text),
                raw_wechat_content: true,
            };
            if let Ok(payload_json) = serde_json::to_string(&payload) {
                let item = NewOutboxItem {
                    dedup_key: format!("wx2tg:{}:{}", binding.tg_chat_id, new_msg_id),
                    wx_msg_id: new_msg_id,
                    wx_conversation_id: target_wxid.to_string(),
                    tg_chat_id: binding.tg_chat_id,
                    tg_topic_id: binding.tg_topic_id,
                    reply_to_tg_msg_id: None,
                    payload_json,
                };
                let _ = self.store.enqueue_outbox(&item).await;
            }
        }
    }

    async fn telegram(
        &self,
        account: &str,
        group: &str,
        topic: Option<&str>,
        reply_to: Option<i64>,
        text: &str,
    ) -> bridge_automation::ActionOutcome {
        use bridge_automation::ActionOutcome;
        let chat = group.parse::<i64>().unwrap_or_default();
        let thread = topic.and_then(|s| s.parse::<i64>().ok());
        if account != self.bot_id.to_string()
            || chat >= 0
            || topic.is_some() != thread.is_some()
            || !matches!(
                self.store.get_binding_by_tg(chat, thread).await,
                Ok(Some(_))
            )
        {
            return ActionOutcome::Rejected("unknownTarget".into());
        }
        match self
            .tg
            .send_message(
                chat,
                &escape_html(text),
                &SendOptions {
                    topic_id: thread,
                    reply_to_message_id: reply_to,
                    raw_wechat_content: true,
                    ..Default::default()
                },
            )
            .await
        {
            Ok(_) => ActionOutcome::Success,
            // HTTP 408 (Request Timeout) and 429 (Too Many Requests) are ambiguous/transient, not permanent rejections (`v6` parity).
            Err(TelegramError::Api {
                code: 408 | 429,
                ..
            }) => ActionOutcome::Unknown,
            Err(TelegramError::Api {
                code: 400..=499,
                description,
            }) => ActionOutcome::Rejected(description),
            Err(_) => ActionOutcome::Unknown,
        }
    }
}
#[async_trait::async_trait]
impl bridge_automation::AutomationExecutor for WechatAutomationExecutor {
    async fn execute(
        &self,
        action: &bridge_automation::PlannedAction,
        event: &bridge_automation::V6Event,
        request_id: &str,
    ) -> bridge_automation::ActionOutcome {
        match action {
            bridge_automation::PlannedAction::Reply { text } => {
                if event.source == "telegram" {
                    let reply_id = event.id.parse::<i64>().ok().filter(|&id| id > 0);
                    return self
                        .telegram(
                            &event.account_id,
                            &event.group_id,
                            event.topic_id.as_deref(),
                            reply_id,
                            text,
                        )
                        .await;
                }
                if self.self_wxid.is_empty() || !self.webui_state.is_wechat_online(true) {
                    return bridge_automation::ActionOutcome::Rejected("wechatOffline".into());
                }
                if event.source != "wechat" || event.account_id != self.self_wxid {
                    return bridge_automation::ActionOutcome::Rejected("accountMismatch".into());
                }
                let req_id = request_id.to_string();
                match self.store.reserve_send(&req_id, &event.group_id).await {
                    Ok(bridge_storage::SendReservation::Fresh) => {}
                    Ok(bridge_storage::SendReservation::Completed(tag)) => {
                        if tag == "rejected" {
                            return bridge_automation::ActionOutcome::Rejected("rejected".into());
                        }
                        return bridge_automation::ActionOutcome::Success;
                    }
                    Ok(
                        bridge_storage::SendReservation::Pending
                        | bridge_storage::SendReservation::Conflict,
                    )
                    | Err(_) => {
                        return bridge_automation::ActionOutcome::Unknown;
                    }
                }
                match self
                    .wx
                    .send_text(&self.self_wxid, &event.group_id, text, "")
                    .await
                {
                    Ok(receipt) if !receipt.new_msg_id.is_empty() && receipt.new_msg_id != "0" => {
                        let _ = self.store.complete_send(&req_id, &receipt.new_msg_id).await;
                        self.record_and_mirror_wechat_send(
                            &event.group_id,
                            receipt.new_msg_id,
                            text,
                            Some(req_id),
                        )
                        .await;
                        bridge_automation::ActionOutcome::Success
                    }
                    Ok(_) => bridge_automation::ActionOutcome::Unknown,
                    Err(e) => {
                        let s = e.to_string();
                        warn!(group = %event.group_id, %e, "automation reply failed");
                        if is_definite_wechat_send_rejection(&e) {
                            let _ = self.store.complete_send(&req_id, "rejected").await;
                            bridge_automation::ActionOutcome::Rejected(s)
                        } else {
                            bridge_automation::ActionOutcome::Unknown
                        }
                    }
                }
            }
            bridge_automation::PlannedAction::Send { target, text } => {
                if target.source == "telegram" {
                    return self
                        .telegram(
                            &target.account_id,
                            &target.group_id,
                            target.topic_id.as_deref(),
                            None,
                            text,
                        )
                        .await;
                }
                if self.self_wxid.is_empty() || !self.webui_state.is_wechat_online(true) {
                    return bridge_automation::ActionOutcome::Rejected("wechatOffline".into());
                }
                if target.source != "wechat" || target.account_id != self.self_wxid {
                    return bridge_automation::ActionOutcome::Rejected("targetUnsupported".into());
                }
                let req_id = request_id.to_string();
                match self.store.reserve_send(&req_id, &target.group_id).await {
                    Ok(bridge_storage::SendReservation::Fresh) => {}
                    Ok(bridge_storage::SendReservation::Completed(tag)) => {
                        if tag == "rejected" {
                            return bridge_automation::ActionOutcome::Rejected("rejected".into());
                        }
                        return bridge_automation::ActionOutcome::Success;
                    }
                    Ok(
                        bridge_storage::SendReservation::Pending
                        | bridge_storage::SendReservation::Conflict,
                    )
                    | Err(_) => {
                        return bridge_automation::ActionOutcome::Unknown;
                    }
                }
                match self
                    .wx
                    .send_text(&self.self_wxid, &target.group_id, text, "")
                    .await
                {
                    Ok(receipt) if !receipt.new_msg_id.is_empty() && receipt.new_msg_id != "0" => {
                        let _ = self.store.complete_send(&req_id, &receipt.new_msg_id).await;
                        self.record_and_mirror_wechat_send(
                            &target.group_id,
                            receipt.new_msg_id,
                            text,
                            Some(req_id),
                        )
                        .await;
                        bridge_automation::ActionOutcome::Success
                    }
                    Ok(_) => bridge_automation::ActionOutcome::Unknown,
                    Err(e) => {
                        let s = e.to_string();
                        warn!(group = %target.group_id, %e, "automation send failed");
                        if is_definite_wechat_send_rejection(&e) {
                            let _ = self.store.complete_send(&req_id, "rejected").await;
                            bridge_automation::ActionOutcome::Rejected(s)
                        } else {
                            bridge_automation::ActionOutcome::Unknown
                        }
                    }
                }
            }
            bridge_automation::PlannedAction::SolitaireJoin { entry, .. } => {
                if self.self_wxid.is_empty() || !self.webui_state.is_wechat_online(true) {
                    return bridge_automation::ActionOutcome::Rejected("wechatOffline".into());
                }
                if event.source != "wechat"
                    || event.account_id != self.self_wxid
                    || !(event.group_id.ends_with("@chatroom")
                        || event.group_id.ends_with("@im.chatroom"))
                {
                    return bridge_automation::ActionOutcome::Rejected(
                        "invalidSolitaireScope".into(),
                    );
                }
                let Some(ref sol) = event.solitaire else {
                    return bridge_automation::ActionOutcome::Rejected(
                        "missingSolitaireEvent".into(),
                    );
                };
                let resolved_entry = match entry.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    Some(e) => e.to_string(),
                    None => {
                        resolve_self_solitaire_entry(
                            self.store.as_ref(),
                            &self.self_wxid,
                            &event.group_id,
                        )
                        .await
                    }
                };
                if resolved_entry.trim().is_empty() {
                    return bridge_automation::ActionOutcome::Rejected(
                        "emptySolitaireEntry".into(),
                    );
                }
                match self
                    .wx
                    .send_solitaire_join(
                        &self.self_wxid,
                        &event.group_id,
                        &resolved_entry,
                        &sol.message_id,
                    )
                    .await
                {
                    wechat_pad::SolitaireOutcome::Joined { .. } => {
                        info!(
                            group = %event.group_id,
                            entry = %resolved_entry,
                            "automation auto-joined WeChat solitaire"
                        );
                        bridge_automation::ActionOutcome::Success
                    }
                    wechat_pad::SolitaireOutcome::Rejected { reason } => {
                        warn!(group = %event.group_id, %reason, "automation solitaire join rejected");
                        bridge_automation::ActionOutcome::Rejected(reason)
                    }
                    wechat_pad::SolitaireOutcome::Unknown => {
                        warn!(group = %event.group_id, "automation solitaire join outcome unknown");
                        bridge_automation::ActionOutcome::Unknown
                    }
                }
            }
            bridge_automation::PlannedAction::SolitaireCreate { title, entry, tail } => {
                if self.self_wxid.is_empty() || !self.webui_state.is_wechat_online(true) {
                    return bridge_automation::ActionOutcome::Rejected("wechatOffline".into());
                }
                if event.source != "wechat"
                    || event.account_id != self.self_wxid
                    || !(event.group_id.ends_with("@chatroom")
                        || event.group_id.ends_with("@im.chatroom"))
                {
                    return bridge_automation::ActionOutcome::Rejected(
                        "invalidSolitaireScope".into(),
                    );
                }
                match self
                    .wx
                    .send_solitaire_create(
                        &self.self_wxid,
                        &event.group_id,
                        title,
                        entry,
                        tail.as_deref(),
                    )
                    .await
                {
                    wechat_pad::SolitaireOutcome::Joined { .. } => {
                        bridge_automation::ActionOutcome::Success
                    }
                    wechat_pad::SolitaireOutcome::Rejected { reason } => {
                        bridge_automation::ActionOutcome::Rejected(reason)
                    }
                    wechat_pad::SolitaireOutcome::Unknown => {
                        bridge_automation::ActionOutcome::Unknown
                    }
                }
            }
        }
    }

    async fn verify_scope(&self, scope: &bridge_automation::V6Scope) -> bool {
        if scope.source == "telegram" {
            if scope.account_id != self.bot_id.to_string() {
                return false;
            }
            let Ok(chat) = scope.group_id.parse::<i64>() else {
                return false;
            };
            if chat >= 0 {
                return false;
            }
            let thread = match scope.topic_id.as_deref() {
                Some(t) => match t.parse::<i64>() {
                    Ok(v) if v > 0 => Some(v),
                    _ => return false,
                },
                None => None,
            };
            return matches!(
                self.store.get_binding_by_tg(chat, thread).await,
                Ok(Some(b)) if b.enabled
            );
        }
        if scope.source == "wechat" {
            if self.self_wxid.is_empty() || scope.account_id != self.self_wxid {
                return false;
            }
            if matches!(
                self.store.get_binding_by_wxid(&scope.group_id).await,
                Ok(Some(b)) if b.enabled
            ) {
                return true;
            }
            if scope.group_id.ends_with("@chatroom") || scope.group_id.ends_with("@im.chatroom") {
                return matches!(self.store.get_room(&scope.group_id).await, Ok(Some(_)));
            }
            return matches!(self.store.get_contact(&scope.group_id).await, Ok(Some(_)));
        }
        false
    }
}

async fn resolve_self_solitaire_entry(
    store: &dyn BridgeStore,
    self_wxid: &str,
    room_wxid: &str,
) -> String {
    if (room_wxid.ends_with("@chatroom") || room_wxid.ends_with("@im.chatroom"))
        && let Ok(Some(member)) = store.get_room_member(room_wxid, self_wxid).await
    {
        let name = member.best_name().trim();
        if !name.is_empty() && name != self_wxid {
            return name.to_string();
        }
    }
    if let Ok(Some(session)) = store.get_session().await {
        let nick = session.nickname.trim();
        if !nick.is_empty() {
            return nick.to_string();
        }
    }
    if let Ok(Some(contact)) = store.get_contact(self_wxid).await {
        let name = contact.display_name().trim();
        if !name.is_empty() && name != self_wxid {
            return name.to_string();
        }
    }
    String::new()
}

fn outbox_buttons_to_markup(rows: &[Vec<OutboxButton>]) -> Option<InlineKeyboardMarkup> {
    let mapped: Vec<Vec<InlineButton>> = rows
        .iter()
        .map(|row| {
            row.iter()
                .filter_map(|b| {
                    let mut btn = if let Some(ref cb) = b.callback_data {
                        InlineButton::callback(&b.text, cb)
                    } else if let Some(ref u) = b.url {
                        InlineButton::url(&b.text, u)
                    } else {
                        let c = b.copy_text.as_ref()?;
                        InlineButton::copy_text(&b.text, c)
                    };
                    if let Some(ref st) = b.style {
                        btn = btn.with_style(st);
                    }
                    Some(btn)
                })
                .collect()
        })
        .filter(|r: &Vec<InlineButton>| !r.is_empty())
        .collect();
    if mapped.is_empty() {
        None
    } else {
        Some(InlineKeyboardMarkup { rows: mapped })
    }
}

/// Maps Bot MTProto upload/send errors to accurate `TelegramError` variants so deterministic
/// RPC errors (`FLOOD_WAIT`, `TOPIC_CLOSED`, `TOPIC_DELETED`, `CHANNEL_INVALID`, etc.) retry or
/// trigger topic/forum recovery instead of falsely stalling forever in `unknown` quarantine.
fn classify_mtproto_upload_error(err: &anyhow::Error) -> TelegramError {
    let desc = err.to_string();
    let upper = desc.to_ascii_uppercase();
    if let Some(pos) = upper.find("FLOOD_WAIT_") {
        let digits: String = upper[pos + "FLOOD_WAIT_".len()..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        let wait = digits.parse::<u64>().unwrap_or(5).max(1);
        return TelegramError::RateLimited {
            retry_after_sec: wait,
            description: desc,
        };
    }
    if upper.contains("CHAT_WRITE_FORBIDDEN")
        || upper.contains("USER_BANNED_IN_CHANNEL")
        || upper.contains("CHAT_ADMIN_REQUIRED")
        || upper.contains("CHANNEL_PRIVATE")
        || upper.contains("FORBIDDEN")
    {
        return TelegramError::Api {
            code: 403,
            description: desc,
        };
    }
    if upper.contains("TOPIC_CLOSED")
        || upper.contains("TOPIC_DELETED")
        || upper.contains("MESSAGE_THREAD_NOT_FOUND")
        || upper.contains("CHANNEL_INVALID")
        || upper.contains("PEER_ID_INVALID")
        || upper.contains("CHAT_ID_INVALID")
        || upper.contains("MESSAGE_ID_INVALID")
        || upper.contains("BAD_REQUEST")
    {
        return TelegramError::Api {
            code: 400,
            description: desc,
        };
    }
    if upper.contains("UPLOAD_STREAM")
        || upper.contains("SAVEBIGFILEPART")
        || upper.contains("SAVEFILEPART")
        || upper.contains("INVALID TELEGRAM DIALOG ID")
    {
        return TelegramError::Preparation(desc);
    }
    TelegramError::Transport(desc)
}

fn synthetic_tg_message(message_id: i32, chat_id: i64) -> TgMessage {
    TgMessage {
        has_protected_content: false,
        message_id: i64::from(message_id),
        ephemeral_message_id: None,
        is_ephemeral: None,
        receiver_user: None,
        message_thread_id: None,
        from: None,
        chat: telegram::TgChat {
            id: chat_id,
            kind: String::new(),
            title: None,
            is_forum: None,
            custom_emoji_sticker_set_name: None,
        },
        date: Utc::now().timestamp(),
        text: None,
        caption: None,
        entities: None,
        caption_entities: None,
        photo: None,
        voice: None,
        audio: None,
        video: None,
        video_note: None,
        animation: None,
        sticker: None,
        document: None,
        location: None,
        venue: None,
        contact: None,
        media_group_id: None,
        reply_markup: None,
        reply_to_message: None,
    }
}

#[cfg(test)]
fn mentions_owner(source: &str, owner: &str) -> bool {
    let d = detect_wechat_self_mention(Some(source), owner);
    d.mentioned_self || d.mentioned_all
}

fn contains_http_url(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.contains("http://") || lower.contains("https://")
}

fn starts_with_http_url(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn clip_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn spool_path(id: &str) -> Result<std::path::PathBuf> {
    let uuid = uuid::Uuid::parse_str(id)?;
    Ok(std::path::PathBuf::from(
        std::env::var_os("STORAGE_DIR").unwrap_or_else(|| "storage".into()),
    )
    .join("transfer")
    .join(uuid.to_string()))
}

fn inbox_msg_type_to_wx_refer_type(msg_type: &str) -> Option<i32> {
    match msg_type {
        "text" => Some(1),
        "image" => Some(3),
        "voice" => Some(34),
        "contact" => Some(42),
        "video" => Some(43),
        "emoji" => Some(47),
        "location" => Some(48),
        "file" | "link" | "quote" | "chat_histroy" | "video_channel" | "red_packet"
        | "transfer" | "mini_app" | "miniapp" | "solitaire" => Some(49),
        _ => None,
    }
}

fn is_new_friend_added_notice(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > 240 {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    (t.contains("你已添加了") && t.contains("可以开始聊天了"))
        || (t.contains("我通过了你的朋友验证请求") && t.contains("可以开始聊天了"))
        || (lower.contains("you have added ")
            && (lower.contains("start chatting") || lower.contains("wechat contact")))
        || (lower.contains("accepted your friend request") && lower.contains("chat"))
}

fn clean_ai_suggestion(line: &str) -> String {
    let mut s = line.trim();
    // Strip leading markdown bullets or numbered list markers (`1. `, `1) `, `- `, `• `)
    if let Some(rest) = s
        .strip_prefix("- ")
        .or_else(|| s.strip_prefix("• "))
        .or_else(|| s.strip_prefix("* "))
    {
        s = rest.trim();
    } else {
        let digits = s.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && digits <= 2 {
            let after = &s[digits..];
            if let Some(rest) = after
                .strip_prefix(". ")
                .or_else(|| after.strip_prefix("、"))
                .or_else(|| after.strip_prefix(") "))
                .or_else(|| after.strip_prefix("）"))
                .or_else(|| after.strip_prefix('.'))
            {
                s = rest.trim();
            }
        }
    }
    // Strip surrounding matching quotes
    for (open, close) in [('"', '"'), ('“', '”'), ('「', '」'), ('\'', '\'')] {
        if let Some(inner) = s.strip_prefix(open).and_then(|x| x.strip_suffix(close)) {
            s = inner.trim();
            break;
        }
    }
    s.to_string()
}

impl Bridge {
    pub(crate) async fn send_wechat_login_ready_card(&self, notify_chat_id: i64) {
        let (en, rt_mode) = {
            let cfg = self.runtime_cfg.read().await;
            (cfg.language.starts_with("en"), cfg.forum_topics_mode.clone())
        };
        let mode = self.cfg.forum_mode(&rt_mode);
        let mode_label = match (mode.as_str(), en) {
            ("off", true) => "Groups",
            ("off", false) => "独立群模式",
            ("official_only", true) => "Official Topics",
            ("official_only", false) => "仅公众号话题",
            ("categorized", true) => "3 Forums",
            ("categorized", false) => "分类 3 群",
            (_, true) => "1 Forum",
            (_, false) => "单一总群",
        };
        let ready_html = if en {
            format!(
                "<b>WeChat Connected!</b>\nChat layout: <b>{}</b>",
                escape_html(mode_label)
            )
        } else {
            format!(
                "<b>微信客户端登录成功！</b>\n当前收纳模式：<b>{}</b>",
                escape_html(mode_label)
            )
        };
        let ready_kb = InlineKeyboardMarkup::single_row(vec![
            InlineButton::callback(
                if en { "Settings" } else { "设置" },
                "ob:open:settings",
            ),
            InlineButton::callback(
                if en { "Topic Mode" } else { "话题模式" },
                "ob:open:forum",
            ),
            InlineButton::callback(
                if en { "Blacklist" } else { "黑名单" },
                "ob:open:blacklist",
            ),
        ]);
        let compat = self.is_compat_mode(notify_chat_id).await;
        if self
            .tg
            .deliver_rich_card_ref(
                notify_chat_id,
                &ready_html,
                None,
                None,
                None,
                &SendOptions {
                    reply_markup: Some(ready_kb),
                    ..Default::default()
                },
                compat,
            )
            .await
            .is_err()
        {
            let _ = self
                .tg
                .send_message(
                    notify_chat_id,
                    if en {
                        "WeChat client login successful!"
                    } else {
                        "微信客户端登录成功！"
                    },
                    &SendOptions::default(),
                )
                .await;
        }
    }

    pub(crate) async fn resolve_display_name(
        &self,
        wxid: &str,
        room_wxid: Option<&str>,
    ) -> String {
        if wxid.trim().is_empty() {
            return String::new();
        }
        if let Ok(Some(c)) = self.store.get_contact(wxid).await
            && !c.remark.trim().is_empty()
        {
            return c.remark.trim().to_string();
        }
        if let Some(room) = room_wxid
            && let Ok(Some(m)) = self.store.get_room_member(room, wxid).await
            && !m.best_name().trim().is_empty()
            && m.best_name().trim() != wxid
        {
            return m.best_name().trim().to_string();
        }
        if let Ok(Some(c)) = self.store.get_contact(wxid).await
            && !c.display_name().trim().is_empty()
            && c.display_name().trim() != wxid
        {
            return c.display_name().trim().to_string();
        }
        wxid.to_string()
    }

    async fn resolve_quote_reply_sender_name(
        &self,
        self_wxid: &str,
        binding: &Binding,
        sender_wxid: &str,
    ) -> String {
        if sender_wxid.trim().is_empty() {
            return binding.title.clone();
        }
        if sender_wxid == self_wxid {
            if binding.is_room
                && let Ok(Some(m)) = self.store.get_room_member(&binding.wxid, self_wxid).await
                && !m.best_name().trim().is_empty()
                && m.best_name().trim() != self_wxid
            {
                return m.best_name().trim().to_string();
            }
            if let Ok(Some(session)) = self.store.get_session().await
                && !session.nickname.trim().is_empty()
            {
                return session.nickname.trim().to_string();
            }
            return self_wxid.to_string();
        }
        self.resolve_display_name(
            sender_wxid,
            binding.is_room.then_some(binding.wxid.as_str()),
        )
        .await
    }

    pub(crate) async fn resolve_direct_room_mentions_for_caption(
        &self,
        self_wxid: &str,
        room_wxid: &str,
        text: &str,
    ) -> Option<(String, String)> {
        if !text.contains('@')
            || !(room_wxid.ends_with("@chatroom") || room_wxid.ends_with("@im.chatroom"))
        {
            return None;
        }
        let mut members = self
            .store
            .list_room_members(room_wxid)
            .await
            .unwrap_or_default();
        if members.is_empty()
            && let Ok((fetched, _)) = self
                .wx
                .get_chatroom_members_with_avatars(self_wxid, room_wxid)
                .await
            && !fetched.is_empty()
        {
            let _ = self.store.upsert_room_members(&fetched).await;
            members = fetched;
        }
        resolve_direct_room_mentions_detailed(text, &members, self_wxid).ok()
    }

    async fn resolve_pat_name(&self, conversation_id: &str, uid: &str, self_wxid: &str) -> String {
        if uid.is_empty() {
            return String::new();
        }
        if uid == self_wxid {
            return "我".into();
        }
        if let Ok(Some(c)) = self.store.get_contact(uid).await
            && !c.remark.trim().is_empty()
        {
            return c.remark.trim().to_string();
        }
        if (conversation_id.ends_with("@chatroom") || conversation_id.ends_with("@im.chatroom"))
            && let Ok(Some(m)) = self.store.get_room_member(conversation_id, uid).await
            && !m.best_name().trim().is_empty()
            && m.best_name().trim() != uid
        {
            return m.best_name().trim().to_string();
        }
        if let Ok(Some(c)) = self.store.get_contact(uid).await
            && !c.display_name().trim().is_empty()
            && c.display_name().trim() != uid
        {
            return c.display_name().trim().to_string();
        }
        uid.to_string()
    }

    async fn send_new_friend_card(
        &self,
        target_chat: i64,
        topic_id: Option<i64>,
        self_wxid: &str,
        friend_wxid: &str,
        notice_text: &str,
    ) -> bool {
        let profile = self
            .wx
            .get_contact_profile(self_wxid, friend_wxid)
            .await
            .ok()
            .flatten();
        if let Ok((contacts, _)) = self
            .wx
            .get_contact_details(self_wxid, &[friend_wxid.to_string()])
            .await
            && let Some(fresh) = contacts.into_iter().next()
        {
            let _ = self.store.upsert_contact(&fresh).await;
        }
        let contact = self.store.get_contact(friend_wxid).await.ok().flatten();
        let name = contact
            .as_ref()
            .map(|c| c.display_name().to_string())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                profile
                    .as_ref()
                    .map(|p| p.nickname.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| friend_wxid.to_string());
        let sex_tag = match profile.as_ref().map(|p| p.sex).unwrap_or(0) {
            1 => " · 男",
            2 => " · 女",
            _ => "",
        };
        let mut lines = vec![
            format!("<b>{}</b>{sex_tag}", escape_html(&name)),
            format!(
                "{}{}",
                telegram::bot_ui_prefix("✅ "),
                escape_html(notice_text)
            ),
        ];
        let mut meta = Vec::new();
        let mut has_alias = false;
        if let Some(ref p) = profile {
            if !p.nickname.trim().is_empty() && p.nickname.trim() != name {
                meta.push(format!("昵称：{}", escape_html(p.nickname.trim())));
            }
            if !p.alias.trim().is_empty() {
                has_alias = true;
                meta.push(format!("微信号：<code>{}</code>", escape_html(p.alias.trim())));
            }
            if !p.region.trim().is_empty() {
                meta.push(format!("地区：{}", escape_html(p.region.trim())));
            }
            if !p.signature.trim().is_empty() {
                let sig: String = p.signature.trim().chars().take(140).collect();
                let suffix = if p.signature.trim().chars().count() > 140 { "…" } else { "" };
                meta.push(format!("签名：{}{suffix}", escape_html(&sig)));
            }
        }
        if !has_alias && !friend_wxid.trim().is_empty() && !friend_wxid.contains('@') {
            meta.push(format!("微信号：<code>{}</code>", escape_html(friend_wxid.trim())));
        }
        if !meta.is_empty() {
            lines.push(String::new());
            lines.extend(meta);
        }
        let html = lines.join("\n");
        let reply_markup = if !friend_wxid.trim().is_empty()
            && (!friend_wxid.contains('@') || friend_wxid.ends_with("@openim"))
            && format!("rmk:{friend_wxid}").len() <= 64
        {
            Some(InlineKeyboardMarkup::single_row(vec![
                InlineButton::callback("✏️ 修改备注", format!("rmk:{friend_wxid}"))
                    .with_style("primary"),
            ]))
        } else {
            None
        };
        let opts = SendOptions {
            topic_id,
            reply_markup,
            raw_wechat_content: true,
            ..Default::default()
        };
        let avatar_url = contact
            .as_ref()
            .map(|c| c.avatar_url.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                profile
                    .as_ref()
                    .map(|p| p.avatar_url.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_default();
        if !avatar_url.is_empty() && bridge_core::visible_utf16_len(&html) <= 1024 {
            let big_url = large_wechat_avatar_url(&avatar_url);
            let avatar_bytes = match self.wx.download_url_bytes(&big_url).await {
                Ok(b) if !b.is_empty() => Ok(b),
                _ if big_url != avatar_url => self.wx.download_url_bytes(&avatar_url).await,
                err => err,
            };
            if let Ok(bytes) = avatar_bytes
                && !bytes.is_empty()
                && bytes.len() <= 5 * 1024 * 1024
                && self
                    .tg
                    .send_photo(target_chat, "friend.jpg", bytes, Some(&html), &opts)
                    .await
                    .is_ok()
            {
                return true;
            }
        }
        self.tg.send_message(target_chat, &html, &opts).await.is_ok()
    }
}

pub(crate) fn is_likely_raw_wxid(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty()
        && !t.contains(char::is_whitespace)
        && (t == "app"
            || t.starts_with("wxid_")
            || t.starts_with("gh_")
            || t.ends_with("@chatroom")
            || t.ends_with("@im.chatroom")
            || t.ends_with("@openim")
            || t.ends_with("@app"))
}

pub(crate) fn is_definite_wechat_send_rejection(err: &anyhow::Error) -> bool {
    let s = err.to_string();
    let low = s.to_ascii_lowercase();
    !low.contains("timeout")
        && !low.contains("timed out")
        && !low.contains("connection")
        && (s.contains("failed (")
            || s.contains("rejected")
            || s.contains("Pad API error")
            || s.contains("HTTP 4")
            || s.contains("HTTP status client error (4")
            || s.contains("微信文件上限")
            || s.contains("MTProto unavailable")
            || low.contains("download")
            || low.contains("ffmpeg")
            || low.contains("silk"))
}

/// Filters out inline buttons whose `callback_data` starts with `prefix`, preserving all other buttons.
fn remaining_markup_without_prefix(
    raw: Option<&serde_json::Value>,
    prefix: &str,
) -> InlineKeyboardMarkup {
    remaining_markup_without_prefixes(raw, &[prefix])
}

/// Filters out inline buttons whose `callback_data` starts with any prefix in `prefixes`,
/// preserving all unrelated buttons.
fn remaining_markup_without_prefixes(
    raw: Option<&serde_json::Value>,
    prefixes: &[&str],
) -> InlineKeyboardMarkup {
    let mut rows = Vec::new();
    let Some(kb) = raw.and_then(|v| v.get("inline_keyboard")).and_then(|v| v.as_array()) else {
        return InlineKeyboardMarkup { rows };
    };
    for row in kb {
        let Some(btns) = row.as_array() else {
            continue;
        };
        let mut kept = Vec::new();
        for btn in btns {
            let cb = btn.get("callback_data").and_then(|v| v.as_str());
            if cb.is_some_and(|c| prefixes.iter().any(|p| c.starts_with(p))) {
                continue;
            }
            let Some(text) = btn.get("text").and_then(|v| v.as_str()) else {
                continue;
            };
            let style = btn.get("style").and_then(|v| v.as_str());
            let parsed = if let Some(c) = cb {
                let b = InlineButton::callback(text, c);
                if let Some(s) = style {
                    b.with_style(s)
                } else {
                    b
                }
            } else if let Some(u) = btn.get("url").and_then(|v| v.as_str()) {
                let b = InlineButton::url(text, u);
                if let Some(s) = style {
                    b.with_style(s)
                } else {
                    b
                }
            } else if let Some(ct) = btn
                .get("copy_text")
                .and_then(|v| v.get("text"))
                .and_then(|v| v.as_str())
            {
                let b = InlineButton::copy_text(text, ct);
                if let Some(s) = style {
                    b.with_style(s)
                } else {
                    b
                }
            } else {
                continue;
            };
            kept.push(parsed);
        }
        if !kept.is_empty() {
            rows.push(kept);
        }
    }
    InlineKeyboardMarkup { rows }
}

/// Strips HTML tags and decodes basic entities to obtain clean plain text for Venue titles and Rich headers.
fn strip_html_for_plain(html: &str) -> String {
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
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Top-level WeChat protocol control-plane filter matching `v6:src/webui/message-visibility.ts:isControlMessage`.
fn is_control_wechat_message(msg_type: i32, raw_xml: &str) -> bool {
    if msg_type == 1 {
        return false;
    }
    let mut xml = raw_xml.trim();
    if let Some(rest) = xml.strip_prefix("<?xml")
        && let Some(end) = rest.find("?>")
    {
        xml = rest[end + 2..].trim();
    }
    if xml.is_empty() || xml.len() > 131_072 {
        return false;
    }
    let lower = xml.to_ascii_lowercase();
    let is_direct_msg_op = lower.starts_with("<msg")
        && lower.find('>').is_some_and(|gt| {
            let after = lower[gt + 1..].trim_start();
            after.starts_with("<op")
                && after
                    .as_bytes()
                    .get(3)
                    .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/'))
        });
    if lower.contains("<name>handoffmaster</name>")
        || lower.contains("<handofflist")
        || is_direct_msg_op
    {
        return true;
    }
    if lower.starts_with("<sysmsg") && lower.ends_with("</sysmsg>") {
        if (lower.contains("type=\"functionmsg\"") || lower.contains("type='functionmsg'"))
            && lower.contains("<functionmsg")
        {
            return true;
        }
        if (lower.contains("type=\"gamecenter\"") || lower.contains("type='gamecenter'"))
            && lower.contains("<gamecenter")
        {
            return true;
        }
        // Silent `ilinkvoip` housekeeping (`<voipmt><cancel...>` / `<dismissapns...>`) with no real invite.
        if (lower.contains("type=\"ilinkvoip\"") || lower.contains("type='ilinkvoip'"))
            && lower.contains("<voipmt")
            && !lower.contains("<invite")
            && (lower.contains("<cancel") || lower.contains("<dismissapns"))
        {
            return true;
        }
    }
    lower.starts_with("<newcount>")
        && lower.ends_with("</version>")
        && lower.contains("</newcount>")
        && lower.contains("<version>")
}

/// Reads an HTTP response body into UTF-8 text up to `max_bytes`, aborting on oversize responses.
async fn read_bounded_body(mut resp: reqwest::Response, max_bytes: usize) -> Result<String> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            anyhow::bail!("response exceeded {} bytes limit", max_bytes);
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
mod bridge_regression {
    use super::*;
    fn member(id: &str, name: &str) -> bridge_core::RoomMember {
        bridge_core::RoomMember {
            chatroom_id: "r".into(),
            wxid: id.into(),
            nickname: name.into(),
            display_name: String::new(),
        }
    }
    #[test]
    fn mentions_respect_boundaries_and_ambiguity() {
        let mut members = vec![member("a", "李"), member("b", "李华")];
        assert_eq!(
            resolve_direct_room_mentions("@李华 好", &members, "me")
                .unwrap()
                .1,
            "b"
        );
        assert_eq!(
            resolve_direct_room_mentions("id@李华 @李华明", &members, "me")
                .unwrap()
                .1,
            ""
        );
        members.push(member("c", "李华"));
        assert!(resolve_direct_room_mentions("@李华", &members, "me").is_none());
        assert!(mentions_owner(
            "<atuserlist><![CDATA[abc, me]]></atuserlist>",
            "me"
        ));
        assert!(!mentions_owner("<atuserlist>theme</atuserlist>", "me"));
    }
}

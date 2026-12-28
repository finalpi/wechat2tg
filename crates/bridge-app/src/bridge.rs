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
use telegram_mtproto::{
    BotMtprotoClient, MtprotoEvent, MtprotoRole, UserAuthStep, UserMtprotoClient,
};
use tokio::sync::{Mutex, RwLock};
use tracing::{debug, error, info, warn};
use wechat_pad::{
    RawAddMsg, WechatPadClient, extract_openim_push_nick, extract_qr_link, normalize_add_msg,
};

mod automation_exec;
mod binding_archive;
mod callbacks;
mod helpers;
mod lifecycle;
mod outbox_delivery;
mod slash_commands;
mod tg_forward;
pub(crate) mod tg_inbound;
mod wechat_inbound;
mod webui_auth;
use automation_exec::*;
use helpers::*;
pub(crate) use webui_auth::{SharedWechatAuthPort, WebuiQrAuthState};
pub(crate) use helpers::{
    MentionDisambigError, is_definite_wechat_send_rejection, is_likely_raw_wxid,
    prompt_cancel_button, prompt_cancel_markup, resolve_direct_room_mentions_from,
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

pub(crate) type InFlightDeliveryMap =
    Arc<std::sync::Mutex<HashMap<(String, String), Arc<tokio::sync::Notify>>>>;
pub(crate) type RecallMediaCache = std::sync::Mutex<VecDeque<((i64, i64), (String, String))>>;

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
    pub(crate) interactions: Arc<Mutex<InteractionStore>>,
    pub(crate) tg_ready: Arc<std::sync::atomic::AtomicBool>,
    startup_online_notified: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) effective_device_type: Arc<RwLock<String>>,
    pub(crate) webui_qr_auth: Arc<Mutex<WebuiQrAuthState>>,
    owner_id: Arc<std::sync::atomic::AtomicI64>,
    active_wxid: Arc<RwLock<Option<String>>>,
    recent_ids: Arc<Mutex<(HashSet<String>, VecDeque<String>)>>,
    pub(crate) group_create_lock: Arc<RwLock<()>>,
    classifier_state: Mutex<AccountClassifierState>,
    directory_backfill_lock: Mutex<()>,
    pub(crate) started_at: i64,
    pub(crate) wechat_connected_at: Arc<std::sync::atomic::AtomicI64>,
    archived: Mutex<HashSet<i64>>,
    in_flight_unarchives: Arc<std::sync::Mutex<HashMap<i64, Arc<tokio::sync::Notify>>>>,
    archive_trigger: Arc<tokio::sync::Notify>,
    archived_initialized: std::sync::atomic::AtomicBool,
    archive_flood_until: std::sync::atomic::AtomicI64,
    hb_failures: Arc<std::sync::atomic::AtomicU32>,
    sync_failures: Arc<std::sync::atomic::AtomicU32>,
    offline_alerted: Arc<std::sync::atomic::AtomicBool>,
    recovery_lock: Mutex<()>,
    recovery_backoff_until: Arc<std::sync::atomic::AtomicI64>,
    /// Per-conversation outbound echo barrier preventing WeChat self-echo arrival from
    /// racing ahead of `journal_telegram` receipt persistence (`v6` parity).
    outbound_send_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Active non-recall outbox deliveries keyed by `(wx_conversation_id, wx_msg_id)` so a
    /// rapid `RecallEdit` waits for an already-started upload to persist its link & media ID.
    pub(crate) in_flight_wx_deliveries: InFlightDeliveryMap,
    /// Bounded cache of recent spoiler-capable Telegram media `(chat_id, msg_id) -> (kind, file_id)`
    /// (`photo`/`video`/`animation`) so `RecallEdit` can apply native `has_spoiler: true` in-place.
    pub(crate) recall_media_cache: RecallMediaCache,
    /// Pending Telegram native Forward batches awaiting debounce or confirmation card click.
    pub(crate) tg_forwards: Arc<Mutex<tg_forward::TgForwardManager>>,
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
        let initial_dt = cfg.wx_device_type.clone();
        let initial_tg_ready = tg.is_enabled() && bot_id > 0;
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
            interactions: Arc::new(Mutex::new(InteractionStore::default())),
            tg_ready: Arc::new(std::sync::atomic::AtomicBool::new(initial_tg_ready)),
            startup_online_notified: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            effective_device_type: Arc::new(RwLock::new(initial_dt.clone())),
            webui_qr_auth: Arc::new(Mutex::new(WebuiQrAuthState {
                device_type: initial_dt,
                ..Default::default()
            })),
            owner_id: Arc::new(std::sync::atomic::AtomicI64::new(initial_owner)),
            active_wxid: Arc::new(RwLock::new(None)),
            recent_ids: Arc::new(Mutex::new((HashSet::new(), VecDeque::new()))),
            group_create_lock: Arc::new(RwLock::new(())),
            classifier_state: Mutex::new(AccountClassifierState::default()),
            directory_backfill_lock: Mutex::new(()),
            started_at: Utc::now().timestamp(),
            wechat_connected_at: Arc::new(std::sync::atomic::AtomicI64::new(Utc::now().timestamp())),
            archived: Mutex::new(load_auto_archived_state()),
            in_flight_unarchives: Arc::new(std::sync::Mutex::new(HashMap::new())),
            archive_trigger,
            archived_initialized: std::sync::atomic::AtomicBool::new(false),
            archive_flood_until: std::sync::atomic::AtomicI64::new(0),
            hb_failures: Arc::new(std::sync::atomic::AtomicU32::new(0)),
            sync_failures: Arc::new(std::sync::atomic::AtomicU32::new(0)),
            offline_alerted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            recovery_lock: Mutex::new(()),
            recovery_backoff_until: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            outbound_send_locks: Mutex::new(HashMap::new()),
            in_flight_wx_deliveries: Arc::new(std::sync::Mutex::new(HashMap::new())),
            recall_media_cache: std::sync::Mutex::new(VecDeque::new()),
            tg_forwards: Arc::new(Mutex::new(tg_forward::TgForwardManager::default())),
        })
    }

    pub fn is_telegram_ready(&self) -> bool {
        self.tg.is_enabled() && self.tg_ready.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Creates a Telegram-attached `Bridge` sharing all live WeChat/WebUI runtime state from `self`.
    /// Used when Telegram Bot API becomes reachable after startup in resilient degraded mode.
    pub fn with_telegram_runtime(
        &self,
        tg: TelegramClient,
        bot_id: i64,
        bot_username: Option<String>,
        bot_mtproto: Option<BotMtprotoClient>,
        user_mtproto: Option<UserMtprotoClient>,
        resolved_owner_id: Option<i64>,
    ) -> Arc<Self> {
        if let Some(uid) = resolved_owner_id
            && uid > 0
            && self.owner_id() == 0
        {
            self.owner_id
                .store(uid, std::sync::atomic::Ordering::SeqCst);
        }
        self.tg_ready
            .store(tg.is_enabled() && bot_id > 0, std::sync::atomic::Ordering::SeqCst);
        Arc::new(Self {
            cfg: self.cfg.clone(),
            store: Arc::clone(&self.store),
            wx: self.wx.clone(),
            tg,
            bot_id,
            bot_username,
            bot_mtproto,
            user_mtproto,
            media: self.media.clone(),
            webui_state: self.webui_state.clone(),
            runtime_cfg: Arc::clone(&self.runtime_cfg),
            sender_streak: TelegramSenderStreak::default(),
            interactions: Arc::clone(&self.interactions),
            tg_ready: Arc::clone(&self.tg_ready),
            startup_online_notified: Arc::clone(&self.startup_online_notified),
            effective_device_type: Arc::clone(&self.effective_device_type),
            webui_qr_auth: Arc::clone(&self.webui_qr_auth),
            owner_id: Arc::clone(&self.owner_id),
            active_wxid: Arc::clone(&self.active_wxid),
            recent_ids: Arc::clone(&self.recent_ids),
            group_create_lock: Arc::new(RwLock::new(())),
            classifier_state: Mutex::new(AccountClassifierState::default()),
            directory_backfill_lock: Mutex::new(()),
            started_at: self.started_at,
            wechat_connected_at: Arc::clone(&self.wechat_connected_at),
            archived: Mutex::new(load_auto_archived_state()),
            in_flight_unarchives: Arc::clone(&self.in_flight_unarchives),
            archive_trigger: Arc::clone(&self.archive_trigger),
            archived_initialized: std::sync::atomic::AtomicBool::new(false),
            archive_flood_until: std::sync::atomic::AtomicI64::new(0),
            hb_failures: Arc::clone(&self.hb_failures),
            sync_failures: Arc::clone(&self.sync_failures),
            offline_alerted: Arc::clone(&self.offline_alerted),
            recovery_lock: Mutex::new(()),
            recovery_backoff_until: Arc::clone(&self.recovery_backoff_until),
            outbound_send_locks: Mutex::new(HashMap::new()),
            in_flight_wx_deliveries: Arc::clone(&self.in_flight_wx_deliveries),
            recall_media_cache: std::sync::Mutex::new(VecDeque::new()),
            tg_forwards: Arc::clone(&self.tg_forwards),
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
            && self.is_telegram_ready()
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
        if self.is_telegram_ready() {
            let commands =
                crate::commands::welcome::commands_for(&self.runtime_cfg.read().await.language);
            let _ = self.tg.set_my_commands(&commands).await;
        }
    }

    pub fn active_wxid_handle(&self) -> Arc<tokio::sync::RwLock<Option<String>>> {
        Arc::clone(&self.active_wxid)
    }

    pub async fn active_wxid(&self) -> Option<String> {
        self.active_wxid.read().await.clone()
    }

}

type DirectMentionResolveResult = Result<(String, String), MentionDisambigError>;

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

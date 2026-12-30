mod bridge;
mod channels;
mod commands;
mod config;
mod consumer;
mod delivery;
mod ingress;
mod interactions;
mod journal;
mod notices;
mod notify;
mod routing;
mod templates;
mod tencent_asr;
mod transfer_progress;

use anyhow::Result;
use async_trait::async_trait;
use bridge::Bridge;
use bridge_media::MediaConverter;
use bridge_storage::BridgeStore;
use bridge_webui::{
    TelegramAuthStatus, TelegramBridgePort, TelegramBridgeStatus, WebUiEvent, WebUiState,
};
use config::AppConfig;
use std::sync::Arc;
use std::time::Duration;
use telegram::TelegramClient;
use telegram_mtproto::{BotMtprotoClient, MtprotoConfig, MtprotoEvent, UserMtprotoClient};
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};
use tracing_subscriber::EnvFilter;
use wechat_pad::{CallbackEvent, WechatPadClient, run_callback_server_with_active};

#[derive(Default)]
struct TelegramPortRuntime {
    bot_connected: bool,
    bot_id: Option<i64>,
    bot_username: Option<String>,
    bot_error: Option<String>,
    mtproto_configured: bool,
    bot_mtproto: Option<BotMtprotoClient>,
    user_mtproto: Option<UserMtprotoClient>,
}

struct AttachedTelegramPort {
    tg: TelegramClient,
    store: Arc<dyn BridgeStore>,
    bot_token: String,
    tg_owner_id: i64,
    runtime: Arc<tokio::sync::RwLock<TelegramPortRuntime>>,
    runtime_cfg: Arc<tokio::sync::RwLock<bridge_core::BotRuntimeConfig>>,
    archive_trigger: Arc<tokio::sync::Notify>,
    bridge: Arc<tokio::sync::RwLock<Option<Arc<Bridge>>>>,
    webui_state: Arc<tokio::sync::OnceCell<Arc<WebUiState>>>,
}

impl AttachedTelegramPort {
    async fn finalize_tg_user_signin(&self, user_id: i64) {
        let bridge_opt = self.bridge.read().await.clone();
        if let Some(ref b) = bridge_opt {
            if user_id > 0 && b.owner_id() == 0 {
                let _ = b.claim_owner(user_id).await;
            }
            if b.cfg.auto_organize_folder {
                let rt = self.runtime.read().await;
                if let (Some(u), Some(bid)) = (rt.user_mtproto.clone(), rt.bot_id) {
                    let bun = rt.bot_username.clone();
                    tokio::spawn(async move {
                        let _ = u.ensure_primary_folder(bid, bun.as_deref()).await;
                    });
                }
            }
        }
        if let Some(wui) = self.webui_state.get() {
            let wx_on = bridge_opt
                .as_ref()
                .is_some_and(|b| b.active_wxid_handle().try_read().ok().is_some_and(|g| g.is_some()));
            wui.publish_event(WebUiEvent::StatusChanged {
                wechat_logged_in: wx_on,
            });
        }
    }
}

#[async_trait]
impl TelegramBridgePort for AttachedTelegramPort {
    async fn status(&self) -> TelegramBridgeStatus {
        let (bot_id, bot_username, bot_mtproto_ready, user_mtproto) = {
            let rt = self.runtime.read().await;
            (
                rt.bot_id,
                rt.bot_username.clone(),
                rt.bot_mtproto.is_some(),
                rt.user_mtproto.clone(),
            )
        };
        let user_auth = match user_mtproto {
            Some(u) => u.is_authorized().await,
            None => false,
        };
        let bound_count = self
            .store
            .list_bindings()
            .await
            .map(|b| b.len())
            .unwrap_or(0);
        TelegramBridgeStatus {
            enabled: true,
            bot_id,
            bot_username,
            user_mtproto_authorized: user_auth,
            bot_mtproto_ready,
            bound_count,
        }
    }

    fn mini_app_owner_id(&self) -> Option<i64> {
        if let Ok(guard) = self.bridge.try_read()
            && let Some(b) = guard.as_ref()
        {
            let live = b.owner_id();
            if live > 0 {
                return Some(live);
            }
        }
        (self.tg_owner_id > 0).then_some(self.tg_owner_id)
    }

    fn polling_health(&self) -> serde_json::Value {
        if let Ok(rt) = self.runtime.try_read()
            && !rt.bot_connected
        {
            return serde_json::json!({
                "healthy": false,
                "state": "reconnecting",
                "lastError": rt.bot_error,
            });
        }
        self.tg.polling_health()
    }

    async fn probe_custom_emoji(&self) -> Result<bool> {
        if !self.runtime.read().await.bot_connected {
            anyhow::bail!(if bridge_core::is_default_language_en() {
                "Telegram Bot is not connected yet"
            } else {
                "Telegram Bot 尚未连接"
            });
        }
        let owner = self
            .mini_app_owner_id()
            .ok_or_else(|| anyhow::anyhow!("owner unavailable"))?;
        let supported = self.tg.probe_custom_emoji_button(owner).await?;
        let cache_json = self.tg.export_custom_emoji_cache().to_string();
        let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
        Ok(supported)
    }

    async fn verify_mini_app_init_data(&self, init_data: &str) -> Result<bool> {
        Ok(self.verify_mini_app_init_data_detailed(init_data).await?
            == bridge_webui::MiniAppAuthVerdict::Authorized)
    }

    async fn verify_mini_app_init_data_detailed(
        &self,
        init_data: &str,
    ) -> Result<bridge_webui::MiniAppAuthVerdict> {
        let owner_id = if let Some(live) = self.mini_app_owner_id() {
            live
        } else {
            self.store
                .get_v6_bot_config()
                .await
                .ok()
                .flatten()
                .map(|c| c.chat_id)
                .unwrap_or(0)
        };
        if owner_id <= 0 {
            return Ok(bridge_webui::MiniAppAuthVerdict::Unauthorized);
        }
        let now_secs = chrono::Utc::now().timestamp();
        Ok(verify_telegram_webapp_init_data_detailed(
            init_data,
            &self.bot_token,
            owner_id,
            now_secs,
        ))
    }

    async fn mark_revoked(&self, chat_id: i64, message_id: i64) -> Result<bool> {
        if !self.runtime.read().await.bot_connected {
            return Ok(false);
        }
        Ok(self.tg.mark_revoked(chat_id, message_id).await)
    }

    async fn mark_revoked_in_topic(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        message_id: i64,
    ) -> Result<bool> {
        if !self.runtime.read().await.bot_connected {
            return Ok(false);
        }
        Ok(self
            .tg
            .mark_revoked_in_topic(chat_id, topic_id, message_id, None)
            .await)
    }

    async fn mark_revoked_status(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        message_id: i64,
    ) -> &'static str {
        if !self.runtime.read().await.bot_connected {
            return "failed";
        }
        match self
            .tg
            .mark_revoked_in_topic_result(chat_id, topic_id, message_id, None)
            .await
        {
            Ok(()) => "synced",
            Err(err) if err.delivery_uncertain() => "unknown",
            Err(_) => "failed",
        }
    }

    async fn ensure_binding_for_wxid(&self, wxid: &str) -> Result<Option<bridge_core::Binding>> {
        if !self.runtime.read().await.bot_connected {
            return Ok(None);
        }
        let bridge = self.bridge.read().await.clone();
        let Some(bridge) = bridge else {
            return Ok(None);
        };
        bridge.ensure_binding_for_wxid_webui(wxid).await
    }

    async fn send_automation_text(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        text: &str,
    ) -> Result<()> {
        if !self.runtime.read().await.bot_connected {
            anyhow::bail!("telegramOffline");
        }
        self.tg
            .send_message(
                chat_id,
                &bridge_core::escape_html(text),
                &telegram::SendOptions {
                    topic_id,
                    raw_wechat_content: true,
                    ..Default::default()
                },
            )
            .await?;
        Ok(())
    }

    async fn on_bot_config_updated(&self, cfg: &bridge_core::BotRuntimeConfig) {
        let lang_en = cfg.language.starts_with("en");
        bridge_core::set_default_language_en(lang_en);
        bridge_automation::set_default_language_en(lang_en);
        telegram::set_default_language_en(lang_en);
        telegram_mtproto::set_default_language_en(lang_en);
        telegram::set_bot_ui_emoji_enabled(cfg.bot_ui_emoji);
        let (enabled_now, lang_changed) = {
            let mut guard = self.runtime_cfg.write().await;
            let was_archive = guard.auto_archive;
            let was_lang = guard.language.clone();
            *guard = cfg.clone();
            (!was_archive && cfg.auto_archive, was_lang != cfg.language)
        };
        if lang_changed && self.runtime.read().await.bot_connected {
            let cmds = crate::commands::welcome::commands_for(&cfg.language);
            let _ = self.tg.set_my_commands(&cmds).await;
        }
        if enabled_now {
            self.archive_trigger.notify_one();
        }
    }

    async fn telegram_auth_status(&self) -> TelegramAuthStatus {
        let (bot_connected, bot_id, bot_username, bot_error, mtproto_configured, user) = {
            let rt = self.runtime.read().await;
            (
                rt.bot_connected,
                rt.bot_id,
                rt.bot_username.clone(),
                rt.bot_error.clone(),
                rt.mtproto_configured,
                rt.user_mtproto.clone(),
            )
        };
        let mtproto_ready = user.is_some();
        let (user_authorized, user_summary, step, password_hint) = match user {
            Some(u) => {
                if u.is_authorized().await {
                    let summary = u.me_summary().await;
                    (true, summary, "authorized".to_string(), None)
                } else {
                    let (st, hint) = u.pending_auth_info().await;
                    (false, None, st.to_string(), hint)
                }
            }
            None => (false, None, "idle".to_string(), None),
        };
        TelegramAuthStatus {
            enabled: true,
            bot_connected,
            bot_id,
            bot_username,
            bot_error,
            mtproto_configured,
            mtproto_ready,
            user_authorized,
            user_summary,
            step,
            password_hint,
            message: None,
        }
    }

    async fn request_tg_login_code(&self, phone: &str) -> Result<TelegramAuthStatus> {
        let en = bridge_core::is_default_language_en();
        let user = self
            .runtime
            .read()
            .await
            .user_mtproto
            .clone()
            .ok_or_else(|| {
                anyhow::anyhow!(if en {
                    "Telegram user account client is not ready yet (configure API_ID / API_HASH and verify Telegram network connectivity)"
                } else {
                    "Telegram 个人号客户端尚未就绪（请先配置 API_ID / API_HASH 并确保 Telegram 网络连通）"
                })
            })?;
        if user.is_authorized().await {
            return Ok(self.telegram_auth_status().await);
        }
        user.request_login_code(phone).await?;
        let mut st = self.telegram_auth_status().await;
        st.message = Some(
            if en {
                "Verification code sent to your Telegram app or via SMS. Please enter the code."
            } else {
                "验证码已发送到你的 Telegram 客户端或手机短信，请输入验证码"
            }
            .into(),
        );
        Ok(st)
    }

    async fn submit_tg_login_code(&self, code: &str) -> Result<TelegramAuthStatus> {
        let en = bridge_core::is_default_language_en();
        let user = self
            .runtime
            .read()
            .await
            .user_mtproto
            .clone()
            .ok_or_else(|| {
                anyhow::anyhow!(if en {
                    "Telegram user account client is not ready yet"
                } else {
                    "Telegram 个人号客户端尚未就绪"
                })
            })?;
        match user.submit_code(code).await? {
            telegram_mtproto::UserAuthStep::SignedIn { user_id, .. } => {
                self.finalize_tg_user_signin(user_id).await;
                let mut st = self.telegram_auth_status().await;
                st.message = Some(
                    if en {
                        "Telegram user account logged in successfully"
                    } else {
                        "Telegram 个人号登录成功"
                    }
                    .into(),
                );
                Ok(st)
            }
            telegram_mtproto::UserAuthStep::PasswordRequired { hint } => {
                let mut st = self.telegram_auth_status().await;
                st.password_hint = hint;
                st.message = Some(
                    if en {
                        "Two-step verification is enabled on this account. Please enter your 2FA cloud password."
                    } else {
                        "该账号开启了两步验证，请输入 2FA 云密码"
                    }
                    .into(),
                );
                Ok(st)
            }
            telegram_mtproto::UserAuthStep::CodeSent { .. } => {
                Ok(self.telegram_auth_status().await)
            }
        }
    }

    async fn submit_tg_2fa_password(&self, password: &str) -> Result<TelegramAuthStatus> {
        let en = bridge_core::is_default_language_en();
        let user = self
            .runtime
            .read()
            .await
            .user_mtproto
            .clone()
            .ok_or_else(|| {
                anyhow::anyhow!(if en {
                    "Telegram user account client is not ready yet"
                } else {
                    "Telegram 个人号客户端尚未就绪"
                })
            })?;
        match user.submit_2fa_password(password).await? {
            telegram_mtproto::UserAuthStep::SignedIn { user_id, .. } => {
                self.finalize_tg_user_signin(user_id).await;
                let mut st = self.telegram_auth_status().await;
                st.message = Some(
                    if en {
                        "Telegram user account logged in successfully"
                    } else {
                        "Telegram 个人号登录成功"
                    }
                    .into(),
                );
                Ok(st)
            }
            _ => Ok(self.telegram_auth_status().await),
        }
    }

    async fn cancel_tg_login(&self) -> Result<TelegramAuthStatus> {
        let en = bridge_core::is_default_language_en();
        if let Some(user) = self.runtime.read().await.user_mtproto.clone() {
            user.cancel_pending_auth().await;
        }
        let mut st = self.telegram_auth_status().await;
        st.message = Some(
            if en {
                "Telegram login cancelled"
            } else {
                "已取消 Telegram 登录"
            }
            .into(),
        );
        Ok(st)
    }

    async fn logout_tg_user(&self) -> Result<TelegramAuthStatus> {
        let en = bridge_core::is_default_language_en();
        let user = self
            .runtime
            .read()
            .await
            .user_mtproto
            .clone()
            .ok_or_else(|| {
                anyhow::anyhow!(if en {
                    "Telegram user account is not enabled"
                } else {
                    "Telegram 个人号未启用"
                })
            })?;
        user.sign_out().await?;
        if let Some(wui) = self.webui_state.get() {
            let bridge_opt = self.bridge.read().await.clone();
            let wx_on = bridge_opt
                .as_ref()
                .is_some_and(|b| b.active_wxid_handle().try_read().ok().is_some_and(|g| g.is_some()));
            wui.publish_event(WebUiEvent::StatusChanged {
                wechat_logged_in: wx_on,
            });
        }
        let mut st = self.telegram_auth_status().await;
        st.message = Some(
            if en {
                "Logged out of Telegram user account"
            } else {
                "已退出 Telegram 个人号登录"
            }
            .into(),
        );
        Ok(st)
    }
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let digest = Sha256::digest(key);
        k_block[..32].copy_from_slice(&digest);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

fn percent_decode_strict(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                if i + 2 >= bytes.len() {
                    return None;
                }
                let hi = (bytes[i + 1] as char).to_digit(16)?;
                let lo = (bytes[i + 2] as char).to_digit(16)?;
                out.push(((hi << 4) | lo) as u8);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    let b = hex.as_bytes();
    for i in 0..32 {
        let hi = (b[i * 2] as char).to_digit(16)?;
        let lo = (b[i * 2 + 1] as char).to_digit(16)?;
        out[i] = ((hi << 4) | lo) as u8;
    }
    Some(out)
}

/// Exact port of `origin/v6:src/webui/mini-app-auth.ts` `validate()` + owner check,
/// distinguishing invalid/expired HMAC (`Unauthorized`) from non-owner Telegram user (`Forbidden`).
fn verify_telegram_webapp_init_data_detailed(
    init_data: &str,
    bot_token: &str,
    owner_id: i64,
    now_secs: i64,
) -> bridge_webui::MiniAppAuthVerdict {
    use bridge_webui::MiniAppAuthVerdict;
    if bot_token.trim().is_empty()
        || init_data.is_empty()
        || init_data.len() > 16 * 1024
        || owner_id <= 0
    {
        return MiniAppAuthVerdict::Unauthorized;
    }
    let mut fields: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for part in init_data.split('&') {
        let Some((raw_k, raw_v)) = part.split_once('=') else {
            return MiniAppAuthVerdict::Unauthorized;
        };
        let (Some(k), Some(v)) = (percent_decode_strict(raw_k), percent_decode_strict(raw_v))
        else {
            return MiniAppAuthVerdict::Unauthorized;
        };
        if k.is_empty() || fields.contains_key(&k) {
            return MiniAppAuthVerdict::Unauthorized;
        }
        fields.insert(k, v);
    }
    let Some(hash_hex) = fields.get("hash") else {
        return MiniAppAuthVerdict::Unauthorized;
    };
    let Some(provided_hash) = decode_hex_32(hash_hex) else {
        return MiniAppAuthVerdict::Unauthorized;
    };
    let Some(auth_date_str) = fields.get("auth_date") else {
        return MiniAppAuthVerdict::Unauthorized;
    };
    if auth_date_str.is_empty() || !auth_date_str.bytes().all(|b| b.is_ascii_digit()) {
        return MiniAppAuthVerdict::Unauthorized;
    }
    let Ok(auth_date) = auth_date_str.parse::<i64>() else {
        return MiniAppAuthVerdict::Unauthorized;
    };
    let age = now_secs - auth_date;
    if !(-30..=300).contains(&age) {
        return MiniAppAuthVerdict::Unauthorized;
    }
    let Some(raw_user) = fields.get("user") else {
        return MiniAppAuthVerdict::Unauthorized;
    };

    let data_check_string = fields
        .iter()
        .filter(|(k, _)| k.as_str() != "hash")
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\n");

    let secret = hmac_sha256(b"WebAppData", bot_token.as_bytes());
    let expected = hmac_sha256(&secret, data_check_string.as_bytes());
    let mut diff = 0u8;
    for (&a, &b) in expected.iter().zip(provided_hash.iter()) {
        diff |= a ^ b;
    }
    if diff != 0 {
        return MiniAppAuthVerdict::Unauthorized;
    }

    let Ok(user_val) = serde_json::from_str::<serde_json::Value>(raw_user) else {
        return MiniAppAuthVerdict::Unauthorized;
    };
    let Some(uid) = user_val.get("id").and_then(|v| v.as_i64()) else {
        return MiniAppAuthVerdict::Unauthorized;
    };
    if uid == owner_id {
        MiniAppAuthVerdict::Authorized
    } else {
        MiniAppAuthVerdict::Forbidden
    }
}

#[cfg(test)]
fn verify_telegram_webapp_init_data(
    init_data: &str,
    bot_token: &str,
    owner_id: i64,
    now_secs: i64,
) -> bool {
    verify_telegram_webapp_init_data_detailed(init_data, bot_token, owner_id, now_secs)
        == bridge_webui::MiniAppAuthVerdict::Authorized
}

fn invoked_bin_name() -> String {
    std::env::args_os()
        .next()
        .and_then(|p| {
            std::path::Path::new(&p)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
}

/// Offline helper invoked in a new private staging directory by `switch_state.py`
/// (multicall entrypoint when invoked as `prepare-state` or inside `.rs-switch-staging`).
/// Never reads deployment credentials, connects to a network, or starts consumers.
async fn run_prepare_state(args: &[String]) -> Result<()> {
    anyhow::ensure!(
        args.len() == 1 && std::path::Path::new(".rs-switch-staging").is_file(),
        "Run scripts/switch_state.py on a stopped snapshot"
    );
    anyhow::ensure!(
        matches!(
            args[0].as_str(),
            "off" | "official_only" | "categorized" | "unified"
        ),
        "invalid mode"
    );
    let store =
        bridge_storage::sqlite::SqliteStore::connect("sqlite://./wechat2tg.db?mode=rwc").await?;
    store.import_v6_for_mode(&args[0]).await?;
    store.checkpoint_offline().await?;
    Ok(())
}

fn build_env_filter(default_level: &str) -> EnvFilter {
    let base = std::env::var("RUST_LOG")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_level.to_owned());
    let is_verbose_global = matches!(base.to_ascii_lowercase().as_str(), "debug" | "trace");
    let mut spec = base.clone();
    if !is_verbose_global {
        for (prefix, directive) in [
            (
                "grammers",
                "grammers_session=warn,grammers_mtsender=warn,grammers_mtproto=warn,grammers_client=warn",
            ),
            ("sqlx", "sqlx::query=warn"),
            ("rumqttc", "rumqttc=warn"),
        ] {
            if !base.contains(prefix) {
                spec.push(',');
                spec.push_str(directive);
            }
        }
    }
    EnvFilter::try_new(&spec).unwrap_or_else(|_| EnvFilter::new(default_level))
}

/// Standalone WeChat WebUI entrypoint (multicall when invoked as `wechat-webui`).
async fn run_standalone_webui() -> Result<()> {
    use anyhow::Context;
    use std::net::SocketAddr;
    use std::path::PathBuf;

    let default_level = match std::env::var("LOG_LEVEL")
        .unwrap_or_else(|_| "info".into())
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "fatal" | "error" => "error",
        "warn" => "warn",
        "debug" => "debug",
        "trace" => "trace",
        _ => "info",
    };
    tracing_subscriber::fmt()
        .with_env_filter(build_env_filter(default_level))
        .init();

    let database_url = config::database_url();
    let is_token_cli = std::env::args().any(|arg| arg == "--webui-token");
    let (prelocked_sqlite, _handoff_outcome) = if !is_token_cli {
        bridge_storage::handoff::prepare_sqlite_auto_handoff(&database_url, None, None).await?
    } else {
        (None, bridge_storage::handoff::HandoffOutcome::NotApplicable)
    };
    let _sqlite_lock = if !is_token_cli
        && prelocked_sqlite.is_none()
        && database_url.trim().starts_with("sqlite:")
    {
        let p = bridge_storage::sqlite_path(&database_url)?;
        if p.as_os_str() != ":memory:" {
            Some(bridge_storage::handoff::acquire_sqlite_consumer_lock(&p)?)
        } else {
            None
        }
    } else {
        prelocked_sqlite
    };
    let store = bridge_storage::connect(&database_url).await?;
    if !is_token_cli {
        bridge_storage::handoff::mark_rs_active(&database_url)?;
        let _ = bridge_webui::migrate_legacy_message_templates(store.as_ref()).await;
    }
    let saved = bridge_webui::v6_environment(store.as_ref()).await?;
    if let Ok(Some(bot_cfg)) = store.get_v6_bot_config().await {
        let en = bot_cfg.language.starts_with("en");
        bridge_core::set_default_language_en(en);
        bridge_automation::set_default_language_en(en);
        telegram::set_default_language_en(en);
        telegram_mtproto::set_default_language_en(en);
    }
    let option = |key: &str| std::env::var(key).ok().filter(|v| !v.trim().is_empty());
    if option("WEBUI_ENABLED").is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "false" | "0" | "off"
        )
    }) {
        anyhow::bail!("Cannot start standalone server with WEBUI_ENABLED=false");
    }
    let wx_server_url = option("WX_SERVER_URL")
        .or_else(|| option("BASE_API"))
        .or_else(|| saved.get("BASE_API").cloned().filter(|v| !v.is_empty()))
        .or_else(|| option("WX_SERVER_DEFAULT_URL"))
        .unwrap_or_else(|| "http://127.0.0.1:8058/api".into());

    let host = option("WEBUI_HOST").unwrap_or_else(|| "127.0.0.1".into());
    let port: u16 = option("WEBUI_PORT")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(17863);
    let bind_addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .context("invalid WEBUI_HOST:WEBUI_PORT")?;

    let auth_token = option("WEBUI_TOKEN");
    let static_dir = option("WEBUI_STATIC_DIR").map(PathBuf::from).or_else(|| {
        ["dist/webui/public", "webui/dist"]
            .into_iter()
            .map(PathBuf::from)
            .find(|p| p.is_dir())
    });

    let auth_token = bridge_webui::resolve_auth_token(auth_token, store.as_ref()).await;
    if std::env::args().any(|arg| arg == "--webui-token") {
        println!("{}", auth_token.context("WebUI token unavailable")?);
        return Ok(());
    }
    let (mcp_write, mcp_read) = bridge_webui::resolve_mcp_tokens(store.as_ref()).await;
    let wx_proxy = option("WX_PROXY_IP")
        .or_else(|| option("WX_PROXY_HOST"))
        .or_else(|| saved.get("WX_PROXY_IP").cloned().filter(|v| !v.is_empty()))
        .or_else(|| saved.get("WX_PROXY_HOST").cloned().filter(|v| !v.is_empty()))
        .map(|ip| wechat_pad::ProxyInfo {
            proxy_ip: ip,
            proxy_user: option("WX_PROXY_USER")
                .or_else(|| option("WX_PROXY_USERNAME"))
                .or_else(|| saved.get("WX_PROXY_USER").cloned().filter(|v| !v.is_empty()))
                .or_else(|| saved.get("WX_PROXY_USERNAME").cloned().filter(|v| !v.is_empty()))
                .unwrap_or_default(),
            proxy_password: option("WX_PROXY_PASSWORD")
                .or_else(|| saved.get("WX_PROXY_PASSWORD").cloned())
                .unwrap_or_default(),
        });
    let wx = Arc::new(
        WechatPadClient::new(&wx_server_url, wx_proxy)?.with_send_settings(&saved),
    );

    let existing_session = store.get_session().await?;
    let candidate_wxid = match existing_session.as_ref() {
        Some(s) => Some(s.wxid.clone()),
        None => match option("WX_WXID") {
            Some(w) => Some(w),
            None => store.discover_legacy_v6_wxid().await.ok().flatten(),
        },
    };
    if let Some(wxid) = candidate_wxid
        && wx.heartbeat_alive(&wxid).await.unwrap_or(false)
    {
        let (dev_id, dev_name) = wx
            .get_cache_info(&wxid)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let device_type = option("WX_DEVICE_TYPE")
            .or_else(|| option("DEVICE_TYPE"))
            .or_else(|| saved.get("DEVICE_TYPE").cloned())
            .unwrap_or_else(|| "ipad".into());
        let nickname = existing_session
            .filter(|s| s.wxid == wxid)
            .map(|s| s.nickname)
            .unwrap_or_default();
        let _ = store
            .save_session(&bridge_core::AccountSession {
                wxid: wxid.clone(),
                nickname,
                device_type,
                device_id: dev_id,
                device_name: dev_name,
                updated_at: chrono::Utc::now().timestamp(),
            })
            .await;
        info!(%wxid, "standalone wechat-webui attached to active wx2tg-server session");
    }

    info!(
        %bind_addr,
        wx_server_url = %wx_server_url,
        has_token = auth_token.is_some(),
        has_static = static_dir.is_some(),
        "starting standalone wechat-webui (Telegram disabled)"
    );

    let state =
        WebUiState::with_mcp_tokens(store, wx, auth_token, mcp_write, mcp_read, static_dir, None);
    bridge_webui::serve(bind_addr, state).await
}

fn main() -> Result<()> {
    let bin_name = invoked_bin_name();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if bin_name == "prepare-state"
        || (args.len() == 1
            && matches!(
                args[0].as_str(),
                "off" | "official_only" | "categorized" | "unified"
            )
            && std::path::Path::new(".rs-switch-staging").is_file())
    {
        return tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(run_prepare_state(&args));
    }

    let _ = dotenvy::dotenv();
    let workers = std::env::var("TOKIO_WORKER_THREADS")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .map(|n| n.clamp(1, 32))
        .unwrap_or(2);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .max_blocking_threads(8)
        .enable_all()
        .thread_stack_size(4 * 1024 * 1024)
        .build()?;
    if bin_name == "wechat-webui" {
        rt.block_on(run_standalone_webui())
    } else {
        rt.block_on(run_bridge())
    }
}

async fn run_bridge() -> Result<()> {
    let database_url = config::database_url();
    let is_token_cli = std::env::args().any(|arg| arg == "--webui-token");
    let env_forum_override = std::env::var("FORUM_TOPICS_MODE")
        .ok()
        .map(|m| m.trim().to_ascii_lowercase())
        .filter(|m| !m.is_empty());
    let official_topics_env = [
        "OFFICIAL_ACCOUNT_FORUM_ENABLED",
        "OFFICIAL_ACCOUNT_TOPICS_ENABLED",
    ]
    .iter()
    .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
    .map(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    });
    let (prelocked_sqlite, handoff_outcome) = if !is_token_cli {
        bridge_storage::handoff::prepare_sqlite_auto_handoff(
            &database_url,
            env_forum_override.as_deref(),
            official_topics_env,
        )
        .await?
    } else {
        (None, bridge_storage::handoff::HandoffOutcome::NotApplicable)
    };
    let store = bridge_storage::connect(&database_url).await?;
    let saved = bridge_webui::v6_environment(store.as_ref()).await?;
    let level = std::env::var("LOG_LEVEL")
        .ok()
        .or_else(|| saved.get("LOG_LEVEL").cloned())
        .unwrap_or_else(|| "info".into());
    let level = match level.to_ascii_lowercase().as_str() {
        "fatal" | "error" => "error",
        "warn" => "warn",
        "debug" => "debug",
        "trace" => "trace",
        _ => "info",
    };
    tracing_subscriber::fmt()
        .with_env_filter(build_env_filter(level))
        .init();
    let mut cfg = AppConfig::from_settings(&saved)?;
    if is_token_cli {
        let token = bridge_webui::resolve_auth_token(cfg.webui_token.clone(), store.as_ref())
            .await
            .ok_or_else(|| anyhow::anyhow!("WebUI token unavailable"))?;
        println!("{token}");
        return Ok(());
    }
    match &handoff_outcome {
        bridge_storage::handoff::HandoffOutcome::MigratedFromV6 {
            refreshed,
            generation,
            forum_mode,
            bindings_imported,
            backup_dir,
        } => {
            info!(
                refreshed,
                generation,
                forum_mode = %forum_mode,
                bindings_imported,
                backup_dir = %backup_dir.display(),
                "auto-handoff from Node v6 completed"
            );
        }
        bridge_storage::handoff::HandoffOutcome::AlreadyRs { generation } => {
            info!(generation, "SQLite storage already active on Rust engine");
        }
        bridge_storage::handoff::HandoffOutcome::Disabled => {
            info!("SQLite auto-handoff disabled by environment");
        }
        bridge_storage::handoff::HandoffOutcome::NotApplicable => {}
    }
    info!(
        mode = %cfg.wx_receive_mode,
        tg_enabled = cfg.tg_enabled,
        webui_enabled = cfg.webui_enabled,
        "starting wechat2tg-rs"
    );
    anyhow::ensure!(
        cfg.tg_enabled || cfg.webui_enabled,
        "TG_ENABLED and WEBUI_ENABLED are both false"
    );
    let previous = store.get_v6_bot_config().await?.unwrap_or_default();
    let initial_lang_en = previous.language.starts_with("en");
    bridge_core::set_default_language_en(initial_lang_en);
    bridge_automation::set_default_language_en(initial_lang_en);
    telegram::set_default_language_en(initial_lang_en);
    telegram_mtproto::set_default_language_en(initial_lang_en);
    if cfg.tg_owner_id == 0 {
        cfg.tg_owner_id = previous.chat_id;
    }
    if cfg.tg_enabled {
        anyhow::ensure!(
            cfg.tg_owner_id >= 0,
            "TG_OWNER_ID must be non-negative (or unset to claim on first /start)"
        );
        anyhow::ensure!(
            previous.chat_id <= 0 || cfg.tg_owner_id == 0 || previous.chat_id == cfg.tg_owner_id,
            "TG_OWNER_ID differs from the stored owner. Use a separate database for a different account."
        );
        if cfg.tg_owner_id == 0 {
            info!("TG_OWNER_ID unset on fresh install; first private /start, /login, or WebUI Telegram login will claim owner");
        }
    }
    if let Some(expected) = cfg.wx_wxid.as_deref() {
        let existing = match store.get_session().await? {
            Some(session) => Some(session.wxid),
            None => store.get_kv("v6-wxid").await?,
        };
        anyhow::ensure!(
            existing.as_deref().is_none_or(|old| old == expected),
            "WX_WXID differs from the account in storage"
        );
    }
    // Always acquire the consumer lock in run_bridge (both standalone WebUI/MCP + WeChat
    // and Telegram-enabled modes actively receive WeChat messages and persist to SQLite).
    let _consumer = consumer::Consumer::acquire_with_sqlite_lock(
        &database_url,
        store.clone(),
        prelocked_sqlite,
    )
    .await?;
    bridge_storage::handoff::mark_rs_active(&database_url)?;
    match bridge_webui::migrate_legacy_message_templates(store.as_ref()).await {
        Ok(true) => info!("upgraded legacy v6 default message templates to finalized v6 defaults"),
        Ok(false) => {}
        Err(err) => warn!(%err, "failed to check/upgrade legacy message templates"),
    }
    let forum_mode = cfg.forum_mode(&previous.forum_topics_mode);
    if cfg.forum_override.is_some() {
        cfg.official_account_forum_enabled = false;
    }
    let summary = store.import_v6_for_mode(&forum_mode).await?;
    if summary.bind_group_imported + summary.chat_topic_imported + summary.official_topic_imported
        > 0
    {
        info!(
            groups = summary.bind_group_imported,
            topics = summary.chat_topic_imported,
            official = summary.official_topic_imported,
            "imported legacy v6 bindings"
        );
    } else {
        debug!("checked v6 bindings (no new entries)");
    }

    notify::init(&saved);
    let wx = WechatPadClient::new(cfg.wx_server_url.clone(), cfg.wx_proxy.clone())?
        .with_send_settings(&saved);

    let shared_runtime_cfg = Arc::new(tokio::sync::RwLock::new(bridge_core::BotRuntimeConfig {
        bot_id: previous.bot_id,
        chat_id: cfg.tg_owner_id,
        forum_topics_mode: forum_mode,
        self_message: cfg.forward_self_messages,
        ..Default::default()
    }));
    let archive_trigger = Arc::new(tokio::sync::Notify::new());
    let port_bridge_slot: Arc<tokio::sync::RwLock<Option<Arc<Bridge>>>> =
        Arc::new(tokio::sync::RwLock::new(None));
    let tg_port_runtime = Arc::new(tokio::sync::RwLock::new(TelegramPortRuntime {
        mtproto_configured: cfg.tg_api_id.is_some() && cfg.tg_api_hash.is_some(),
        ..Default::default()
    }));
    let port_webui_cell: Arc<tokio::sync::OnceCell<Arc<WebUiState>>> =
        Arc::new(tokio::sync::OnceCell::new());

    let (tg_client, tg_port): (TelegramClient, Option<Arc<dyn TelegramBridgePort>>) =
        if cfg.tg_enabled {
            let tg = TelegramClient::new(
                cfg.bot_token.clone(),
                cfg.tg_api_base.as_deref(),
                cfg.tg_proxy.as_deref(),
            )?;
            if let Ok(Some(raw)) = store.get_kv("telegram-emoji-probe").await
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
            {
                tg.import_custom_emoji_cache(&val);
            }
            let port: Arc<dyn TelegramBridgePort> = Arc::new(AttachedTelegramPort {
                tg: tg.clone(),
                store: Arc::clone(&store),
                bot_token: cfg.bot_token.clone(),
                tg_owner_id: cfg.tg_owner_id,
                runtime: Arc::clone(&tg_port_runtime),
                runtime_cfg: Arc::clone(&shared_runtime_cfg),
                archive_trigger: Arc::clone(&archive_trigger),
                bridge: Arc::clone(&port_bridge_slot),
                webui_state: Arc::clone(&port_webui_cell),
            });
            (tg, Some(port))
        } else {
            info!(
                bind = %cfg.webui_bind,
                "Telegram disabled (BOT_TOKEN unset or TG_ENABLED=false); running full WeChat + WebUI + MCP mode"
            );
            (TelegramClient::disabled(), None)
        };

    // Start WebUI + MCP HTTP server immediately so users can log in to WeChat / Telegram
    // even if Telegram is disabled or temporarily unreachable.
    let webui_token =
        bridge_webui::resolve_auth_token(cfg.webui_token.clone(), store.as_ref()).await;
    let (mcp_write, mcp_read) = bridge_webui::resolve_mcp_tokens(store.as_ref()).await;
    let webui_state = WebUiState::with_mcp_tokens(
        Arc::clone(&store),
        Arc::new(wx.clone()),
        webui_token,
        mcp_write,
        mcp_read,
        cfg.webui_static_dir.clone(),
        tg_port,
    );
    let _ = port_webui_cell.set(Arc::clone(&webui_state));

    let media = MediaConverter::new(
        cfg.ffmpeg_bin.clone(),
        cfg.silk_decoder_bin.clone(),
        cfg.silk_encoder_bin.clone(),
    );
    let initial_bridge = Bridge::new(
        cfg.clone(),
        Arc::clone(&store),
        wx.clone(),
        tg_client.clone(),
        0,
        None,
        None,
        None,
        media,
        Some(Arc::clone(&webui_state)),
        Arc::clone(&shared_runtime_cfg),
        Arc::clone(&archive_trigger),
    );
    let bridge_slot = Arc::new(tokio::sync::RwLock::new(Arc::clone(&initial_bridge)));
    *port_bridge_slot.write().await = Some(Arc::clone(&initial_bridge));
    webui_state.set_wechat_auth(Arc::new(bridge::SharedWechatAuthPort {
        bridge: Arc::clone(&bridge_slot),
    }));

    if cfg.webui_enabled {
        let bind_addr = cfg.webui_bind;
        let state_bg = Arc::clone(&webui_state);
        tokio::spawn(async move {
            if let Err(err) = bridge_webui::serve(bind_addr, state_bg).await {
                error!(%err, "WebUI HTTP server exited");
            }
        });
    }

    initial_bridge.init_runtime_config().await;
    {
        let lang_en = shared_runtime_cfg.read().await.language.starts_with("en");
        bridge_core::set_default_language_en(lang_en);
        bridge_automation::set_default_language_en(lang_en);
        telegram::set_default_language_en(lang_en);
        telegram_mtproto::set_default_language_en(lang_en);
    }
    initial_bridge.restore_or_prompt_login().await?;

    // 1. WeChat receiver (callback server OR polling) — ALWAYS active, independent of Telegram!
    if cfg.wx_receive_mode.eq_ignore_ascii_case("callback") {
        let (tx, mut rx) = mpsc::channel::<CallbackEvent>(256);
        let bind_addr = cfg.wx_callback_bind;
        let active_handle = initial_bridge.active_wxid_handle();
        tokio::spawn(async move {
            if let Err(err) =
                run_callback_server_with_active(bind_addr, tx, Some(active_handle)).await
            {
                error!(%err, "WeChat callback server stopped");
            }
        });
        let cb_slot = Arc::clone(&bridge_slot);
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                let cb_bridge = Arc::clone(&*cb_slot.read().await);
                match ev {
                    CallbackEvent::Messages { wxid, msgs } => {
                        let active = cb_bridge.active_wxid().await;
                        if active.as_deref() != Some(wxid.as_str()) {
                            warn!(
                                callback_wxid = %wxid,
                                active_wxid = ?active,
                                "ignoring WeChat callback batch for non-active/logged-out account"
                            );
                            continue;
                        }
                        cb_bridge.handle_raw_wechat_batch(&wxid, msgs).await;
                    }
                    CallbackEvent::WakeSync { wxid } => {
                        let active = cb_bridge.active_wxid().await;
                        if active.as_deref() != Some(wxid.as_str()) {
                            continue;
                        }
                        cb_bridge.sync_once().await;
                    }
                }
            }
        });
        // 5-minute fallback sync safety net in callback mode (`v6` parity).
        let cb_sync_slot = Arc::clone(&bridge_slot);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(300));
            tick.tick().await;
            loop {
                tick.tick().await;
                let b = Arc::clone(&*cb_sync_slot.read().await);
                b.sync_once().await;
            }
        });
    } else {
        let poll_slot = Arc::clone(&bridge_slot);
        let interval_ms = cfg.wx_poll_interval_ms.max(500);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(interval_ms));
            loop {
                tick.tick().await;
                let b = Arc::clone(&*poll_slot.read().await);
                b.sync_once().await;
            }
        });
    }

    // 2. Moments sync (WeChat-only, runs with or without Telegram)
    let moments_slot = Arc::clone(&bridge_slot);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(240)).await;
        loop {
            let b = Arc::clone(&*moments_slot.read().await);
            b.sync_saved_moments().await;
            tokio::time::sleep(Duration::from_secs(900)).await;
        }
    });

    // 3. Hourly outbox retention + daily history retention
    let outbox_gc_store = Arc::clone(&store);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(600)).await;
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            let expire_secs =
                bridge_webui::v6_setting(outbox_gc_store.as_ref(), "MESSAGE_BUFFER_EXPIRE_TIME")
                    .await
                    .ok()
                    .flatten()
                    .and_then(|v| v.trim().parse::<i64>().ok())
                    .map(|ms| (ms / 1000).max(7 * 86400))
                    .unwrap_or(7 * 86400);
            let cutoff = chrono::Utc::now().timestamp() - expire_secs;
            if let Err(e) = outbox_gc_store.prune_outbox(cutoff).await {
                warn!(%e, "hourly outbox retention failed");
            }
        }
    });
    let daily_store = Arc::clone(&store);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(300)).await;
        loop {
            if bridge_webui::v6_setting(daily_store.as_ref(), "AUTO_DELETE_OLD_MESSAGES")
                .await
                .ok()
                .flatten()
                .as_deref()
                == Some("true")
            {
                let days =
                    bridge_webui::v6_setting(daily_store.as_ref(), "MESSAGE_RETENTION_DAYS")
                        .await
                        .ok()
                        .flatten()
                        .and_then(|v| v.parse::<i64>().ok())
                        .unwrap_or(7);
                if (1..=36500).contains(&days) {
                    let cutoff = chrono::Utc::now().timestamp() - days * 86400;
                    if let Err(e) = daily_store.prune_outbox(cutoff).await {
                        warn!(%e, "daily outbox retention failed");
                    }
                    if let Err(e) = daily_store.prune_links_and_reservations(cutoff).await {
                        warn!(%e, "history retention failed");
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(86400)).await;
        }
    });

    // 4. Periodic WeChat heartbeat watchdog (every 60s, independent of Telegram; first recovery check at 10s)
    let hb_slot = Arc::clone(&bridge_slot);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        {
            let b = Arc::clone(&*hb_slot.read().await);
            if b.active_wxid().await.is_none() {
                b.wechat_heartbeat_tick().await;
            }
        }
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        tick.tick().await;
        loop {
            tick.tick().await;
            let b = Arc::clone(&*hb_slot.read().await);
            b.wechat_heartbeat_tick().await;
        }
    });

    // 5. Periodic directory refresh every 6 hours (contacts & rooms stay up to date)
    let dir_slot = Arc::clone(&bridge_slot);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
            let b = Arc::clone(&*dir_slot.read().await);
            b.periodic_directory_sync().await;
        }
    });

    // 6. Resilient Telegram runtime (only when BOT_TOKEN is configured and TG_ENABLED != false).
    // Never blocks WebUI, MCP, or WeChat if Telegram is temporarily unreachable at startup.
    let mut tg_bootstrap_handle = None;
    if cfg.tg_enabled {
        let tg_cfg = cfg.clone();
        let tg_store = Arc::clone(&store);
        let tg_slot = Arc::clone(&bridge_slot);
        let tg_port_slot = Arc::clone(&port_bridge_slot);
        let tg_rt_state = Arc::clone(&tg_port_runtime);
        let tg_runtime_cfg = Arc::clone(&shared_runtime_cfg);
        let tg_archive = Arc::clone(&archive_trigger);
        let tg_wui = Arc::clone(&webui_state);
        tg_bootstrap_handle = Some(tokio::spawn(async move {
            run_telegram_runtime(
                tg_cfg,
                previous.bot_id,
                tg_client,
                tg_store,
                tg_slot,
                tg_port_slot,
                tg_rt_state,
                tg_runtime_cfg,
                tg_archive,
                tg_wui,
            )
            .await;
        }));
    }

    shutdown().await?;
    if let Some(h) = tg_bootstrap_handle {
        h.abort();
    }
    info!("received shutdown signal, exiting cleanly");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_telegram_runtime(
    mut cfg: AppConfig,
    previous_bot_id: i64,
    tg: TelegramClient,
    store: Arc<dyn BridgeStore>,
    bridge_slot: Arc<tokio::sync::RwLock<Arc<Bridge>>>,
    port_bridge_slot: Arc<tokio::sync::RwLock<Option<Arc<Bridge>>>>,
    tg_port_runtime: Arc<tokio::sync::RwLock<TelegramPortRuntime>>,
    shared_runtime_cfg: Arc<tokio::sync::RwLock<bridge_core::BotRuntimeConfig>>,
    archive_trigger: Arc<tokio::sync::Notify>,
    webui_state: Arc<WebUiState>,
) {
    let mut backoff_secs = 5u64;
    let me = loop {
        match tokio::time::timeout(Duration::from_secs(15), tg.get_me()).await {
            Ok(Ok(me)) => {
                if !me.is_bot || me.id <= 0 || (previous_bot_id != 0 && previous_bot_id != me.id) {
                    let msg = "BOT_TOKEN does not match the bot associated with this database"
                        .to_string();
                    error!(%msg);
                    tg_port_runtime.write().await.bot_error = Some(msg);
                    return;
                }
                tg_port_runtime.write().await.bot_error = None;
                break me;
            }
            Ok(Err(err)) => {
                let err_str = err.to_string();
                warn!(
                    err = %err_str,
                    retry_in_secs = backoff_secs,
                    "Telegram Bot API unreachable; WebUI, MCP, and WeChat remain active while retrying Telegram"
                );
                tg_port_runtime.write().await.bot_error = Some(err_str);
            }
            Err(_) => {
                warn!(
                    retry_in_secs = backoff_secs,
                    "Telegram Bot API get_me timed out; WebUI, MCP, and WeChat remain active while retrying Telegram"
                );
                tg_port_runtime.write().await.bot_error = Some(
                    if bridge_core::is_default_language_en() {
                        "Telegram Bot API connection timed out; retrying in background"
                    } else {
                        "Telegram Bot API 连接超时，正在后台重试"
                    }
                    .into(),
                );
            }
        }
        tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
        backoff_secs = (backoff_secs * 2).min(60);
    };

    // Ensure default bot avatar on startup when the bot currently has no profile photo (`v6` parity).
    {
        const DEFAULT_BOT_AVATAR_PNG: &[u8] = include_bytes!("../assets/icon-512.png");
        let tg_bg = tg.clone();
        let bid = me.id;
        let avatar_path = cfg
            .webui_static_dir
            .as_ref()
            .map(|d| d.join("icons/icon-512.png"))
            .filter(|p| p.is_file())
            .or_else(|| {
                [
                    "dist/webui/public/icons/icon-512.png",
                    "webui/dist/icons/icon-512.png",
                    "webui/public/icons/icon-512.png",
                ]
                .into_iter()
                .map(std::path::PathBuf::from)
                .find(|p| p.is_file())
            });
        tokio::spawn(async move {
            let bytes = match avatar_path {
                Some(path) => tokio::fs::read(&path)
                    .await
                    .unwrap_or_else(|_| DEFAULT_BOT_AVATAR_PNG.to_vec()),
                None => DEFAULT_BOT_AVATAR_PNG.to_vec(),
            };
            if !bytes.is_empty() && tg_bg.ensure_default_bot_avatar(bid, bytes).await {
                info!(bot_id = bid, "installed default Telegram Bot profile photo");
            }
        });
    }

    if let Ok(reset_count) = store.reset_inflight_outbox().await
        && reset_count > 0
    {
        warn!(
            reset_count,
            "interrupted Telegram sends quarantined for receipt reconciliation"
        );
    }
    info!(bot_id = me.id, username = ?me.username, "Telegram Bot API connected");

    // Initialize Telegram MTProto (User + Bot) when TG_API_ID & TG_API_HASH are configured.
    let (mtp_tx, mut mtp_rx) = mpsc::channel::<MtprotoEvent>(256);
    let (bot_mtproto, user_mtproto) = match (cfg.tg_api_id, cfg.tg_api_hash.as_ref()) {
        (Some(api_id), Some(api_hash)) => {
            let user_signed_out = store
                .get_kv("tg-user-signed-out")
                .await
                .ok()
                .flatten()
                .as_deref()
                == Some("1");
            if user_signed_out {
                let _ = store.delete_mtproto_session("user").await;
            }
            let mtp_cfg = MtprotoConfig {
                api_id,
                api_hash: api_hash.clone(),
                proxy_url: cfg.tg_proxy.clone(),
                device_model: "wechat2tg-rs".to_string(),
                app_version: env!("CARGO_PKG_VERSION").to_string(),
                legacy_user_session_dir: if user_signed_out {
                    None
                } else {
                    cfg.tg_legacy_user_session_dir.clone()
                },
                legacy_bot_session_dir: cfg.tg_legacy_bot_session_dir.clone(),
                legacy_user_string_session: if user_signed_out {
                    None
                } else {
                    cfg.tg_user_string_session.clone()
                },
                legacy_bot_string_session: cfg.tg_bot_string_session.clone(),
            };
            let bot_mtp = match BotMtprotoClient::connect_and_start(
                &mtp_cfg,
                &cfg.bot_token,
                Arc::clone(&store),
                mtp_tx.clone(),
            )
            .await
            {
                Ok(c) => {
                    if c.bot_id() != me.id {
                        error!("Bot MTProto session belongs to a different Telegram bot; disabling Bot MTProto");
                        None
                    } else {
                        Some(c)
                    }
                }
                Err(err) => {
                    warn!(%err, "Bot MTProto startup failed (falling back to Bot API only)");
                    None
                }
            };
            let user_mtp = match UserMtprotoClient::connect_for(
                &mtp_cfg,
                Arc::clone(&store),
                mtp_tx.clone(),
                (cfg.tg_owner_id > 0).then_some(cfg.tg_owner_id),
            )
            .await
            {
                Ok(c) => Some(c),
                Err(err) => {
                    warn!(%err, "User MTProto startup failed");
                    None
                }
            };
            (bot_mtp, user_mtp)
        }
        _ => {
            info!("TG_API_ID / TG_API_HASH not configured; running in Bot API only mode");
            (None, None)
        }
    };

    let mut resolved_owner = None;
    if let Some(ref user) = user_mtproto
        && user.has_server_authorization().await.unwrap_or(false)
        && let Some(uid) = user.self_user_id().await
        && uid > 0
    {
        if cfg.tg_owner_id > 0 && uid != cfg.tg_owner_id {
            error!("User MTProto session does not match TG_OWNER_ID");
        } else if cfg.tg_owner_id == 0 {
            cfg.tg_owner_id = uid;
            resolved_owner = Some(uid);
        }
    }

    {
        let mut rt_cfg = shared_runtime_cfg.write().await;
        rt_cfg.bot_id = me.id;
        if rt_cfg.chat_id == 0 && cfg.tg_owner_id > 0 {
            rt_cfg.chat_id = cfg.tg_owner_id;
        }
    }

    // Install Telegram Mini App menu button for owner if WEBUI_MINI_APP_URL is configured.
    if cfg.webui_enabled
        && cfg.tg_owner_id > 0
        && let Some(mini_url) = cfg
            .webui_mini_app_url
            .as_deref()
            .and_then(commands::welcome::normalize_mini_app_url)
    {
        let menu_label = if bridge_core::is_default_language_en() {
            "Console"
        } else {
            "控制台"
        };
        match tg
            .set_chat_menu_button_webapp(cfg.tg_owner_id, menu_label, &mini_url)
            .await
        {
            Ok(_) => {
                debug!(owner = cfg.tg_owner_id, url = %mini_url, "installed Telegram Mini App menu button")
            }
            Err(err) => warn!(%err, "failed to set Telegram Mini App menu button"),
        }
    }

    // Ensure primary WeChat folder exists on startup for already-authorized User MTProto sessions.
    if cfg.auto_organize_folder
        && let Some(ref u) = user_mtproto
        && u.is_authorized().await
    {
        let u_bg = u.clone();
        let bid = me.id;
        let bun = me.username.clone();
        tokio::spawn(async move {
            let _ = u_bg.ensure_primary_folder(bid, bun.as_deref()).await;
        });
    }

    // Hot-swap Bridge with Telegram runtime while preserving all live WeChat/WebUI state.
    let tg_bridge = {
        let current = Arc::clone(&*bridge_slot.read().await);
        current.with_telegram_runtime(
            tg.clone(),
            me.id,
            me.username.clone(),
            bot_mtproto.clone(),
            user_mtproto.clone(),
            resolved_owner,
        )
    };
    *bridge_slot.write().await = Arc::clone(&tg_bridge);
    *port_bridge_slot.write().await = Some(Arc::clone(&tg_bridge));
    {
        let mut rt = tg_port_runtime.write().await;
        rt.bot_connected = true;
        rt.bot_id = Some(me.id);
        rt.bot_username = me.username.clone();
        rt.bot_error = None;
        rt.bot_mtproto = bot_mtproto;
        rt.user_mtproto = user_mtproto;
    }
    tg_bridge.init_runtime_config().await;
    {
        let lang_en = shared_runtime_cfg.read().await.language.starts_with("en");
        bridge_core::set_default_language_en(lang_en);
        bridge_automation::set_default_language_en(lang_en);
        telegram::set_default_language_en(lang_en);
        telegram_mtproto::set_default_language_en(lang_en);
    }
    let wx_online = tg_bridge.active_wxid().await.is_some();
    webui_state.publish_event(WebUiEvent::StatusChanged {
        wechat_logged_in: wx_online,
    });
    if wx_online {
        let online_bridge = Arc::clone(&tg_bridge);
        tokio::spawn(async move {
            online_bridge.notify_startup_online_once().await;
            online_bridge
                .sync_bound_group_titles_after_directory_sync()
                .await;
        });
    }

    // Spawn Telegram-specific background tasks.
    let mtp_bridge = Arc::clone(&tg_bridge);
    tokio::spawn(async move {
        while let Some(ev) = mtp_rx.recv().await {
            let b = Arc::clone(&mtp_bridge);
            tokio::spawn(async move {
                b.handle_mtproto_event(ev).await;
            });
        }
    });

    let outbox_bridge = Arc::clone(&tg_bridge);
    tokio::spawn(async move {
        let mut delivery_pool = tokio::task::JoinSet::new();
        let mut tick = tokio::time::interval(Duration::from_millis(400));
        loop {
            tick.tick().await;
            outbox_bridge.drain_outbox_once(&mut delivery_pool).await;
        }
    });

    let reminders = Arc::clone(&tg_bridge);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(300)).await;
            notices::retry(&reminders).await;
        }
    });

    let archive_bridge = Arc::clone(&tg_bridge);
    let archive_wake = Arc::clone(&archive_trigger);
    tokio::spawn(async move {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(30)) => {}
            _ = archive_wake.notified() => {}
        }
        loop {
            archive_bridge.run_auto_archive_sweep().await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(6 * 3600)) => {}
                _ = archive_wake.notified() => {}
            }
        }
    });

    // Resilient Telegram polling loop: never terminates WebUI, MCP, or WeChat on transient faults.
    loop {
        match ingress::run(Arc::clone(&tg_bridge)).await {
            Ok(()) => {
                warn!("Telegram polling loop exited; restarting in 5s");
            }
            Err(err) => {
                warn!(%err, "Telegram polling loop error; restarting in 5s");
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn shutdown() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {result=tokio::signal::ctrl_c()=>result,_=term.recv()=>Ok(())}
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn mini_app_init_data_hmac_verification_enforces_owner_and_freshness() {
        let bot_token = "123456:ABC-DEF1234ghIkl-zyx57W2v1u123ew11";
        let owner_id = 817_471_673_i64;
        let now = 1_797_000_000_i64;
        let user_json = format!(r#"{{"id":{owner_id},"first_name":"Leat"}}"#);
        let dcs = format!("auth_date={now}\nquery_id=AAEAA\nuser={user_json}");
        let secret = hmac_sha256(b"WebAppData", bot_token.as_bytes());
        let sig = to_hex(&hmac_sha256(&secret, dcs.as_bytes()));
        let encoded_user = "%7B%22id%22%3A817471673%2C%22first_name%22%3A%22Leat%22%7D";
        let init_data = format!("query_id=AAEAA&user={encoded_user}&auth_date={now}&hash={sig}");

        assert!(verify_telegram_webapp_init_data(
            &init_data,
            bot_token,
            owner_id,
            now + 10
        ));
        // Wrong owner rejected
        assert!(!verify_telegram_webapp_init_data(
            &init_data,
            bot_token,
            999_999,
            now + 10
        ));
        // Expired (>5 min) rejected
        assert!(!verify_telegram_webapp_init_data(
            &init_data,
            bot_token,
            owner_id,
            now + 301
        ));
        // Wrong bot token rejected
        assert!(!verify_telegram_webapp_init_data(
            &init_data,
            "999:wrong",
            owner_id,
            now + 10
        ));
        // Tampered hash rejected
        let bad = format!(
            "query_id=AAEAA&user={encoded_user}&auth_date={now}&hash={}",
            "0".repeat(64)
        );
        assert!(!verify_telegram_webapp_init_data(
            &bad,
            bot_token,
            owner_id,
            now + 10
        ));
    }
}

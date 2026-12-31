use anyhow::{Context, Result};
use std::net::SocketAddr;
use wechat_pad::ProxyInfo;

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub tg_enabled: bool,
    pub bot_token: String,
    pub tg_owner_id: i64,
    pub tg_forum_chat_id: Option<i64>,
    pub tg_api_base: Option<String>,
    pub tg_proxy: Option<String>,
    pub tg_api_id: Option<i32>,
    pub tg_api_hash: Option<String>,
    pub tg_legacy_user_session_dir: Option<std::path::PathBuf>,
    pub tg_legacy_bot_session_dir: Option<std::path::PathBuf>,
    pub tg_user_string_session: Option<String>,
    pub tg_bot_string_session: Option<String>,

    pub webui_enabled: bool,
    pub webui_bind: SocketAddr,
    pub webui_token: Option<String>,
    pub webui_static_dir: Option<std::path::PathBuf>,
    pub webui_mini_app_url: Option<String>,

    pub wx_server_url: String,
    pub wx_wxid: Option<String>,
    pub wx_device_type: String,
    pub wx_device_id: Option<String>,
    pub wx_device_name: Option<String>,
    pub wx_receive_mode: String,
    pub wx_callback_bind: SocketAddr,
    pub wx_poll_interval_ms: u64,
    pub wx_proxy: Option<ProxyInfo>,

    pub forum_override: Option<String>,
    pub forward_self_messages: bool,
    pub rich_messages_enabled: bool,
    pub telegram_recall_action: String,
    pub telegram_sender_name_prefix: bool,
    pub tg_retries: i32,
    pub tg_retry_delay_ms: u64,
    pub auto_create_group: bool,
    pub auto_sync_group_meta: bool,
    pub auto_organize_folder: bool,
    pub official_account_forum_enabled: bool,

    pub ffmpeg_bin: String,
    pub silk_decoder_bin: String,
    pub silk_encoder_bin: String,
}

use std::collections::BTreeMap;

pub(crate) fn storage_root() -> std::path::PathBuf {
    std::env::var_os("STORAGE_DIR")
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("./storage"))
}

pub(crate) fn database_url() -> String {
    ["DATABASE_URL", "BOT_POSTGRES_DSN"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| {
            let dir = std::env::var("STORAGE_DIR")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "./storage".into());
            let clean = dir.replace('\\', "/");
            let clean = clean.trim_end_matches('/');
            format!("sqlite://{clean}/wechat2tg.db?mode=rwc")
        })
}

struct Values<'a>(&'a BTreeMap<String, String>);
impl Values<'_> {
    fn get(&self, keys: &[&str]) -> Option<String> {
        keys.iter()
            .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
            .or_else(|| {
                keys.iter()
                    .find_map(|k| self.0.get(*k).filter(|v| !v.trim().is_empty()).cloned())
            })
    }
    fn get_raw(&self, keys: &[&str]) -> Option<String> {
        keys.iter()
            .find_map(|k| std::env::var(k).ok())
            .or_else(|| keys.iter().find_map(|k| self.0.get(*k).cloned()))
    }
    fn boolean(&self, keys: &[&str], default: bool) -> bool {
        self.get(keys)
            .map(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
            .unwrap_or(default)
    }
}

impl AppConfig {
    pub fn forum_mode(&self, db: &str) -> String {
        if let Some(mode) = &self.forum_override {
            return mode.clone();
        }
        if db != "off" && !db.is_empty() {
            db.to_owned()
        } else if self.official_account_forum_enabled {
            "official_only".into()
        } else {
            "off".into()
        }
    }

    pub fn from_settings(saved: &BTreeMap<String, String>) -> Result<Self> {
        Self::from_settings_with_tg_override(saved, false)
    }

    pub fn from_settings_with_tg_override(
        saved: &BTreeMap<String, String>,
        force_disable_telegram: bool,
    ) -> Result<Self> {
        let vars = Values(saved);

        let bot_token = vars
            .get(&["BOT_TOKEN"])
            .unwrap_or_default()
            .trim()
            .to_owned();
        let tg_enabled = if force_disable_telegram {
            false
        } else {
            vars.boolean(&["TG_ENABLED"], !bot_token.is_empty())
        };
        if tg_enabled && bot_token.is_empty() {
            anyhow::bail!("BOT_TOKEN required in Telegram mode");
        }
        let webui_enabled = if force_disable_telegram {
            true
        } else {
            vars.boolean(&["WEBUI_ENABLED"], true)
        };
        let webui_host = vars
            .get(&["WEBUI_HOST"])
            .unwrap_or_else(|| "127.0.0.1".into());
        let webui_port = vars
            .get(&["WEBUI_PORT"])
            .unwrap_or_else(|| "17863".into())
            .parse::<u16>()
            .context("Invalid WEBUI_PORT")?;
        let webui_bind: SocketAddr = format!("{webui_host}:{webui_port}")
            .parse()
            .context("WEBUI_HOST:WEBUI_PORT must be valid socket address")?;
        let webui_token = std::env::var("WEBUI_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let webui_static_dir = std::env::var("WEBUI_STATIC_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| {
                ["dist/webui/public", "webui/dist"]
                    .into_iter()
                    .map(std::path::PathBuf::from)
                    .find(|p| p.is_dir())
            });
        let tg_owner_id: i64 = std::env::var("TG_OWNER_ID")
            .unwrap_or_else(|_| "0".into())
            .trim()
            .parse()
            .context("TG_OWNER_ID must be an integer")?;
        let tg_forum_chat_id = std::env::var("TG_FORUM_CHAT_ID")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().parse::<i64>())
            .transpose()
            .context("TG_FORUM_CHAT_ID must be an integer")?;

        let wx_callback_bind = vars
            .get(&["WX_CALLBACK_BIND"])
            .unwrap_or_else(|| {
                format!(
                    "0.0.0.0:{}",
                    vars.get(&["CALLBACK_PORT"])
                        .unwrap_or_else(|| "8056".to_owned())
                )
            })
            .parse()
            .context("invalid callback address")?;
        let wx_proxy = vars
            .get(&["WX_PROXY_IP", "WX_PROXY_HOST"])
            .map(|ip| ProxyInfo {
                proxy_ip: ip,
                proxy_user: vars
                    .get(&["WX_PROXY_USER", "WX_PROXY_USERNAME"])
                    .unwrap_or_default(),
                proxy_password: vars.get(&["WX_PROXY_PASSWORD"]).unwrap_or_default(),
            });
        let tg_api_id = vars
            .get(&["TG_API_ID", "API_ID"])
            .map(|s| s.trim().parse::<i32>())
            .transpose()
            .context("Invalid API_ID")?;
        let tg_api_hash = vars.get(&["TG_API_HASH", "API_HASH"]);
        let tg_proxy = match vars.get(&["TG_PROXY"]) {
            Some(s) => Some(s),
            None => legacy_proxy(&vars)?,
        };
        let mode = vars
            .get(&["WX_RECEIVE_MODE", "MODE"])
            .unwrap_or_else(|| "polling".into())
            .trim()
            .to_ascii_lowercase();
        anyhow::ensure!(
            matches!(mode.as_str(), "polling" | "callback"),
            "MODE must be polling or callback"
        );
        let forum_override = vars
            .get(&["FORUM_TOPICS_MODE"])
            .and_then(|m| {
                let norm = m.trim().to_ascii_lowercase();
                if matches!(norm.as_str(), "off" | "official_only" | "categorized" | "unified") {
                    Some(norm)
                } else {
                    tracing::warn!(
                        value = %norm,
                        "invalid FORUM_TOPICS_MODE; ignoring environment override"
                    );
                    None
                }
            });

        let root = storage_root();
        let tg_legacy_user_session_dir = std::env::var("TG_LEGACY_USER_SESSION_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| {
                let p = root.join("tg-user-session");
                p.is_dir().then_some(p)
            });
        let tg_legacy_bot_session_dir = std::env::var("TG_LEGACY_BOT_SESSION_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| {
                let p = root.join("tg-session");
                p.is_dir().then_some(p)
            });

        Ok(Self {
            tg_enabled,
            bot_token,
            tg_owner_id,
            tg_forum_chat_id,
            tg_api_base: std::env::var("TG_API_BASE")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            tg_proxy,
            tg_api_id,
            tg_api_hash,
            tg_legacy_user_session_dir,
            tg_legacy_bot_session_dir,
            tg_user_string_session: std::env::var("TG_USER_STRING_SESSION")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            tg_bot_string_session: std::env::var("TG_BOT_STRING_SESSION")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            webui_enabled,
            webui_bind,
            webui_token,
            webui_static_dir,
            webui_mini_app_url: vars
                .get(&["WEBUI_MINI_APP_URL"])
                .map(|v| v.trim().to_string())
                .filter(|v| v.starts_with("https://")),
            wx_server_url: vars
                .get(&["WX_SERVER_URL", "BASE_API"])
                .or_else(|| std::env::var("WX_SERVER_DEFAULT_URL").ok())
                .unwrap_or_else(|| "http://127.0.0.1:8058/api".into()),
            wx_wxid: std::env::var("WX_WXID")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            wx_device_type: vars
                .get(&["WX_DEVICE_TYPE", "DEVICE_TYPE"])
                .unwrap_or_else(|| "ipad".into()),
            wx_device_id: std::env::var("WX_DEVICE_ID")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            wx_device_name: std::env::var("WX_DEVICE_NAME")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            wx_receive_mode: mode,
            wx_callback_bind,
            wx_poll_interval_ms: std::env::var("WX_POLL_INTERVAL_MS")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(1500),
            wx_proxy,
            forum_override,
            forward_self_messages: vars.boolean(&["FORWARD_SELF_MESSAGES"], true),
            tg_retries: vars
                .get(&["SEND_TO_TG_MAX_RETRIES"])
                .and_then(|s| s.parse().ok())
                .filter(|v| *v >= 0)
                .unwrap_or(3),
            tg_retry_delay_ms: vars
                .get(&["SEND_TO_TG_RETRY_DELAY"])
                .and_then(|s| s.parse().ok())
                .unwrap_or(5000),
            rich_messages_enabled: vars.boolean(&["RICH_MESSAGES_ENABLED"], true),
            telegram_recall_action: vars
                .get(&["TELEGRAM_RECALL_ACTION"])
                .map(|v| v.trim().to_ascii_lowercase())
                .filter(|v| v == "delete")
                .unwrap_or_else(|| "notice".into()),
            telegram_sender_name_prefix: vars.boolean(&["TELEGRAM_SENDER_NAME_PREFIX"], false),
            auto_create_group: vars.boolean(&["AUTO_CREATE_GROUP", "AUTO_CREATE_GROUPS"], true),
            auto_sync_group_meta: vars.boolean(&["AUTO_SYNC_GROUP_META"], true),
            auto_organize_folder: vars.boolean(&["AUTO_ORGANIZE_FOLDER"], true),
            official_account_forum_enabled: vars.boolean(
                &[
                    "OFFICIAL_ACCOUNT_FORUM_ENABLED",
                    "OFFICIAL_ACCOUNT_TOPICS_ENABLED",
                ],
                false,
            ),
            ffmpeg_bin: std::env::var("FFMPEG_BIN")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| std::env::var("FFMPEG_PATH").ok().filter(|s| !s.trim().is_empty()))
                .unwrap_or_else(|| "ffmpeg".into()),
            silk_decoder_bin: std::env::var("SILK_DECODER_BIN")
                .unwrap_or_else(|_| "silk_v3_decoder".into()),
            silk_encoder_bin: std::env::var("SILK_ENCODER_BIN")
                .unwrap_or_else(|_| "silk_v3_encoder".into()),
        })
    }
}

fn legacy_proxy(vars: &Values<'_>) -> Result<Option<String>> {
    // Explicit empty `PROXY_PROTOCOL=""` selects Direct mode even if stale host/port remain (`v6` parity).
    let raw_protocol = vars.get_raw(&["PROXY_PROTOCOL"]);
    if let Some(ref proto) = raw_protocol
        && proto.trim().is_empty()
    {
        return Ok(None);
    }
    let Some(host) = vars.get(&["PROXY_HOST"]) else {
        return Ok(None);
    };
    let Some(port) = vars.get(&["PROXY_PORT"]) else {
        return Ok(None);
    };
    let protocol = raw_protocol
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "socks5".into())
        .trim()
        .trim_end_matches("://")
        .to_ascii_lowercase();
    anyhow::ensure!(
        matches!(protocol.as_str(), "http" | "https" | "socks5" | "socks5h"),
        "Unsupported TG proxy protocol"
    );
    let mut url = reqwest::Url::parse(&format!("{protocol}://localhost"))?;
    url.set_host(Some(host.trim()))
        .context("invalid proxy host")?;
    url.set_port(Some(port.parse()?))
        .map_err(|_| anyhow::anyhow!("invalid proxy port"))?;
    if let Some(user) = vars.get(&["PROXY_USERNAME"]) {
        url.set_username(&user)
            .map_err(|_| anyhow::anyhow!("invalid proxy user"))?;
        if let Some(pass) = vars.get(&["PROXY_PASSWORD"]) {
            url.set_password(Some(&pass))
                .map_err(|_| anyhow::anyhow!("invalid proxy password"))?;
        }
    }
    Ok(Some(url.to_string().trim_end_matches('/').to_owned()))
}

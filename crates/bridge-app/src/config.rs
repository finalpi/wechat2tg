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

    pub database_url: String,
    pub forward_self_messages: bool,
    pub rich_messages_enabled: bool,
    pub auto_create_group: bool,
    pub auto_sync_group_meta: bool,
    pub auto_organize_folder: bool,
    pub official_account_forum_enabled: bool,

    pub ffmpeg_bin: String,
    pub silk_decoder_bin: String,
    pub silk_encoder_bin: String,
}

impl AppConfig {
    pub fn from_env() -> Result<Self> {
        let _ = dotenvy::dotenv();

        let bot_token = std::env::var("BOT_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let tg_enabled = parse_bool_env("TG_ENABLED", !bot_token.is_empty());
        if tg_enabled && bot_token.is_empty() {
            anyhow::bail!("BOT_TOKEN environment variable is required when TG_ENABLED=true");
        }
        let webui_enabled = parse_bool_env("WEBUI_ENABLED", true);
        let webui_host = std::env::var("WEBUI_HOST").unwrap_or_else(|_| "0.0.0.0".into());
        let webui_port: u16 = std::env::var("WEBUI_PORT")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(17863);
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

        let wx_callback_bind: SocketAddr = std::env::var("WX_CALLBACK_BIND")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                let port = std::env::var("CALLBACK_PORT")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "8056".into());
                format!("0.0.0.0:{port}")
            })
            .parse()
            .context("WX_CALLBACK_BIND must be host:port")?;

        let wx_proxy_ip = std::env::var("WX_PROXY_IP").unwrap_or_default();
        let wx_proxy = if wx_proxy_ip.trim().is_empty() {
            None
        } else {
            Some(ProxyInfo {
                proxy_ip: wx_proxy_ip,
                proxy_user: std::env::var("WX_PROXY_USER").unwrap_or_default(),
                proxy_password: std::env::var("WX_PROXY_PASSWORD").unwrap_or_default(),
            })
        };

        let tg_api_id = std::env::var("TG_API_ID")
            .or_else(|_| std::env::var("API_ID"))
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().parse::<i32>())
            .transpose()
            .context("TG_API_ID / API_ID must be a 32-bit integer")?;
        let tg_api_hash = std::env::var("TG_API_HASH")
            .or_else(|_| std::env::var("API_HASH"))
            .ok()
            .filter(|s| !s.trim().is_empty());

        let tg_proxy = std::env::var("TG_PROXY")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(build_legacy_socks5_proxy_from_env);

        let tg_legacy_user_session_dir = std::env::var("TG_LEGACY_USER_SESSION_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| {
                let p = std::path::PathBuf::from("storage/tg-user-session");
                p.is_dir().then_some(p)
            });
        let tg_legacy_bot_session_dir = std::env::var("TG_LEGACY_BOT_SESSION_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| {
                let p = std::path::PathBuf::from("storage/tg-session");
                p.is_dir().then_some(p)
            });

        Ok(Self {
            tg_enabled,
            bot_token,
            tg_owner_id,
            tg_forum_chat_id,
            tg_api_base: std::env::var("TG_API_BASE").ok().filter(|s| !s.trim().is_empty()),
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
            webui_mini_app_url: std::env::var("WEBUI_MINI_APP_URL")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| s.starts_with("https://")),
            wx_server_url: std::env::var("WX_SERVER_URL")
                .or_else(|_| std::env::var("BASE_API"))
                .unwrap_or_else(|_| "http://127.0.0.1:8058/api".into()),
            wx_wxid: std::env::var("WX_WXID").ok().filter(|s| !s.trim().is_empty()),
            wx_device_type: std::env::var("WX_DEVICE_TYPE")
                .or_else(|_| std::env::var("DEVICE_TYPE"))
                .unwrap_or_else(|_| "ipad".into()),
            wx_device_id: std::env::var("WX_DEVICE_ID").ok().filter(|s| !s.trim().is_empty()),
            wx_device_name: std::env::var("WX_DEVICE_NAME").ok().filter(|s| !s.trim().is_empty()),
            wx_receive_mode: std::env::var("WX_RECEIVE_MODE")
                .or_else(|_| std::env::var("MODE"))
                .unwrap_or_else(|_| "callback".into()),
            wx_callback_bind,
            wx_poll_interval_ms: std::env::var("WX_POLL_INTERVAL_MS")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(1500),
            wx_proxy,
            database_url: std::env::var("DATABASE_URL")
                .or_else(|_| std::env::var("BOT_POSTGRES_DSN"))
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "sqlite://./storage/wechat2tg.db?mode=rwc".into()),
            forward_self_messages: parse_bool_env("FORWARD_SELF_MESSAGES", false),
            rich_messages_enabled: parse_bool_env("RICH_MESSAGES_ENABLED", true),
            auto_create_group: parse_bool_env_any(&["AUTO_CREATE_GROUP", "AUTO_CREATE_GROUPS"], true),
            auto_sync_group_meta: parse_bool_env("AUTO_SYNC_GROUP_META", true),
            auto_organize_folder: parse_bool_env("AUTO_ORGANIZE_FOLDER", true),
            official_account_forum_enabled: parse_bool_env_any(
                &["OFFICIAL_ACCOUNT_FORUM_ENABLED", "OFFICIAL_ACCOUNT_TOPICS_ENABLED"],
                false,
            ),
            ffmpeg_bin: std::env::var("FFMPEG_BIN").unwrap_or_else(|_| "ffmpeg".into()),
            silk_decoder_bin: std::env::var("SILK_DECODER_BIN")
                .unwrap_or_else(|_| "silk_v3_decoder".into()),
            silk_encoder_bin: std::env::var("SILK_ENCODER_BIN")
                .unwrap_or_else(|_| "silk_v3_encoder".into()),
        })
    }
}

fn build_legacy_socks5_proxy_from_env() -> Option<String> {
    let host = std::env::var("HOST").ok()?;
    let host = host.trim();
    if host.is_empty() {
        return None;
    }
    let port = std::env::var("PORT").ok().unwrap_or_default();
    let port = port.trim();
    if port.is_empty() {
        return None;
    }
    let user = std::env::var("USERNAME").ok().unwrap_or_default();
    let pass = std::env::var("PASSWORD").ok().unwrap_or_default();
    if !user.is_empty() {
        Some(format!("socks5://{user}:{pass}@{host}:{port}"))
    } else {
        Some(format!("socks5://{host}:{port}"))
    }
}

fn parse_bool_env(key: &str, default: bool) -> bool {
    parse_bool_env_any(&[key], default)
}

fn parse_bool_env_any(keys: &[&str], default: bool) -> bool {
    for key in keys {
        if let Ok(v) = std::env::var(key) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return matches!(trimmed.to_ascii_lowercase().as_str(), "1" | "true" | "yes");
            }
        }
    }
    default
}

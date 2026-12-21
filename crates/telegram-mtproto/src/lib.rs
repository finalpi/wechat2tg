pub mod bot;
pub mod events;
pub mod gramjs_import;
pub mod session;
pub mod user;

pub use bot::{BotMtprotoClient, DownloadedMtprotoMedia};
pub use events::{DownloadedGroupMedia, MtprotoEvent, MtprotoRole};
pub use gramjs_import::GramJsImportStats;
pub use user::{DialogFolderSnapshot, UserAuthStep, UserMtprotoClient};

static DEFAULT_LANGUAGE_EN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn set_default_language_en(en: bool) {
    DEFAULT_LANGUAGE_EN.store(en, std::sync::atomic::Ordering::Relaxed);
}

#[inline]
pub fn is_default_language_en() -> bool {
    DEFAULT_LANGUAGE_EN.load(std::sync::atomic::Ordering::Relaxed)
}

use grammers_mtsender::ConnectionParams;
use std::path::PathBuf;

/// Shared MTProto connection configuration (`TG_API_ID` + `TG_API_HASH` + optional SOCKS5 proxy).
#[derive(Debug, Clone)]
pub struct MtprotoConfig {
    pub api_id: i32,
    pub api_hash: String,
    /// Optional `socks5://[user:pass@]host:port` proxy URL.
    pub proxy_url: Option<String>,
    pub device_model: String,
    pub app_version: String,
    /// Optional legacy GramJS `StoreSession` directory for User MTProto (e.g. `storage/tg-user-session`).
    pub legacy_user_session_dir: Option<PathBuf>,
    /// Optional legacy GramJS `StoreSession` directory for Bot MTProto (e.g. `storage/tg-session`).
    pub legacy_bot_session_dir: Option<PathBuf>,
    /// Optional legacy GramJS / Telethon v1 `StringSession` for User MTProto.
    pub legacy_user_string_session: Option<String>,
    /// Optional legacy GramJS / Telethon v1 `StringSession` for Bot MTProto.
    pub legacy_bot_string_session: Option<String>,
}

impl MtprotoConfig {
    pub fn connection_params(&self, suffix: &str) -> ConnectionParams {
        let proxy_url = self
            .proxy_url
            .as_deref()
            .map(str::trim)
            .filter(|p| p.starts_with("socks5://") || p.starts_with("socks5h://"))
            .map(|p| p.replacen("socks5h://", "socks5://", 1));
        ConnectionParams {
            device_model: format!("{} ({suffix})", self.device_model),
            app_version: self.app_version.clone(),
            proxy_url,
            ..Default::default()
        }
    }
}

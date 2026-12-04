pub mod bot;
pub mod events;
pub mod session;
pub mod user;

pub use bot::BotMtprotoClient;
pub use events::{MtprotoEvent, MtprotoRole};
pub use user::{UserAuthStep, UserMtprotoClient};

use grammers_mtsender::ConnectionParams;

/// Shared MTProto connection configuration (`TG_API_ID` + `TG_API_HASH` + optional SOCKS5 proxy).
#[derive(Debug, Clone)]
pub struct MtprotoConfig {
    pub api_id: i32,
    pub api_hash: String,
    /// Optional `socks5://[user:pass@]host:port` proxy URL.
    pub proxy_url: Option<String>,
    pub device_model: String,
    pub app_version: String,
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

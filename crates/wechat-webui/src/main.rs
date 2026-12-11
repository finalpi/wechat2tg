use anyhow::{Context, Result};
use bridge_webui::WebUiState;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tracing::info;
use tracing_subscriber::EnvFilter;
use wechat_pad::WechatPadClient;

/// Standalone WeChat WebUI binary.
///
/// Runs completely independently of Telegram (`BOT_TOKEN`, `API_ID`, `API_HASH` are
/// never required), while sharing the exact same `wx2tg-server` and SQLite/PostgreSQL
/// database so it can also coexist alongside `wechat2tg-rs` (or `v6`).
#[tokio::main]
async fn main() -> Result<()> {
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn")),
        )
        .init();

    let database_url = std::env::var("DATABASE_URL")
        .or_else(|_| std::env::var("BOT_POSTGRES_DSN"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "sqlite://./storage/wechat2tg.db?mode=rwc".into());

    let wx_server_url = std::env::var("WX_SERVER_URL")
        .or_else(|_| std::env::var("BASE_API"))
        .unwrap_or_else(|_| "http://127.0.0.1:8058/api".into());

    let host = std::env::var("WEBUI_HOST").unwrap_or_else(|_| "0.0.0.0".into());
    let port: u16 = std::env::var("WEBUI_PORT")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(17863);
    let bind_addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .context("invalid WEBUI_HOST:WEBUI_PORT")?;

    let auth_token = std::env::var("WEBUI_TOKEN")
        .ok()
        .filter(|s| !s.trim().is_empty());

    let static_dir = std::env::var("WEBUI_STATIC_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            ["dist/webui/public", "webui/dist"]
                .into_iter()
                .map(PathBuf::from)
                .find(|p| p.is_dir())
        });

    let store = bridge_storage::connect(&database_url).await?;
    let wx = Arc::new(WechatPadClient::new(&wx_server_url, None)?);

    info!(
        %bind_addr,
        wx_server_url = %wx_server_url,
        has_token = auth_token.is_some(),
        has_static = static_dir.is_some(),
        "starting standalone wechat-webui (Telegram disabled)"
    );

    let state = WebUiState::new(store, wx, auth_token, static_dir, None);
    bridge_webui::serve(bind_addr, state).await
}

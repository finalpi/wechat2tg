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
fn main() -> Result<()> {
    let _ = dotenvy::dotenv();
    let workers = std::env::var("TOKIO_WORKER_THREADS")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .map(|n| n.clamp(1, 32))
        .unwrap_or(2);
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .max_blocking_threads(8)
        .enable_all()
        .thread_stack_size(4 * 1024 * 1024)
        .build()?
        .block_on(async_main())
}

async fn async_main() -> Result<()> {
    let base = std::env::var("RUST_LOG")
        .or_else(|_| std::env::var("LOG_LEVEL"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "info".into());
    let spec = if matches!(base.to_ascii_lowercase().as_str(), "debug" | "trace") {
        base
    } else {
        format!("{base},sqlx::query=warn,grammers_session=warn")
    };
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_new(&spec).unwrap_or_else(|_| EnvFilter::new("info")))
        .init();

    let database_url = std::env::var("DATABASE_URL")
        .or_else(|_| std::env::var("BOT_POSTGRES_DSN"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            let dir = std::env::var("STORAGE_DIR")
                .ok()
                .map(|s| s.trim().trim_end_matches(['/', '\\']).to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "./storage".into());
            format!("sqlite://{dir}/wechat2tg.db?mode=rwc")
        });

    let is_token_cli = std::env::args().any(|arg| arg == "--webui-token");
    let (_prelocked_sqlite, _handoff_outcome) = if !is_token_cli {
        bridge_storage::handoff::prepare_sqlite_auto_handoff(&database_url, None, None).await?
    } else {
        (None, bridge_storage::handoff::HandoffOutcome::NotApplicable)
    };
    let _sqlite_lock = if !is_token_cli
        && _prelocked_sqlite.is_none()
        && database_url.trim().starts_with("sqlite:")
    {
        let p = bridge_storage::sqlite_path(&database_url)?;
        if p.as_os_str() != ":memory:" {
            Some(bridge_storage::handoff::acquire_sqlite_consumer_lock(&p)?)
        } else {
            None
        }
    } else {
        _prelocked_sqlite
    };
    let store = bridge_storage::connect(&database_url).await?;
    if !is_token_cli {
        bridge_storage::handoff::mark_rs_active(&database_url)?;
        let _ = bridge_webui::migrate_legacy_message_templates(store.as_ref()).await;
    }
    let saved = bridge_webui::v6_environment(store.as_ref()).await?;
    let option = |key: &str| std::env::var(key).ok().filter(|v| !v.trim().is_empty());
    if option("WEBUI_ENABLED").is_some_and(|v| matches!(v.as_str(), "false" | "0" | "off")) {
        anyhow::bail!("Cannot start standalone server with WEBUI_ENABLED=false");
    }
    let wx_server_url = option("WX_SERVER_URL")
        .or_else(|| option("BASE_API"))
        .or_else(|| saved.get("BASE_API").cloned().filter(|v| !v.is_empty()))
        .or_else(|| option("WX_SERVER_DEFAULT_URL"))
        .unwrap_or_else(|| "http://127.0.0.1:8058/api".into());

    let host = std::env::var("WEBUI_HOST").unwrap_or_else(|_| "127.0.0.1".into());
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

    let auth_token = bridge_webui::resolve_auth_token(auth_token, store.as_ref()).await;
    if std::env::args().any(|arg| arg == "--webui-token") {
        println!("{}", auth_token.context("WebUI token unavailable")?);
        return Ok(());
    }
    let (mcp_write, mcp_read) = bridge_webui::resolve_mcp_tokens(store.as_ref()).await;
    let setting = |key: &str| {
        option(key).or_else(|| saved.get(key).cloned().filter(|v| !v.trim().is_empty()))
    };
    let wx_proxy = setting("WX_PROXY_IP")
        .or_else(|| setting("WX_PROXY_HOST"))
        .map(|proxy_ip| wechat_pad::ProxyInfo {
            proxy_ip,
            proxy_user: setting("WX_PROXY_USER")
                .or_else(|| setting("WX_PROXY_USERNAME"))
                .unwrap_or_default(),
            proxy_password: setting("WX_PROXY_PASSWORD").unwrap_or_default(),
        });
    let wx = Arc::new(WechatPadClient::new(&wx_server_url, wx_proxy)?.with_send_settings(&saved));

    // Zero-rescan WeChat session attach (discovers existing session or legacy v6 wxid
    // and verifies inner `BaseResponse.ret == 0` via `heartbeat_alive`).
    let existing_session = store.get_session().await?;
    let candidate_wxid = match existing_session.as_ref() {
        Some(s) => Some(s.wxid.clone()),
        None => std::env::var("WX_WXID")
            .ok()
            .filter(|s| !s.trim().is_empty()),
    };
    let candidate_wxid = match candidate_wxid {
        Some(w) => Some(w),
        None => store.discover_legacy_v6_wxid().await.ok().flatten(),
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

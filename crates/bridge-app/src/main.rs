mod bridge;
mod commands;
mod config;
mod interactions;

use anyhow::Result;
use async_trait::async_trait;
use bridge::Bridge;
use bridge_media::MediaConverter;
use bridge_storage::BridgeStore;
use bridge_webui::{TelegramBridgePort, TelegramBridgeStatus, WebUiState};
use config::AppConfig;
use std::sync::Arc;
use std::time::Duration;
use telegram::TelegramClient;
use telegram_mtproto::{BotMtprotoClient, MtprotoConfig, MtprotoEvent, UserMtprotoClient};
use tokio::sync::mpsc;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;
use wechat_pad::{CallbackEvent, WechatPadClient, run_callback_server};

struct AttachedTelegramPort {
    store: Arc<dyn BridgeStore>,
    bot_id: i64,
    bot_username: Option<String>,
    bot_mtproto: Option<BotMtprotoClient>,
    user_mtproto: Option<UserMtprotoClient>,
    runtime_cfg: Arc<tokio::sync::RwLock<bridge_core::BotRuntimeConfig>>,
}

#[async_trait]
impl TelegramBridgePort for AttachedTelegramPort {
    async fn status(&self) -> TelegramBridgeStatus {
        let user_auth = match &self.user_mtproto {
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
            bot_id: Some(self.bot_id),
            bot_username: self.bot_username.clone(),
            user_mtproto_authorized: user_auth,
            bot_mtproto_ready: self.bot_mtproto.is_some(),
            bound_count,
        }
    }

    async fn on_bot_config_updated(&self, cfg: &bridge_core::BotRuntimeConfig) {
        telegram::set_bot_ui_emoji_enabled(cfg.bot_ui_emoji);
        *self.runtime_cfg.write().await = cfg.clone();
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let mut cfg = AppConfig::from_env()?;
    info!(
        wx_server = %cfg.wx_server_url,
        mode = %cfg.wx_receive_mode,
        "starting wechat2tg-rs"
    );

    let store = bridge_storage::connect(&cfg.database_url).await?;
    if cfg.tg_owner_id == 0
        && let Ok(Some(v6_cfg)) = store.get_v6_bot_config().await
        && v6_cfg.chat_id != 0
    {
        cfg.tg_owner_id = v6_cfg.chat_id;
        info!(tg_owner_id = v6_cfg.chat_id, "resolved TG_OWNER_ID from legacy v6 configuration.chatId");
    }
    let reset_count = store.reset_inflight_outbox().await?;
    if reset_count > 0 {
        info!(reset_count, "reset stale in-flight outbox entries to pending");
    }
    match store.sync_legacy_v6_bindings().await {
        Ok(s) if s.bind_group_imported + s.chat_topic_imported + s.official_topic_imported > 0 => {
            info!(
                bind_groups = s.bind_group_imported,
                chat_topics = s.chat_topic_imported,
                official_topics = s.official_topic_imported,
                "synced legacy v6 Telegram bindings"
            );
        }
        Ok(_) => {}
        Err(err) => warn!(%err, "legacy v6 bindings sync skipped"),
    }

    let wx = WechatPadClient::new(cfg.wx_server_url.clone(), cfg.wx_proxy.clone())?;

    // Standalone WebUI mode when TG_ENABLED=false (or BOT_TOKEN omitted)
    if !cfg.tg_enabled {
        info!(
            bind = %cfg.webui_bind,
            "TG_ENABLED=false; running bridge-app in standalone WebUI mode"
        );
        let webui_token =
            bridge_webui::resolve_auth_token(cfg.webui_token.clone(), store.as_ref()).await;
        let (mcp_write, mcp_read) = bridge_webui::resolve_mcp_tokens(store.as_ref()).await;
        let webui_state = WebUiState::with_mcp_tokens(
            Arc::clone(&store),
            Arc::new(wx),
            webui_token,
            mcp_write,
            mcp_read,
            cfg.webui_static_dir.clone(),
            None,
        );
        return bridge_webui::serve(cfg.webui_bind, webui_state).await;
    }

    let tg = TelegramClient::new(
        cfg.bot_token.clone(),
        cfg.tg_api_base.as_deref(),
        cfg.tg_proxy.as_deref(),
    )?;
    let me = tg.get_me().await?;
    info!(bot_id = me.id, username = ?me.username, "Telegram Bot API connected");

    // Initialize Telegram MTProto (User + Bot) when TG_API_ID & TG_API_HASH are configured.
    let (mtp_tx, mut mtp_rx) = mpsc::channel::<MtprotoEvent>(256);
    let (bot_mtproto, user_mtproto) = match (cfg.tg_api_id, cfg.tg_api_hash.as_ref()) {
        (Some(api_id), Some(api_hash)) => {
            let mtp_cfg = MtprotoConfig {
                api_id,
                api_hash: api_hash.clone(),
                proxy_url: cfg.tg_proxy.clone(),
                device_model: "wechat2tg-rs".to_string(),
                app_version: env!("CARGO_PKG_VERSION").to_string(),
                legacy_user_session_dir: cfg.tg_legacy_user_session_dir.clone(),
                legacy_bot_session_dir: cfg.tg_legacy_bot_session_dir.clone(),
                legacy_user_string_session: cfg.tg_user_string_session.clone(),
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
                Ok(c) => Some(c),
                Err(err) => {
                    warn!(%err, "Bot MTProto startup failed (falling back to Bot API only)");
                    None
                }
            };
            let user_mtp = match UserMtprotoClient::connect(
                &mtp_cfg,
                Arc::clone(&store),
                mtp_tx.clone(),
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

    // Shared live runtime config so WebUI PATCH /api/config updates Bridge immediately.
    let shared_runtime_cfg = Arc::new(tokio::sync::RwLock::new(bridge_core::BotRuntimeConfig {
        bot_id: me.id,
        self_message: cfg.forward_self_messages,
        ..Default::default()
    }));

    // Coexist mode: mount decoupled WebUI HTTP server alongside Telegram bridge.
    let webui_state = if cfg.webui_enabled {
        let tg_port: Arc<dyn TelegramBridgePort> = Arc::new(AttachedTelegramPort {
            store: Arc::clone(&store),
            bot_id: me.id,
            bot_username: me.username.clone(),
            bot_mtproto: bot_mtproto.clone(),
            user_mtproto: user_mtproto.clone(),
            runtime_cfg: Arc::clone(&shared_runtime_cfg),
        });
        let webui_token =
            bridge_webui::resolve_auth_token(cfg.webui_token.clone(), store.as_ref()).await;
        let (mcp_write, mcp_read) = bridge_webui::resolve_mcp_tokens(store.as_ref()).await;
        let state = WebUiState::with_mcp_tokens(
            Arc::clone(&store),
            Arc::new(wx.clone()),
            webui_token,
            mcp_write,
            mcp_read,
            cfg.webui_static_dir.clone(),
            Some(tg_port),
        );
        let bind_addr = cfg.webui_bind;
        let state_bg = Arc::clone(&state);
        tokio::spawn(async move {
            if let Err(err) = bridge_webui::serve(bind_addr, state_bg).await {
                error!(%err, "WebUI HTTP server exited");
            }
        });
        Some(state)
    } else {
        None
    };

    let media = MediaConverter::new(
        cfg.ffmpeg_bin.clone(),
        cfg.silk_decoder_bin.clone(),
        cfg.silk_encoder_bin.clone(),
    );
    let bridge = Bridge::new(
        cfg.clone(),
        store,
        wx,
        tg,
        me.id,
        me.username.clone(),
        bot_mtproto,
        user_mtproto,
        media,
        webui_state,
        shared_runtime_cfg,
    );
    bridge.init_runtime_config().await;
    bridge.restore_or_prompt_login().await?;

    // 1. MTProto event consumer (Telegram message delete -> WeChat revoke, forward others)
    let mtp_bridge = Arc::clone(&bridge);
    tokio::spawn(async move {
        while let Some(ev) = mtp_rx.recv().await {
            let b = Arc::clone(&mtp_bridge);
            tokio::spawn(async move {
                b.handle_mtproto_event(ev).await;
            });
        }
    });

    // 2. Outbox delivery worker
    let outbox_bridge = Arc::clone(&bridge);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(400));
        loop {
            tick.tick().await;
            outbox_bridge.drain_outbox_once().await;
        }
    });

    // 3. WeChat receiver (callback server OR polling)
    if cfg.wx_receive_mode.eq_ignore_ascii_case("callback") {
        let (tx, mut rx) = mpsc::channel::<CallbackEvent>(256);
        let bind_addr = cfg.wx_callback_bind;
        tokio::spawn(async move {
            if let Err(err) = run_callback_server(bind_addr, tx).await {
                error!(%err, "WeChat callback server stopped");
            }
        });
        let cb_bridge = Arc::clone(&bridge);
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                match ev {
                    CallbackEvent::Messages { wxid, msgs } => {
                        cb_bridge.handle_raw_wechat_batch(&wxid, msgs).await;
                    }
                    CallbackEvent::WakeSync { .. } => {
                        cb_bridge.sync_once().await;
                    }
                }
            }
        });
    } else {
        let poll_bridge = Arc::clone(&bridge);
        let interval_ms = cfg.wx_poll_interval_ms.max(500);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(interval_ms));
            loop {
                tick.tick().await;
                poll_bridge.sync_once().await;
            }
        });
    }

    // 4. Telegram Bot API long-polling loop
    let tg_bridge = Arc::clone(&bridge);
    tokio::spawn(async move {
        let mut offset = 0i64;
        loop {
            match tg_bridge.tg.get_updates(offset, 30).await {
                Ok(updates) => {
                    for u in updates {
                        offset = u.update_id + 1;
                        if let Some(msg) = u.message {
                            let b = Arc::clone(&tg_bridge);
                            tokio::spawn(async move {
                                b.handle_telegram_message(msg).await;
                            });
                        }
                        if let Some(cb) = u.callback_query {
                            let b = Arc::clone(&tg_bridge);
                            tokio::spawn(async move {
                                b.handle_callback_query(cb).await;
                            });
                        }
                        if let Some(iq) = u.inline_query {
                            let b = Arc::clone(&tg_bridge);
                            tokio::spawn(async move {
                                b.handle_inline_query(iq).await;
                            });
                        }
                    }
                }
                Err(err) => {
                    warn!(%err, "Telegram getUpdates error, retrying in 3s");
                    tokio::time::sleep(Duration::from_secs(3)).await;
                }
            }
        }
    });

    tokio::signal::ctrl_c().await?;
    info!("received shutdown signal, exiting cleanly");
    Ok(())
}

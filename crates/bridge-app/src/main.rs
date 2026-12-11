mod bridge;
mod config;

use anyhow::Result;
use bridge::Bridge;
use bridge_media::MediaConverter;
use config::AppConfig;
use std::sync::Arc;
use std::time::Duration;
use telegram::TelegramClient;
use telegram_mtproto::{BotMtprotoClient, MtprotoConfig, MtprotoEvent, UserMtprotoClient};
use tokio::sync::mpsc;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;
use wechat_pad::{CallbackEvent, WechatPadClient, run_callback_server};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cfg = AppConfig::from_env()?;
    info!(
        wx_server = %cfg.wx_server_url,
        mode = %cfg.wx_receive_mode,
        "starting wechat2tg-rs"
    );

    let store = bridge_storage::connect(&cfg.database_url).await?;
    let reset_count = store.reset_inflight_outbox().await?;
    if reset_count > 0 {
        info!(reset_count, "reset stale in-flight outbox entries to pending");
    }

    let wx = WechatPadClient::new(cfg.wx_server_url.clone(), cfg.wx_proxy.clone())?;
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
    );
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

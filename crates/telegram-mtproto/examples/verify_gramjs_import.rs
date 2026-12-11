use anyhow::{Context, Result};
use bridge_storage::BridgeStore;
use bridge_storage::sqlite::SqliteStore;
use std::path::PathBuf;
use std::sync::Arc;
use telegram_mtproto::{BotMtprotoClient, MtprotoConfig, MtprotoEvent, UserMtprotoClient};
use tokio::sync::mpsc;

#[tokio::main]
async fn main() -> Result<()> {
    let api_id: i32 = std::env::var("API_ID")
        .or_else(|_| std::env::var("TG_API_ID"))
        .context("API_ID / TG_API_ID required")?
        .trim()
        .parse()?;
    let api_hash = std::env::var("API_HASH")
        .or_else(|_| std::env::var("TG_API_HASH"))
        .context("API_HASH / TG_API_HASH required")?;
    let bot_token = std::env::var("BOT_TOKEN").context("BOT_TOKEN required")?;
    let user_dir = PathBuf::from(
        std::env::var("TG_LEGACY_USER_SESSION_DIR")
            .unwrap_or_else(|_| "storage/tg-user-session".into()),
    );
    let bot_dir = PathBuf::from(
        std::env::var("TG_LEGACY_BOT_SESSION_DIR")
            .unwrap_or_else(|_| "storage/tg-session".into()),
    );
    let proxy_url = std::env::var("TG_PROXY").ok().filter(|s| !s.trim().is_empty());

    let store: Arc<dyn BridgeStore> = Arc::new(SqliteStore::connect("sqlite::memory:").await?);
    let cfg = MtprotoConfig {
        api_id,
        api_hash,
        proxy_url,
        device_model: "wechat2tg-rs-verify".into(),
        app_version: "0.1.0".into(),
        legacy_user_session_dir: user_dir.is_dir().then_some(user_dir),
        legacy_bot_session_dir: bot_dir.is_dir().then_some(bot_dir),
        legacy_user_string_session: None,
        legacy_bot_string_session: None,
    };

    let (tx, _rx) = mpsc::channel::<MtprotoEvent>(32);

    println!("[1/2] Connecting User MTProto via imported GramJS StoreSession...");
    let user = UserMtprotoClient::connect(&cfg, Arc::clone(&store), tx.clone()).await?;
    let user_auth = user.is_authorized().await;
    println!("  user.is_authorized = {user_auth}");
    println!("  user.session_peer_count = {}", user.session_peer_count());
    if user_auth {
        println!("  user.me = {:?}", user.me_summary().await);
        match user.get_dialog_filters_limit().await {
            Ok(limit) => println!("  user.dialog_filters_limit = {limit}"),
            Err(err) => println!("  user.dialog_filters_limit err = {err}"),
        }
    }

    println!("[2/2] Connecting Bot MTProto via imported GramJS StoreSession...");
    let bot = BotMtprotoClient::connect_and_start(&cfg, &bot_token, Arc::clone(&store), tx).await?;
    println!(
        "  bot.ready = true, bot_id = {}, bot_username = {:?}, peers = {}",
        bot.bot_id(),
        bot.bot_username(),
        bot.session_peer_count()
    );

    if !user_auth {
        anyhow::bail!("User MTProto was NOT authorized after GramJS StoreSession import");
    }
    println!("SUCCESS: Zero-relogin GramJS -> grammers 0.12 MTProto verification passed!");
    Ok(())
}

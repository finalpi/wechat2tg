//! Offline helper invoked in a new private staging directory by switch_state.py.
//! Never read deployment credentials, connect to a network, or start consumers.
use anyhow::{Result, ensure};
use bridge_storage::{BridgeStore, sqlite::SqliteStore};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    ensure!(
        args.len() == 1 && std::path::Path::new(".rs-switch-staging").is_file(),
        "Run scripts/switch_state.py on a stopped snapshot"
    );
    ensure!(
        matches!(
            args[0].as_str(),
            "off" | "official_only" | "categorized" | "unified"
        ),
        "invalid mode"
    );
    let store = SqliteStore::connect("sqlite://./wechat2tg.db?mode=rwc").await?;
    store.import_v6_for_mode(&args[0]).await?;
    store.checkpoint_offline().await?;
    Ok(())
}

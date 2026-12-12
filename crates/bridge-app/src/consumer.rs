use anyhow::{Result, ensure};
use bridge_storage::BridgeStore;
use std::{fs::File, sync::Arc, time::Duration};

/// Held for the full lifetime of a receiving bridge. A viewer never takes it.
/// Kernel locks are released on crash; PostgreSQL uses a dedicated session.
pub struct Consumer {
    _file: Option<File>,
    watch: Option<tokio::task::JoinHandle<()>>,
}

impl Consumer {
    #[allow(dead_code)]
    pub async fn acquire(url: &str, store: Arc<dyn BridgeStore>) -> Result<Self> {
        Self::acquire_with_sqlite_lock(url, store, None).await
    }

    pub async fn acquire_with_sqlite_lock(
        url: &str,
        store: Arc<dyn BridgeStore>,
        prelocked_sqlite: Option<File>,
    ) -> Result<Self> {
        if url.starts_with("sqlite:") {
            let file = match prelocked_sqlite {
                Some(file) => file,
                None => {
                    let path = bridge_storage::sqlite_path(url)?;
                    bridge_storage::handoff::acquire_sqlite_consumer_lock(&path)?
                }
            };
            return Ok(Self {
                _file: Some(file),
                watch: None,
            });
        }
        let id = uuid::Uuid::new_v4().to_string();
        ensure!(
            store.claim_consumer(&id, 90).await?,
            "another bridge is already consuming this PostgreSQL database"
        );
        let watch = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(10)).await;
                let check =
                    tokio::time::timeout(Duration::from_secs(10), store.claim_consumer(&id, 90))
                        .await;
                if !matches!(check, Ok(Ok(true))) {
                    tracing::error!(
                        "lost PostgreSQL consumer lock; stopping before retrying deliveries"
                    );
                    std::process::exit(1);
                }
            }
        });
        Ok(Self {
            _file: None,
            watch: Some(watch),
        })
    }
}
impl Drop for Consumer {
    fn drop(&mut self) {
        if let Some(task) = self.watch.take() {
            task.abort();
        }
    }
}

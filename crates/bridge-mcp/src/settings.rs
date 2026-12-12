//! Read the same document as v6. Never fall back to old token rows if a
//! document exists but is corrupt or disabled.
use super::*;
use anyhow::{Result, ensure};
use serde::Serialize;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSettings {
    pub enabled: bool,
    pub endpoint: String,
    pub script_path: String,
    pub write: String,
    pub read: String,
}

pub fn valid_token(value: &str) -> bool {
    (16..=256).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'~' | b'-'))
}
fn from_env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|s| !s.trim().is_empty())
}
fn enabled(s: &str) -> bool {
    !matches!(
        s.trim().to_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}
impl McpSettings {
    pub async fn read(store: &dyn BridgeStore) -> Result<Self> {
        if let Some(raw) = store.get_app_setting("mcp").await? {
            let data: Self = serde_json::from_str(&raw)?;
            ensure!(
                valid_token(&data.read) && valid_token(&data.write) && data.read != data.write,
                "invalid mcp credentials"
            );
            return Ok(data);
        }
        Ok(Self {
            enabled: store
                .get_app_setting("mcp-enabled")
                .await?
                .as_deref()
                .is_none_or(enabled),
            endpoint: store
                .get_app_setting("mcp-endpoint")
                .await?
                .filter(|s| s != "/mcp")
                .unwrap_or_default(),
            script_path: store
                .get_app_setting("mcp-script-path")
                .await?
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "/absolute/path/to/wechat2tg/scripts/wechat-mcp.cjs".into()),
            read: store
                .get_app_setting("mcp-read-token")
                .await?
                .unwrap_or_default(),
            write: store
                .get_app_setting("mcp-token")
                .await?
                .unwrap_or_default(),
        })
    }
    pub fn effective(&self) -> Self {
        Self {
            enabled: from_env("MCP_ENABLED")
                .as_deref()
                .map(enabled)
                .unwrap_or(self.enabled),
            write: from_env("MCP_TOKEN").unwrap_or_else(|| self.write.clone()),
            read: from_env("MCP_READ_TOKEN").unwrap_or_else(|| self.read.clone()),
            ..self.clone()
        }
    }
    pub fn valid_credentials(&self) -> bool {
        (self.read.is_empty() || valid_token(&self.read))
            && (self.write.is_empty() || valid_token(&self.write))
            && (self.read.is_empty() || self.write != self.read)
    }
}

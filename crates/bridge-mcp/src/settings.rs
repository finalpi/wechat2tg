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
    /// Reads saved MCP settings; when `auto_init` is true (production WebUI/bridge mode) and no
    /// tokens exist yet on a fresh install, generates and persists distinct 32-hex `write`/`read`
    /// tokens matching `v6/src/mcp/settings.ts:17-27`.
    pub async fn read_or_init(store: &dyn BridgeStore, auto_init: bool) -> Result<Self> {
        let mut settings = Self::read(store).await?;
        if auto_init && (settings.write.is_empty() || settings.read.is_empty()) {
            if settings.write.is_empty() {
                settings.write = generate_hex_token_64();
            }
            if settings.read.is_empty() || settings.read == settings.write {
                settings.read = generate_hex_token_64();
                while settings.read == settings.write {
                    settings.read = generate_hex_token_64();
                }
            }
            if let Ok(encoded) = serde_json::to_string(&settings) {
                let _ = store.set_app_setting("mcp", &encoded).await;
            }
            let _ = store.set_app_setting("mcp-token", &settings.write).await;
            let _ = store.set_app_setting("mcp-read-token", &settings.read).await;
        }
        Ok(settings)
    }

    pub fn effective(&self) -> Self {
        Self {
            enabled: from_env("MCP_ENABLED")
                .as_deref()
                .map(|s| !s.trim().eq_ignore_ascii_case("false"))
                .unwrap_or(self.enabled),
            write: from_env("MCP_TOKEN").unwrap_or_else(|| self.write.clone()),
            read: from_env("MCP_READ_TOKEN").unwrap_or_else(|| self.read.clone()),
            ..self.clone()
        }
    }
    pub fn valid_credentials(&self) -> bool {
        let has_any = !self.read.is_empty() || !self.write.is_empty();
        has_any
            && (self.read.is_empty() || valid_token(&self.read))
            && (self.write.is_empty() || valid_token(&self.write))
            && (self.read.is_empty() || self.write != self.read)
    }
}

fn generate_hex_token_64() -> String {
    let mut bytes = [0u8; 32];
    #[cfg(unix)]
    {
        use std::io::Read;
        if let Ok(mut f) = std::fs::File::open("/dev/urandom")
            && f.read_exact(&mut bytes).is_ok()
        {
            return bytes.iter().map(|b| format!("{b:02x}")).collect();
        }
    }
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        unsafe extern "system" {
            fn BCryptGenRandom(
                h_algorithm: *mut core::ffi::c_void,
                pb_buffer: *mut u8,
                cb_buffer: u32,
                dw_flags: u32,
            ) -> i32;
        }
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
        let status = unsafe {
            BCryptGenRandom(
                core::ptr::null_mut(),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status == 0 {
            return bytes.iter().map(|b| format!("{b:02x}")).collect();
        }
    }
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    for chunk in bytes.as_chunks_mut::<8>().0 {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        h.write_u32(std::process::id());
        if let Ok(d) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            h.write_u128(d.as_nanos());
        }
        *chunk = h.finish().to_le_bytes();
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

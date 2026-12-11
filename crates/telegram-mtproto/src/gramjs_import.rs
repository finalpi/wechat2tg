use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use grammers_session::SessionData;
use grammers_session::types::{DcOption, PeerAuth, PeerId, PeerInfo, PeerKind};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddrV4, SocketAddrV6};
use std::path::Path;

/// Non-sensitive statistics returned after importing a legacy GramJS session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GramJsImportStats {
    pub source: &'static str,
    pub dc_id: i32,
    pub server_address: String,
    pub port: u16,
    pub imported_peers: usize,
    pub skipped_entries: usize,
}

/// Parses a GramJS `StoreSession` directory (created by `telegram/sessions/StoreSession`
/// using `node-localstorage`, e.g. `storage/tg-user-session` or `storage/tg-session`)
/// into a `grammers_session::SessionData` ready for zero-relogin MTProto startup.
///
/// Supports arbitrary key prefixes (`storage%2Ftg-user-session%3A*`, `storage/tg-session:*`,
/// etc.), both Node `{"type":"Buffer","data":[...]}` and plain byte arrays for `authKey`,
/// IPv4/IPv6 DC addresses, and all cached peer `access_hash` rows.
pub fn parse_gramjs_store_dir(dir: &Path) -> Result<(SessionData, GramJsImportStats)> {
    if !dir.is_dir() {
        bail!(
            "GramJS StoreSession directory does not exist: {}",
            dir.display()
        );
    }

    let mut entries_by_key: HashMap<String, Vec<u8>> = HashMap::new();
    let mut prefix_found: Option<String> = None;

    for entry in fs::read_dir(dir)
        .with_context(|| format!("failed to read GramJS StoreSession dir {}", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(raw_name) = entry.file_name().to_str().map(ToString::to_string) else {
            continue;
        };
        let decoded_name = percent_decode(&raw_name);
        if let Some((prefix, key)) = split_store_key(&decoded_name) {
            if key == "authKey" {
                prefix_found = Some(prefix.to_string());
            }
            if let Ok(bytes) = fs::read(&path) {
                entries_by_key.insert(format!("{prefix}:{key}"), bytes);
            }
        }
    }

    let prefix = prefix_found.ok_or_else(|| {
        anyhow!(
            "no GramJS authKey entry found in StoreSession dir {}",
            dir.display()
        )
    })?;

    let read_json = |key: &str| -> Result<Value> {
        let full = format!("{prefix}:{key}");
        let bytes = entries_by_key
            .get(&full)
            .with_context(|| format!("missing GramJS StoreSession key '{key}'"))?;
        serde_json::from_slice(bytes)
            .with_context(|| format!("invalid JSON in GramJS StoreSession key '{key}'"))
    };

    let auth_key_val = read_json("authKey")?;
    let auth_key = extract_auth_key_bytes(&auth_key_val)?;

    let dc_id_val = read_json("dcId")?;
    let dc_id = parse_i64_value(&dc_id_val)
        .and_then(|v| i32::try_from(v).ok())
        .filter(|&v| v > 0)
        .ok_or_else(|| anyhow!("invalid GramJS dcId value"))?;

    let port_val = read_json("port")?;
    let port = parse_i64_value(&port_val)
        .and_then(|v| u16::try_from(v).ok())
        .filter(|&v| v > 0)
        .unwrap_or(443);

    let server_val = read_json("serverAddress")?;
    let server_address = server_val
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("invalid GramJS serverAddress value"))?
        .to_string();

    let mut data = build_session_data_with_dc(dc_id, &server_address, port, auth_key)?;

    let key_prefix = format!("{prefix}:");
    let mut imported_peers = 0usize;
    let mut skipped_entries = 0usize;

    for (full_key, raw_bytes) in &entries_by_key {
        let Some(suffix) = full_key.strip_prefix(&key_prefix) else {
            continue;
        };
        if matches!(suffix, "authKey" | "dcId" | "port" | "serverAddress") {
            continue;
        }
        // Only peer entity rows have numeric keys (or we parse the row array's element 0).
        let Ok(val) = serde_json::from_slice::<Value>(raw_bytes) else {
            skipped_entries += 1;
            continue;
        };
        match parse_gramjs_entity_row(&val) {
            Some((peer_id, peer_info)) => {
                data.peer_infos.insert(peer_id, peer_info);
                imported_peers += 1;
            }
            None => {
                skipped_entries += 1;
            }
        }
    }

    Ok((
        data,
        GramJsImportStats {
            source: "gramjs_store_dir",
            dc_id,
            server_address,
            port,
            imported_peers,
            skipped_entries,
        },
    ))
}

/// Parses a GramJS / Telethon v1 `StringSession` (`"1" + base64(dc_id + ip + port + auth_key)`).
pub fn parse_gramjs_string_session(session: &str) -> Result<(SessionData, GramJsImportStats)> {
    let trimmed = session.trim();
    let encoded = trimmed
        .strip_prefix('1')
        .ok_or_else(|| anyhow!("unsupported GramJS StringSession version (expected prefix '1')"))?;

    let raw = base64::engine::general_purpose::URL_SAFE
        .decode(encoded)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(encoded))
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(encoded))
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(encoded))
        .context("failed to base64-decode GramJS StringSession")?;

    // Format: 1B dc_id + (4B IPv4 or 16B IPv6) + 2B big-endian port + 256B auth_key
    // Total: 263 bytes (IPv4) or 275 bytes (IPv6).
    let (dc_id, ip_str, port, auth_slice) = match raw.len() {
        263 => {
            let dc_id = i32::from(raw[0]);
            let ip = Ipv4Addr::new(raw[1], raw[2], raw[3], raw[4]).to_string();
            let port = u16::from_be_bytes([raw[5], raw[6]]);
            (dc_id, ip, port, &raw[7..263])
        }
        275 => {
            let dc_id = i32::from(raw[0]);
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&raw[1..17]);
            let ip = Ipv6Addr::from(octets).to_string();
            let port = u16::from_be_bytes([raw[17], raw[18]]);
            (dc_id, ip, port, &raw[19..275])
        }
        other => bail!("unexpected GramJS StringSession byte length: {other} (expected 263 or 275)"),
    };

    if dc_id <= 0 {
        bail!("invalid dc_id {dc_id} in GramJS StringSession");
    }

    let mut auth_key = [0u8; 256];
    auth_key.copy_from_slice(auth_slice);
    let data = build_session_data_with_dc(dc_id, &ip_str, port, auth_key)?;

    Ok((
        data,
        GramJsImportStats {
            source: "gramjs_string_session",
            dc_id,
            server_address: ip_str,
            port,
            imported_peers: 0,
            skipped_entries: 0,
        },
    ))
}

fn build_session_data_with_dc(
    dc_id: i32,
    server_address: &str,
    port: u16,
    auth_key: [u8; 256],
) -> Result<SessionData> {
    let ip: IpAddr = server_address
        .parse()
        .with_context(|| format!("invalid Telegram DC IP address: {server_address}"))?;

    let mut data = SessionData {
        home_dc: dc_id,
        ..Default::default()
    };

    let entry = data.dc_options.entry(dc_id).or_insert_with(|| match ip {
        IpAddr::V4(v4) => DcOption {
            id: dc_id,
            ipv4: SocketAddrV4::new(v4, port),
            ipv6: SocketAddrV6::new(v4.to_ipv6_mapped(), port, 0, 0),
            auth_key: None,
        },
        IpAddr::V6(v6) => DcOption {
            id: dc_id,
            ipv4: SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port),
            ipv6: SocketAddrV6::new(v6, port, 0, 0),
            auth_key: None,
        },
    });

    match ip {
        IpAddr::V4(v4) => entry.ipv4 = SocketAddrV4::new(v4, port),
        IpAddr::V6(v6) => entry.ipv6 = SocketAddrV6::new(v6, port, 0, 0),
    }
    entry.auth_key = Some(auth_key);

    Ok(data)
}

fn extract_auth_key_bytes(val: &Value) -> Result<[u8; 256]> {
    let arr = if let Some(arr) = val.as_array() {
        arr
    } else if let Some(arr) = val.get("data").and_then(Value::as_array) {
        arr
    } else {
        bail!("GramJS authKey JSON is neither a Buffer object nor a byte array");
    };

    if arr.len() != 256 {
        bail!("GramJS authKey must be 256 bytes, got {}", arr.len());
    }

    let mut out = [0u8; 256];
    for (idx, item) in arr.iter().enumerate() {
        let byte = item
            .as_u64()
            .and_then(|v| u8::try_from(v).ok())
            .ok_or_else(|| anyhow!("invalid byte at authKey[{idx}]"))?;
        out[idx] = byte;
    }
    Ok(out)
}

/// Parses GramJS `StoreSession` entity row: `[id, access_hash, username, phone, name, timestamp]`.
fn parse_gramjs_entity_row(val: &Value) -> Option<(PeerId, PeerInfo)> {
    let arr = val.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let dialog_id = parse_i64_value(&arr[0])?;
    let peer_id = PeerId::from_bot_api_dialog_id(dialog_id)?;
    let hash_opt = parse_i64_value(&arr[1]).filter(|&h| h != 0).map(PeerAuth::from_hash);

    let info = match peer_id.kind() {
        PeerKind::User => PeerInfo::User {
            id: peer_id.bare_id_unchecked(),
            auth: hash_opt,
            bot: None,
            is_self: None,
        },
        PeerKind::Chat => PeerInfo::Chat {
            id: peer_id.bare_id_unchecked(),
        },
        PeerKind::Channel => PeerInfo::Channel {
            id: peer_id.bare_id_unchecked(),
            auth: hash_opt,
            kind: None,
        },
    };
    Some((peer_id, info))
}

fn parse_i64_value(val: &Value) -> Option<i64> {
    if let Some(n) = val.as_i64() {
        return Some(n);
    }
    if let Some(u) = val.as_u64() {
        return i64::try_from(u).ok();
    }
    if let Some(s) = val.as_str() {
        return s.trim().parse::<i64>().ok();
    }
    None
}

fn split_store_key(decoded: &str) -> Option<(&str, &str)> {
    let idx = decoded.rfind(':')?;
    let (prefix, rest) = decoded.split_at(idx);
    let key = &rest[1..];
    if prefix.is_empty() || key.is_empty() {
        return None;
    }
    Some((prefix, key))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn imports_gramjs_store_session_dir_with_peers() -> Result<()> {
        let uniq = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!("gramjs-store-test-{uniq}"));
        fs::create_dir_all(&dir)?;

        let key_bytes: Vec<u8> = (0..256).map(|i| (i as u8).wrapping_mul(7)).collect();
        fs::write(
            dir.join("storage%2Ftg-user-session%3AauthKey"),
            serde_json::json!({ "type": "Buffer", "data": key_bytes }).to_string(),
        )?;
        fs::write(dir.join("storage%2Ftg-user-session%3AdcId"), "5")?;
        fs::write(dir.join("storage%2Ftg-user-session%3Aport"), "443")?;
        fs::write(
            dir.join("storage%2Ftg-user-session%3AserverAddress"),
            "\"91.108.56.130\"",
        )?;
        // Channel peer row
        fs::write(
            dir.join("storage%2Ftg-user-session%3A-1001005640892"),
            "[\"-1001005640892\",\"-76543210987654321\",\"chan\",null,\"Test\",\"1700000000000\"]",
        )?;
        // Basic chat row
        fs::write(
            dir.join("storage%2Ftg-user-session%3A-456789"),
            "[\"-456789\",\"0\",null,null,\"Group\",\"1700000000000\"]",
        )?;
        // User row
        fs::write(
            dir.join("storage%2Ftg-user-session%3A12345678"),
            "[\"12345678\",\"987654321012345\",\"alice\",\"138000\",\"Alice\",\"1700000000000\"]",
        )?;

        let (session, stats) = parse_gramjs_store_dir(&dir)?;
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(stats.dc_id, 5);
        assert_eq!(stats.server_address, "91.108.56.130");
        assert_eq!(stats.port, 443);
        assert_eq!(stats.imported_peers, 3);
        assert_eq!(session.home_dc, 5);

        let dc5 = session.dc_options.get(&5).expect("dc5 exists");
        assert_eq!(dc5.ipv4, SocketAddrV4::new(Ipv4Addr::new(91, 108, 56, 130), 443));
        assert_eq!(dc5.auth_key.expect("auth key")[1], 7);

        let chan_id = PeerId::from_bot_api_dialog_id(-1001005640892).unwrap();
        assert_eq!(
            session.peer_infos.get(&chan_id).and_then(PeerInfo::auth),
            Some(PeerAuth::from_hash(-76543210987654321))
        );

        let user_id = PeerId::from_bot_api_dialog_id(12345678).unwrap();
        assert_eq!(
            session.peer_infos.get(&user_id).and_then(PeerInfo::auth),
            Some(PeerAuth::from_hash(987654321012345))
        );

        let chat_id = PeerId::from_bot_api_dialog_id(-456789).unwrap();
        assert!(matches!(
            session.peer_infos.get(&chat_id),
            Some(PeerInfo::Chat { id: 456789 })
        ));
        Ok(())
    }

    #[test]
    fn imports_gramjs_string_session_v1_ipv4() -> Result<()> {
        let mut payload = Vec::with_capacity(263);
        payload.push(2u8); // dc 2
        payload.extend_from_slice(&[149, 154, 167, 51]);
        payload.extend_from_slice(&443u16.to_be_bytes());
        let key: [u8; 256] = [0xAB; 256];
        payload.extend_from_slice(&key);

        let encoded = format!("1{}", base64::engine::general_purpose::URL_SAFE.encode(&payload));
        let (session, stats) = parse_gramjs_string_session(&encoded)?;

        assert_eq!(stats.dc_id, 2);
        assert_eq!(stats.server_address, "149.154.167.51");
        assert_eq!(stats.port, 443);
        assert_eq!(session.home_dc, 2);
        assert_eq!(session.dc_options.get(&2).and_then(|d| d.auth_key), Some(key));
        Ok(())
    }
}

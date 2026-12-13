//! Pure-Rust Tencent Cloud ASR (`SentenceRecognition`, TC3-HMAC-SHA256) using only `sha2` + `reqwest`.
//! Matches `v6:src/service/SpeechService.ts` (`VOICE_TRANSCRIPT_PROVIDER`, `TENCENT_SECRET_ID`, `TENCENT_SECRET_KEY`).

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use chrono::Utc;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        let h = Sha256::digest(key);
        k[..32].copy_from_slice(&h);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let out = outer.finalize();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&out);
    arr
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub async fn transcribe_tencent_asr(
    secret_id: &str,
    secret_key: &str,
    audio_bytes: &[u8],
    voice_format: &str,
) -> Result<String> {
    let secret_id = secret_id.trim();
    let secret_key = secret_key.trim();
    if secret_id.is_empty() || secret_key.is_empty() {
        bail!("tencentAsrNotConfigured");
    }
    if audio_bytes.is_empty() || audio_bytes.len() > 3 * 1024 * 1024 {
        bail!("audioSizeUnsupported");
    }

    let host = "asr.tencentcloudapi.com";
    let service = "asr";
    let action = "SentenceRecognition";
    let version = "2019-06-14";
    let now = Utc::now();
    let timestamp = now.timestamp();
    let date = now.format("%Y-%m-%d").to_string();

    let payload = json!({
        "EngSerViceType": "16k_zh",
        "SourceType": 1,
        "VoiceFormat": voice_format,
        "Data": B64.encode(audio_bytes),
        "DataLen": audio_bytes.len(),
    })
    .to_string();

    let hashed_payload = hex_lower(&Sha256::digest(payload.as_bytes()));
    let action_lower = action.to_ascii_lowercase();
    let canonical_headers = format!(
        "content-type:application/json; charset=utf-8\nhost:{host}\nx-tc-action:{action_lower}\n"
    );
    let signed_headers = "content-type;host;x-tc-action";
    let canonical_request = format!(
        "POST\n/\n\n{canonical_headers}\n{signed_headers}\n{hashed_payload}"
    );
    let credential_scope = format!("{date}/{service}/tc3_request");
    let hashed_canonical = hex_lower(&Sha256::digest(canonical_request.as_bytes()));
    let string_to_sign = format!(
        "TC3-HMAC-SHA256\n{timestamp}\n{credential_scope}\n{hashed_canonical}"
    );

    let secret_date = hmac_sha256(format!("TC3{secret_key}").as_bytes(), date.as_bytes());
    let secret_service = hmac_sha256(&secret_date, service.as_bytes());
    let secret_signing = hmac_sha256(&secret_service, b"tc3_request");
    let signature = hex_lower(&hmac_sha256(&secret_signing, string_to_sign.as_bytes()));

    let authorization = format!(
        "TC3-HMAC-SHA256 Credential={secret_id}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}"
    );

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut http_resp = client
        .post(format!("https://{host}/"))
        .header("Content-Type", "application/json; charset=utf-8")
        .header("Host", host)
        .header("X-TC-Action", action)
        .header("X-TC-Version", version)
        .header("X-TC-Region", "ap-guangzhou")
        .header("X-TC-Timestamp", timestamp.to_string())
        .header("Authorization", authorization)
        .body(payload)
        .send()
        .await?
        .error_for_status()?;
    let mut raw_body = Vec::new();
    while let Some(chunk) = http_resp.chunk().await? {
        if raw_body.len() + chunk.len() > 1024 * 1024 {
            bail!("Tencent ASR response exceeded 1 MiB");
        }
        raw_body.extend_from_slice(&chunk);
    }
    let resp: Value = serde_json::from_slice(&raw_body)?;

    if let Some(err) = resp.pointer("/Response/Error/Message").and_then(Value::as_str) {
        bail!("Tencent ASR error: {err}");
    }
    let text = resp
        .pointer("/Response/Result")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("empty Tencent ASR result")?;
    Ok(text.to_string())
}

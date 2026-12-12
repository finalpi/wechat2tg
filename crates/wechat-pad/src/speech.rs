//! Tencent SentenceRecognition with the same TC3 signature, region and audio
//! format as v6. The caller controls whether sending audio off-device is enabled.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use reqwest::{Client, header::HeaderValue, redirect::Policy};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;

const HOST: &str = "asr.tencentcloudapi.com";
const ACTION: &str = "SentenceRecognition";
const CONTENT_TYPE: &str = "application/json; charset=utf-8";
const SIGNED_HEADERS: &str = "content-type;host;x-tc-action";
const MAX_RESPONSE: usize = 1024 * 1024;

fn credentials() -> Option<(String, String)> {
    let get = |key| {
        std::env::var(key)
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    Some((get("TENCENT_SECRET_ID")?, get("TENCENT_SECRET_KEY")?))
}

pub fn configured() -> bool {
    credentials().is_some()
}

fn sign(secret_id: &str, secret_key: &str, payload: &[u8], now: DateTime<Utc>) -> String {
    fn keyed(key: &[u8], text: &str) -> [u8; 32] {
        let mut hmac =
            Hmac::<Sha256>::new_from_slice(key).expect("HMAC supports arbitrary key lengths");
        hmac.update(text.as_bytes());
        hmac.finalize().into_bytes().into()
    }
    let date = now.format("%Y-%m-%d").to_string();
    let scope = format!("{date}/asr/tc3_request");
    let canonical = format!(
        "POST\n/\n\ncontent-type:{CONTENT_TYPE}\nhost:{HOST}\nx-tc-action:{}\n\n{SIGNED_HEADERS}\n{:x}",
        ACTION.to_ascii_lowercase(),
        Sha256::digest(payload)
    );
    let text = format!(
        "TC3-HMAC-SHA256\n{}\n{scope}\n{:x}",
        now.timestamp(),
        Sha256::digest(canonical.as_bytes())
    );
    let date_key = keyed(format!("TC3{secret_key}").as_bytes(), &date);
    let service_key = keyed(&date_key, "asr");
    let signing_key = keyed(&service_key, "tc3_request");
    let signature: String = keyed(&signing_key, &text)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!(
        "TC3-HMAC-SHA256 Credential={secret_id}/{scope}, SignedHeaders={SIGNED_HEADERS}, Signature={signature}"
    )
}

fn transcript(data: &[u8]) -> Result<String> {
    let response: Value = serde_json::from_slice(data).context("invalid Tencent ASR response")?;
    let body = &response["Response"];
    if !body["Error"].is_null() {
        // Do not echo a remote error message, which can contain request details.
        let code = body["Error"]["Code"]
            .as_str()
            .filter(|code| {
                code.len() <= 96
                    && code
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_'))
            })
            .unwrap_or("unknown");
        bail!("Tencent ASR rejected request ({code})");
    }
    body["Result"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .context("Tencent ASR returned no transcript")
}

/// Takes MP3 bytes (convert OGG Opus with MediaConverter::ogg_to_mp3 first).
/// A single request only: callers may fall back to native WeChat ASR.
pub async fn tencent_asr(mp3: &[u8]) -> Result<String> {
    let (secret_id, secret_key) = credentials().context("Tencent ASR credentials missing")?;
    ensure!(!mp3.is_empty(), "empty voice attachment");
    let payload = serde_json::to_vec(&json!({
        "EngSerViceType":"16k_zh",
        "SourceType":1,
        "Data":STANDARD.encode(mp3),
        "DataLen":mp3.len(),
        "VoiceFormat":"mp3"
    }))?;
    let now = Utc::now();
    let mut auth = HeaderValue::from_str(&sign(&secret_id, &secret_key, &payload, now))?;
    auth.set_sensitive(true);
    let mut response = Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?
        .post(format!("https://{HOST}/"))
        .header("Authorization", auth)
        .header("Content-Type", CONTENT_TYPE)
        .header("Host", HOST)
        .header("X-TC-Action", ACTION)
        .header("X-TC-Timestamp", now.timestamp().to_string())
        .header("X-TC-Version", "2019-06-14")
        .header("X-TC-Region", "ap-guangzhou")
        .body(payload)
        .send()
        .await?;
    ensure!(
        response.status().is_success(),
        "Tencent ASR HTTP {}",
        response.status()
    );
    let mut buf = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= MAX_RESPONSE - buf.len(),
            "Tencent ASR response too large"
        );
        buf.extend_from_slice(&chunk);
    }
    transcript(&buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_v6_tc3_test_vector() {
        let now = DateTime::from_timestamp(1551113065, 0).unwrap();
        let payload = br#"{"EngSerViceType":"16k_zh","SourceType":1}"#;
        let authorization = sign("synthetic-secret-id", "synthetic-secret-key", payload, now);
        // Independent Node crypto calculation for the v6 audit-fixes fixture.
        assert_eq!(
            authorization,
            "TC3-HMAC-SHA256 Credential=synthetic-secret-id/2019-02-25/asr/tc3_request, SignedHeaders=content-type;host;x-tc-action, Signature=4d015317e69cad92bb1ba18cc95d29b7f7d0215ed7607fbd5caff2ae490ac6f7"
        );
    }

    #[test]
    fn accepts_nonempty_transcript_and_redacts_errors() {
        assert_eq!(
            transcript(br#"{"Response":{"Result":" test "}}"#).unwrap(),
            "test"
        );
        assert!(transcript(br#"{"Response":{"Result":""}}"#).is_err());
        let err = transcript(
            br#"{"Response":{"Error":{"Code":"AuthFailure","Message":"not for logging"}}}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("AuthFailure"));
        assert!(!err.contains("logging"));
    }
}

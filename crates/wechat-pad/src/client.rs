use crate::types::{ApiResponse, ChatRoomMeta, ProxyInfo, QrLoginInfo, SendReceipt, SyncData};
#[path = "friends.rs"]
mod friends;
pub use friends::{moments_photo_url, moments_video_url, parse_moment_row};
#[path = "group_management.rs"]
mod group_management;
use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use bridge_core::{Contact, ContactKind, Room, RoomMember, normalize_verify_flag};
use chrono::Utc;
use reqwest::Client;
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use std::time::Duration;

mod auth;
mod directory;
mod media;
mod messaging;
pub use messaging::{UploadedCdnFile, parse_cdn_media_id};
mod social;

/// One page of contact `VerifyFlag` entries from `POST /Directory/Query`.
#[derive(Debug, Clone)]
pub struct DirectoryContactsPage {
    pub raw_count: usize,
    pub total: usize,
    pub flags: Vec<(String, i32)>,
}

/// Extended profile fields returned by `/Friend/GetContractDetail` for Contact Detail & New-Friend cards.
#[derive(Debug, Clone, Default)]
pub struct ContactProfile {
    pub sex: i32,
    pub region: String,
    pub signature: String,
    pub description: String,
    pub nickname: String,
    pub remark: String,
    pub alias: String,
    pub avatar_url: String,
}

/// Outcome of calling `/TenPay/Collectmoney`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferSubmitOutcome {
    /// Outer HTTP 200 / Code 0 returned; receipt still needs WeChat native `paySubType=3` confirmation.
    SubmittedPendingReceipt,
    /// Pad server returned 404/405.
    Unavailable(String),
    /// Server/TenPay explicitly rejected the transfer acceptance.
    Failed(String),
    /// Network timeout or ambiguous response; do not retry blindly.
    Unknown,
}

#[derive(Clone)]
pub struct WechatPadClient {
    base_url: String,
    http: Client,
    no_redirect_http: Client,
    proxy: Option<ProxyInfo>,
    send_timeout: Duration,
    connect_retries: u32,
}

impl WechatPadClient {
    pub fn new(base_url: impl Into<String>, proxy: Option<ProxyInfo>) -> Result<Self> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(90))
            .pool_idle_timeout(Duration::from_secs(60))
            .build()?;
        let no_redirect_http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(90))
            .pool_idle_timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            http,
            no_redirect_http,
            proxy: proxy.filter(ProxyInfo::is_configured),
            send_timeout: Duration::from_secs(30),
            connect_retries: 3,
        })
    }

    pub fn with_send_settings(
        mut self,
        saved: &std::collections::BTreeMap<String, String>,
    ) -> Self {
        let value = |k: &str| {
            std::env::var(k)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .or_else(|| saved.get(k).cloned())
        };
        if let Some(ms) = value("SEND_TO_WX_TIMEOUT").and_then(|n| n.trim().parse::<u64>().ok()) {
            self.send_timeout = Duration::from_millis(ms.clamp(1000, 3600000));
        }
        if let Some(n) = value("SEND_TO_WX_MAX_RETRIES").and_then(|n| n.trim().parse().ok()) {
            self.connect_retries = n;
        }
        self
    }

    // Replay JSON only on pre-connect failures or explicit CGI -13 session-key expiry
    // (which rejects the request before message dispatch and recovers via TwiceAutoAuth).
    async fn submit_message(&self, request: reqwest::RequestBuilder) -> Result<ApiResponse<Value>> {
        let mut request = request.build()?;
        let req_wxid = request
            .body()
            .and_then(|b| b.as_bytes())
            .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
            .and_then(|v| v.get("Wxid").and_then(Value::as_str).map(str::to_string));
        let mut failures = 0u32;
        let mut tried_reauth = false;
        loop {
            let retry = request.try_clone();
            match self.http.execute(request).await {
                Ok(resp) => {
                    let parsed: ApiResponse<Value> = resp.error_for_status()?.json().await?;
                    let msg_lc = parsed.message.to_ascii_lowercase();
                    let needs_reauth = !tried_reauth
                        && req_wxid.as_deref().is_some_and(|w| !w.is_empty())
                        && retry.is_some()
                        && (matches!(parsed.code, -13 | -100)
                            || ((!parsed.success || parsed.code != 0)
                                && (parsed.message.contains("-13")
                                    || parsed.message.contains("-100")
                                    || parsed.message.contains("未登录")
                                    || parsed.message.contains("已离线")
                                    || parsed.message.contains("重新登录")
                                    || msg_lc.contains("session")
                                    || msg_lc.contains("autoauth")))
                            || matches!(
                                parsed.data.as_ref().and_then(|d| {
                                    d.pointer("/BaseResponse/Ret")
                                        .or_else(|| d.pointer("/BaseResponse/ret"))
                                        .or_else(|| d.pointer("/List/0/Ret"))
                                        .or_else(|| d.pointer("/list/0/ret"))
                                        .and_then(Value::as_i64)
                                }),
                                Some(-13 | -100)
                            ));
                    if needs_reauth
                        && let Some(ref wxid) = req_wxid
                        && let Ok(reauth) = self.twice_auto_auth(wxid).await
                        && reauth.code == 0
                        && reauth.success
                    {
                        tried_reauth = true;
                        tracing::info!(%wxid, "recovered WeChat CGI -13 session via TwiceAutoAuth, retrying outbound send");
                        request = retry.expect("clonable JSON request");
                        continue;
                    }
                    return Ok(parsed);
                }
                Err(err)
                    if err.is_connect()
                        && (self.connect_retries == 0 || failures < self.connect_retries)
                        && retry.is_some() =>
                {
                    request = retry.expect("clonable JSON request");
                    let seconds = (1u64 << failures.min(6)).min(60);
                    failures = failures.saturating_add(1);
                    tokio::time::sleep(Duration::from_secs(seconds)).await;
                }
                Err(err) => return Err(err.into()),
            }
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    /// Queries `/Tools/Version` to detect protocol generation (`"857"` vs newer).
    pub async fn server_version(&self) -> Option<String> {
        let resp: ApiResponse<Value> = self
            .http
            .get(self.url("/Tools/Version"))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        if resp.code != 0 || !resp.success {
            return None;
        }
        resp.data
            .and_then(|v| match v {
                Value::String(s) => Some(s.trim().to_string()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .filter(|s| !s.is_empty())
    }

}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SolitaireOutcome {
    Joined {
        title: Option<String>,
        new_msg_id: Option<String>,
    },
    Rejected {
        reason: String,
    },
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RedPacketOpenOutcome {
    Received { amount_fen: i64 },
    Unavailable { reason: &'static str },
    Unknown,
}

impl RedPacketOpenOutcome {
    pub fn button_text(&self) -> String {
        match self {
            Self::Received { amount_fen } if *amount_fen > 0 => {
                format!("已领取 ¥{:.2}", *amount_fen as f64 / 100.0)
            }
            Self::Received { .. } => "金额待核实".into(),
            Self::Unknown => "结果未知 · 请在微信核实".into(),
            Self::Unavailable { reason } => match *reason {
                "routeUnavailable" => "领取失败 · 接口不可用".into(),
                "empty" => "已领完".into(),
                "expired" => "已过期".into(),
                "alreadyReceived" => "已领取".into(),
                "wecomGroup" => "企微群红包暂不支持".into(),
                _ => "领取失败".into(),
            },
        }
    }

    pub fn result_text(&self) -> String {
        match self {
            Self::Received { amount_fen } => {
                format!("已确认领取 ¥{:.2}", *amount_fen as f64 / 100.0)
            }
            Self::Unknown => "领取结果未知，请到微信核实；不会重复请求。".into(),
            Self::Unavailable { reason } => match *reason {
                "routeUnavailable" => "当前协议未提供可用的红包领取路由，请在微信打开。".into(),
                "empty" => "手慢了，红包已派完。".into(),
                "expired" => "红包已过期。".into(),
                "alreadyReceived" => "该红包已领取，请在微信查看详情。".into(),
                "wecomGroup" => "企微群红包暂不支持代领，请在微信领取。".into(),
                _ => "微信未确认领取成功，红包可能已领完、过期或当前协议暂不支持该类型红包，请在微信查看。".into(),
            },
        }
    }
}

fn classify_terminal_rp_obj(obj: &Value) -> Option<RedPacketOpenOutcome> {
    if obj.get("hbStatus").and_then(Value::as_i64) == Some(4) {
        return Some(RedPacketOpenOutcome::Unavailable { reason: "empty" });
    }
    if obj.get("hbStatus").and_then(Value::as_i64) == Some(5) {
        return Some(RedPacketOpenOutcome::Unavailable { reason: "expired" });
    }
    if obj.get("receiveStatus").and_then(Value::as_i64) == Some(2) {
        return Some(RedPacketOpenOutcome::Unavailable {
            reason: "alreadyReceived",
        });
    }
    None
}

fn decode_ret_text_json(data: &Value) -> Option<Value> {
    let raw = data.pointer("/retText/buffer").and_then(Value::as_str)?;
    if raw.is_empty() || raw.len() > 24_576 {
        return None;
    }
    let bytes = B64.decode(raw).ok()?;
    let parsed: Value = serde_json::from_slice(&bytes).ok()?;
    parsed.is_object().then_some(parsed)
}

fn classify_red_packet_response(body: &Value, send_id: &str) -> RedPacketOpenOutcome {
    let Some(data) = body.get("Data").filter(|v| v.is_object()) else {
        return RedPacketOpenOutcome::Unknown;
    };
    let code = body.get("Code").and_then(Value::as_i64).unwrap_or(-1);
    let success = body
        .get("Success")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if code != 0 || !success {
        if data.get("cgiCmdid").and_then(Value::as_i64) == Some(3) {
            if let Some(ret) = decode_ret_text_json(data) {
                if let Some(term) = classify_terminal_rp_obj(&ret) {
                    return term;
                }
                if ret
                    .get("retcode")
                    .and_then(Value::as_i64)
                    .is_some_and(|r| r != 0)
                {
                    return RedPacketOpenOutcome::Unavailable {
                        reason: "wechatRejected",
                    };
                }
            }
            if data
                .get("errorType")
                .and_then(Value::as_i64)
                .is_some_and(|e| e != 0)
            {
                return RedPacketOpenOutcome::Unavailable {
                    reason: "wechatRejected",
                };
            }
        }
        return RedPacketOpenOutcome::Unknown;
    }
    if data
        .get("retcode")
        .and_then(Value::as_i64)
        .is_some_and(|r| r != 0)
    {
        return RedPacketOpenOutcome::Unavailable {
            reason: "wechatRejected",
        };
    }
    let resp_send_id = data.get("sendId").and_then(Value::as_str).unwrap_or("");
    let send_id_ok = send_id.trim().is_empty() || resp_send_id == send_id.trim();
    if data.get("retcode").and_then(Value::as_i64) == Some(0) && send_id_ok {
        let receive_id = data.get("receiveId").and_then(Value::as_str).unwrap_or("");
        let amount = data.get("amount").and_then(Value::as_i64).unwrap_or(0);
        if !receive_id.is_empty() && receive_id.len() <= 256 && amount > 0 {
            return RedPacketOpenOutcome::Received { amount_fen: amount };
        }
        if let Some(term) = classify_terminal_rp_obj(data) {
            return term;
        }
    }
    RedPacketOpenOutcome::Unknown
}

fn solitaire_title_from_xml(xml: &str) -> Option<String> {
    let start = xml.find("<title>")? + 7;
    let end = xml[start..].find("</title>")? + start;
    let raw = xml[start..end].trim();
    let stripped = raw
        .strip_prefix("<![CDATA[")
        .and_then(|s| s.strip_suffix("]]>"))
        .unwrap_or(raw);
    let decoded = decode_xml_entities(stripped).trim().to_string();
    (!decoded.is_empty()).then_some(decoded)
}

fn decode_xml_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';')
            && semi <= 12
        {
            let entity = &after[..semi];
            let replacement = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => entity[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = replacement {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

pub fn is_allowed_avatar_url(raw: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
    {
        return false;
    }
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    host == "wx.qlogo.cn"
        || host == "thirdwx.qlogo.cn"
        || host.ends_with(".qlogo.cn")
        || host == "qlogo.cn"
        || host.ends_with(".qpic.cn")
        || host == "qpic.cn"
}

fn is_disallowed_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_unspecified()
                || o[0] == 0
                || (o[0] == 100 && (64..=127).contains(&o[1]))
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_disallowed_ip(std::net::IpAddr::V4(mapped));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

async fn validate_remote_host_ips(host: &str, port: u16) -> Result<()> {
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host_unbracketed.parse::<std::net::IpAddr>() {
        if is_disallowed_ip(ip) {
            bail!("private IP rejected in media URL");
        }
        return Ok(());
    }
    let addrs = tokio::net::lookup_host((host_unbracketed, port))
        .await
        .with_context(|| format!("DNS lookup failed for {host_unbracketed}"))?;
    let mut saw_any = false;
    for addr in addrs {
        saw_any = true;
        if is_disallowed_ip(addr.ip()) {
            bail!("private/internal DNS IP rejected for {host_unbracketed}");
        }
    }
    if !saw_any {
        bail!("DNS lookup returned no addresses for {host_unbracketed}");
    }
    Ok(())
}

async fn validate_tp_url(raw: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(raw.trim()).context("invalid tp_url")?;
    if parsed.scheme() != "https" {
        bail!("tp_url must use https");
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.fragment().is_some()
    {
        bail!("tp_url contains disallowed authority/port/fragment");
    }
    let host = parsed
        .host_str()
        .map(str::to_ascii_lowercase)
        .context("tp_url missing host")?;
    if host != "wwfile.work.weixin.qq.com" {
        bail!("tp_url host not allowed: {host}");
    }
    validate_remote_host_ips(&host, 443).await?;
    Ok(parsed)
}

fn validate_remote_media_url(raw: &str) -> Result<()> {
    let parsed = reqwest::Url::parse(raw.trim()).context("invalid media URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("unsupported media URL scheme");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("credentials not allowed in media URL");
    }
    if let Some(port) = parsed.port()
        && !matches!(port, 80 | 443)
    {
        bail!("disallowed port in media URL");
    }
    let host = parsed
        .host_str()
        .map(str::to_ascii_lowercase)
        .context("missing media URL host")?;
    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
    {
        bail!("private media URL host rejected");
    }
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host_unbracketed.parse::<std::net::IpAddr>()
        && is_disallowed_ip(ip)
    {
        bail!("private IP rejected in media URL");
    }
    Ok(())
}

fn extract_base64_payload(resp: &ApiResponse<Value>, pointers: &[&str]) -> Result<Vec<u8>> {
    if resp.code != 0 || !resp.success {
        bail!("media download failed ({}): {}", resp.code, resp.message);
    }
    let data = resp.data.as_ref().context("media download missing Data")?;
    for ptr in pointers {
        let slash = format!("/{ptr}");
        if let Some(s) = data.pointer(&slash).and_then(Value::as_str)
            && !s.is_empty()
        {
            let clean = s.split(',').next_back().unwrap_or(s);
            return Ok(B64.decode(clean)?);
        }
    }
    if let Some(s) = data.as_str()
        && !s.is_empty()
    {
        let clean = s.split(',').next_back().unwrap_or(s);
        return Ok(B64.decode(clean)?);
    }
    bail!("media download response contained no recognizable base64 payload")
}

/// Extracts and percent-decodes the real WeChat login QR link from `wx2tg-server`'s `QrUrl`
/// (which wraps the link as `?url=...` or `?data=...`).
pub fn extract_qr_link(qr_url: &str) -> Option<String> {
    let query = qr_url.split_once('?')?.1;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && (k == "url" || k == "data")
            && !v.is_empty()
        {
            return Some(percent_decode_str(v));
        }
    }
    if qr_url.starts_with("http://weixin.qq.com/") || qr_url.starts_with("https://weixin.qq.com/") {
        return Some(qr_url.to_string());
    }
    None
}

fn percent_decode_str(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((h << 4) | l);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn json_string_field(obj: &Value, key: &str) -> Option<String> {
    let val = obj.get(key)?;
    let raw = val
        .as_str()
        .or_else(|| val.get("string").and_then(Value::as_str))
        .or_else(|| val.get("String").and_then(Value::as_str))?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn verify_send_receipt(
    op: &str,
    resp: ApiResponse<Value>,
    expected_to: &str,
) -> Result<SendReceipt> {
    if resp.code != 0 || !resp.success {
        bail!("{op} failed ({}): {}", resp.code, resp.message);
    }
    if let Some(ref data) = resp.data {
        let base_ret = data
            .pointer("/BaseResponse/Ret")
            .or_else(|| data.pointer("/BaseResponse/ret"))
            .or_else(|| data.pointer("/baseResponse/ret"))
            .and_then(Value::as_i64);
        if let Some(ret) = base_ret
            && ret != 0
        {
            bail!("{op} rejected by BaseResponse.Ret={ret}");
        }
        let first_row = data
            .get("List")
            .or_else(|| data.get("list"))
            .or_else(|| data.get("EmojiItem"))
            .or_else(|| data.get("emojiItem"))
            .and_then(Value::as_array)
            .and_then(|a| a.first());
        if let Some(row) = first_row {
            let row_ret = row
                .get("Ret")
                .or_else(|| row.get("ret"))
                .and_then(Value::as_i64);
            if let Some(ret) = row_ret
                && ret != 0
            {
                bail!("{op} rejected by item Ret={ret}");
            }
            if let Some(to) = json_string_field(row, "ToUserName")
                .or_else(|| json_string_field(row, "toUserName"))
                .or_else(|| json_string_field(row, "ToUsetName"))
                && !expected_to.is_empty()
                && to != expected_to
            {
                bail!("{op} receipt ToUserName mismatch ({to} != {expected_to})");
            }
        } else if let Some(to) = json_string_field(data, "ToUserName")
            .or_else(|| json_string_field(data, "toUserName"))
            .or_else(|| json_string_field(data, "ToUsetName"))
            && !expected_to.is_empty()
            && to != expected_to
        {
            bail!("{op} receipt ToUserName mismatch ({to} != {expected_to})");
        }
    }
    Ok(parse_receipt(resp.data))
}

fn parse_receipt(data: Option<Value>) -> SendReceipt {
    let Some(data) = data else {
        return SendReceipt::default();
    };
    let entry = data
        .get("List")
        .or_else(|| data.get("list"))
        .or_else(|| data.get("EmojiItem"))
        .or_else(|| data.get("emojiItem"))
        .unwrap_or(&data);
    let row = entry.as_array().and_then(|v| v.first()).unwrap_or(entry);
    match serde_json::from_value(row.clone()) {
        Ok(receipt) => receipt,
        Err(err) => {
            tracing::warn!(%err, "failed to deserialize WeChat send receipt");
            SendReceipt::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_qr_link_decodes_wrapped_weixin_url() {
        let wrapped = "https://api.qrserver.com/v1/create-qr-code/?size=200x200&data=https%3A%2F%2Fweixin.qq.com%2Fx%2Fabc123";
        assert_eq!(
            extract_qr_link(wrapped).as_deref(),
            Some("https://weixin.qq.com/x/abc123")
        );
    }

    #[test]
    fn classifies_v6_auto_hong_bao_received_and_precheck_empty() {
        let ok_body = json!({
            "Code": 0,
            "Success": true,
            "Data": {
                "retcode": 0,
                "sendId": "sid123",
                "receiveId": "rid456",
                "amount": 188
            }
        });
        assert_eq!(
            classify_red_packet_response(&ok_body, "sid123"),
            RedPacketOpenOutcome::Received { amount_fen: 188 }
        );

        let precheck_b64 = B64.encode(br#"{"hbStatus":4,"retcode":0}"#);
        let empty_body = json!({
            "Code": -1,
            "Success": false,
            "Data": {
                "cgiCmdid": 3,
                "retText": { "buffer": precheck_b64 }
            }
        });
        assert_eq!(
            classify_red_packet_response(&empty_body, "sid123"),
            RedPacketOpenOutcome::Unavailable { reason: "empty" }
        );
    }

    #[test]
    fn extracts_solitaire_title_from_xml() {
        let xml = "<appmsg><title><![CDATA[#接龙\n今日用餐\n\n1. 张三]]></title></appmsg>";
        assert_eq!(
            solitaire_title_from_xml(xml).as_deref(),
            Some("#接龙\n今日用餐\n\n1. 张三")
        );
    }

    #[test]
    fn parse_receipt_handles_emoji_img_and_voice_payloads() {
        let emoji = json!({
            "emojiItemCount": 1,
            "emojiItem": [{
                "ret": 0,
                "msgId": 1001,
                "newMsgId": 888999000111222u64
            }]
        });
        let r_emoji = parse_receipt(Some(emoji));
        assert_eq!(r_emoji.msg_id, 1001);
        assert_eq!(r_emoji.new_msg_id, "888999000111222");

        let img = json!({
            "Msgid": 2002,
            "Newmsgid": 777666555444333u64,
            "CreateTime": 1797055508
        });
        let r_img = parse_receipt(Some(img));
        assert_eq!(r_img.msg_id, 2002);
        assert_eq!(r_img.new_msg_id, "777666555444333");

        let voice = json!({
            "MsgId": 3003,
            "ClientMsgId": "1759149513",
            "CreateTime": 1797055577,
            "NewMsgId": 666555444333222u64
        });
        let r_voice = parse_receipt(Some(voice));
        assert_eq!(r_voice.msg_id, 3003);
        assert_eq!(r_voice.client_msg_id, Some(1759149513));
        assert_eq!(r_voice.new_msg_id, "666555444333222");
    }

    #[tokio::test]
    async fn send_file_path_with_progress_reports_real_stream_position() {
        use axum::{Json, Router, routing::post};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU64, Ordering};

        let seen_during_upload = Arc::new(AtomicU64::new(0));
        let counter = Arc::new(AtomicU64::new(0));
        let counter_srv = Arc::clone(&counter);
        let seen_srv = Arc::clone(&seen_during_upload);

        let app = Router::new()
            .route(
                "/Tools/UploadFileBinary",
                post(move |body: axum::body::Bytes| {
                    let counter_srv = Arc::clone(&counter_srv);
                    let seen_srv = Arc::clone(&seen_srv);
                    async move {
                        let _ = body.len();
                        tokio::time::sleep(Duration::from_millis(350)).await;
                        seen_srv.store(counter_srv.load(Ordering::Relaxed), Ordering::Relaxed);
                        Json(json!({
                            "Code": 0,
                            "Success": true,
                            "Message": "ok",
                            "Data": { "mediaId": "m_123", "totalLen": 262144 }
                        }))
                    }
                }),
            )
            .route(
                "/Msg/SendApp",
                post(|| async {
                    Json(json!({
                        "Code": 0,
                        "Success": true,
                        "Message": "ok",
                        "Data": {
                            "BaseResponse": { "ret": 0 },
                            "msgId": 99,
                            "newMsgId": 123456789u64,
                            "toUserName": { "string": "peer_1" }
                        }
                    }))
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = std::env::temp_dir().join(format!("wx-pad-prog-{}.bin", std::process::id()));
        let payload = vec![0xABu8; 262_144];
        tokio::fs::write(&tmp, &payload).await.unwrap();

        let client = WechatPadClient::new(format!("http://{addr}"), None).unwrap();
        let receipt = client
            .send_file_path_with_progress(
                "self_1",
                "peer_1",
                "demo.bin",
                &tmp,
                Some(Arc::clone(&counter)),
            )
            .await
            .unwrap();
        let _ = tokio::fs::remove_file(&tmp).await;
        srv.abort();

        assert_eq!(receipt.new_msg_id, "123456789");
        assert_eq!(seen_during_upload.load(Ordering::Relaxed), payload.len() as u64);
        assert_eq!(counter.load(Ordering::Relaxed), payload.len() as u64);
    }
}

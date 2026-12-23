use crate::html::escape_html;
use quick_xml::Reader;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::f64::consts::PI;

// =============================================================================
// 1. Mini-Program H5 URL Extractor & Card Renderer (parity with v6.1.2-dev.44)
// =============================================================================

const MINIAPP_PAGE_URL_KEYS: &[&str] = &[
    "redirect_h5",
    "h5url",
    "h5_url",
    "weburl",
    "web_url",
    "url",
    "targeturl",
    "target_url",
    "redirect_url",
    "redirect",
    "link",
    "href",
    "q",
    "src",
    "pageurl",
    "page_url",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParsedMiniProgram {
    pub app_name: String,
    pub title: String,
    pub description: String,
    pub pagepath: String,
    pub share_url_open: String,
    pub share_url_original: String,
    pub app_url: String,
    pub web_url: Option<String>,
}

pub fn parse_mini_program_xml(xml: &str) -> ParsedMiniProgram {
    let mut out = ParsedMiniProgram::default();
    walk_xml_text(xml, |path, val| match path {
        p if p.ends_with("appmsg/sourcedisplayname") => out.app_name.push_str(val),
        p if p.ends_with("appmsg/title") => out.title.push_str(val),
        p if p.ends_with("appmsg/des") => out.description.push_str(val),
        p if p.ends_with("appmsg/url") => out.app_url.push_str(val.trim()),
        p if p.ends_with("weappinfo/pagepath") => out.pagepath.push_str(val),
        p if p.ends_with("webviewshared/shareurlopen") => out.share_url_open.push_str(val.trim()),
        p if p.ends_with("webviewshared/shareurloriginal") => {
            out.share_url_original.push_str(val.trim())
        }
        _ => {}
    });
    out.app_name = out.app_name.trim().to_string();
    out.title = out.title.trim().to_string();
    out.description = out.description.trim().to_string();
    out.web_url = extract_mini_program_web_url(
        &out.pagepath,
        &out.share_url_open,
        &out.share_url_original,
        &out.app_url,
    );
    out
}

/// Extracts a directly openable public H5 URL embedded inside a WeChat mini-program
/// payload (e.g. Luckin Coffee `redirect_h5`, Tencent Docs `url`, Caoliao QR `q`,
/// or `<webviewshared>` / non-placeholder `<appmsg><url>`).
pub fn extract_mini_program_web_url(
    pagepath_raw: &str,
    share_url_open: &str,
    share_url_original: &str,
    app_url: &str,
) -> Option<String> {
    let pagepath = pagepath_raw.replace("&amp;", "&");
    let pagepath = pagepath.trim();
    if !pagepath.is_empty() {
        let mut query_sources: Vec<&str> = Vec::new();
        if let Some(q_idx) = pagepath.find('?') {
            query_sources.push(&pagepath[q_idx + 1..]);
        }
        if let Some(h_idx) = pagepath.find('#') {
            let hash_part = &pagepath[h_idx + 1..];
            if let Some(hq_idx) = hash_part.find('?') {
                query_sources.push(&hash_part[hq_idx + 1..]);
            }
        }
        let mut candidates: HashMap<String, String> = HashMap::new();
        let mut fallbacks: Vec<String> = Vec::new();
        for qs in query_sources {
            for (k, v) in parse_query_pairs(qs) {
                let lower = k.to_ascii_lowercase();
                if is_image_param_name(&lower) {
                    continue;
                }
                if let Some(norm) = normalize_mini_program_web_url(&v) {
                    candidates.entry(lower).or_insert_with(|| norm.clone());
                    fallbacks.push(norm);
                }
            }
        }
        for preferred in MINIAPP_PAGE_URL_KEYS {
            if let Some(hit) = candidates.get(*preferred) {
                return Some(hit.clone());
            }
        }
        if let Some(first) = fallbacks.into_iter().next() {
            return Some(first);
        }
    }

    for field in [share_url_open, share_url_original, app_url] {
        if let Some(norm) = normalize_mini_program_web_url(field) {
            return Some(norm);
        }
    }
    None
}

pub fn render_mini_program_html(mp: &ParsedMiniProgram) -> String {
    let escaped_url = mp.web_url.as_deref().map(escape_html);
    let mut lines: Vec<String> = Vec::new();
    if !mp.app_name.is_empty() {
        if mp.title.is_empty()
            && let Some(ref u) = escaped_url
        {
            lines.push(format!("<b><a href=\"{u}\">{}</a></b>", escape_html(&mp.app_name)));
        } else {
            lines.push(format!("<b>{}</b>", escape_html(&mp.app_name)));
        }
    }
    if !mp.title.is_empty() && mp.title != mp.app_name {
        if let Some(ref u) = escaped_url {
            lines.push(format!("<a href=\"{u}\">{}</a>", escape_html(&mp.title)));
        } else {
            lines.push(escape_html(&mp.title));
        }
    } else if !mp.title.is_empty()
        && mp.title == mp.app_name
        && let Some(ref u) = escaped_url
        && !lines.is_empty()
    {
        lines[0] = format!("<b><a href=\"{u}\">{}</a></b>", escape_html(&mp.app_name));
    }
    if !mp.description.is_empty() && mp.description != mp.title && mp.description != mp.app_name {
        lines.push(format!("<i>{}</i>", escape_html(&mp.description)));
    }
    if lines.is_empty() {
        crate::i18n_text(crate::is_default_language_en(), "[小程序]", "[Mini Program]").to_string()
    } else {
        lines.join("\n")
    }
}

fn normalize_mini_program_web_url(raw: &str) -> Option<String> {
    let mut candidate = raw.trim().to_string();
    if candidate.is_empty() || candidate.len() > 4096 {
        return None;
    }
    for _ in 0..2 {
        let lower = candidate.to_ascii_lowercase();
        if lower.starts_with("http%3a") || lower.starts_with("https%3a") {
            candidate = percent_decode(&candidate);
        } else {
            break;
        }
    }
    let lower = candidate.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://"))
        || candidate.len() > 2048
        || candidate.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let after_scheme = candidate.split_once("://")?.1;
    let (authority, path_and_query) = match after_scheme.find('/') {
        Some(idx) => (&after_scheme[..idx], &after_scheme[idx..]),
        None => (after_scheme, "/"),
    };
    if authority.contains('@') {
        return None;
    }
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if host.is_empty() || !host.contains('.') || is_private_host(&host) {
        return None;
    }
    let path_only = path_and_query
        .split(['?', '#'])
        .next()
        .unwrap_or("/")
        .to_ascii_lowercase();
    if host == "mp.weixin.qq.com" && path_only.starts_with("/mp/waerrpage") {
        return None;
    }
    if has_image_extension(&path_only) {
        return None;
    }
    Some(candidate)
}

fn is_image_param_name(lower: &str) -> bool {
    let stripped = lower
        .strip_suffix("_url")
        .or_else(|| lower.strip_suffix("url"))
        .unwrap_or(lower);
    matches!(
        stripped,
        "shareimg"
            | "share_img"
            | "img"
            | "image"
            | "pic"
            | "icon"
            | "avatar"
            | "cover"
            | "thumb"
            | "logo"
            | "poster"
            | "bg"
    )
}

fn has_image_extension(path_lower: &str) -> bool {
    let trimmed = path_lower.strip_suffix("_.webp").unwrap_or(path_lower);
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".svg", ".ico"]
        .iter()
        .any(|ext| trimmed.ends_with(ext))
}

fn is_private_host(host: &str) -> bool {
    if host == "localhost" || host == "0.0.0.0" || host.starts_with("127.") || host.starts_with("10.")
        || host.starts_with("192.168.")
        || host.starts_with("[::1]")
        || host.starts_with("fe80:")
        || host.starts_with("fc")
        || host.starts_with("fd")
    {
        return true;
    }
    if let Some(rest) = host.strip_prefix("172.")
        && let Some(second) = rest.split('.').next().and_then(|s| s.parse::<u8>().ok())
        && (16..=31).contains(&second)
    {
        return true;
    }
    false
}

fn parse_query_pairs(qs: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for pair in qs.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        out.push((
            percent_decode(&k.replace('+', " ")),
            percent_decode(&v.replace('+', " ")),
        ));
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((h << 4) | l);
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

// =============================================================================
// 2. Location XML & GCJ-02 <-> WGS-84 Conversion (parity with v6.1.2-dev.18)
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedLocation {
    pub latitude: f64,
    pub longitude: f64,
    pub wgs84_lat: f64,
    pub wgs84_lon: f64,
    pub poi_name: String,
    pub label: String,
    pub scale: u32,
}

pub fn parse_location_xml(xml: &str) -> Option<ParsedLocation> {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut lat = None;
    let mut lon = None;
    let mut poi_name = String::new();
    let mut label = String::new();
    let mut scale = 15u32;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                if name == "location" {
                    for attr in e.attributes().flatten() {
                        let k = String::from_utf8_lossy(attr.key.as_ref()).to_ascii_lowercase();
                        let v = attr.unescape_value().unwrap_or_default();
                        match k.as_str() {
                            "x" => lat = v.trim().parse::<f64>().ok(),
                            "y" => lon = v.trim().parse::<f64>().ok(),
                            "poiname" => poi_name = v.trim().to_string(),
                            "label" => label = v.trim().to_string(),
                            "scale" => scale = v.trim().parse().unwrap_or(15),
                            _ => {}
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    let (lat, lon) = (lat?, lon?);
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    let (wgs84_lat, wgs84_lon) = gcj02_to_wgs84(lat, lon);
    if poi_name == "[位置]" || poi_name == "[Location]" {
        poi_name.clear();
    }
    Some(ParsedLocation {
        latitude: lat,
        longitude: lon,
        wgs84_lat,
        wgs84_lon,
        poi_name,
        label,
        scale,
    })
}

pub fn gcj02_to_wgs84(lat: f64, lon: f64) -> (f64, f64) {
    if !(72.004..=137.8347).contains(&lon) || !(0.8293..=55.8271).contains(&lat) {
        return (lat, lon);
    }
    let (dlat, dlon) = gcj_delta(lat, lon);
    (lat - dlat, lon - dlon)
}

pub fn wgs84_to_gcj02(lat: f64, lon: f64) -> (f64, f64) {
    if !(72.004..=137.8347).contains(&lon) || !(0.8293..=55.8271).contains(&lat) {
        return (lat, lon);
    }
    let (dlat, dlon) = gcj_delta(lat, lon);
    (lat + dlat, lon + dlon)
}

fn gcj_delta(lat: f64, lon: f64) -> (f64, f64) {
    const A: f64 = 6378245.0;
    const EE: f64 = 0.006_693_421_622_965_943;
    let x = lon - 105.0;
    let y = lat - 35.0;
    let mut dlat = -100.0 + 2.0 * x + 3.0 * y + 0.2 * y * y + 0.1 * x * y + 0.2 * x.abs().sqrt();
    dlat += (20.0 * (6.0 * x * PI).sin() + 20.0 * (2.0 * x * PI).sin()) * 2.0 / 3.0;
    dlat += (20.0 * (y * PI).sin() + 40.0 * (y / 3.0 * PI).sin()) * 2.0 / 3.0;
    dlat += (160.0 * (y / 12.0 * PI).sin() + 320.0 * (y * PI / 30.0).sin()) * 2.0 / 3.0;

    let mut dlon = 300.0 + x + 2.0 * y + 0.1 * x * x + 0.1 * x * y + 0.1 * x.abs().sqrt();
    dlon += (20.0 * (6.0 * x * PI).sin() + 20.0 * (2.0 * x * PI).sin()) * 2.0 / 3.0;
    dlon += (20.0 * (x * PI).sin() + 40.0 * (x / 3.0 * PI).sin()) * 2.0 / 3.0;
    dlon += (150.0 * (x / 12.0 * PI).sin() + 300.0 * (x / 30.0 * PI).sin()) * 2.0 / 3.0;

    let rad_lat = lat / 180.0 * PI;
    let mut magic = rad_lat.sin();
    magic = 1.0 - EE * magic * magic;
    let sqrt_magic = magic.sqrt();
    dlat = (dlat * 180.0) / ((A * (1.0 - EE)) / (magic * sqrt_magic) * PI);
    dlon = (dlon * 180.0) / (A / sqrt_magic * rad_lat.cos() * PI);
    (dlat, dlon)
}

// =============================================================================
// 3. Red Packet, Transfer, Channels, Official Account Articles, Stickers, etc.
// =============================================================================

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParsedRedPacket {
    pub send_id: String,
    pub native_url: String,
    pub wishing: String,
    pub title: String,
    pub scene_id: String,
    pub cover_url: Option<String>,
    pub pay_sub_type: i32,
    #[serde(default)]
    pub ver: String,
    #[serde(default)]
    pub send_username: String,
    #[serde(default)]
    pub has_pay_msg_id: bool,
}

impl ParsedRedPacket {
    /// Matches `v6:src/util/WechatRedPacket.ts:92`: WeCom red packets have `sceneId == "1005"`
    /// OR `(ver == "2" && send_username.is_empty())`.
    pub fn is_wecom(&self) -> bool {
        self.scene_id == "1005" || (self.ver == "2" && self.send_username.trim().is_empty())
    }

    /// Strict nativeurl/paymsgid/sendid cross-check matching `v6:WechatRedPacket.ts:80-93`.
    pub fn is_claimable(&self) -> bool {
        if self.is_wecom() || !self.has_pay_msg_id {
            return false;
        }
        let sid = self.send_id.trim();
        let valid_sid = (6..=128).contains(&sid.len())
            && sid
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !valid_sid {
            return false;
        }
        let lower_native = self.native_url.trim().to_ascii_lowercase();
        let Some(rest) =
            lower_native.strip_prefix("wxpay://c2cbizmessagehandler/hongbao/receivehongbao")
        else {
            return false;
        };
        if !rest.starts_with('?') {
            return false;
        }
        let cleaned = self.native_url.trim().replace("&amp;", "&");
        let query = cleaned
            .split_once('?')
            .map(|(_, q)| q.split('#').next().unwrap_or(""))
            .unwrap_or("");
        let send_ids: Vec<String> = query
            .split('&')
            .filter_map(|pair| {
                let (k, v) = pair.split_once('=')?;
                k.eq_ignore_ascii_case("sendid")
                    .then(|| percent_decode(&v.replace('+', " ")).trim().to_string())
            })
            .collect();
        send_ids.len() == 1 && send_ids[0] == sid
    }
}

/// Parses `<sysmsg type="paymsg"><PayMsgType>14</PayMsgType>` (self-sent / WeCom red packet),
/// URL-decoding `<appmsgcontent>` and returning `(optional_target_tousername, decoded_xml)`.
/// Matches `v6:src/util/WechatRedPacket.ts:15-44`.
pub fn parse_paymsg_red_packet(xml: &str) -> Option<(Option<String>, String)> {
    parse_paymsg_red_packet_full(xml).map(|(target, _svrid, decoded)| (target, decoded))
}

/// Extracts `(to_username, msg_svrid, decoded_appmsg_xml)` from `<sysmsg type="paymsg"><PayMsgType>14</PayMsgType>`.
pub fn parse_paymsg_red_packet_full(xml: &str) -> Option<(Option<String>, Option<String>, String)> {
    parse_paymsg_red_packet_detail(xml).map(|(_from, to, svrid, decoded)| (to, svrid, decoded))
}

/// `(from_username, to_username, msg_svrid, decoded_appmsg_xml)` extracted from PayMsgType=14.
pub type PayMsgRedPacketDetail = (Option<String>, Option<String>, Option<String>, String);

/// Extracts `(from_username, to_username, msg_svrid, decoded_appmsg_xml)` from
/// `<sysmsg type="paymsg"><PayMsgType>14</PayMsgType>` matching `v6:WechatRedPacket.ts:15-44`.
pub fn parse_paymsg_red_packet_detail(xml: &str) -> Option<PayMsgRedPacketDetail> {
    if !(xml.contains("type=\"paymsg\"") || xml.contains("type='paymsg'")) {
        return None;
    }
    let mut pay_msg_type = String::new();
    let mut from_username = String::new();
    let mut to_username = String::new();
    let mut msg_svrid = String::new();
    let mut app_msg_content = String::new();
    walk_xml_text(xml, |path, val| match path {
        p if p.ends_with("paymsg/paymsgtype") => pay_msg_type.push_str(val.trim()),
        p if p.ends_with("paymsg/fromusername") => from_username.push_str(val.trim()),
        p if p.ends_with("paymsg/tousername") => to_username.push_str(val.trim()),
        p if p.ends_with("paymsg/msgsvrid") => msg_svrid.push_str(val.trim()),
        p if p.ends_with("paymsg/appmsgcontent") => app_msg_content.push_str(val),
        _ => {}
    });
    if pay_msg_type.trim() != "14" || app_msg_content.trim().is_empty() {
        return None;
    }
    // Form-urlencoded `<appmsgcontent>` encodes spaces as `+` (`v6:WechatRedPacket.ts:34`).
    let normalized = app_msg_content.trim().replace('+', " ");
    let decoded = percent_decode(&normalized);
    let from = (!from_username.trim().is_empty()).then(|| from_username.trim().to_string());
    let target = (!to_username.trim().is_empty()).then(|| to_username.trim().to_string());
    let svrid = (!msg_svrid.trim().is_empty()).then(|| msg_svrid.trim().to_string());
    Some((from, target, svrid, decoded))
}

fn extract_query_param(url: &str, key: &str) -> Option<String> {
    let cleaned = url.replace("&amp;", "&");
    let query = cleaned.split_once('?')?.1.split('#').next().unwrap_or("");
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k.eq_ignore_ascii_case(key) {
            let val = percent_decode(&v.replace('+', " "));
            return Some(val.trim().to_string());
        }
    }
    None
}

pub fn parse_red_packet_xml(xml: &str) -> Option<ParsedRedPacket> {
    // Support `<sysmsg type="paymsg"><PayMsgType>14</PayMsgType>` wrapper directly so both
    // bridge & WebUI red-packet endpoints parse self-sent red packets seamlessly.
    if let Some((_, _, _, decoded)) = parse_paymsg_red_packet_detail(xml)
        && decoded != xml
    {
        return parse_red_packet_xml(&decoded);
    }
    let mut out = ParsedRedPacket::default();
    let mut saw_wcpay = false;
    let mut receiver_title = String::new();
    let mut sender_title = String::new();
    let mut pay_msg_id = String::new();
    let mut rec_show_url = String::new();
    let mut icon_url = String::new();
    let mut thumb_url = String::new();
    walk_xml_text(xml, |path, val| match path {
        p if p.ends_with("wcpayinfo/paymsgid") => {
            saw_wcpay = true;
            pay_msg_id.push_str(val.trim());
        }
        p if p.ends_with("wcpayinfo/sendid") => {
            saw_wcpay = true;
            out.send_id.push_str(val.trim());
        }
        p if p.ends_with("wcpayinfo/nativeurl") => {
            saw_wcpay = true;
            out.native_url.push_str(val.trim());
        }
        p if p.ends_with("wcpayinfo/receivertitle") => receiver_title.push_str(val.trim()),
        p if p.ends_with("wcpayinfo/sendertitle") => sender_title.push_str(val.trim()),
        p if p.ends_with("wcpayinfo/sceneid") => out.scene_id.push_str(val.trim()),
        p if p.ends_with("wcpayinfo/paysubtype") => {
            out.pay_sub_type = val.trim().parse().unwrap_or(0)
        }
        p if p.ends_with("wcpayinfo/ver") => out.ver.push_str(val.trim()),
        p if p.ends_with("wcpayinfo/sendusername") => out.send_username.push_str(val.trim()),
        p if p.ends_with("wcpayinfo/recshowsourceurl") => rec_show_url.push_str(val.trim()),
        p if p.ends_with("wcpayinfo/iconurl") => icon_url.push_str(val.trim()),
        p if p.ends_with("appmsg/thumburl") => thumb_url.push_str(val.trim()),
        p if p.ends_with("appmsg/title") => out.title.push_str(val),
        _ => {}
    });
    for cand in [rec_show_url.trim(), icon_url.trim(), thumb_url.trim()] {
        if is_valid_red_packet_cover(cand) {
            out.cover_url = Some(cand.to_string());
            break;
        }
    }
    if !pay_msg_id.is_empty() {
        out.send_id = pay_msg_id;
        out.has_pay_msg_id = true;
    }
    // Extract `ver` and `sendusername` from `<nativeurl>` query params (`v6:WechatRedPacket.ts:85-93`).
    if !out.native_url.is_empty() {
        if out.ver.is_empty()
            && let Some(v) = extract_query_param(&out.native_url, "ver")
        {
            out.ver = v;
        }
        if out.send_username.is_empty()
            && let Some(u) = extract_query_param(&out.native_url, "sendusername")
        {
            out.send_username = u;
        }
        if out.send_id.is_empty()
            && let Some(sid) = extract_query_param(&out.native_url, "sendid")
        {
            out.send_id = sid;
        }
    }
    if !saw_wcpay && out.native_url.is_empty() && out.send_id.is_empty() {
        return None;
    }
    // Prefer `receivertitle` before `sendertitle` matching `origin/v6:src/util/WechatRedPacket.ts:64`.
    out.wishing = if !receiver_title.trim().is_empty() {
        receiver_title.trim().to_string()
    } else {
        sender_title.trim().to_string()
    };
    out.title = out.title.trim().to_string();
    Some(out)
}

/// Computes the `v6` `red_packets.key` (`sha256(JSON.stringify([account, sendId]))`), shared
/// across `v6` and `wechat2tg-rs` so red-packet claims remain deduplicated across engine switches.
pub fn v6_red_packet_key(account: &str, send_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let raw = serde_json::to_string(&[account, send_id]).unwrap_or_default();
    let digest = Sha256::digest(raw.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Validates and normalizes a WeChat red-packet custom cover URL (`v6:RedPacketCover.ts`):
/// restricts to `wx.gtimg.com` or `snssvp(pic[a-z])?.video.qq.com`, filters blurry default
/// `/hongbao/<digits>/hb.png` icons, upgrades `http://` to `https://`, and strips `#hash`.
pub fn normalize_red_packet_cover_url(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.len() > 4096 || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let rest_raw = if trimmed.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://")) {
        &trimmed[8..]
    } else if trimmed.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("http://")) {
        &trimmed[7..]
    } else {
        return None;
    };
    let without_hash = rest_raw.split('#').next().unwrap_or(rest_raw);
    let (authority_raw, path_q) = match without_hash.find('/') {
        Some(idx) => (&without_hash[..idx], &without_hash[idx..]),
        None => (without_hash, "/"),
    };
    let authority = authority_raw.to_ascii_lowercase();
    if authority.contains('@') || authority.contains(':') {
        return None;
    }
    let is_snssvp = if let Some(prefix) = authority.strip_suffix(".video.qq.com") {
        prefix == "snssvp"
            || (prefix.len() == 10
                && prefix.starts_with("snssvppic")
                && prefix.as_bytes()[9].is_ascii_lowercase())
    } else {
        false
    };
    if authority != "wx.gtimg.com" && !is_snssvp {
        return None;
    }
    let path_only = path_q.split('?').next().unwrap_or("/");
    if authority == "wx.gtimg.com"
        && let Some(rest) = path_only.to_ascii_lowercase().strip_prefix("/hongbao/")
        && let Some(digits) = rest.strip_suffix("/hb.png")
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(format!("https://{authority}{path_q}"))
}

/// Filters out non-WeChat hosts and blurry low-res default `wx.gtimg.com/hongbao/*/hb.png` icons
/// while allowing real custom covers (`wx.gtimg.com` and `snssvp(pic[a-z])?.video.qq.com`, `v6:RedPacketCover.ts`).
pub fn is_valid_red_packet_cover(url: &str) -> bool {
    normalize_red_packet_cover_url(url).is_some()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParsedTransfer {
    pub transfer_id: String,
    pub transaction_id: String,
    pub fee_desc: String,
    pub pay_memo: String,
    pub pay_sub_type: i32,
    pub invalid_time: String,
    pub payer_username: String,
    #[serde(default)]
    pub receiver_username: String,
}

impl ParsedTransfer {
    /// Strict validation matching `v6:src/util/WechatTransfer.ts:45-54` before allowing receive/receipt.
    pub fn has_valid_identifiers(&self) -> bool {
        let valid_id = |s: &str| {
            (6..=128).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        };
        let valid_person = |s: &str| {
            (1..=128).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        };
        let valid_invalid_time = self.invalid_time.len() == 10
            && self.invalid_time.bytes().all(|b| b.is_ascii_digit());
        valid_id(&self.transfer_id)
            && valid_id(&self.transaction_id)
            && valid_invalid_time
            && valid_person(&self.receiver_username)
            && (self.payer_username.is_empty()
                || (valid_person(&self.payer_username)
                    && self.payer_username != self.receiver_username))
            && self.amount_fen().is_some_and(|fen| fen > 0)
    }

    pub fn amount_fen(&self) -> Option<i64> {
        let rest = self
            .fee_desc
            .strip_prefix('¥')
            .or_else(|| self.fee_desc.strip_prefix('￥'))?;
        let (whole, frac) = match rest.split_once('.') {
            Some((w, f)) => {
                if f.is_empty() || f.len() > 2 || !f.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                (w, f)
            }
            None => (rest, ""),
        };
        if whole.is_empty() || whole.len() > 9 || !whole.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let whole_num: i64 = whole.parse().ok()?;
        let frac_num: i64 = match frac.len() {
            0 => 0,
            1 => frac.parse::<i64>().ok()? * 10,
            2 => frac.parse::<i64>().ok()?,
            _ => return None,
        };
        whole_num.checked_mul(100)?.checked_add(frac_num)
    }

    pub fn is_claimable(&self) -> bool {
        self.pay_sub_type == 1 && self.has_valid_identifiers()
    }

    pub fn is_received_receipt(&self) -> bool {
        self.pay_sub_type == 3 && self.has_valid_identifiers()
    }

    pub fn is_expired(&self, now_unix: i64) -> bool {
        if self.invalid_time.len() != 10
            || !self.invalid_time.bytes().all(|b| b.is_ascii_digit())
        {
            return true;
        }
        self.invalid_time
            .parse::<i64>()
            .map(|t| t <= now_unix)
            .unwrap_or(true)
    }
}

pub fn parse_transfer_xml(xml: &str) -> Option<ParsedTransfer> {
    let mut out = ParsedTransfer::default();
    walk_xml_text(xml, |path, val| match path {
        p if p.ends_with("wcpayinfo/transferid") => out.transfer_id.push_str(val.trim()),
        p if p.ends_with("wcpayinfo/transcationid") || p.ends_with("wcpayinfo/transactionid") => {
            out.transaction_id.push_str(val.trim())
        }
        p if p.ends_with("wcpayinfo/feedesc") => out.fee_desc.push_str(val.trim()),
        p if p.ends_with("wcpayinfo/pay_memo") => out.pay_memo.push_str(val),
        p if p.ends_with("wcpayinfo/paysubtype") => {
            out.pay_sub_type = val.trim().parse().unwrap_or(0)
        }
        p if p.ends_with("wcpayinfo/invalidtime") => out.invalid_time.push_str(val.trim()),
        p if p.ends_with("wcpayinfo/payer_username") => out.payer_username.push_str(val.trim()),
        p if p.ends_with("wcpayinfo/receiver_username") => {
            out.receiver_username.push_str(val.trim())
        }
        _ => {}
    });
    if out.transfer_id.is_empty() && out.fee_desc.is_empty() {
        return None;
    }
    out.pay_memo = out.pay_memo.trim().to_string();
    Some(out)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParsedChannels {
    pub nickname: String,
    pub description: String,
    pub cover_url: String,
    pub object_id: String,
    pub object_nonce_id: String,
    #[serde(default)]
    pub duration_sec: u32,
    #[serde(default)]
    pub is_live: bool,
}

pub fn parse_channels_xml(xml: &str) -> Option<ParsedChannels> {
    let mut out = ParsedChannels::default();
    let mut saw_feed = false;
    let mut saw_live = false;
    walk_xml_text(xml, |path, val| match path {
        p if p.ends_with("finderfeed/nickname") => {
            saw_feed = true;
            out.nickname.push_str(val);
        }
        p if p.ends_with("finderlive/nickname") => {
            saw_live = true;
            out.nickname.push_str(val);
        }
        p if p.ends_with("finderfeed/desc") => {
            saw_feed = true;
            out.description.push_str(val);
        }
        p if p.ends_with("finderlive/desc") => {
            saw_live = true;
            out.description.push_str(val);
        }
        p if p.ends_with("finderfeed/objectid") => {
            saw_feed = true;
            if out.object_id.is_empty() {
                out.object_id.push_str(val.trim());
            }
        }
        p if p.ends_with("finderlive/finderobjectid")
            || p.ends_with("finderlive/objectid")
            || p.ends_with("finderlive/liveid") =>
        {
            saw_live = true;
            if out.object_id.is_empty() {
                out.object_id.push_str(val.trim());
            }
        }
        p if p.ends_with("finderfeed/objectnonceid")
            || p.ends_with("finderlive/finderobjectnonceid")
            || p.ends_with("finderlive/objectnonceid") =>
        {
            out.object_nonce_id.push_str(val.trim());
        }
        p if (p.ends_with("media/videoplayduration") || p.ends_with("media/videoplaylen"))
            && out.duration_sec == 0 =>
        {
            if let Ok(secs) = val.trim().parse::<f64>()
                && secs.is_finite()
                && secs > 0.0
            {
                out.duration_sec = secs.round() as u32;
            }
        }
        p if (p.ends_with("media/coverurl")
            || p.ends_with("media/thumburl")
            || p.ends_with("finderlive/coverurl")
            || p.ends_with("finderlive/mediacoverurl")
            || p.ends_with("finderlive/headurl"))
            && out.cover_url.is_empty() =>
        {
            out.cover_url.push_str(val.trim());
        }
        _ => {}
    });
    if !saw_feed && !saw_live {
        return None;
    }
    out.is_live = !saw_feed && saw_live;
    out.nickname = out.nickname.trim().to_string();
    out.description = out.description.trim().to_string();
    Some(out)
}

/// Formats a WeChat Channels duration badge (`m:ss` or `h:mm:ss`), matching `v6:formatDurationBadge`.
pub fn format_channels_duration(seconds: u32) -> String {
    if seconds == 0 {
        return String::new();
    }
    let h = seconds / 3600;
    let m = (seconds % 3600) / 60;
    let s = seconds % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Decrypts the first up-to-131,072 bytes (64 * 2048) of an obfuscated WeChat Channels MP4
/// using WeChat Pad's ISAAC-64 keystream (`v6:WechatChannels.ts` parity).
pub fn decode_channels_prefix(bytes: &mut [u8], key: u64) {
    if key == 0 {
        return;
    }
    fn mix(state: &mut [u64; 8]) {
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        a = a.wrapping_sub(e);
        f ^= h >> 9;
        h = h.wrapping_add(a);
        b = b.wrapping_sub(f);
        g ^= a << 9;
        a = a.wrapping_add(b);
        c = c.wrapping_sub(g);
        h ^= b >> 23;
        b = b.wrapping_add(c);
        d = d.wrapping_sub(h);
        a ^= c << 15;
        c = c.wrapping_add(d);
        e = e.wrapping_sub(a);
        b ^= d >> 14;
        d = d.wrapping_add(e);
        f = f.wrapping_sub(b);
        c ^= e << 20;
        e = e.wrapping_add(f);
        g = g.wrapping_sub(c);
        d ^= f >> 17;
        f = f.wrapping_add(g);
        h = h.wrapping_sub(d);
        e ^= g << 14;
        g = g.wrapping_add(h);
        *state = [a, b, c, d, e, f, g, h];
    }
    let mut m = [0u64; 256];
    m[0] = key;
    let mut state = [0x9e3779b97f4a7c13u64; 8];
    for _ in 0..4 {
        mix(&mut state);
    }
    for _ in 0..2 {
        for row in m.as_chunks_mut::<8>().0 {
            for (s, value) in state.iter_mut().zip(row.iter()) {
                *s = s.wrapping_add(*value);
            }
            mix(&mut state);
            row.copy_from_slice(&state);
        }
    }
    let (mut a, mut b) = (0u64, 0u64);
    for (index, block) in bytes.chunks_mut(2048).take(64).enumerate() {
        b = b.wrapping_add(index as u64 + 1);
        let mut result = [0u64; 256];
        for i in 0..256 {
            a = match i % 4 {
                0 => !(a ^ (a << 21)),
                1 => a ^ (a >> 5),
                2 => a ^ (a << 12),
                _ => a ^ (a >> 33),
            };
            a = a.wrapping_add(m[(i + 128) & 255]);
            let x = m[i];
            let y = m[((x >> 3) & 255) as usize].wrapping_add(a).wrapping_add(b);
            m[i] = y;
            b = m[((y >> 11) & 255) as usize].wrapping_add(x);
            result[i] = b;
        }
        for (slice, word) in block.chunks_mut(8).zip(result.iter().rev()) {
            for (byte, mask) in slice.iter_mut().zip(word.to_be_bytes()) {
                *byte ^= mask;
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct SelectedChannelsTarget {
    pub url: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration: Option<u32>,
}

fn channels_json_num_f64(v: &serde_json::Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_u64().map(|n| n as f64))
        .or_else(|| v.as_i64().map(|n| n as f64))
        .unwrap_or(0.0)
}

fn estimate_channels_spec_bytes(spec: &serde_json::Value, duration_sec: f64) -> u64 {
    let file_size = spec.get("fileSize").and_then(|v| v.as_u64()).unwrap_or(0);
    if file_size > 0 {
        return file_size;
    }
    let dur_ms = spec.get("durationMs").map(channels_json_num_f64).unwrap_or(0.0);
    let dur = if dur_ms > 0.0 {
        dur_ms / 1000.0
    } else {
        duration_sec
    };
    let v_br = spec.get("videoBitrate").map(channels_json_num_f64).unwrap_or(0.0);
    let br = spec.get("bitRate").map(channels_json_num_f64).unwrap_or(0.0);
    let kbps = if v_br > 0.0 {
        v_br
    } else if br > 0.0 {
        br * 8.0
    } else {
        0.0
    };
    if dur <= 0.0 || kbps <= 0.0 {
        return 0;
    }
    ((kbps * 1000.0 / 8.0) * dur * 1.15).ceil() as u64
}

fn percent_encode_query_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Port of `v6:WechatChannels.ts:selectChannelsDownloadTarget` (H.264 priority, resolution + bitrate
/// scoring, bitrate/duration byte estimation, and spec dimension/duration fallback).
pub fn select_channels_download_target(
    media: &serde_json::Value,
    max_bytes: u64,
) -> Option<SelectedChannelsTarget> {
    let mut base = media["url"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    if let Some(tok) = media["urlToken"]
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty() && !base.contains(*v))
    {
        let clean = tok.trim_start_matches(['?', '&']);
        if !clean.is_empty() {
            base.push(if base.contains('?') { '&' } else { '?' });
            base.push_str(clean);
        }
    }
    let media_dur = channels_json_num_f64(&media["videoPlayLen"]).round().max(0.0);
    let media_w = channels_json_num_f64(&media["width"]).round().max(0.0) as u32;
    let media_h = channels_json_num_f64(&media["height"]).round().max(0.0) as u32;

    let specs = media
        .get("specs")
        .or_else(|| media.get("spec"))
        .and_then(|v| v.as_array());
    if let Some(arr) = specs {
        let score_spec = |s: &serde_json::Value| -> i128 {
            let w = channels_json_num_f64(&s["width"]).round().max(0.0) as i128;
            let h = channels_json_num_f64(&s["height"]).round().max(0.0) as i128;
            let v_br = channels_json_num_f64(&s["videoBitrate"]).round().max(0.0) as i128;
            let br = channels_json_num_f64(&s["bitRate"]).round().max(0.0) as i128;
            let rate = if v_br > 0 { v_br } else { br };
            let order_bonus = -s.get("levelOrder").and_then(|v| v.as_i64()).unwrap_or(0) as i128;
            w * h * 1000 + rate * 10 + order_bonus
        };
        let mut h264: Vec<&serde_json::Value> = Vec::new();
        let mut h265: Vec<&serde_json::Value> = Vec::new();
        for s in arr {
            if s.get("fileFormat")
                .and_then(|v| v.as_str())
                .is_none_or(|f| f.trim().is_empty())
            {
                continue;
            }
            let coding = s
                .get("codingFormat")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let flag = s
                .get("fileFormat")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if coding == "h264" || (coding.is_empty() && flag.contains("h264")) {
                h264.push(s);
            } else {
                h265.push(s);
            }
        }
        h264.sort_by_key(|s| std::cmp::Reverse(score_spec(s)));
        h265.sort_by_key(|s| std::cmp::Reverse(score_spec(s)));
        fn pick_from<'a>(
            list: &[&'a serde_json::Value],
            media_dur: f64,
            max_bytes: u64,
        ) -> Option<&'a serde_json::Value> {
            if list.is_empty() {
                return None;
            }
            const PREFERRED_BOT_API_MAX: u64 = 48 * 1024 * 1024;
            let preferred_cap = max_bytes.min(PREFERRED_BOT_API_MAX);
            list.iter()
                .copied()
                .find(|s| {
                    let est = estimate_channels_spec_bytes(s, media_dur);
                    est == 0 || est <= preferred_cap
                })
                .or_else(|| {
                    list.iter().copied().find(|s| {
                        let est = estimate_channels_spec_bytes(s, media_dur);
                        est == 0 || est <= max_bytes
                    })
                })
                .or_else(|| list.last().copied())
        }
        if let Some(chosen) =
            pick_from(&h264, media_dur, max_bytes).or_else(|| pick_from(&h265, media_dur, max_bytes))
        {
            let flag = chosen["fileFormat"].as_str().unwrap_or("").trim();
            let url = if !flag.is_empty() && !base.contains("X-snsvideoflag=") {
                let sep = if base.contains('?') { '&' } else { '?' };
                format!("{base}{sep}X-snsvideoflag={}", percent_encode_query_value(flag))
            } else {
                base
            };
            let w = channels_json_num_f64(&chosen["width"]).round().max(0.0) as u32;
            let h = channels_json_num_f64(&chosen["height"]).round().max(0.0) as u32;
            let dur_ms = channels_json_num_f64(&chosen["durationMs"]);
            let dur = if dur_ms > 0.0 {
                (dur_ms / 1000.0).round() as u32
            } else {
                media_dur as u32
            };
            return Some(SelectedChannelsTarget {
                url,
                width: (w > 0).then_some(w).or((media_w > 0).then_some(media_w)),
                height: (h > 0).then_some(h).or((media_h > 0).then_some(media_h)),
                duration: (dur > 0).then_some(dur),
            });
        }
    }

    Some(SelectedChannelsTarget {
        url: base,
        width: (media_w > 0).then_some(media_w),
        height: (media_h > 0).then_some(media_h),
        duration: (media_dur as u32 > 0).then_some(media_dur as u32),
    })
}

/// Clean Telegram HTML caption for WeChat Channels cards, matching `v6:WechatChannels.ts:511-549`.
pub fn format_channels_body_html(
    nickname: &str,
    description: &str,
    duration_sec: u32,
    is_live: bool,
) -> String {
    format_channels_body_html_ex(nickname, description, duration_sec, is_live, false, 920)
}

/// Extended Channels body renderer supporting `is_fallback` ("视频号" badge when video download
/// fell back to cover/text) and dynamic caption budget (`v6:WechatChannels.ts:511-549`).
pub fn format_channels_body_html_ex(
    nickname: &str,
    description: &str,
    duration_sec: u32,
    is_live: bool,
    is_fallback: bool,
    max_chars: usize,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    let author = nickname.trim();
    let dur = if is_fallback {
        format_channels_duration(duration_sec)
    } else {
        String::new()
    };
    let badge = if is_live {
        crate::i18n_text(crate::is_default_language_en(), "直播", "Live").to_string()
    } else {
        dur
    };
    if !author.is_empty() && !badge.is_empty() {
        lines.push(format!("<b>{}</b> · <code>{badge}</code>", escape_html(author)));
    } else if !author.is_empty() {
        lines.push(format!("<b>{}</b>", escape_html(author)));
    } else if !badge.is_empty() {
        lines.push(format!("<code>{badge}</code>"));
    }

    let normalized = description
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n");
    let mut clean_desc = String::with_capacity(normalized.len());
    let mut blank_run = 0usize;
    for ch in normalized.trim().chars() {
        if ch == '\n' {
            blank_run += 1;
            if blank_run <= 2 {
                clean_desc.push(ch);
            }
        } else {
            blank_run = 0;
            clean_desc.push(ch);
        }
    }
    if !clean_desc.is_empty() {
        let header_chars = lines.join("\n").chars().count();
        let budget = max_chars.saturating_sub(header_chars).max(80);
        let char_count = clean_desc.chars().count();
        let bounded = if char_count <= budget {
            clean_desc
        } else {
            let mut s: String = clean_desc.chars().take(budget.saturating_sub(1).max(1)).collect();
            let trimmed = s.trim_end().to_string();
            s = trimmed;
            s.push('…');
            s
        };
        let line_count = bounded.lines().count();
        let escaped = escape_html(&bounded);
        if bounded.chars().count() > 140 || line_count > 3 {
            lines.push(format!("<blockquote expandable>{escaped}</blockquote>"));
        } else {
            lines.push(escaped);
        }
    }
    lines.join("\n")
}

/// Extracts WeChat VoIP bubble text from `<voipmsg type="VoIPBubbleMsg"><VoIPBubbleMsg><msg>...</msg>`,
/// matching `v6:src/util/WechatCallStatus.ts`.
pub fn parse_voip_bubble_msg(xml: &str) -> Option<String> {
    if !xml.contains("<voipmsg") {
        return None;
    }
    let mut msg = String::new();
    walk_xml_text(xml, |path, val| {
        if path.ends_with("voipbubblemsg/msg") {
            msg.push_str(val);
        }
    });
    let trimmed = msg.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OfficialArticleItem {
    pub title: String,
    pub digest: String,
    pub url: String,
    pub cover_url: String,
}

/// Parses Official Account multi-article push (`<mmreader><category><item>...`).
pub fn parse_official_articles_xml(xml: &str) -> Vec<OfficialArticleItem> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut items: Vec<OfficialArticleItem> = Vec::new();
    let mut current: Option<OfficialArticleItem> = None;
    let mut top_thumb_url = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                if name == "item" && stack.iter().any(|s| s == "category") {
                    current = Some(OfficialArticleItem::default());
                }
                stack.push(name);
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                if name == "item"
                    && let Some(mut item) = current.take()
                {
                    item.title = item.title.trim().to_string();
                    item.digest = item.digest.trim().to_string();
                    item.url = item.url.trim().to_string();
                    item.cover_url = item.cover_url.trim().to_string();
                    if !item.title.is_empty() || !item.url.is_empty() {
                        items.push(item);
                    }
                }
                stack.pop();
            }
            Ok(Event::Text(t)) => {
                let v = t.unescape().unwrap_or_default();
                if let Some(item) = current.as_mut() {
                    assign_article_field(&stack, &v, item);
                } else if stack.len() >= 2
                    && stack[stack.len() - 2] == "appmsg"
                    && stack[stack.len() - 1] == "thumburl"
                    && top_thumb_url.is_empty()
                {
                    top_thumb_url.push_str(v.trim());
                }
            }
            Ok(Event::CData(c)) => {
                let v = String::from_utf8_lossy(c.as_ref());
                if let Some(item) = current.as_mut() {
                    assign_article_field(&stack, &v, item);
                } else if stack.len() >= 2
                    && stack[stack.len() - 2] == "appmsg"
                    && stack[stack.len() - 1] == "thumburl"
                    && top_thumb_url.is_empty()
                {
                    top_thumb_url.push_str(v.trim());
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    if !top_thumb_url.is_empty()
        && let Some(first) = items.first_mut()
        && first.cover_url.is_empty()
    {
        first.cover_url = top_thumb_url;
    }
    items
}

fn assign_article_field(stack: &[String], val: &str, item: &mut OfficialArticleItem) {
    match stack.last().map(String::as_str) {
        Some("title") => item.title.push_str(val),
        Some("digest") | Some("summary") | Some("des") => item.digest.push_str(val),
        Some("url") => item.url.push_str(val),
        Some(
            "cover" | "cover_235_1" | "coverurl" | "cover_url" | "thumburl" | "thumb_url"
            | "picurl",
        ) if item.cover_url.is_empty() => item.cover_url.push_str(val),
        _ => {}
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParsedSticker {
    pub md5: String,
    #[serde(default)]
    pub len: usize,
    pub cdn_url: String,
    pub encrypt_url: String,
    pub aes_key: String,
    pub tp_url: String,
    pub auth_key: String,
    #[serde(default)]
    pub extern_url: String,
    #[serde(default)]
    pub thumb_url: String,
    pub width: u32,
    pub height: u32,
    pub emoji_type: i32,
}

pub fn parse_sticker_xml(xml: &str) -> Option<ParsedSticker> {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut out = ParsedSticker::default();
    let mut found = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                if name == "emoji" {
                    found = true;
                    for attr in e.attributes().flatten() {
                        let k = String::from_utf8_lossy(attr.key.as_ref()).to_ascii_lowercase();
                        let v = attr.unescape_value().unwrap_or_default().into_owned();
                        match k.as_str() {
                            "md5" => out.md5 = v,
                            "len" => out.len = v.trim().parse().unwrap_or(0),
                            "cdnurl" => out.cdn_url = v,
                            "externurl" => out.extern_url = v,
                            "thumburl" => out.thumb_url = v,
                            "encrypturl" => out.encrypt_url = v,
                            "aeskey" => out.aes_key = v,
                            "tpurl" => out.tp_url = v,
                            "tpauthkey" | "authkey" if out.auth_key.is_empty() => out.auth_key = v,
                            "width" => out.width = v.trim().parse().unwrap_or(0),
                            "height" => out.height = v.trim().parse().unwrap_or(0),
                            "type" => out.emoji_type = v.trim().parse().unwrap_or(0),
                            _ => {}
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    found.then_some(out)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParsedFriendCard {
    pub username: String,
    pub nickname: String,
    pub alias: String,
    pub province: String,
    pub city: String,
    pub cert_flag: i32,
    pub big_head_img_url: String,
    pub small_head_img_url: String,
    pub antispam_ticket: String,
    pub scene: i32,
}

pub fn parse_friend_card_xml(xml: &str) -> Option<ParsedFriendCard> {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut out = ParsedFriendCard::default();
    let mut found = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                if name == "msg" {
                    for attr in e.attributes().flatten() {
                        let k = String::from_utf8_lossy(attr.key.as_ref()).to_ascii_lowercase();
                        let v = attr.unescape_value().unwrap_or_default().into_owned();
                        match k.as_str() {
                            "username" => {
                                found = true;
                                out.username = v;
                            }
                            "nickname" => out.nickname = v,
                            "alias" => out.alias = v,
                            "province" => out.province = v,
                            "city" => out.city = v,
                            "certflag" => out.cert_flag = v.trim().parse().unwrap_or(0),
                            "bigheadimgurl" => out.big_head_img_url = v,
                            "smallheadimgurl" => out.small_head_img_url = v,
                            "antispamticket" => out.antispam_ticket = v,
                            "scene" => out.scene = v.trim().parse().unwrap_or(17),
                            _ => {}
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    found.then_some(out)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParsedFriendRequest {
    pub from_username: String,
    pub from_nickname: String,
    pub content: String,
    pub encrypt_username: String,
    pub ticket: String,
    pub scene: i32,
}

pub fn parse_friend_request_xml(xml: &str) -> Option<ParsedFriendRequest> {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut out = ParsedFriendRequest::default();
    let mut found = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                if name == "msg" {
                    for attr in e.attributes().flatten() {
                        let k = String::from_utf8_lossy(attr.key.as_ref()).to_ascii_lowercase();
                        let v = attr.unescape_value().unwrap_or_default().into_owned();
                        match k.as_str() {
                            "fromusername" => {
                                found = true;
                                out.from_username = v;
                            }
                            "fromnickname" => out.from_nickname = v,
                            "content" => out.content = v,
                            "encryptusername" => out.encrypt_username = v,
                            "ticket" => out.ticket = v,
                            "scene" => out.scene = v.trim().parse().unwrap_or(3),
                            _ => {}
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    found.then_some(out)
}

/// Parses WeChat `<sysmsg type="pat">` raw `(template, from_user, patted_user)` so callers
/// can resolve `from_user`/`patted_user` wxids to real contact or group-member display names.
pub fn parse_pat_details_xml(xml: &str) -> Option<(String, String, String)> {
    let mut template = String::new();
    let mut from_user = String::new();
    let mut patted_user = String::new();
    walk_xml_text(xml, |path, val| match path {
        p if p.ends_with("pat/template") => template.push_str(val),
        p if p.ends_with("pat/fromusername") => from_user.push_str(val.trim()),
        p if p.ends_with("pat/pattedusername") => patted_user.push_str(val.trim()),
        _ => {}
    });
    let tpl = template.trim();
    if !tpl.is_empty() {
        return Some((tpl.to_string(), from_user, patted_user));
    }
    None
}

/// Parses WeChat `<sysmsg type="pat">` / system notice XML into human-readable text.
pub fn parse_pat_xml(xml: &str) -> Option<String> {
    let (tpl, from_user, patted_user) = parse_pat_details_xml(xml)?;
    let cleaned = tpl
        .replace(&format!("${{{from_user}}}"), &from_user)
        .replace(&format!("${{{patted_user}}}"), &patted_user);
    Some(cleaned)
}

/// Extracts Solitaire (接龙) title and items if text starts with `#接龙`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedSolitaire {
    pub title: String,
    pub items: Vec<String>,
}

pub fn parse_solitaire(text: &str) -> Option<ParsedSolitaire> {
    let trimmed = text.trim();
    if !trimmed.starts_with("#接龙") {
        return None;
    }
    let mut lines = trimmed.lines();
    let _header = lines.next()?;
    let title = lines.next().unwrap_or("").trim().to_string();
    let items: Vec<String> = lines
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToString::to_string)
        .collect();
    Some(ParsedSolitaire { title, items })
}

/// Native WeChat solitaire (`MsgType=49 app_type=53`) metadata parsed from `<solitaire_info>`,
/// matching `v6` `src/automation/solitaire.ts` byte-for-byte so existing round claims match.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeSolitaire {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub joined: bool,
    #[serde(rename = "entryCount", skip_serializing_if = "Option::is_none")]
    pub entry_count: Option<usize>,
}

pub fn parse_native_solitaire(xml: &str, account_id: &str) -> NativeSolitaire {
    use sha2::{Digest, Sha256};

    let empty = NativeSolitaire::default();
    if xml.len() > 524_288
        || xml.to_ascii_lowercase().contains("<!doctype")
        || xml.to_ascii_lowercase().contains("<!entity")
    {
        return empty;
    }
    let source = if let Some((prefix, rest)) = xml
        .split_once(":\r\n")
        .or_else(|| xml.split_once(":\n"))
        && prefix.len() <= 200
        && prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'@' | b'-'))
    {
        rest.trim()
    } else {
        xml.trim()
    };

    let mut envelopes: Vec<String> = Vec::new();
    {
        let mut reader = Reader::from_str(source);
        reader.config_mut().trim_text(false);
        let mut buf = Vec::new();
        let mut in_env = false;
        let mut current = String::new();
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(e)) => {
                    let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                    if name == "solitaire_info" {
                        in_env = true;
                        current.clear();
                    }
                }
                Ok(Event::End(e)) => {
                    let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                    if name == "solitaire_info" && in_env {
                        envelopes.push(current.trim().to_string());
                        in_env = false;
                    }
                }
                Ok(Event::Text(t)) if in_env => {
                    if let Ok(u) = t.unescape() {
                        current.push_str(&u);
                    }
                }
                Ok(Event::CData(c)) if in_env => {
                    current.push_str(&String::from_utf8_lossy(c.as_ref()));
                }
                Ok(Event::Eof) => break,
                Err(_) => return empty,
                _ => {}
            }
            buf.clear();
        }
    }
    if envelopes.len() != 1 {
        return empty;
    }
    let inner = envelopes[0].as_str();
    if inner.is_empty()
        || inner.len() > 262_144
        || inner.to_ascii_lowercase().contains("<!doctype")
        || inner.to_ascii_lowercase().contains("<!entity")
    {
        return empty;
    }

    let mut author = String::new();
    let mut explicit_ids: Vec<String> = Vec::new();
    let mut items: Vec<(String, String)> = Vec::new(); // (u, t)
    {
        let mut reader = Reader::from_str(inner);
        reader.config_mut().trim_text(false);
        let mut buf = Vec::new();
        let mut stack: Vec<String> = Vec::new();
        let mut in_item = false;
        let mut in_id = false;
        let mut cur_id = String::new();
        let mut cur_u = String::new();
        let mut cur_t = String::new();
        let mut seen_root = false;
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(e)) => {
                    let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                    if stack.is_empty() {
                        if seen_root || name != "solitaire" {
                            return empty;
                        }
                        seen_root = true;
                    }
                    if stack.len() == 2 && stack[1] == "content" && name == "i" {
                        in_item = true;
                        cur_u.clear();
                        cur_t.clear();
                    }
                    if stack.len() == 1
                        && matches!(name.as_str(), "id" | "solitaire_id" | "solitaireid")
                    {
                        in_id = true;
                        cur_id.clear();
                    }
                    stack.push(name);
                }
                Ok(Event::Empty(e)) => {
                    let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                    if stack.len() == 1
                        && matches!(name.as_str(), "id" | "solitaire_id" | "solitaireid")
                    {
                        explicit_ids.push(String::new());
                    }
                }
                Ok(Event::End(e)) => {
                    let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                    if in_item && stack.len() == 3 && name == "i" {
                        items.push((cur_u.trim().to_string(), cur_t.trim().to_string()));
                        in_item = false;
                    }
                    if in_id
                        && stack.len() == 2
                        && matches!(name.as_str(), "id" | "solitaire_id" | "solitaireid")
                    {
                        explicit_ids.push(cur_id.trim().to_string());
                        cur_id.clear();
                        in_id = false;
                    }
                    stack.pop();
                }
                Ok(Event::Text(t)) => {
                    let val = t.unescape().unwrap_or_default();
                    let path = stack.join("/");
                    if in_item && path == "solitaire/content/i/u" {
                        cur_u.push_str(&val);
                    } else if in_item && path == "solitaire/content/i/t" {
                        cur_t.push_str(&val);
                    } else if path == "solitaire/au" {
                        author.push_str(&val);
                    } else if in_id {
                        cur_id.push_str(&val);
                    }
                }
                Ok(Event::CData(c)) => {
                    let val = String::from_utf8_lossy(c.as_ref());
                    let path = stack.join("/");
                    if in_item && path == "solitaire/content/i/u" {
                        cur_u.push_str(&val);
                    } else if in_item && path == "solitaire/content/i/t" {
                        cur_t.push_str(&val);
                    } else if path == "solitaire/au" {
                        author.push_str(&val);
                    } else if in_id {
                        cur_id.push_str(&val);
                    }
                }
                Ok(Event::Eof) => break,
                Err(_) => return empty,
                _ => {}
            }
            buf.clear();
        }
    }

    if items.is_empty() || items.len() > 4096 {
        return empty;
    }
    let joined = !account_id.is_empty() && items.iter().any(|(u, _)| u == account_id);
    if items.iter().any(|(u, _)| u.is_empty() || u.len() > 200) {
        return NativeSolitaire {
            id: None,
            joined,
            entry_count: None,
        };
    }

    let entry_count = Some(items.len());
    if !explicit_ids.is_empty() {
        let valid_id = if explicit_ids.len() == 1 {
            let candidate = &explicit_ids[0];
            (!candidate.is_empty()
                && candidate.len() <= 160
                && candidate
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-')))
            .then(|| candidate.clone())
        } else {
            None
        };
        return NativeSolitaire {
            id: valid_id,
            joined,
            entry_count,
        };
    }

    let author = author.trim();
    let author_items: Vec<&(String, String)> =
        items.iter().filter(|(u, _)| u == author).collect();
    let all_times_valid = items
        .iter()
        .all(|(_, t)| t.len() == 10 && t.bytes().all(|b| b.is_ascii_digit()) && t.parse::<u64>().unwrap_or(0) > 0);
    if author.is_empty() || author.len() > 200 || author_items.len() != 1 || !all_times_valid {
        return NativeSolitaire {
            id: None,
            joined,
            entry_count,
        };
    }
    let origin_str = &author_items[0].1;
    let origin_num = origin_str.parse::<u64>().unwrap_or(0);
    if items
        .iter()
        .any(|(_, t)| t.parse::<u64>().unwrap_or(0) < origin_num)
    {
        return NativeSolitaire {
            id: None,
            joined,
            entry_count,
        };
    }

    let payload = serde_json::to_string(&[author, origin_str.as_str()]).unwrap_or_default();
    let digest = Sha256::digest(payload.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    NativeSolitaire {
        id: Some(format!("author-time-v1:{hex}")),
        joined,
        entry_count,
    }
}

/// Formats custom naming/message templates safely (preserves literal `$` patterns,
/// supports `#[alias_first]`, `#[alias]`, `#[name]`, `#[identity]`, `#[body]`,
/// `#[member_name]`, `#[member_tag]`).
pub fn render_template(template: &str, vars: &[(&str, &str)]) -> String {
    let mut out = template.to_string();
    for (key, value) in vars {
        let token = format!("#[{key}]");
        out = out.replace(&token, value);
    }
    out
}

fn walk_xml_text<F: FnMut(&str, &str)>(xml: &str, mut f: F) {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                stack.push(String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase());
            }
            Ok(Event::End(_)) => {
                stack.pop();
            }
            Ok(Event::Text(t)) => {
                let path = stack.join("/");
                let val = t.unescape().unwrap_or_default();
                f(&path, &val);
            }
            Ok(Event::CData(c)) => {
                let path = stack.join("/");
                let val = String::from_utf8_lossy(c.as_ref());
                f(&path, &val);
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mini_program_extracts_luckin_tencent_docs_and_skips_placeholders_and_images() {
        let luckin_xml = r#"<msg><appmsg><sourcedisplayname>luckincoffee瑞幸咖啡</sourcedisplayname><title>我刚刚在luckin华兴文化广场店下单啦</title><des>取餐码我只告诉你</des><url>https://mp.weixin.qq.com/mp/waerrpage?appid=wx123&amp;type=upgrade</url><weappinfo><pagepath>pages/webview/common.html?needMobile=0&amp;redirect_h5=https%3A%2F%2Fm.lkcoffee.com%2FtakeMealCode%2Fshare%3ForderId%3D12345</pagepath></weappinfo></appmsg></msg>"#;
        let mp = parse_mini_program_xml(luckin_xml);
        assert_eq!(
            mp.web_url.as_deref(),
            Some("https://m.lkcoffee.com/takeMealCode/share?orderId=12345")
        );
        let html = render_mini_program_html(&mp);
        assert!(html.contains("<b>luckincoffee瑞幸咖啡</b>"));
        assert!(html.contains("<a href=\"https://m.lkcoffee.com/takeMealCode/share?orderId=12345\">我刚刚在luckin华兴文化广场店下单啦</a>"));
        assert!(html.contains("<i>取餐码我只告诉你</i>"));

        assert_eq!(
            extract_mini_program_web_url(
                "pages/doc/index.html?url=https%3A%2F%2Fdocs.qq.com%2Fdoc%2FDabc",
                "",
                "",
                ""
            )
            .as_deref(),
            Some("https://docs.qq.com/doc/Dabc")
        );
        assert_eq!(
            extract_mini_program_web_url(
                "pages/home/home.html?shareImg=https%3A%2F%2Fcdn.example.com%2Fa.jpg&local=http%3A%2F%2F127.0.0.1%2Fx",
                "",
                "",
                "https://mp.weixin.qq.com/mp/waerrpage?appid=wx1"
            ),
            None
        );
    }

    #[test]
    fn parses_location_red_packet_transfer_and_articles() {
        let loc = parse_location_xml(
            r#"<msg><location x="28.6833" y="115.8581" scale="15" label="江西省南昌市红谷滩区" poiname="沁悦荟"/></msg>"#,
        )
        .unwrap();
        assert_eq!(loc.poi_name, "沁悦荟");
        assert!((loc.wgs84_lat - loc.latitude).abs() < 0.02);

        let rp = parse_red_packet_xml(
            r#"<msg><appmsg><title>微信红包</title><wcpayinfo><sendid>s1</sendid><nativeurl>wxpay://c2cbizmessagehandler/hongbao/receivehongbao?msgtype=1</nativeurl><sendertitle>恭喜发财</sendertitle><coverimage>https://wx.gtimg.com/hongbao/1800/hb.png</coverimage></wcpayinfo></appmsg></msg>"#,
        )
        .unwrap();
        assert_eq!(rp.wishing, "恭喜发财");
        assert!(rp.cover_url.is_none(), "blurry default hb.png must be filtered");
        assert!(!rp.is_claimable(), "missing <paymsgid> must not be claimable");

        let rp_ok = parse_red_packet_xml(
            r#"<msg><appmsg><type>2001</type><wcpayinfo><paymsgid>1000039501202612120001</paymsgid><nativeurl>wxpay://c2cbizmessagehandler/hongbao/receivehongbao?msgtype=1&amp;sendid=1000039501202612120001</nativeurl><receivertitle>大吉大利</receivertitle></wcpayinfo></appmsg></msg>"#,
        )
        .unwrap();
        assert!(rp_ok.is_claimable());

        let articles = parse_official_articles_xml(
            r#"<msg><appmsg><mmreader><category><item><title>文章一</title><url>https://mp.weixin.qq.com/s/1</url></item><item><title>文章二</title><url>https://mp.weixin.qq.com/s/2</url></item></category></mmreader></appmsg></msg>"#,
        );
        assert_eq!(articles.len(), 2);
        assert_eq!(articles[0].title, "文章一");

        let ch = parse_channels_xml(
            r#"<msg><appmsg><finderFeed><objectId>123</objectId><nickname>科技号</nickname><desc>简短介绍</desc><mediaList><media><videoPlayDuration>85</videoPlayDuration></media></mediaList></finderFeed></appmsg></msg>"#,
        )
        .unwrap();
        assert_eq!(ch.duration_sec, 85);
        assert!(!ch.is_live);
        let ch_html = format_channels_body_html(&ch.nickname, &ch.description, ch.duration_sec, ch.is_live);
        assert_eq!(ch_html, "<b>科技号</b>\n简短介绍");
        let ch_fallback_html = format_channels_body_html_ex(
            &ch.nickname,
            &ch.description,
            ch.duration_sec,
            ch.is_live,
            true,
            920,
        );
        assert_eq!(ch_fallback_html, "<b>科技号</b> · <code>1:25</code>\n简短介绍");

        let long_desc = "第一行\n第二行\n第三行\n第四行";
        let live_html = format_channels_body_html("直播间", long_desc, 0, true);
        assert!(live_html.starts_with("<b>直播间</b> · <code>直播</code>\n<blockquote expandable>"));

        let tr = parse_transfer_xml(
            r#"<msg><appmsg><type>2000</type><wcpayinfo><transferid>t1</transferid><transcationid>x1</transcationid><feedesc>¥10.00</feedesc><paysubtype>1</paysubtype><payer_username>wx_p</payer_username><receiver_username>wx_r</receiver_username></wcpayinfo></appmsg></msg>"#,
        )
        .unwrap();
        assert_eq!(tr.receiver_username, "wx_r");

        assert_eq!(
            parse_voip_bubble_msg(r#"<voipmsg type="VoIPBubbleMsg"><VoIPBubbleMsg><msg>通话时长 01:20</msg></VoIPBubbleMsg></voipmsg>"#).as_deref(),
            Some("通话时长 01:20")
        );
    }
}

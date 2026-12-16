use crate::{WebUiState, check_auth, v6_api::TokenOnly};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;

const WECHAT_H5_UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 MicroMessenger/8.0.50(0x18003237) NetType/WIFI Language/zh_CN";
const SESSION_TTL_MS: i64 = 30 * 60 * 1000;
const MAX_H5_SESSIONS: usize = 32;
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

pub struct H5SandboxSession {
    pub expires_at_ms: std::sync::atomic::AtomicI64,
    pub extra_headers: Vec<(String, String)>,
    /// `(domain_lower, cookie_name) -> cookie_value`
    pub cookies: RwLock<HashMap<(String, String), String>>,
}

impl H5SandboxSession {
    fn new(
        now_ms: i64,
        initial_host: &str,
        extra_headers: Vec<(String, String)>,
        seed_cookies: &[String],
    ) -> Arc<Self> {
        let session = Arc::new(Self {
            expires_at_ms: std::sync::atomic::AtomicI64::new(now_ms + SESSION_TTL_MS),
            extra_headers,
            cookies: RwLock::new(HashMap::new()),
        });
        for raw in seed_cookies {
            for part in raw.split(';') {
                if let Some((k, v)) = part.trim().split_once('=') {
                    let name = k.trim();
                    let val = v.trim();
                    if !name.is_empty() && !val.is_empty() {
                        session.insert_cookie(initial_host, name, val);
                    }
                }
            }
        }
        session
    }

    fn insert_cookie(&self, domain: &str, name: &str, value: &str) {
        let clean_domain = domain.trim().trim_start_matches('.').to_ascii_lowercase();
        if clean_domain.is_empty() || name.is_empty() {
            return;
        }
        if let Ok(mut map) = self.cookies.write() {
            if map.len() >= 256 {
                map.clear();
            }
            map.insert((clean_domain, name.to_string()), value.to_string());
        }
    }

    fn ingest_set_cookies(&self, request_host: &str, headers: &reqwest::header::HeaderMap) {
        let host_lower = request_host.to_ascii_lowercase();
        for val in headers.get_all(reqwest::header::SET_COOKIE) {
            let Ok(raw) = val.to_str() else { continue };
            let mut segments = raw.split(';');
            let Some(first) = segments.next() else {
                continue;
            };
            let Some((k, v)) = first.trim().split_once('=') else {
                continue;
            };
            let name = k.trim();
            let cookie_val = v.trim();
            if name.is_empty() {
                continue;
            }
            let mut domain = host_lower.clone();
            for attr in segments {
                if let Some((ak, av)) = attr.trim().split_once('=')
                    && ak.trim().eq_ignore_ascii_case("domain")
                {
                    let candidate = av.trim().trim_start_matches('.').to_ascii_lowercase();
                    if !candidate.is_empty()
                        && (host_lower == candidate
                            || host_lower.ends_with(&format!(".{candidate}")))
                    {
                        domain = candidate;
                    }
                }
            }
            self.insert_cookie(&domain, name, cookie_val);
        }
    }

    fn cookie_header_for(&self, request_host: &str) -> Option<String> {
        let host_lower = request_host.to_ascii_lowercase();
        let Ok(map) = self.cookies.read() else {
            return None;
        };
        let mut pairs = Vec::new();
        for ((domain, name), val) in map.iter() {
            if host_lower == *domain || host_lower.ends_with(&format!(".{domain}")) {
                pairs.push(format!("{name}={val}"));
            }
        }
        if pairs.is_empty() {
            None
        } else {
            Some(pairs.join("; "))
        }
    }
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let oct = v4.octets();
            !v4.is_loopback()
                && !v4.is_private()
                && !v4.is_link_local()
                && !v4.is_broadcast()
                && !v4.is_documentation()
                && !v4.is_unspecified()
                && !v4.is_multicast()
                && oct[0] != 0
                && !(oct[0] == 100 && (oct[1] & 0b1100_0000) == 64)
                && !(oct[0] == 198 && (oct[1] == 18 || oct[1] == 19))
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(mapped));
            }
            let seg0 = v6.segments()[0];
            let seg1 = v6.segments()[1];
            !v6.is_loopback()
                && !v6.is_unspecified()
                && !v6.is_multicast()
                && (seg0 & 0xfe00) != 0xfc00
                && (seg0 & 0xffc0) != 0xfe80
                && !(seg0 == 0x2001 && seg1 == 0x0db8)
        }
    }
}

fn is_forbidden_hostname(host: &str) -> bool {
    let lower = host.trim().trim_end_matches('.').to_ascii_lowercase();
    lower.is_empty()
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".lan")
        || lower.ends_with(".home.arpa")
}

async fn build_ssrf_pinned_client(url: &reqwest::Url) -> Result<reqwest::Client, StatusCode> {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let host = url.host_str().ok_or(StatusCode::BAD_REQUEST)?;
    let trimmed_host = host.trim_matches(['[', ']']);
    if is_forbidden_hostname(trimmed_host) {
        return Err(StatusCode::FORBIDDEN);
    }
    let port = url.port_or_known_default().ok_or(StatusCode::BAD_REQUEST)?;

    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20));

    if let Ok(literal_ip) = trimmed_host.parse::<IpAddr>() {
        if !is_public_ip(literal_ip) {
            return Err(StatusCode::FORBIDDEN);
        }
    } else {
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((trimmed_host, port))
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?
            .collect();
        if addrs.is_empty() || !addrs.iter().all(|a| is_public_ip(a.ip())) {
            return Err(StatusCode::FORBIDDEN);
        }
        builder = builder.resolve_to_addrs(trimmed_host, &addrs);
    }

    builder.build().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

fn to_proxy_path(sid: &str, url: &reqwest::Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?;
    let authority = match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    };
    let path = if url.path().is_empty() { "/" } else { url.path() };
    let mut out = format!("/api/h5/s/{sid}/{}/{authority}{path}", url.scheme());
    if let Some(q) = url.query() {
        out.push('?');
        out.push_str(q);
    }
    if let Some(frag) = url.fragment()
        && !frag.is_empty()
        && !frag.eq_ignore_ascii_case("wechat_redirect")
    {
        out.push('#');
        out.push_str(frag);
    }
    Some(out)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct H5ResolveBody {
    url: String,
    #[allow(dead_code)]
    wx_id: Option<String>,
}

pub(super) async fn handle_h5_resolve(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<H5ResolveBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let raw = body.url.trim();
    let Ok(parsed_orig) = reqwest::Url::parse(raw) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalidUrl" })),
        )
            .into_response();
    };
    if let Err(code) = build_ssrf_pinned_client(&parsed_orig).await {
        return (code, Json(json!({ "error": "blockedTargetUrl" }))).into_response();
    }

    let resolved = if let Ok(Some(session)) = state.store.get_session().await {
        state
            .wx
            .resolve_wechat_h5_url(&session.wxid, raw)
            .await
            .unwrap_or_else(|_| wechat_pad::ResolvedWechatH5 {
                original_url: raw.to_string(),
                resolved_url: raw.to_string(),
                ..Default::default()
            })
    } else {
        wechat_pad::ResolvedWechatH5 {
            original_url: raw.to_string(),
            resolved_url: raw.to_string(),
            ..Default::default()
        }
    };

    let target_url = reqwest::Url::parse(&resolved.resolved_url)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .unwrap_or(parsed_orig);
    if let Err(code) = build_ssrf_pinned_client(&target_url).await {
        return (code, Json(json!({ "error": "blockedResolvedUrl" }))).into_response();
    }

    let now_ms = chrono::Utc::now().timestamp_millis();
    let sid = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let host = target_url.host_str().unwrap_or("");
    let session = H5SandboxSession::new(now_ms, host, resolved.headers, &resolved.cookies);

    if let Ok(mut map) = state.h5_sessions.write() {
        map.retain(|_, v| v.expires_at_ms.load(std::sync::atomic::Ordering::Relaxed) > now_ms);
        while map.len() >= MAX_H5_SESSIONS {
            if let Some(first_key) = map.keys().next().cloned() {
                map.remove(&first_key);
            } else {
                break;
            }
        }
        map.insert(sid.clone(), session);
    }

    let Some(entry_path) = to_proxy_path(&sid, &target_url) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalidUrl" })),
        )
            .into_response();
    };

    Json(json!({
        "originalUrl": raw,
        "resolvedUrl": target_url.as_str(),
        "usedWechatAuth": resolved.used_wechat_auth,
        "entryPath": entry_path,
    }))
    .into_response()
}

fn with_sandbox_cors(mut resp: Response) -> Response {
    let h = resp.headers_mut();
    h.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("*"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    resp
}

pub(super) async fn handle_h5_proxy_root(
    State(state): State<Arc<WebUiState>>,
    AxumPath((sid, scheme, authority)): AxumPath<(String, String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy_inner(state, sid, scheme, authority, String::new(), method, uri, headers, body).await
}

pub(super) async fn handle_h5_proxy_path(
    State(state): State<Arc<WebUiState>>,
    AxumPath((sid, scheme, authority, rest)): AxumPath<(String, String, String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy_inner(state, sid, scheme, authority, rest, method, uri, headers, body).await
}

#[allow(clippy::too_many_arguments)]
async fn proxy_inner(
    state: Arc<WebUiState>,
    sid: String,
    scheme: String,
    authority: String,
    rest: String,
    method: Method,
    uri: Uri,
    req_headers: HeaderMap,
    body: Bytes,
) -> Response {
    if method == Method::OPTIONS {
        return with_sandbox_cors(StatusCode::NO_CONTENT.into_response());
    }
    if sid.len() != 64 || !sid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return with_sandbox_cors((StatusCode::UNAUTHORIZED, "expired h5 session").into_response());
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    let session = state
        .h5_sessions
        .read()
        .ok()
        .and_then(|m| m.get(&sid).cloned())
        .filter(|s| s.expires_at_ms.load(std::sync::atomic::Ordering::Relaxed) > now_ms);
    let Some(session) = session else {
        return with_sandbox_cors((StatusCode::UNAUTHORIZED, "expired h5 session").into_response());
    };
    session
        .expires_at_ms
        .store(now_ms + SESSION_TTL_MS, std::sync::atomic::Ordering::Relaxed);

    let scheme_lc = scheme.to_ascii_lowercase();
    if !matches!(scheme_lc.as_str(), "http" | "https") {
        return with_sandbox_cors((StatusCode::BAD_REQUEST, "invalid scheme").into_response());
    }
    let path_part = if rest.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", rest.trim_start_matches('/'))
    };
    let mut raw_target = format!("{scheme_lc}://{authority}{path_part}");
    if let Some(q) = uri.query() {
        raw_target.push('?');
        raw_target.push_str(q);
    }
    let Ok(target_url) = reqwest::Url::parse(&raw_target) else {
        return with_sandbox_cors((StatusCode::BAD_REQUEST, "invalid target url").into_response());
    };
    let client = match build_ssrf_pinned_client(&target_url).await {
        Ok(c) => c,
        Err(code) => {
            return with_sandbox_cors((code, "blocked target host").into_response());
        }
    };

    let req_method = reqwest::Method::from_bytes(method.as_str().as_bytes())
        .unwrap_or(reqwest::Method::GET);
    let mut out_req = client.request(req_method, target_url.clone());
    out_req = out_req.header(reqwest::header::USER_AGENT, WECHAT_H5_UA);
    if let Some(host) = target_url.host_str() {
        out_req = out_req.header(
            reqwest::header::REFERER,
            format!("{}://{authority}/", target_url.scheme()),
        );
        if let Some(cookie_hdr) = session.cookie_header_for(host) {
            out_req = out_req.header(reqwest::header::COOKIE, cookie_hdr);
        }
    }
    for (hk, hv) in &session.extra_headers {
        if !hk.eq_ignore_ascii_case("host")
            && !hk.eq_ignore_ascii_case("user-agent")
            && !hk.eq_ignore_ascii_case("cookie")
        {
            out_req = out_req.header(hk.as_str(), hv.as_str());
        }
    }
    for (name, val) in &req_headers {
        let n = name.as_str();
        let forward = matches!(
            n,
            "content-type" | "accept" | "accept-language" | "x-requested-with" | "authorization"
        ) || (n.starts_with("x-")
            && !n.starts_with("x-forwarded")
            && n != "x-real-ip");
        if forward && let Ok(v) = val.to_str() {
            out_req = out_req.header(n, v);
        }
    }
    if !body.is_empty() {
        out_req = out_req.body(body.to_vec());
    }

    let Ok(mut upstream) = out_req.send().await else {
        return with_sandbox_cors((StatusCode::BAD_GATEWAY, "upstream fetch failed").into_response());
    };

    if let Some(host) = target_url.host_str() {
        session.ingest_set_cookies(host, upstream.headers());
    }

    let status = upstream.status();
    if status.is_redirection()
        && let Some(loc) = upstream
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
        && let Ok(next_url) = target_url.join(loc)
        && let Some(proxied_loc) = to_proxy_path(&sid, &next_url)
        && let Ok(hv) = HeaderValue::from_str(&proxied_loc)
    {
        let mut resp = StatusCode::from_u16(status.as_u16())
            .unwrap_or(StatusCode::FOUND)
            .into_response();
        resp.headers_mut().insert(header::LOCATION, hv);
        return with_sandbox_cors(resp);
    }

    let content_type = upstream
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();
    let ct_lower = content_type.to_ascii_lowercase();
    let rest_lower = rest.to_ascii_lowercase();
    let is_html = ct_lower.contains("text/html");
    let is_css = ct_lower.contains("text/css");
    let is_js = !is_html
        && (ct_lower.contains("javascript")
            || ct_lower.contains("ecmascript")
            || rest_lower.ends_with(".js")
            || rest_lower.contains(".js,"));

    let mut resp_headers = Vec::new();
    for (k, v) in upstream.headers() {
        let name = k.as_str().to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "content-length"
                | "content-encoding"
                | "transfer-encoding"
                | "connection"
                | "set-cookie"
                | "content-security-policy"
                | "content-security-policy-report-only"
                | "x-frame-options"
                | "strict-transport-security"
                | "access-control-allow-origin"
                | "access-control-allow-credentials"
        ) {
            continue;
        }
        if let (Ok(hn), Ok(hv)) = (
            HeaderName::from_bytes(k.as_str().as_bytes()),
            HeaderValue::from_bytes(v.as_bytes()),
        ) {
            resp_headers.push((hn, hv));
        }
    }

    let mut raw_bytes = Vec::new();
    while let Ok(Some(chunk)) = upstream.chunk().await {
        if raw_bytes.len().saturating_add(chunk.len()) > MAX_BODY_BYTES {
            return with_sandbox_cors(
                (StatusCode::PAYLOAD_TOO_LARGE, "upstream response too large").into_response(),
            );
        }
        raw_bytes.extend_from_slice(&chunk);
    }

    let out_bytes = if is_html {
        let html = String::from_utf8_lossy(&raw_bytes);
        transform_wechat_h5_html(&html, &sid, &scheme_lc, &authority).into_bytes()
    } else if is_css {
        let css = String::from_utf8_lossy(&raw_bytes);
        transform_wechat_h5_css(&css, &sid, &scheme_lc, &authority).into_bytes()
    } else if is_js {
        let js = String::from_utf8_lossy(&raw_bytes);
        transform_wechat_h5_js(&js).into_bytes()
    } else {
        raw_bytes
    };

    let mut resp = (
        StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::OK),
        out_bytes,
    )
        .into_response();
    for (hn, hv) in resp_headers {
        resp.headers_mut().insert(hn, hv);
    }
    if is_html {
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
    }
    with_sandbox_cors(resp)
}

fn transform_wechat_h5_css(css: &str, sid: &str, scheme: &str, authority: &str) -> String {
    let origin_prefix = format!("/api/h5/s/{sid}/{scheme}/{authority}");
    let scheme_prefix = format!("/api/h5/s/{sid}/{scheme}/");
    css.replace("url(//", "url(\x00H5S\x00")
        .replace("url(\"//", "url(\"\x00H5S\x00")
        .replace("url('//", "url('\x00H5S\x00")
        .replace("url(/", &format!("url({origin_prefix}/"))
        .replace("url(\"/", &format!("url(\"{origin_prefix}/"))
        .replace("url('/", &format!("url('{origin_prefix}/"))
        .replace("url(\x00H5S\x00", &format!("url({scheme_prefix}"))
        .replace("url(\"\x00H5S\x00", &format!("url(\"{scheme_prefix}"))
        .replace("url('\x00H5S\x00", &format!("url('{scheme_prefix}"))
}

fn transform_wechat_h5_js(js: &str) -> String {
    js.replace("window.top.window", "window")
        .replace("window.parent.window", "window")
        .replace("top.window", "window")
        .replace("parent.window", "window")
        .replace("window.top.navigator", "window.navigator")
        .replace("window.parent.navigator", "window.navigator")
        .replace("top.navigator", "window.navigator")
        .replace("parent.navigator", "window.navigator")
        .replace("window.top.WeixinJSBridge", "window.WeixinJSBridge")
        .replace("window.parent.WeixinJSBridge", "window.WeixinJSBridge")
        .replace("top.WeixinJSBridge", "window.WeixinJSBridge")
        .replace("parent.WeixinJSBridge", "window.WeixinJSBridge")
        .replace("window.top.location", "window.location")
        .replace("window.parent.location", "window.location")
        .replace("window.top.pass_ticket", "window.pass_ticket")
        .replace("window.top.__fontScale", "window.__fontScale")
        .replace("top!=window", "false")
        .replace("top!==window", "false")
        .replace("window.top!==window", "false")
        .replace("window.top!=window", "false")
        .replace("parent!=window", "false")
        .replace("parent!==window", "false")
        .replace("window.parent!==window", "false")
        .replace("window.parent!=window", "false")
}

fn transform_wechat_h5_html(html: &str, sid: &str, scheme: &str, authority: &str) -> String {
    let origin_prefix = format!("/api/h5/s/{sid}/{scheme}/{authority}");
    let scheme_prefix = format!("/api/h5/s/{sid}/{scheme}/");
    let https_prefix = format!("/api/h5/s/{sid}/https/");
    let http_prefix = format!("/api/h5/s/{sid}/http/");

    let mut rewritten = transform_wechat_h5_js(&transform_wechat_h5_css(html, sid, scheme, authority))
        .replace("http-equiv=\"Content-Security-Policy\"", "data-disabled-csp=\"1\"")
        .replace("http-equiv='Content-Security-Policy'", "data-disabled-csp='1'")
        .replace("http-equiv=\"content-security-policy\"", "data-disabled-csp=\"1\"")
        .replace("http-equiv='content-security-policy'", "data-disabled-csp='1'")
        .replace(" integrity=\"sha", " data-orig-integrity=\"sha")
        .replace(" integrity='sha", " data-orig-integrity='sha");
    for attr in ["href", "src", "action"] {
        rewritten = rewritten
            .replace(&format!("{attr}=\"https://"), &format!("{attr}=\"\x00H5HTTPS\x00"))
            .replace(&format!("{attr}='https://"), &format!("{attr}='\x00H5HTTPS\x00"))
            .replace(&format!("{attr}=\"http://"), &format!("{attr}=\"\x00H5HTTP\x00"))
            .replace(&format!("{attr}='http://"), &format!("{attr}='\x00H5HTTP\x00"))
            .replace(&format!("{attr}=\"//"), &format!("{attr}=\"\x00H5S\x00"))
            .replace(&format!("{attr}='//"), &format!("{attr}='\x00H5S\x00"))
            .replace(&format!("{attr}=\"/"), &format!("{attr}=\"{origin_prefix}/"))
            .replace(&format!("{attr}='/"), &format!("{attr}='{origin_prefix}/"))
            .replace(&format!("{attr}=\"\x00H5HTTPS\x00"), &format!("{attr}=\"{https_prefix}"))
            .replace(&format!("{attr}='\x00H5HTTPS\x00"), &format!("{attr}='{https_prefix}"))
            .replace(&format!("{attr}=\"\x00H5HTTP\x00"), &format!("{attr}=\"{http_prefix}"))
            .replace(&format!("{attr}='\x00H5HTTP\x00"), &format!("{attr}='{http_prefix}"))
            .replace(&format!("{attr}=\"\x00H5S\x00"), &format!("{attr}=\"{scheme_prefix}"))
            .replace(&format!("{attr}='\x00H5S\x00"), &format!("{attr}='{scheme_prefix}"));
    }

    let shim = build_wechat_h5_shim(sid, scheme, authority);
    if let Some(idx) = rewritten.to_ascii_lowercase().find("<head>") {
        let insert_at = idx + "<head>".len();
        rewritten.insert_str(insert_at, &shim);
        rewritten
    } else if let Some(idx) = rewritten.to_ascii_lowercase().find("<head ")
        && let Some(end_head) = rewritten[idx..].find('>')
    {
        let insert_at = idx + end_head + 1;
        rewritten.insert_str(insert_at, &shim);
        rewritten
    } else {
        format!("{shim}{rewritten}")
    }
}

fn build_wechat_h5_shim(sid: &str, scheme: &str, authority: &str) -> String {
    let base_root = format!("/api/h5/s/{sid}");
    let origin_root = format!("/api/h5/s/{sid}/{scheme}/{authority}");
    format!(
        r#"<script>(function(){{
  var UA = {ua:?};
  var BASE = {base:?};
  var ORIGIN_ROOT = {origin_root:?};
  var CUR_SCHEME = {scheme:?};
  try {{
    Object.defineProperty(navigator, 'userAgent', {{ get: function() {{ return UA; }}, configurable: true }});
    Object.defineProperty(navigator, 'appVersion', {{ get: function() {{ return UA.slice(8); }}, configurable: true }});
  }} catch (_e) {{}}
  window.__wxjs_environment = 'browser';
  window.withoutIframe = true;
  if (!window.__wxWebEnv) {{
    window.__wxWebEnv = {{ getEnv: function() {{ return JSON.stringify({{ fontScale: 100 }}); }} }};
  }}

  function memStore() {{
    var d = Object.create(null);
    return {{
      getItem: function(k) {{ return Object.prototype.hasOwnProperty.call(d, k) ? d[k] : null; }},
      setItem: function(k, v) {{ d[String(k)] = String(v); }},
      removeItem: function(k) {{ delete d[k]; }},
      clear: function() {{ d = Object.create(null); }},
      key: function(i) {{ return Object.keys(d)[i] || null; }},
      get length() {{ return Object.keys(d).length; }}
    }};
  }}
  try {{ void window.localStorage.length; }} catch (_e) {{
    try {{ Object.defineProperty(window, 'localStorage', {{ value: memStore() }}); }} catch (_e2) {{}}
  }}
  try {{ void window.sessionStorage.length; }} catch (_e) {{
    try {{ Object.defineProperty(window, 'sessionStorage', {{ value: memStore() }}); }} catch (_e2) {{}}
  }}
  var cookieMem = '';
  try {{ void document.cookie; }} catch (_e) {{
    try {{
      Object.defineProperty(document, 'cookie', {{
        get: function() {{ return cookieMem; }},
        set: function(v) {{ cookieMem = String(v || '').split(';')[0] || ''; }}
      }});
    }} catch (_e2) {{}}
  }}
  if (window.history) {{
    ['pushState', 'replaceState'].forEach(function(fnName) {{
      var orig = window.history[fnName];
      if (typeof orig === 'function') {{
        window.history[fnName] = function() {{
          try {{ return orig.apply(this, arguments); }} catch (_e) {{ return undefined; }}
        }};
      }}
    }});
  }}

  function rewriteUrl(u) {{
    if (typeof u !== 'string' || !u) return u;
    if (u.indexOf(BASE + '/') === 0 || u.indexOf('data:') === 0 || u.indexOf('blob:') === 0 || u.indexOf('javascript:') === 0 || u.charAt(0) === '#') return u;
    if (u.indexOf('//') === 0) return BASE + '/' + CUR_SCHEME + '/' + u.slice(2);
    if (u.charAt(0) === '/') return ORIGIN_ROOT + u;
    var m = /^(https?):\/\/([^\/?#]+)(\/[^?#]*)?(\?[^#]*)?(#.*)?$/i.exec(u);
    if (m) return BASE + '/' + m[1].toLowerCase() + '/' + m[2] + (m[3] || '/') + (m[4] || '') + (m[5] || '');
    return u;
  }}

  if (window.fetch) {{
    var origFetch = window.fetch.bind(window);
    window.fetch = function(input, init) {{
      if (typeof input === 'string') return origFetch(rewriteUrl(input), init);
      if (typeof URL !== 'undefined' && input instanceof URL) return origFetch(rewriteUrl(input.href), init);
      if (input && typeof input.url === 'string') {{
        try {{ return origFetch(new Request(rewriteUrl(input.url), input), init); }} catch (_e) {{}}
      }}
      return origFetch(input, init);
    }};
  }}
  if (window.XMLHttpRequest) {{
    var origOpen = XMLHttpRequest.prototype.open;
    XMLHttpRequest.prototype.open = function(method, url) {{
      var args = Array.prototype.slice.call(arguments);
      args[1] = rewriteUrl(String(url || ''));
      return origOpen.apply(this, args);
    }};
  }}

  var origSetAttr = Element.prototype.setAttribute;
  Element.prototype.setAttribute = function(name, value) {{
    var n = String(name || '').toLowerCase();
    if ((n === 'src' || n === 'href' || n === 'action') && typeof value === 'string') {{
      return origSetAttr.call(this, name, rewriteUrl(value));
    }}
    return origSetAttr.apply(this, arguments);
  }};
  function hookProp(Proto, prop) {{
    if (!Proto) return;
    var desc = Object.getOwnPropertyDescriptor(Proto.prototype, prop);
    if (!desc || !desc.set || !desc.get || !desc.configurable) return;
    Object.defineProperty(Proto.prototype, prop, {{
      configurable: true,
      enumerable: desc.enumerable,
      get: function() {{ return desc.get.call(this); }},
      set: function(v) {{ desc.set.call(this, typeof v === 'string' ? rewriteUrl(v) : v); }}
    }});
  }}
  hookProp(window.HTMLScriptElement, 'src');
  hookProp(window.HTMLLinkElement, 'href');
  hookProp(window.HTMLImageElement, 'src');
  hookProp(window.HTMLAnchorElement, 'href');
  hookProp(window.HTMLFormElement, 'action');
  hookProp(window.HTMLIFrameElement, 'src');

  document.addEventListener('click', function(e) {{
    var el = e.target && e.target.closest ? e.target.closest('a[href]') : null;
    if (el) {{
      var raw = origSetAttr && el.getAttribute('href');
      if (raw) {{
        var rw = rewriteUrl(raw);
        if (rw !== raw) origSetAttr.call(el, 'href', rw);
      }}
    }}
  }}, true);
  document.addEventListener('submit', function(e) {{
    var f = e.target;
    if (f && f.getAttribute) {{
      var raw = f.getAttribute('action');
      if (raw) {{
        var rw = rewriteUrl(raw);
        if (rw !== raw) origSetAttr.call(f, 'action', rw);
      }}
    }}
  }}, true);

  function showPayNotice() {{
    var el = document.createElement('div');
    var lang = (navigator.language || '').toLowerCase();
    el.textContent = lang.indexOf('zh') === 0 ? '微信支付收银台需在手机微信客户端内完成' : 'WeChat Pay must be completed in the WeChat mobile app';
    el.style.cssText = 'position:fixed;top:16px;left:50%;transform:translateX(-50%);z-index:2147483647;background:rgba(20,20,24,0.92);color:#fff;padding:8px 16px;border-radius:999px;font-size:13px;box-shadow:0 4px 16px rgba(0,0,0,0.25);';
    document.body && document.body.appendChild(el);
    setTimeout(function() {{ el.remove(); }}, 2800);
  }}

  var listeners = Object.create(null);
  var bridge = {{
    invoke: function(api, _args, cb) {{
      var fn = typeof cb === 'function' ? cb : function() {{}};
      if (api === 'getBrandWCPayRequest') {{ showPayNotice(); setTimeout(function() {{ fn({{ err_msg: 'get_brand_wcpay_request:cancel' }}); }}, 60); return; }}
      if (api === 'getNetworkType') {{ setTimeout(function() {{ fn({{ err_msg: 'network_type:wifi' }}); }}, 0); return; }}
      if ((api === 'openUrlWithExtraWebview' || api === 'openUrlByExtBrowser') && _args && typeof _args.url === 'string' && _args.url) {{
        window.location.href = rewriteUrl(_args.url);
        setTimeout(function() {{ fn({{ err_msg: api + ':ok' }}); }}, 0);
        return;
      }}
      setTimeout(function() {{ fn({{ err_msg: api + ':ok' }}); }}, 0);
    }},
    call: function() {{}},
    on: function(ev, fn) {{ (listeners[ev] = listeners[ev] || []).push(fn); }},
    log: function() {{}}
  }};
  window.WeixinJSBridge = bridge;
  if (!window.wx) {{
    window.wx = {{
      config: function() {{}},
      ready: function(fn) {{ if (typeof fn === 'function') setTimeout(fn, 0); }},
      error: function() {{}},
      checkJsApi: function(o) {{ o && o.success && o.success({{ checkResult: {{}}, errMsg: 'checkJsApi:ok' }}); }},
      chooseWXPay: function(o) {{ showPayNotice(); o && o.cancel && o.cancel(); }},
      closeWindow: function() {{}},
      hideOptionMenu: function() {{}},
      showOptionMenu: function() {{}},
      hideAllNonBaseMenuItem: function() {{}}
    }};
  }}
  function hydrateMpArticle() {{
    try {{
      var jc = document.getElementById('js_content');
      if (jc) {{
        jc.style.visibility = 'visible';
        jc.style.opacity = '1';
      }}
      var imgs = document.querySelectorAll('img[data-src]');
      for (var i = 0; i < imgs.length; i++) {{
        var img = imgs[i];
        var ds = img.getAttribute('data-src');
        if (ds && (!img.getAttribute('src') || img.getAttribute('src').indexOf('data:image/svg') === 0 || img.getAttribute('src').indexOf('data:image/gif') === 0)) {{
          img.src = ds;
        }}
      }}
    }} catch (_e) {{}}
  }}
  function fireReady() {{
    try {{
      var ev = document.createEvent('Event');
      ev.initEvent('WeixinJSBridgeReady', false, false);
      document.dispatchEvent(ev);
    }} catch (_e) {{}}
    hydrateMpArticle();
    setTimeout(hydrateMpArticle, 600);
  }}
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', fireReady);
  else setTimeout(fireReady, 0);
}})();</script>"#,
        ua = WECHAT_H5_UA,
        base = base_root,
        origin_root = origin_root,
        scheme = scheme,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssrf_filter_blocks_private_loopback_and_local_hosts() {
        assert!(!is_public_ip("127.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("10.0.0.202".parse().unwrap()));
        assert!(!is_public_ip("192.168.1.1".parse().unwrap()));
        assert!(!is_public_ip("172.16.0.1".parse().unwrap()));
        assert!(!is_public_ip("169.254.169.254".parse().unwrap()));
        assert!(!is_public_ip("100.64.0.1".parse().unwrap()));
        assert!(!is_public_ip("::1".parse().unwrap()));
        assert!(!is_public_ip("::ffff:10.0.0.1".parse().unwrap()));
        assert!(is_public_ip("223.5.5.5".parse().unwrap()));
        assert!(is_forbidden_hostname("localhost"));
        assert!(is_forbidden_hostname("nas.local"));
        assert!(!is_forbidden_hostname("mp.weixin.qq.com"));
    }

    #[test]
    fn html_transform_rewrites_root_relative_and_injects_wechat_shim() {
        let html = r#"<html><head><link rel="stylesheet" href="/static/app.css"></head><body><script src="//cdn.example.com/v.js"></script></body></html>"#;
        let out = transform_wechat_h5_html(html, "sid123", "https", "hall.water.com");
        assert!(out.contains("MicroMessenger/8.0.50"));
        assert!(out.contains("WeixinJSBridge"));
        assert!(out.contains(r#"href="/api/h5/s/sid123/https/hall.water.com/static/app.css""#));
        assert!(out.contains(r#"src="/api/h5/s/sid123/https/cdn.example.com/v.js""#));

        let hash_url = reqwest::Url::parse("https://hall.water.com/h5/?code=abc#/pages/bill").unwrap();
        assert_eq!(
            to_proxy_path("sid123", &hash_url).as_deref(),
            Some("/api/h5/s/sid123/https/hall.water.com/h5/?code=abc#/pages/bill")
        );
    }

    #[tokio::test]
    async fn h5_sandbox_route_allows_same_origin_iframe_and_capability_sid_without_bearer() {
        let store = Arc::new(
            bridge_storage::sqlite::SqliteStore::connect("sqlite::memory:")
                .await
                .unwrap(),
        );
        let wx = Arc::new(wechat_pad::WechatPadClient::new("http://127.0.0.1:9", None).unwrap());
        let state = WebUiState::new(store, wx, Some("secret-token".into()), None, None);
        let sid = "a".repeat(64);
        let now_ms = chrono::Utc::now().timestamp_millis();
        state
            .h5_sessions
            .write()
            .unwrap()
            .insert(sid.clone(), H5SandboxSession::new(now_ms, "example.com", vec![], &[]));

        let app = crate::build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let client = reqwest::Client::new();

        // 1. Without Authorization header, `/api/h5/s/{sid}/...` must NOT be blocked by WebUI Bearer middleware
        //    (blocks SSRF to 127.0.0.1 with 403 Forbidden from `proxy_inner` instead of 401 Unauthorized)
        //    AND must emit `Content-Security-Policy: frame-ancestors 'self'` so the iframe can render!
        let resp = client
            .get(format!("http://{addr}/api/h5/s/{sid}/http/127.0.0.1/test"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::FORBIDDEN);
        assert_eq!(
            resp.headers()
                .get(reqwest::header::CONTENT_SECURITY_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("frame-ancestors 'self'")
        );

        // 2. Normal WebUI API routes still enforce Bearer auth and `frame-ancestors 'none'`.
        let normal_resp = client
            .get(format!("http://{addr}/api/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(normal_resp.status(), reqwest::StatusCode::UNAUTHORIZED);
        let normal_csp = normal_resp
            .headers()
            .get(reqwest::header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(normal_csp.contains("frame-ancestors 'none'"));
        assert!(normal_csp.contains("frame-src 'self'"));
    }
}

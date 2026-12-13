use super::*;
use crate::{MaybePeerAddr, constant_time_eq};

fn internal_auth_headers(state: &WebUiState) -> HeaderMap {
    let mut h = HeaderMap::new();
    if let Some(tok) = state.auth_token.as_deref()
        && let Ok(val) = HeaderValue::from_str(&format!("Bearer {tok}"))
    {
        h.insert(header::AUTHORIZATION, val);
    }
    h
}

fn parse_strict_limit(args: &Value, default: i64, max: i64) -> Result<i64, String> {
    match args.get("limit") {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_i64()
            .filter(|n| (1..=max).contains(n))
            .ok_or_else(|| "invalidRequest".to_string()),
    }
}

fn parse_optional_bool(args: &Value, key: &str, default: bool) -> Result<bool, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_bool().ok_or_else(|| "invalidRequest".to_string()),
    }
}

fn parse_optional_nonneg_i64(args: &Value, key: &str) -> Result<Option<i64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_i64()
            .filter(|n| *n >= 0)
            .map(Some)
            .ok_or_else(|| "invalidRequest".to_string()),
    }
}

/// Normalizes a message object for MCP output:
/// - Always maps legacy `"chat_histroy"` typo -> `"chat_history"` (leaving WebUI untouched).
/// - Always ensures local readable `"time"` accompanies `"timestamp"`.
/// - When `compact` is true (MCP default), strips null/default WebUI-only fields (`revoke*`,
///   `telegram*`, `senderHasAvatar`, `bodyFormat`, etc.) to save 70%+ context tokens.
fn normalize_mcp_message(mut msg: Value, compact: bool, include_wx_id: bool) -> Value {
    let Some(map) = msg.as_object_mut() else {
        return msg;
    };
    if map.get("type").and_then(Value::as_str) == Some("chat_histroy") {
        map.insert("type".into(), json!("chat_history"));
    }
    if map.get("time").is_none_or(Value::is_null)
        && let Some(ts) = map.get("timestamp").and_then(Value::as_i64)
        && let Some(iso) = bridge_core::format_local_time_iso(ts)
    {
        map.insert("time".into(), json!(iso));
    }
    if !compact {
        return msg;
    }
    let mut out = serde_json::Map::new();
    if let Some(v) = map.get("id") {
        out.insert("id".into(), v.clone());
    }
    if include_wx_id
        && let Some(v) = map.get("wxId").filter(|v| !v.is_null())
    {
        out.insert("wxId".into(), v.clone());
    }
    if let Some(v) = map.get("time").filter(|v| !v.is_null()) {
        out.insert("time".into(), v.clone());
    }
    if let Some(v) = map.get("timestamp") {
        out.insert("timestamp".into(), v.clone());
    }
    if let Some(v) = map.get("direction").filter(|v| !v.is_null()) {
        out.insert("direction".into(), v.clone());
    }
    if let Some(v) = map.get("senderId").filter(|v| !v.is_null()) {
        out.insert("senderId".into(), v.clone());
    }
    if let Some(v) = map
        .get("senderName")
        .filter(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.is_empty()))
        .or_else(|| map.get("senderDisplayName").filter(|v| !v.is_null()))
    {
        out.insert("senderName".into(), v.clone());
    }
    if let Some(v) = map.get("type").filter(|v| !v.is_null()) {
        out.insert("type".into(), v.clone());
    }
    if let Some(v) = map.get("body").filter(|v| !v.is_null()) {
        out.insert("body".into(), v.clone());
    }
    if let Some(v) = map.get("details").filter(|v| !v.is_null()) {
        out.insert("details".into(), v.clone());
    }
    if let Some(v) = map.get("attachmentId").filter(|v| !v.is_null()) {
        out.insert("attachmentId".into(), v.clone());
    }
    if let Some(v) = map.get("transcript").filter(|v| !v.is_null()) {
        out.insert("transcript".into(), v.clone());
    }
    if let Some(v) = map.get("transcriptAttachments").filter(|v| !v.is_null()) {
        out.insert("transcriptAttachments".into(), v.clone());
    }
    if let Some(rs) = map
        .get("revokeStatus")
        .and_then(Value::as_str)
        .filter(|s| *s != "none" && !s.is_empty())
    {
        out.insert("revokeStatus".into(), json!(rs));
    }
    if let Some(st) = map
        .get("status")
        .and_then(Value::as_str)
        .filter(|s| !matches!(*s, "received" | "submitted"))
    {
        out.insert("status".into(), json!(st));
    }
    Value::Object(out)
}

fn normalize_mcp_conversation(mut conv: Value, compact: bool) -> Value {
    let Some(map) = conv.as_object_mut() else {
        return conv;
    };
    if let Some(ts) = map
        .get("lastTimestamp")
        .or_else(|| map.get("lastActiveAt"))
        .and_then(Value::as_i64)
        && let Some(iso) = bridge_core::format_local_time_iso(ts)
    {
        map.insert("lastTime".into(), json!(iso));
    }
    if !compact {
        return conv;
    }
    map.retain(|k, v| {
        !v.is_null()
            && !matches!(
                k.as_str(),
                "hasAvatar" | "avatar" | "avatarUrl" | "smallHeadImgUrl" | "bigHeadImgUrl"
            )
            && !v.as_str().is_some_and(|s| s.is_empty())
    });
    conv
}

fn valid_transcript_path(p: &str) -> bool {
    if p == "root" {
        return true;
    }
    if p.is_empty() || p.len() > 80 {
        return false;
    }
    let parts: Vec<&str> = p.split('.').collect();
    parts.len() <= 6
        && parts
            .iter()
            .all(|seg| !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit()))
}

fn valid_transcript_item_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

async fn as_json(resp: Response) -> Result<Value, String> {
    let ok = resp.status().is_success();
    let bytes = axum::body::to_bytes(resp.into_body(), 16 * 1024 * 1024)
        .await
        .map_err(|_| "responseTooLarge")?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| "invalidResponse")?;
    if ok {
        Ok(v)
    } else {
        Err(v["error"].as_str().unwrap_or("operationFailed").to_string())
    }
}

pub(crate) async fn legacy_send(
    state: &WebUiState,
    wx_id: String,
    text: String,
    at: String,
    request_id: Option<String>,
) -> Response {
    let result = submit(
        state,
        V6SendMessageBody {
            wx_id,
            text: Some(text),
            at,
            request_id,
            ..Default::default()
        },
    )
    .await;
    if !result.status().is_success() {
        return result;
    }
    match as_json(result).await {
        Ok(v) => {
            let Some(id) = v["id"].as_i64() else {
                return error(StatusCode::INTERNAL_SERVER_ERROR, "invalidResult");
            };
            match state.store.get_inbox_message(id).await {
                Ok(Some(m)) => {
                    Json(json!({"ok":v["status"]=="submitted","message":m})).into_response()
                }
                _ => error(StatusCode::INTERNAL_SERVER_ERROR, "messageMissing"),
            }
        }
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "invalidResult"),
    }
}

pub(crate) struct Center(pub(crate) Arc<WebUiState>);
#[async_trait::async_trait]
impl bridge_mcp::MessageCenter for Center {
    async fn invoke(&self, name: &str, args: &Value) -> Result<Value, String> {
        let s = &self.0;
        let wx = args
            .get("wxId")
            .or_else(|| args.get("wxid"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let query = args["query"].as_str().map(str::to_owned);
        let offset = match args.get("offset") {
            None | Some(Value::Null) => 0usize,
            Some(v) => v
                .as_u64()
                .filter(|n| *n <= 10000)
                .map(|n| n as usize)
                .ok_or_else(|| "invalidRequest".to_string())?,
        };
        let msg_id = || {
            args["messageId"]
                .as_i64()
                .filter(|id| *id > 0)
                .ok_or("invalidMessageId")
        };
        let req_id = || {
            args["requestId"]
                .as_str()
                .filter(|id| is_valid_request_id(id))
                .ok_or("invalidRequestId")
        };
        // The MCP transport has already authenticated this call and checked tool scope.
        // Pass only the server's Bearer credential into the existing typed endpoint handlers.
        let auth = || Query(TokenOnly { token: None });
        let st = || State(s.clone());
        let h = internal_auth_headers(s);
        match name {
            "wechat_status" => {
                let mut v = as_json(handle_messages_status(st(), h, auth()).await).await?;
                v["logged_in"] = v["wechatOnline"].clone();
                v["wxid"] = v["wechat"]["wxid"].clone();
                v["nickname"] = v["wechat"]["nickname"].clone();
                Ok(v)
            }
            "wechat_search_contacts" | "wechat_list_conversations" => {
                let recent = name == "wechat_list_conversations";
                let limit = parse_strict_limit(args, if recent { 20 } else { 50 }, 100)?;
                let compact = if recent {
                    parse_optional_bool(args, "compact", true)?
                } else {
                    false
                };
                let kind = if recent {
                    Some("recent".into())
                } else {
                    args["kind"].as_str().map(str::to_owned)
                };
                let mut page = as_json(
                    handle_v6_contacts(
                        st(),
                        h,
                        Query(V6ContactsQuery {
                            q: query,
                            kind,
                            offset: Some(offset),
                            limit: Some(limit as usize),
                            order: None,
                            token: None,
                        }),
                    )
                    .await,
                )
                .await?;
                page["offset"] =
                    json!(offset + page["contacts"].as_array().map(Vec::len).unwrap_or(0));
                if recent {
                    let convs = page
                        .as_object_mut()
                        .and_then(|m| m.remove("contacts"))
                        .and_then(|v| v.as_array().cloned())
                        .unwrap_or_default()
                        .into_iter()
                        .map(|c| normalize_mcp_conversation(c, compact))
                        .collect::<Vec<_>>();
                    page["conversations"] = json!(convs);
                }
                Ok(page)
            }
            "wechat_get_group_members" if wx.ends_with("@chatroom") => {
                let mut page = as_json(
                    handle_group_members(
                        st(),
                        h,
                        Query(MembersQuery {
                            wx_id: wx.into(),
                            q: query,
                            offset: Some(offset),
                            refresh: args["refresh"].as_bool(),
                            token: None,
                        }),
                    )
                    .await,
                )
                .await?;
                page["offset"] =
                    json!(offset + page["members"].as_array().map(Vec::len).unwrap_or(0));
                Ok(page)
            }
            "wechat_read_messages" if !wx.is_empty() => {
                let limit = parse_strict_limit(args, 20, 100)?;
                let before = parse_optional_nonneg_i64(args, "before")?.filter(|&b| b > 0);
                let after = parse_optional_nonneg_i64(args, "after")?.filter(|&a| a > 0);
                if before.is_some() && after.is_some() {
                    return Err("invalidRequest".into());
                }
                let compact = parse_optional_bool(args, "compact", true)?;
                let mentions_me = parse_optional_bool(args, "mentionsMe", false)?;
                let fetch_limit = if mentions_me { 200 } else { limit };
                let mut page = as_json(
                    handle_v6_messages_get(
                        st(),
                        h,
                        Query(V6MessagesQuery {
                            wx_id: Some(wx.into()),
                            before,
                            after,
                            limit: Some(fetch_limit),
                            q: query,
                            token: None,
                        }),
                    )
                    .await,
                )
                .await?;
                let raw_msgs = page
                    .get("messages")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut filtered: Vec<Value> = if mentions_me {
                    raw_msgs
                        .into_iter()
                        .filter(|m| {
                            m.pointer("/details/mentions/mentionsMe")
                                .and_then(Value::as_bool)
                                == Some(true)
                        })
                        .collect()
                } else {
                    raw_msgs
                };
                if mentions_me && filtered.len() > limit as usize {
                    if after.is_some() {
                        filtered.truncate(limit as usize);
                    } else {
                        let start = filtered.len() - limit as usize;
                        filtered = filtered.split_off(start);
                    }
                    page["hasMore"] = json!(true);
                }
                if mentions_me {
                    let next_before = filtered
                        .first()
                        .and_then(|m| m.get("id"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let next_after = filtered
                        .last()
                        .and_then(|m| m.get("id"))
                        .and_then(Value::as_i64)
                        .unwrap_or(after.unwrap_or(0));
                    page["before"] = json!(next_before);
                    page["after"] = json!(next_after);
                }
                let normalized: Vec<Value> = filtered
                    .into_iter()
                    .map(|m| normalize_mcp_message(m, compact, false))
                    .collect();
                page["messages"] = json!(normalized);
                Ok(page)
            }
            "wechat_get_new_messages" => {
                let limit = parse_strict_limit(args, 20, 100)?;
                let compact = parse_optional_bool(args, "compact", true)?;
                let max = s.store.latest_inbox_id().await.map_err(|_| "readFailed")?;
                let mut cursor = match args.get("cursor") {
                    None | Some(Value::Null) => max,
                    Some(n) => {
                        let v = n.as_i64().filter(|n| *n >= 0).ok_or("invalidCursor")?;
                        if v > max {
                            return Err("cursorAhead".into());
                        }
                        v
                    }
                };
                let mut raw_rows = Vec::new();
                let mut next = max;
                'pages: while cursor < max {
                    let rows = s
                        .store
                        .list_tracked_after(cursor, 200)
                        .await
                        .map_err(|_| "readFailed")?;
                    if rows.is_empty() {
                        break;
                    }
                    for m in rows {
                        if m.id > max {
                            break 'pages;
                        }
                        cursor = m.id;
                        if m.direction != "incoming" || (!wx.is_empty() && m.wxid != wx) {
                            continue;
                        }
                        if raw_rows.len() == limit as usize {
                            next = cursor - 1;
                            break 'pages;
                        }
                        raw_rows.push(m);
                    }
                }
                let (_, wechat_online, self_wxid) =
                    load_message_format_context(s, &raw_rows).await;
                let fmt_ctx = MessageFormatCtx {
                    known_avatars: None,
                    wechat_online,
                    self_wxid: self_wxid.as_deref(),
                };
                let include_wx = wx.is_empty();
                let messages: Vec<Value> = raw_rows
                    .into_iter()
                    .map(|m| {
                        normalize_mcp_message(
                            inbox_to_chat_message_with_ctx(m, &fmt_ctx),
                            compact,
                            include_wx,
                        )
                    })
                    .collect();
                Ok(json!({"messages":messages,"cursor":next,"hasMore":next<max}))
            }
            "wechat_get_send_status" => {
                let row = s
                    .store
                    .find_inbox_by_request(req_id()?)
                    .await
                    .map_err(|_| "readFailed")?
                    .filter(|m| m.hidden == 0)
                    .ok_or("messageMissing")?;
                Ok(inbox_to_chat_message(row))
            }
            "wechat_send_text" | "wechat_send_media" => {
                let mut req: V6SendMessageBody =
                    serde_json::from_value(args.clone()).map_err(|_| "invalidRequest")?;
                if name == "wechat_send_media" && req.attachment_id.is_none()
                    || name == "wechat_send_text" && req.attachment_id.is_some()
                {
                    return Err("invalidRequest".into());
                }
                if req.reply_to_id.is_some_and(|id| id < 1) {
                    return Err("invalidRequest".into());
                }
                if req
                    .mentions
                    .as_ref()
                    .is_some_and(|m| m.member_ids.len() > 20)
                {
                    return Err("invalidMentions".into());
                }
                req.request_id = Some(req_id()?.into());
                let mut v = as_json(submit(s, req).await).await?;
                v["ok"] = json!(v["status"] == "submitted");
                v["wxid"] = json!(wx);
                v["new_msg_id"] = v["remoteId"].clone();
                Ok(v)
            }
            "wechat_revoke_message" if args["confirm"] == true => {
                req_id()?;
                as_json(
                    handle_message_revoke(
                        st(),
                        h,
                        AxumPath(msg_id()?),
                        auth(),
                        Json(RevokeBody {
                            request_id: req_id()?.into(),
                            confirm: true,
                            confirm_uncertain: args["confirmUncertain"].as_bool().unwrap_or(false),
                        }),
                    )
                    .await,
                )
                .await
            }

            "wechat_download_attachment" => {
                let id = AxumPath(msg_id()?);
                let mut value = match (args["path"].as_str(), args["itemId"].as_str()) {
                    (None, None) => {
                        as_json(handle_media_message(st(), h, id, auth()).await).await?
                    }
                    (Some(path), Some(item))
                        if valid_transcript_path(path) && valid_transcript_item_id(item) =>
                    {
                        as_json(
                            handle_media_transcript(
                                st(),
                                h,
                                id,
                                Query(TranscriptMediaQuery {
                                    path: Some(path.into()),
                                    id: item.into(),
                                    token: None,
                                }),
                            )
                            .await,
                        )
                        .await?
                    }
                    _ => return Err("invalidTranscriptReference".into()),
                };
                value["downloadPath"] = json!(format!(
                    "/mcp/media/{}",
                    value["id"].as_str().ok_or("mediaMissing")?
                ));
                Ok(value)
            }
            _ => Err("invalidRequest".into()),
        }
    }
    async fn upload(
        &self,
        name: Option<String>,
        kind: Option<String>,
        body: axum::body::Bytes,
    ) -> Response {
        let mut h = internal_auth_headers(&self.0);
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        handle_media_upload(
            State(self.0.clone()),
            h,
            Query(UploadMediaQuery {
                name,
                kind,
                token: None,
            }),
            body,
        )
        .await
    }
    async fn media(&self, id: String) -> Response {
        if uuid::Uuid::parse_str(&id).is_err()
            && !(id.starts_with("tr-")
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
        {
            return StatusCode::NOT_FOUND.into_response();
        }
        let mut resp = handle_media_by_id(
            State(self.0.clone()),
            internal_auth_headers(&self.0),
            AxumPath(id),
            Query(TokenOnly { token: None }),
        )
        .await;
        if resp.status().is_success() {
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            if let Some(cd) = resp
                .headers()
                .get(header::CONTENT_DISPOSITION)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.replacen("inline;", "attachment;", 1))
                && let Ok(val) = HeaderValue::from_str(&cd)
            {
                resp.headers_mut().insert(header::CONTENT_DISPOSITION, val);
            }
        }
        resp
    }
}

pub(super) async fn open_auth(
    s: &WebUiState,
    h: &HeaderMap,
    peer_key: &str,
) -> Result<(), Response> {
    crate::check_origin(h)?;
    let key = h
        .get("x-api-key")
        .and_then(|h| h.to_str().ok())
        .or_else(|| {
            h.get(header::AUTHORIZATION)
                .and_then(|h| h.to_str().ok()?.strip_prefix("Bearer "))
        })
        .unwrap_or("")
        .trim();
    let expected = crate::v6_setting(s.store.as_ref(), "OPEN_API_KEY")
        .await
        .map_err(internal_err)?;
    let expected_open_ok = expected
        .as_deref()
        .filter(|k| k.len() >= 16)
        .is_some_and(|k| constant_time_eq(k.as_bytes(), key.as_bytes()));
    let expected_auth_ok = !key.is_empty()
        && s.auth_token
            .as_deref()
            .filter(|k| !k.is_empty())
            .is_some_and(|k| constant_time_eq(k.as_bytes(), key.as_bytes()));
    if expected_open_ok || expected_auth_ok {
        Ok(())
    } else {
        if let Some(limit_resp) = crate::record_auth_failure_or_limit(s, peer_key) {
            return Err(limit_resp);
        }
        Err(error(StatusCode::UNAUTHORIZED, "unauthorized"))
    }
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Official {
    q: String,
    #[serde(alias = "wxId", alias = "wxid")]
    username: String,
    name: String,
    limit: Option<i64>,
    after_id: i64,
    since: i64,
    direction: String,
    #[serde(alias = "text", alias = "body")]
    message: String,
    request_id: Option<String>,
    wait_reply_ms: u64,
}
fn is_official(c: &bridge_core::Contact, hints: &std::collections::HashSet<String>) -> bool {
    is_valid_gh_username(&c.wxid)
        && !c.wxid.ends_with("@openim")
        && (bridge_core::is_official_verify_flag(c.verify_flag) == Some(true)
            || (c.verify_flag.is_none() && hints.contains(&c.wxid)))
}
async fn load_official_hints(s: &WebUiState) -> std::collections::HashSet<String> {
    s.store
        .list_kv_prefix("active-topic:")
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(k, v)| {
            (v.trim() == "official")
                .then(|| k.strip_prefix("active-topic:").map(str::to_string))
                .flatten()
        })
        .collect()
}
fn is_valid_gh_username(u: &str) -> bool {
    u.starts_with("gh_")
        && u.len() >= 6
        && u.len() <= 64
        && u.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
async fn resolve(s: &WebUiState, q: &Official) -> Result<bridge_core::Contact, Response> {
    let hints = load_official_hints(s).await;
    if !q.username.trim().is_empty() {
        let u = q.username.trim();
        if !is_valid_gh_username(u) {
            return Err(error(StatusCode::BAD_REQUEST, "invalidOfficialUsername"));
        }
        if let Some(c) = s.store.get_contact(u).await.map_err(internal_err)? {
            if is_official(&c, &hints) || c.verify_flag.is_none() {
                return Ok(c);
            }
            return Err(error(StatusCode::NOT_FOUND, "officialNotFound"));
        }
        return Ok(bridge_core::Contact {
            wxid: u.to_string(),
            nickname: u.to_string(),
            remark: String::new(),
            alias: String::new(),
            avatar_url: String::new(),
            verify_flag: Some(8),
            kind: bridge_core::ContactKind::Official,
            updated_at: Utc::now().timestamp(),
        });
    }
    let name = q.name.trim();
    if name.is_empty() {
        return Err(error(StatusCode::BAD_REQUEST, "invalidRequest"));
    }
    if name.chars().count() > 100 {
        return Err(error(StatusCode::BAD_REQUEST, "invalidRequest"));
    }
    let needle = name.to_lowercase();
    let matches = s
        .store
        .list_contacts(Some(name), 10001)
        .await
        .map_err(internal_err)?
        .into_iter()
        .filter(|c| is_official(c, &hints))
        .filter(|c| {
            [c.nickname.as_str(), c.display_name(), &c.wxid]
                .iter()
                .any(|v| v.to_lowercase().contains(&needle))
        })
        .collect::<Vec<_>>();
    let mut exact = matches.iter().filter(|c| {
        c.nickname.to_lowercase() == needle || c.display_name().to_lowercase() == needle
    });
    if let Some(c) = exact.next()
        && exact.next().is_none()
    {
        return Ok(c.clone());
    }
    match matches.len() {
        0 => Err(error(StatusCode::NOT_FOUND, "officialNotFound")),
        1 => Ok(matches.into_iter().next().unwrap()),
        _ => {
            let candidates: Vec<Value> = matches
                .into_iter()
                .take(10)
                .map(|c| {
                    json!({
                        "username": c.wxid,
                        "name": c.display_name(),
                        "nickname": c.nickname,
                    })
                })
                .collect();
            Err((
                StatusCode::CONFLICT,
                Json(json!({ "error": "officialAmbiguous", "candidates": candidates })),
            )
                .into_response())
        }
    }
}
pub(super) async fn open_accounts(
    State(s): State<Arc<WebUiState>>,
    MaybePeerAddr(peer): MaybePeerAddr,
    h: HeaderMap,
    Query(q): Query<Official>,
) -> Result<Json<Value>, Response> {
    let peer_key = peer
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|| "unknown".into());
    open_auth(&s, &h, &peer_key).await?;
    let limit = q.limit.unwrap_or(20);
    if q.q.chars().count() > 100 || !(1..=100).contains(&limit) {
        return Err(error(StatusCode::BAD_REQUEST, "invalidRequest"));
    }
    let hints = load_official_hints(&s).await;
    let accounts=s.store.list_contacts(Some(q.q.trim()),10000).await.map_err(internal_err)?.into_iter().filter(|c| is_official(c, &hints))
        .take(limit as usize).map(|c|json!({"username":c.wxid,"name":c.display_name(),"nickname":c.nickname,"alias":c.alias})).collect::<Vec<_>>();
    Ok(Json(
        json!({"ok":true,"total":accounts.len(),"accounts":accounts}),
    ))
}
async fn messages(s: &WebUiState, wx: &str, q: &Official) -> Result<Vec<Value>, Response> {
    let dir_lower = q.direction.trim().to_ascii_lowercase();
    let dir = match dir_lower.as_str() {
        "" | "all" => None,
        "in" | "incoming" => Some("in"),
        "out" | "outgoing" => Some("out"),
        _ => return Err(error(StatusCode::BAD_REQUEST, "invalidRequest")),
    };
    if q.since < 0 || q.after_id < 0 {
        return Err(error(StatusCode::BAD_REQUEST, "invalidRequest"));
    }
    let mut rows = vec![];
    for m in s
        .store
        .list_inbox_messages(wx, None, 200)
        .await
        .map_err(internal_err)?
    {
        let d = if m.direction == "incoming" {
            "in"
        } else {
            "out"
        };
        let timestamp = if m.timestamp > 100_000_000_000 {
            m.timestamp
        } else {
            m.timestamp.saturating_mul(1000)
        };
        let since = if q.since > 100_000_000_000 {
            q.since
        } else {
            q.since.saturating_mul(1000)
        };
        let created = chrono::DateTime::<Utc>::from_timestamp_millis(timestamp)
            .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
        if m.id > q.after_id && timestamp >= since && dir.is_none_or(|v| v == d) {
            rows.push(json!({"direction":d,"id":m.id,"type":m.msg_type.as_deref().unwrap_or("text"),"text":m.body,"body":m.body,"timestamp":m.timestamp,"createdAt":created,"newMsgId":m.remote_id}));
        }
    }
    rows.drain(
        ..rows
            .len()
            .saturating_sub(q.limit.unwrap_or(20).clamp(1, 50) as usize),
    );
    Ok(rows)
}
pub(super) async fn open_messages(
    State(s): State<Arc<WebUiState>>,
    MaybePeerAddr(peer): MaybePeerAddr,
    h: HeaderMap,
    Query(q): Query<Official>,
) -> Result<Json<Value>, Response> {
    let peer_key = peer
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|| "unknown".into());
    open_auth(&s, &h, &peer_key).await?;
    let c = resolve(&s, &q).await?;
    let rows = messages(&s, &c.wxid, &q).await?;
    Ok(Json(
        json!({"ok":true,"username":c.wxid,"name":c.display_name(),"messages":rows}),
    ))
}
pub(super) async fn open_send(
    State(s): State<Arc<WebUiState>>,
    MaybePeerAddr(peer): MaybePeerAddr,
    h: HeaderMap,
    Json(q): Json<Official>,
) -> Result<Json<Value>, Response> {
    let peer_key = peer
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|| "unknown".into());
    open_auth(&s, &h, &peer_key).await?;
    if q.message.trim().is_empty() || q.message.chars().count() > 2000 {
        return Err(error(StatusCode::BAD_REQUEST, "invalidRequest"));
    }
    let c = resolve(&s, &q).await?;
    let after_id = s.store.latest_inbox_id().await.map_err(internal_err)?;
    let resp = submit_with_options(
        &s,
        V6SendMessageBody {
            wx_id: c.wxid.clone(),
            request_id: q.request_id,
            text: Some(q.message.clone()),
            ..Default::default()
        },
        true,
    )
    .await;
    if !resp.status().is_success() {
        return Err(resp);
    }
    let result = as_json(resp)
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "invalidResult"))?;
    let confirmed = result["status"] == "submitted";
    if !confirmed {
        return Err(error(StatusCode::BAD_GATEWAY, "sendFailed"));
    }
    let mut replies = vec![];
    let end =
        tokio::time::Instant::now() + std::time::Duration::from_millis(q.wait_reply_ms.min(30000));
    while replies.is_empty() && tokio::time::Instant::now() < end {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        replies = messages(
            &s,
            &c.wxid,
            &Official {
                after_id,
                direction: "in".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
    }
    // Wait a 600ms settle window after first reply to collect multi-bubble auto-replies (`v6:WechatOfficialFollowService.ts:349-354`).
    if !replies.is_empty() {
        let now = tokio::time::Instant::now();
        let settle = std::time::Duration::from_millis(600).min(end.saturating_duration_since(now));
        if !settle.is_zero() {
            tokio::time::sleep(settle).await;
            if let Ok(more) = messages(
                &s,
                &c.wxid,
                &Official {
                    after_id,
                    direction: "in".into(),
                    ..Default::default()
                },
            )
            .await
                && !more.is_empty()
            {
                replies = more;
            }
        }
    }
    Ok(Json(
        json!({"ok":true,"username":c.wxid,"name":c.display_name(),"message":q.message,"requestId":result["requestId"],"status":result["status"],"sent":true,"newMsgId":result["remoteId"],"replies":replies}),
    ))
}

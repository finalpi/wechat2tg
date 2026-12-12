use super::*;

pub(super) async fn handle_media_red_packet(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(Some(msg)) = state.store.get_inbox_message(id).await else {
        return error(StatusCode::NOT_FOUND, "coverUnavailable");
    };
    if msg.hidden != 0 || msg.revoke_status.as_deref() == Some("revoked") {
        return error(StatusCode::NOT_FOUND, "coverUnavailable");
    }
    let Some(xml) = extract_source_xml(msg.source.as_deref()) else {
        return error(StatusCode::NOT_FOUND, "coverUnavailable");
    };
    let Some(rp) = bridge_core::parse_red_packet_xml(&xml) else {
        return error(StatusCode::NOT_FOUND, "coverUnavailable");
    };
    let Some(cover_url) = rp.cover_url else {
        return error(StatusCode::NOT_FOUND, "coverUnavailable");
    };
    match fetch_allowed_image_bytes(&cover_url, true).await {
        Ok((bytes, ct)) if !bytes.is_empty() => {
            let mut resp = bytes.into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            resp
        }
        _ => error(StatusCode::NOT_FOUND, "coverUnavailable"),
    }
}

pub(super) async fn handle_red_packet_info(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(Some(msg)) = state.store.get_inbox_message(id).await else {
        return error(StatusCode::NOT_FOUND, "redPacketUnavailable");
    };
    if msg.hidden != 0
        || msg.revoke_status.as_deref() == Some("revoked")
        || msg.msg_type.as_deref() != Some("red_packet")
    {
        return error(StatusCode::NOT_FOUND, "redPacketUnavailable");
    }
    if msg.direction == "outgoing" && !msg.wxid.ends_with("@chatroom") {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    }
    let Some(xml) = extract_source_xml(msg.source.as_deref()) else {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    };
    let Some(rp) = bridge_core::parse_red_packet_xml(&xml) else {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    };
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    if !red_packet_owned_by_account(msg.source.as_deref(), &session.wxid) {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    }
    if !rp.send_id.is_empty()
        && let Some(resp_obj) =
            resolve_stored_red_packet_state(state.store.as_ref(), &session.wxid, &rp.send_id).await
    {
        return Json(resp_obj).into_response();
    }
    if rp.is_wecom() {
        return error(StatusCode::CONFLICT, "wecomGroup");
    }
    if !rp.is_claimable() {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    }
    let token = uuid::Uuid::new_v4().simple().to_string();
    let now = Utc::now().timestamp();
    let expires_at = now + 120;
    {
        let mut map = state.red_packet_confirmations.write().await;
        map.retain(|_, (_, _, exp)| *exp >= now);
        if map.len() > 2048 {
            map.clear();
        }
        map.insert(token.clone(), (id, session.wxid.clone(), expires_at));
    }
    Json(json!({
        "state": "ready",
        "canOpen": true,
        "confirmation": token,
    }))
    .into_response()
}

pub(super) fn red_packet_owned_by_account(source: Option<&str>, self_wxid: &str) -> bool {
    // Strictly fail CLOSED when source metadata is missing, malformed, or lacks account match
    // (`v6:src/webui/red-packets.ts:2-8`).
    let Some(raw) = source else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    let extract = |k: &str| {
        val.get(k)
            .and_then(|v| {
                v.as_str()
                    .or_else(|| v.get("string").and_then(Value::as_str))
            })
            .unwrap_or("")
            .trim()
    };
    let self_tag = extract("SelfWxid");
    if !self_tag.is_empty() {
        return self_tag == self_wxid;
    }
    let from = extract("FromUserName");
    let to = extract("ToUserName");
    if from.is_empty() && to.is_empty() {
        return false;
    }
    from == self_wxid || to == self_wxid
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RedPacketOpenBody {
    #[serde(default)]
    confirm: bool,
    #[serde(default)]
    confirmation: String,
}

pub(super) async fn handle_red_packet_open(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
    raw_body: axum::body::Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let body: RedPacketOpenBody = match serde_json::from_slice(&raw_body) {
        Ok(b) => b,
        Err(_) => return error(StatusCode::BAD_REQUEST, "invalidRequest"),
    };
    let conf = body.confirmation.trim();
    let valid_conf_hex = conf.len() == 32
        && conf
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !body.confirm || !valid_conf_hex {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let Ok(Some(msg)) = state.store.get_inbox_message(id).await else {
        return error(StatusCode::NOT_FOUND, "redPacketUnavailable");
    };
    if msg.hidden != 0
        || msg.revoke_status.as_deref() == Some("revoked")
        || msg.msg_type.as_deref() != Some("red_packet")
        || (msg.direction == "outgoing" && !msg.wxid.ends_with("@chatroom"))
        || !red_packet_owned_by_account(msg.source.as_deref(), &session.wxid)
    {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    }
    let Some(xml) = extract_source_xml(msg.source.as_deref()) else {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    };
    let Some(rp) = bridge_core::parse_red_packet_xml(&xml) else {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    };
    if rp.is_wecom() {
        return error(StatusCode::CONFLICT, "wecomGroup");
    }
    if !rp.is_claimable() {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    }
    let key = format!("packet:{}:{}", session.wxid, rp.send_id);
    let state_kv_key = format!("rp-state:{}:{}", session.wxid, rp.send_id);
    if !rp.send_id.is_empty()
        && let Some(resp_obj) =
            resolve_stored_red_packet_state(state.store.as_ref(), &session.wxid, &rp.send_id).await
    {
        return Json(resp_obj).into_response();
    }
    let now = Utc::now().timestamp();
    let valid = {
        let mut map = state.red_packet_confirmations.write().await;
        matches!(
            map.remove(conf),
            Some((msg_id, acct, exp)) if msg_id == id && acct == session.wxid && now <= exp
        )
    };
    if !valid {
        return error(StatusCode::CONFLICT, "redPacketConfirmationExpired");
    }
    if rp.send_id.is_empty()
        || !matches!(
            state.store.reserve_send(&key, &msg.wxid).await,
            Ok(bridge_storage::SendReservation::Fresh)
        )
    {
        return Json(json!({"state":"unknown","canOpen":false})).into_response();
    }
    let owner_id = resolve_red_packet_owner_id(&state).await;
    // Persist `'opening'` state BEFORE calling Pad so a crash mid-open can never
    // allow duplicate opening in either `rs` or `v6` (`v6:RedPacketService.ts:132,196`).
    let opening_payload = json!({
        "state": "opening",
        "canOpen": false,
        "conversation": msg.wxid,
        "remoteId": msg.remote_id.as_deref().unwrap_or(""),
        "updatedAt": Utc::now().timestamp_millis(),
    });
    let _ = state
        .store
        .set_kv(&state_kv_key, &opening_payload.to_string())
        .await;
    let _ = state
        .store
        .upsert_v6_red_packet_state(
            &session.wxid,
            &rp.send_id,
            &msg.wxid,
            msg.remote_id.as_deref().unwrap_or(""),
            owner_id,
            "opening",
            None,
            None,
        )
        .await;
    let (v6_state, v6_amount, v6_reason, payload) = match state
        .wx
        .open_hong_bao(&session.wxid, &xml, &msg.wxid, &rp.send_id, &rp.scene_id)
        .await
    {
        wechat_pad::RedPacketOpenOutcome::Received { amount_fen } => (
            "received",
            Some(amount_fen),
            None,
            json!({
                "state": "received",
                "canOpen": false,
                "amountFen": amount_fen,
            }),
        ),
        wechat_pad::RedPacketOpenOutcome::Unavailable { reason } => (
            "unavailable",
            None,
            Some(reason),
            json!({
                "state": "unavailable",
                "canOpen": false,
                "reason": reason,
            }),
        ),
        wechat_pad::RedPacketOpenOutcome::Unknown => (
            "unknown",
            None,
            None,
            json!({
                "state": "unknown",
                "canOpen": false,
            }),
        ),
    };
    let mut persisted_kv = payload.clone();
    persisted_kv["conversation"] = json!(msg.wxid);
    persisted_kv["remoteId"] = json!(msg.remote_id.as_deref().unwrap_or(""));
    persisted_kv["updatedAt"] = json!(Utc::now().timestamp_millis());
    let _ = state
        .store
        .set_kv(&state_kv_key, &persisted_kv.to_string())
        .await;
    let _ = state
        .store
        .upsert_v6_red_packet_state(
            &session.wxid,
            &rp.send_id,
            &msg.wxid,
            msg.remote_id.as_deref().unwrap_or(""),
            owner_id,
            v6_state,
            v6_amount,
            v6_reason,
        )
        .await;
    let _ = state.store.complete_send(&key, "processed").await;
    Json(payload).into_response()
}

pub(super) fn project_red_packet_public_state(parsed: &Value) -> Value {
    let st = parsed
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let mut out = json!({ "state": st, "canOpen": st == "ready" });
    if st == "received"
        && let Some(amt) = parsed
            .get("amountFen")
            .or_else(|| parsed.get("amount"))
            .and_then(Value::as_i64)
    {
        out["amountFen"] = json!(amt);
    }
    if let Some(reason) = parsed.get("reason").and_then(Value::as_str)
        && !reason.is_empty()
    {
        out["reason"] = json!(reason);
    }
    out
}

/// Resolves authoritative stored red-packet state across both Rust `app_kv` (`rp-state:*`)
/// and shared `red_packets` table so newer `v6` terminal states are never shadowed by stale `app_kv`.
pub(super) async fn resolve_stored_red_packet_state(
    store: &dyn bridge_storage::BridgeStore,
    account: &str,
    send_id: &str,
) -> Option<Value> {
    let kv_val = store
        .get_kv(&format!("rp-state:{account}:{send_id}"))
        .await
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let tbl_val = store
        .get_v6_red_packet_state(account, send_id)
        .await
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| v.get("state").and_then(Value::as_str) != Some("ready"));

    let rank = |v: &Value| -> (u8, i64) {
        let st = v.get("state").and_then(Value::as_str).unwrap_or("unknown");
        let prio = match st {
            "received" => 3,
            "unavailable" => 2,
            _ => 1,
        };
        let ts = v
            .get("updatedAt")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        (prio, ts)
    };

    match (kv_val, tbl_val) {
        (Some(kv), Some(tbl)) => {
            let (kp, kt) = rank(&kv);
            let (tp, tt) = rank(&tbl);
            // Terminal `received` wins over `unknown`; otherwise prefer newer `updatedAt`, breaking ties toward `red_packets`.
            let chosen = if tp > kp || (tp == kp && tt >= kt) {
                tbl
            } else {
                kv
            };
            Some(project_red_packet_public_state(&chosen))
        }
        (Some(kv), None) => Some(project_red_packet_public_state(&kv)),
        (None, Some(tbl)) => Some(project_red_packet_public_state(&tbl)),
        (None, None) => None,
    }
}

pub(super) async fn resolve_red_packet_owner_id(state: &WebUiState) -> i64 {
    if let Some(id) = state
        .telegram
        .as_ref()
        .and_then(|tg| tg.mini_app_owner_id())
        .filter(|&id| id > 0)
    {
        return id;
    }
    state
        .store
        .get_v6_bot_config()
        .await
        .ok()
        .flatten()
        .map(|c| c.chat_id)
        .filter(|&id| id > 0)
        .unwrap_or(0)
}


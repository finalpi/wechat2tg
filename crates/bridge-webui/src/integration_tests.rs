use super::*;
use axum::routing::post;
use bridge_core::{AccountSession, Contact, ContactKind};
use bridge_storage::sqlite::SqliteStore;
use reqwest::Client;
use std::sync::atomic::{AtomicUsize, Ordering};

async fn listen(router: Router) -> Result<String> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Ok(format!("http://{addr}"))
}

async fn setup() -> Result<(Arc<WebUiState>, Arc<AtomicUsize>, Client)> {
    let store: Arc<dyn BridgeStore> = Arc::new(SqliteStore::connect("sqlite::memory:").await?);
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let mock=Router::new().route("/api/Msg/SendTxt",post(move|Json(body):Json<Value>|async move{
        let n=seen.fetch_add(1,Ordering::SeqCst);
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        let data=if body["Content"]=="no-receipt"{json!({})}else{json!({"List":[{"ClientMsgId":3,"NewMsgId":100+n,"CreateTime":Utc::now().timestamp()}]})};
        Json(json!({"Code":0,"Success":true,"Data":data}))
    }));
    let wx = Arc::new(WechatPadClient::new(
        format!("{}/api", listen(mock).await?),
        None,
    )?);
    store
        .save_session(&AccountSession {
            wxid: "wx_me".into(),
            nickname: "me".into(),
            device_id: String::new(),
            device_name: String::new(),
            device_type: "ipad".into(),
            updated_at: 0,
        })
        .await?;
    store
        .set_app_setting("mcp-token", "write-mcp-test-token")
        .await?;
    store
        .set_app_setting("mcp-read-token", "readonly-test-token")
        .await?;
    let state = WebUiState::new(store, wx, Some("web-test-session-token".into()), None, None);
    Ok((state, count, Client::builder().no_proxy().build()?))
}

#[tokio::test]
async fn auth_is_durable_and_missing_tokens_fail_closed() -> Result<()> {
    let (s, _, _) = setup().await?;
    let a = resolve_auth_token(None, s.store.as_ref()).await.unwrap();
    assert_eq!(
        Some(a.clone()),
        resolve_auth_token(None, s.store.as_ref()).await
    );
    assert!(a.len() >= 16);
    assert!(
        resolve_auth_token(Some("short".into()), s.store.as_ref())
            .await
            .is_none()
    );
    let empty = WebUiState::new(s.store.clone(), s.wx.clone(), None, None, None);
    assert!(check_auth(&empty, &HeaderMap::new(), None).is_err());
    Ok(())
}

#[tokio::test]
async fn retries_across_web_and_mcp_share_one_pad_call() -> Result<()> {
    let (s, count, c) = setup().await?;
    let url = listen(build_router(s.clone())).await?;
    let post = |msg: &str, id: &str| {
        c.post(format!("{url}/api/messages"))
            .bearer_auth("web-test-session-token")
            .json(&json!({"wxId":"target","text":msg,"requestId":id}))
            .send()
    };
    let id = "retry-cross-web-01234";
    let (a, b) = tokio::join!(post("hello", id), post("hello", id));
    let (a, b) = (a?, b?);
    assert!(a.status().is_success() || b.status().is_success());
    let sent = post("hello", id).await?.json::<Value>().await?;
    assert_eq!(sent["status"], "submitted");
    assert_eq!(sent["remoteId"], "100");
    assert_eq!(post("changed", id).await?.status(), StatusCode::CONFLICT);
    let mcp = |token: &str, name: &str, args: Value| {
        c.post(format!("{url}/mcp")).bearer_auth(token)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}})).send()
    };
    let args = json!({"wxId":"target","text":"hello","requestId":id});
    let ro = mcp("readonly-test-token", "wechat_send_text", args.clone())
        .await?
        .json::<Value>()
        .await?;
    assert!(ro["error"].is_object());
    let rw = mcp("write-mcp-test-token", "wechat_send_text", args)
        .await?
        .json::<Value>()
        .await?;
    let replay: Value = serde_json::from_str(rw["result"]["content"][0]["text"].as_str().unwrap())?;
    assert_eq!(replay["id"], sent["id"]);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let unknown = post("no-receipt", "other-request-id")
        .await?
        .json::<Value>()
        .await?;
    assert_eq!(unknown["status"], "unknown");
    assert_eq!(
        post("no-receipt", "other-request-id")
            .await?
            .json::<Value>()
            .await?["status"],
        "unknown"
    );
    assert_eq!(count.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
async fn config_is_redacted_and_stale_revision_is_rejected() -> Result<()> {
    let (s, _, client) = setup().await?;
    s.store
        .set_app_setting("ai-api-key", "secret-never-shown")
        .await?;
    let url = listen(build_router(s)).await?;
    let get = || {
        client
            .get(format!("{url}/api/config"))
            .bearer_auth("web-test-session-token")
            .send()
    };
    let snap = get().await?.json::<Value>().await?;
    assert!(!snap.to_string().contains("secret-never-shown"));
    let patch = || {
        client
            .patch(format!("{url}/api/config"))
            .bearer_auth("web-test-session-token")
            .json(&json!({"values":{"aiContextLimit":32},"revision":snap["revision"]}))
            .send()
    };
    let updated = patch().await?.json::<Value>().await?;
    assert_eq!(updated["values"]["aiContextLimit"], 32);
    assert_eq!(
        updated["revision"],
        get().await?.json::<Value>().await?["revision"]
    );
    assert_eq!(patch().await?.status(), StatusCode::CONFLICT);
    Ok(())
}

#[tokio::test]
async fn official_api_rejects_nonofficial_and_ambiguous_names() -> Result<()> {
    let (s, count, c) = setup().await?;
    for (id, flag) in [("a", 8), ("b", 8), ("gh_private", 0)] {
        s.store
            .upsert_contact(&Contact {
                wxid: id.into(),
                nickname: "same".into(),
                remark: String::new(),
                alias: String::new(),
                avatar_url: String::new(),
                verify_flag: Some(flag),
                kind: ContactKind::Personal,
                updated_at: 0,
            })
            .await?;
    }
    let url = format!("{}/api/open/official", listen(build_router(s)).await?);
    assert_eq!(
        c.get(format!("{url}/accounts")).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    let accounts = c
        .get(format!("{url}/accounts"))
        .header("x-api-key", "web-test-session-token")
        .send()
        .await?
        .json::<Value>()
        .await?;
    assert_eq!(accounts["total"], 2);
    for (body, status) in [
        (json!({"name":"same","message":"hi"}), StatusCode::CONFLICT),
        (
            json!({"username":"gh_private","message":"hi"}),
            StatusCode::NOT_FOUND,
        ),
    ] {
        assert_eq!(
            c.post(format!("{url}/send"))
                .bearer_auth("web-test-session-token")
                .json(&body)
                .send()
                .await?
                .status(),
            status
        );
    }
    assert_eq!(count.load(Ordering::SeqCst), 0);
    Ok(())
}
#[tokio::test]
async fn templates_and_telegram_scopes_match_console_contract() -> Result<()> {
    let (s, _, c) = setup().await?;
    let tg = Arc::new(super::tests::MockTgPort);
    let state = WebUiState::new(
        s.store.clone(),
        s.wx.clone(),
        s.auth_token.clone(),
        None,
        Some(tg),
    );
    s.store
        .upsert_binding(&bridge_core::Binding {
            wxid: "r@chatroom".into(),
            tg_chat_id: -918,
            tg_topic_id: Some(77),
            title: "work".into(),
            is_room: true,
            enabled: true,
            forward_others: false,
            avatar_hash: String::new(),
            updated_at: 0,
        })
        .await?;
    let url = listen(build_router(state)).await?;
    let auth = "web-test-session-token";
    let req = || c.get(format!("{url}/api/config")).bearer_auth(auth).send();
    let snapshot = req().await?.json::<Value>().await?;
    assert_eq!(
        snapshot["templateDefaults"]["MESSAGE_DISPLAY"],
        "#[identity]#[br]#[body]"
    );
    let patch = |body: &str| {
        c.patch(format!("{url}/api/config")).bearer_auth(auth)
        .json(&json!({"source":"environment","revision":snapshot["revision"],"values":{"MESSAGE_DISPLAY":body}})).send()
    };
    if std::env::var("MESSAGE_DISPLAY").is_err() {
        assert_eq!(
            patch("#[identity]").await?.status(),
            StatusCode::BAD_REQUEST
        );
        assert!(patch("#[body]").await?.status().is_success());
        assert_eq!(
            req().await?.json::<Value>().await?["values"]["MESSAGE_DISPLAY"],
            "#[body]"
        );
    }
    let meta = c
        .get(format!("{url}/api/automation"))
        .bearer_auth(auth)
        .send()
        .await?
        .json::<Value>()
        .await?;
    assert!(
        meta["scopes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|scope| scope["source"] == "telegram"
                && scope["groupId"] == "-918"
                && scope["topicId"] == "77")
    );
    Ok(())
}

#[tokio::test]
async fn incremental_read_starts_now_and_paginates_visible_incoming_messages() -> Result<()> {
    use bridge_mcp::MessageCenter;
    let (s, _, _) = setup().await?;
    let center = v6_api::Center(s.clone());
    let add = |body: &str, direction: &str| InboxMessage {
        id: 0,
        wxid: "room".into(),
        request_id: None,
        remote_id: None,
        sender_id: None,
        sender_name: None,
        body: body.into(),
        direction: direction.into(),
        msg_type: Some("text".into()),
        status: "received".into(),
        timestamp: 1,
        attachment_id: None,
        telegram_status: Some("failed".into()),
        source: None,
        details: None,
        body_format: None,
        hidden: 0,
        revoke_status: None,
        revoked_at: None,
    };
    s.store
        .insert_inbox_message(&add("old", "incoming"))
        .await?;
    let call = async |args: Value| {
        center
            .invoke("wechat_get_new_messages", &args)
            .await
            .unwrap()
    };
    let start = call(json!({})).await;
    assert_eq!(start["messages"], json!([]));
    for (body, dir) in [
        ("skip", "outgoing"),
        ("one", "incoming"),
        ("two", "incoming"),
    ] {
        s.store.insert_inbox_message(&add(body, dir)).await?;
    }
    let one = call(json!({"cursor":start["cursor"],"limit":1})).await;
    assert_eq!(one["messages"][0]["body"], "one");
    assert_eq!(one["hasMore"], true);
    let two = call(json!({"cursor":one["cursor"],"limit":1})).await;
    assert_eq!(two["messages"][0]["body"], "two");
    assert_eq!(two["hasMore"], false);
    Ok(())
}

#[tokio::test]
#[ignore = "requires npm run build in webui"]
async fn built_frontend_and_assets_served_by_rust() -> Result<()> {
    let (s, _, c) = setup().await?;
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../webui/dist");
    assert!(dist.join("index.html").is_file());
    let state = WebUiState::new(
        s.store.clone(),
        s.wx.clone(),
        s.auth_token.clone(),
        Some(dist),
        None,
    );
    let url = listen(build_router(state)).await?;
    let html = c.get(&url).send().await?.error_for_status()?.text().await?;
    for ext in [".js", ".css"] {
        let path = html
            .split('"')
            .find(|p| p.ends_with(ext) && p.starts_with("/assets/"))
            .expect("built asset");
        let response = c
            .get(format!("{url}{path}"))
            .send()
            .await?
            .error_for_status()?;
        assert!(
            !response.headers()["content-type"]
                .to_str()?
                .contains("text/html")
        );
        assert!(response.bytes().await?.len() > 1000);
    }
    Ok(())
}

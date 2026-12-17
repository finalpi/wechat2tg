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
        .upsert_contact(&Contact {
            wxid: "target".into(),
            nickname: "Target".into(),
            remark: String::new(),
            alias: String::new(),
            avatar_url: String::new(),
            verify_flag: Some(0),
            kind: ContactKind::Personal,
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
    assert_eq!(ro["result"]["isError"], json!(true));
    assert_eq!(
        ro["result"]["content"][0]["text"],
        json!("{\"error\":\"readOnlyToken\"}")
    );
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
    // Standalone WebUI (`telegram: None`) must reject runtime config writes (`503 runtimeUnavailable`).
    let standalone_url = listen(build_router(s.clone())).await?;
    let standalone_snap = client
        .get(format!("{standalone_url}/api/config"))
        .bearer_auth("web-test-session-token")
        .send()
        .await?
        .json::<Value>()
        .await?;
    assert_eq!(standalone_snap["runtimeAvailable"], false);
    assert_eq!(
        client
            .patch(format!("{standalone_url}/api/config"))
            .bearer_auth("web-test-session-token")
            .json(&json!({"values":{"aiContextLimit":32},"revision":standalone_snap["revision"]}))
            .send()
            .await?
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );

    // Coexist mode with attached Telegram runtime permits runtime config updates & checks revision.
    let tg: Arc<dyn TelegramBridgePort> = Arc::new(super::tests::MockTgPort);
    let coexist = WebUiState::new(
        s.store.clone(),
        s.wx.clone(),
        s.auth_token.clone(),
        None,
        Some(tg),
    );
    let url = listen(build_router(coexist)).await?;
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
    for (id, flag) in [
        ("gh_alpha1", 8),
        ("gh_beta2", 8),
        ("non_gh_verified", 8),
        ("gh_private", 0),
    ] {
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
        (
            json!({"username":"non_gh_verified","message":"hi"}),
            StatusCode::BAD_REQUEST,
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
        revoke_telegram_status: None,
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

#[tokio::test]
async fn v6_documents_override_old_rows_without_exposing_embedded_secrets() -> Result<()> {
    let (s, _, client) = setup().await?;
    let db = &s.store;
    db.set_app_setting("environment",&json!({"AI_MODEL":"legacy-ai","AI_API_KEY":"legacy-secret-key","OPEN_API_KEY":"v6-compatibility-test","CONTACT_MESSAGE_GROUP":"old-format","PROXY_PASSWORD":"private-proxy"}).to_string()).await?;
    db.set_app_setting("mcp",&json!({"enabled":false,"write":"rotated-write-token","read":"rotated-read-token","endpoint":"https://example.invalid/mcp","scriptPath":"/opt/wechat-mcp.cjs"}).to_string()).await?;
    let url = listen(build_router(s.clone())).await?;
    let auth = "web-test-session-token";
    let read = async |path: &str| -> Result<Value> {
        Ok(client
            .get(format!("{url}/api/{path}"))
            .bearer_auth(auth)
            .send()
            .await?
            .json()
            .await?)
    };
    let config = read("config").await?;
    assert_eq!(config["values"]["CONTACT_MESSAGE_GROUP"], "old-format");
    assert_eq!(config["values"]["AI_MODEL"], "legacy-ai");
    // Legacy v6 default templates upgrade cleanly while preserving custom values like "old-format".
    let legacy_doc = json!({
        "CONTACT_MESSAGE_GROUP": r#"<b><a href="https://wx.invalid">#[alias_first]</a></b>#[ · <code>member_tag</code>]"#,
        "ROOM_MESSAGE_GROUP": r#"<b><a href="https://wx.invalid">#[alias_first]</a></b>#[ · <code>member_tag</code>]"#,
        "OFFICIAL_MESSAGE_GROUP": r#"<b><a href="https://wx.invalid">#[name]</a></b>"#,
        "AI_MODEL": "legacy-ai"
    });
    db.set_app_setting("environment", &legacy_doc.to_string()).await?;
    assert!(crate::migrate_legacy_message_templates(db.as_ref()).await?);
    let upgraded: Value = serde_json::from_str(&db.get_app_setting("environment").await?.unwrap())?;
    assert_eq!(upgraded["CONTACT_MESSAGE_GROUP"], "");
    assert_eq!(
        upgraded["ROOM_MESSAGE_GROUP"],
        r#"<a href="https://wx.invalid">#[wechat_name]</a>"#
    );
    assert_eq!(
        upgraded["OFFICIAL_MESSAGE_GROUP"],
        r#"<a href="https://wx.invalid">#[name]</a>"#
    );
    assert!(!crate::migrate_legacy_message_templates(db.as_ref()).await?);
    // Restore original test document for remaining assertions
    db.set_app_setting("environment",&json!({"AI_MODEL":"legacy-ai","AI_API_KEY":"legacy-secret-key","OPEN_API_KEY":"v6-compatibility-test","CONTACT_MESSAGE_GROUP":"old-format","PROXY_PASSWORD":"private-proxy"}).to_string()).await?;
    for data in [read("settings").await?, config.clone()] {
        let raw = data.to_string();
        for secret in [
            "legacy-secret-key",
            "private-proxy",
            "rotated-write-token",
            "rotated-read-token",
            "v6-compatibility-test",
        ] {
            assert!(!raw.contains(secret));
        }
    }
    let patch=client.patch(format!("{url}/api/config")).bearer_auth(auth)
        .json(&json!({"revision":config["revision"],"values":{"AI_MODEL":"new-ai","MESSAGE_DISPLAY":"#[body]"}})).send().await?;
    assert!(patch.status().is_success());
    let saved: Value = serde_json::from_str(&db.get_app_setting("environment").await?.unwrap())?;
    assert_eq!(saved["PROXY_PASSWORD"], "private-proxy");
    assert_eq!(saved["AI_MODEL"], "new-ai");
    let rpc = |token: &str| {
        client
            .post(format!("{url}/mcp"))
            .bearer_auth(token)
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
            .send()
    };
    assert_eq!(
        rpc("rotated-read-token").await?.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let meta = read("mcp/settings").await?;
    let patch = client
        .patch(format!("{url}/api/mcp/settings"))
        .bearer_auth(auth)
        .json(&json!({"revision":meta["revision"],"enabled":true}))
        .send()
        .await?;
    assert!(patch.status().is_success());
    assert_eq!(
        rpc("write-mcp-test-token").await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(rpc("rotated-read-token").await?.status(), StatusCode::OK);
    let rotate = |revision: &Value, value: &str| {
        client
            .post(format!("{url}/api/mcp/token"))
            .bearer_auth(auth)
            .json(&json!({"revision":revision,"action":"replace","role":"read","token":value}))
            .send()
    };
    assert_eq!(
        rotate(&meta["revision"], "fresh-read-only-value")
            .await?
            .status(),
        StatusCode::CONFLICT
    );
    let fresh = read("mcp/settings").await?;
    assert_eq!(
        rotate(&fresh["revision"], "rotated-write-token")
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert!(
        rotate(&fresh["revision"], "fresh-read-only-value")
            .await?
            .status()
            .is_success()
    );
    assert_eq!(
        rpc("rotated-read-token").await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(rpc("fresh-read-only-value").await?.status(), StatusCode::OK);
    let doc: Value = serde_json::from_str(&db.get_app_setting("mcp").await?.unwrap())?;
    assert_eq!(doc["read"], "fresh-read-only-value");
    Ok(())
}

#[tokio::test]
async fn directory_cursors_and_cached_official_menu() -> Result<()> {
    let (s, _, client) = setup().await?;
    for i in 0..5 {
        s.store
            .upsert_contact(&Contact {
                wxid: format!("gh_{i}"),
                nickname: format!("Account {i}"),
                remark: String::new(),
                alias: String::new(),
                avatar_url: String::new(),
                verify_flag: Some(8),
                kind: ContactKind::Personal,
                updated_at: 0,
            })
            .await?;
    }
    s.store.set_app_setting("official-menu:gh_0", &json!({"buttons":[{"name":"Docs","kind":"url","url":"https://example.invalid/","private":"unused"}]}).to_string()).await?;
    let url = listen(build_router(s)).await?;
    let read = async |path: &str| -> Result<Value> {
        Ok(client
            .get(format!("{url}/api/{path}"))
            .bearer_auth("web-test-session-token")
            .send()
            .await?
            .json()
            .await?)
    };
    let first = read("contacts?order=letter&kind=official&limit=2").await?;
    let second = read("contacts?order=letter&kind=official&limit=2&offset=2").await?;
    assert_eq!(first["offset"], 2);
    assert_eq!(second["offset"], 4);
    assert_ne!(first["contacts"][0]["wxId"], second["contacts"][0]["wxId"]);
    assert_eq!(second["contacts"][0]["indexLetter"], "A");
    let menu = read("contacts/menu?wxId=gh_0").await?;
    assert_eq!(menu["menu"]["buttons"][0]["name"], "Docs");
    assert!(!menu.to_string().contains("unused"));
    Ok(())
}

#[tokio::test]
async fn expired_mini_app_session_stops_existing_sse() -> Result<()> {
    let (s, _, client) = setup().await?;
    let (token, _) = s.issue_mini_app_session();
    let url = listen(build_router(s.clone())).await?;
    let mut resp = client
        .get(format!("{url}/api/messages/events"))
        .bearer_auth(&token)
        .send()
        .await?;
    let first = resp.chunk().await?.unwrap();
    assert!(String::from_utf8_lossy(&first).contains("ready"));
    s.revoke_mini_app_session(&token);
    s.publish_event(WebUiEvent::StatusChanged {
        wechat_logged_in: false,
    });
    let next = tokio::time::timeout(std::time::Duration::from_secs(2), resp.chunk())
        .await??
        .unwrap();
    assert!(String::from_utf8_lossy(&next).contains("auth-expired"));
    Ok(())
}

#[tokio::test]
async fn telegram_display_reads_scoped_v6_document_and_updates_it() -> Result<()> {
    let (s, _, _) = setup().await?;
    let cfg = BotRuntimeConfig {
        chat_id: 23,
        bot_id: 19,
        ..Default::default()
    };
    s.store.save_v6_bot_config(&cfg).await?;
    let store = s.store.as_ref();
    store.set_app_setting("telegram-display-v1",r#"{"version":1,"botId":19,"ownerId":23,"global":"compatible","chats":{"-55":"enhanced"}}"#).await?;
    let mut doc = display_policy(store).await?;
    assert_eq!(doc["global"], "compatible");
    doc["global"] = json!("auto");
    save_display_policy(store, &doc).await?;
    let saved: Value = serde_json::from_str(
        &store
            .get_app_setting("telegram-display:19:23")
            .await?
            .unwrap(),
    )?;
    assert_eq!(saved["chats"]["-55"], "enhanced");
    assert_eq!(display_policy(store).await?["global"], "auto");
    Ok(())
}

fn incoming(text: &str, remote: u64, delivery: &str) -> InboxMessage {
    InboxMessage {
        id: 0,
        request_id: None,
        wxid: "target".into(),
        remote_id: Some(remote.to_string()),
        sender_id: Some("sender".into()),
        sender_name: Some("Alice".into()),
        body: text.into(),
        direction: "incoming".into(),
        msg_type: Some("text".into()),
        status: "received".into(),
        timestamp: remote as i64,
        attachment_id: None,
        telegram_status: Some(delivery.into()),
        source: None,
        details: None,
        body_format: None,
        hidden: 0,
        revoke_status: None,
        revoked_at: None,
        revoke_telegram_status: None,
    }
}

#[tokio::test]
async fn search_paginates_matches_and_updates_respect_the_filter() -> Result<()> {
    let (s, _, client) = setup().await?;
    let db = &s.store;
    let first = db
        .insert_inbox_message(&incoming("needle A", 101, "failed"))
        .await?;
    let second = db
        .insert_inbox_message(&incoming("needle B", 102, "failed"))
        .await?;
    let latest = db
        .insert_inbox_message(&incoming("other", 103, "failed"))
        .await?;
    let url = listen(build_router(s)).await?;
    let read = async |q: &str| -> Result<Value> {
        Ok(client
            .get(format!("{url}/api/messages{q}"))
            .bearer_auth("web-test-session-token")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    };
    let page = read("?wxId=target&q=needle&limit=1").await?;
    assert_eq!(page["messages"][0]["id"], second);
    assert_eq!(page["hasMore"], true);
    let older = read(&format!("?wxId=target&q=needle&limit=1&before={second}")).await?;
    assert_eq!(older["messages"][0]["id"], first);
    let updates = read(&format!(
        "/updates?wxId=target&q=needle&ids={first},{latest}"
    ))
    .await?;
    assert_eq!(updates["messages"].as_array().unwrap().len(), 1);
    let around = read("/locate?wxId=target&remoteId=102").await?;
    assert_eq!(around["targetId"], second);
    assert_eq!(around["messages"].as_array().unwrap().len(), 3);
    Ok(())
}

#[tokio::test]
async fn manual_sync_requires_explicit_confirmation_and_keeps_one_outbox_item() -> Result<()> {
    let (s, _, client) = setup().await?;
    let db = s.store.clone();
    db.upsert_binding(&bridge_core::Binding {
        wxid: "target".into(),
        tg_chat_id: -901,
        tg_topic_id: None,
        title: "chat".into(),
        is_room: false,
        enabled: true,
        forward_others: false,
        avatar_hash: String::new(),
        updated_at: 0,
    })
    .await?;
    let state = WebUiState::new(
        db.clone(),
        s.wx.clone(),
        s.auth_token.clone(),
        None,
        Some(Arc::new(super::tests::MockTgPort)),
    );
    let id = db
        .insert_inbox_message(&incoming("pending", 9999, "unknown"))
        .await?;
    let url = listen(build_router(state)).await?;
    let post = |confirmed: bool| {
        client
            .post(format!("{url}/api/messages/{id}/sync"))
            .bearer_auth("web-test-session-token")
            .json(&json!({"confirm":confirmed}))
            .send()
    };
    let rejected = post(false).await?;
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    assert_eq!(rejected.json::<Value>().await?["error"], "syncUncertain");
    assert!(
        db.claim_due_outbox(Utc::now().timestamp(), 10)
            .await?
            .is_empty()
    );
    assert_eq!(post(true).await?.status(), StatusCode::ACCEPTED);
    assert_eq!(post(true).await?.status(), StatusCode::CONFLICT);
    let deliveries = db.claim_due_outbox(Utc::now().timestamp() + 5, 10).await?;
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].wx_msg_id, "9999");
    Ok(())
}

struct SwitchingPort(std::sync::atomic::AtomicI64);
#[async_trait]
impl TelegramBridgePort for SwitchingPort {
    async fn status(&self) -> TelegramBridgeStatus {
        super::tests::MockTgPort.status().await
    }
    fn mini_app_owner_id(&self) -> Option<i64> {
        Some(self.0.load(Ordering::SeqCst))
    }
    async fn probe_custom_emoji(&self) -> Result<bool> {
        Ok(true)
    }
    fn polling_health(&self) -> Value {
        json!({"state":"retrying","healthy":false,"consecutiveFailures":3})
    }
}
#[tokio::test]
async fn mini_app_rejects_previous_owner_and_probe_requires_confirmation() -> Result<()> {
    let (s, _, client) = setup().await?;
    let port = Arc::new(SwitchingPort(std::sync::atomic::AtomicI64::new(100)));
    let state = WebUiState::new(
        s.store.clone(),
        s.wx.clone(),
        s.auth_token.clone(),
        None,
        Some(port.clone()),
    );
    let (session, _) = state.issue_mini_app_session();
    assert!(state.verify_mini_app_session(&session));
    port.0.store(200, Ordering::SeqCst);
    assert!(!state.verify_mini_app_session(&session));
    // P0-3: When Telegram is attached and live owner is unavailable (<=0), fail closed!
    port.0.store(0, Ordering::SeqCst);
    assert!(!state.verify_mini_app_session(&session));
    assert!(normalize_mini_app_url("https://mini.example/").is_some());
    assert!(normalize_mini_app_url("https://mini.example/a/..").is_none());
    assert!(normalize_mini_app_url("https://user@mini.example/").is_none());
    assert!(normalize_mini_app_url("https://mini.example\\").is_none());
    let url = listen(build_router(state)).await?;
    let auth = "web-test-session-token";
    let status = client
        .get(format!("{url}/api/messages/status"))
        .bearer_auth(auth)
        .send()
        .await?
        .json::<Value>()
        .await?;
    assert_eq!(status["telegramOnline"], false);
    assert_eq!(status["telegramPolling"]["consecutiveFailures"], 3);
    let probe = |flag: bool| {
        client
            .post(format!("{url}/api/telegram/emoji-capability"))
            .bearer_auth(auth)
            .json(&json!({"confirm":flag}))
            .send()
    };
    assert_eq!(probe(false).await?.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        probe(true).await?.json::<Value>().await?["state"],
        "supported"
    );
    assert_eq!(probe(true).await?.status(), StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

#[test]
fn legacy_file_receipts_use_original_window_and_hide_expired_actions() {
    let mut row = incoming("old file", 2023, "synced");
    row.direction = "outgoing".into();
    row.status = "submitted".into();
    row.msg_type = Some("file".into());
    row.timestamp = Utc::now().timestamp() - 600;
    row.source = Some(
        json!({"MsgType":49,"AppType":6,"CreateTime":row.timestamp,"ClientMsgId":"12345"})
            .to_string(),
    );
    let file = super::v6_api::inbox_to_chat_message(row.clone());
    assert_eq!(file["revokeWindowSeconds"], 10800);
    assert_eq!(file["canRevoke"], true);
    row.source =
        Some(json!({"MsgType":1,"CreateTime":row.timestamp,"ClientMsgId":12345}).to_string());
    let text = super::v6_api::inbox_to_chat_message(row);
    assert_eq!(text["canRevoke"], false);
}

#[tokio::test]
async fn mcp_read_compact_after_mentions_and_status_nickname() -> Result<()> {
    use bridge_mcp::MessageCenter;
    let (s, _, _) = setup().await?;
    // Clear session nickname and seed self contact to verify status nickname backfill.
    s.store
        .save_session(&AccountSession {
            wxid: "wxid_self".into(),
            nickname: String::new(),
            device_type: "ipad".into(),
            device_id: "d".into(),
            device_name: "n".into(),
            updated_at: 1,
        })
        .await?;
    s.store
        .upsert_contact(&Contact {
            wxid: "wxid_self".into(),
            nickname: "自用昵称".into(),
            remark: String::new(),
            alias: String::new(),
            avatar_url: String::new(),
            verify_flag: Some(0),
            kind: ContactKind::Personal,
            updated_at: 1,
        })
        .await?;

    let room = "10086@chatroom";
    let mut m1 = incoming("第一条普通消息", 1797133000, "synced");
    m1.wxid = room.into();
    m1.sender_id = Some("wxid_other".into());
    m1.sender_name = Some("同事甲".into());
    let id1 = s.store.insert_inbox_message(&m1).await?;

    let mut m2 = incoming("@我 看一下这条", 1797133055, "synced");
    m2.wxid = room.into();
    m2.sender_id = Some("wxid_other".into());
    m2.sender_name = Some("同事甲".into());
    m2.source = Some(
        json!({
            "MsgSource": "<msgsource><atuserlist>wxid_self,wxid_third</atuserlist></msgsource>",
            "SelfWxid": "wxid_self",
        })
        .to_string(),
    );
    let id2 = s.store.insert_inbox_message(&m2).await?;

    let mut m3 = incoming("群聊的聊天记录", 1797133099, "synced");
    m3.wxid = room.into();
    m3.msg_type = Some("chat_histroy".into());
    m3.sender_id = Some("wxid_other".into());
    let id3 = s.store.insert_inbox_message(&m3).await?;

    let center = v6_api::Center(s.clone());
    // 1. wechat_status backfills non-empty nickname from cached contact.
    let status = center.invoke("wechat_status", &json!({})).await.unwrap();
    assert_eq!(status["nickname"], "自用昵称");
    assert_eq!(status["wechat"]["nickname"], "自用昵称");

    // 2. wechat_read_messages defaults to compact=true, normalizes chat_histroy -> chat_history,
    //    adds readable `time`, derives structured `details.mentions`, and supports `limit` + `after`.
    let latest2 = center
        .invoke("wechat_read_messages", &json!({"wxId": room, "limit": 2}))
        .await
        .unwrap();
    let msgs = latest2["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["id"], id2);
    assert_eq!(msgs[1]["id"], id3);
    assert_eq!(msgs[1]["type"], "chat_history");
    assert!(msgs[0]["time"].as_str().unwrap_or("").contains('T'));
    assert!(msgs[0].get("revokeWindowSeconds").is_none());
    assert!(msgs[0].get("senderHasAvatar").is_none());
    assert_eq!(msgs[0]["details"]["mentions"]["mentionsMe"], true);
    assert_eq!(
        msgs[0]["details"]["mentions"]["memberIds"],
        json!(["wxid_self", "wxid_third"])
    );

    // 3. `after` fetches incremental rows strictly after id1 (ascending).
    let inc = center
        .invoke(
            "wechat_read_messages",
            &json!({"wxId": room, "after": id1, "limit": 10}),
        )
        .await
        .unwrap();
    assert_eq!(inc["messages"].as_array().unwrap().len(), 2);
    assert_eq!(inc["messages"][0]["id"], id2);
    assert_eq!(inc["messages"][1]["id"], id3);
    assert_eq!(inc["after"], id3);

    // 4. `mentionsMe=true` returns only messages mentioning current account.
    let at_me = center
        .invoke(
            "wechat_read_messages",
            &json!({"wxId": room, "mentionsMe": true}),
        )
        .await
        .unwrap();
    assert_eq!(at_me["messages"].as_array().unwrap().len(), 1);
    assert_eq!(at_me["messages"][0]["id"], id2);

    // 5. `compact=false` preserves full WebUI metadata fields while keeping readable `time`.
    let full = center
        .invoke(
            "wechat_read_messages",
            &json!({"wxId": room, "limit": 1, "compact": false}),
        )
        .await
        .unwrap();
    assert!(full["messages"][0].get("revokeWindowSeconds").is_some());
    assert!(full["messages"][0].get("telegramTracked").is_some());
    assert!(full["messages"][0]["time"].as_str().is_some());
    Ok(())
}

#[tokio::test]
async fn webui_wechat_and_telegram_auth_endpoints_work_with_or_without_telegram() -> Result<()> {
    struct MockWechatAuth(tokio::sync::Mutex<WechatAuthStatus>);
    #[async_trait::async_trait]
    impl WechatAuthPort for MockWechatAuth {
        async fn auth_status(&self) -> WechatAuthStatus {
            self.0.lock().await.clone()
        }
        async fn start_qr_login(
            &self,
            device_type: Option<String>,
            _force: bool,
        ) -> Result<WechatAuthStatus> {
            let mut st = self.0.lock().await;
            if let Some(dt) = device_type {
                st.device_type = dt;
            }
            st.state = "qr_ready".into();
            st.qr_data_url = Some("data:image/png;base64,iVBORw0KGgo=".into());
            st.expires_at = Some(1_800_000_000);
            Ok(st.clone())
        }
        async fn cancel_qr_login(&self) -> Result<WechatAuthStatus> {
            let mut st = self.0.lock().await;
            st.state = "cancelled".into();
            st.qr_data_url = None;
            Ok(st.clone())
        }
        async fn relogin(&self) -> Result<WechatAuthStatus> {
            let mut st = self.0.lock().await;
            st.online = true;
            st.state = "logged_in".into();
            st.wxid = Some("wxid_demo".into());
            st.nickname = Some("测试号".into());
            Ok(st.clone())
        }
        async fn logout(&self) -> Result<WechatAuthStatus> {
            let mut st = self.0.lock().await;
            st.online = false;
            st.state = "idle".into();
            st.wxid = None;
            st.nickname = None;
            Ok(st.clone())
        }
    }

    let (s, _, c) = setup().await?;
    s.set_wechat_auth(Arc::new(MockWechatAuth(tokio::sync::Mutex::new(
        WechatAuthStatus {
            online: false,
            wxid: None,
            nickname: None,
            device_type: "ipad".into(),
            device_name: None,
            supported_device_types: vec!["ipad".into(), "mac".into(), "win".into()],
            has_saved_session: true,
            state: "idle".into(),
            qr_data_url: None,
            expires_at: None,
            message: None,
        },
    ))));
    let url = listen(build_router(s.clone())).await?;
    let tok = "web-test-session-token";

    // 1. Standalone Telegram auth status returns 200 with enabled=false.
    let resp = c
        .get(format!("{url}/api/telegram/auth/status"))
        .bearer_auth(tok)
        .send()
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let tg_st: Value = resp.json().await?;
    assert_eq!(tg_st["enabled"], false);
    assert_eq!(tg_st["botConnected"], false);

    // 2. WeChat QR login accepts deviceType switch and returns qrDataUrl.
    let resp = c
        .post(format!("{url}/api/wechat/auth/qr"))
        .bearer_auth(tok)
        .json(&json!({"deviceType": "mac", "force": true}))
        .send()
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let qr: Value = resp.json().await?;
    assert_eq!(qr["deviceType"], "mac");
    assert_eq!(qr["state"], "qr_ready");
    assert!(
        qr["qrDataUrl"]
            .as_str()
            .unwrap_or("")
            .starts_with("data:image/png;base64,")
    );

    // 3. Relogin transitions online=true, logout transitions online=false.
    let resp = c
        .post(format!("{url}/api/wechat/auth/relogin"))
        .bearer_auth(tok)
        .json(&json!({}))
        .send()
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let relogin: Value = resp.json().await?;
    assert_eq!(relogin["online"], true);
    assert_eq!(relogin["state"], "logged_in");

    let resp = c
        .post(format!("{url}/api/wechat/auth/logout"))
        .bearer_auth(tok)
        .json(&json!({}))
        .send()
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let out: Value = resp.json().await?;
    assert_eq!(out["online"], false);
    assert_eq!(out["state"], "idle");

    // 4. Config endpoint no longer marks BOT_TOKEN / API_ID / API_HASH as required.
    let resp = c
        .get(format!("{url}/api/config"))
        .bearer_auth(tok)
        .send()
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let cfg: Value = resp.json().await?;
    for key in ["BOT_TOKEN", "API_ID", "API_HASH"] {
        let field = cfg["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["key"] == key)
            .unwrap();
        assert_ne!(field["required"], json!(true), "{key} must be optional");
    }

    Ok(())
}

#[tokio::test]
async fn standalone_slash_command_endpoints_validate_and_persist_ai_context() -> anyhow::Result<()> {
    let (s, _hits, c) = setup().await?;
    let url = listen(build_router(s.clone())).await?;
    let tok = "web-test-session-token";

    // 1. /api/ai/status works in standalone mode and reports default contextLimit.
    let resp = c
        .get(format!("{url}/api/ai/status"))
        .bearer_auth(tok)
        .send()
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let st: Value = resp.json().await?;
    assert_eq!(st["ok"], true);
    assert_eq!(st["configured"], false);
    assert_eq!(st["contextLimit"], 20);

    // 2. /api/ai/context rejects out-of-range values and persists valid limit.
    let bad = c
        .post(format!("{url}/api/ai/context"))
        .bearer_auth(tok)
        .json(&json!({"limit": 0}))
        .send()
        .await?;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    let ok = c
        .patch(format!("{url}/api/ai/context"))
        .bearer_auth(tok)
        .json(&json!({"limit": 35}))
        .send()
        .await?;
    assert_eq!(ok.status(), StatusCode::OK);
    let ok_json: Value = ok.json().await?;
    assert_eq!(ok_json["contextLimit"], 35);

    let st2: Value = c
        .get(format!("{url}/api/ai/status"))
        .bearer_auth(tok)
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(st2["contextLimit"], 35);

    // 3. /api/groups/solitaire validates room wxId and required fields.
    let bad_room = c
        .post(format!("{url}/api/groups/solitaire"))
        .bearer_auth(tok)
        .json(&json!({"wxId": "wxid_person", "title": "t", "first": "f"}))
        .send()
        .await?;
    assert_eq!(bad_room.status(), StatusCode::BAD_REQUEST);

    let bad_sol = c
        .post(format!("{url}/api/groups/solitaire"))
        .bearer_auth(tok)
        .json(&json!({"wxId": "123@chatroom", "title": "", "first": "f"}))
        .send()
        .await?;
    assert_eq!(bad_sol.status(), StatusCode::BAD_REQUEST);

    // 4. /api/messages/location validates latitude/longitude ranges.
    let bad_loc = c
        .post(format!("{url}/api/messages/location"))
        .bearer_auth(tok)
        .json(&json!({"wxId": "wxid_person", "latitude": 120.0, "longitude": 114.0}))
        .send()
        .await?;
    assert_eq!(bad_loc.status(), StatusCode::BAD_REQUEST);

    // 5. /api/contacts/remark rejects empty wxId and overly long remark.
    let bad_remark = c
        .patch(format!("{url}/api/contacts/remark"))
        .bearer_auth(tok)
        .json(&json!({"wxId": "", "value": "abc"}))
        .send()
        .await?;
    assert_eq!(bad_remark.status(), StatusCode::BAD_REQUEST);

    Ok(())
}

#[tokio::test]
async fn config_and_auth_endpoints_honor_accept_language_header() -> anyhow::Result<()> {
    let (s, _, c) = setup().await?;
    let url = listen(build_router(s.clone())).await?;
    let tok = "web-test-session-token";
    let has_cjk = |text: &str| text.chars().any(|ch| ('\u{4E00}'..='\u{9FFF}').contains(&ch));

    // 1. Accept-Language: en-US returns pure English schema for all groups and fields.
    let en_cfg: Value = c
        .get(format!("{url}/api/config"))
        .bearer_auth(tok)
        .header(reqwest::header::ACCEPT_LANGUAGE, "en-US")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let en_groups = en_cfg["groups"].as_array().unwrap();
    assert!(!en_groups.is_empty());
    for g in en_groups {
        let label = g["label"].as_str().unwrap_or("");
        let caption = g["caption"].as_str().unwrap_or("");
        assert!(!has_cjk(label), "group label contained CJK in en-US: {label}");
        assert!(
            !has_cjk(caption),
            "group caption contained CJK in en-US: {caption}"
        );
    }
    let en_fields = en_cfg["fields"].as_array().unwrap();
    assert!(en_fields.len() > 40);
    for f in en_fields {
        let key = f["key"].as_str().unwrap_or("");
        let label = f["label"].as_str().unwrap_or("");
        let desc = f["description"].as_str().unwrap_or("");
        assert!(
            !has_cjk(label),
            "field {key} label contained CJK in en-US: {label}"
        );
        assert!(
            !has_cjk(desc),
            "field {key} description contained CJK in en-US: {desc}"
        );
    }

    // 2. Accept-Language: zh-CN returns Chinese schema.
    let zh_cfg: Value = c
        .get(format!("{url}/api/config"))
        .bearer_auth(tok)
        .header(reqwest::header::ACCEPT_LANGUAGE, "zh-CN")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let zh_conn = zh_cfg["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "connection")
        .unwrap();
    assert_eq!(zh_conn["label"], "账号与连接");

    // 3. Standalone Telegram auth status honors Accept-Language.
    let en_tg: Value = c
        .get(format!("{url}/api/telegram/auth/status"))
        .bearer_auth(tok)
        .header(reqwest::header::ACCEPT_LANGUAGE, "en-US")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(!has_cjk(en_tg["message"].as_str().unwrap_or("")));

    Ok(())
}

#[tokio::test]
async fn webui_outgoing_sync_ignores_empty_saved_message_display_template() -> anyhow::Result<()> {
    let (s, _, client) = setup().await?;
    let db = &s.store;
    // Reproduce real migrated v6 DB state where `"MESSAGE_DISPLAY": ""` is saved in `environment`.
    db.set_app_setting(
        "environment",
        &json!({
            "CONTACT_MESSAGE_GROUP": "",
            "MESSAGE_DISPLAY": ""
        })
        .to_string(),
    )
    .await?;
    db.upsert_binding(&bridge_core::Binding {
        wxid: "target".into(),
        tg_chat_id: -5587360173,
        tg_topic_id: None,
        title: "target".into(),
        is_room: false,
        enabled: true,
        forward_others: false,
        avatar_hash: String::new(),
        updated_at: 0,
    })
    .await?;
    let state = WebUiState::new(
        db.clone(),
        s.wx.clone(),
        s.auth_token.clone(),
        None,
        Some(Arc::new(super::tests::MockTgPort)),
    );
    let url = listen(build_router(state)).await?;
    let resp = client
        .post(format!("{url}/api/messages"))
        .bearer_auth("web-test-session-token")
        .json(&json!({
            "wxId": "target",
            "body": "测试同步正文",
            "requestId": "empty-display-tpl-0001"
        }))
        .send()
        .await?;
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let sent: Value = resp.json().await?;
    assert_eq!(sent["status"], "submitted");
    assert_eq!(sent["telegramStatus"], "pending");

    let outbox = db.claim_due_outbox(Utc::now().timestamp() + 5, 10).await?;
    assert_eq!(outbox.len(), 1);
    let payload: Value = serde_json::from_str(&outbox[0].payload_json)?;
    let html = payload["html"].as_str().unwrap_or("");
    assert!(
        html.contains("测试同步正文"),
        "expected non-empty outbox HTML containing message body, got: {html:?}"
    );
    assert!(
        html.contains("https://wx.invalid"),
        "expected outgoing identity link preserved, got: {html:?}"
    );
    Ok(())
}

#[tokio::test]
async fn external_webhook_automation_triggers_wechat_send_and_rotates_secret() -> anyhow::Result<()>
{
    let (s, count, client) = setup().await?;
    let url = listen(build_router(s.clone())).await?;
    let tok = "web-test-session-token";

    // 1. Read initial automation metadata and create a live webhook rule in one atomic request (no draft/publish step).
    let meta: Value = client
        .get(format!("{url}/api/automation"))
        .bearer_auth(tok)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(meta["available"], true);

    let created: Value = client
        .post(format!("{url}/api/automation"))
        .bearer_auth(tok)
        .json(&json!({
            "operation": "saveRule",
            "revision": meta["revision"],
            "confirmLive": true,
            "scriptName": "外部告警转发",
            "scriptSource": meta["templates"]["webhook"],
            "rule": {
                "name": "监控告警入口",
                "scriptId": "",
                "enabled": true,
                "mode": "live",
                "scopes": [],
                "targets": [{
                    "source": "wechat",
                    "accountId": "wx_me",
                    "groupId": "filehelper"
                }],
                "permissions": ["send", "webhook"],
                "trigger": "webhook.received",
                "keyword": "",
                "senders": [],
                "params": { "prefix": "[NAS]" },
                "cooldownSeconds": 0,
                "maxActionsPerDay": 50
            }
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let rule = &created["rules"][0];
    let rule_id = rule["id"].as_str().unwrap();
    let wh_id = rule["webhook"]["id"].as_str().unwrap();
    let wh_secret = rule["webhook"]["secret"].as_str().unwrap();

    // 2. External call without secret is rejected with 401 (does not accept WebUI master token either).
    let unauth = client
        .post(format!("{url}/api/webhooks/{wh_id}"))
        .bearer_auth(tok)
        .json(&json!({ "text": "should fail" }))
        .send()
        .await?;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(count.load(Ordering::SeqCst), 0);

    // 3. External call with per-rule secret succeeds, executes WeChat send, and returns custom JSON.
    let ok_resp = client
        .post(format!("{url}/api/webhooks/{wh_id}"))
        .bearer_auth(wh_secret)
        .json(&json!({ "text": "磁盘使用率 92%" }))
        .send()
        .await?;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let ok_body: Value = ok_resp.json().await?;
    assert_eq!(ok_body["ok"], true);
    assert_eq!(ok_body["response"]["ok"], true);
    assert_eq!(count.load(Ordering::SeqCst), 1);

    // 4. Rotate webhook secret -> old secret stops working, new secret works.
    let rotated: Value = client
        .post(format!("{url}/api/automation"))
        .bearer_auth(tok)
        .json(&json!({
            "operation": "rotateWebhookSecret",
            "revision": created["revision"],
            "id": rule_id
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let new_secret = rotated["rules"][0]["webhook"]["secret"].as_str().unwrap();
    assert_ne!(new_secret, wh_secret);
    assert_eq!(
        client
            .post(format!("{url}/api/webhooks/{wh_id}"))
            .bearer_auth(wh_secret)
            .json(&json!({ "text": "old secret" }))
            .send()
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .post(format!("{url}/api/webhooks/{wh_id}?secret={new_secret}"))
            .body("纯文本告警通知")
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(count.load(Ordering::SeqCst), 2);
    Ok(())
}

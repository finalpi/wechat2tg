use crate::types::{ApiResponse, RawAddMsg, SyncData};
use anyhow::Result;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::mpsc;
use tracing::{debug, warn};

const MAX_CALLBACK_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub enum CallbackEvent {
    Messages { wxid: String, msgs: Vec<RawAddMsg> },
    WakeSync { wxid: String },
}

struct CallbackState {
    tx: mpsc::Sender<CallbackEvent>,
    active_wxid: Option<Arc<tokio::sync::RwLock<Option<String>>>>,
}

/// Builds the Axum router handling `POST /message/callback/{wxid}`.
pub fn build_callback_router(tx: mpsc::Sender<CallbackEvent>) -> Router {
    build_callback_router_with_active(tx, None)
}

/// Builds the Axum callback router enforcing active-account routing (returning 404 while logged out
/// or when `{wxid}` does not match the active logged-in WeChat account, matching `v6:wx2tg-puppet`).
pub fn build_callback_router_with_active(
    tx: mpsc::Sender<CallbackEvent>,
    active_wxid: Option<Arc<tokio::sync::RwLock<Option<String>>>>,
) -> Router {
    let state = Arc::new(CallbackState { tx, active_wxid });
    Router::new()
        .route("/message/callback/{wxid}", post(handle_callback))
        .layer(DefaultBodyLimit::max(MAX_CALLBACK_BYTES))
        .with_state(state)
}

/// Runs the Axum HTTP callback endpoint `POST /message/callback/{wxid}` compatible with `wx2tg-server`.
pub async fn run_callback_server(
    bind_addr: SocketAddr,
    tx: mpsc::Sender<CallbackEvent>,
) -> Result<()> {
    run_callback_server_with_active(bind_addr, tx, None).await
}

pub async fn run_callback_server_with_active(
    bind_addr: SocketAddr,
    tx: mpsc::Sender<CallbackEvent>,
    active_wxid: Option<Arc<tokio::sync::RwLock<Option<String>>>>,
) -> Result<()> {
    let app = build_callback_router_with_active(tx, active_wxid);

    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
    tracing::info!("WeChat callback server listening on http://{bind_addr}/message/callback/{{wxid}}");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn handle_callback(
    State(state): State<Arc<CallbackState>>,
    Path(wxid): Path<String>,
    body: Bytes,
) -> StatusCode {
    if let Some(ref active_lock) = state.active_wxid {
        let active = active_lock.read().await;
        if active.as_deref() != Some(wxid.as_str()) {
            return StatusCode::NOT_FOUND;
        }
    }
    let text = String::from_utf8_lossy(&body);
    let trimmed = text.trim();

    // Empty body or Go time.Time.String() wake-up ping -> trigger Sync.
    if trimmed.is_empty() || !trimmed.starts_with('{') {
        debug!(%wxid, "received wake-up callback notification");
        let _ = state.tx.send(CallbackEvent::WakeSync { wxid }).await;
        return StatusCode::OK;
    }

    match serde_json::from_str::<ApiResponse<SyncData>>(trimmed) {
        Ok(env) if env.code == 0 && env.success => {
            if let Some(msgs) = env.data.and_then(|d| d.add_msgs)
                && !msgs.is_empty()
                && state
                    .tx
                    .send(CallbackEvent::Messages { wxid, msgs })
                    .await
                    .is_err()
            {
                return StatusCode::SERVICE_UNAVAILABLE;
            }
            StatusCode::OK
        }
        Ok(env) => {
            warn!(%wxid, code = env.code, msg = %env.message, "callback sync envelope reported error");
            StatusCode::OK
        }
        Err(_) => {
            warn!(%wxid, bytes = body.len(), "rejected malformed callback JSON body");
            StatusCode::BAD_REQUEST
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn callback_server_handles_wakeup_openim_envelope_and_malformed_json() {
        let (tx, mut rx) = mpsc::channel(8);
        let app = build_callback_router(tx);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let url = format!("http://{addr}/message/callback/wxid_me");

        // 1. Go time.Time wake-up ping
        let r1 = client
            .post(&url)
            .body("2026-12-04 08:50:00.000 +0800 CST")
            .send()
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::OK);
        match rx.recv().await.unwrap() {
            CallbackEvent::WakeSync { wxid } => assert_eq!(wxid, "wxid_me"),
            other => panic!("expected WakeSync, got {other:?}"),
        }

        // 2. Full SyncEnvelope JSON with @openim group sender
        let payload = r#"{
            "Code": 0,
            "Success": true,
            "Message": "",
            "Data": {
                "AddMsgs": [{
                    "NewMsgId": 778899001122334455,
                    "MsgType": 1,
                    "CreateTime": 1733200000,
                    "FromUserName": {"string": "5555@chatroom"},
                    "ToUserName": {"string": "wxid_me"},
                    "Content": {"string": "25984999@openim:\n你好企业微信"},
                    "PushContent": "外部同事 : 你好企业微信"
                }]
            }
        }"#;
        let r2 = client.post(&url).body(payload).send().await.unwrap();
        assert_eq!(r2.status(), StatusCode::OK);
        match rx.recv().await.unwrap() {
            CallbackEvent::Messages { wxid, msgs } => {
                assert_eq!(wxid, "wxid_me");
                assert_eq!(msgs.len(), 1);
                assert_eq!(msgs[0].new_msg_id, "778899001122334455");
            }
            other => panic!("expected Messages, got {other:?}"),
        }

        // 3. Malformed JSON -> 400
        let r3 = client.post(&url).body("{not valid json").send().await.unwrap();
        assert_eq!(r3.status(), StatusCode::BAD_REQUEST);

        server.abort();
    }
}

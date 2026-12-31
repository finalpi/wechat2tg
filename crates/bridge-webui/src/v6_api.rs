use crate::{MaybePeerAddr, WebUiEvent, WebUiState, check_auth, internal_err};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, patch, post};
use axum::{Json, Router};
use bridge_core::InboxMessage;
use bridge_storage::SendReservation;
use sha2::{Digest, Sha256};

mod ai_automation;
pub mod ai_context;
mod auth;
mod config;
mod contacts;
pub mod forward;
mod groups;
pub(crate) mod h5_sandbox;
mod media;
mod message_actions;
mod messages;
mod red_packets;
pub(crate) mod stickers;
mod voice_channels;
use ai_automation::*;
use ai_context::*;
use auth::*;
use config::*;
use contacts::*;
use groups::*;
use media::*;
pub use media::prune_webui_media_cache;
use message_actions::*;
use messages::*;
use red_packets::*;
use stickers::*;
pub use stickers::{
    CachedSticker, StickerRecordParams, record_cached_sticker,
    record_cached_sticker_from_attachment,
};
pub use messages::{extract_source_xml, select_transcript};
pub(crate) use contacts::{V6ContactsQuery, handle_v6_contacts};
pub(crate) use messages::inbox_to_chat_message;

mod binary;
mod covers;
mod integrations;
pub(crate) use integrations::{Center, legacy_send};
use integrations::{open_accounts, open_auth, open_messages, open_send};

use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

/// Mounts the exact `v6` React SPA compatible API surface onto `/api`,
/// while remaining 100% Telegram-independent in standalone mode (`state.telegram.is_none()`).
pub fn v6_compat_routes() -> Router<Arc<WebUiState>> {
    Router::new()
        .route("/open/official/accounts", get(open_accounts))
        .route("/open/official/messages", get(open_messages))
        .route("/open/official/send", post(open_send))
        .route("/open/capabilities", get(handle_capabilities))
        .route("/auth/telegram", post(handle_auth_telegram))
        .route("/auth/logout", post(handle_auth_logout))
        .route("/wechat/auth/status", get(handle_wechat_auth_status))
        .route("/wechat/auth/qr", post(handle_wechat_auth_qr))
        .route("/wechat/auth/cancel", post(handle_wechat_auth_cancel))
        .route("/wechat/auth/relogin", post(handle_wechat_auth_relogin))
        .route("/wechat/auth/logout", post(handle_wechat_auth_logout))
        .route("/wechat/qrcode", get(handle_wechat_qrcode))
        .route("/telegram/auth/status", get(handle_telegram_auth_status))
        .route("/telegram/auth/code", post(handle_telegram_auth_code))
        .route("/telegram/auth/verify", post(handle_telegram_auth_verify))
        .route("/telegram/auth/password", post(handle_telegram_auth_password))
        .route("/telegram/auth/cancel", post(handle_telegram_auth_cancel))
        .route("/telegram/auth/logout", post(handle_telegram_auth_logout))
        .route(
            "/telegram/emoji-capability",
            get(handle_emoji_capability).post(handle_emoji_probe),
        )
        .route("/messages/status", get(handle_messages_status))
        .route("/messages/events", get(crate::handle_sse_events))
        .route("/messages/updates", get(handle_messages_updates))
        .route("/messages/locate", get(handle_messages_locate))
        .route(
            "/messages",
            get(handle_v6_messages_get).post(handle_v6_messages_post),
        )
        .route("/messages/location", post(handle_message_location))
        .route("/messages/forward", post(forward::handle_messages_forward))
        .route("/messages/{id}/revoke", post(handle_message_revoke))
        .route("/messages/{id}/sync", post(handle_message_sync))
        .route(
            "/messages/{id}/transcribe",
            post(voice_channels::handle_message_transcribe),
        )
        .route(
            "/messages/{id}/red-packet",
            get(handle_red_packet_info).post(handle_red_packet_open),
        )
        .route("/contacts/menu", get(handle_contacts_menu))
        .route("/contacts/profile", get(handle_contact_profile))
        .route(
            "/contacts/remark",
            patch(handle_contact_remark).post(handle_contact_remark),
        )
        .route("/contacts/delete", post(handle_contact_delete))
        .route("/contacts/add-from-card", post(handle_contact_add_from_card))
        .route("/friend-requests", get(handle_friend_requests_list))
        .route(
            "/friend-requests/{token}/accept",
            post(handle_friend_request_accept),
        )
        .route(
            "/friend-requests/{token}/dismiss",
            post(handle_friend_request_dismiss),
        )
        .route("/groups/info", get(handle_group_info))
        .route("/groups/members", get(handle_group_members))
        .route("/groups/create", post(handle_group_create))
        .route("/groups/invite", post(handle_group_invite))
        .route("/groups/quit", post(handle_group_quit))
        .route("/groups/name", patch(handle_group_name))
        .route("/groups/announcement", patch(handle_group_announcement))
        .route(
            "/groups/remark",
            patch(handle_group_remark).post(handle_group_remark),
        )
        .route(
            "/groups/nickname",
            patch(handle_group_nickname).post(handle_group_nickname),
        )
        .route("/groups/solitaire", post(handle_group_solitaire))
        .route("/groups/solitaire/join", post(handle_group_solitaire_join))
        .route(
            "/config",
            get(handle_v6_config_get).patch(handle_v6_config_patch),
        )
        .route(
            "/config/telegram-display",
            get(handle_telegram_display_get).patch(handle_telegram_display_patch),
        )
        .route("/avatar", get(handle_avatar))
        .route(
            "/media",
            get(handle_media)
                .post(handle_media_upload)
                .layer(axum::extract::DefaultBodyLimit::max(52 * 1024 * 1024)),
        )
        .route("/media/article/{id}/{index}", get(covers::article))
        .route("/media/message/{id}", get(handle_media_message))
        .route("/media/transcript/{id}", get(handle_media_transcript))
        .route("/media/red-packet/{id}", get(handle_media_red_packet))
        .route(
            "/media/video-account/{id}/cover",
            get(voice_channels::handle_media_video_account_cover),
        )
        .route("/media/{id}", get(handle_media_by_id))
        .route("/media/{id}/thumbnail", get(handle_media_thumbnail))
        .route("/stickers", get(handle_stickers_list))
        .route("/stickers/sync-history", post(handle_stickers_sync_history))
        .route("/stickers/from-message/{id}", post(handle_sticker_from_message))
        .route(
            "/stickers/upload",
            post(handle_sticker_upload)
                .layer(axum::extract::DefaultBodyLimit::max(6 * 1024 * 1024)),
        )
        .route("/stickers/send", post(handle_sticker_send))
        .route(
            "/stickers/{md5}",
            patch(handle_sticker_patch).delete(handle_sticker_delete),
        )
        .route("/moments", get(handle_moments_list))
        .route("/moments/saved", get(handle_moments_saved))
        .route("/moments/media", get(handle_moments_media_proxy))
        .route("/moments/archive", post(handle_moments_archive))
        .route("/moments/daily", patch(handle_moments_daily))
        .route(
            "/moments/photo/{wxid}/{post_id}/{index}",
            get(handle_moments_photo),
        )
        .route(
            "/moments/video/{wxid}/{post_id}/{index}",
            get(handle_moments_video),
        )
        .route(
            "/moments/video-thumb/{wxid}/{post_id}/{index}",
            get(handle_moments_video_thumb),
        )
        .route("/moments/comment", post(handle_moments_comment))
        .route("/ai/status", get(handle_ai_status))
        .route(
            "/ai/context",
            patch(handle_ai_context).post(handle_ai_context),
        )
        .route("/ai/reply", post(handle_ai_reply))
        .route("/ai/models", post(handle_ai_models))
        .route("/ai/test", post(handle_ai_test))
        .route(
            "/automation",
            get(handle_automation_get).post(handle_automation_post),
        )
        .route("/automation/test", post(handle_automation_test))
        .route("/automation/generate", post(handle_automation_generate))
        .route("/webhooks/{webhook_id}", any(handle_automation_webhook))
        .route(
            "/mcp/settings",
            get(handle_mcp_settings_get).patch(handle_mcp_settings_patch),
        )
        .route("/mcp/token", post(handle_mcp_token))
        .route("/h5/resolve", post(h5_sandbox::handle_h5_resolve))
        .route(
            "/h5/s/{sid}/{scheme}/{authority}",
            any(h5_sandbox::handle_h5_proxy_root),
        )
        .route(
            "/h5/s/{sid}/{scheme}/{authority}/",
            any(h5_sandbox::handle_h5_proxy_root),
        )
        .route(
            "/h5/s/{sid}/{scheme}/{authority}/{*rest}",
            any(h5_sandbox::handle_h5_proxy_path),
        )
}

#[derive(Debug, Deserialize, Default)]
struct TokenOnly {
    token: Option<String>,
}

pub(super) fn is_valid_request_id(id: &str) -> bool {
    (16..=80).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn error(code: StatusCode, message: &str) -> Response {
    (code, Json(json!({"error":message}))).into_response()
}

pub(crate) fn fingerprint(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}

/// Resolves whether a WebUI HTTP request prefers English, honoring the
/// `Accept-Language` header first and falling back to `BotRuntimeConfig.language`.
pub(crate) fn request_is_en(headers: &HeaderMap, fallback_lang: &str) -> bool {
    if let Some(raw) = headers
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok())
    {
        for entry in raw.split(',') {
            let tag = entry
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if tag.is_empty() {
                continue;
            }
            if tag.starts_with("en") {
                return true;
            }
            if tag.starts_with("zh") {
                return false;
            }
        }
    }
    fallback_lang.trim().to_ascii_lowercase().starts_with("en")
}

/// Exact `ConfigSnapshot` contract expected by `webui/src/lib/api.ts` & `app.tsx`.
pub(crate) const TEMPLATES: [(&str, &str, &str); 6] = [
    ("CONTACT_MESSAGE_GROUP", "私聊消息前缀", ""),
    (
        "ROOM_MESSAGE_GROUP",
        "群聊消息前缀",
        r#"<a href="https://wx.invalid">#[wechat_name]</a>"#,
    ),
    (
        "OFFICIAL_MESSAGE_GROUP",
        "公众号消息前缀",
        r#"<a href="https://wx.invalid">#[name]</a>"#,
    ),
    ("MESSAGE_DISPLAY", "正文格式", "#[identity]#[br]#[body]"),
    ("CREATE_ROOM_NAME", "微信群对应的群名称", "#[alias_first]"),
    (
        "CREATE_CONTACT_NAME",
        "联系人对应的群名称",
        "#[alias]#[[name]]",
    ),
];

pub(crate) fn template_label(key: &str, zh_label: &'static str, is_en: bool) -> &'static str {
    if !is_en {
        return zh_label;
    }
    match key {
        "CONTACT_MESSAGE_GROUP" => "Direct Chat Message Prefix",
        "ROOM_MESSAGE_GROUP" => "Group Chat Message Prefix",
        "OFFICIAL_MESSAGE_GROUP" => "Official Account Message Prefix",
        "MESSAGE_DISPLAY" => "Message Body Format",
        "CREATE_ROOM_NAME" => "WeChat Group Telegram Name",
        "CREATE_CONTACT_NAME" => "Contact Telegram Group Name",
        _ => zh_label,
    }
}

mod mcp_config;
use mcp_config::{handle_mcp_settings_get, handle_mcp_settings_patch, handle_mcp_token};

// Only expose safe, normalized v6 menu buttons. Never copy raw native
// event payloads, keys or mini program metadata into the browser.
fn safe_menu(raw: &str) -> Option<Value> {
    fn valid_http_url(raw: &str) -> Option<&str> {
        let trimmed = raw.trim();
        let url = reqwest::Url::parse(trimmed).ok()?;
        if !matches!(url.scheme(), "https" | "http")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        Some(trimmed)
    }
    fn valid_copy_url(raw: &str) -> Option<&str> {
        let trimmed = raw.trim();
        if let Some(http) = valid_http_url(trimmed) {
            return Some(http);
        }
        if trimmed.len() <= 2048
            && !trimmed
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
            && trimmed.to_ascii_lowercase().starts_with("weixin://")
        {
            Some(trimmed)
        } else {
            None
        }
    }
    fn buttons(source: &Value, depth: usize) -> Option<Vec<Value>> {
        if depth > 1 {
            return None;
        }
        let input = source.as_array()?;
        if input.len() > 20 {
            return None;
        }
        if input.is_empty() {
            return Some(Vec::new());
        }
        input
            .iter()
            .map(|row| {
                let name = row["name"].as_str()?.trim();
                if name.is_empty() || name.len() > 256 {
                    return None;
                }
                match row["kind"].as_str()? {
                    "group" => {
                        let children = buttons(&row["children"], depth + 1)?;
                        if children.is_empty() {
                            return None;
                        }
                        Some(json!({"name":name,"kind":"group","children":children}))
                    }
                    "url" => {
                        let u = valid_http_url(row["url"].as_str()?)?;
                        Some(json!({"name":name,"kind":"url","url":u}))
                    }
                    "unsupported" => {
                        let reason = row["reason"]
                            .as_str()
                            .filter(|s| matches!(*s, "event" | "miniapp" | "wechat"))
                            .unwrap_or("unknown");
                        let mut item = json!({"name":name,"kind":"unsupported","reason":reason});
                        if let Some(u) = row["url"].as_str().and_then(valid_http_url) {
                            item["url"] = json!(u);
                        }
                        if let Some(copy) = row["copyText"].as_str().and_then(valid_copy_url) {
                            item["copyText"] = json!(copy);
                        }
                        Some(item)
                    }
                    _ => None,
                }
            })
            .collect()
    }
    if raw.trim().is_empty() {
        return Some(json!({"buttons": []}));
    }
    if raw.len() > 128 * 1024 {
        return None;
    }
    let doc: Value = serde_json::from_str(raw).ok()?;
    Some(json!({"buttons":buttons(&doc["buttons"],0)?}))
}

async fn persist_metadata(
    store: &dyn bridge_storage::BridgeStore,
    id: &str,
    bytes: &[u8],
    name: &str,
    kind: &str,
    mime: &str,
) -> anyhow::Result<Value> {
    let digest = format!("{:x}", Sha256::digest(bytes));
    let meta =
        json!({"id":id,"name":name,"kind":kind,"mime":mime,"size":bytes.len(),"digest":digest});
    store
        .save_legacy_media(id, name, kind, mime, bytes.len() as i64, &digest)
        .await?;
    if let Err(e) = tokio::fs::write(
        webui_media_dir().join(format!("{id}.meta.json")),
        meta.to_string(),
    )
    .await
    {
        tracing::warn!(%e, "media metadata stored in database only");
    }
    Ok(meta)
}

/// Streams a disk-cached media file in 64 KiB chunks to compute its exact size, SHA-256 digest,
/// and 4 KiB header MIME type without loading large files (up to 2 GiB) into RAM.
async fn persist_metadata_from_file(
    store: &dyn bridge_storage::BridgeStore,
    id: &str,
    path: &std::path::Path,
    name: &str,
    kind: &str,
) -> anyhow::Result<Value> {
    use tokio::io::AsyncReadExt;

    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut head = Vec::with_capacity(4096);
    let mut buf = vec![0u8; 64 * 1024];
    let mut size: u64 = 0;
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let chunk = &buf[..n];
        hasher.update(chunk);
        if head.len() < 4096 {
            let take = (4096 - head.len()).min(n);
            head.extend_from_slice(&chunk[..take]);
        }
        size = size.saturating_add(n as u64);
    }
    anyhow::ensure!(size > 0, "empty media file");
    let (mime, _) = detect_mime_and_ext(&head, Some(name));
    let digest = format!("{:x}", hasher.finalize());
    let meta = json!({"id":id,"name":name,"kind":kind,"mime":mime,"size":size,"digest":digest});
    store
        .save_legacy_media(id, name, kind, mime, size as i64, &digest)
        .await?;
    if let Err(e) = tokio::fs::write(
        webui_media_dir().join(format!("{id}.meta.json")),
        meta.to_string(),
    )
    .await
    {
        tracing::warn!(%e, "media metadata stored in database only");
    }
    Ok(meta)
}

pub async fn cache_telegram_media(
    store: &dyn bridge_storage::BridgeStore,
    bytes: &[u8],
    name: &str,
    kind: &str,
) -> anyhow::Result<String> {
    anyhow::ensure!(!bytes.is_empty(), "empty media");
    let id = uuid::Uuid::new_v4().to_string();
    let dir = webui_media_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let path = dir.join(&id);
    tokio::fs::write(&path, bytes).await?;
    let (mime, ext) = detect_mime_and_ext(bytes, Some(name));
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{kind}.{ext}"));
    if let Err(err) = persist_metadata(store, &id, bytes, &name, kind, mime).await {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(err);
    }
    Ok(id)
}

#[cfg(test)]
mod switching_tests {
    use super::*;
    #[test]
    fn duplicate_child_attachment_ids_use_distinct_paths() {
        let one = r#"<dataitem datatype="2" dataid="image"><cdndataurl>inner</cdndataurl><cdndatakey>key</cdndatakey><datasize>123</datasize></dataitem>"#;
        let nested = format!(
            "<recordinfo><datalist><dataitem datatype=\"17\"><recordxml><recordinfo><datalist>{one}</datalist></recordinfo></recordxml></dataitem></datalist></recordinfo>"
        );
        let v = transcript_json(&nested, "", "root", 0, &mut 300, &mut (100 * 1024)).unwrap();
        assert_eq!(v["entries"][0]["nestedId"], "1");
        assert_eq!(v["children"][0]["attachments"][0]["path"], "1");
        assert!(
            select_transcript(&nested, "root")
                .unwrap()
                .attachments
                .is_empty()
        );
        assert_eq!(
            select_transcript(&nested, "1").unwrap().attachments[0].cdn_url,
            "inner"
        );
        assert!(select_transcript(&nested, "2").is_none());
    }

    #[test]
    fn revoked_tg_details_parses_string_ids_and_checks_ownership() {
        let str_payload = r#"{"origin":"telegram","telegram":{"chatId":"-100123456","messageId":"42","threadId":"7","conversationWxId":"wxid_alice"}}"#;
        assert_eq!(
            parse_revoked_tg_details(Some(str_payload), "wxid_alice", None),
            Some((-100123456, Some(7), 42))
        );
        // Mismatched conversationWxId must be rejected.
        assert_eq!(
            parse_revoked_tg_details(Some(str_payload), "wxid_bob", Some(-100123456)),
            None
        );
        // Non-telegram origin must be rejected.
        let non_tg = r#"{"origin":"webui","telegram":{"chatId":"-100123456","messageId":"42","conversationWxId":"wxid_alice"}}"#;
        assert_eq!(
            parse_revoked_tg_details(Some(non_tg), "wxid_alice", Some(-100123456)),
            None
        );
        // Legacy payload without conversationWxId requires matching standalone chatId and no threadId.
        let legacy = r#"{"origin":"telegram","telegram":{"chatId":"-42","messageId":"9"}}"#;
        assert_eq!(
            parse_revoked_tg_details(Some(legacy), "wxid_alice", Some(-42)),
            Some((-42, None, 9))
        );
        assert_eq!(
            parse_revoked_tg_details(Some(legacy), "wxid_alice", Some(-99)),
            None
        );
    }

    #[test]
    fn voice_and_video_account_messages_format_details_and_clear_placeholders() {
        let base_row = |id: i64, msg_type: &str, body: &str| InboxMessage {
            id,
            request_id: None,
            wxid: "room@chatroom".into(),
            remote_id: Some(format!("9000{id}")),
            sender_id: Some("sender_1".into()),
            sender_name: Some("Alice".into()),
            body: body.into(),
            direction: "incoming".into(),
            msg_type: Some(msg_type.into()),
            status: "received".into(),
            timestamp: 1_700_000_000 + id,
            attachment_id: None,
            telegram_status: None,
            source: None,
            details: None,
            body_format: None,
            hidden: 0,
            revoke_status: None,
            revoked_at: None,
            revoke_telegram_status: None,
        };

        let mut voice_row = base_row(101, "voice", "[语音]");
        voice_row.source = Some(
            r#"{"Content":"<msg><voicemsg voicelength=\"3200\" length=\"4096\" /></msg>"}"#.into(),
        );
        let voice_json = inbox_to_chat_message(voice_row);
        assert_eq!(voice_json["type"], "voice");
        assert_eq!(voice_json["body"], "");
        assert_eq!(voice_json["details"]["durationMs"], 3200);
        assert_eq!(voice_json["details"]["durationSec"], 3);
        assert_eq!(voice_json["details"]["canTranscribe"], true);
        assert!(voice_json["details"]["transcriptText"].is_null());

        let transcribed_row = base_row(102, "voice", "你好世界");
        let tr_json = inbox_to_chat_message(transcribed_row);
        assert_eq!(tr_json["details"]["transcriptText"], "你好世界");

        let va_xml = r#"<msg><appmsg><finderFeed><objectId>123456</objectId><objectNonceId>nonce_abc</objectNonceId><nickname>科技前沿</nickname><desc>新品实测体验</desc><mediaList><media><videoPlayDuration>85</videoPlayDuration><coverUrl>https://finder.video.qq.com/cover.jpg</coverUrl></media></mediaList></finderFeed></appmsg></msg>"#;
        let mut va_row = base_row(201, "video_channel", "[video_account]");
        va_row.direction = "outgoing".into();
        va_row.status = "sent".into();
        va_row.source = Some(json!({ "xml": va_xml }).to_string());
        let va_json = inbox_to_chat_message(va_row);
        assert_eq!(va_json["type"], "video_account");
        assert_eq!(va_json["body"], "");
        assert_eq!(va_json["details"]["videoAccount"]["nickname"], "科技前沿");
        assert_eq!(va_json["details"]["videoAccount"]["description"], "新品实测体验");
        assert_eq!(va_json["details"]["videoAccount"]["durationSec"], 85);
        assert_eq!(va_json["details"]["videoAccount"]["isLive"], false);
        assert_eq!(va_json["details"]["videoAccount"]["canPlay"], true);
        assert_eq!(
            va_json["details"]["videoAccount"]["coverPath"],
            "/api/media/video-account/201/cover"
        );
    }

    #[test]
    fn voice_transcript_provider_defaults_to_auto() {
        let mut fields = json!([]);
        let mut values = json!({});
        let mut secrets = json!({});
        let mut overrides = Vec::new();
        crate::compat::add_fields(
            &BTreeMap::new(),
            &mut fields,
            &mut values,
            &mut secrets,
            &mut overrides,
            false,
        );
        assert_eq!(values["VOICE_TRANSCRIPT_PROVIDER"], "auto");
    }

    #[test]
    fn request_is_en_honors_accept_language_and_fallback() {
        let mut h_en = HeaderMap::new();
        h_en.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("en-US,en;q=0.9"));
        assert!(request_is_en(&h_en, "zh-CN"));

        let mut h_zh = HeaderMap::new();
        h_zh.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("zh-CN"));
        assert!(!request_is_en(&h_zh, "en-US"));

        let empty = HeaderMap::new();
        assert!(request_is_en(&empty, "en-US"));
        assert!(!request_is_en(&empty, "zh-CN"));
    }

    #[test]
    fn extract_xml_attr_tolerates_spaces_around_equals() {
        let xml = r#"<msg><emoji md5="abc123" len = "5635" cdnurl = "http://wxapp.tc.qq.com/stodownload?a=1&amp;b=2" /></msg>"#;
        assert_eq!(extract_xml_attr(xml, "md5"), "abc123");
        assert_eq!(extract_xml_attr(xml, "len"), "5635");
        assert_eq!(
            extract_xml_attr(xml, "cdnurl"),
            "http://wxapp.tc.qq.com/stodownload?a=1&b=2"
        );
    }

    #[test]
    fn build_transcript_json_parses_chat_record_entries_and_attachments() {
        let xml = r#"<msg><appmsg><title>测试聊天记录</title><type>19</type><recorditem><![CDATA[<recordinfo><title>测试聊天记录</title><datalist count="2"><dataitem datatype="2" dataid="img01"><datadesc>[图片]</datadesc><cdndataurl>url1</cdndataurl><cdndatakey>key1</cdndatakey><datasize>1234</datasize><sourcename>张三</sourcename><sourcetime>2026-12-10 17:18:09</sourcetime></dataitem><dataitem datatype="1" dataid="txt02"><datadesc>你好世界</datadesc><sourcename>李四</sourcename><sourcetime>2026-12-10 17:19:00</sourcetime></dataitem></datalist></recordinfo>]]></recorditem></appmsg></msg>"#;
        let tr = build_transcript_json(xml).expect("transcript parsed");
        assert_eq!(tr["title"], "测试聊天记录");
        assert_eq!(tr["entries"].as_array().unwrap().len(), 2);
        assert_eq!(tr["attachments"].as_array().unwrap().len(), 1);
        assert_eq!(tr["attachments"][0]["type"], "image");
    }
}

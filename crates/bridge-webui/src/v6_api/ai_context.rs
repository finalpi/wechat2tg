use super::*;
use base64::Engine as _;
use std::collections::HashSet;
use std::sync::OnceLock;
use wechat_pad::WechatPadClient;

const MAX_AI_IMAGES: usize = 4;
const MAX_AI_DOCS: usize = 3;
const MAX_RAW_IMAGE_BYTES: usize = 12 * 1024 * 1024;
const DIRECT_IMAGE_PASSTHROUGH_BYTES: usize = 256 * 1024;
const MAX_ENCODED_IMAGE_BYTES: usize = 512 * 1024;
const MAX_TOTAL_IMAGE_BYTES: usize = 1536 * 1024;
const MAX_DOC_DOWNLOAD_BYTES: u64 = 2 * 1024 * 1024;
const MAX_CHARS_PER_DOC: usize = 6000;
const MAX_TOTAL_DOC_CHARS: usize = 12000;

static VISION_SUPPORT_CACHE: OnceLock<std::sync::RwLock<HashMap<String, bool>>> = OnceLock::new();

fn vision_cache() -> &'static std::sync::RwLock<HashMap<String, bool>> {
    VISION_SUPPORT_CACHE.get_or_init(|| std::sync::RwLock::new(HashMap::new()))
}

fn vision_cache_key(api_url: &str, model: &str) -> String {
    let url = api_url.trim().trim_end_matches('/').to_ascii_lowercase();
    let m = model.trim().to_ascii_lowercase();
    format!("{url}::{m}")
}

/// Records observed runtime multimodal support for `(api_url, model)` so
/// models/proxies that reject `image_url` are never sent raw images again.
pub fn record_model_vision_support(api_url: &str, model: &str, supported: bool) {
    if let Ok(mut guard) = vision_cache().write() {
        if guard.len() >= 256 && !guard.contains_key(&vision_cache_key(api_url, model)) {
            guard.clear();
        }
        guard.insert(vision_cache_key(api_url, model), supported);
    }
}

/// Checks whether the given model supports multimodal image input:
/// prefers runtime observed result (including negative learning after rejection),
/// falling back to conservative model-family capability classification.
pub fn model_supports_vision(api_url: &str, model: &str) -> bool {
    let key = vision_cache_key(api_url, model);
    if let Ok(guard) = vision_cache().read()
        && let Some(&cached) = guard.get(&key)
    {
        return cached;
    }
    infer_model_supports_vision(model)
}

/// Conservative classifier for whether a model ID supports OpenAI-compatible
/// `image_url` multimodal inputs. Unknown or text-only models return `false`.
pub fn infer_model_supports_vision(model: &str) -> bool {
    let raw = model.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return false;
    }
    // Strip optional provider prefixes such as `google/`, `openai/`, `anthropic/`, `openrouter/google/`.
    let m = raw.rsplit('/').next().unwrap_or(raw.as_str()).trim();
    if m.is_empty() {
        return false;
    }

    // Explicit non-chat / non-vision models.
    if m.contains("embed")
        || m.contains("rerank")
        || m.contains("whisper")
        || m.contains("tts")
        || m.starts_with("bge-")
        || m.starts_with("text-")
        || m.contains("moderation")
    {
        return false;
    }

    // Explicit multimodal markers override family exclusions.
    let explicit_vision = m.contains("vision")
        || m.contains("-vl")
        || m.contains("_vl")
        || m.contains("vl-")
        || m.contains("omni")
        || m.contains("multimodal")
        || m.contains("glm-4v")
        || m.contains("glm-4.5v")
        || m.contains("glm-4.6v")
        || m.contains("minicpm-v")
        || m.contains("llava")
        || m.contains("pixtral")
        || m.contains("internvl")
        || m.contains("step-1v")
        || m.contains("step-1o")
        || m.starts_with("kimi-latest");
    if explicit_vision {
        return true;
    }

    // Known text-only reasoning / chat models (never send images).
    if m.starts_with("deepseek-")
        || m.starts_with("gpt-3.5")
        || m == "gpt-4"
        || m.starts_with("gpt-4-0")
        || m.starts_with("gpt-4-32k")
        || m.starts_with("gpt-4-turbo-preview")
        || m.starts_with("o1-mini")
        || m.starts_with("o1-preview")
        || m.starts_with("o3-mini")
        || m.starts_with("qwen")
        || m.starts_with("qwq")
        || m.starts_with("glm-")
        || m.starts_with("moonshot-")
        || m.starts_with("kimi-k2")
        || m.starts_with("yi-")
        || m.starts_with("mistral-")
        || m.starts_with("mixtral-")
        || m.starts_with("codestral")
        || m.starts_with("llama-3-")
        || m.starts_with("llama-3.1")
        || m.starts_with("llama-3.3")
        || m.starts_with("gemini-1.0-pro")
        || m == "gemini-pro"
    {
        return false;
    }

    // Known natively multimodal model families.
    if m.contains("gemini")
        || m.starts_with("gpt-4o")
        || m.starts_with("chatgpt-4o")
        || m.starts_with("gpt-4.1")
        || m.starts_with("gpt-4.5")
        || m.starts_with("gpt-5")
        || m.starts_with("gpt-4-turbo")
        || m == "o1"
        || m.starts_with("o1-2024")
        || m == "o3"
        || m.starts_with("o3-2025")
        || m.starts_with("o4-mini")
        || m.starts_with("claude-3")
        || m.starts_with("claude-4")
        || m.starts_with("claude-sonnet-4")
        || m.starts_with("claude-opus-4")
        || m.starts_with("claude-haiku-4")
        || m.starts_with("grok-3")
        || m.starts_with("grok-4")
        || m.starts_with("llama-4")
    {
        return true;
    }

    // Conservative default: do not send raw images to unrecognized models.
    false
}

pub fn is_readable_text_doc(filename: &str, mime: &str) -> bool {
    let mime_low = mime.trim().to_ascii_lowercase();
    if mime_low.starts_with("text/")
        || matches!(
            mime_low.as_str(),
            "application/json"
                | "application/xml"
                | "application/yaml"
                | "application/x-yaml"
                | "application/toml"
                | "application/javascript"
                | "application/x-javascript"
        )
    {
        return true;
    }
    let ext = filename
        .trim()
        .rsplit('.')
        .next()
        .filter(|_| filename.contains('.'))
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "md" | "markdown"
            | "txt"
            | "rst"
            | "org"
            | "tex"
            | "json"
            | "jsonl"
            | "yaml"
            | "yml"
            | "toml"
            | "xml"
            | "csv"
            | "tsv"
            | "ini"
            | "conf"
            | "cfg"
            | "env"
            | "properties"
            | "log"
            | "rs"
            | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "py"
            | "go"
            | "java"
            | "kt"
            | "c"
            | "cc"
            | "cpp"
            | "h"
            | "hpp"
            | "cs"
            | "sh"
            | "bash"
            | "zsh"
            | "ps1"
            | "sql"
            | "html"
            | "htm"
            | "css"
            | "scss"
            | "vue"
            | "svelte"
    )
}

pub fn decode_text_doc_snippet(raw: &[u8], max_chars: usize) -> Option<String> {
    if raw.is_empty() || max_chars == 0 {
        return None;
    }
    let probe_len = raw.len().min(4096);
    if raw[..probe_len].contains(&0) {
        return None;
    }
    let decoded = String::from_utf8_lossy(raw);
    let trimmed = decoded.strip_prefix('\u{feff}').unwrap_or(&decoded).trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut truncated = false;
    for (count, ch) in trimmed.chars().enumerate() {
        if count >= max_chars {
            truncated = true;
            break;
        }
        out.push(ch);
    }
    if truncated {
        out.push_str("\n...(文档过长已截断)");
    }
    Some(out)
}

pub fn prepare_ai_image_data_url(raw: &[u8]) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_RAW_IMAGE_BYTES {
        return None;
    }
    let (mime, _) = detect_mime_and_ext(raw, None);
    let is_raster = matches!(mime, "image/jpeg" | "image/png" | "image/webp" | "image/gif");
    if is_raster && raw.len() <= DIRECT_IMAGE_PASSTHROUGH_BYTES {
        let encoded = base64::engine::general_purpose::STANDARD.encode(raw);
        return Some(format!("data:{mime};base64,{encoded}"));
    }
    let jpeg = match bridge_media::prepare_record_preview_jpeg_bounded(raw, 1024) {
        Ok(b) if b.len() <= MAX_ENCODED_IMAGE_BYTES => b,
        Ok(_) => bridge_media::prepare_record_preview_jpeg_bounded(raw, 768).ok()?,
        Err(_) if is_raster && raw.len() <= MAX_ENCODED_IMAGE_BYTES => {
            let encoded = base64::engine::general_purpose::STANDARD.encode(raw);
            return Some(format!("data:{mime};base64,{encoded}"));
        }
        Err(_) => return None,
    };
    if jpeg.is_empty() || jpeg.len() > MAX_ENCODED_IMAGE_BYTES {
        return None;
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(&jpeg);
    Some(format!("data:image/jpeg;base64,{encoded}"))
}

fn extract_doc_filename(msg: &InboxMessage, meta: Option<&Value>) -> String {
    if let Some(name) = meta
        .and_then(|v| v.get("name").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return name.to_string();
    }
    if let Some(details_str) = msg.details.as_deref()
        && let Ok(details) = serde_json::from_str::<Value>(details_str)
        && let Some(title) = details
            .get("title")
            .or_else(|| details.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return title.to_string();
    }
    if let Some(xml) = extract_source_xml(msg.source.as_deref())
        && let Some(app) = bridge_core::parse_app_msg(&xml)
        && !app.title.trim().is_empty()
    {
        return app.title.trim().to_string();
    }
    let body = msg.body.trim();
    if !body.is_empty() && !body.starts_with('[') && body.len() <= 200 {
        return body.to_string();
    }
    String::new()
}

async fn read_cached_attachment(
    store: &dyn bridge_storage::BridgeStore,
    att_id: &str,
    max_bytes: usize,
) -> Option<(Vec<u8>, Option<Value>)> {
    let path = resolve_media_file(att_id)?;
    let len = tokio::fs::metadata(&path).await.ok()?.len();
    if len == 0 || len > max_bytes as u64 {
        return None;
    }
    let bytes = tokio::fs::read(&path).await.ok()?;
    let meta_path = webui_media_dir().join(format!("{att_id}.meta.json"));
    let meta = if let Ok(mb) = tokio::fs::read(&meta_path).await {
        serde_json::from_slice::<Value>(&mb).ok()
    } else {
        store.get_legacy_media(att_id).await.ok().flatten()
    };
    Some((bytes, meta))
}

async fn load_or_fetch_image_bytes(
    store: &dyn bridge_storage::BridgeStore,
    wx: &WechatPadClient,
    msg: &InboxMessage,
) -> Option<Vec<u8>> {
    if let Some(att_id) = msg.attachment_id.as_deref().filter(|s| !s.trim().is_empty())
        && let Some((bytes, _)) = read_cached_attachment(store, att_id, MAX_RAW_IMAGE_BYTES).await
    {
        return Some(bytes);
    }
    let session = store.get_session().await.ok()??;
    let src_str = msg.source.as_deref()?;
    let src: Value = serde_json::from_str(src_str).unwrap_or(Value::Null);
    let xml = extract_source_xml(Some(src_str))?;
    let raw_msg_id = src
        .get("MsgId")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0);
    let aes_key = extract_xml_attr(&xml, "aeskey");
    let big_url = extract_xml_attr(&xml, "cdnbigimgurl");
    let mid_url = extract_xml_attr(&xml, "cdnmidimgurl");
    let hd_len: u64 = extract_xml_attr(&xml, "hdlength").parse().unwrap_or(0);
    let mid_len: u64 = extract_xml_attr(&xml, "length").parse().unwrap_or(0);
    let tp_url = {
        let u = extract_xml_attr(&xml, "tphdurl");
        if u.is_empty() {
            extract_xml_attr(&xml, "tpurl")
        } else {
            u
        }
    };
    let tp_auth = extract_xml_attr(&xml, "tpauthkey");
    let mut res: anyhow::Result<Vec<u8>> = Err(anyhow::anyhow!("no image source"));
    if !tp_url.is_empty() {
        res = wx.download_tp_media(&tp_url, &tp_auth, &aes_key, false).await;
    }
    if res.is_err() && !aes_key.is_empty() && !mid_url.is_empty() {
        res = wx.cdn_download_image(&session.wxid, &aes_key, &mid_url).await;
        if res.is_err() {
            res = wx
                .cdn_download_media(&session.wxid, 2, &aes_key, &mid_url, mid_len, "")
                .await;
        }
    }
    if res.is_err() && !aes_key.is_empty() && !big_url.is_empty() {
        res = wx.cdn_download_image(&session.wxid, &aes_key, &big_url).await;
        if res.is_err() {
            res = wx
                .cdn_download_media(&session.wxid, 2, &aes_key, &big_url, hd_len.max(mid_len), "")
                .await;
        }
    }
    if res.is_err() && raw_msg_id > 0 {
        let to_target = if msg.wxid.ends_with("@chatroom")
            || msg.wxid.ends_with("@im.chatroom")
            || msg.direction == "outgoing"
        {
            msg.wxid.as_str()
        } else {
            session.wxid.as_str()
        };
        res = wx
            .download_image(&session.wxid, to_target, raw_msg_id, hd_len.max(mid_len))
            .await;
    }
    let bytes = res.ok()?;
    if bytes.is_empty() || bytes.len() > MAX_RAW_IMAGE_BYTES {
        return None;
    }
    if let Ok(att_id) =
        cache_telegram_media(store, &bytes, &format!("image-{}.jpg", msg.id), "image").await
    {
        let mut updated = msg.clone();
        updated.attachment_id = Some(att_id);
        let _ = store.insert_inbox_message(&updated).await;
    }
    Some(bytes)
}

async fn load_or_fetch_text_doc(
    store: &dyn bridge_storage::BridgeStore,
    wx: &WechatPadClient,
    msg: &InboxMessage,
) -> Option<(String, Vec<u8>)> {
    if let Some(att_id) = msg.attachment_id.as_deref().filter(|s| !s.trim().is_empty())
        && let Some((bytes, meta)) =
            read_cached_attachment(store, att_id, MAX_DOC_DOWNLOAD_BYTES as usize).await
    {
        let name = extract_doc_filename(msg, meta.as_ref());
        let mime = meta
            .as_ref()
            .and_then(|v| v.get("mime").and_then(Value::as_str))
            .unwrap_or("");
        if is_readable_text_doc(&name, mime) {
            return Some((
                if name.is_empty() {
                    format!("file-{}.txt", msg.id)
                } else {
                    name
                },
                bytes,
            ));
        }
        return None;
    }

    let xml = extract_source_xml(msg.source.as_deref())?;
    let app = bridge_core::parse_app_msg(&xml)?;
    let name = if !app.title.trim().is_empty() {
        app.title.trim().to_string()
    } else {
        extract_doc_filename(msg, None)
    };
    if !is_readable_text_doc(&name, "") || app.total_len > MAX_DOC_DOWNLOAD_BYTES {
        return None;
    }
    let session = store.get_session().await.ok()??;
    let src: Value = msg
        .source
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(Value::Null);
    let raw_msg_id = src
        .get("MsgId")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0);
    let mut res: anyhow::Result<Vec<u8>> = Err(anyhow::anyhow!("no file source"));
    if !app.tp_url.is_empty() {
        res = wx
            .download_tp_media(&app.tp_url, &app.tp_auth_key, &app.aes_key, false)
            .await;
    }
    if res.is_err() && (!app.attach_id.is_empty() || msg.remote_id.is_some()) {
        res = wx
            .download_file_v6(
                &session.wxid,
                &msg.wxid,
                raw_msg_id,
                msg.remote_id.as_deref().unwrap_or(""),
                &xml,
                &app.attach_id,
                app.total_len,
            )
            .await;
    }
    if res.is_err() && !app.aes_key.is_empty() && !app.cdn_attach_url.is_empty() {
        res = wx
            .cdn_download_media(
                &session.wxid,
                8,
                &app.aes_key,
                &app.cdn_attach_url,
                app.total_len,
                &app.md5,
            )
            .await;
    }
    let bytes = res.ok()?;
    if bytes.is_empty() || bytes.len() > MAX_DOC_DOWNLOAD_BYTES as usize {
        return None;
    }
    if let Ok(att_id) = cache_telegram_media(store, &bytes, &name, "file").await {
        let mut updated = msg.clone();
        updated.attachment_id = Some(att_id);
        let _ = store.insert_inbox_message(&updated).await;
    }
    Some((name, bytes))
}

#[derive(Debug, Default)]
pub struct AiChatContext {
    pub history_text: String,
    pub history_count: usize,
    pub image_data_urls: Vec<String>,
    pub doc_count: usize,
}

/// Builds chronological chat context for `/ai`, enriching readable text documents
/// (`.md`, `.txt`, `.json`, code files, etc.) for all models and attaching recent
/// images only when `include_images` is true (model supports vision).
pub async fn build_chat_ai_context(
    store: &dyn bridge_storage::BridgeStore,
    wx: &WechatPadClient,
    wxid: &str,
    limit: i32,
    include_images: bool,
    en: bool,
) -> AiChatContext {
    let fetch_limit = i64::from(limit.clamp(1, 200)).saturating_mul(3).clamp(1, 600);
    let rows = store
        .list_inbox_messages(wxid, None, fetch_limit)
        .await
        .unwrap_or_default();

    let mut candidates: Vec<InboxMessage> = rows
        .into_iter()
        .filter(|m| !m.body.trim_start().starts_with('/'))
        .filter(|m| {
            !m.body.trim().is_empty()
                || matches!(
                    m.msg_type.as_deref().unwrap_or(""),
                    "image"
                        | "voice"
                        | "video"
                        | "emoji"
                        | "file"
                        | "location"
                        | "link"
                        | "red_packet"
                        | "transfer"
                        | "channels"
                        | "video_account"
                        | "video_channel"
                        | "mini_app"
                        | "miniapp"
                )
        })
        .collect();
    let keep = (limit as usize).max(1);
    if candidates.len() > keep {
        candidates = candidates.split_off(candidates.len() - keep);
    }

    // Select the most recent candidate images & text documents (chronological order preserved).
    let mut selected_image_ids: HashSet<i64> = HashSet::new();
    if include_images {
        for m in candidates.iter().rev() {
            if m.msg_type.as_deref() == Some("image") {
                selected_image_ids.insert(m.id);
                if selected_image_ids.len() >= MAX_AI_IMAGES {
                    break;
                }
            }
        }
    }

    let mut selected_doc_ids: HashSet<i64> = HashSet::new();
    for m in candidates.iter().rev() {
        if m.msg_type.as_deref() == Some("file") {
            let candidate_name = extract_doc_filename(m, None);
            if candidate_name.is_empty() || is_readable_text_doc(&candidate_name, "") {
                selected_doc_ids.insert(m.id);
                if selected_doc_ids.len() >= MAX_AI_DOCS {
                    break;
                }
            }
        }
    }

    let mut lines = Vec::with_capacity(candidates.len());
    let mut image_data_urls = Vec::new();
    let mut total_image_bytes = 0usize;
    let mut total_doc_chars = 0usize;
    let mut doc_count = 0usize;

    for m in &candidates {
        let who = if m.direction == "outgoing" {
            if en { "Me" } else { "我" }
        } else {
            m.sender_name.as_deref().unwrap_or(&m.direction)
        };
        let msg_type = m.msg_type.as_deref().unwrap_or("");
        let trimmed = m.body.trim();

        if msg_type == "image" {
            let mut image_tag = if en {
                "[Image]".to_string()
            } else {
                "[图片]".to_string()
            };
            if include_images
                && selected_image_ids.contains(&m.id)
                && total_image_bytes < MAX_TOTAL_IMAGE_BYTES
                && let Some(bytes) = load_or_fetch_image_bytes(store, wx, m).await
                && let Some(data_url) = prepare_ai_image_data_url(&bytes)
            {
                let approx_raw = data_url.len() * 3 / 4;
                if total_image_bytes + approx_raw <= MAX_TOTAL_IMAGE_BYTES {
                    total_image_bytes += approx_raw;
                    image_data_urls.push(data_url);
                    let idx = image_data_urls.len();
                    image_tag = if en {
                        format!("[Image #{idx}]")
                    } else {
                        format!("[图片 #{idx}]")
                    };
                }
            }
            if !trimmed.is_empty() && trimmed != "[图片]" && !trimmed.eq_ignore_ascii_case("[image]") {
                let caption: String = trimmed.chars().take(600).collect();
                lines.push(format!("{who}: {image_tag} {caption}"));
            } else {
                lines.push(format!("{who}: {image_tag}"));
            }
            continue;
        }

        if msg_type == "file" {
            let fallback_name = extract_doc_filename(m, None);
            if selected_doc_ids.contains(&m.id)
                && total_doc_chars < MAX_TOTAL_DOC_CHARS
                && let Some((doc_name, bytes)) = load_or_fetch_text_doc(store, wx, m).await
            {
                let budget = (MAX_TOTAL_DOC_CHARS - total_doc_chars).min(MAX_CHARS_PER_DOC);
                if let Some(snippet) = decode_text_doc_snippet(&bytes, budget) {
                    total_doc_chars += snippet.chars().count();
                    doc_count += 1;
                    lines.push(format!(
                        "{who}: [文档: {doc_name}]\n<file name=\"{doc_name}\">\n{snippet}\n</file>"
                    ));
                    continue;
                }
            }
            if !fallback_name.is_empty() {
                lines.push(format!("{who}: [文件: {fallback_name}]"));
            } else if !trimmed.is_empty() {
                let text: String = trimmed.chars().take(1000).collect();
                lines.push(format!("{who}: {text}"));
            } else {
                lines.push(format!("{who}: [文件]"));
            }
            continue;
        }

        let content = if !trimmed.is_empty() {
            trimmed.chars().take(1000).collect::<String>()
        } else {
            match msg_type {
                "voice" => "[语音]".to_string(),
                "video" => "[视频]".to_string(),
                "emoji" => "[表情]".to_string(),
                "location" => "[位置]".to_string(),
                "link" => "[链接]".to_string(),
                "red_packet" => "[红包]".to_string(),
                "transfer" => "[转账]".to_string(),
                "channels" | "video_account" | "video_channel" => "[视频号]".to_string(),
                "mini_app" | "miniapp" => "[小程序]".to_string(),
                _ => continue,
            }
        };
        lines.push(format!("{who}: {content}"));
    }

    AiChatContext {
        history_count: lines.len(),
        history_text: lines.join("\n"),
        image_data_urls,
        doc_count,
    }
}

#[derive(Debug)]
pub struct AiCompletionError {
    pub code: &'static str,
    pub detail: String,
}

impl std::fmt::Display for AiCompletionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.detail.is_empty() {
            write!(f, "{}", self.code)
        } else {
            write!(f, "{}", self.detail)
        }
    }
}

impl std::error::Error for AiCompletionError {}

/// Executes an OpenAI-compatible chat completion with optional multimodal `image_url`
/// blocks. If the model/proxy rejects the multimodal payload, records negative vision
/// support in the runtime cache and automatically retries as pure text.
pub async fn call_ai_chat_completion(
    api_url: &str,
    api_key: &str,
    model: &str,
    sys_prompt: &str,
    user_prompt: &str,
    image_data_urls: &[String],
) -> Result<(String, bool), AiCompletionError> {
    let (endpoint, _, _) = normalize_ai_endpoints(api_url).map_err(|code| AiCompletionError {
        code,
        detail: "Invalid AI API URL".to_string(),
    })?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| AiCompletionError {
            code: "aiConnectionFailed",
            detail: e.to_string(),
        })?;

    let send_once = |with_images: bool, use_completion_tokens: bool| {
        let user_content = if with_images && !image_data_urls.is_empty() {
            let mut parts = vec![json!({ "type": "text", "text": user_prompt })];
            for url in image_data_urls {
                parts.push(json!({
                    "type": "image_url",
                    "image_url": { "url": url, "detail": "auto" }
                }));
            }
            Value::Array(parts)
        } else {
            Value::String(user_prompt.to_string())
        };
        let mut payload = json!({
            "model": model,
            "temperature": 0.7,
            "messages": [
                { "role": "system", "content": sys_prompt },
                { "role": "user", "content": user_content }
            ]
        });
        if use_completion_tokens {
            payload["max_completion_tokens"] = json!(800);
        } else {
            payload["max_tokens"] = json!(800);
        }
        client
            .post(&endpoint)
            .bearer_auth(api_key.trim())
            .json(&payload)
            .send()
    };

    let mut with_images = !image_data_urls.is_empty();
    let mut use_completion_tokens = false;
    let mut resp = send_once(with_images, use_completion_tokens)
        .await
        .map_err(|e| AiCompletionError {
            code: "aiConnectionFailed",
            detail: e.to_string(),
        })?;

    for _ in 0..2 {
        let status = resp.status().as_u16();
        if status == 400 || status == 415 || status == 422 {
            let body_txt = resp.text().await.unwrap_or_default();
            let lower = body_txt.to_ascii_lowercase();
            if !use_completion_tokens
                && (lower.contains("max_tokens") || lower.contains("max_completion_tokens"))
            {
                use_completion_tokens = true;
                resp = send_once(with_images, use_completion_tokens)
                    .await
                    .map_err(|e| AiCompletionError {
                        code: "aiConnectionFailed",
                        detail: e.to_string(),
                    })?;
                continue;
            }
            if with_images {
                // Model or upstream proxy rejected multimodal payload — remember and retry text-only.
                record_model_vision_support(api_url, model, false);
                with_images = false;
                resp = send_once(false, use_completion_tokens)
                    .await
                    .map_err(|e| AiCompletionError {
                        code: "aiConnectionFailed",
                        detail: e.to_string(),
                    })?;
                continue;
            }
            return Err(AiCompletionError {
                code: "aiRequestRejected",
                detail: format!("HTTP {status}: {}", body_txt.chars().take(240).collect::<String>()),
            });
        }
        break;
    }

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body_txt = resp.text().await.unwrap_or_default();
        let code = match status {
            401 | 403 => "aiUnauthorized",
            404 => "aiEndpointMissing",
            429 => "aiRateLimited",
            _ => "aiRequestRejected",
        };
        return Err(AiCompletionError {
            code,
            detail: format!("HTTP {status}: {}", body_txt.chars().take(240).collect::<String>()),
        });
    }

    let bytes = resp.bytes().await.map_err(|e| AiCompletionError {
        code: "aiConnectionFailed",
        detail: e.to_string(),
    })?;
    if bytes.len() > 1024 * 1024 {
        return Err(AiCompletionError {
            code: "aiResponseTooLarge",
            detail: "AI response too large".to_string(),
        });
    }
    let parsed = serde_json::from_slice::<Value>(&bytes).map_err(|_| AiCompletionError {
        code: "aiInvalidResponse",
        detail: "Invalid AI JSON response".to_string(),
    })?;
    if with_images {
        record_model_vision_support(api_url, model, true);
    }
    Ok((extract_ai_content(&parsed), with_images))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vision_classifier_distinguishes_multimodal_and_text_only_models() {
        for yes in [
            "gemini-3.5-flash-lite",
            "gemini-3.1-pro-preview",
            "google/gemini-2.5-flash",
            "gpt-4o",
            "gpt-4o-mini",
            "gpt-4.1-mini",
            "gpt-5.4-mini",
            "claude-3-5-sonnet-20241022",
            "anthropic/claude-sonnet-4",
            "qwen2.5-vl-72b-instruct",
            "glm-4v-plus",
            "deepseek-vl2",
            "grok-3",
            "llama-4-scout",
        ] {
            assert!(infer_model_supports_vision(yes), "expected vision=true for {yes}");
        }
        for no in [
            "",
            "deepseek-chat",
            "deepseek-reasoner",
            "deepseek-r1",
            "deepseek-v3",
            "gpt-3.5-turbo",
            "gpt-4",
            "o1-mini",
            "o3-mini",
            "qwen-max",
            "qwen-plus",
            "glm-4-flash",
            "moonshot-v1-8k",
            "kimi-k2",
            "llama-3.1-70b-instruct",
            "gemini-embedding-001",
            "my-custom-text-model",
        ] {
            assert!(!infer_model_supports_vision(no), "expected vision=false for {no}");
        }
    }

    #[test]
    fn runtime_vision_cache_overrides_heuristic() {
        let url = "https://unit-test-vision.example/v1/chat/completions";
        assert!(model_supports_vision(url, "gemini-3.5-flash-lite"));
        record_model_vision_support(url, "gemini-3.5-flash-lite", false);
        assert!(!model_supports_vision(url, "gemini-3.5-flash-lite"));
        record_model_vision_support(url, "gemini-3.5-flash-lite", true);
        assert!(model_supports_vision(url, "gemini-3.5-flash-lite"));
    }

    #[test]
    fn readable_text_doc_filter_and_snippet_decoder() {
        assert!(is_readable_text_doc("README.md", ""));
        assert!(is_readable_text_doc("notes.TXT", ""));
        assert!(is_readable_text_doc("config.yaml", ""));
        assert!(is_readable_text_doc("unknown", "text/markdown"));
        assert!(!is_readable_text_doc("archive.zip", "application/zip"));
        assert!(!is_readable_text_doc("report.pdf", "application/pdf"));

        let md = "\u{feff}# 标题\n\n```rust\nfn main() {}\n```\n";
        let decoded = decode_text_doc_snippet(md.as_bytes(), 100).unwrap();
        assert!(decoded.starts_with("# 标题"));
        assert!(decoded.contains("fn main() {}"));

        assert!(decode_text_doc_snippet(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR", 100).is_none());
        let long = "你好世界".repeat(20);
        let trunc = decode_text_doc_snippet(long.as_bytes(), 10).unwrap();
        assert!(trunc.contains("已截断"));
    }
}

use super::*;
use base64::Engine as _;
use chrono::{Datelike as _, Local, TimeZone as _};
use std::collections::HashSet;
use std::sync::OnceLock;
use wechat_pad::WechatPadClient;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiTaskMode {
    Reply,
    Analyze,
}

impl AiTaskMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reply => "reply",
            Self::Analyze => "analyze",
        }
    }

    pub fn max_tokens(self) -> u32 {
        match self {
            Self::Reply => 1500,
            Self::Analyze => 2400,
        }
    }
}

/// Detects whether the user's instruction asks for summarization / Q&A / translation /
/// image or document analysis rather than 3 short ready-to-send chat replies.
pub fn infer_ai_task_mode(prompt: &str) -> AiTaskMode {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return AiTaskMode::Reply;
    }
    let lower = trimmed.to_ascii_lowercase();
    let analyze_keywords = [
        "总结",
        "概括",
        "提炼",
        "整理",
        "复盘",
        "汇总",
        "梳理",
        "要点",
        "待办",
        "行动项",
        "分析",
        "解读",
        "翻译",
        "解释",
        "啥意思",
        "什么意思",
        "讲了什么",
        "讲什么",
        "写了什么",
        "写什么",
        "说了什么",
        "说什么",
        "是什么",
        "帮我看",
        "看看这",
        "图里",
        "图片里",
        "截图",
        "照片",
        "文档",
        "文件",
        "提取",
        "列出来",
        "对比",
        "查一下",
        "summarize",
        "summary",
        "recap",
        "tl;dr",
        "tldr",
        "explain",
        "translate",
        "analyze",
        "analyse",
        "what is",
        "what does",
        "extract",
    ];
    if analyze_keywords.iter().any(|k| lower.contains(k)) {
        return AiTaskMode::Analyze;
    }
    AiTaskMode::Reply
}

fn is_ai_preamble_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    (trimmed.ends_with('：') || trimmed.ends_with(':'))
        && (trimmed.contains("建议")
            || trimmed.contains("回复")
            || trimmed.contains("选项")
            || trimmed.contains("如下")
            || trimmed.starts_with("好的")
            || trimmed.starts_with("当然")
            || lower.starts_with("here are")
            || lower.starts_with("sure")
            || lower.starts_with("suggestions"))
}

/// Cleans and extracts ready-to-send reply lines from raw LLM output, stripping
/// numbering, quotes, markdown bullets, and accidental preamble lines.
pub fn extract_reply_suggestions(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in raw.lines() {
        let mut s = raw_line.trim();
        if s.is_empty() || is_ai_preamble_line(s) {
            continue;
        }
        if let Some(rest) = s
            .strip_prefix("- ")
            .or_else(|| s.strip_prefix("• "))
            .or_else(|| s.strip_prefix("* "))
        {
            s = rest.trim();
        } else {
            let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits > 0 && digits <= 2 {
                let after = &s[digits..];
                if let Some(rest) = after
                    .strip_prefix(". ")
                    .or_else(|| after.strip_prefix("、"))
                    .or_else(|| after.strip_prefix(") "))
                    .or_else(|| after.strip_prefix("）"))
                    .or_else(|| after.strip_prefix('.'))
                {
                    s = rest.trim();
                }
            }
        }
        // Strip optional leading tone tags like `[简洁] ` or `【委婉】`.
        for (open, close) in [('【', '】'), ('[', ']')] {
            if let Some(after_open) = s.strip_prefix(open)
                && let Some(idx) = after_open.find(close)
                && idx > 0
                && idx <= 24
            {
                let rest = after_open[idx + close.len_utf8()..].trim();
                let rest = rest.strip_prefix('：').or_else(|| rest.strip_prefix(':')).unwrap_or(rest).trim();
                if !rest.is_empty() {
                    s = rest;
                }
            }
        }
        for (open, close) in [('"', '"'), ('\'', '\''), ('“', '”'), ('「', '」')] {
            if let Some(inner) = s.strip_prefix(open).and_then(|v| v.strip_suffix(close)) {
                s = inner.trim();
                break;
            }
        }
        if s.is_empty() || is_ai_preamble_line(s) {
            continue;
        }
        if seen.insert(s.to_string()) {
            out.push(s.to_string());
            if out.len() >= 4 {
                break;
            }
        }
    }
    out
}

/// Builds high-signal system & user prompts tailored for Reply vs Analyze mode,
/// including session metadata, optional custom persona prompt, and media hints.
pub fn build_ai_prompts(
    mode: AiTaskMode,
    ctx: &AiChatContext,
    extra_prompt: &str,
    custom_system_prompt: Option<&str>,
    en: bool,
) -> (String, String) {
    let custom = custom_system_prompt.map(str::trim).filter(|s| !s.is_empty());
    let base_sys = match (mode, en) {
        (AiTaskMode::Reply, false) => concat!(
            "你是用户的微信私密回复助手。\n",
            "核心要求：\n",
            "1. 仔细模仿聊天记录中「我」的真实说话风格（句长、口语程度、标点习惯、语气词），自然得体，绝不出现“好的，没问题！很高兴为您提供帮助”这类客服腔或 AI 套话。\n",
            "2. 结合当前时间、会话类型、引用回复关系，以及附带的图片或文档内容来理解语境。\n",
            "3. 严格输出 3 条风格/角度有所区分、可直接发出的短回复（例如：简洁直接 / 自然友好 / 委婉或轻松备选）。\n",
            "4. 每条单独占一行；严禁输出开场白、序号、项目符号、风格标签、引号或任何额外解释。"
        ),
        (AiTaskMode::Reply, true) => concat!(
            "You are the user's private WeChat reply assistant.\n",
            "Rules:\n",
            "1. Match the real tone, length, and punctuation of 'Me' in the chat history. Avoid stiff or overly polite AI phrasing.\n",
            "2. Use the current time, chat context, quote references, and any attached images/documents.\n",
            "3. Output exactly 3 distinct, ready-to-send replies (e.g. concise / friendly / polite alternative).\n",
            "4. One reply per line. No preamble, numbering, bullets, labels, quotes, or explanations."
        ),
        (AiTaskMode::Analyze, false) => concat!(
            "你是用户的微信私密聊天与文档/图片分析助手。\n",
            "核心要求：\n",
            "1. 严格基于聊天记录、附带的真实图片与文档内容作答，不编造未出现的信息。\n",
            "2. 回答简洁清晰、重点突出；如果是总结聊天或文档，请提炼核心结论、关键细节与待办事项。\n",
            "3. 直接输出分析结果，不需要客套开场白，也不用强行改写成聊天回复。"
        ),
        (AiTaskMode::Analyze, true) => concat!(
            "You are the user's private WeChat chat, image, and document analysis assistant.\n",
            "Rules:\n",
            "1. Answer strictly from the chat history and any attached images or documents without fabricating details.\n",
            "2. Keep the output clear, concise, and structured (key takeaways, details, action items when summarizing).\n",
            "3. Output the analysis directly without filler preamble."
        ),
    };
    let sys_prompt = if let Some(extra_sys) = custom {
        if en {
            format!("{base_sys}\n\nUser custom style/instructions:\n{extra_sys}")
        } else {
            format!("{base_sys}\n\n用户自定义风格与约束：\n{extra_sys}")
        }
    } else {
        base_sys.to_string()
    };

    let media_hint = if !ctx.image_data_urls.is_empty() && ctx.doc_count > 0 {
        if en {
            " (Images marked [Image #N] are attached in order; text/Markdown docs are embedded inline.)"
        } else {
            "（标注 [图片 #N] 的消息已按顺序附带真实图片，文档正文已内嵌在 <file> 标签中。）"
        }
    } else if !ctx.image_data_urls.is_empty() {
        if en {
            " (Images marked [Image #N] are attached in order.)"
        } else {
            "（标注 [图片 #N] 的消息已按顺序附带真实图片。）"
        }
    } else if ctx.doc_count > 0 {
        if en {
            " (Text/Markdown document contents are embedded inline in <file> tags.)"
        } else {
            "（文本/Markdown 文档正文已内嵌在 <file> 标签中。）"
        }
    } else {
        ""
    };

    let meta_block = if ctx.header_text.is_empty() {
        String::new()
    } else {
        format!("{}\n\n", ctx.header_text)
    };
    let extra = extra_prompt.trim();
    let user_prompt = match mode {
        AiTaskMode::Reply => {
            if !ctx.history_text.is_empty() && extra.is_empty() {
                if en {
                    format!(
                        "{meta_block}Recent chat history{media_hint}:\n{}\n\nGive 3 distinct ready-to-send replies, one per line:",
                        ctx.history_text
                    )
                } else {
                    format!(
                        "{meta_block}最近聊天记录{media_hint}：\n{}\n\n请直接输出 3 条可直接发送的回复建议（每条一行，无编号无引号）：",
                        ctx.history_text
                    )
                }
            } else if !ctx.history_text.is_empty() {
                if en {
                    format!(
                        "{meta_block}Extra instruction: {extra}\n\nRecent chat history{media_hint}:\n{}\n\nGive 3 distinct ready-to-send replies following the instruction, one per line:",
                        ctx.history_text
                    )
                } else {
                    format!(
                        "{meta_block}额外要求：{extra}\n\n最近聊天记录{media_hint}：\n{}\n\n请按要求直接输出 3 条可直接发送的回复建议（每条一行，无编号无引号）：",
                        ctx.history_text
                    )
                }
            } else if !extra.is_empty() {
                extra.to_string()
            } else if en {
                "No recent chat history yet. Give 3 short, natural greeting replies, one per line."
                    .to_string()
            } else {
                "当前暂无聊天记录，请直接输出 3 条自然简短的微信开场问候语（每条一行，无编号无引号）。"
                    .to_string()
            }
        }
        AiTaskMode::Analyze => {
            let task = if extra.is_empty() {
                if en {
                    "Summarize the key points of this conversation (including any attached images or documents)."
                } else {
                    "请简明总结这段聊天记录的核心内容（包含附带的图片或文档要点）。"
                }
            } else {
                extra
            };
            if !ctx.history_text.is_empty() {
                if en {
                    format!(
                        "{meta_block}User request: {task}\n\nChat context{media_hint}:\n{}",
                        ctx.history_text
                    )
                } else {
                    format!(
                        "{meta_block}用户要求：{task}\n\n聊天上下文{media_hint}：\n{}",
                        ctx.history_text
                    )
                }
            } else {
                task.to_string()
            }
        }
    };
    (sys_prompt, user_prompt)
}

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
    pub header_text: String,
    pub history_text: String,
    pub history_count: usize,
    pub image_data_urls: Vec<String>,
    pub doc_count: usize,
}

fn format_local_msg_time(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.format("%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

fn format_current_local_time(en: bool) -> String {
    let now = Local::now();
    if en {
        now.format("%Y-%m-%d %H:%M (%a)").to_string()
    } else {
        let wd = match now.weekday() {
            chrono::Weekday::Mon => "周一",
            chrono::Weekday::Tue => "周二",
            chrono::Weekday::Wed => "周三",
            chrono::Weekday::Thu => "周四",
            chrono::Weekday::Fri => "周五",
            chrono::Weekday::Sat => "周六",
            chrono::Weekday::Sun => "周日",
        };
        format!("{} ({wd})", now.format("%Y-%m-%d %H:%M"))
    }
}

fn extract_quote_prefix(details: Option<&Value>, en: bool) -> String {
    let Some(reply_to) = details.and_then(|d| d.get("replyTo")) else {
        return String::new();
    };
    let who = reply_to
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let preview = reply_to
        .get("preview")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if who.is_empty() && preview.is_empty() {
        return String::new();
    }
    let short_preview: String = preview.chars().take(100).collect();
    if en {
        if who.is_empty() {
            format!("[Replying to: {short_preview}] ")
        } else {
            format!("[Replying to {who}: {short_preview}] ")
        }
    } else if who.is_empty() {
        format!("[回复: {short_preview}] ")
    } else {
        format!("[回复 {who}: {short_preview}] ")
    }
}

fn format_rich_metadata_line(msg: &InboxMessage, details: Option<&Value>) -> Option<String> {
    let msg_type = msg.msg_type.as_deref().unwrap_or("");
    if msg_type == "chat_histroy"
        && let Some(xml) = extract_source_xml(msg.source.as_deref())
        && let Some(tr) = build_transcript_json(&xml)
    {
        let title = tr["title"].as_str().unwrap_or("聊天记录");
        let mut snippet_lines = Vec::new();
        let mut char_count = 0usize;
        for entry in tr["entries"].as_array().into_iter().flatten().take(20) {
            let sender = entry["sender"].as_str().unwrap_or("");
            let text = entry["text"].as_str().unwrap_or("").trim();
            if text.is_empty() {
                continue;
            }
            let line = if sender.is_empty() {
                text.chars().take(180).collect::<String>()
            } else {
                format!("{sender}: {}", text.chars().take(180).collect::<String>())
            };
            if char_count + line.chars().count() > 1200 {
                break;
            }
            char_count += line.chars().count();
            snippet_lines.push(line);
        }
        if !snippet_lines.is_empty() {
            return Some(format!(
                "[合并转发: {title}]\n<transcript>\n{}\n</transcript>",
                snippet_lines.join("\n")
            ));
        }
    }
    if matches!(msg_type, "link" | "official_account" | "article")
        && let Some(d) = details
    {
        if let Some(articles) = d.get("articles").and_then(Value::as_array)
            && !articles.is_empty()
        {
            let titles: Vec<String> = articles
                .iter()
                .take(4)
                .filter_map(|a| {
                    let t = a.get("title").and_then(Value::as_str).map(str::trim).unwrap_or("");
                    let desc = a.get("description").and_then(Value::as_str).map(str::trim).unwrap_or("");
                    if t.is_empty() && desc.is_empty() {
                        None
                    } else if desc.is_empty() {
                        Some(t.to_string())
                    } else {
                        Some(format!("{t}（{}）", desc.chars().take(100).collect::<String>()))
                    }
                })
                .collect();
            if !titles.is_empty() {
                return Some(format!("[文章: {}]", titles.join(" / ")));
            }
        }
        let title = d.get("title").and_then(Value::as_str).map(str::trim).unwrap_or("");
        let desc = d.get("description").and_then(Value::as_str).map(str::trim).unwrap_or("");
        if !title.is_empty() {
            return Some(if desc.is_empty() {
                format!("[链接: {title}]")
            } else {
                format!("[链接: {title} — {}]", desc.chars().take(160).collect::<String>())
            });
        }
    }
    if matches!(msg_type, "video_account" | "video_channel" | "channels")
        && let Some(va) = details.and_then(|d| d.get("videoAccount"))
    {
        let nick = va.get("nickname").and_then(Value::as_str).map(str::trim).unwrap_or("");
        let desc = va.get("description").and_then(Value::as_str).map(str::trim).unwrap_or("");
        if !nick.is_empty() || !desc.is_empty() {
            return Some(format!(
                "[视频号: {} {}]",
                nick,
                desc.chars().take(160).collect::<String>()
            ));
        }
    }
    None
}

/// Builds chronological chat context for `/ai`, including session metadata, timestamps,
/// quote references, forwarded transcripts, readable text documents (`.md`, `.txt`, `.json`,
/// code files, etc.), and recent images (only when `include_images` is true).
pub async fn build_chat_ai_context(
    store: &dyn bridge_storage::BridgeStore,
    wx: &WechatPadClient,
    wxid: &str,
    limit: i32,
    include_images: bool,
    en: bool,
    focus_message_id: Option<i64>,
) -> AiChatContext {
    let is_group = wxid.ends_with("@chatroom") || wxid.ends_with("@im.chatroom");
    let chat_title = if is_group {
        store
            .get_room(wxid)
            .await
            .ok()
            .flatten()
            .map(|r| r.display_name().to_string())
            .filter(|s| !s.trim().is_empty())
    } else {
        store
            .get_contact(wxid)
            .await
            .ok()
            .flatten()
            .map(|c| c.display_name().to_string())
            .filter(|s| !s.trim().is_empty())
    }
    .unwrap_or_else(|| wxid.to_string());

    let self_name = if let Ok(Some(session)) = store.get_session().await {
        let mut name = if is_group {
            store
                .list_room_members(wxid)
                .await
                .unwrap_or_default()
                .into_iter()
                .find(|m| m.wxid == session.wxid)
                .map(|m| m.best_name().to_string())
                .filter(|s| !s.trim().is_empty())
        } else {
            None
        };
        if name.is_none() {
            name = store
                .get_contact(&session.wxid)
                .await
                .ok()
                .flatten()
                .map(|c| c.display_name().to_string())
                .filter(|s| !s.trim().is_empty());
        }
        name
    } else {
        None
    };

    let mut header_parts = vec![if en {
        format!("Current time: {}", format_current_local_time(true))
    } else {
        format!("当前时间：{}", format_current_local_time(false))
    }];
    header_parts.push(if en {
        format!(
            "Chat: {} ({})",
            chat_title,
            if is_group { "WeChat group" } else { "1-on-1 chat" }
        )
    } else {
        format!(
            "会话：{}「{}」",
            if is_group { "微信群聊" } else { "微信私聊" },
            chat_title
        )
    });
    if let Some(me) = self_name {
        header_parts.push(if en {
            format!("My display name: {me}")
        } else {
            format!("我的昵称：{me}")
        });
    }
    let header_text = header_parts.join(" | ");

    let fetch_limit = i64::from(limit.clamp(1, 200)).saturating_mul(3).clamp(1, 600);
    let rows = store
        .list_inbox_messages(wxid, None, fetch_limit)
        .await
        .unwrap_or_default();

    let mut candidates: Vec<InboxMessage> = rows
        .into_iter()
        .filter(|m| !m.body.trim_start().starts_with('/'))
        .filter(|m| {
            focus_message_id == Some(m.id)
                || !m.body.trim().is_empty()
                || matches!(
                    m.msg_type.as_deref().unwrap_or(""),
                    "image"
                        | "voice"
                        | "video"
                        | "emoji"
                        | "file"
                        | "location"
                        | "link"
                        | "official_account"
                        | "article"
                        | "chat_histroy"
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

    // Ensure an explicitly focused message (e.g. from older scrollback) is always included.
    if let Some(fid) = focus_message_id
        && !candidates.iter().any(|m| m.id == fid)
        && let Ok(Some(focused)) = store.get_inbox_message(fid).await
        && focused.wxid == wxid
    {
        candidates.push(focused);
        candidates.sort_by_key(|m| (m.timestamp, m.id));
    }

    let keep = (limit as usize).max(1);
    if candidates.len() > keep {
        if let Some(fid) = focus_message_id
            && let Some(pos) = candidates.iter().position(|m| m.id == fid)
        {
            let start = pos.saturating_sub(keep / 2);
            let end = (start + keep).min(candidates.len());
            let adjusted_start = end.saturating_sub(keep);
            candidates = candidates[adjusted_start..end].to_vec();
        } else {
            candidates = candidates.split_off(candidates.len() - keep);
        }
    }

    // Select candidate images & text documents, ALWAYS prioritizing `focus_message_id` first.
    let mut selected_image_ids: HashSet<i64> = HashSet::new();
    if include_images {
        if let Some(fid) = focus_message_id
            && candidates
                .iter()
                .any(|m| m.id == fid && m.msg_type.as_deref() == Some("image"))
        {
            selected_image_ids.insert(fid);
        }
        for m in candidates.iter().rev() {
            if selected_image_ids.len() >= MAX_AI_IMAGES {
                break;
            }
            if m.msg_type.as_deref() == Some("image") {
                selected_image_ids.insert(m.id);
            }
        }
    }

    let mut selected_doc_ids: HashSet<i64> = HashSet::new();
    if let Some(fid) = focus_message_id
        && let Some(fm) = candidates
            .iter()
            .find(|m| m.id == fid && m.msg_type.as_deref() == Some("file"))
    {
        let candidate_name = extract_doc_filename(fm, None);
        if candidate_name.is_empty() || is_readable_text_doc(&candidate_name, "") {
            selected_doc_ids.insert(fid);
        }
    }
    for m in candidates.iter().rev() {
        if selected_doc_ids.len() >= MAX_AI_DOCS {
            break;
        }
        if m.msg_type.as_deref() == Some("file") {
            let candidate_name = extract_doc_filename(m, None);
            if candidate_name.is_empty() || is_readable_text_doc(&candidate_name, "") {
                selected_doc_ids.insert(m.id);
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
        let ts_tag = format_local_msg_time(m.timestamp);
        let ts_prefix = if ts_tag.is_empty() {
            String::new()
        } else {
            format!("[{ts_tag}] ")
        };
        let details_val: Option<Value> = m
            .details
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok());
        let quote_prefix = extract_quote_prefix(details_val.as_ref(), en);
        let focus_marker = if focus_message_id == Some(m.id) {
            if en {
                "<<< FOCUSED MESSAGE >>> "
            } else {
                "<<< 重点关注消息 >>> "
            }
        } else {
            ""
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
            if !trimmed.is_empty()
                && trimmed != "[图片]"
                && !trimmed.eq_ignore_ascii_case("[image]")
            {
                let caption: String = trimmed.chars().take(600).collect();
                lines.push(format!(
                    "{focus_marker}{ts_prefix}{who}: {quote_prefix}{image_tag} {caption}"
                ));
            } else {
                lines.push(format!("{focus_marker}{ts_prefix}{who}: {quote_prefix}{image_tag}"));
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
                        "{focus_marker}{ts_prefix}{who}: {quote_prefix}[文档: {doc_name}]\n<file name=\"{doc_name}\">\n{snippet}\n</file>"
                    ));
                    continue;
                }
            }
            if !fallback_name.is_empty() {
                lines.push(format!(
                    "{focus_marker}{ts_prefix}{who}: {quote_prefix}[文件: {fallback_name}]"
                ));
            } else if !trimmed.is_empty() {
                let text: String = trimmed.chars().take(1000).collect();
                lines.push(format!("{focus_marker}{ts_prefix}{who}: {quote_prefix}{text}"));
            } else {
                lines.push(format!("{focus_marker}{ts_prefix}{who}: {quote_prefix}[文件]"));
            }
            continue;
        }

        if let Some(rich) = format_rich_metadata_line(m, details_val.as_ref()) {
            lines.push(format!("{focus_marker}{ts_prefix}{who}: {quote_prefix}{rich}"));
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
        lines.push(format!("{focus_marker}{ts_prefix}{who}: {quote_prefix}{content}"));
    }

    AiChatContext {
        header_text,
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
    max_tokens: u32,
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
        let effective_max = max_tokens.clamp(256, 4096);
        if use_completion_tokens {
            payload["max_completion_tokens"] = json!(effective_max);
        } else {
            payload["max_tokens"] = json!(effective_max);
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

    #[test]
    fn task_mode_inference_and_preamble_stripping() {
        assert_eq!(infer_ai_task_mode(""), AiTaskMode::Reply);
        assert_eq!(infer_ai_task_mode("委婉拒绝"), AiTaskMode::Reply);
        assert_eq!(infer_ai_task_mode("帮我总结一下这个文档"), AiTaskMode::Analyze);
        assert_eq!(infer_ai_task_mode("截图里写了什么"), AiTaskMode::Analyze);
        assert_eq!(infer_ai_task_mode("翻译刚才那段"), AiTaskMode::Analyze);

        let raw = "好的，以下是为您生成的 3 条回复建议：\n1. [简洁] 没问题，明天见\n2. “好的，那就定在十点吧”\n- 【委婉】明天可能有点赶，方便改后天吗？\n";
        let extracted = extract_reply_suggestions(raw);
        assert_eq!(
            extracted,
            vec![
                "没问题，明天见",
                "好的，那就定在十点吧",
                "明天可能有点赶，方便改后天吗？",
            ]
        );
    }
}

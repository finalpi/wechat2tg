use crate::bridge::Bridge;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;
use telegram::{SendOptions, TelegramError, TgMessage, TgMessageReaction};
use tokio::sync::{Mutex, Semaphore};

const MAX_SIZE: u64 = 20 * 1024 * 1024;
static PACK_LOCK: Mutex<()> = Mutex::const_new(());
static QUEUE: Semaphore = Semaphore::const_new(8);

fn source(msg: &TgMessage) -> Option<(&str, Option<u64>)> {
    if msg.has_protected_content {
        return None;
    }
    if let Some(s) = &msg.sticker {
        return (!s.is_animated).then_some((s.file_id.as_str(), s.file_size));
    }
    if let Some(a) = &msg.animation {
        return Some((&a.file_id, a.file_size));
    }
    if let Some(p) = msg.photo.as_ref().and_then(|a| a.last()) {
        return Some((&p.file_id, p.file_size));
    }
    let d = msg.document.as_ref()?;
    matches!(
        d.mime_type.as_deref(),
        Some("image/jpeg" | "image/png" | "image/gif" | "image/webp" | "video/webm")
    )
    .then_some((d.file_id.as_str(), d.file_size))
}

/// Counts GIF image frames and total animation duration (in ms) without external crates.
fn inspect_gif(bytes: &[u8]) -> (usize, u64) {
    if bytes.len() < 13 || (!bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a")) {
        return (0, 0);
    }
    let packed = bytes[10];
    let mut i = 13usize;
    if packed & 0x80 != 0 {
        let gct = 3usize * (1usize << ((packed & 0x07) + 1));
        i = i.saturating_add(gct);
    }
    let mut frames = 0usize;
    let mut total_ms = 0u64;
    let mut cur_delay_ms = 0u64;
    while i < bytes.len() {
        match bytes[i] {
            0x21 => {
                // Extension block
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                let label = bytes[i];
                i += 1;
                if label == 0xF9 && i + 5 < bytes.len() && bytes[i] == 4 {
                    let delay_cs = u16::from_le_bytes([bytes[i + 2], bytes[i + 3]]);
                    cur_delay_ms = u64::from(delay_cs) * 10;
                }
                while i < bytes.len() {
                    let sz = usize::from(bytes[i]);
                    i += 1;
                    if sz == 0 {
                        break;
                    }
                    i = i.saturating_add(sz);
                }
            }
            0x2C => {
                // Image descriptor
                frames += 1;
                total_ms = total_ms.saturating_add(if cur_delay_ms == 0 { 100 } else { cur_delay_ms });
                cur_delay_ms = 0;
                if i + 10 > bytes.len() {
                    break;
                }
                let lpacked = bytes[i + 9];
                i += 10;
                if lpacked & 0x80 != 0 {
                    let lct = 3usize * (1usize << ((lpacked & 0x07) + 1));
                    i = i.saturating_add(lct);
                }
                if i >= bytes.len() {
                    break;
                }
                i += 1; // LZW minimum code size
                while i < bytes.len() {
                    let sz = usize::from(bytes[i]);
                    i += 1;
                    if sz == 0 {
                        break;
                    }
                    i = i.saturating_add(sz);
                }
            }
            0x3B => break,
            _ => break,
        }
    }
    (frames, total_ms)
}

async fn probe_video_duration_secs(ffmpeg: &str, src: &std::path::Path) -> Option<f64> {
    let ffprobe = if let Some(prefix) = ffmpeg.strip_suffix("ffmpeg") {
        format!("{prefix}ffprobe")
    } else if let Some(prefix) = ffmpeg.strip_suffix("ffmpeg.exe") {
        format!("{prefix}ffprobe.exe")
    } else {
        "ffprobe".to_string()
    };
    let mut cmd = tokio::process::Command::new(ffprobe);
    cmd.kill_on_drop(true)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(src);
    let out = tokio::time::timeout(Duration::from_secs(3), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().ok()
}

fn check_legacy_sticker_collection_json(
    bot_id: i64,
    owner: i64,
    digest: &str,
) -> Option<(String, bool, String)> {
    let dir = std::env::var_os("STORAGE_DIR").unwrap_or_else(|| "storage".into());
    let path = std::path::PathBuf::from(dir).join("telegram-sticker-collection.json");
    let raw = std::fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let items = val
        .get("items")
        .and_then(Value::as_object)
        .or_else(|| val.as_object())?;
    let scoped_key = format!("{bot_id}:{owner}:{digest}");
    let entry = items.get(&scoped_key).or_else(|| items.get(digest))?;
    let set_name = entry
        .get("setName")
        .or_else(|| entry.get("set"))
        .or_else(|| entry.get("pack"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())?
        .to_owned();
    let status = entry
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("done");
    let unique_id = entry
        .get("uniqueId")
        .or_else(|| entry.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    Some((set_name, status != "pending", unique_id))
}

#[derive(Debug)]
struct UserFacingError(String);

impl std::fmt::Display for UserFacingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UserFacingError {}

fn user_err(en: bool, zh: &str, en_text: &str) -> UserFacingError {
    UserFacingError(bridge_core::i18n_text(en, zh, en_text).to_string())
}

pub(crate) fn sanitize_collection_error(err: &anyhow::Error) -> String {
    if let Some(user) = err
        .downcast_ref::<UserFacingError>()
        .or_else(|| err.chain().find_map(|c| c.downcast_ref::<UserFacingError>()))
    {
        return bridge_core::escape_html(&user.0);
    }
    let msg = err.to_string();
    // Only expose deliberate user-facing messages; replace internal Rust/HTTP/FFmpeg errors.
    if msg.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)) && msg.chars().count() <= 160 {
        bridge_core::escape_html(&msg)
    } else {
        bridge_core::i18n_text(
            bridge_core::is_default_language_en(),
            "收藏未完成，请稍后重试。",
            "Failed to collect sticker. Please try again later.",
        )
        .to_string()
    }
}

fn encode_static_sticker_512(bytes: &[u8]) -> Result<Vec<u8>> {
    use image::ImageDecoder;
    let en = bridge_core::is_default_language_en();
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut decoder = reader.into_decoder()?;
    let (w, h) = decoder.dimensions();
    ensure!(
        u64::from(w) * u64::from(h) <= 40_000_000,
        user_err(en, "图片分辨率过大", "Image resolution is too large")
    );
    let orientation = decoder.orientation().ok();
    let mut img = image::DynamicImage::from_decoder(decoder)?;
    if let Some(orient) = orientation {
        img.apply_orientation(orient);
    }
    let resized = img
        .resize(512, 512, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let mut canvas = image::RgbaImage::from_pixel(512, 512, image::Rgba([0, 0, 0, 0]));
    let x = ((512u32.saturating_sub(resized.width())) / 2) as i64;
    let y = ((512u32.saturating_sub(resized.height())) / 2) as i64;
    image::imageops::overlay(&mut canvas, &resized, x, y);
    let dyn_canvas = image::DynamicImage::ImageRgba8(canvas);
    let mut out = Vec::new();
    {
        let enc = image::codecs::png::PngEncoder::new_with_quality(
            &mut out,
            image::codecs::png::CompressionType::Best,
            image::codecs::png::FilterType::Adaptive,
        );
        dyn_canvas.write_with_encoder(enc)?;
    }
    if out.len() <= 512 * 1024 {
        return Ok(out);
    }
    // Fall back to lossless WebP (valid Telegram static sticker format) if PNG > 512 KiB.
    let mut webp = std::io::Cursor::new(Vec::new());
    if dyn_canvas.write_to(&mut webp, image::ImageFormat::WebP).is_ok() {
        let data = webp.into_inner();
        if !data.is_empty() && data.len() <= 512 * 1024 {
            return Ok(data);
        }
    }
    bail!(user_err(
        en,
        "静态表情压缩后仍超过 512 KB，未添加。",
        "Static sticker still exceeds 512 KB after compression; not added.",
    ))
}
fn sha(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}
fn media_key(bot: i64, chat: i64, msg: i64) -> String {
    format!("sticker-cache:{bot}:{chat}:{msg}")
}

async fn prepare(bytes: &[u8], ffmpeg: &str) -> Result<(&'static str, Vec<u8>, bool)> {
    let en = bridge_core::is_default_language_en();
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_SIZE as usize,
        user_err(en, "原图过大或为空", "Source image is empty or too large")
    );
    let mut gif_trimmed_hint = None;
    let input = if bytes.starts_with(b"GIF8") {
        let (frames, total_ms) = inspect_gif(bytes);
        if frames <= 1 {
            // Single-frame GIF -> encode as static 512x512 sticker (`v6` parity).
            let data = encode_static_sticker_512(bytes)?;
            return Ok(("static", data, false));
        }
        gif_trimmed_hint = Some(total_ms > 3050);
        "gif"
    } else if bytes.get(4..8) == Some(b"ftyp") {
        "mov"
    } else if bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        "matroska"
    } else if bytes.get(8..12) == Some(b"WEBP") && bytes.windows(4).any(|w| w == b"ANIM") {
        "webp_pipe"
    } else {
        let data = encode_static_sticker_512(bytes)?;
        return Ok(("static", data, false));
    };
    let tmp = std::env::temp_dir().join(format!("wx-sticker-{}", uuid::Uuid::new_v4()));
    tokio::fs::create_dir(&tmp).await?;
    let result = transcode_video(&tmp, ffmpeg, bytes, input, gif_trimmed_hint).await;
    let _ = tokio::fs::remove_dir_all(&tmp).await;
    result
}

impl Bridge {
    pub(crate) async fn remember_sticker(&self, msg: &TgMessage) {
        let entry = if !msg.has_protected_content
            && msg.sticker.as_ref().is_some_and(|s| s.is_animated)
        {
            Some(json!({"chat":msg.chat.id,"id":msg.message_id,"tgs":true,"owner":self.owner_id(),"topic":msg.message_thread_id}))
        } else if let Some((file, size)) = source(msg)
            && size.unwrap_or_default() <= MAX_SIZE
        {
            Some(json!({"chat":msg.chat.id,"id":msg.message_id,"file":file,"owner":self.owner_id(),"topic":msg.message_thread_id}))
        } else {
            None
        };
        if let Some(data) = entry {
            let key = media_key(self.bot_id, msg.chat.id, msg.message_id);
            let _ = self.store.set_kv(&key, &data.to_string()).await;
            let idx_key = format!("sticker-cache-idx:{}", self.bot_id);
            let mut ring: Vec<String> = self
                .store
                .get_kv(&idx_key)
                .await
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            if ring.last().map(String::as_str) != Some(key.as_str()) {
                ring.push(key);
                if ring.len() > 5000 {
                    let drop_n = ring.len() - 5000;
                    let evicted: Vec<String> = ring.drain(..drop_n).collect();
                    for old_k in evicted {
                        let _ = self.store.set_kv(&old_k, "").await;
                    }
                }
                if let Ok(raw) = serde_json::to_string(&ring) {
                    let _ = self.store.set_kv(&idx_key, &raw).await;
                }
            }
        }
    }
    async fn sticker_allowed(&self, chat: i64, topic: Option<i64>) -> bool {
        let owner = self.owner_id();
        owner > 0
            && (chat == owner
                || self
                    .store
                    .get_binding_by_tg(chat, topic)
                    .await
                    .ok()
                    .flatten()
                    .is_some())
    }
    pub(crate) async fn handle_sticker_reaction(&self, r: TgMessageReaction) {
        let owner = self.owner_id();
        if !r.new_owner_thumb(owner, self.started_at) {
            return;
        }
        let en = self.is_en().await;
        let chat = r.chat.id;
        let msg = r.message_id;
        let key = media_key(self.bot_id, chat, msg);
        let cached = self
            .store
            .get_kv(&key)
            .await
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok());
        if let Some(ref c) = cached
            && c["chat"] == chat
            && c["id"] == msg
            && c["owner"] == owner
            && c["tgs"].as_bool() == Some(true)
        {
            let topic = c["topic"].as_i64();
            if !self.sticker_allowed(chat, topic).await {
                return;
            }
            let _ = self
                .tg
                .send_message(
                    chat,
                    bridge_core::i18n_text(
                        en,
                        "暂不支持收藏 TGS 矢量动画。",
                        "TGS animated vector stickers are not supported yet.",
                    ),
                    &SendOptions {
                        topic_id: topic,
                        reply_to_message_id: Some(msg),
                        ..Default::default()
                    },
                )
                .await;
            return;
        }
        let (bytes, topic) = if let Some(c) = cached
            && c["chat"] == chat
            && c["id"] == msg
            && c["owner"] == owner
            && let Some(file) = c["file"].as_str()
        {
            let topic = c["topic"].as_i64();
            if !self.sticker_allowed(chat, topic).await {
                return;
            }
            let Ok((_, bytes)) = self.tg.download_file_bytes(file).await else {
                return;
            };
            (bytes, topic)
        } else {
            let Some(bot) = &self.bot_mtproto else {
                if !self.sticker_allowed(chat, None).await {
                    return;
                }
                let _ = self
                    .tg
                    .send_message(
                        chat,
                        bridge_core::i18n_text(
                            en,
                            "无法从这条消息读取原表情，请回复原消息发送 /collect。",
                            "Could not read the original sticker from this message. Please reply to it with /collect.",
                        ),
                        &SendOptions {
                            reply_to_message_id: Some(msg),
                            ..Default::default()
                        },
                    )
                    .await;
                return;
            };
            if bot.bot_id() != self.bot_id
                || (chat != owner
                    && !self
                        .store
                        .list_bindings()
                        .await
                        .unwrap_or_default()
                        .iter()
                        .any(|b| b.tg_chat_id == chat))
            {
                return;
            }
            let Ok(mid) = i32::try_from(msg) else {
                return;
            };
            let fetched = tokio::time::timeout(
                Duration::from_secs(20),
                bot.historical_sticker(chat, mid, owner),
            )
            .await;
            let parse_err_topic = |s: &str| -> Option<i64> {
                s.split_once(":topic=")
                    .and_then(|(_, rest)| rest.trim().parse::<i64>().ok())
            };
            match fetched {
                Ok(Ok(data)) => data,
                Ok(Err(err)) if err.to_string().contains("untrusted historical media") => {
                    return;
                }
                Ok(Err(err)) if err.to_string().contains("sticker too large") => {
                    let err_topic = parse_err_topic(&err.to_string());
                    if !self.sticker_allowed(chat, err_topic).await {
                        return;
                    }
                    let _ = self
                        .tg
                        .send_message(
                            chat,
                            bridge_core::i18n_text(
                                en,
                                "表情文件超过 20 MB，无法收藏。",
                                "Sticker file exceeds 20 MB and cannot be collected.",
                            ),
                            &SendOptions {
                                topic_id: err_topic,
                                reply_to_message_id: Some(msg),
                                ..Default::default()
                            },
                        )
                        .await;
                    return;
                }
                Ok(Err(err)) if err.to_string().contains("tgs_unsupported") => {
                    let err_topic = parse_err_topic(&err.to_string());
                    if !self.sticker_allowed(chat, err_topic).await {
                        return;
                    }
                    let _ = self
                        .tg
                        .send_message(
                            chat,
                            bridge_core::i18n_text(
                                en,
                                "暂不支持收藏 TGS 矢量动画。",
                                "TGS animated vector stickers are not supported yet.",
                            ),
                            &SendOptions {
                                topic_id: err_topic,
                                reply_to_message_id: Some(msg),
                                ..Default::default()
                            },
                        )
                        .await;
                    return;
                }
                other => {
                    let err_topic = match &other {
                        Ok(Err(err)) => parse_err_topic(&err.to_string()),
                        _ => None,
                    };
                    if !self.sticker_allowed(chat, err_topic).await {
                        return;
                    }
                    let _ = self
                        .tg
                        .send_message(
                            chat,
                            bridge_core::i18n_text(
                                en,
                                "无法从这条消息读取原表情，请回复原消息发送 /collect。",
                                "Could not read the original sticker from this message. Please reply to it with /collect.",
                            ),
                            &SendOptions {
                                topic_id: err_topic,
                                reply_to_message_id: Some(msg),
                                ..Default::default()
                            },
                        )
                        .await;
                    return;
                }
            }
        };
        if !self.sticker_allowed(chat, topic).await {
            return;
        }
        let result = self
            .collect_media(bytes)
            .await
            .unwrap_or_else(|e| sanitize_collection_error(&e));
        let _ = self
            .tg
            .send_message(
                chat,
                &result,
                &SendOptions {
                    topic_id: topic,
                    reply_to_message_id: Some(msg),
                    disable_link_preview: Some(true),
                    ..Default::default()
                },
            )
            .await;
    }
    pub(crate) async fn collect_reply(&self, msg: &TgMessage) -> Result<Option<String>> {
        if msg.date < self.started_at
            || !self
                .sticker_allowed(msg.chat.id, msg.message_thread_id)
                .await
        {
            return Ok(None);
        }
        let en = self.is_en().await;
        let target = msg
            .real_reply()
            .filter(|t| t.chat.id == msg.chat.id && t.message_thread_id == msg.message_thread_id)
            .with_context(|| {
                user_err(
                    en,
                    "请回复图片、GIF 或视频贴纸发送“收藏”或 /collect。暂不支持 TGS 矢量动画。",
                    "Please reply to an image, GIF, or video sticker with /collect. TGS animated vector stickers are not supported.",
                )
            })?;
        if target.sticker.as_ref().is_some_and(|s| s.is_animated) {
            bail!(user_err(
                en,
                "暂不支持收藏 TGS 矢量动画；微信 GIF 和 TG 视频贴纸可以收藏。",
                "TGS animated vector stickers are not supported yet; WeChat GIFs and Telegram video stickers can be collected.",
            ));
        }
        let (file, size) = source(target).with_context(|| {
            user_err(
                en,
                "请回复图片、GIF 或视频贴纸发送“收藏”或 /collect。暂不支持 TGS 矢量动画。",
                "Please reply to an image, GIF, or video sticker with /collect. TGS animated vector stickers are not supported.",
            )
        })?;
        self.remember_sticker(target).await;
        ensure!(
            size.unwrap_or_default() <= MAX_SIZE,
            user_err(
                en,
                "原表情超过 20 MB，暂不支持收藏。",
                "Original sticker exceeds 20 MB and cannot be collected.",
            )
        );
        let (_, bytes) = self
            .tg
            .download_file_bytes(file)
            .await
            .with_context(|| {
                user_err(
                    en,
                    "表情下载失败、超时或超过 20 MB，请稍后再试。",
                    "Sticker download failed, timed out, or exceeded 20 MB. Please try again later.",
                )
            })?;
        self.collect_media(bytes).await.map(Some)
    }
    async fn collect_media(&self, bytes: Vec<u8>) -> Result<String> {
        let en = self.is_en().await;
        let _slot = QUEUE.try_acquire().with_context(|| {
            user_err(
                en,
                "收藏队列已满，请稍后再试。",
                "Collection queue is full. Please try again later.",
            )
        })?;
        let _guard = PACK_LOCK.lock().await;
        let owner = self.owner_id();
        let user = self.bot_username.as_deref().with_context(|| {
            user_err(en, "请先配置机器人账号", "Please configure the bot account first")
        })?;
        ensure!(
            owner > 0
                && user.to_ascii_lowercase().ends_with("bot")
                && user.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
            user_err(
                en,
                "无法确认收藏账号",
                "Unable to verify sticker collection account",
            )
        );
        let scope = format!("{}:{owner}", self.bot_id);
        let digest = sha(&bytes);
        let key = format!("stickers:{scope}:{digest}");
        if let Some(s) = self.store.get_kv(&key).await?
            && !s.is_empty()
        {
            let mut item: Value = serde_json::from_str(&s)?;
            let name = item["set"]
                .as_str()
                .with_context(|| user_err(en, "索引异常", "Invalid sticker index"))?
                .to_owned();
            if item["done"] != true {
                let pack = self.tg.get_sticker_pack(&name).await?.with_context(|| {
                    user_err(
                        en,
                        "上次收藏结果未知，请先核对贴纸包",
                        "Previous collection result is unknown; please check the sticker pack first",
                    )
                })?;
                ensure!(
                    pack["stickers"]
                        .as_array()
                        .is_some_and(|list| list.iter().any(|s| s["file_unique_id"] == item["id"])),
                    user_err(
                        en,
                        "上次结果未确认，不会重复添加",
                        "Previous result unconfirmed; skipped duplicate upload",
                    )
                );
                item["done"] = json!(true);
                self.store.set_kv(&key, &item.to_string()).await?;
            }
            return Ok(if en {
                format!(
                    "Already collected; skipped duplicate.\nhttps://t.me/addstickers/{name}\nOpen the link to add the sticker pack on first use. Anyone with the link may view stickers in the pack — please do not collect private images."
                )
            } else {
                format!(
                    "已收藏过，不会重复添加。\nhttps://t.me/addstickers/{name}\n首次使用请打开链接添加贴纸包。有链接的人可能访问包内表情，请勿收藏私密图片。"
                )
            });
        }
        if let Some((legacy_pack, is_done, unique_id)) =
            check_legacy_sticker_collection_json(self.bot_id, owner, &digest)
        {
            if !is_done {
                let pack = self
                    .tg
                    .get_sticker_pack(&legacy_pack)
                    .await?
                    .with_context(|| {
                        user_err(
                            en,
                            "上次收藏结果尚未确认，已停止重复上传；请检查贴纸包后再试。",
                            "Previous collection result is still unconfirmed; stopped duplicate upload. Please check the sticker pack and try again.",
                        )
                    })?;
                ensure!(
                    !unique_id.is_empty()
                        && pack["stickers"]
                            .as_array()
                            .is_some_and(|list| list.iter().any(|s| s["file_unique_id"] == unique_id)),
                    user_err(
                        en,
                        "上次收藏结果尚未确认，已停止重复上传；请检查贴纸包后再试。",
                        "Previous collection result is still unconfirmed; stopped duplicate upload. Please check the sticker pack and try again.",
                    )
                );
            }
            return Ok(if en {
                format!(
                    "Already collected; skipped duplicate.\nhttps://t.me/addstickers/{legacy_pack}\nOpen the link to add the sticker pack on first use. Anyone with the link may view stickers in the pack — please do not collect private images."
                )
            } else {
                format!(
                    "已收藏过，不会重复添加。\nhttps://t.me/addstickers/{legacy_pack}\n首次使用请打开链接添加贴纸包。有链接的人可能访问包内表情，请勿收藏私密图片。"
                )
            });
        }
        let (format, data, trimmed) = prepare(&bytes, &self.cfg.ffmpeg_bin).await?;
        let owner_key = &sha(scope.as_bytes())[..12];
        let pack_idx_key = format!("sticker-pack-idx:{scope}");
        let start_idx: u32 = self
            .store
            .get_kv(&pack_idx_key)
            .await
            .ok()
            .flatten()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|&n| (1..=100).contains(&n))
            .unwrap_or(1);
        for idx in start_idx..=100 {
            let name = format!("wx_{owner_key}_{idx}_by_{user}");
            ensure!(
                name.len() <= 64,
                user_err(en, "贴纸包名称太长", "Sticker pack name is too long")
            );
            let set = self.tg.get_sticker_pack(&name).await?;
            if let Some(pack) = &set
                && pack["stickers"]
                    .as_array()
                    .with_context(|| user_err(en, "无法读取贴纸包", "Unable to read sticker pack"))?
                    .len()
                    >= 120
            {
                let _ = self.store.set_kv(&pack_idx_key, &(idx + 1).to_string()).await;
                continue;
            }
            let uploaded = self
                .tg
                .upload_collected_sticker(owner, format, data)
                .await?;
            let file = uploaded["file_id"]
                .as_str()
                .with_context(|| user_err(en, "上传回执不完整", "Incomplete upload response"))?;
            let id = uploaded["file_unique_id"]
                .as_str()
                .with_context(|| user_err(en, "上传回执不完整", "Incomplete upload response"))?;
            let mut state = json!({"set":name,"id":id,"done":false});
            self.store.set_kv(&key, &state.to_string()).await?;
            match self
                .tg
                .save_collected_sticker(owner, &name, idx, set.is_some(), file, format)
                .await
            {
                Ok(true) => {
                    state["done"] = json!(true);
                    self.store.set_kv(&key, &state.to_string()).await?;
                    let _ = self.store.set_kv(&pack_idx_key, &idx.to_string()).await;
                }
                Err(TelegramError::Api {
                    code: 400..=499, ..
                })
                | Err(TelegramError::RateLimited { .. }) => {
                    self.store.set_kv(&key, "").await?;
                    bail!(user_err(
                        en,
                        "Telegram 拒绝添加，请检查权限或稍后重试",
                        "Telegram rejected adding the sticker. Please check permissions or try again later",
                    ));
                }
                _ => bail!(user_err(
                    en,
                    "结果未知，已停止重复添加，请先检查贴纸包",
                    "Unknown result; stopped duplicate upload. Please check the sticker pack first",
                )),
            }
            return Ok(if en {
                format!(
                    "Added to your WeChat collected sticker pack.{}\nhttps://t.me/addstickers/{name}\nOpen the link to add the sticker pack on first use. Anyone with the link may view stickers in the pack — please do not collect private images.",
                    if trimmed {
                        "\nAnimated stickers are trimmed to the first 3 seconds and compressed to meet Telegram limits."
                    } else {
                        ""
                    }
                )
            } else {
                format!(
                    "已加入微信收藏贴纸包。{}\nhttps://t.me/addstickers/{name}\n首次使用请打开链接添加贴纸包。有链接的人可能访问包内表情，请勿收藏私密图片。",
                    if trimmed {
                        "\n动图最多保留前 3 秒，已按 TG 限制压缩。"
                    } else {
                        ""
                    }
                )
            });
        }
        bail!(user_err(en, "已有贴纸包已满", "All sticker packs are full"))
    }
}

async fn transcode_video(
    tmp: &std::path::Path,
    ffmpeg: &str,
    bytes: &[u8],
    input: &str,
    trimmed_hint: Option<bool>,
) -> Result<(&'static str, Vec<u8>, bool)> {
    let src = tmp.join("input");
    let dst = tmp.join("out.webm");
    tokio::fs::write(&src, bytes).await?;
    let trimmed = match trimmed_hint {
        Some(v) => v,
        None => probe_video_duration_secs(ffmpeg, &src)
            .await
            .is_some_and(|secs| secs > 3.05),
    };
    for (fps, quality) in [(24, "36"), (15, "46"), (10, "55")] {
        let scale = format!(
            "fps={fps},scale=512:512:force_original_aspect_ratio=decrease:force_divisible_by=2,pad=512:512:(ow-iw)/2:(oh-ih)/2:color=0x00000000,setsar=1"
        );
        let mut cmd = tokio::process::Command::new(ffmpeg);
        cmd.kill_on_drop(true)
            .args([
                "-nostdin",
                "-loglevel",
                "error",
                "-y",
                "-protocol_whitelist",
                "file,pipe",
                "-f",
                input,
                "-i",
            ])
            .arg(&src)
            .args([
                "-t",
                "3",
                "-map",
                "0:v:0",
                "-an",
                "-sn",
                "-dn",
                "-vf",
                &scale,
                "-c:v",
                "libvpx-vp9",
                "-pix_fmt",
                "yuva420p",
                "-b:v",
                "0",
                "-crf",
                quality,
                "-deadline",
                "realtime",
                "-cpu-used",
                "6",
                "-threads",
                "2",
            ])
            .arg(&dst);
        let ok = tokio::time::timeout(Duration::from_secs(15), cmd.status()).await??;
        let en = bridge_core::is_default_language_en();
        ensure!(
            ok.success(),
            user_err(en, "动态表情转换失败", "Animated sticker conversion failed")
        );
        let data = tokio::fs::read(&dst).await?;
        if !data.is_empty() && data.len() <= 256 * 1024 {
            return Ok(("video", data, trimmed));
        }
    }
    bail!(user_err(
        bridge_core::is_default_language_en(),
        "动图压缩后超过 256 KB",
        "Animated sticker still exceeds 256 KB after compression",
    ))
}

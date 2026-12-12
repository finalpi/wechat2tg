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
        Some(
            "image/jpeg"
                | "image/png"
                | "image/gif"
                | "image/webp"
                | "video/webm"
                | "video/mp4"
        )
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

fn check_legacy_sticker_collection_json(digest: &str) -> Option<String> {
    let dir = std::env::var_os("STORAGE_DIR").unwrap_or_else(|| "storage".into());
    let path = std::path::PathBuf::from(dir).join("telegram-sticker-collection.json");
    let raw = std::fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let items = val.get("items").and_then(Value::as_object).or_else(|| val.as_object())?;
    let entry = items.get(digest)?;
    entry
        .get("setName")
        .or_else(|| entry.get("set"))
        .or_else(|| entry.get("pack"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned)
}
fn sha(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}
fn media_key(bot: i64, chat: i64, msg: i64) -> String {
    let hash = Sha256::digest(format!("{bot}:{chat}:{msg}").as_bytes());
    format!(
        "sticker-cache:{bot}:{}",
        u16::from_be_bytes([hash[0], hash[1]]) % 5000
    )
}

async fn prepare(bytes: &[u8], ffmpeg: &str) -> Result<(&'static str, Vec<u8>, bool)> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_SIZE as usize,
        "原图过大或为空"
    );
    let mut gif_trimmed_hint = None;
    let input = if bytes.starts_with(b"GIF8") {
        let (frames, total_ms) = inspect_gif(bytes);
        if frames <= 1 {
            // Single-frame GIF -> encode as static PNG sticker (`v6` parity).
            let reader =
                image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
            let (w, h) = reader.into_dimensions()?;
            ensure!(u64::from(w) * u64::from(h) <= 40_000_000, "图片分辨率过大");
            let img = image::load_from_memory(bytes)?.resize(
                512,
                512,
                image::imageops::FilterType::Lanczos3,
            );
            let mut out = std::io::Cursor::new(vec![]);
            img.write_to(&mut out, image::ImageFormat::Png)?;
            let data = out.into_inner();
            ensure!(data.len() <= 512 * 1024, "静态贴纸压缩后超过 512 KB");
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
        let reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
        let (w, h) = reader.into_dimensions()?;
        ensure!(u64::from(w) * u64::from(h) <= 40_000_000, "图片分辨率过大");
        let img =
            image::load_from_memory(bytes)?.resize(512, 512, image::imageops::FilterType::Lanczos3);
        let mut out = std::io::Cursor::new(vec![]);
        img.write_to(&mut out, image::ImageFormat::Png)?;
        let data = out.into_inner();
        ensure!(data.len() <= 512 * 1024, "静态贴纸压缩后超过 512 KB");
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
        if let Some((file, size)) = source(msg)
            && size.unwrap_or_default() <= MAX_SIZE
        {
            let key = media_key(self.bot_id, msg.chat.id, msg.message_id);
            let data = json!({"chat":msg.chat.id,"id":msg.message_id,"file":file,"owner":self.cfg.tg_owner_id,"topic":msg.message_thread_id});
            let _ = self.store.set_kv(&key, &data.to_string()).await;
        }
    }
    async fn sticker_allowed(&self, chat: i64, topic: Option<i64>) -> bool {
        self.cfg.tg_owner_id > 0
            && (chat == self.cfg.tg_owner_id
                || self
                    .store
                    .get_binding_by_tg(chat, topic)
                    .await
                    .ok()
                    .flatten()
                    .is_some())
    }
    pub(crate) async fn handle_sticker_reaction(&self, r: TgMessageReaction) {
        if !r.new_owner_thumb(self.cfg.tg_owner_id, self.started_at) {
            return;
        }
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
        let (bytes, topic) = if let Some(c) = cached
            && c["chat"] == chat
            && c["id"] == msg
            && c["owner"] == self.cfg.tg_owner_id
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
                let _ = self
                    .tg
                    .send_message(
                        chat,
                        "无法从这条消息读取原表情，请回复原消息发送 /collect。",
                        &SendOptions {
                            reply_to_message_id: Some(msg),
                            ..Default::default()
                        },
                    )
                    .await;
                return;
            };
            if bot.bot_id() != self.bot_id
                || (chat != self.cfg.tg_owner_id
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
            let Ok(Ok(data)) = tokio::time::timeout(
                Duration::from_secs(20),
                bot.historical_sticker(chat, mid, self.cfg.tg_owner_id),
            )
            .await
            else {
                let _ = self
                    .tg
                    .send_message(
                        chat,
                        "无法从这条消息读取原表情，请回复原消息发送 /collect。",
                        &SendOptions {
                            reply_to_message_id: Some(msg),
                            ..Default::default()
                        },
                    )
                    .await;
                return;
            };
            data
        };
        if !self.sticker_allowed(chat, topic).await {
            return;
        }
        let result = self
            .collect_media(bytes)
            .await
            .unwrap_or_else(|e| bridge_core::escape_html(&e.to_string()));
        let _ = self
            .tg
            .send_message(
                chat,
                &result,
                &SendOptions {
                    topic_id: topic,
                    reply_to_message_id: Some(msg),
                    ..Default::default()
                },
            )
            .await;
    }
    pub(crate) async fn collect_reply(&self, msg: &TgMessage) -> Result<String> {
        ensure!(
            msg.date >= self.started_at
                && self
                    .sticker_allowed(msg.chat.id, msg.message_thread_id)
                    .await,
            "请在机器人私聊或已绑定的会话中操作"
        );
        let target = msg.real_reply()
            .filter(|t| t.chat.id == msg.chat.id && t.message_thread_id == msg.message_thread_id)
            .context("请回复图片、GIF 或视频贴纸发送“收藏”或 /collect。暂不支持 TGS 矢量动画。")?;
        let (file, size) = source(target)
            .context("暂不支持收藏 TGS 矢量动画；微信 GIF 和 TG 视频贴纸可以收藏。")?;
        ensure!(
            size.unwrap_or_default() <= MAX_SIZE,
            "原表情超过 20 MB，暂不支持收藏。"
        );
        let (_, bytes) = self
            .tg
            .download_file_bytes(file)
            .await
            .context("无法下载原表情")?;
        self.collect_media(bytes).await
    }
    async fn collect_media(&self, bytes: Vec<u8>) -> Result<String> {
        let _slot = QUEUE.try_acquire().context("收藏队列已满，请稍后再试。")?;
        let _guard = PACK_LOCK.lock().await;
        let owner = self.cfg.tg_owner_id;
        let user = self.bot_username.as_deref().context("请先配置机器人账号")?;
        ensure!(
            owner > 0
                && user.to_ascii_lowercase().ends_with("bot")
                && user.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
            "无法确认收藏账号"
        );
        let scope = format!("{}:{owner}", self.bot_id);
        let digest = sha(&bytes);
        let key = format!("stickers:{scope}:{digest}");
        if let Some(s) = self.store.get_kv(&key).await?
            && !s.is_empty()
        {
            let mut item: Value = serde_json::from_str(&s)?;
            let name = item["set"].as_str().context("索引异常")?.to_owned();
            if item["done"] != true {
                let pack = self
                    .tg
                    .get_sticker_pack(&name)
                    .await?
                    .context("上次收藏结果未知，请先核对贴纸包")?;
                ensure!(
                    pack["stickers"]
                        .as_array()
                        .is_some_and(|list| list.iter().any(|s| s["file_unique_id"] == item["id"])),
                    "上次结果未确认，不会重复添加"
                );
                item["done"] = json!(true);
                self.store.set_kv(&key, &item.to_string()).await?;
            }
            return Ok(format!(
                "已收藏过，不会重复添加。\nhttps://t.me/addstickers/{name}\n首次使用请打开链接添加贴纸包。有链接的人可能访问包内表情，请勿收藏私密图片。"
            ));
        }
        if let Some(legacy_pack) = check_legacy_sticker_collection_json(&digest) {
            return Ok(format!(
                "已收藏过，不会重复添加。\nhttps://t.me/addstickers/{legacy_pack}\n首次使用请打开链接添加贴纸包。有链接的人可能访问包内表情，请勿收藏私密图片。"
            ));
        }
        let (format, data, trimmed) = prepare(&bytes, &self.cfg.ffmpeg_bin).await?;
        let owner_key = &sha(scope.as_bytes())[..12];
        for idx in 1..=100 {
            let name = format!("wx_{owner_key}_{idx}_by_{user}");
            ensure!(name.len() <= 64, "贴纸包名称太长");
            let set = self.tg.get_sticker_pack(&name).await?;
            if let Some(pack) = &set
                && pack["stickers"].as_array().context("无法读取贴纸包")?.len() >= 120
            {
                continue;
            }
            let uploaded = self
                .tg
                .upload_collected_sticker(owner, format, data)
                .await?;
            let file = uploaded["file_id"].as_str().context("上传回执不完整")?;
            let id = uploaded["file_unique_id"]
                .as_str()
                .context("上传回执不完整")?;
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
                }
                Err(TelegramError::Api {
                    code: 400..=499, ..
                })
                | Err(TelegramError::RateLimited { .. }) => {
                    self.store.set_kv(&key, "").await?;
                    bail!("Telegram 拒绝添加，请检查权限或稍后重试");
                }
                _ => bail!("结果未知，已停止重复添加，请先检查贴纸包"),
            }
            return Ok(format!(
                "已加入微信收藏贴纸包。{}\nhttps://t.me/addstickers/{name}\n首次使用请打开链接添加贴纸包。有链接的人可能访问包内表情，请勿收藏私密图片。",
                if trimmed {
                    "\n动图最多保留前 3 秒，已按 TG 限制压缩。"
                } else {
                    ""
                }
            ));
        }
        bail!("已有贴纸包已满")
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
        ensure!(ok.success(), "动态表情转换失败");
        let data = tokio::fs::read(&dst).await?;
        if !data.is_empty() && data.len() <= 256 * 1024 {
            return Ok(("video", data, trimmed));
        }
    }
    bail!("动图压缩后超过 256 KB")
}

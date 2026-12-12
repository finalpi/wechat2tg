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

async fn prepare(bytes: &[u8], ffmpeg: &str) -> Result<(&'static str, Vec<u8>)> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_SIZE as usize,
        "原图过大或为空"
    );
    let input = if bytes.starts_with(b"GIF8") {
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
        return Ok(("static", data));
    };
    let tmp = std::env::temp_dir().join(format!("wx-sticker-{}", uuid::Uuid::new_v4()));
    tokio::fs::create_dir(&tmp).await?;
    let result = transcode_video(&tmp, ffmpeg, bytes, input).await;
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
                        "未能获取该表情的原文件，请直接回复该表情并发送 /collect。",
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
        let key = format!("stickers:{scope}:{}", sha(&bytes));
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
        let (format, data) = prepare(&bytes, &self.cfg.ffmpeg_bin).await?;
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
                if format == "video" {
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
) -> Result<(&'static str, Vec<u8>)> {
    let src = tmp.join("input");
    let dst = tmp.join("out.webm");
    tokio::fs::write(&src, bytes).await?;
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
            return Ok(("video", data));
        }
    }
    bail!("动图压缩后超过 256 KB")
}

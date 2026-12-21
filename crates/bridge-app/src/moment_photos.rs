use crate::bridge::Bridge;
use anyhow::{Result, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::Duration;
use telegram::{SendOptions, TgMessage};

fn photo_url(raw: &str) -> Option<reqwest::Url> {
    let mut url = reqwest::Url::parse(raw).ok()?;
    let domain = url.host_str()?.strip_suffix(".qpic.cn")?;
    let valid_domain = (domain == "mmbiz" || domain.ends_with("mmsns"))
        && domain
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let mut path = url.path_segments()?;
    let root = path.next()?;
    let id = path.next()?;
    let size = path.next()?;
    if !valid_domain
        || root != "mmsns"
        || !(1..=512).contains(&id.len())
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        || !(1..=5).contains(&size.len())
        || !size.bytes().all(|b| b.is_ascii_digit())
        || path.next().is_some()
        || !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    url.set_scheme("https").ok()?;
    Some(url)
}

fn dir(account: &str, target: &str) -> PathBuf {
    let hash = Sha256::digest(format!("{account}:{target}").as_bytes());
    PathBuf::from(std::env::var_os("STORAGE_DIR").unwrap_or_else(|| "storage".into()))
        .join("moments")
        .join(format!("{hash:x}"))
}
fn resize(bytes: Vec<u8>) -> Result<Vec<u8>> {
    let (w, h) = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()?
        .into_dimensions()?;
    ensure!(
        u64::from(w) * u64::from(h) <= 20_000_000,
        bridge_core::i18n_text(
            bridge_core::is_default_language_en(),
            "图片过大",
            "Image is too large",
        )
    );
    let rgba = image::load_from_memory(&bytes)?
        .thumbnail(1400, 1400)
        .to_rgba8();
    // Composite alpha onto white #FFFFFF so transparent PNGs don't turn black in JPEG (`v6` parity).
    let (rw, rh) = rgba.dimensions();
    let mut rgb = image::RgbImage::new(rw, rh);
    for (x, y, px) in rgba.enumerate_pixels() {
        let a = u16::from(px[3]);
        let inv = 255u16 - a;
        let r = ((u16::from(px[0]) * a + 255u16 * inv + 127) / 255) as u8;
        let g = ((u16::from(px[1]) * a + 255u16 * inv + 127) / 255) as u8;
        let b = ((u16::from(px[2]) * a + 255u16 * inv + 127) / 255) as u8;
        rgb.put_pixel(x, y, image::Rgb([r, g, b]));
    }
    let mut out = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80).encode_image(&rgb)?;
    Ok(out)
}
async fn fetch(client: &reqwest::Client, url: reqwest::Url) -> Result<Vec<u8>> {
    let mut r = client.get(url).send().await?.error_for_status()?;
    let mut bytes = vec![];
    while let Some(chunk) = r.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= 4 * 1024 * 1024,
            bridge_core::i18n_text(
                bridge_core::is_default_language_en(),
                "图片过大",
                "Image is too large",
            )
        );
        bytes.extend_from_slice(&chunk);
    }
    tokio::task::spawn_blocking(move || resize(bytes)).await?
}

impl Bridge {
    pub(crate) async fn save_post_photos(
        &self,
        account: &str,
        target: &str,
        posts: &std::collections::BTreeMap<u64, Value>,
    ) -> Result<usize> {
        let folder = dir(account, target);
        tokio::fs::create_dir_all(&folder).await?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let mut skipped = 0;
        for (id, post) in posts.iter().rev() {
            for (idx, photo) in post["photos"]
                .as_array()
                .into_iter()
                .flatten()
                .take(9)
                .enumerate()
            {
                let dest = folder.join(format!("{id}-{idx}.jpg"));
                if tokio::fs::try_exists(&dest).await? {
                    continue;
                }
                ensure!(
                    self.active_wxid().await.as_deref() == Some(account),
                    bridge_core::i18n_text(
                        bridge_core::is_default_language_en(),
                        "账号已改变",
                        "Account has changed",
                    )
                );
                let mut saved = false;
                for key in ["url", "thumb"] {
                    if let Some(url) = photo[key].as_str().and_then(photo_url)
                        && let Ok(bytes) = fetch(&client, url).await
                    {
                        let tmp = dest.with_extension("tmp");
                        tokio::fs::write(&tmp, bytes).await?;
                        tokio::fs::rename(&tmp, &dest).await?;
                        saved = true;
                        break;
                    }
                }
                if !saved {
                    skipped += 1;
                }
            }
        }
        Ok(skipped)
    }
    pub(crate) async fn send_post_photos(
        &self,
        account: &str,
        target: &str,
        id: u64,
        msg: &TgMessage,
    ) -> Result<String> {
        let folder = dir(account, target);
        let mut images = vec![];
        for idx in 0..9 {
            if let Ok(bytes) = tokio::fs::read(folder.join(format!("{id}-{idx}.jpg"))).await {
                images.push(bytes);
            }
        }
        let en = bridge_core::is_default_language_en();
        ensure!(
            !images.is_empty(),
            bridge_core::i18n_text(
                en,
                "没有已保存的照片，请先 /savemoments 归档",
                "No saved photos found. Please archive first with /savemoments",
            )
        );
        ensure!(
            self.active_wxid().await.as_deref() == Some(account),
            bridge_core::i18n_text(en, "账号已改变", "Account has changed")
        );
        if msg.chat.id < 0 {
            ensure!(
                self.bound_target(msg, target).await,
                bridge_core::i18n_text(en, "绑定已改变", "Binding has changed")
            );
        }
        let opts = SendOptions {
            topic_id: msg.message_thread_id,
            reply_to_message_id: Some(msg.message_id),
            ..Default::default()
        };
        let count = self
            .tg
            .send_photo_album(msg.chat.id, images, &opts)
            .await?
            .len();
        Ok(if en {
            if count == 1 {
                "Retrieved 1 local photo.".to_string()
            } else {
                format!("Retrieved {count} local photos.")
            }
        } else {
            format!("已取出 {count} 张本地照片。")
        })
    }
}

pub(crate) async fn save_preview_bytes(
    account: &str,
    target: &str,
    id: u64,
    photos: &[telegram::RichMediaAttachment],
) {
    if photos.is_empty() {
        return;
    }
    let folder = dir(account, target);
    if tokio::fs::create_dir_all(&folder).await.is_err() {
        return;
    }
    for (idx, photo) in photos.iter().take(9).enumerate() {
        let dest = folder.join(format!("{id}-{idx}.jpg"));
        if tokio::fs::try_exists(&dest).await.unwrap_or(false) {
            continue;
        }
        let tmp = dest.with_extension("tmp");
        if tokio::fs::write(&tmp, &photo.bytes).await.is_ok() {
            let _ = tokio::fs::rename(&tmp, &dest).await;
        }
    }
}

pub(crate) async fn clear_images(account: &str, target: &str) {
    let folder = dir(account, target);
    let _ = tokio::fs::remove_dir_all(&folder).await;
}

pub(crate) async fn import_images(
    account: &str,
    target: &str,
    id: u64,
    images: Vec<String>,
) -> Result<()> {
    use base64::Engine;
    let folder = dir(account, target);
    if !images.is_empty() {
        tokio::fs::create_dir_all(&folder).await?;
    }
    for (idx, raw) in images.into_iter().enumerate() {
        let file = folder.join(format!("{id}-{idx}.jpg"));
        if tokio::fs::try_exists(&file).await? {
            continue;
        }
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(raw) else {
            continue;
        };
        if !bytes.starts_with(&[255, 216, 255]) {
            continue;
        }
        let tmp = file.with_extension("tmp");
        tokio::fs::write(&tmp, bytes).await?;
        tokio::fs::rename(tmp, file).await?;
    }
    Ok(())
}

pub(crate) async fn preview(
    account: &str,
    target: &str,
    post: &Value,
    local: bool,
) -> Vec<telegram::RichMediaAttachment> {
    let Some(id) = post["id"].as_u64() else {
        return Vec::new();
    };
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    else {
        return vec![];
    };
    let mut jobs = tokio::task::JoinSet::new();
    for (i, p) in post["photos"]
        .as_array()
        .into_iter()
        .flatten()
        .take(9)
        .enumerate()
    {
        let file = dir(account, target).join(format!("{id}-{i}.jpg"));
        let photo = p.clone();
        let c = client.clone();
        jobs.spawn(async move {
            let mut bytes = tokio::fs::read(&file).await.ok();
            if bytes.is_none() && !local {
                for key in ["url", "thumb"] {
                    if let Some(u) = photo[key].as_str().and_then(photo_url)
                        && let Ok(b) = fetch(&c, u).await
                    {
                        bytes = Some(b);
                        break;
                    }
                }
            }
            Some(telegram::RichMediaAttachment {
                id: i.to_string(),
                file_name: format!("photo-{i}.jpg"),
                bytes: bytes?,
            })
        });
    }
    let mut list = Vec::new();
    while let Some(job) = jobs.join_next().await {
        if let Ok(Some(p)) = job {
            list.push(p);
        }
    }
    list.sort_by(|a, b| a.id.cmp(&b.id));
    // Enforce 8 MiB total album preview budget matching `v6:MomentsMedia.ts`.
    const MAX_ALBUM_BYTES: usize = 8 * 1024 * 1024;
    let mut total = 0usize;
    list.retain(|p| {
        if total.saturating_add(p.bytes.len()) <= MAX_ALBUM_BYTES {
            total += p.bytes.len();
            true
        } else {
            false
        }
    });
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restrict_photo_origins() {
        assert_eq!(
            photo_url("http://mmsns.qpic.cn/mmsns/id/0")
                .unwrap()
                .scheme(),
            "https"
        );
        assert!(photo_url("https://other.qpic.cn/mmsns/id/0").is_none());
        assert!(photo_url("https://mmsns.qpic.cn/mmsns/id/0?foo").is_none());
        assert!(photo_url("https://mmsns.qpic.cn/not-media/id/0").is_none());
    }
}

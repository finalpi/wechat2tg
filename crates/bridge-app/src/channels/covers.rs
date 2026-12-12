use super::*;

pub(super) fn is_raster_image_magic(data: &[u8]) -> bool {
    if data.len() < 12 {
        return false;
    }
    (data[0] == 0xFF && data[1] == 0xD8)
        || data.starts_with(b"\x89PNG")
        || data.starts_with(b"GIF8")
        || (&data[0..4] == b"RIFF" && &data[8..12] == b"WEBP")
}

pub(super) fn normalize_article_cover_url(raw: &str) -> Option<reqwest::Url> {
    if raw.len() > 4096 || raw.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
        return None;
    }
    let mut url = reqwest::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    if !matches!(host.as_str(), "mmbiz.qpic.cn" | "mmbiz.qlogo.cn") {
        return None;
    }
    url.set_scheme("https").ok()?;
    url.set_fragment(None);
    Some(url)
}

pub(super) fn normalize_channels_cover_url(raw: &str) -> Option<reqwest::Url> {
    if raw.len() > 4096 || raw.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
        return None;
    }
    let mut url = reqwest::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let allowed = ["qpic.cn", "qlogo.cn", "qq.com", "wechat.com"]
        .iter()
        .any(|h| host == *h || host.ends_with(&format!(".{h}")));
    if !allowed {
        return None;
    }
    url.set_scheme("https").ok()?;
    url.set_fragment(None);
    Some(url)
}

pub(super) async fn fetch_cover_bounded(
    raw: &str,
    normalize: fn(&str) -> Option<reqwest::Url>,
    max_bytes: usize,
    max_pixels: u64,
    max_dim: u32,
    quality: u8,
) -> Option<Vec<u8>> {
    let mut url = normalize(raw)?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?;
    let mut response = None;
    for _hop in 0..4 {
        let resp = client.get(url.clone()).send().await.ok()?;
        let status = resp.status().as_u16();
        if (300..400).contains(&status) {
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())?;
            let joined = url.join(loc).ok()?;
            url = normalize(joined.as_str())?;
            continue;
        }
        if status != 200 {
            return None;
        }
        response = Some(resp);
        break;
    }
    let mut resp = response?;
    let mut data = Vec::new();
    while let Some(chunk) = resp.chunk().await.ok()? {
        if data.len() + chunk.len() > max_bytes {
            return None;
        }
        data.extend_from_slice(&chunk);
    }
    if !is_raster_image_magic(&data) {
        return None;
    }
    tokio::task::spawn_blocking(move || {
        let reader = image::ImageReader::new(std::io::Cursor::new(&data))
            .with_guessed_format()
            .ok()?;
        let (w, h) = reader.into_dimensions().ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        if u64::from(w) * u64::from(h) > max_pixels || w.max(h) > w.min(h).saturating_mul(20) {
            return None;
        }
        let _ = quality;
        bridge_media::prepare_record_preview_jpeg_bounded(&data, max_dim).ok()
    })
    .await
    .ok()
    .flatten()
}

/// Official-account article cover loader matching `v6:ArticleCover.ts` (`mmbiz.qpic.cn` / `mmbiz.qlogo.cn`,
/// ≤4 host-validated redirects, ≤3 MiB, ≤8M pixels, aspect ratio ≤20:1, white-bg JPEG ≤1200px).
pub(crate) async fn article_cover(raw: &str) -> Option<Vec<u8>> {
    fetch_cover_bounded(
        raw,
        normalize_article_cover_url,
        3 * 1024 * 1024,
        8_000_000,
        1200,
        84,
    )
    .await
}

pub(super) fn normalize_red_packet_cover_url(raw: &str) -> Option<reqwest::Url> {
    let normalized = bridge_core::normalize_red_packet_cover_url(raw)?;
    reqwest::Url::parse(&normalized).ok()
}

/// Red-packet custom cover loader matching `v6:RedPacketCover.ts` (`wx.gtimg.com` /
/// `snssvp(pic[a-z])?.video.qq.com`, ≤4 host-validated redirects, ≤3 MiB, ≤8M px,
/// ≤20:1 aspect ratio, white-bg JPEG ≤1200px).
pub(crate) async fn red_packet_cover(raw: &str) -> Option<Vec<u8>> {
    fetch_cover_bounded(
        raw,
        normalize_red_packet_cover_url,
        3 * 1024 * 1024,
        8_000_000,
        1200,
        84,
    )
    .await
}

/// Channels cover loader from allowed WeChat image CDNs (≤4 host-validated redirects, up to 15 MiB).
pub(crate) async fn cover(raw: &str) -> Option<Vec<u8>> {
    fetch_cover_bounded(
        raw,
        normalize_channels_cover_url,
        15 * 1024 * 1024,
        12_000_000,
        1280,
        86,
    )
    .await
}


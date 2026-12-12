mod stickers;
use anyhow::{Context, Result, bail};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::webp::WebPEncoder;
use image::{ColorType, ImageEncoder, Luma, imageops::FilterType};
use qrcode::QrCode;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;
use uuid::Uuid;

/// Renders a QR code string into a crisp PNG byte buffer using pure Rust.
pub fn render_qr_png(content: &str) -> Result<Vec<u8>> {
    let code = QrCode::new(content.as_bytes()).context("failed to encode QR code")?;
    let img = code
        .render::<Luma<u8>>()
        .min_dimensions(320, 320)
        .quiet_zone(true)
        .build();
    let mut out = Vec::new();
    PngEncoder::new(&mut out).write_image(
        img.as_raw(),
        img.width(),
        img.height(),
        ColorType::L8.into(),
    )?;
    Ok(out)
}

/// Converts a static JPEG/PNG sticker image into a ≤512×512 lossless WebP sticker
/// so Telegram renders it as a crisp native sticker instead of a full-size photo bubble.
pub fn static_image_to_sticker_webp(raw: &[u8]) -> Result<Vec<u8>> {
    let img = image::load_from_memory(raw).context("failed to decode static sticker image")?;
    let resized = if img.width() > 512 || img.height() > 512 {
        img.resize(512, 512, FilterType::Lanczos3)
    } else {
        img
    };
    let rgba = resized.to_rgba8();
    let mut out = Vec::new();
    WebPEncoder::new_lossless(&mut out).write_image(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
        ColorType::Rgba8.into(),
    )?;
    Ok(out)
}

/// Checks whether a PNG buffer is strictly static (contains no `acTL` APNG chunk and ends cleanly at `IEND`),
/// matching `origin/v6:src/util/TelegramMedia.ts:staticPng`.
fn is_static_png(bytes: &[u8]) -> bool {
    if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return false;
    }
    let mut offset = 8usize;
    while offset + 12 <= bytes.len() {
        let len = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let chunk_type = &bytes[offset + 4..offset + 8];
        if offset + 12 + len > bytes.len() || chunk_type == b"acTL" {
            return false;
        }
        if chunk_type == b"IEND" {
            return len == 0 && offset + 12 == bytes.len();
        }
        offset += len + 12;
    }
    false
}

/// Normalizes a proven static WeChat emoji/sticker image (PNG, JPEG, single-frame GIF, or static WebP)
/// into an opaque white-background PNG suitable for Telegram `sendPhoto` (which supports sender caption
/// above media), while leaving real animations (multi-frame GIF, APNG, animated WebP) untouched (`None`).
/// Exact parity with `origin/v6:src/util/TelegramMedia.ts:prepareTelegramMedia`.
pub fn prepare_static_sticker_png(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.is_empty() || raw.len() > 20 * 1024 * 1024 {
        return None;
    }
    let is_png = raw.len() >= 8 && &raw[..8] == b"\x89PNG\r\n\x1a\n";
    let is_gif = raw.len() >= 6 && (&raw[..6] == b"GIF87a" || &raw[..6] == b"GIF89a");
    let is_jpeg = raw.len() >= 3 && raw[0] == 0xff && raw[1] == 0xd8 && raw[2] == 0xff;
    let is_webp = raw.len() >= 12 && &raw[..4] == b"RIFF" && &raw[8..12] == b"WEBP";
    if !is_png && !is_gif && !is_jpeg && !is_webp {
        return None;
    }
    if is_png && !is_static_png(raw) {
        return None;
    }
    if is_gif {
        use image::AnimationDecoder;
        let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(raw)).ok()?;
        let mut frames = decoder.into_frames();
        let _first = frames.next()?.ok()?;
        if frames.next().is_some() {
            return None; // Multi-frame animated GIF -> keep as animation
        }
    }
    if is_webp {
        let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(raw)).ok()?;
        if decoder.has_animation() {
            return None; // Animated WebP -> keep as animated sticker
        }
    }
    let img = image::load_from_memory(raw).ok()?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 || (w as u64) * (h as u64) > 40_000_000 {
        return None;
    }
    if w.max(h) > w.min(h).saturating_mul(20) {
        return None;
    }
    let resized = if w > 1280 || h > 1280 {
        img.resize(1280, 1280, FilterType::Lanczos3)
    } else {
        img
    };
    let rgba = resized.to_rgba8();
    let mut rgb = Vec::with_capacity((rgba.width() * rgba.height() * 3) as usize);
    for px in rgba.pixels() {
        let a = u16::from(px[3]);
        let inv = 255u16 - a;
        let r = ((u16::from(px[0]) * a + 255 * inv) / 255) as u8;
        let g = ((u16::from(px[1]) * a + 255 * inv) / 255) as u8;
        let b = ((u16::from(px[2]) * a + 255 * inv) / 255) as u8;
        rgb.push(r);
        rgb.push(g);
        rgb.push(b);
    }
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(&rgb, rgba.width(), rgba.height(), ColorType::Rgb8.into())
        .ok()?;
    (out.len() <= 5 * 1024 * 1024).then_some(out)
}

/// Converts an arbitrary decoded image (e.g., WebP/BMP) into full-resolution PNG bytes
/// suitable for WeChat `/Msg/UploadImg` without degrading image sharpness.
pub fn convert_image_to_png(raw: &[u8]) -> Result<Vec<u8>> {
    let img = image::load_from_memory(raw).context("failed to decode image for PNG conversion")?;
    let rgba = img.to_rgba8();
    let mut out = Vec::new();
    PngEncoder::new(&mut out).write_image(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
        ColorType::Rgba8.into(),
    )?;
    Ok(out)
}

/// Normalizes an avatar image into a crisp 96×96 PNG for WebUI avatar caching (`v6:avatars.ts`).
pub fn normalize_avatar_96_png(raw: &[u8]) -> Result<Vec<u8>> {
    let img = image::load_from_memory(raw).context("failed to decode avatar image")?;
    let resized = img.resize_to_fill(96, 96, FilterType::Triangle).to_rgba8();
    let mut out = Vec::new();
    PngEncoder::new(&mut out).write_image(
        resized.as_raw(),
        resized.width(),
        resized.height(),
        ColorType::Rgba8.into(),
    )?;
    Ok(out)
}

fn flatten_rgba_to_rgb(img: &image::DynamicImage, bg: [u8; 3]) -> image::RgbImage {
    let rgba = img.to_rgba8();
    let mut rgb = image::RgbImage::new(rgba.width(), rgba.height());
    for (x, y, px) in rgba.enumerate_pixels() {
        let a = u16::from(px[3]);
        let inv = 255u16 - a;
        let r = ((u16::from(px[0]) * a + u16::from(bg[0]) * inv) / 255) as u8;
        let g = ((u16::from(px[1]) * a + u16::from(bg[1]) * inv) / 255) as u8;
        let b = ((u16::from(px[2]) * a + u16::from(bg[2]) * inv) / 255) as u8;
        rgb.put_pixel(x, y, image::Rgb([r, g, b]));
    }
    rgb
}

/// Resizes an image to fit within 1280×1280, composites transparency onto solid `#FFFFFF`
/// (preventing black backgrounds on transparent emojis/covers), and encodes JPEG (q=82).
pub fn prepare_record_preview_jpeg(raw: &[u8]) -> Result<Vec<u8>> {
    prepare_record_preview_jpeg_bounded(raw, 1280)
}

/// Resizes an image to fit within `max_dim×max_dim` (e.g. `512` for emoji, `1280` for photo),
/// flattening alpha onto `#FFFFFF` before JPEG encoding.
pub fn prepare_record_preview_jpeg_bounded(raw: &[u8], max_dim: u32) -> Result<Vec<u8>> {
    let img = image::load_from_memory(raw).context("failed to decode preview image")?;
    let max_dim = max_dim.max(64);
    let resized = if img.width() > max_dim || img.height() > max_dim {
        img.resize(max_dim, max_dim, FilterType::Triangle)
    } else {
        img
    };
    let rgb = flatten_rgba_to_rgb(&resized, [255, 255, 255]);
    let mut out = Cursor::new(Vec::new());
    let mut enc = JpegEncoder::new_with_quality(&mut out, 82);
    enc.encode(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        ColorType::Rgb8.into(),
    )?;
    Ok(out.into_inner())
}

/// Normalizes a raw video cover frame to ≤1280px RGB JPEG (q=86, `#000000` background)
/// suitable for Bot API `sendVideo(cover=...)` (`v6:VideoCover.ts`).
pub fn prepare_video_cover_jpeg(raw: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(raw).ok()?;
    let resized = if img.width() > 1280 || img.height() > 1280 {
        img.resize(1280, 1280, FilterType::Triangle)
    } else {
        img
    };
    let rgb = flatten_rgba_to_rgb(&resized, [0, 0, 0]);
    let mut out = Cursor::new(Vec::new());
    let mut enc = JpegEncoder::new_with_quality(&mut out, 86);
    enc.encode(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        ColorType::Rgb8.into(),
    )
    .ok()?;
    let bytes = out.into_inner();
    (!bytes.is_empty()).then_some(bytes)
}

/// Normalizes a downloaded WeChat avatar into a clean RGB JPEG suitable for Telegram `EditChatPhoto`
/// (ensures dimensions are within Telegram's 160..=640px safe range without distorting aspect ratio).
pub fn prepare_group_avatar_jpeg(raw: &[u8]) -> Result<Vec<u8>> {
    let img = image::load_from_memory(raw).context("failed to decode avatar image")?;
    let resized = if img.width() > 640 || img.height() > 640 {
        img.resize(640, 640, FilterType::Triangle)
    } else if img.width() < 160 || img.height() < 160 {
        img.resize_to_fill(320, 320, FilterType::Triangle)
    } else {
        img
    };
    let rgb = flatten_rgba_to_rgb(&resized, [255, 255, 255]);
    let mut out = Cursor::new(Vec::new());
    let mut enc = JpegEncoder::new_with_quality(&mut out, 90);
    enc.encode(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        ColorType::Rgb8.into(),
    )?;
    Ok(out.into_inner())
}

/// Renders an editorial 720×240 (3:1) Profile Header Banner matching
/// `origin/v6:src/util/DirectoryAvatar.ts:createProfileHeaderBanner`:
/// blurred lightened avatar backdrop + subtle white circular ring + centered 144×144 circular portrait.
pub fn prepare_profile_header_banner_jpeg(raw: &[u8]) -> Result<Vec<u8>> {
    const W: u32 = 720;
    const H: u32 = 240;
    const AVATAR_SIZE: u32 = 144;
    let img = image::load_from_memory(raw).context("failed to decode profile avatar")?;
    let backdrop = img
        .resize_to_fill(W, H, FilterType::Triangle)
        .blur(18.0)
        .to_rgb8();
    let mut canvas = image::RgbImage::new(W, H);
    for (x, y, px) in backdrop.enumerate_pixels() {
        // Lighten + soften backdrop (matching v6 subtle frost tint)
        let r = ((u16::from(px[0]) * 65 + 245 * 35) / 100) as u8;
        let g = ((u16::from(px[1]) * 65 + 247 * 35) / 100) as u8;
        let b = ((u16::from(px[2]) * 65 + 250 * 35) / 100) as u8;
        canvas.put_pixel(x, y, image::Rgb([r, g, b]));
    }
    let portrait = img
        .resize_to_fill(AVATAR_SIZE, AVATAR_SIZE, FilterType::Lanczos3)
        .to_rgb8();
    let cx = (W as f32) * 0.5;
    let cy = (H as f32) * 0.5;
    let avatar_r = (AVATAR_SIZE as f32) * 0.5;
    let ring_r = avatar_r + 5.0;
    let shadow_r = ring_r + 6.0;
    let ax0 = ((W - AVATAR_SIZE) / 2) as i32;
    let ay0 = ((H - AVATAR_SIZE) / 2) as i32;

    for y in 0..H {
        for x in 0..W {
            let dx = (x as f32 + 0.5) - cx;
            let dy = (y as f32 + 0.5) - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= avatar_r {
                let px_x = (x as i32 - ax0).clamp(0, AVATAR_SIZE as i32 - 1) as u32;
                let px_y = (y as i32 - ay0).clamp(0, AVATAR_SIZE as i32 - 1) as u32;
                let p = portrait.get_pixel(px_x, px_y);
                if dist > avatar_r - 1.2 {
                    // Anti-aliased edge blend onto white ring
                    let alpha = (avatar_r - dist).clamp(0.0, 1.0);
                    let mix = |c: u8| ((c as f32) * alpha + 255.0 * (1.0 - alpha)) as u8;
                    canvas.put_pixel(x, y, image::Rgb([mix(p[0]), mix(p[1]), mix(p[2])]));
                } else {
                    canvas.put_pixel(x, y, *p);
                }
            } else if dist <= ring_r {
                let bg = canvas.get_pixel(x, y);
                let alpha = if dist > ring_r - 1.2 {
                    (ring_r - dist).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let mix = |c: u8| ((255.0 * alpha) + (c as f32) * (1.0 - alpha)) as u8;
                canvas.put_pixel(x, y, image::Rgb([mix(bg[0]), mix(bg[1]), mix(bg[2])]));
            } else if dist <= shadow_r {
                let bg = canvas.get_pixel(x, y);
                let fade = 1.0 - ((dist - ring_r) / (shadow_r - ring_r)).clamp(0.0, 1.0);
                let darken = 1.0 - 0.14 * fade * fade;
                canvas.put_pixel(
                    x,
                    y,
                    image::Rgb([
                        ((bg[0] as f32) * darken) as u8,
                        ((bg[1] as f32) * darken) as u8,
                        ((bg[2] as f32) * darken) as u8,
                    ]),
                );
            }
        }
    }

    let mut out = Cursor::new(Vec::new());
    let mut enc = JpegEncoder::new_with_quality(&mut out, 88);
    enc.encode(canvas.as_raw(), W, H, ColorType::Rgb8.into())?;
    Ok(out.into_inner())
}

/// Validates that an avatar URL points to an allowlisted WeChat/Tencent avatar CDN host
/// without embedded credentials or non-standard ports (`v6:GroupAvatar.ts`).
pub fn allowed_avatar_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 || trimmed.chars().any(char::is_control) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let after_scheme = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let authority = after_scheme.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains(':') {
        return false;
    }
    authority == "wx.qlogo.cn"
        || authority == "thirdwx.qlogo.cn"
        || authority.ends_with(".qlogo.cn")
        || authority.ends_with(".qpic.cn")
        || authority.ends_with(".weixin.qq.com")
}

/// Upgrades a WeChat `*.qlogo.cn` thumbnail avatar URL (`/132`, `/96`, `/64`, `/46`) on
/// `/mmhead`, `/mmcrhead`, or `/mmopen` paths to `/0` for full-resolution Telegram group photos
/// (parity with `origin/v6:largeGroupAvatarURL`).
pub fn large_wechat_avatar_url(url: &str) -> String {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    let Some((scheme_end, after_scheme)) = lower
        .strip_prefix("https://")
        .map(|r| (8usize, r))
        .or_else(|| lower.strip_prefix("http://").map(|r| (7usize, r)))
    else {
        return trimmed.to_string();
    };
    let Some(slash_rel) = after_scheme.find('/') else {
        return trimmed.to_string();
    };
    let host = &after_scheme[..slash_rel];
    if host.contains('@') || host.contains(':') || !(host == "qlogo.cn" || host.ends_with(".qlogo.cn")) {
        return trimmed.to_string();
    }
    let path_start = scheme_end + slash_rel;
    let tail = &trimmed[path_start..];
    let (path, rest) = match tail.find(['?', '#']) {
        Some(idx) => (&tail[..idx], &tail[idx..]),
        None => (tail, ""),
    };
    let lower_path = path.to_ascii_lowercase();
    if !(lower_path.starts_with("/mmhead/")
        || lower_path.starts_with("/mmcrhead/")
        || lower_path.starts_with("/mmopen/"))
    {
        return trimmed.to_string();
    }
    for suffix in ["/132", "/96", "/64", "/46"] {
        if let Some(prefix) = path.strip_suffix(suffix) {
            return format!("{}{prefix}/0{rest}", &trimmed[..path_start]);
        }
    }
    trimmed.to_string()
}

/// Flattens an RGBA image onto a solid `#FFFFFF` background before grayscale conversion so
/// transparent PNG avatars match `v6:src/util/GroupAvatar.ts:23-35` dHash behavior.
fn flatten_to_luma(img: &image::DynamicImage, w: u32, h: u32) -> image::GrayImage {
    let rgba = img.resize_exact(w, h, FilterType::Triangle).to_rgba8();
    let mut gray = image::GrayImage::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let a = px[3] as u32;
        let inv = 255 - a;
        let r = (px[0] as u32 * a + 255 * inv) / 255;
        let g = (px[1] as u32 * a + 255 * inv) / 255;
        let b = (px[2] as u32 * a + 255 * inv) / 255;
        let luma = ((299 * r + 587 * g + 114 * b) / 1000) as u8;
        gray.put_pixel(x, y, image::Luma([luma]));
    }
    gray
}

/// Computes a 64-bit perceptual difference hash (dHash) of an avatar image so
/// unchanged avatars skip redundant Telegram `EditChatPhoto` / `EditPhoto` calls.
pub fn compute_avatar_dhash(raw: &[u8]) -> Result<String> {
    let img = image::load_from_memory(raw).context("failed to decode avatar image")?;
    let small = flatten_to_luma(&img, 9, 8);
    let mut hash = 0u64;
    for y in 0..8 {
        for x in 0..8 {
            let left = small.get_pixel(x, y).0[0];
            let right = small.get_pixel(x + 1, y).0[0];
            // MSB-first bit order matching `v6:src/util/GroupAvatar.ts:23-35`.
            hash = (hash << 1) | u64::from(left > right);
        }
    }
    Ok(format!("{hash:016x}"))
}

/// Returns true when two avatar images are visually equivalent (matching `v6:sameGroupAvatar`:
/// dHash Hamming distance <= 8 AND/OR 32x32 RGB tile MAD <= 12 & RMSE <= 18).
pub fn avatars_similar(a_raw: &[u8], b_raw: &[u8]) -> bool {
    if a_raw == b_raw {
        return true;
    }
    let (Ok(ia), Ok(ib)) = (image::load_from_memory(a_raw), image::load_from_memory(b_raw)) else {
        return false;
    };
    let ra = flatten_rgba_to_rgb(&ia.resize_to_fill(32, 32, FilterType::Triangle), [255, 255, 255]);
    let rb = flatten_rgba_to_rgb(&ib.resize_to_fill(32, 32, FilterType::Triangle), [255, 255, 255]);
    let n = ra.as_raw().len() as f64;
    let mut sum_abs = 0u64;
    let mut sum_sq = 0u64;
    for (&x, &y) in ra.as_raw().iter().zip(rb.as_raw().iter()) {
        let d = u64::from(x.abs_diff(y));
        sum_abs += d;
        sum_sq += d * d;
    }
    let mad = (sum_abs as f64) / n;
    let rmse = ((sum_sq as f64) / n).sqrt();
    if mad <= 12.0 && rmse <= 18.0 {
        return true;
    }
    if let (Ok(ha), Ok(hb)) = (compute_avatar_dhash(a_raw), compute_avatar_dhash(b_raw))
        && dhash_distance(&ha, &hb).is_some_and(|d| d <= 6)
        && mad <= 18.0
    {
        return true;
    }
    false
}

/// Returns the Hamming distance between two 16-hex-char dHashes.
pub fn dhash_distance(a: &str, b: &str) -> Option<u32> {
    let ha = u64::from_str_radix(a.trim(), 16).ok()?;
    let hb = u64::from_str_radix(b.trim(), 16).ok()?;
    Some((ha ^ hb).count_ones())
}

/// Pads tiny (<100 KiB) PNG/JPEG images with an inert PNG `tEXt` chunk so WeChat Pad
/// servers accept them without dropping or misclassifying as corrupted thumbnails.
pub fn pad_small_image_for_wechat(raw: &[u8], file_name: &str) -> Result<Vec<u8>> {
    const MIN_LEN: usize = 102 * 1024;
    let lower = file_name.to_ascii_lowercase();
    if raw.len() >= MIN_LEN
        || !(lower.ends_with(".png") || lower.ends_with(".jpg") || lower.ends_with(".jpeg"))
    {
        return Ok(raw.to_vec());
    }
    let img = image::load_from_memory(raw).context("failed to decode small image")?;
    let rgba = img.to_rgba8();
    let mut png = Vec::new();
    PngEncoder::new(&mut png).write_image(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
        ColorType::Rgba8.into(),
    )?;
    if png.len() >= MIN_LEN {
        return Ok(png);
    }
    // Append padding after IEND? Better: insert a valid ancillary tEXt chunk right before IEND (last 12 bytes).
    if png.len() > 12 {
        let pad_len = MIN_LEN.saturating_sub(png.len()) + 64;
        let iend = png.split_off(png.len() - 12);
        let mut chunk_data = b"Comment\0".to_vec();
        chunk_data.resize(chunk_data.len() + pad_len, b'0');
        let len_be = (chunk_data.len() as u32).to_be_bytes();
        let mut crc_input = Vec::with_capacity(4 + chunk_data.len());
        crc_input.extend_from_slice(b"tEXt");
        crc_input.extend_from_slice(&chunk_data);
        let crc = crc32_ieee(&crc_input).to_be_bytes();
        png.extend_from_slice(&len_be);
        png.extend_from_slice(b"tEXt");
        png.extend_from_slice(&chunk_data);
        png.extend_from_slice(&crc);
        png.extend_from_slice(&iend);
    }
    Ok(png)
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

#[derive(Clone)]
pub struct MediaConverter {
    pub ffmpeg_bin: String,
    pub silk_decoder_bin: String,
    pub silk_encoder_bin: String,
}

impl MediaConverter {
    pub fn new(ffmpeg_bin: String, silk_decoder_bin: String, silk_encoder_bin: String) -> Self {
        Self {
            ffmpeg_bin,
            silk_decoder_bin,
            silk_encoder_bin,
        }
    }

    /// Converts an arbitrary audio buffer (OGG/Opus, MP3, M4A, WAV, AMR, etc.) into
    /// Tencent-prefixed SILK v3 bytes (`\x02#!SILK_V3...`) plus exact duration in milliseconds,
    /// matching `v6` (`wx2tg-puppet/dist/action/common.js` -> `SendVoice` `Type: 4`).
    pub async fn audio_to_silk(&self, input_bytes: &[u8], ext: &str) -> Result<(Vec<u8>, u64)> {
        if silk_codec::is_silk(input_bytes) || input_bytes.starts_with(b"\x02#!SILK_V3") {
            let owned = input_bytes.to_vec();
            let dur = tokio::task::spawn_blocking(move || {
                silk_codec::decode_silk(&owned, 24_000)
                    .map(|pcm| ((pcm.len() as u64) * 1000) / (24_000 * 2))
                    .unwrap_or(1000)
            })
            .await
            .unwrap_or(1000)
            .max(1000);
            return Ok((input_bytes.to_vec(), dur));
        }
        let dir = temp_job_dir()?;
        let safe_ext: String = ext
            .trim_start_matches('.')
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect();
        let input = dir.join(format!(
            "in.{}",
            if safe_ext.is_empty() { "ogg" } else { &safe_ext }
        ));
        let pcm_path = dir.join("out.pcm");
        tokio::fs::write(&input, input_bytes).await?;

        let status = tokio::time::timeout(
            Duration::from_secs(30),
            Command::new(&self.ffmpeg_bin)
                .kill_on_drop(true)
                .args(["-y", "-loglevel", "error", "-i"])
                .arg(&input)
                .args(["-ac", "1", "-ar", "24000", "-f", "s16le"])
                .arg(&pcm_path)
                .status(),
        )
        .await
        .context("ffmpeg audio->pcm timed out")??;

        let res = if status.success() {
            let pcm = tokio::fs::read(&pcm_path).await?;
            if pcm.is_empty() {
                Err(anyhow::anyhow!("ffmpeg produced empty PCM"))
            } else {
                let dur_ms = (((pcm.len() as u64) * 1000) / (24_000 * 2)).max(1000);
                let silk = tokio::task::spawn_blocking(move || {
                    silk_codec::encode_silk(&pcm, 24_000, 24_000, true)
                })
                .await
                .context("silk encode worker panicked")??;
                Ok((silk, dur_ms))
            }
        } else {
            Err(anyhow::anyhow!(
                "ffmpeg audio->pcm failed with status {status}"
            ))
        };
        let _ = tokio::fs::remove_dir_all(&dir).await;
        res
    }

    /// Converts Telegram `.oga`/`.ogg` voice to MP3 (legacy helper).
    pub async fn ogg_to_mp3(&self, ogg_bytes: &[u8]) -> Result<Vec<u8>> {
        let dir = temp_job_dir()?;
        let input = dir.join("in.ogg");
        let output = dir.join("out.mp3");
        tokio::fs::write(&input, ogg_bytes).await?;

        let status = tokio::time::timeout(
            Duration::from_secs(30),
            Command::new(&self.ffmpeg_bin)
                .kill_on_drop(true)
                .args(["-y", "-loglevel", "error", "-i"])
                .arg(&input)
                .args(["-ac", "1", "-ar", "24000", "-b:a", "48k"])
                .arg(&output)
                .status(),
        )
        .await
        .context("ffmpeg ogg->mp3 timed out")??;

        let res = if status.success() {
            Ok(tokio::fs::read(&output).await?)
        } else {
            Err(anyhow::anyhow!("ffmpeg ogg->mp3 failed with status {status}"))
        };
        let _ = tokio::fs::remove_dir_all(&dir).await;
        res
    }

    /// Converts WeChat SILK v3 (or AMR/MP3) voice bytes into Telegram OGG/Opus voice bytes.
    /// Uses in-process `silk-codec` (zero external `silk_v3_decoder` binary required!).
    pub async fn wechat_voice_to_ogg(&self, raw: &[u8]) -> Result<Vec<u8>> {
        let dir = temp_job_dir()?;
        let is_silk = silk_codec::is_silk(raw)
            || raw.starts_with(b"\x02#!SILK_V3")
            || raw.starts_with(b"#!SILK_V3");
        let output = dir.join("out.ogg");

        let result = if is_silk {
            let owned = raw.to_vec();
            let decoded_pcm = tokio::task::spawn_blocking(move || {
                silk_codec::decode_silk(&owned, 24_000)
            })
            .await
            .context("silk decode worker panicked")?;

            if let Ok(pcm_bytes) = decoded_pcm {
                let pcm_mid = dir.join("mid.pcm");
                tokio::fs::write(&pcm_mid, &pcm_bytes).await?;

                let enc = tokio::time::timeout(
                    Duration::from_secs(30),
                    Command::new(&self.ffmpeg_bin)
                        .kill_on_drop(true)
                        .args([
                            "-y",
                            "-loglevel",
                            "error",
                            "-f",
                            "s16le",
                            "-ar",
                            "24000",
                            "-ac",
                            "1",
                            "-i",
                        ])
                        .arg(&pcm_mid)
                        .args(["-c:a", "libopus", "-b:a", "32k"])
                        .arg(&output)
                        .status(),
                )
                .await
                .context("ffmpeg pcm->ogg timed out")??;
                if !enc.success() {
                    bail!("ffmpeg pcm->ogg failed with {enc}");
                }
                Ok(tokio::fs::read(&output).await?)
            } else {
                // Fallback to direct ffmpeg decode (e.g. AMR-NB or non-standard voice container)
                let input = dir.join("in.audio");
                tokio::fs::write(&input, raw).await?;
                let enc = tokio::time::timeout(
                    Duration::from_secs(30),
                    Command::new(&self.ffmpeg_bin)
                        .kill_on_drop(true)
                        .args(["-y", "-loglevel", "error", "-i"])
                        .arg(&input)
                        .args(["-c:a", "libopus", "-b:a", "32k"])
                        .arg(&output)
                        .status(),
                )
                .await
                .context("ffmpeg audio->ogg fallback timed out")??;
                if !enc.success() {
                    bail!("in-process SILK v3 decode failed and ffmpeg fallback exited with {enc}");
                }
                Ok(tokio::fs::read(&output).await?)
            }
        } else {
            let input = dir.join("in.audio");
            tokio::fs::write(&input, raw).await?;
            let enc = tokio::time::timeout(
                Duration::from_secs(30),
                Command::new(&self.ffmpeg_bin)
                    .kill_on_drop(true)
                    .args(["-y", "-loglevel", "error", "-i"])
                    .arg(&input)
                    .args(["-c:a", "libopus", "-ac", "1", "-b:a", "32k"])
                    .arg(&output)
                    .status(),
            )
            .await
            .context("ffmpeg audio->ogg timed out")??;
            if !enc.success() {
                bail!("ffmpeg audio->ogg failed with {enc}");
            }
            Ok(tokio::fs::read(&output).await?)
        };

        let _ = tokio::fs::remove_dir_all(&dir).await;
        result
    }

    /// Extracts a first-frame JPEG thumbnail (max 640×640) from a local video file.
    pub async fn extract_video_thumbnail_file(
        &self,
        video_path: &Path,
        out_path: &Path,
    ) -> Result<()> {
        let status = tokio::time::timeout(
            Duration::from_secs(30),
            Command::new(&self.ffmpeg_bin)
                .kill_on_drop(true)
                .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
                .arg(video_path)
                .args([
                    "-frames:v",
                    "1",
                    "-vf",
                    "scale=640:640:force_original_aspect_ratio=decrease",
                    "-q:v",
                    "4",
                ])
                .arg(out_path)
                .status(),
        )
        .await
        .context("ffmpeg video thumbnail timed out")??;
        if !status.success() {
            bail!("ffmpeg video thumbnail failed with {status}");
        }
        Ok(())
    }

    /// Extracts a first-frame JPEG thumbnail from a video file on disk without buffering the whole video in RAM.
    pub async fn extract_video_thumbnail_jpeg_from_file(&self, input: &Path) -> Result<Vec<u8>> {
        let dir = temp_job_dir()?;
        let output = dir.join("thumb.jpg");

        let status = tokio::time::timeout(
            Duration::from_secs(20),
            Command::new(&self.ffmpeg_bin)
                .kill_on_drop(true)
                .args(["-y", "-loglevel", "error", "-i"])
                .arg(input)
                .args(["-vframes", "1", "-vf", "scale=320:-1", "-q:v", "4"])
                .arg(&output)
                .status(),
        )
        .await
        .context("ffmpeg video thumbnail timed out")??;

        let res = if status.success() {
            Ok(tokio::fs::read(&output).await?)
        } else {
            Err(anyhow::anyhow!("ffmpeg video thumbnail failed with {status}"))
        };
        let _ = tokio::fs::remove_dir_all(&dir).await;
        res
    }

    /// Probes `(display_width, display_height, duration_sec)` of a video file on disk via
    /// `ffmpeg -i` stderr parsing, swapping `w`/`h` on ±90°/270° rotation metadata (`v6` parity).
    pub async fn probe_video_info_from_file(&self, file: &Path) -> Option<(u32, u32, Option<u32>)> {
        let output = tokio::time::timeout(
            Duration::from_secs(10),
            Command::new(&self.ffmpeg_bin)
                .kill_on_drop(true)
                .args(["-hide_banner", "-i"])
                .arg(file)
                .output(),
        )
        .await
        .ok()
        .and_then(|r| r.ok())?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        parse_ffmpeg_video_info(&stderr)
    }

    /// Extracts an HD cover JPEG (≤1280px, q=86, `#000000` bg) seeking `0.5s` (fallback `0s`)
    /// from a video file on disk, skipping files > 60 MiB (`v6:VideoCover.ts`).
    pub async fn extract_video_cover_jpeg_from_file(&self, input: &Path) -> Result<Vec<u8>> {
        if tokio::fs::metadata(input)
            .await
            .is_ok_and(|m| m.len() > 60 * 1024 * 1024)
        {
            bail!("video exceeds 60 MiB cover extraction limit");
        }
        let dir = temp_job_dir()?;
        let output = dir.join("cover.jpg");
        let mut raw = Vec::new();
        for seek in ["0.5", "0"] {
            let status = tokio::time::timeout(
                Duration::from_secs(20),
                Command::new(&self.ffmpeg_bin)
                    .kill_on_drop(true)
                    .args(["-y", "-loglevel", "error", "-ss", seek, "-i"])
                    .arg(input)
                    .args([
                        "-frames:v",
                        "1",
                        "-vf",
                        "scale=1280:1280:force_original_aspect_ratio=decrease",
                        "-q:v",
                        "3",
                    ])
                    .arg(&output)
                    .status(),
            )
            .await
            .context("ffmpeg video cover timed out")??;
            if status.success()
                && let Ok(bytes) = tokio::fs::read(&output).await
                && !bytes.is_empty()
            {
                raw = bytes;
                break;
            }
        }
        let _ = tokio::fs::remove_dir_all(&dir).await;
        if raw.is_empty() {
            bail!("ffmpeg video cover produced empty output");
        }
        prepare_video_cover_jpeg(&raw).ok_or_else(|| anyhow::anyhow!("invalid cover image"))
    }

    /// Extracts an HD cover JPEG (≤1280px, q=86) seeking `0.5s` (fallback `0s`) from video bytes.
    pub async fn extract_video_cover_jpeg(&self, video_bytes: &[u8]) -> Result<Vec<u8>> {
        if video_bytes.len() > 60 * 1024 * 1024 {
            bail!("video exceeds 60 MiB cover extraction limit");
        }
        let dir = temp_job_dir()?;
        let input = dir.join("in.mp4");
        tokio::fs::write(&input, video_bytes).await?;
        let res = self.extract_video_cover_jpeg_from_file(&input).await;
        let _ = tokio::fs::remove_dir_all(&dir).await;
        res
    }

    /// Extracts a first-frame JPEG thumbnail from a video buffer.
    pub async fn extract_video_thumbnail_jpeg(&self, video_bytes: &[u8]) -> Result<Vec<u8>> {
        let dir = temp_job_dir()?;
        let input = dir.join("in.mp4");
        let output = dir.join("thumb.jpg");
        tokio::fs::write(&input, video_bytes).await?;

        let status = tokio::time::timeout(
            Duration::from_secs(20),
            Command::new(&self.ffmpeg_bin)
                .kill_on_drop(true)
                .args(["-y", "-loglevel", "error", "-i"])
                .arg(&input)
                .args(["-vframes", "1", "-vf", "scale=320:-1", "-q:v", "4"])
                .arg(&output)
                .status(),
        )
        .await
        .context("ffmpeg video thumbnail timed out")??;

        let res = if status.success() {
            Ok(tokio::fs::read(&output).await?)
        } else {
            Err(anyhow::anyhow!("ffmpeg video thumbnail failed with {status}"))
        };
        let _ = tokio::fs::remove_dir_all(&dir).await;
        res
    }

    /// Probes the duration in milliseconds of an audio/video buffer via `ffmpeg -i` stderr parsing.
    pub async fn probe_duration_ms(&self, bytes: &[u8], ext: &str) -> Option<u64> {
        let dir = temp_job_dir().ok()?;
        let safe_ext = ext
            .trim_start_matches('.')
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect::<String>();
        let file = dir.join(format!(
            "probe.{}",
            if safe_ext.is_empty() { "bin" } else { &safe_ext }
        ));
        if tokio::fs::write(&file, bytes).await.is_err() {
            let _ = tokio::fs::remove_dir_all(&dir).await;
            return None;
        }
        let output = tokio::time::timeout(
            Duration::from_secs(10),
            Command::new(&self.ffmpeg_bin)
                .kill_on_drop(true)
                .args(["-hide_banner", "-i"])
                .arg(&file)
                .output(),
        )
        .await
        .ok()
        .and_then(|r| r.ok());
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let output = output?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        let idx = stderr.find("Duration:")?;
        let rest = stderr[idx + "Duration:".len()..].trim_start();
        let token = rest.split([',', ' ', '\r', '\n']).next()?;
        let mut parts = token.split(':');
        let hours: f64 = parts.next()?.parse().ok()?;
        let mins: f64 = parts.next()?.parse().ok()?;
        let secs: f64 = parts.next()?.parse().ok()?;
        let total_ms = ((hours * 3600.0 + mins * 60.0 + secs) * 1000.0).round() as u64;
        (total_ms > 0).then_some(total_ms)
    }

    /// Probes `(display_width, display_height, duration_sec)` of a video buffer via `ffmpeg -i`
    /// stderr parsing, honoring ±90°/270° rotation displaymatrix metadata.
    pub async fn probe_video_info(&self, bytes: &[u8]) -> Option<(u32, u32, Option<u32>)> {
        let dir = temp_job_dir().ok()?;
        let file = dir.join("probe.mp4");
        if tokio::fs::write(&file, bytes).await.is_err() {
            let _ = tokio::fs::remove_dir_all(&dir).await;
            return None;
        }
        let res = self.probe_video_info_from_file(&file).await;
        let _ = tokio::fs::remove_dir_all(&dir).await;
        res
    }

    /// Converts an animated WebP WeChat sticker into a Telegram-playable GIF while
    /// decoding frames in pure Rust (`WebPDecoder`) and preserving alpha transparency.
    pub async fn animated_webp_to_gif(&self, webp_bytes: &[u8]) -> Result<Vec<u8>> {
        self.sticker_to_gif(webp_bytes, "webp").await
    }

    /// Transcodes an image (e.g. WebP or BMP Telegram document) into a standard PNG
    /// suitable for WeChat `UploadImg` / `SendImage` (pure Rust `image` first, `ffmpeg` fallback for BMP).
    pub async fn convert_image_to_png(&self, raw: &[u8], ext: &str) -> Result<Vec<u8>> {
        if let Ok(img) = image::load_from_memory(raw) {
            let rgba = img.to_rgba8();
            let mut png = Vec::new();
            PngEncoder::new(&mut png).write_image(
                rgba.as_raw(),
                rgba.width(),
                rgba.height(),
                ColorType::Rgba8.into(),
            )?;
            if !png.is_empty() {
                return Ok(png);
            }
        }
        let dir = temp_job_dir()?;
        let safe_ext: String = ext
            .trim_start_matches('.')
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect();
        let input = dir.join(format!(
            "in.{}",
            if safe_ext.is_empty() { "bmp" } else { &safe_ext }
        ));
        let output = dir.join("out.png");
        tokio::fs::write(&input, raw).await?;
        let status = tokio::time::timeout(
            Duration::from_secs(20),
            Command::new(&self.ffmpeg_bin)
                .kill_on_drop(true)
                .args(["-y", "-loglevel", "error", "-i"])
                .arg(&input)
                .args(["-frames:v", "1"])
                .arg(&output)
                .status(),
        )
        .await
        .context("ffmpeg image->png timed out")??;
        let res = if status.success() {
            Ok(tokio::fs::read(&output).await?)
        } else {
            Err(anyhow::anyhow!("ffmpeg image->png failed with {status}"))
        };
        let _ = tokio::fs::remove_dir_all(&dir).await;
        res
    }
}

fn parse_ffmpeg_video_info(stderr: &str) -> Option<(u32, u32, Option<u32>)> {
    let dur_sec = stderr.find("Duration:").and_then(|idx| {
        let rest = stderr[idx + "Duration:".len()..].trim_start();
        let token = rest.split([',', ' ', '\r', '\n']).next()?;
        let mut parts = token.split(':');
        let h: f64 = parts.next()?.parse().ok()?;
        let m: f64 = parts.next()?.parse().ok()?;
        let s: f64 = parts.next()?.parse().ok()?;
        let total = (h * 3600.0 + m * 60.0 + s).round() as u32;
        (total > 0).then_some(total)
    });
    let mut dims: Option<(u32, u32)> = None;
    let mut in_video_stream = false;
    let mut rotated_90 = false;
    for line in stderr.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Stream #") {
            if dims.is_some() {
                in_video_stream = false;
            }
            if line.contains("Video:") && dims.is_none() {
                in_video_stream = true;
                for token in line.split([',', ' ', '(', ')']) {
                    if let Some((ws, hs)) = token.split_once('x')
                        && let (Ok(w), Ok(h)) = (ws.parse::<u32>(), hs.parse::<u32>())
                        && (16..=8192).contains(&w)
                        && (16..=8192).contains(&h)
                    {
                        dims = Some((w, h));
                        break;
                    }
                }
            }
            continue;
        }
        if in_video_stream {
            let lower = trimmed.to_ascii_lowercase();
            if let Some(after) = lower.split("rotation of ").nth(1) {
                let deg_tok = after.split_whitespace().next().unwrap_or("");
                if let Ok(deg) = deg_tok.parse::<f64>() {
                    let norm = ((deg.round() as i32).rem_euclid(360)) as u32;
                    if norm == 90 || norm == 270 {
                        rotated_90 = true;
                    }
                }
            } else if lower.starts_with("rotate")
                && let Some((_, val)) = lower.split_once(':')
                && let Ok(deg) = val.trim().parse::<i32>()
            {
                let norm = deg.rem_euclid(360);
                if norm == 90 || norm == 270 {
                    rotated_90 = true;
                }
            }
        }
    }
    dims.map(|(w, h)| {
        if rotated_90 {
            (h, w, dur_sec)
        } else {
            (w, h, dur_sec)
        }
    })
}

/// Resizes a cover/thumbnail image into a Telegram-compliant ≤320px RGB JPEG (≤200 KiB).
pub fn prepare_video_thumb_jpeg(raw: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(raw).ok()?;
    let resized = if img.width() > 320 || img.height() > 320 {
        img.resize(320, 320, FilterType::Triangle)
    } else {
        img
    };
    let rgb = flatten_rgba_to_rgb(&resized, [0, 0, 0]);
    for quality in [80u8, 65, 50] {
        let mut out = Cursor::new(Vec::new());
        let mut enc = JpegEncoder::new_with_quality(&mut out, quality);
        if enc
            .encode(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                ColorType::Rgb8.into(),
            )
            .is_ok()
        {
            let bytes = out.into_inner();
            if bytes.len() <= 200 * 1024 {
                return Some(bytes);
            }
        }
    }
    None
}

fn temp_job_dir() -> Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!("wx2tg-media-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_valid_qr_png_and_resizes_preview_jpeg() -> Result<()> {
        let png = render_qr_png("https://weixin.qq.com/x/synthetic")?;
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let jpeg = prepare_record_preview_jpeg(&png)?;
        assert!(jpeg.starts_with(&[0xFF, 0xD8, 0xFF]));

        let h1 = compute_avatar_dhash(&png)?;
        let h2 = compute_avatar_dhash(&jpeg)?;
        assert_eq!(h1.len(), 16);
        assert!(dhash_distance(&h1, &h2).unwrap() <= 4);

        let padded = pad_small_image_for_wechat(&png, "tiny.png")?;
        assert!(padded.len() >= 102 * 1024);
        assert!(image::load_from_memory(&padded).is_ok());

        let webp = static_image_to_sticker_webp(&png)?;
        assert!(webp.len() >= 12 && &webp[0..4] == b"RIFF" && &webp[8..12] == b"WEBP");

        let banner = prepare_profile_header_banner_jpeg(&png)?;
        let decoded_banner = image::load_from_memory(&banner)?;
        assert_eq!((decoded_banner.width(), decoded_banner.height()), (720, 240));
        Ok(())
    }

    #[test]
    fn in_process_silk_v3_tencent_roundtrip_decodes_pcm() -> Result<()> {
        // 100 ms of 24 kHz mono silence (s16le) -> Tencent-prefixed SILK v3 -> decode back to PCM
        let pcm_samples = vec![0i16; 24_000 / 10];
        let mut pcm_bytes = Vec::with_capacity(pcm_samples.len() * 2);
        for s in pcm_samples {
            pcm_bytes.extend_from_slice(&s.to_le_bytes());
        }
        let silk = silk_codec::encode_silk(&pcm_bytes, 24_000, 24_000, true)?;
        assert!(silk.starts_with(b"\x02#!SILK_V3"));
        assert!(silk_codec::is_silk(&silk));
        let decoded = silk_codec::decode_silk(&silk, 24_000)?;
        assert!(!decoded.is_empty());
        Ok(())
    }
}

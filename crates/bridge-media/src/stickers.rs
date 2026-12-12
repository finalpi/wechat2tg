//! Bounded Telegram sticker conversion. TGS is gzip-compressed vector JSON.
//! Rasterize once in Rust; reuse the sampled frames for all GIF quality tiers.
use super::{
    Command, Context, Duration, MediaConverter, Path, PathBuf, Result, bail, temp_job_dir,
};
use std::io::{Read, Write};
use std::time::Instant;
use tokio::sync::Semaphore;

const MAX_GIF: u64 = 1024 * 1024;
const FRAMERATE: u32 = 20;
const MAX_JSON: u64 = 4 * 1024 * 1024;
static SLOTS: Semaphore = Semaphore::const_new(2);

struct Job(PathBuf);
impl Drop for Job {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn render_tgs(raw: &[u8], path: &Path) -> Result<(u32, u32)> {
    use rasterlottie::{Animation, RenderConfig, Renderer};
    let mut json = String::new();
    flate2::read::GzDecoder::new(raw)
        .take(MAX_JSON + 1)
        .read_to_string(&mut json)?;
    if json.len() as u64 > MAX_JSON {
        bail!("oversize TGS data");
    }
    let anim = Animation::from_json_str(&json)?;
    let raw_secs = (anim.out_point - anim.in_point) / anim.frame_rate;
    if !(1..=1024).contains(&anim.width)
        || !(1..=1024).contains(&anim.height)
        || !(1.0..=120.0).contains(&anim.frame_rate)
        || raw_secs <= 0.0
        || raw_secs > 30.0
        || anim.layers.len() > 512
    {
        bail!("invalid TGS dimensions, duration or layer count");
    }
    let secs = raw_secs.min(6.0);
    let renderer = Renderer::default();
    let prepared = renderer.prepare(&anim)?;
    let mut config = RenderConfig::default();
    config.scale = 320.0 / anim.width.max(anim.height) as f32;
    let start = Instant::now();
    let mut file = std::fs::File::create(path)?;
    let mut size = (0, 0);
    let mut visible = false;
    for i in 0..(secs * FRAMERATE as f32).ceil() as u32 {
        if start.elapsed() > Duration::from_secs(18) {
            bail!("TGS render deadline exceeded");
        }
        let frame = prepared.render_frame(
            anim.in_point + i as f32 * anim.frame_rate / FRAMERATE as f32,
            config,
        )?;
        size = (frame.width, frame.height);
        visible |= frame.pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0);
        file.write_all(&frame.pixels)?;
    }
    if !visible {
        bail!("no visible TGS frames");
    }
    Ok(size)
}

fn render_webp(raw: &[u8], path: &Path) -> Result<((u32, u32), bool)> {
    use image::{AnimationDecoder, ImageDecoder, codecs::webp::WebPDecoder};
    let decoder = WebPDecoder::new(std::io::Cursor::new(raw))?;
    let (w, h) = decoder.dimensions();
    if !(1..=1024).contains(&w) || !(1..=1024).contains(&h) {
        bail!("invalid WebP sticker dimensions");
    }
    let mut output = std::fs::File::create(path)?;
    if !decoder.has_animation() {
        let img = image::DynamicImage::from_decoder(decoder)?
            .thumbnail(320, 320)
            .into_rgba8();
        output.write_all(img.as_raw())?;
        return Ok((img.dimensions(), true));
    }
    let mut count = 0;
    let mut elapsed = 0.0_f64;
    let mut size = (0, 0);
    for item in decoder.into_frames().take(600) {
        let frame = item?;
        let (n, d) = frame.delay().numer_denom_ms();
        elapsed += (n as f64 / d as f64).max(10.0);
        let end = ((elapsed * FRAMERATE as f64 / 1000.0).round() as u32).clamp(1, FRAMERATE * 10);
        if end > count {
            let img = image::DynamicImage::ImageRgba8(frame.into_buffer())
                .thumbnail(320, 320)
                .into_rgba8();
            size = img.dimensions();
            for _ in count..end {
                output.write_all(img.as_raw())?;
            }
            count = end;
        }
        if count >= FRAMERATE * 10 {
            break;
        }
    }
    if count == 0 {
        bail!("empty WebP sticker");
    }
    Ok((size, false))
}

impl MediaConverter {
    /// Convert supported Telegram stickers to GIF. Never return an oversized or partial file.
    pub async fn sticker_to_gif(&self, raw: &[u8], ext: &str) -> Result<Vec<u8>> {
        let ext = ext.trim_start_matches('.').to_ascii_lowercase();
        if !matches!(ext.as_str(), "tgs" | "webp" | "webm" | "mp4" | "gif") || raw.is_empty() {
            bail!("invalid sticker type or data");
        }
        let _permit = SLOTS.acquire().await?;
        let job = Job(temp_job_dir()?);
        let input = job.0.join(format!("sticker.{ext}"));
        let output = job.0.join("result.gif");
        let (size, is_static) = if matches!(ext.as_str(), "tgs" | "webp") {
            let path = input.clone();
            let data = raw.to_owned();
            let tgs = ext == "tgs";
            let ((w, h), static_img) = tokio::task::spawn_blocking(move || {
                if tgs {
                    render_tgs(&data, &path).map(|s| (s, false))
                } else {
                    render_webp(&data, &path)
                }
            })
            .await??;
            (Some(format!("{w}x{h}")), static_img)
        } else {
            tokio::fs::write(&input, raw).await?;
            (None, false)
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
        let mut force_vp9 = ext == "webm";
        for (width, fps, colors) in [
            (320, 20, 192),
            (256, 15, 128),
            (192, 12, 96),
            (160, 10, 64),
            (128, 10, 48),
            (96, 10, 32),
        ] {
            let stats_mode = if is_static { "full" } else { "diff" };
            let filter = format!(
                "fps={fps},scale={width}:{width}:force_original_aspect_ratio=decrease:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors={colors}:stats_mode={stats_mode}:reserve_transparent=1:transparency_color=ffffff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle:alpha_threshold=128"
            );
            let run_pass = |use_vp9: bool| {
                let mut cmd = Command::new(&self.ffmpeg_bin);
                cmd.kill_on_drop(true).args([
                    "-nostdin",
                    "-y",
                    "-loglevel",
                    "error",
                    "-threads",
                    "2",
                    "-filter_threads",
                    "1",
                    "-protocol_whitelist",
                    "file",
                ]);
                if let Some(size) = &size {
                    cmd.args([
                        "-f",
                        "rawvideo",
                        "-pixel_format",
                        "rgba",
                        "-video_size",
                        size,
                        "-framerate",
                        &FRAMERATE.to_string(),
                    ]);
                } else if use_vp9 {
                    cmd.args(["-c:v", "libvpx-vp9"]);
                }
                cmd.args(["-t", "10", "-i"])
                    .arg(&input)
                    .args(["-an", "-vf", &filter, "-loop", "0"])
                    .arg(&output);
                cmd
            };
            let mut status = tokio::time::timeout_at(deadline, run_pass(force_vp9).status())
                .await
                .context("sticker conversion timed out")??;
            if !status.success() && force_vp9 {
                force_vp9 = false;
                status = tokio::time::timeout_at(deadline, run_pass(false).status())
                    .await
                    .context("sticker conversion timed out")??;
            }
            if !status.success() {
                bail!("ffmpeg sticker conversion failed: {status}");
            }
            if tokio::fs::metadata(&output).await?.len() <= MAX_GIF {
                let bytes = tokio::fs::read(&output).await?;
                if bytes.starts_with(b"GIF") && bytes.last() == Some(&0x3b) {
                    return Ok(bytes);
                }
            }
        }
        bail!("sticker exceeds WeChat GIF limit")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tgs() -> Vec<u8> {
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(br##"{"v":"5.7.6","fr":30,"ip":0,"op":15,"w":64,"h":64,"layers":[{"ty":4,"ind":1,"ip":0,"op":15,"st":0,"shapes":[{"ty":"rc","p":{"a":0,"k":[20,20]},"s":{"a":0,"k":[28,28]},"r":{"a":0,"k":4}},{"ty":"fl","c":{"a":0,"k":[0.5,0.8,1,1]},"o":{"a":0,"k":100}}],"ks":{"p":{"a":0,"k":[10,10,0]},"s":{"a":0,"k":[100,100,100]},"o":{"a":0,"k":100},"r":{"a":0,"k":0},"a":{"a":0,"k":[0,0,0]}}}]}"##).unwrap();
        gzip.finish().unwrap()
    }
    #[test]
    fn tgs_rasterizes_and_rejects_invalid_input() -> Result<()> {
        let job = Job(temp_job_dir()?);
        let path = job.0.join("in.rgba");
        assert!(render_tgs(b"bad", &path).is_err());
        assert_eq!(render_tgs(&tgs(), &path)?, (320, 320));
        assert_eq!(std::fs::metadata(path)?.len(), 320 * 320 * 4 * 10);
        Ok(())
    }
    #[tokio::test]
    #[ignore = "requires ffmpeg"]
    async fn tgs_and_webp_are_valid_small_gifs() -> Result<()> {
        let converter = MediaConverter::new("ffmpeg".into(), String::new(), String::new());
        let img = super::super::render_qr_png("test")?;
        let webp = super::super::static_image_to_sticker_webp(&img)?;
        for (ext, data) in [("tgs", tgs()), ("webp", webp)] {
            let gif = converter.sticker_to_gif(&data, ext).await?;
            assert!(gif.len() < MAX_GIF as usize);
            image::load_from_memory(&gif)?;
        }
        Ok(())
    }
}

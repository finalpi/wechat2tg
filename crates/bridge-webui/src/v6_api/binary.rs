//! Private v6 media responses. Respect RFC byte ranges without buffering video files.
use super::*;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, ReadBuf};

fn range(value: &str, len: u64) -> Option<(u64, u64)> {
    if len == 0 {
        return None;
    }
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    if !start.bytes().chain(end.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let start = if start.is_empty() {
        let n = end.parse::<u64>().ok()?;
        if n == 0 {
            return None;
        }
        return Some((len.saturating_sub(n), len - 1));
    } else {
        start.parse::<u64>().ok()?
    };
    let end = if end.is_empty() {
        len - 1
    } else {
        end.parse::<u64>().ok()?.min(len - 1)
    };
    (start <= end).then_some((start, end))
}

struct FileChunks(tokio::io::Take<tokio::fs::File>);
impl futures_core::Stream for FileChunks {
    type Item = std::io::Result<Vec<u8>>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.0.limit() == 0 {
            return Poll::Ready(None);
        }
        let mut out = vec![0; 65536];
        let mut buf = ReadBuf::new(&mut out);
        match Pin::new(&mut self.0).poll_read(cx, &mut buf) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(e)) => Poll::Ready(Some(Err(e))),
            Poll::Ready(Ok(())) => {
                let len = buf.filled().len();
                if len == 0 {
                    return Poll::Ready(None);
                }
                out.truncate(len);
                Poll::Ready(Some(Ok(out)))
            }
        }
    }
}
pub(super) async fn file_response(
    state: &WebUiState,
    headers: &HeaderMap,
    id: &str,
    file_path: PathBuf,
) -> Response {
    let Ok(mut file) = tokio::fs::File::open(file_path).await else {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    };
    let Ok(len) = file.metadata().await.map(|m| m.len()) else {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    };
    let mut head = vec![0; len.min(4096) as usize];
    if file.read_exact(&mut head).await.is_err() {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    }
    let meta = read_media_meta(state, id).await;
    let title = meta
        .as_ref()
        .and_then(|v| v["name"].as_str())
        .unwrap_or("attachment.bin");
    let etag = format!("\"{id}-{len}\"");
    let has_range = headers.contains_key(header::RANGE);
    if !has_range
        && headers
            .get(header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim() == etag || v.split(',').any(|part| part.trim() == etag))
    {
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        let h = resp.headers_mut();
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=86400, immutable"),
        );
        if let Ok(v) = HeaderValue::from_str(&etag) {
            h.insert(header::ETAG, v);
        }
        return resp;
    }
    let (mime, _) = detect_mime_and_ext(&head, Some(title));
    let (status, start, count) = if let Some(raw) = headers.get(header::RANGE) {
        let Some((start, end)) = raw.to_str().ok().and_then(|v| range(v, len)) else {
            return (
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{len}"))],
            )
                .into_response();
        };
        (StatusCode::PARTIAL_CONTENT, start, end + 1 - start)
    } else {
        (StatusCode::OK, 0, len)
    };
    if file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    }
    let mut resp = axum::body::Body::from_stream(FileChunks(file.take(count))).into_response();
    *resp.status_mut() = status;
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=86400, immutable"),
    );
    if let Ok(v) = HeaderValue::from_str(&etag) {
        headers.insert(header::ETAG, v);
    }
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(count));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if status == StatusCode::PARTIAL_CONTENT {
        let v = format!("bytes {start}-{}/{len}", start + count - 1);
        if let Ok(value) = HeaderValue::from_str(&v) {
            headers.insert(header::CONTENT_RANGE, value);
        }
    }
    let escaped = title
        .bytes()
        .map(|b| format!("%{b:02X}"))
        .collect::<String>();
    let disposition = if matches!(
        mime,
        "image/jpeg"
            | "image/png"
            | "image/gif"
            | "image/webp"
            | "video/mp4"
            | "audio/webm"
            | "audio/mpeg"
            | "audio/ogg"
            | "audio/mp4"
            | "audio/wav"
    ) {
        "inline"
    } else {
        "attachment"
    };
    if let Ok(value) =
        HeaderValue::from_str(&format!("{disposition}; filename*=UTF-8''{escaped}"))
    {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    resp
}

#[test]
fn byte_ranges() {
    assert_eq!(range("bytes=-4", 10), Some((6, 9)));
    assert_eq!(range("bytes=2-30", 10), Some((2, 9)));
    assert_eq!(range("bytes=0-", 10), Some((0, 9)));
    for bad in [
        "bytes=12-",
        "bytes=3-2",
        "bytes=-0",
        "bytes=0-1,3-5",
        "bytes=-",
    ] {
        assert_eq!(range(bad, 10), None);
    }
}

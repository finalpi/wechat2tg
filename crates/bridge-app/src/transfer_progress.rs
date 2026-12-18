use bridge_core::escape_html;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use telegram::{InlineKeyboardMarkup, SendOptions, TelegramClient, TelegramError};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tracing::warn;

/// Formats a byte count matching `v6:TransferProgress.ts` (`B`/`KB`/`MB`/`GB`).
pub fn format_transfer_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B".to_string();
    }
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut val = bytes as f64;
    let mut idx = 0usize;
    while val >= 1024.0 && idx + 1 < UNITS.len() {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 || val >= 100.0 {
        format!("{val:.0} {}", UNITS[idx])
    } else {
        format!("{val:.1} {}", UNITS[idx])
    }
}

/// Formats a 10-cell Unicode progress bar matching `v6:TransferProgress.ts`:
/// `[████░░░░░░] 40%`.
pub fn format_progress_bar(percent: u8, width: usize) -> String {
    let clamped = percent.min(100);
    let filled = (((clamped as f64 / 100.0) * width as f64).round() as usize).min(width);
    format!(
        "[{}{}] {}%",
        "█".repeat(filled),
        "░".repeat(width.saturating_sub(filled)),
        clamped
    )
}

/// Builds HTML-safe Telegram progress text matching `v6:TransferProgress.ts`.
pub fn build_transfer_progress_html(
    prefix_html: Option<&str>,
    stage_label: &str,
    percent: Option<u8>,
    transferred_bytes: u64,
    total_bytes: Option<u64>,
    file_name: Option<&str>,
) -> String {
    let mut lines: Vec<String> = Vec::with_capacity(4);
    if let Some(prefix) = prefix_html.filter(|s| !s.is_empty()) {
        lines.push(prefix.to_string());
    }
    lines.push(format!("⏳ {}", escape_html(stage_label)));
    if let Some(pct) = percent {
        let bar = format_progress_bar(pct, 10);
        if let Some(total) = total_bytes.filter(|&t| t > 0) {
            let done = transferred_bytes.min(total);
            lines.push(format!(
                "<code>{} ({} / {})</code>",
                bar,
                escape_html(&format_transfer_bytes(done)),
                escape_html(&format_transfer_bytes(total)),
            ));
        } else {
            lines.push(format!("<code>{bar}</code>"));
        }
    }
    if let Some(name) = file_name.filter(|s| !s.is_empty()) {
        lines.push(format!("<code>{}</code>", escape_html(name)));
    }
    lines.join("\n")
}

/// Computes an integer percentage `0..=100` from `(done, total)`.
pub fn calc_percent(done: u64, total: u64) -> u8 {
    if total == 0 {
        return 0;
    }
    let ratio = (done.min(total) as f64 / total as f64) * 100.0;
    (ratio.round() as u64).min(100) as u8
}

/// Wraps any `AsyncRead + Unpin` to count exact bytes read into an `AtomicU64`.
pub struct CountingReader<R> {
    inner: R,
    counter: Arc<AtomicU64>,
}

impl<R> CountingReader<R> {
    pub fn new(inner: R, counter: Arc<AtomicU64>) -> Self {
        Self { inner, counter }
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for CountingReader<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let res = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &res {
            let delta = buf.filled().len().saturating_sub(before) as u64;
            if delta > 0 {
                self.counter.fetch_add(delta, Ordering::Relaxed);
            }
        }
        res
    }
}

/// Wraps any `AsyncWrite + Unpin` to count exact bytes written into an `AtomicU64`.
pub struct CountingWriter<W> {
    inner: W,
    counter: Arc<AtomicU64>,
}

impl<W> CountingWriter<W> {
    pub fn new(inner: W, counter: Arc<AtomicU64>) -> Self {
        Self { inner, counter }
    }
}

impl<W: AsyncWrite + Unpin> AsyncWrite for CountingWriter<W> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let res = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = &res
            && *n > 0
        {
            self.counter.fetch_add(*n as u64, Ordering::Relaxed);
        }
        res
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Pure deterministic throttling & 429 backoff state machine mirroring `v6:TransferProgress.ts`.
#[derive(Debug)]
pub struct ProgressThrottle {
    initial_delay_ms: u64,
    min_interval_ms: u64,
    phase_switch_min_interval_ms: u64,
    min_percent_delta: u8,
    has_message: bool,
    last_phase: String,
    last_sent_percent: Option<u8>,
    last_sent_text: String,
    last_edit_at_ms: Option<u64>,
    backoff_until_ms: u64,
    in_flight: bool,
    closed: bool,
}

impl ProgressThrottle {
    pub fn new(chat_id: i64, has_existing_message: bool) -> Self {
        let is_group = chat_id < 0;
        let min_interval_ms = if is_group { 6000 } else { 5000 };
        let phase_switch_min_interval_ms = 3000.min(min_interval_ms);
        let initial_delay_ms = if has_existing_message { 0 } else { 1500 };
        Self {
            initial_delay_ms,
            min_interval_ms,
            phase_switch_min_interval_ms,
            min_percent_delta: 10,
            has_message: has_existing_message,
            last_phase: String::new(),
            last_sent_percent: None,
            last_sent_text: String::new(),
            last_edit_at_ms: None,
            backoff_until_ms: 0,
            in_flight: false,
            closed: false,
        }
    }

    pub fn try_reserve(
        &mut self,
        now_ms: u64,
        phase: &str,
        percent: Option<u8>,
        text: &str,
        force: bool,
    ) -> bool {
        if self.closed || self.in_flight {
            return false;
        }
        if !force && now_ms < self.backoff_until_ms {
            return false;
        }
        if !self.has_message && !force && now_ms < self.initial_delay_ms {
            return false;
        }
        if text == self.last_sent_text {
            return false;
        }

        let clamped_percent = percent.map(|p| p.min(100));
        if !force && let Some(last_edit) = self.last_edit_at_ms {
            let elapsed = now_ms.saturating_sub(last_edit);
            let phase_changed = phase != self.last_phase;
            if phase_changed {
                if elapsed < self.phase_switch_min_interval_ms {
                    return false;
                }
            } else {
                if elapsed < self.min_interval_ms {
                    return false;
                }
                if let (Some(pct), Some(prev_pct)) = (clamped_percent, self.last_sent_percent)
                    && pct < 100
                    && pct.saturating_sub(prev_pct) < self.min_percent_delta
                {
                    return false;
                }
            }
        }

        let phase_changed = phase != self.last_phase;
        self.last_phase.clear();
        self.last_phase.push_str(phase);
        if phase_changed || clamped_percent.is_some() {
            self.last_sent_percent = clamped_percent;
        }
        self.last_sent_text.clear();
        self.last_sent_text.push_str(text);
        self.last_edit_at_ms = Some(now_ms);
        self.in_flight = true;
        true
    }

    pub fn complete_flight(
        &mut self,
        now_ms: u64,
        created_message: bool,
        retry_after_sec: Option<u64>,
    ) {
        self.in_flight = false;
        if created_message {
            self.has_message = true;
        }
        if let Some(secs) = retry_after_sec.filter(|&s| s > 0) {
            self.backoff_until_ms = now_ms.saturating_add(secs.saturating_add(1).saturating_mul(1000));
        }
    }

    pub fn close(&mut self) {
        self.closed = true;
    }
}

pub fn extract_retry_after_secs(err: &TelegramError) -> Option<u64> {
    if let TelegramError::RateLimited {
        retry_after_sec, ..
    } = err
    {
        return Some((*retry_after_sec).max(1));
    }
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    for needle in ["retry after ", "flood_wait_"] {
        if let Some(idx) = lower.find(needle) {
            let digits: String = lower[idx + needle.len()..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(sec) = digits.parse::<u64>()
                && sec > 0
            {
                return Some(sec);
            }
        }
    }
    None
}

enum ProgressTarget {
    Standalone {
        send_opts: SendOptions,
    },
    Existing {
        is_media_caption: bool,
        caption_above_media: bool,
        raw_wechat_content: bool,
    },
}

struct TrackerState {
    throttle: ProgressThrottle,
    message_id: Option<i64>,
    in_flight: Option<tokio::task::JoinHandle<()>>,
}

struct TrackerInner {
    tg: TelegramClient,
    chat_id: i64,
    label: &'static str,
    started_at: Instant,
    target: ProgressTarget,
    state: Mutex<TrackerState>,
}

/// Low-frequency, single-flight Telegram transfer progress controller (`v6:TransferProgress.ts` parity).
#[derive(Clone)]
pub struct TransferProgressTracker {
    inner: Arc<TrackerInner>,
}

impl TransferProgressTracker {
    /// Creates a standalone progress message (delayed by 1.5s so fast transfers produce 0 messages).
    pub fn new_standalone(
        tg: TelegramClient,
        chat_id: i64,
        send_opts: SendOptions,
        label: &'static str,
    ) -> Self {
        Self {
            inner: Arc::new(TrackerInner {
                tg,
                chat_id,
                label,
                started_at: Instant::now(),
                target: ProgressTarget::Standalone { send_opts },
                state: Mutex::new(TrackerState {
                    throttle: ProgressThrottle::new(chat_id, false),
                    message_id: None,
                    in_flight: None,
                }),
            }),
        }
    }

    /// Creates a tracker that edits an existing message (card text or photo/video caption) in place.
    #[allow(dead_code)]
    pub fn new_existing(
        tg: TelegramClient,
        chat_id: i64,
        message_id: i64,
        is_photo_caption: bool,
        raw_wechat_content: bool,
        label: &'static str,
    ) -> Self {
        Self::new_existing_with_pos(
            tg,
            chat_id,
            message_id,
            is_photo_caption,
            is_photo_caption,
            raw_wechat_content,
            label,
        )
    }

    /// Creates a tracker that edits an existing message caption or text in place,
    /// allowing callers to disable `show_caption_above_media` for document/voice/audio cards.
    pub fn new_existing_with_pos(
        tg: TelegramClient,
        chat_id: i64,
        message_id: i64,
        is_media_caption: bool,
        caption_above_media: bool,
        raw_wechat_content: bool,
        label: &'static str,
    ) -> Self {
        Self {
            inner: Arc::new(TrackerInner {
                tg,
                chat_id,
                label,
                started_at: Instant::now(),
                target: ProgressTarget::Existing {
                    is_media_caption,
                    caption_above_media,
                    raw_wechat_content,
                },
                state: Mutex::new(TrackerState {
                    throttle: ProgressThrottle::new(chat_id, true),
                    message_id: Some(message_id),
                    in_flight: None,
                }),
            }),
        }
    }

    fn now_ms(&self) -> u64 {
        self.inner.started_at.elapsed().as_millis() as u64
    }

    /// Reports progress without blocking the caller. Throttled & single-flight.
    pub fn update(
        &self,
        phase: &str,
        percent: Option<u8>,
        html_text: String,
        reply_markup: Option<InlineKeyboardMarkup>,
        force: bool,
    ) {
        let now_ms = self.now_ms();
        let existing_mid = {
            let Ok(mut st) = self.inner.state.lock() else {
                return;
            };
            if !st
                .throttle
                .try_reserve(now_ms, phase, percent, &html_text, force)
            {
                return;
            }
            st.message_id
        };

        let inner = Arc::clone(&self.inner);
        let handle = tokio::spawn(async move {
            let (created_mid, retry_after) =
                Self::flush_once(&inner, existing_mid, &html_text, reply_markup).await;
            let done_ms = inner.started_at.elapsed().as_millis() as u64;
            if let Ok(mut st) = inner.state.lock() {
                if let Some(mid) = created_mid {
                    st.message_id = Some(mid);
                }
                st.throttle
                    .complete_flight(done_ms, created_mid.is_some(), retry_after);
            }
        });

        if let Ok(mut st) = self.inner.state.lock() {
            st.in_flight = Some(handle);
        }
    }

    async fn flush_once(
        inner: &TrackerInner,
        existing_mid: Option<i64>,
        html_text: &str,
        reply_markup: Option<InlineKeyboardMarkup>,
    ) -> (Option<i64>, Option<u64>) {
        if let Some(mid) = existing_mid {
            let (is_media_caption, caption_above_media, raw_wechat_content) = match &inner.target {
                ProgressTarget::Standalone { send_opts } => {
                    (false, false, send_opts.raw_wechat_content)
                }
                ProgressTarget::Existing {
                    is_media_caption,
                    caption_above_media,
                    raw_wechat_content,
                } => (*is_media_caption, *caption_above_media, *raw_wechat_content),
            };
            let opts = SendOptions {
                reply_markup,
                raw_wechat_content,
                ..Default::default()
            };
            let res = if is_media_caption {
                inner
                    .tg
                    .edit_message_caption_with_pos(
                        inner.chat_id,
                        mid,
                        html_text,
                        &opts,
                        caption_above_media,
                    )
                    .await
            } else {
                inner
                    .tg
                    .edit_message_text(inner.chat_id, mid, html_text, &opts)
                    .await
            };
            match res {
                Ok(_) => (None, None),
                Err(err) if telegram::is_not_modified_err(&err) => (None, None),
                Err(err) => {
                    let retry = extract_retry_after_secs(&err);
                    warn!(
                        label = inner.label,
                        chat_id = inner.chat_id,
                        message_id = mid,
                        %err,
                        "transfer progress edit failed"
                    );
                    (None, retry)
                }
            }
        } else {
            let ProgressTarget::Standalone { send_opts } = &inner.target else {
                return (None, None);
            };
            let mut opts = send_opts.clone();
            if reply_markup.is_some() {
                opts.reply_markup = reply_markup;
            }
            match inner.tg.send_message(inner.chat_id, html_text, &opts).await {
                Ok(sent) if sent.message_id > 0 => (Some(sent.message_id), None),
                Ok(_) => (None, None),
                Err(err) => {
                    let retry = extract_retry_after_secs(&err);
                    warn!(
                        label = inner.label,
                        chat_id = inner.chat_id,
                        %err,
                        "transfer progress send failed"
                    );
                    (None, retry)
                }
            }
        }
    }

    async fn close_and_wait(&self) -> Option<i64> {
        let handle = {
            let Ok(mut st) = self.inner.state.lock() else {
                return None;
            };
            st.throttle.close();
            st.in_flight.take()
        };
        if let Some(h) = handle {
            let _ = h.await;
        }
        self.inner.state.lock().ok().and_then(|st| st.message_id)
    }

    /// Stops accepting updates and awaits any in-flight edit without deleting the message.
    pub async fn stop_without_delete(&self) {
        let _ = self.close_and_wait().await;
    }

    /// Awaits any in-flight edit and deletes the progress message cleanly.
    /// Returns `true` if no message existed or deletion succeeded.
    pub async fn finish_success(&self) -> bool {
        let mid = self.close_and_wait().await;
        let Some(mid) = mid else {
            return true;
        };
        if let Ok(mut st) = self.inner.state.lock() {
            st.message_id = None;
        }
        match self.inner.tg.delete_message(self.inner.chat_id, mid).await {
            Ok(_) => true,
            Err(err) => {
                warn!(
                    label = self.inner.label,
                    chat_id = self.inner.chat_id,
                    message_id = mid,
                    %err,
                    "transfer progress delete failed"
                );
                false
            }
        }
    }

    /// Awaits any in-flight edit and displays a failure message (editing existing or sending new).
    pub async fn finish_failure(
        &self,
        error_html: &str,
        reply_markup: Option<InlineKeyboardMarkup>,
    ) {
        let mid = self.close_and_wait().await;
        let _ = Self::flush_once(&self.inner, mid, error_html, reply_markup).await;
    }
}

/// RAII guard that cancels a background progress poller task on drop or `stop().await`.
pub struct ProgressPollerGuard {
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl ProgressPollerGuard {
    /// Spawns a periodic poller that samples `counter` and pushes updates into `tracker`.
    pub fn spawn<F>(
        tracker: TransferProgressTracker,
        counter: Arc<AtomicU64>,
        interval: Duration,
        render: F,
    ) -> Self
    where
        F: Fn(u64) -> Option<(&'static str, Option<u8>, String, Option<InlineKeyboardMarkup>)>
            + Send
            + 'static,
    {
        let handle = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let done = counter.load(Ordering::Relaxed);
                if let Some((phase, pct, html, kb)) = render(done) {
                    tracker.update(phase, pct, html, kb, false);
                }
            }
        });
        Self {
            handle: Some(handle),
        }
    }

    pub async fn stop(mut self) {
        if let Some(h) = self.handle.take() {
            h.abort();
            let _ = h.await;
        }
    }
}

impl Drop for ProgressPollerGuard {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            h.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn formats_bytes_matching_v6() {
        assert_eq!(format_transfer_bytes(0), "0 B");
        assert_eq!(format_transfer_bytes(512), "512 B");
        assert_eq!(format_transfer_bytes(1536), "1.5 KB");
        assert_eq!(format_transfer_bytes(105 * 1024), "105 KB");
        assert_eq!(
            format_transfer_bytes((56.8 * 1024.0 * 1024.0) as u64),
            "56.8 MB"
        );
        assert_eq!(
            format_transfer_bytes((141.9 * 1024.0 * 1024.0) as u64),
            "142 MB"
        );
        assert_eq!(
            format_transfer_bytes((1.5 * 1024.0 * 1024.0 * 1024.0) as u64),
            "1.5 GB"
        );
    }

    #[test]
    fn formats_progress_bar_and_html() {
        assert_eq!(format_progress_bar(0, 10), "[░░░░░░░░░░] 0%");
        assert_eq!(format_progress_bar(40, 10), "[████░░░░░░] 40%");
        assert_eq!(format_progress_bar(100, 10), "[██████████] 100%");
        assert_eq!(format_progress_bar(150, 10), "[██████████] 100%");

        let html = build_transfer_progress_html(
            None,
            "正在从 Telegram 下载…",
            Some(40),
            40 * 1024 * 1024,
            Some(100 * 1024 * 1024),
            Some("a<b&c>.bin"),
        );
        assert!(html.contains("⏳ 正在从 Telegram 下载…"));
        assert!(html.contains("<code>[████░░░░░░] 40% (40.0 MB / 100 MB)</code>"));
        assert!(html.contains("<code>a&lt;b&amp;c&gt;.bin</code>"));
    }

    #[test]
    fn throttle_delays_standalone_throttles_same_phase_allows_phase_switch_and_backs_off() {
        // Group chat (-100123): 1500ms initial delay, 6000ms same-phase, 3000ms phase-switch, 10% delta.
        let mut t = ProgressThrottle::new(-100123, false);

        // Before 1500ms initial delay -> skipped.
        assert!(!t.try_reserve(1000, "tg-download", Some(10), "t1", false));

        // At 1500ms -> accepted, creates standalone message.
        assert!(t.try_reserve(1500, "tg-download", Some(10), "t1", false));
        // While in flight -> skipped.
        assert!(!t.try_reserve(8000, "tg-download", Some(50), "t2", false));
        t.complete_flight(1600, true, None);

        // Same phase before 6000ms -> skipped.
        assert!(!t.try_reserve(6000, "tg-download", Some(30), "t2", false));
        // Same phase after 6000ms but delta < 10% -> skipped.
        assert!(!t.try_reserve(7600, "tg-download", Some(15), "t3", false));
        // Same phase after 6000ms and delta >= 10% -> accepted.
        assert!(t.try_reserve(7600, "tg-download", Some(25), "t4", false));
        t.complete_flight(7700, false, None);

        // Phase switch after 3000ms (< 6000ms) -> accepted even with lower percent (0%).
        assert!(t.try_reserve(10600, "wx-upload", Some(0), "u1", false));
        // 429 retry_after=10s -> backoff until 10700 + 11000 = 21700ms.
        t.complete_flight(10700, false, Some(10));
        assert!(!t.try_reserve(20000, "wx-upload", Some(50), "u2", false));
        assert!(t.try_reserve(21700, "wx-upload", Some(50), "u2", false));
        t.complete_flight(21800, false, None);

        // Closed -> always skipped.
        t.close();
        assert!(!t.try_reserve(99999, "wx-upload", Some(100), "u3", true));
    }

    #[tokio::test]
    async fn counting_reader_and_writer_track_exact_bytes() {
        let payload = vec![42u8; 131_072];
        let read_counter = Arc::new(AtomicU64::new(0));
        let mut reader = CountingReader::new(std::io::Cursor::new(payload.clone()), Arc::clone(&read_counter));
        let mut out = Vec::new();
        reader.read_to_end(&mut out).await.unwrap();
        assert_eq!(out.len(), payload.len());
        assert_eq!(read_counter.load(Ordering::Relaxed), payload.len() as u64);

        let write_counter = Arc::new(AtomicU64::new(0));
        let mut sink = Vec::new();
        let mut writer = CountingWriter::new(&mut sink, Arc::clone(&write_counter));
        writer.write_all(&payload).await.unwrap();
        writer.flush().await.unwrap();
        assert_eq!(sink.len(), payload.len());
        assert_eq!(write_counter.load(Ordering::Relaxed), payload.len() as u64);
    }
}

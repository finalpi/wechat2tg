use chrono::{Datelike, Local};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DEFAULT_WINDOW_MS: i64 = 5 * 60 * 1000;
const DEFAULT_MAX_LANES: usize = 2048;

/// Tracks the last delivered sender per Telegram `(chat_id, topic_id)` lane so
/// consecutive messages from the same WeChat sender omit repeated name headers
/// until another sender speaks, the user replies in Telegram, a reply/card
/// interrupts the run, a calendar day changes, or the grouping window expires.
/// Exact parity with `origin/v6:src/util/TelegramSenderStreak.ts`.
pub struct TelegramSenderStreak {
    window_ms: i64,
    max_lanes: usize,
    entries: Mutex<HashMap<(i64, i64), StreakEntry>>,
}

#[derive(Debug, Clone)]
struct StreakEntry {
    sender_key: String,
    sender_header: String,
    is_self_fallback: bool,
    timestamp_ms: i64,
    day_key: (i32, u32, u32),
    seq: u64,
}

impl Default for TelegramSenderStreak {
    fn default() -> Self {
        Self::new(Duration::from_millis(DEFAULT_WINDOW_MS as u64))
    }
}

fn lane_key(chat_id: i64, topic_id: Option<i64>) -> (i64, i64) {
    let tid = topic_id.filter(|&id| id > 1).unwrap_or(0);
    (chat_id, tid)
}

fn now_ms_and_day() -> (i64, (i32, u32, u32)) {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let local = Local::now();
    (now_ms, (local.year(), local.month(), local.day()))
}

fn normalize_sender_key(sender_id: &str, sender_header: &str) -> String {
    let id = sender_id.trim();
    if !id.is_empty() {
        id.to_string()
    } else {
        sender_header.trim().to_string()
    }
}

impl TelegramSenderStreak {
    pub fn new(window: Duration) -> Self {
        Self {
            window_ms: window.as_millis().min(i64::MAX as u128) as i64,
            max_lanes: DEFAULT_MAX_LANES,
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Evaluates whether the sender prefix should be omitted without mutating state.
    #[allow(clippy::too_many_arguments)]
    pub fn should_collapse_at(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        sender_id: &str,
        sender_header: &str,
        is_reply: bool,
        enabled: bool,
        now_ms: i64,
        day_key: (i32, u32, u32),
    ) -> bool {
        if !enabled || is_reply {
            return false;
        }
        let header = sender_header.trim();
        if header.is_empty() {
            return false;
        }
        let sender_key = normalize_sender_key(sender_id, header);
        if sender_key.is_empty() {
            return false;
        }
        let Ok(map) = self.entries.lock() else {
            return false;
        };
        let Some(prev) = map.get(&lane_key(chat_id, topic_id)) else {
            return false;
        };
        if prev.sender_key != sender_key || prev.sender_header != header {
            return false;
        }
        if now_ms - prev.timestamp_ms > self.window_ms || now_ms + 60_000 < prev.timestamp_ms {
            return false;
        }
        prev.day_key == day_key
    }

    pub fn should_collapse(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        sender_id: &str,
        sender_header: &str,
        is_reply: bool,
        enabled: bool,
    ) -> bool {
        let (now_ms, day_key) = now_ms_and_day();
        self.should_collapse_at(
            chat_id,
            topic_id,
            sender_id,
            sender_header,
            is_reply,
            enabled,
            now_ms,
            day_key,
        )
    }

    /// Returns true if the last Bot-delivered message in `(chat_id, topic_id)` was a
    /// 1-on-1 Bot-side self message (`self_fallback`), meaning the next peer message must
    /// display the peer's name header to establish a clear speaker boundary.
    pub fn last_was_self_fallback(&self, chat_id: i64, topic_id: Option<i64>) -> bool {
        let Ok(map) = self.entries.lock() else {
            return false;
        };
        map.get(&lane_key(chat_id, topic_id))
            .is_some_and(|e| e.is_self_fallback)
    }

    /// Records the delivered sender as the active streak head for `(chat_id, topic_id)`.
    pub fn record_at(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        sender_id: &str,
        sender_header: &str,
        now_ms: i64,
        day_key: (i32, u32, u32),
    ) {
        self.record_at_with_self_fallback(
            chat_id,
            topic_id,
            sender_id,
            sender_header,
            false,
            now_ms,
            day_key,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_at_with_self_fallback(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        sender_id: &str,
        sender_header: &str,
        is_self_fallback: bool,
        now_ms: i64,
        day_key: (i32, u32, u32),
    ) {
        let Ok(mut map) = self.entries.lock() else {
            return;
        };
        let key = lane_key(chat_id, topic_id);
        let header = sender_header.trim();
        let sender_key = normalize_sender_key(sender_id, header);
        if header.is_empty() || sender_key.is_empty() {
            map.remove(&key);
            return;
        }
        let next_seq = map.values().map(|e| e.seq).max().unwrap_or(0).wrapping_add(1);
        map.insert(
            key,
            StreakEntry {
                sender_key,
                sender_header: header.to_string(),
                is_self_fallback,
                timestamp_ms: now_ms,
                day_key,
                seq: next_seq,
            },
        );
        while map.len() > self.max_lanes {
            if let Some(oldest_key) = map.iter().min_by_key(|(_, v)| v.seq).map(|(k, _)| *k) {
                map.remove(&oldest_key);
            } else {
                break;
            }
        }
    }

    pub fn record(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        sender_id: &str,
        sender_header: &str,
    ) {
        let (now_ms, day_key) = now_ms_and_day();
        self.record_at_with_self_fallback(
            chat_id,
            topic_id,
            sender_id,
            sender_header,
            false,
            now_ms,
            day_key,
        );
    }

    pub fn record_with_self_fallback(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        sender_id: &str,
        sender_header: &str,
        is_self_fallback: bool,
    ) {
        let (now_ms, day_key) = now_ms_and_day();
        self.record_at_with_self_fallback(
            chat_id,
            topic_id,
            sender_id,
            sender_header,
            is_self_fallback,
            now_ms,
            day_key,
        );
    }

    /// Explicitly resets the streak for a chat/topic (e.g. when a user sends a message
    /// from Telegram, or a sticker/card/location/system notice interrupts the stream).
    pub fn reset(&self, chat_id: i64, topic_id: Option<i64>) {
        if let Ok(mut map) = self.entries.lock() {
            map.remove(&lane_key(chat_id, topic_id));
        }
    }

    pub fn clear(&self) {
        if let Ok(mut map) = self.entries.lock() {
            map.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapses_same_sender_and_respects_header_reply_day_and_window() {
        let streak = TelegramSenderStreak::new(Duration::from_secs(60));
        let day1 = (2026, 12, 12);
        let day2 = (2026, 12, 13);
        let h_a = r#"<a href="https://wx.invalid">Alice</a>"#;
        let h_a2 = r#"<a href="https://wx.invalid">Alice (Renamed)</a>"#;
        let h_b = r#"<a href="https://wx.invalid">Bob</a>"#;

        assert!(!streak.should_collapse_at(-100, None, "wx_a", h_a, false, true, 1000, day1));
        streak.record_at(-100, None, "wx_a", h_a, 1000, day1);
        assert!(streak.should_collapse_at(-100, None, "wx_a", h_a, false, true, 20_000, day1));

        // Reply never collapses, but keeps streak head when re-recorded
        assert!(!streak.should_collapse_at(-100, None, "wx_a", h_a, true, true, 25_000, day1));
        streak.record_at(-100, None, "wx_a", h_a, 25_000, day1);
        assert!(streak.should_collapse_at(-100, None, "wx_a", h_a, false, true, 30_000, day1));

        // Display name change breaks collapse
        assert!(!streak.should_collapse_at(-100, None, "wx_a", h_a2, false, true, 31_000, day1));

        // Calendar day rollover breaks collapse even within 60s
        assert!(!streak.should_collapse_at(-100, None, "wx_a", h_a, false, true, 32_000, day2));

        // Window expiry breaks collapse
        assert!(!streak.should_collapse_at(-100, None, "wx_a", h_a, false, true, 90_000, day1));

        // Different sender breaks collapse
        assert!(!streak.should_collapse_at(-100, None, "wx_b", h_b, false, true, 30_000, day1));

        // Disabled toggle never collapses
        assert!(!streak.should_collapse_at(-100, None, "wx_a", h_a, false, false, 30_000, day1));

        // Explicit reset clears streak
        streak.reset(-100, None);
        assert!(!streak.should_collapse_at(-100, None, "wx_a", h_a, false, true, 30_000, day1));
    }
}

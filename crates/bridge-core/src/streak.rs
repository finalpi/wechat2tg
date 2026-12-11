use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Tracks consecutive same-sender messages per Telegram `(chat_id, topic_id)` so repeated
/// messages from the same WeChat group sender collapse their sender header, matching
/// Telegram's native grouping behavior (`v6.1.2-dev.41`).
pub struct TelegramSenderStreak {
    window: Duration,
    entries: Mutex<HashMap<(i64, Option<i64>), StreakEntry>>,
}

#[derive(Debug, Clone)]
struct StreakEntry {
    sender_key: String,
    at: Instant,
}

impl Default for TelegramSenderStreak {
    fn default() -> Self {
        Self::new(Duration::from_secs(300))
    }
}

impl TelegramSenderStreak {
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Evaluates whether the sender prefix should be omitted at send-time and records
    /// the current sender as the active streak head.
    ///
    /// Returns `true` when `enabled` is true, `collapsible` is true (e.g. non-reply,
    /// non-system group message), `sender_key` matches the previous message in the same
    /// `(chat_id, topic_id)` within `window`.
    pub fn should_collapse(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        sender_key: &str,
        enabled: bool,
        collapsible: bool,
    ) -> bool {
        let Ok(mut map) = self.entries.lock() else {
            return false;
        };
        let key = (chat_id, topic_id);
        let now = Instant::now();
        if sender_key.is_empty() {
            map.remove(&key);
            return false;
        }
        let collapsed = if enabled && collapsible {
            map.get(&key)
                .is_some_and(|prev| {
                    prev.sender_key == sender_key
                        && now.saturating_duration_since(prev.at) <= self.window
                })
        } else {
            false
        };
        map.insert(
            key,
            StreakEntry {
                sender_key: sender_key.to_string(),
                at: now,
            },
        );
        collapsed
    }

    /// Explicitly resets the streak for a chat/topic (e.g. when a user sends a message
    /// from Telegram, or a system/card/reply message interrupts the visual stream).
    pub fn reset(&self, chat_id: i64, topic_id: Option<i64>) {
        if let Ok(mut map) = self.entries.lock() {
            map.remove(&(chat_id, topic_id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapses_consecutive_same_sender_and_resets_on_change_or_reply() {
        let streak = TelegramSenderStreak::new(Duration::from_secs(60));
        assert!(!streak.should_collapse(-100, None, "alice", true, true));
        assert!(streak.should_collapse(-100, None, "alice", true, true));
        // Reply message interrupts collapsing, while keeping alice as head
        assert!(!streak.should_collapse(-100, None, "alice", true, false));
        assert!(streak.should_collapse(-100, None, "alice", true, true));
        // Different sender shows header again
        assert!(!streak.should_collapse(-100, None, "bob", true, true));
        assert!(streak.should_collapse(-100, None, "bob", true, true));
        // Disabled toggle always shows header
        assert!(!streak.should_collapse(-100, None, "bob", false, true));
        // Reset forces next header to show
        streak.reset(-100, None);
        assert!(!streak.should_collapse(-100, None, "bob", true, true));
    }
}

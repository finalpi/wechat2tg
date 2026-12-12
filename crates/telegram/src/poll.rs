use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

const DEADLINE: u64 = 85000;
const STALE_MS: u64 = 90000;
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(super) struct PollHealth {
    started_at: u64,
    start: Option<u64>,
    success: Option<u64>,
    failure: Option<u64>,
    error: Option<&'static str>,
    elapsed: Option<u64>,
    failures: u32,
    running: bool,
}

impl Default for PollHealth {
    fn default() -> Self {
        Self {
            started_at: now(),
            start: None,
            success: None,
            failure: None,
            error: None,
            elapsed: None,
            failures: 0,
            running: false,
        }
    }
}

impl PollHealth {
    fn report(&self, time: u64) -> Value {
        let progress_at = self.success.unwrap_or(0).max(self.started_at);
        let stalled = self.failures == 0 && time.saturating_sub(progress_at) >= STALE_MS;
        let state = if self.failures > 0 {
            "retrying"
        } else if stalled {
            "stalled"
        } else if self.success.is_some() {
            "healthy"
        } else {
            "starting"
        };
        json!({"state":state,"healthy":state=="healthy","inFlight":self.running,"lastAttemptAt":self.start,
            "lastSuccessAt":self.success,"lastFailureAt":self.failure,"lastError":self.error,
            "consecutiveFailures":self.failures,"lastDurationMs":self.elapsed,"requestTimeoutMs":DEADLINE})
    }
}
impl TelegramClient {
    pub fn polling_health(&self) -> Value {
        self.health
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .report(now())
    }
    pub async fn get_updates(
        &self,
        offset: i64,
        timeout_secs: u64,
    ) -> Result<Vec<TgUpdate>, TelegramError> {
        let start = now();
        {
            let mut state = self.health.lock().unwrap_or_else(|e| e.into_inner());
            if state.started_at == 0 {
                state.started_at = start;
            }
            state.running = true;
            state.start = Some(start);
        }
        let result = tokio::time::timeout(
            Duration::from_millis(DEADLINE),
            self.poll(offset, timeout_secs),
        )
        .await
        .unwrap_or_else(|_| {
            Err(TelegramError::Transport(
                "getUpdates deadline exceeded".into(),
            ))
        });
        let end = now();
        let mut state = self.health.lock().unwrap_or_else(|e| e.into_inner());
        state.running = false;
        state.elapsed = Some(end.saturating_sub(start));
        match &result {
            Ok(_) => {
                state.success = Some(end);
                state.error = None;
                state.failures = 0;
            }
            Err(err) => {
                state.failure = Some(end);
                state.failures = state.failures.saturating_add(1);
                state.error = Some(match err {
                    TelegramError::Api { code: 409, .. } => "conflict",
                    TelegramError::Api { code: 401, .. } => "unauthorized",
                    TelegramError::RateLimited { .. } => "rateLimited",
                    TelegramError::Transport(_) | TelegramError::NotConnected(_) => "network",
                    _ => "telegram",
                });
            }
        }
        result
    }
}
#[test]
fn reports_stalled_poll_without_exposing_errors() {
    let mut h = PollHealth {
        started_at: 1,
        ..Default::default()
    };
    assert_eq!(h.report(1)["state"], "starting");
    h.start = Some(1);
    h.running = true;
    assert_eq!(h.report(90001)["state"], "stalled");
    h.running = false;
    // Still stalled even when no request is in-flight if progress has exceeded 90s.
    assert_eq!(h.report(90002)["state"], "stalled");
    h.failures = 1;
    assert_eq!(h.report(90003)["state"], "retrying");
}

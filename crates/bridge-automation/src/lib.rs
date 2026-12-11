use anyhow::{Result, bail};
use bridge_core::parse_solitaire;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;

const FORBIDDEN_STATE_KEYS: &[&str] = &["__proto__", "constructor", "prototype"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationRule {
    pub id: String,
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Optional target conversation wxid filter (`None` or empty = all conversations).
    #[serde(default)]
    pub conversation_wxid: Option<String>,
    /// Optional sender wxid filter.
    #[serde(default)]
    pub sender_wxid: Option<String>,
    /// Trigger kind: `"keyword"` | `"prefix"` | `"solitaire"`.
    #[serde(default = "default_trigger_kind")]
    pub trigger_kind: String,
    /// Keyword / prefix / solitaire title pattern.
    #[serde(default)]
    pub pattern: String,
    /// Reply template (`{{sender}}`, `{{text}}`, `{{solitaire_title}}`).
    #[serde(default)]
    pub reply_template: String,
    /// Minimum seconds between triggers per rule+conversation.
    #[serde(default = "default_cooldown")]
    pub cooldown_secs: i64,
}

fn default_true() -> bool {
    true
}
fn default_trigger_kind() -> String {
    "keyword".into()
}
fn default_cooldown() -> i64 {
    10
}

#[derive(Debug, Clone)]
pub struct AutomationEvent {
    pub event_id: String,
    pub conversation_wxid: String,
    pub sender_wxid: String,
    pub sender_name: String,
    pub text: String,
    pub is_self: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomationAction {
    pub rule_id: String,
    pub target_wxid: String,
    pub reply_text: String,
}

/// Safe, Telegram-independent automation engine compatible with `v6` `app_settings['automations']`.
/// Guards against duplicate event claims, cooldown storms, and prototype-pollution state keys.
pub struct AutomationEngine {
    rules: Mutex<Vec<AutomationRule>>,
    claimed_events: Mutex<HashMap<String, i64>>,
    cooldowns: Mutex<HashMap<(String, String), i64>>,
    kv_state: Mutex<HashMap<String, Value>>,
}

impl Default for AutomationEngine {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl AutomationEngine {
    pub fn new(rules: Vec<AutomationRule>) -> Self {
        Self {
            rules: Mutex::new(rules),
            claimed_events: Mutex::new(HashMap::new()),
            cooldowns: Mutex::new(HashMap::new()),
            kv_state: Mutex::new(HashMap::new()),
        }
    }

    pub fn load_rules_json(&self, raw: &str) -> Result<usize> {
        let parsed: Vec<AutomationRule> = serde_json::from_str(raw)?;
        let count = parsed.len();
        if let Ok(mut guard) = self.rules.lock() {
            *guard = parsed;
        }
        Ok(count)
    }

    pub fn list_rules(&self) -> Vec<AutomationRule> {
        self.rules.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn set_rules(&self, rules: Vec<AutomationRule>) {
        if let Ok(mut g) = self.rules.lock() {
            *g = rules;
        }
    }

    /// Sets a host-scoped rule state key while rejecting forbidden prototype keys.
    pub fn set_state(&self, key: &str, value: Value) -> Result<()> {
        if key.trim().is_empty() || FORBIDDEN_STATE_KEYS.contains(&key.trim()) {
            bail!("forbidden automation state key: {key}");
        }
        if let Ok(mut guard) = self.kv_state.lock() {
            guard.insert(key.trim().to_string(), value);
        }
        Ok(())
    }

    pub fn get_state(&self, key: &str) -> Option<Value> {
        if FORBIDDEN_STATE_KEYS.contains(&key.trim()) {
            return None;
        }
        self.kv_state.lock().ok()?.get(key.trim()).cloned()
    }

    /// Evaluates an inbound WeChat message against enabled rules and returns actions to execute.
    pub fn evaluate(&self, ev: &AutomationEvent) -> Vec<AutomationAction> {
        if ev.is_self || ev.text.trim().is_empty() {
            return Vec::new();
        }
        let now = Utc::now().timestamp();
        // Prune expired claims (> 10 min) and guard against duplicate delivery of the same event.
        if let Ok(mut claims) = self.claimed_events.lock() {
            claims.retain(|_, ts| now - *ts <= 600);
            if !ev.event_id.is_empty() && claims.contains_key(&ev.event_id) {
                return Vec::new();
            }
            if !ev.event_id.is_empty() {
                claims.insert(ev.event_id.clone(), now);
            }
        }

        let rules = self.list_rules();
        let mut actions = Vec::new();

        for rule in rules {
            if !rule.enabled || rule.reply_template.trim().is_empty() {
                continue;
            }
            if let Some(conv) = rule.conversation_wxid.as_deref().filter(|s| !s.is_empty())
                && conv != ev.conversation_wxid
            {
                continue;
            }
            if let Some(sender) = rule.sender_wxid.as_deref().filter(|s| !s.is_empty())
                && sender != ev.sender_wxid
            {
                continue;
            }

            let mut solitaire_title = String::new();
            let matched = match rule.trigger_kind.as_str() {
                "prefix" => !rule.pattern.is_empty() && ev.text.trim().starts_with(&rule.pattern),
                "solitaire" => {
                    if let Some(sol) = parse_solitaire(&ev.text) {
                        solitaire_title = sol.title.clone();
                        rule.pattern.is_empty() || sol.title.contains(&rule.pattern)
                    } else {
                        false
                    }
                }
                _ => !rule.pattern.is_empty() && ev.text.contains(&rule.pattern),
            };
            if !matched {
                continue;
            }

            let cd_key = (rule.id.clone(), ev.conversation_wxid.clone());
            if let Ok(mut cds) = self.cooldowns.lock() {
                if let Some(&last) = cds.get(&cd_key)
                    && now - last < rule.cooldown_secs.max(0)
                {
                    continue;
                }
                cds.insert(cd_key, now);
            }

            let reply = rule
                .reply_template
                .replace("{{sender}}", &ev.sender_name)
                .replace("{{text}}", ev.text.trim())
                .replace("{{solitaire_title}}", &solitaire_title);
            actions.push(AutomationAction {
                rule_id: rule.id,
                target_wxid: ev.conversation_wxid.clone(),
                reply_text: reply,
            });
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_forbidden_keys_deduplicates_events_and_matches_solitaire() {
        let engine = AutomationEngine::new(vec![
            AutomationRule {
                id: "r1".into(),
                name: "ping".into(),
                enabled: true,
                conversation_wxid: None,
                sender_wxid: None,
                trigger_kind: "keyword".into(),
                pattern: "报数".into(),
                reply_template: "收到 {{sender}}".into(),
                cooldown_secs: 60,
            },
            AutomationRule {
                id: "r2".into(),
                name: "sol".into(),
                enabled: true,
                conversation_wxid: None,
                sender_wxid: None,
                trigger_kind: "solitaire".into(),
                pattern: "聚餐".into(),
                reply_template: "接龙主题：{{solitaire_title}}".into(),
                cooldown_secs: 0,
            },
        ]);

        assert!(engine.set_state("__proto__", Value::Bool(true)).is_err());
        assert!(engine.set_state("constructor", Value::Bool(true)).is_err());
        assert!(engine.set_state("count", Value::from(1)).is_ok());

        let ev = AutomationEvent {
            event_id: "m1".into(),
            conversation_wxid: "room@chatroom".into(),
            sender_wxid: "wx_a".into(),
            sender_name: "Alice".into(),
            text: "大家报数".into(),
            is_self: false,
        };
        let a1 = engine.evaluate(&ev);
        assert_eq!(a1.len(), 1);
        assert_eq!(a1[0].reply_text, "收到 Alice");
        // Duplicate event_id is ignored
        assert!(engine.evaluate(&ev).is_empty());

        let sol_ev = AutomationEvent {
            event_id: "m2".into(),
            conversation_wxid: "room@chatroom".into(),
            sender_wxid: "wx_b".into(),
            sender_name: "Bob".into(),
            text: "#接龙\n周五聚餐报名\n\n1. Bob".into(),
            is_self: false,
        };
        let a2 = engine.evaluate(&sol_ev);
        assert_eq!(a2.len(), 1);
        assert_eq!(a2[0].reply_text, "接龙主题：周五聚餐报名");
    }
}

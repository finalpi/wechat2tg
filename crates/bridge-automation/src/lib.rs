use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

const FORBIDDEN_STATE_KEYS: &[&str] = &["__proto__", "constructor", "prototype"];
const MAX_STATE_BYTES: usize = 16 * 1024 * 1024;
const SANDBOX_MEMORY_LIMIT: usize = 16 * 1024 * 1024;
const SANDBOX_STACK_LIMIT: usize = 256 * 1024;
const SANDBOX_TIMEOUT: Duration = Duration::from_millis(500);

pub const AUTOMATION_TEMPLATE_SOLITAIRE: &str = r#"// Preview first. The host deduplicates account/group/round across rules and restarts.
export default async function handler(event, api, params) {
  if (event.type !== 'solitaire.received' || !event.solitaire) return
  const title = event.solitaire.title || ''
  if (params.keyword && !title.includes(params.keyword)) return
  if (!event.solitaire.id) {
    api.log('缺少稳定接龙标识，停止自动报名')
    return
  }
  const entry = String(params.entry || '').trim()
  await api.solitaire.join({solitaireId: event.solitaire.id, ...(entry ? {entry} : {})})
}"#;

pub const AUTOMATION_TEMPLATE_REPLY: &str = r#"export default async function handler(event, api, params) {
  if (event.type !== 'message.received' || event.self) return
  const keyword = String(params.keyword || '').trim()
  const reply = String(params.reply || '').trim()
  if (!keyword || !reply) return
  if (String(event.text || '').includes(keyword)) {
    await api.replyText(reply)
  }
}"#;

pub const AUTOMATION_AI_PROMPT: &str = "请编写一个 ES Module 群消息自动化函数：\n\
export default async function handler(event, api, params) { ... }\n\
可用接口：\n\
- event: { source: 'wechat'|'telegram', accountId, groupId, topicId?, id, type: 'message.received'|'solitaire.received', text, sender: { id, name }, timestamp, self, solitaire?: { id?, title, messageId, entryCount? } }\n\
- api.log(msg), api.replyText(text), api.sendText(scope, text), api.solitaire.join({ solitaireId, entry? }), api.solitaire.create({ title, entry, tail? }), api.state.get(k), api.state.set(k, v)\n\
严禁访问文件系统、网络、环境变量或外部 npm 包。只返回纯 JavaScript 代码。\n\n用户需求：\n";

// -----------------------------------------------------------------------------
// Exact `v6` `automations.json` compatible schema
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct V6Scope {
    pub source: String,
    #[serde(rename = "accountId")]
    pub account_id: String,
    #[serde(rename = "groupId")]
    pub group_id: String,
    #[serde(rename = "topicId", default, skip_serializing_if = "Option::is_none")]
    pub topic_id: Option<String>,
}

impl V6Scope {
    pub fn key(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.source,
            self.account_id,
            self.group_id,
            self.topic_id.as_deref().unwrap_or("")
        )
    }

    pub fn is_complete(&self) -> bool {
        matches!(self.source.as_str(), "wechat" | "telegram")
            && !self.account_id.trim().is_empty()
            && !self.group_id.trim().is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct V6ScriptVersion {
    pub version: i64,
    pub source: String,
    #[serde(rename = "createdAt", alias = "publishedAt", alias = "time", default)]
    pub published_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct V6Script {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub draft: String,
    #[serde(default)]
    pub versions: Vec<V6ScriptVersion>,
    #[serde(rename = "createdAt", default)]
    pub created_at: i64,
    #[serde(rename = "updatedAt", default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyCounter {
    pub day: String,
    pub count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct V6Rule {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(rename = "scriptId")]
    pub script_id: String,
    #[serde(default)]
    pub version: i64,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_preview")]
    pub mode: String,
    #[serde(default)]
    pub scopes: Vec<V6Scope>,
    #[serde(default)]
    pub targets: Vec<V6Scope>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default = "default_all")]
    pub trigger: String,
    #[serde(default)]
    pub keyword: String,
    #[serde(default)]
    pub senders: Vec<String>,
    #[serde(default = "default_empty_obj")]
    pub params: Value,
    #[serde(rename = "cooldownSeconds", default = "default_cooldown_u64")]
    pub cooldown_seconds: u64,
    #[serde(rename = "maxActionsPerDay", default = "default_max_actions")]
    pub max_actions_per_day: u32,
    #[serde(default)]
    pub failures: u32,
    #[serde(rename = "lastRun", default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily: Option<DailyCounter>,
}

fn default_preview() -> String {
    "preview".into()
}
fn default_all() -> String {
    "all".into()
}
fn default_empty_obj() -> Value {
    json!({})
}
fn default_cooldown_u64() -> u64 {
    10
}
fn default_max_actions() -> u32 {
    20
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct V6Sender {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct V6SolitaireInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub title: String,
    #[serde(rename = "messageId")]
    pub message_id: String,
    #[serde(rename = "entryCount", default, skip_serializing_if = "Option::is_none")]
    pub entry_count: Option<usize>,
    #[serde(default, skip_serializing)]
    pub joined: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct V6Event {
    pub id: String,
    pub source: String,
    #[serde(rename = "accountId")]
    pub account_id: String,
    #[serde(rename = "groupId")]
    pub group_id: String,
    #[serde(rename = "topicId", default, skip_serializing_if = "Option::is_none")]
    pub topic_id: Option<String>,
    #[serde(rename = "type")]
    pub event_type: String,
    pub text: String,
    pub sender: V6Sender,
    pub timestamp: i64,
    #[serde(rename = "self", default)]
    pub is_self: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solitaire: Option<V6SolitaireInfo>,
}

impl V6Event {
    pub fn scope_key(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.source,
            self.account_id,
            self.group_id,
            self.topic_id.as_deref().unwrap_or("")
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind")]
pub enum PlannedAction {
    #[serde(rename = "reply")]
    Reply { text: String },
    #[serde(rename = "send")]
    Send { target: V6Scope, text: String },
    #[serde(rename = "solitaire.join")]
    SolitaireJoin {
        #[serde(rename = "solitaireId")]
        solitaire_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry: Option<String>,
    },
    #[serde(rename = "solitaire.create")]
    SolitaireCreate {
        title: String,
        entry: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tail: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct V6Run {
    pub id: String,
    #[serde(rename = "ruleId")]
    pub rule_id: String,
    #[serde(rename = "ruleName")]
    pub rule_name: String,
    pub time: i64,
    pub mode: String,
    pub status: String,
    pub event: V6Event,
    #[serde(default)]
    pub actions: Vec<PlannedAction>,
    #[serde(default)]
    pub logs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaimEntry {
    pub status: String,
    pub time: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationStateFile {
    #[serde(default = "default_format")]
    pub format: u32,
    #[serde(default)]
    pub scripts: Vec<V6Script>,
    #[serde(default)]
    pub rules: Vec<V6Rule>,
    #[serde(default)]
    pub runs: Vec<V6Run>,
    #[serde(default)]
    pub samples: Vec<V6Event>,
    #[serde(default)]
    pub claims: HashMap<String, ClaimEntry>,
    #[serde(default)]
    pub values: HashMap<String, Value>,
}

fn default_format() -> u32 {
    1
}

impl Default for AutomationStateFile {
    fn default() -> Self {
        Self {
            format: 1,
            scripts: Vec::new(),
            rules: Vec::new(),
            runs: Vec::new(),
            samples: Vec::new(),
            claims: HashMap::new(),
            values: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionOutcome {
    Success,
    Rejected(String),
    Unknown,
}

#[async_trait]
pub trait AutomationExecutor: Send + Sync {
    async fn execute(
        &self,
        action: &PlannedAction,
        event: &V6Event,
        request_id: &str,
    ) -> ActionOutcome;

    /// Verifies that a live rule's source or target scope is currently available and bound to
    /// the active account (`v6:src/automation/engine.ts:140-165`).
    async fn verify_scope(&self, _scope: &V6Scope) -> bool {
        true
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxOutput {
    pub actions: Vec<PlannedAction>,
    pub logs: Vec<String>,
    pub state: Value,
}

// -----------------------------------------------------------------------------
// Sandboxed QuickJS Executor (`export default async function handler(event, api, params)`)
// -----------------------------------------------------------------------------

/// Detects top-level ESM `export` keywords after stripping JS line/block comments and string
/// literals so comments like `// export` or strings containing `"export"` do not misroute a
/// script into QuickJS module evaluation.
fn has_esm_export(source: &str) -> bool {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut cleaned = String::with_capacity(len);
    let mut i = 0;
    while i < len {
        match bytes[i] {
            b'/' if i + 1 < len && bytes[i + 1] == b'/' => {
                i += 2;
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
                cleaned.push(' ');
            }
            b'/' if i + 1 < len && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(len);
                cleaned.push(' ');
            }
            q @ (b'\'' | b'"' | b'`') => {
                i += 1;
                while i < len {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(len);
                        continue;
                    }
                    if bytes[i] == q {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                cleaned.push(' ');
            }
            _ => {
                if let Some(ch) = source[i..].chars().next() {
                    cleaned.push(ch);
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
        }
    }
    let cb = cleaned.as_bytes();
    let mut pos = 0;
    while let Some(rel) = cleaned[pos..].find("export") {
        let start = pos + rel;
        let end = start + 6;
        let left_ok = start == 0 || !(cb[start - 1].is_ascii_alphanumeric() || matches!(cb[start - 1], b'_' | b'$'));
        let right_ok = end == cb.len() || !(cb[end].is_ascii_alphanumeric() || matches!(cb[end], b'_' | b'$'));
        if left_ok && right_ok {
            return true;
        }
        pos = end;
    }
    false
}

/// Transforms an ES module default export handler into a callable JS expression,
/// handling leading comments/whitespace, `export default ...`, and `export const/function`.
fn strip_export_default(source: &str) -> String {
    let mut out = String::with_capacity(source.len() + 64);
    let mut replaced = false;
    let mut in_block_comment = false;
    for line in source.lines() {
        let trimmed = line.trim_start();
        if in_block_comment {
            out.push_str(line);
            out.push('\n');
            if trimmed.contains("*/") {
                in_block_comment = false;
            }
            continue;
        }
        if trimmed.starts_with("/*") && !trimmed.contains("*/") {
            in_block_comment = true;
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if !replaced {
            // Strip optional inline block comment prefix on the same line, e.g. `/* ... */ export default ...`
            let code_part = if let Some(after) = trimmed.strip_prefix("/*")
                && let Some(end) = after.find("*/")
            {
                after[end + 2..].trim_start()
            } else {
                trimmed
            };
            if let Some(rest) = code_part.strip_prefix("export default ") {
                out.push_str("const __handler = ");
                out.push_str(rest);
                out.push('\n');
                replaced = true;
                continue;
            }
            if let Some(rest) = code_part
                .strip_prefix("export async function ")
                .or_else(|| code_part.strip_prefix("export function "))
                .or_else(|| code_part.strip_prefix("export const "))
                .or_else(|| code_part.strip_prefix("export let "))
            {
                let prefix = if code_part.starts_with("export async function ") {
                    "async function "
                } else if code_part.starts_with("export function ") {
                    "function "
                } else if code_part.starts_with("export const ") {
                    "const "
                } else {
                    "let "
                };
                out.push_str(prefix);
                out.push_str(rest);
                out.push('\n');
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    if !replaced {
        // Fallback: if user wrote `async function handler(...)` without `export default`
        out.push_str("\nconst __handler = typeof handler === 'function' ? handler : null;\n");
    }
    out
}

fn format_qjs_err(ctx: &rquickjs::Ctx<'_>, e: rquickjs::Error) -> anyhow::Error {
    let detail = ctx.catch();
    if let Some(exc) = detail.as_exception() {
        anyhow!(
            "scriptError: {}",
            exc.message().unwrap_or_else(|| e.to_string())
        )
    } else {
        anyhow!("scriptError: {e}")
    }
}

/// Runs a user-supplied automation JS script inside a fresh, strictly sandboxed QuickJS VM
/// (16 MiB memory cap, 256 KiB stack cap, 500ms wall-clock deadline, zero fs/net/env/process globals,
/// native QuickJS ES Module loading with imports disabled).
pub fn run_js_sandbox(
    source: &str,
    event: &V6Event,
    params: &Value,
    permissions: &[String],
    initial_state: &Value,
) -> Result<SandboxOutput> {
    if source.len() > 20 * 1024 {
        bail!("scriptTooLarge");
    }
    let runtime = rquickjs::Runtime::new().context("failed to init QuickJS runtime")?;
    runtime.set_memory_limit(SANDBOX_MEMORY_LIMIT);
    runtime.set_max_stack_size(SANDBOX_STACK_LIMIT);
    let started = Instant::now();
    runtime.set_interrupt_handler(Some(Box::new(move || started.elapsed() > SANDBOX_TIMEOUT)));

    let context = rquickjs::Context::full(&runtime).context("failed to init QuickJS context")?;
    let event_json = serde_json::to_string(event)?;
    let params_json = serde_json::to_string(params)?;
    let perms_json = serde_json::to_string(permissions)?;
    let empty_obj = json!({});
    let state_json = serde_json::to_string(if initial_state.is_object() {
        initial_state
    } else {
        &empty_obj
    })?;

    let bootstrap = format!(
        r#"(function() {{
  "use strict";
  function __deepFreeze(obj) {{
    if (!obj || typeof obj !== 'object') return obj;
    Object.freeze(obj);
    for (const k of Object.keys(obj)) {{
      const v = obj[k];
      if (v && typeof v === 'object' && !Object.isFrozen(v)) __deepFreeze(v);
    }}
    return obj;
  }}
  const __event = __deepFreeze({event_json});
  const __params = __deepFreeze({params_json});
  const __perms = new Set({perms_json});
  const __state = Object.assign(Object.create(null), {state_json});
  const __forbidden = new Set(['__proto__', 'constructor', 'prototype']);
  const __actions = [];
  const __logs = [];
  function __requirePerm(p) {{
    if (!__perms.has(p)) throw new Error('permissionDenied:' + p);
  }}
  function __pushAction(a) {{
    if (__actions.length >= 5) throw new Error('tooManyActions');
    __actions.push(a);
  }}
  const __api = Object.freeze({{
    log(...args) {{
      if (__logs.length >= 20) throw new Error('tooManyLogs');
      __logs.push(args.map(v => typeof v === 'string' ? v : JSON.stringify(v)).join(' ').slice(0, 500));
    }},
    reply(text) {{
      __requirePerm('reply');
      const s = String(text ?? '').trim();
      if (!s || s.length > 4000) throw new Error('invalidReplyText');
      __pushAction({{ kind: 'reply', text: s }});
      return Promise.resolve({{ planned: true }});
    }},
    replyText(text) {{
      return __api.reply(text);
    }},
    send(target, text) {{
      __requirePerm('send');
      const s = String(text ?? '').trim();
      if (!target || typeof target !== 'object' || !s || s.length > 4000) throw new Error('invalidSendArgs');
      __pushAction({{ kind: 'send', target: {{
        source: String(target.source || ''),
        accountId: String(target.accountId || ''),
        groupId: String(target.groupId || ''),
        ...(target.topicId ? {{ topicId: String(target.topicId) }} : {{}}),
      }}, text: s }});
      return Promise.resolve({{ planned: true }});
    }},
    sendText(target, text) {{
      return __api.send(target, text);
    }},
    solitaire: Object.freeze({{
      async join(arg) {{
        __requirePerm('solitaire.join');
        if (!arg || typeof arg !== 'object') throw new Error('missingSolitaireId');
        const solitaireId = typeof arg.solitaireId === 'string' ? arg.solitaireId.trim() : '';
        if (!solitaireId || solitaireId.length > 200) throw new Error('missingSolitaireId');
        let entry = undefined;
        if (arg.entry !== undefined && arg.entry !== null) {{
          if (typeof arg.entry !== 'string') throw new Error('invalidSolitaireEntry');
          const e = arg.entry.trim();
          if (!e || e.length > 4000) throw new Error('invalidSolitaireEntry');
          entry = e;
        }}
        __pushAction({{ kind: 'solitaire.join', solitaireId, ...(entry !== undefined ? {{ entry }} : {{}}) }});
        return {{ planned: true }};
      }},
      async create(argOrTitle, maybeEntry, maybeTail) {{
        __requirePerm('solitaire.create');
        let title = '', entry = '', tail = undefined;
        if (argOrTitle && typeof argOrTitle === 'object') {{
          title = String(argOrTitle.title || '').trim();
          entry = String(argOrTitle.entry || '').trim();
          if (argOrTitle.tail !== undefined && argOrTitle.tail !== null) {{
            if (typeof argOrTitle.tail !== 'string') throw new Error('invalidSolitaireCreate');
            tail = argOrTitle.tail.trim();
          }}
        }} else {{
          title = String(argOrTitle || '').trim();
          entry = String(maybeEntry || '').trim();
          if (maybeTail !== undefined && maybeTail !== null) {{
            if (typeof maybeTail !== 'string') throw new Error('invalidSolitaireCreate');
            tail = maybeTail.trim();
          }}
        }}
        if (!title || title.length > 500 || !entry || entry.length > 4000 || (tail !== undefined && tail.length > 500)) {{
          throw new Error('invalidSolitaireCreate');
        }}
        __pushAction({{ kind: 'solitaire.create', title, entry, ...(tail ? {{ tail }} : {{}}) }});
        return {{ planned: true }};
      }},
    }}),
    state: Object.freeze({{
      get(key) {{
        __requirePerm('state');
        if (typeof key !== 'string') throw new Error('invalidStateKey');
        const k = key.trim();
        if (!k || k.length > 100 || __forbidden.has(k)) throw new Error('invalidStateKey');
        const v = __state[k];
        return v === undefined ? undefined : JSON.parse(JSON.stringify(v));
      }},
      set(key, value) {{
        __requirePerm('state');
        if (typeof key !== 'string') throw new Error('invalidStateKey');
        const k = key.trim();
        if (!k || k.length > 100 || __forbidden.has(k)) throw new Error('invalidStateKey');
        __state[k] = value === undefined ? null : JSON.parse(JSON.stringify(value));
      }},
    }}),
  }});

  let __done = false;
  let __err = null;
  let __out = null;
  Object.defineProperty(globalThis, '__automation_collect', {{
    value: () => ({{ done: __done, err: __err, out: __out }}),
    configurable: false,
    writable: false,
  }});
  Object.defineProperty(globalThis, '__automation_run', {{
    value: (handler) => {{
      if (typeof handler !== 'function') {{
        throw new Error('missingDefaultExportHandler');
      }}
      Promise.resolve(handler(__event, __api, __params)).then(
        () => {{
          const plainState = {{}};
          for (const k of Object.keys(__state)) {{
            if (!__forbidden.has(k)) plainState[k] = __state[k];
          }}
          __out = JSON.stringify({{
            actions: __actions,
            logs: __logs,
            state: plainState,
          }});
          __done = true;
        }},
        (err) => {{
          __err = String(err && err.message ? err.message : err);
          __done = true;
        }}
      );
    }},
    configurable: false,
    writable: false,
  }});
}})();"#
    );

    let out_json: String = context.with(|ctx| -> Result<String> {
        ctx.eval::<(), _>(bootstrap.as_bytes())
            .map_err(|e| format_qjs_err(&ctx, e))?;
        let handler: rquickjs::Function = if has_esm_export(source) {
            let module = rquickjs::Module::declare(ctx.clone(), "user-script.mjs", source.as_bytes())
                .map_err(|e| format_qjs_err(&ctx, e))?;
            let (evaluated, eval_promise) = module.eval().map_err(|e| format_qjs_err(&ctx, e))?;
            ctx.drain_jobs()
                .map_err(|e| anyhow!("scriptPromiseError: {e}"))?;
            eval_promise
                .finish::<rquickjs::Value>()
                .map_err(|e| format_qjs_err(&ctx, e))?;
            evaluated
                .get("default")
                .map_err(|_| anyhow!("missingDefaultExportHandler"))?
        } else {
            let handler_code = strip_export_default(source);
            let factory_body = format!(
                "\"use strict\";\n{handler_code}\nreturn (typeof __handler === 'function') ? __handler : null;"
            );
            let factory_body_json = serde_json::to_string(&factory_body)?;
            ctx.eval::<rquickjs::Function, _>(format!("(new Function({factory_body_json}))()"))
                .map_err(|_| anyhow!("missingDefaultExportHandler"))?
        };
        let runner: rquickjs::Function = ctx
            .globals()
            .get("__automation_run")
            .context("sandbox runner missing")?;
        runner
            .call::<_, ()>((handler,))
            .map_err(|e| format_qjs_err(&ctx, e))?;
        if let Err(err) = ctx.drain_jobs() {
            bail!("scriptPromiseError: {err}");
        }
        let collected: rquickjs::Object = ctx
            .eval("__automation_collect()")
            .context("sandbox collector missing")?;
        let done: bool = collected.get("done").unwrap_or(false);
        if !done {
            bail!("scriptDidNotSettle");
        }
        let err_val: Option<String> = collected
            .get::<_, rquickjs::Value>("err")
            .ok()
            .and_then(|v| v.as_string().and_then(|s| s.to_string().ok()));
        if let Some(err_msg) = err_val {
            bail!("{err_msg}");
        }
        let out_str: String = collected
            .get("out")
            .context("sandbox returned empty output")?;
        if out_str.len() > 32 * 1024 {
            bail!("sandboxOutputTooLarge");
        }
        Ok(out_str)
    })?;

    let parsed: SandboxOutput =
        serde_json::from_str(&out_json).context("invalid sandbox output JSON")?;
    if serde_json::to_string(&parsed.state)
        .map(|s| s.len())
        .unwrap_or(0)
        > 16 * 1024
    {
        bail!("stateTooLarge");
    }
    Ok(parsed)
}

// -----------------------------------------------------------------------------
// Unified `AutomationEngine` (shared by `bridge-webui` and `bridge-app`)
// -----------------------------------------------------------------------------

pub struct AutomationEngine {
    state: Mutex<AutomationStateFile>,
    revision: AtomicI64,
    kv_state: Mutex<HashMap<String, Value>>,
    dispatch_lock: tokio::sync::Mutex<()>,
}

impl Default for AutomationEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AutomationEngine {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(AutomationStateFile::default()),
            revision: AtomicI64::new(Utc::now().timestamp_millis()),
            kv_state: Mutex::new(HashMap::new()),
            dispatch_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// Computes a deterministic revision over scripts and rule definitions (excluding runtime
    /// counters `last_run`, `daily`, `failures` so background executions never trigger 409
    /// conflicts in the WebUI editor, matching `v6:src/automation/engine.ts:87-94`).
    pub fn revision(&self) -> String {
        let Ok(guard) = self.state.lock() else {
            return self.revision.load(Ordering::Relaxed).to_string();
        };
        let rules_norm: Vec<Value> = guard
            .rules
            .iter()
            .map(|r| {
                json!({
                    "id": r.id,
                    "name": r.name,
                    "scriptId": r.script_id,
                    "version": r.version,
                    "enabled": r.enabled,
                    "mode": r.mode,
                    "scopes": r.scopes,
                    "targets": r.targets,
                    "permissions": r.permissions,
                    "trigger": r.trigger,
                    "keyword": r.keyword,
                    "senders": r.senders,
                    "params": r.params,
                    "cooldownSeconds": r.cooldown_seconds,
                    "maxActionsPerDay": r.max_actions_per_day,
                })
            })
            .collect();
        sha256_json(&json!({ "scripts": &guard.scripts, "rules": rules_norm }))[..16].to_string()
    }

    fn bump_revision(&self) {
        self.revision
            .store(Utc::now().timestamp_millis(), Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> AutomationStateFile {
        self.state.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn export_json(&self) -> Result<String> {
        let data = self.snapshot();
        let raw = serde_json::to_string(&data)?;
        if raw.len() > MAX_STATE_BYTES {
            bail!("automationStorageFull");
        }
        Ok(raw)
    }

    /// Loads `v6` `automations.json` payload, converting any crashed `pending` claims to `unknown`.
    pub fn load_state_json(&self, raw: &str) -> Result<usize> {
        let mut parsed: AutomationStateFile = serde_json::from_str(raw)?;
        for claim in parsed.claims.values_mut() {
            if claim.status == "pending" {
                claim.status = "unknown".into();
            }
        }
        let rule_count = parsed.rules.len();
        if let Ok(mut guard) = self.state.lock() {
            *guard = parsed;
        }
        self.bump_revision();
        Ok(rule_count)
    }

    /// Hydrates from DB `app_settings` if present, otherwise auto-imports legacy `v6`
    /// `storage/automations.json` (preserving all scripts, versions, rules, runs, samples & claims).
    /// Returns `Ok(Some(json_to_persist))` if imported from disk so the caller persists it to DB.
    pub fn hydrate_from_db_or_file(
        &self,
        db_raw: Option<&str>,
        legacy_file: &Path,
    ) -> Result<Option<String>> {
        if let Some(raw) = db_raw
            && !raw.trim().is_empty()
            && let Ok(parsed) = serde_json::from_str::<AutomationStateFile>(raw)
            && (!parsed.scripts.is_empty() || !parsed.rules.is_empty() || !parsed.claims.is_empty())
        {
            self.load_state_json(raw)?;
            return Ok(None);
        }
        if legacy_file.is_file() {
            let meta = std::fs::metadata(legacy_file)?;
            if meta.len() <= MAX_STATE_BYTES as u64 {
                let raw = std::fs::read_to_string(legacy_file)?;
                self.load_state_json(&raw)?;
                return Ok(Some(self.export_json()?));
            }
        }
        if let Some(raw) = db_raw
            && !raw.trim().is_empty()
        {
            let _ = self.load_state_json(raw);
        }
        Ok(None)
    }

    /// Persists the current state atomically to `storage/automations.json` (best-effort mirror).
    pub fn write_mirror_file(&self, path: &Path) {
        if let Ok(raw) = self.export_json() {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let tmp = path.with_extension(format!("json.{}.tmp", uuid::Uuid::new_v4().simple()));
            if std::fs::write(&tmp, raw.as_bytes()).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }

    /// Sets a host-scoped state key while rejecting prototype-pollution keys.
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

    /// Async variant of `apply_webui_operation` that runs QuickJS syntax validation on
    /// `spawn_blocking` outside `self.state.lock()` so publishing never blocks the Tokio runtime.
    pub async fn apply_webui_operation_async(
        &self,
        body: &Value,
    ) -> Result<(), (u16, &'static str)> {
        let op = body.get("operation").and_then(Value::as_str).unwrap_or("");
        if op == "publishScript" {
            let expected_rev = body
                .get("revision")
                .and_then(|v| {
                    v.as_str()
                        .map(|s| s.trim().to_string())
                        .or_else(|| v.as_u64().map(|n| n.to_string()))
                })
                .filter(|s| !s.is_empty())
                .ok_or((400, "invalidRequest"))?;
            if expected_rev != self.revision() {
                return Err((409, "conflict"));
            }
            let id = body.get("id").and_then(Value::as_str).unwrap_or("");
            let draft = {
                let guard = self.state.lock().map_err(|_| (500, "lockPoisoned"))?;
                let Some(existing) = guard.scripts.iter().find(|s| s.id == id) else {
                    return Err((404, "scriptNotFound"));
                };
                existing.draft.clone()
            };
            if draft.trim().is_empty() || draft.len() > 20 * 1024 {
                return Err((400, "scriptInvalid"));
            }
            let draft_for_check = draft.clone();
            let syntax_ok = tokio::task::spawn_blocking(move || validate_js_syntax(&draft_for_check))
                .await
                .map_err(|_| (500, "scriptSyntaxError"))?;
            if syntax_ok.is_err() {
                return Err((400, "scriptSyntaxError"));
            }
            let now_ms = Utc::now().timestamp_millis();
            let mut guard = self.state.lock().map_err(|_| (500, "lockPoisoned"))?;
            let Some(existing) = guard.scripts.iter_mut().find(|s| s.id == id) else {
                return Err((404, "scriptNotFound"));
            };
            if existing.draft != draft {
                return Err((409, "conflict"));
            }
            let next_ver = existing
                .versions
                .last()
                .map(|v| v.version + 1)
                .unwrap_or(1);
            existing.versions.push(V6ScriptVersion {
                version: next_ver,
                source: draft,
                published_at: now_ms,
            });
            if existing.versions.len() > 5 {
                let excess = existing.versions.len() - 5;
                existing.versions.drain(..excess);
            }
            existing.updated_at = now_ms;
            for r in &mut guard.rules {
                if r.script_id == id {
                    r.version = next_ver;
                    r.failures = 0;
                    r.enabled = false;
                    r.mode = "preview".into();
                }
            }
            drop(guard);
            self.bump_revision();
            return Ok(());
        }
        self.apply_webui_operation(body)
    }

    /// Applies a WebUI mutation (`saveScript`, `publishScript`, `deleteScript`, `saveRule`, `deleteRule`).
    pub fn apply_webui_operation(&self, body: &Value) -> Result<(), (u16, &'static str)> {
        let op = body.get("operation").and_then(Value::as_str).unwrap_or("");
        let expected_rev = body
            .get("revision")
            .and_then(|v| {
                v.as_str()
                    .map(|s| s.trim().to_string())
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .filter(|s| !s.is_empty())
            .ok_or((400, "invalidRequest"))?;
        if expected_rev != self.revision() {
            return Err((409, "conflict"));
        }
        let now_ms = Utc::now().timestamp_millis();
        let mut guard = self.state.lock().map_err(|_| (500, "lockPoisoned"))?;

        match op {
            "saveScript" => {
                let Some(script) = body.get("script") else {
                    return Err((400, "automationValidation"));
                };
                let name = script
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let source = script.get("source").and_then(Value::as_str).unwrap_or("");
                if name.is_empty() || name.chars().count() > 100 || source.trim().is_empty() {
                    return Err((400, "automationValidation"));
                }
                if source.len() > 20 * 1024 {
                    return Err((400, "scriptTooLarge"));
                }
                let explicit_id = script
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(id) = explicit_id {
                    let Some(existing) = guard.scripts.iter_mut().find(|s| s.id == id) else {
                        return Err((404, "scriptNotFound"));
                    };
                    existing.name = name.to_string();
                    existing.draft = source.to_string();
                    existing.updated_at = now_ms;
                } else {
                    if guard.scripts.len() >= 30 {
                        return Err((400, "tooManyScripts"));
                    }
                    guard.scripts.push(V6Script {
                        id: uuid::Uuid::new_v4().to_string(),
                        name: name.to_string(),
                        draft: source.to_string(),
                        versions: Vec::new(),
                        created_at: now_ms,
                        updated_at: now_ms,
                    });
                }
            }
            "publishScript" => {
                let id = body.get("id").and_then(Value::as_str).unwrap_or("");
                let draft = {
                    let Some(existing) = guard.scripts.iter().find(|s| s.id == id) else {
                        return Err((404, "scriptNotFound"));
                    };
                    existing.draft.clone()
                };
                if draft.trim().is_empty() || draft.len() > 20 * 1024 {
                    return Err((400, "scriptInvalid"));
                }
                if validate_js_syntax(&draft).is_err() {
                    return Err((400, "scriptSyntaxError"));
                }
                let Some(existing) = guard.scripts.iter_mut().find(|s| s.id == id) else {
                    return Err((404, "scriptNotFound"));
                };
                let next_ver = existing
                    .versions
                    .last()
                    .map(|v| v.version + 1)
                    .unwrap_or(1);
                existing.versions.push(V6ScriptVersion {
                    version: next_ver,
                    source: draft,
                    published_at: now_ms,
                });
                if existing.versions.len() > 5 {
                    let excess = existing.versions.len() - 5;
                    existing.versions.drain(..excess);
                }
                existing.updated_at = now_ms;
                // Pause, bump version & reset failure count on referencing rules (exact v6 safety policy)
                for r in &mut guard.rules {
                    if r.script_id == id {
                        r.version = next_ver;
                        r.failures = 0;
                        r.enabled = false;
                        r.mode = "preview".into();
                    }
                }
            }
            "deleteScript" => {
                let id = body.get("id").and_then(Value::as_str).unwrap_or("");
                if guard.rules.iter().any(|r| r.script_id == id) {
                    return Err((409, "scriptInUse"));
                }
                guard.scripts.retain(|s| s.id != id);
            }
            "saveRule" => {
                let Some(rule_in) = body.get("rule") else {
                    return Err((400, "automationValidation"));
                };
                let mut rule: V6Rule = serde_json::from_value(rule_in.clone())
                    .map_err(|_| (400, "automationValidation"))?;
                rule.name = rule.name.trim().to_string();
                if rule.name.is_empty() || rule.name.chars().count() > 100 {
                    return Err((400, "automationValidation"));
                }
                if !matches!(rule.mode.as_str(), "preview" | "live") {
                    return Err((400, "automationValidation"));
                }
                let was_keyword = rule.trigger == "keyword";
                rule.trigger = match rule.trigger.as_str() {
                    "message" | "keyword" => "message.received".to_string(),
                    "solitaire" => "solitaire.received".to_string(),
                    "message.received" | "solitaire.received" | "all" => rule.trigger.clone(),
                    _ => return Err((400, "automationValidation")),
                };
                if was_keyword && rule.keyword.trim().is_empty() {
                    return Err((400, "automationValidation"));
                }
                for p in &mut rule.permissions {
                    if p == "joinSolitaire" {
                        *p = "solitaire.join".to_string();
                    }
                }
                if rule.permissions.iter().any(|p| {
                    !matches!(
                        p.as_str(),
                        "reply" | "send" | "solitaire.join" | "solitaire.create" | "state"
                    )
                }) {
                    return Err((400, "automationValidation"));
                }
                if serde_json::to_string(&rule.params)
                    .map(|s| s.len())
                    .unwrap_or(0)
                    > 8 * 1024
                {
                    return Err((400, "paramsTooLarge"));
                }
                if rule.scopes.is_empty() {
                    return Err((400, "scopeRequired"));
                }
                if rule.scopes.len() > 30 || rule.targets.len() > 30 {
                    return Err((400, "tooManyScopes"));
                }
                if rule.cooldown_seconds > 86_400 || !(1..=500).contains(&rule.max_actions_per_day)
                {
                    return Err((400, "automationValidation"));
                }
                if rule.scopes.iter().any(|s| !s.is_complete()) {
                    return Err((400, "scopeIncomplete"));
                }
                if rule.targets.iter().any(|s| !s.is_complete()) {
                    return Err((400, "targetScopeIncomplete"));
                }
                let Some(script) = guard.scripts.iter().find(|s| s.id == rule.script_id) else {
                    return Err((400, "scriptRequired"));
                };
                let Some(latest_ver) = script.versions.last().map(|v| v.version) else {
                    return Err((400, "scriptNotPublished"));
                };
                let confirm_live = body
                    .get("confirmLive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if rule.enabled && rule.mode == "live" && !confirm_live {
                    return Err((400, "liveConfirmationRequired"));
                }
                let explicit_id = body
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                rule.version = latest_ver;
                if let Some(id) = explicit_id {
                    let Some(existing) = guard.rules.iter_mut().find(|r| r.id == id) else {
                        return Err((404, "ruleNotFound"));
                    };
                    rule.id = id.to_string();
                    rule.last_run = existing.last_run;
                    rule.daily = existing.daily.clone();
                    rule.failures = 0;
                    *existing = rule;
                } else {
                    if guard.rules.len() >= 100 {
                        return Err((400, "tooManyRules"));
                    }
                    rule.id = uuid::Uuid::new_v4().to_string();
                    rule.failures = 0;
                    guard.rules.push(rule);
                }
            }
            "deleteRule" => {
                let id = body.get("id").and_then(Value::as_str).unwrap_or("");
                guard.rules.retain(|r| r.id != id);
                guard.values.remove(id);
            }
            _ => return Err((400, "invalidOperation")),
        }
        drop(guard);
        self.bump_revision();
        Ok(())
    }

    /// Runs a real QuickJS dry-run test for WebUI `POST /api/automation/test`.
    pub async fn dry_run_test(
        &self,
        rule_val: &Value,
        source: &str,
        event_val: &Value,
        rule_id: Option<&str>,
    ) -> Result<Value> {
        if source.len() > 20 * 1024 {
            bail!("scriptTooLarge");
        }
        let event: V6Event =
            serde_json::from_value(event_val.clone()).context("invalid test event JSON")?;
        let permissions: Vec<String> = rule_val
            .get("permissions")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        let params = rule_val.get("params").cloned().unwrap_or_else(|| json!({}));
        let trigger = rule_val
            .get("trigger")
            .and_then(Value::as_str)
            .unwrap_or("all");
        let keyword = rule_val
            .get("keyword")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let senders: Vec<String> = rule_val
            .get("senders")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();

        if event.is_self {
            return Ok(json!({
                "ok": true,
                "mode": "preview",
                "dryRun": true,
                "matched": false,
                "actions": [],
                "logs": ["事件来自自身（self=true），规则不会触发。"],
            }));
        }
        let effective_trigger = if trigger == "keyword" {
            "message.received"
        } else {
            trigger
        };
        if effective_trigger != "all" && effective_trigger != event.event_type {
            return Ok(json!({
                "ok": true,
                "mode": "preview",
                "dryRun": true,
                "matched": false,
                "actions": [],
                "logs": [format!("触发类型不匹配：规则要求 {trigger}，测试事件为 {}。", event.event_type)],
            }));
        }
        if !keyword.is_empty()
            && !event.text.contains(keyword)
            && !event
                .solitaire
                .as_ref()
                .is_some_and(|s| s.title.contains(keyword))
        {
            return Ok(json!({
                "ok": true,
                "mode": "preview",
                "dryRun": true,
                "matched": false,
                "actions": [],
                "logs": [format!("消息或接龙标题未包含筛选关键词「{keyword}」。")],
            }));
        }
        if !senders.is_empty() && !senders.iter().any(|s| s == &event.sender.id) {
            return Ok(json!({
                "ok": true,
                "mode": "preview",
                "dryRun": true,
                "matched": false,
                "actions": [],
                "logs": ["发送者不在指定发送者白名单中。"],
            }));
        }

        let scopes: Vec<V6Scope> = rule_val
            .get("scopes")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let targets: Vec<V6Scope> = rule_val
            .get("targets")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        if scopes.is_empty() || !scopes.iter().any(|s| s.key() == event.scope_key()) {
            return Ok(json!({
                "ok": true,
                "mode": "preview",
                "dryRun": true,
                "matched": false,
                "actions": [],
                "logs": ["测试事件不在规则配置的监听群范围内。"],
            }));
        }

        let has_state_perm = permissions.iter().any(|p| p == "state");
        let initial_state = if has_state_perm {
            rule_id
                .and_then(|rid| self.snapshot().values.get(rid).cloned())
                .unwrap_or_else(|| json!({}))
        } else {
            json!({})
        };
        let src = source.to_string();
        let ev_clone = event.clone();
        let perms_for_js = permissions.clone();
        let out = tokio::task::spawn_blocking(move || {
            run_js_sandbox(&src, &ev_clone, &params, &perms_for_js, &initial_state)
        })
        .await
        .context("sandbox worker panicked")??;

        for action in &out.actions {
            let needed_perm = match action {
                PlannedAction::Reply { .. } => "reply",
                PlannedAction::Send { .. } => "send",
                PlannedAction::SolitaireJoin { .. } => "solitaire.join",
                PlannedAction::SolitaireCreate { .. } => "solitaire.create",
            };
            if !permissions.iter().any(|p| p == needed_perm) {
                bail!("permissionDenied:{needed_perm}");
            }
            match action {
                PlannedAction::Send { target, .. } => {
                    if targets.is_empty() || !targets.iter().any(|t| t.key() == target.key()) {
                        bail!("targetNotAuthorized");
                    }
                }
                PlannedAction::SolitaireJoin { solitaire_id, .. } => {
                    if event.source != "wechat" {
                        bail!("solitaireWechatOnly");
                    }
                    if event.event_type != "solitaire.received" {
                        bail!("solitaireEventRequired");
                    }
                    let expected = event
                        .solitaire
                        .as_ref()
                        .and_then(|s| s.id.as_deref())
                        .unwrap_or("");
                    if expected.is_empty() || solitaire_id != expected {
                        bail!("stableSolitaireIdRequired");
                    }
                }
                PlannedAction::SolitaireCreate { .. } => {
                    if event.source != "wechat" {
                        bail!("solitaireWechatOnly");
                    }
                }
                PlannedAction::Reply { .. } => {}
            }
        }

        Ok(json!({
            "ok": true,
            "mode": "preview",
            "dryRun": true,
            "matched": true,
            "actions": out.actions,
            "logs": out.logs,
            "state": if has_state_perm { out.state } else { json!({}) },
        }))
    }

    /// Processes a live inbound event (`message.received` or `solitaire.received`),
    /// enforcing exact `v6` claim deduplication, cooldown, daily quota, 3-failure auto-pause,
    /// and running published JS scripts in the QuickJS sandbox.
    pub async fn receive_event<F, Fut>(
        &self,
        event: V6Event,
        executor: &dyn AutomationExecutor,
        persist: F,
    ) where
        F: Fn(String) -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        if event.is_self {
            return;
        }
        if event
            .solitaire
            .as_ref()
            .and_then(|s| s.joined)
            .unwrap_or(false)
        {
            return;
        }
        let ts_sec = if event.timestamp > 1_000_000_000_000 {
            event.timestamp / 1000
        } else {
            event.timestamp
        };
        let now_sec = Utc::now().timestamp();
        if ts_sec < now_sec - 300 || ts_sec > now_sec + 60 {
            return;
        }
        // Serialize live event execution (matching `v6:src/automation/engine.ts:80-86`) so
        // concurrent updates for the same solitaire round cannot race dedup claims.
        let _serial = self.dispatch_lock.lock().await;
        let ev_scope = event.scope_key();

        // 1. Record deduplicated recent sample (even before any rule exists, matching `v6:engine.ts:218-220`)
        //    and collect matching enabled rules.
        let matching_rule_ids: Vec<String> = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            let already_sampled = !event.id.is_empty()
                && guard
                    .samples
                    .iter()
                    .any(|s| s.id == event.id && s.scope_key() == ev_scope);
            if !already_sampled {
                let mut sample = event.clone();
                sample.text = sample.text.chars().take(1000).collect();
                guard.samples.push(sample);
                if guard.samples.len() > 20 {
                    let drop_n = guard.samples.len() - 20;
                    guard.samples.drain(..drop_n);
                }
            }
            guard
                .rules
                .iter()
                .filter(|r| r.enabled && rule_matches_event(r, &event, &ev_scope))
                .map(|r| r.id.clone())
                .collect()
        };

        if matching_rule_ids.is_empty() {
            return;
        }

        for rule_id in matching_rule_ids {
            self.run_single_rule(&rule_id, &event, executor, &persist)
                .await;
        }
    }

    async fn run_single_rule<F, Fut>(
        &self,
        rule_id: &str,
        event: &V6Event,
        executor: &dyn AutomationExecutor,
        persist: &F,
    ) where
        F: Fn(String) -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let now_ms = Utc::now().timestamp_millis();
        let ev_key = format!(
            "event:{}",
            sha256_json(&json!([
                rule_id,
                event.source,
                event.account_id,
                event.group_id,
                event.topic_id,
                event.id
            ]))
        );

        // Snapshot rule, script source & state; check dedup + cooldown
        let (rule_snapshot, source, initial_state) = {
            let Ok(guard) = self.state.lock() else {
                return;
            };
            if guard.claims.contains_key(&ev_key) {
                return;
            }
            let Some(rule) = guard.rules.iter().find(|r| r.id == rule_id && r.enabled) else {
                return;
            };
            if let Some(last) = rule.last_run
                && now_ms - last < (rule.cooldown_seconds as i64) * 1000
            {
                return;
            }
            let script_source = guard
                .scripts
                .iter()
                .find(|s| s.id == rule.script_id)
                .and_then(|s| s.versions.iter().find(|v| v.version == rule.version))
                .map(|v| v.source.clone());
            let state_val = guard
                .values
                .get(rule_id)
                .cloned()
                .unwrap_or_else(|| json!({}));
            (rule.clone(), script_source, state_val)
        };

        let mut record = V6Run {
            id: uuid::Uuid::new_v4().to_string(),
            rule_id: rule_snapshot.id.clone(),
            rule_name: rule_snapshot.name.clone(),
            time: now_ms,
            mode: rule_snapshot.mode.clone(),
            status: if rule_snapshot.mode == "preview" {
                "preview".into()
            } else {
                "success".into()
            },
            event: {
                let mut ev = event.clone();
                ev.text = ev.text.chars().take(1000).collect();
                ev
            },
            actions: Vec::new(),
            logs: Vec::new(),
            error: None,
        };

        let Some(src) = source else {
            record.status = "failed".into();
            record.error = Some("scriptVersionUnavailable".into());
            self.finish_run(rule_id, &ev_key, record, None, persist).await;
            return;
        };

        // Execute JS in blocking thread pool
        let ev_for_js = event.clone();
        let params_for_js = rule_snapshot.params.clone();
        let perms_for_js = rule_snapshot.permissions.clone();
        let has_state_perm = rule_snapshot.permissions.iter().any(|p| p == "state");
        let state_for_js = if has_state_perm {
            initial_state.clone()
        } else {
            json!({})
        };
        let sandbox_res = tokio::task::spawn_blocking(move || {
            run_js_sandbox(&src, &ev_for_js, &params_for_js, &perms_for_js, &state_for_js)
        })
        .await;

        let plan = match sandbox_res {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => {
                record.status = "failed".into();
                record.error = Some(redact(&e.to_string()));
                self.finish_run(rule_id, &ev_key, record, None, persist).await;
                return;
            }
            Err(_) => {
                record.status = "failed".into();
                record.error = Some("sandboxWorkerPanicked".into());
                self.finish_run(rule_id, &ev_key, record, None, persist).await;
                return;
            }
        };

        record.actions = plan.actions.clone();
        record.logs = plan.logs.iter().map(|s| redact(s)).collect();

        // Host-side independent verification of permissions, target scopes & solitaire binding
        // (never trust sandbox output alone, matching `v6:src/automation/engine.ts:188-205`).
        for action in &plan.actions {
            let needed_perm = match action {
                PlannedAction::Reply { .. } => "reply",
                PlannedAction::Send { .. } => "send",
                PlannedAction::SolitaireJoin { .. } => "solitaire.join",
                PlannedAction::SolitaireCreate { .. } => "solitaire.create",
            };
            if !rule_snapshot.permissions.iter().any(|p| p == needed_perm) {
                record.status = "failed".into();
                record.error = Some(format!("permissionDenied:{needed_perm}"));
                self.finish_run(rule_id, &ev_key, record, None, persist).await;
                return;
            }
            match action {
                PlannedAction::Send { target, .. } => {
                    if rule_snapshot.targets.is_empty()
                        || !rule_snapshot.targets.iter().any(|t| t.key() == target.key())
                    {
                        record.status = "failed".into();
                        record.error = Some("targetNotAuthorized".into());
                        self.finish_run(rule_id, &ev_key, record, None, persist).await;
                        return;
                    }
                }
                PlannedAction::SolitaireJoin { solitaire_id, .. } => {
                    let expected_sid = event
                        .solitaire
                        .as_ref()
                        .and_then(|s| s.id.as_deref())
                        .unwrap_or("");
                    if event.source != "wechat"
                        || event.event_type != "solitaire.received"
                        || expected_sid.is_empty()
                        || solitaire_id != expected_sid
                    {
                        record.status = "failed".into();
                        record.error = Some("stableSolitaireIdRequired".into());
                        self.finish_run(rule_id, &ev_key, record, None, persist).await;
                        return;
                    }
                }
                PlannedAction::SolitaireCreate { .. } if event.source != "wechat" => {
                    record.status = "failed".into();
                    record.error = Some("solitaireWechatOnly".into());
                    self.finish_run(rule_id, &ev_key, record, None, persist).await;
                    return;
                }
                _ => {}
            }
        }

        // Check daily quota and write pending event claim BEFORE invoking external actions
        let day = Utc::now().format("%Y-%m-%d").to_string();
        let pre_check: Result<Option<String>, &'static str> = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            if guard.claims.len() >= 18_000 {
                prune_old_claims(&mut guard.claims, now_ms);
            }
            if guard.claims.len() >= 20_000 {
                Err("claimStoreFull")
            } else {
                let mut quota_exceeded = false;
                if let Some(r) = guard.rules.iter_mut().find(|r| r.id == rule_id) {
                    if r.daily.as_ref().map(|d| d.day.as_str()) != Some(day.as_str()) {
                        r.daily = Some(DailyCounter {
                            day: day.clone(),
                            count: 0,
                        });
                    }
                    let current_count = r.daily.as_ref().map(|d| d.count).unwrap_or(0);
                    if current_count + (plan.actions.len() as u32) > r.max_actions_per_day {
                        quota_exceeded = true;
                    } else if !plan.actions.is_empty() {
                        r.last_run = Some(now_ms);
                    } else if r.mode == "live" && plan.state == initial_state {
                        record.status = "skipped".into();
                    }
                }
                if quota_exceeded {
                    Err("dailyActionLimit")
                } else {
                    guard.claims.insert(
                        ev_key.clone(),
                        ClaimEntry {
                            status: "pending".into(),
                            time: now_ms,
                        },
                    );
                    Ok(serde_json::to_string(&*guard).ok())
                }
            }
        };
        match pre_check {
            Err(code) => {
                record.status = "failed".into();
                record.error = Some(code.into());
                self.finish_run(rule_id, &ev_key, record, None, persist).await;
                return;
            }
            Ok(Some(raw)) => {
                persist(raw).await;
            }
            Ok(None) => {}
        }

        // Execute actions in live mode (re-verify scopes before side effects, matching `v6:engine.ts`)
        let mut final_state_to_save: Option<Value> = None;
        if rule_snapshot.mode == "live" && !plan.actions.is_empty() {
            let event_scope = V6Scope {
                source: event.source.clone(),
                account_id: event.account_id.clone(),
                group_id: event.group_id.clone(),
                topic_id: event.topic_id.clone(),
            };
            let mut scope_ok = executor.verify_scope(&event_scope).await;
            if scope_ok {
                for action in &plan.actions {
                    if let PlannedAction::Send { target, .. } = action
                        && !executor.verify_scope(target).await
                    {
                        scope_ok = false;
                        break;
                    }
                }
            }
            if !scope_ok {
                record.status = "failed".into();
                record.error = Some("scopeUnavailable".into());
                self.finish_run(rule_id, &ev_key, record, None, persist).await;
                return;
            }
        }
        if rule_snapshot.mode == "live" {
            let mut failed = false;
            for (idx, action) in plan.actions.iter().enumerate() {
                // Solitaire join host-level deduplication (exact v6 claim key formula!)
                let join_key = match action {
                    PlannedAction::SolitaireJoin { solitaire_id, .. } => {
                        if event.solitaire.as_ref().and_then(|s| s.joined) == Some(true) {
                            record
                                .logs
                                .push("当前账号已在该接龙名单中，已跳过。".into());
                            continue;
                        }
                        let sid = event
                            .solitaire
                            .as_ref()
                            .and_then(|s| s.id.as_deref())
                            .unwrap_or(solitaire_id.as_str());
                        Some(format!(
                            "join:{}",
                            sha256_json(&json!([
                                event.source,
                                event.account_id,
                                event.group_id,
                                sid
                            ]))
                        ))
                    }
                    _ => None,
                };

                // Atomically check & mark pending join claim + increment daily count under a single
                // lock acquisition (eliminating TOCTOU races), then flush BEFORE sending!
                let pre_action_json = {
                    let Ok(mut guard) = self.state.lock() else {
                        return;
                    };
                    if let Some(ref jk) = join_key {
                        if guard.claims.contains_key(jk) {
                            record.logs.push(
                                "该账号/群/轮次已有参加尝试，已跳过；不确定结果需人工确认。".into(),
                            );
                            continue;
                        }
                        guard.claims.insert(
                            jk.clone(),
                            ClaimEntry {
                                status: "pending".into(),
                                time: now_ms,
                            },
                        );
                    }
                    if let Some(r) = guard.rules.iter_mut().find(|r| r.id == rule_id)
                        && let Some(d) = r.daily.as_mut()
                    {
                        d.count += 1;
                    }
                    serde_json::to_string(&*guard).ok()
                };
                if let Some(raw) = pre_action_json {
                    persist(raw).await;
                }

                let raw_event_hex = ev_key.strip_prefix("event:").unwrap_or(&ev_key);
                let req_id = format!("automation-{raw_event_hex}-{idx}");
                let outcome = executor.execute(action, event, &req_id).await;
                let status_str = match &outcome {
                    ActionOutcome::Success => "success",
                    ActionOutcome::Rejected(_) => "rejected",
                    ActionOutcome::Unknown => "unknown",
                };
                if let Some(ref jk) = join_key
                    && let Ok(mut guard) = self.state.lock()
                {
                    guard.claims.insert(
                        jk.clone(),
                        ClaimEntry {
                            status: status_str.into(),
                            time: now_ms,
                        },
                    );
                }

                match outcome {
                    ActionOutcome::Success => {}
                    ActionOutcome::Rejected(reason) => {
                        record.status = "failed".into();
                        record.error = Some(redact(&format!("actionRejected:{reason}")));
                        failed = true;
                        break;
                    }
                    ActionOutcome::Unknown => {
                        record.status = "unknown".into();
                        record.error = Some("actionOutcomeUnknown:noAutomaticRetry".into());
                        failed = true;
                        break;
                    }
                }
            }
            if !failed && rule_snapshot.permissions.iter().any(|p| p == "state") {
                final_state_to_save = Some(plan.state);
            }
        } else if rule_snapshot.mode == "preview" {
            record
                .logs
                .push("模拟模式：动作与状态均未写入真实账号。".into());
        }

        self.finish_run(rule_id, &ev_key, record, final_state_to_save, persist)
            .await;
    }

    async fn finish_run<F, Fut>(
        &self,
        rule_id: &str,
        ev_key: &str,
        mut record: V6Run,
        new_state: Option<Value>,
        persist: &F,
    ) where
        F: Fn(String) -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let now_ms = Utc::now().timestamp_millis();
        let final_json = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            if let Some(r) = guard.rules.iter_mut().find(|r| r.id == rule_id) {
                if record.status == "failed" || record.status == "unknown" {
                    r.failures += 1;
                    if r.failures >= 3 || record.status == "unknown" {
                        r.enabled = false;
                        record
                            .logs
                            .push("规则已自动暂停，请检查后手动启用。".into());
                    }
                } else {
                    r.failures = 0;
                }
            }
            if let Some(st) = new_state {
                guard.values.insert(rule_id.to_string(), st);
            }
            if record.error.as_deref() != Some("claimStoreFull") {
                guard.claims.insert(
                    ev_key.to_string(),
                    ClaimEntry {
                        status: record.status.clone(),
                        time: now_ms,
                    },
                );
            }
            guard.runs.push(record);
            if guard.runs.len() > 200 {
                let drop_n = guard.runs.len() - 200;
                guard.runs.drain(..drop_n);
            }
            serde_json::to_string(&*guard).ok()
        };
        // Do not bump `revision` here: `revision()` hashes scripts + rule configs only so
        // background runs never trigger spurious 409 conflicts in the WebUI editor.
        if let Some(raw) = final_json {
            persist(raw).await;
        }
    }
}

fn rule_matches_event(rule: &V6Rule, event: &V6Event, ev_scope: &str) -> bool {
    if !rule.scopes.iter().any(|s| s.key() == ev_scope) {
        return false;
    }
    let effective_trigger = if rule.trigger == "keyword" {
        "message.received"
    } else {
        rule.trigger.as_str()
    };
    if effective_trigger != "all" && effective_trigger != event.event_type {
        return false;
    }
    let kw = rule.keyword.trim();
    if !kw.is_empty()
        && !event.text.contains(kw)
        && !event
            .solitaire
            .as_ref()
            .is_some_and(|s| s.title.contains(kw))
    {
        return false;
    }
    if !rule.senders.is_empty() && !rule.senders.iter().any(|s| s == &event.sender.id) {
        return false;
    }
    true
}

fn sha256_json(val: &Value) -> String {
    let raw = serde_json::to_string(val).unwrap_or_default();
    let digest = Sha256::digest(raw.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn prune_old_claims(claims: &mut HashMap<String, ClaimEntry>, now_ms: i64) {
    // Prune event claims after 24h while preserving any active `pending` claims (`v6:engine.ts`).
    let cutoff = now_ms - 24 * 3600 * 1000;
    claims.retain(|k, v| !k.starts_with("event:") || v.status == "pending" || v.time >= cutoff);
}

fn redact(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(500));
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && out.chars().count() < 500 {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let digits = i - start;
            if (6..=12).contains(&digits) && i < bytes.len() && bytes[i] == b':' {
                let after_colon = i + 1;
                let mut j = after_colon;
                while j < bytes.len()
                    && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'-')
                {
                    j += 1;
                }
                if j - after_colon >= 20 {
                    out.push_str("[REDACTED_BOT_TOKEN]");
                    i = j;
                    continue;
                }
            }
            out.push_str(&raw[start..i]);
        } else {
            let ch = raw[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out.chars().take(500).collect()
}

fn validate_js_syntax(source: &str) -> Result<()> {
    let runtime = rquickjs::Runtime::new()?;
    runtime.set_memory_limit(SANDBOX_MEMORY_LIMIT);
    runtime.set_max_stack_size(SANDBOX_STACK_LIMIT);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
    runtime.set_interrupt_handler(Some(Box::new(move || {
        std::time::Instant::now() > deadline
    })));
    let context = rquickjs::Context::full(&runtime)?;
    context.with(|ctx| -> Result<()> {
        if source.contains("export") {
            let module = rquickjs::Module::declare(ctx.clone(), "user-script.mjs", source.as_bytes())
                .map_err(|e| format_qjs_err(&ctx, e))?;
            let (evaluated, eval_promise) = module.eval().map_err(|e| format_qjs_err(&ctx, e))?;
            ctx.drain_jobs()
                .map_err(|e| anyhow!("scriptPromiseError: {e}"))?;
            eval_promise
                .finish::<rquickjs::Value>()
                .map_err(|e| format_qjs_err(&ctx, e))?;
            let _: rquickjs::Function = evaluated
                .get("default")
                .map_err(|_| anyhow!("missingDefaultExportHandler"))?;
        } else {
            let handler_code = strip_export_default(source);
            let probe = format!(
                "(function() {{\n{handler_code}\nif (typeof __handler !== 'function') throw new Error('missingDefaultExportHandler');\n}})();"
            );
            ctx.eval::<(), _>(probe.as_bytes())
                .map_err(|e| format_qjs_err(&ctx, e))?;
        }
        Ok(())
    })
}

/// Ensures `Map<String, Value>` strips any prototype-pollution keys.
pub fn sanitize_json_object(obj: Map<String, Value>) -> Map<String, Value> {
    obj.into_iter()
        .filter(|(k, _)| !FORBIDDEN_STATE_KEYS.contains(&k.as_str()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    struct MockExec {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl AutomationExecutor for MockExec {
        async fn execute(
            &self,
            _action: &PlannedAction,
            _event: &V6Event,
            _request_id: &str,
        ) -> ActionOutcome {
            self.calls.fetch_add(1, Ordering::SeqCst);
            ActionOutcome::Success
        }
    }

    #[tokio::test]
    async fn executes_real_v6_lunch_solitaire_fifth_position_script_and_deduplicates() {
        let script_source = r#"
// Preview first. The host deduplicates account/group/round across rules and restarts.
export default async function handler(event, api, params) {
  if (event.type !== 'solitaire.received' || !event.solitaire) return
  const title = event.solitaire.title || ''
  if (!title.includes(params.targetTitle || '用餐接龙')) return
  const position = Number(params.targetPosition ?? 5)
  if (!Number.isSafeInteger(position) || position < 2 || position > 4097) {
    api.log('targetPosition 必须是 2～4097 的整数')
    return
  }
  const count = event.solitaire.entryCount
  if (!Number.isSafeInteger(count) || count < 1) {
    api.log('缺少原生报名条数')
    return
  }
  if (!event.solitaire.id) {
    api.log('缺少可靠轮次标识')
    return
  }
  if (count !== position - 1) {
    api.log(`当前 ${count} 条报名，目标第 ${position} 位，本次不操作`)
    return
  }
  const entry = String(params.myEntry || '研发部-测试').trim()
  api.log(`观察到 ${count} 条报名，计划参加`)
  await api.solitaire.join({solitaireId: event.solitaire.id, ...(entry ? {entry} : {})})
}
"#;
        let state = AutomationStateFile {
            format: 1,
            scripts: vec![V6Script {
                id: "s1".into(),
                name: "午餐接龙第五个".into(),
                draft: script_source.into(),
                versions: vec![V6ScriptVersion {
                    version: 12,
                    source: script_source.into(),
                    published_at: 1,
                }],
                created_at: 1,
                updated_at: 1,
            }],
            rules: vec![V6Rule {
                id: "r1".into(),
                name: "中科数智公司群 · 午餐接龙第五个".into(),
                script_id: "s1".into(),
                version: 12,
                enabled: true,
                mode: "live".into(),
                scopes: vec![V6Scope {
                    source: "wechat".into(),
                    account_id: "wxid_me".into(),
                    group_id: "58095805476@chatroom".into(),
                    topic_id: None,
                }],
                targets: vec![],
                permissions: vec!["reply".into(), "solitaire.join".into()],
                trigger: "solitaire.received".into(),
                keyword: String::new(),
                senders: vec![],
                params: json!({ "targetPosition": 5 }),
                cooldown_seconds: 10,
                max_actions_per_day: 20,
                failures: 0,
                last_run: None,
                daily: None,
            }],
            ..Default::default()
        };

        let engine = AutomationEngine::new();
        engine
            .load_state_json(&serde_json::to_string(&state).unwrap())
            .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let exec = MockExec {
            calls: calls.clone(),
        };

        // 1. Entry count 3 -> observes and skips (must NOT set cooldown so #4 fires immediately!)
        let now_ts = Utc::now().timestamp();
        let ev3 = V6Event {
            id: "msg_3".into(),
            source: "wechat".into(),
            account_id: "wxid_me".into(),
            group_id: "58095805476@chatroom".into(),
            topic_id: None,
            event_type: "solitaire.received".into(),
            text: "#接龙\n今日用餐接龙\n1. A\n2. B\n3. C".into(),
            sender: V6Sender {
                id: "wxid_c".into(),
                name: "C".into(),
            },
            timestamp: now_ts,
            is_self: false,
            solitaire: Some(V6SolitaireInfo {
                id: Some("author-time-v1:round1".into()),
                title: "#接龙\n今日用餐接龙".into(),
                message_id: "90001".into(),
                entry_count: Some(3),
                joined: Some(false),
            }),
        };
        engine.receive_event(ev3, &exec, |_| async {}).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // 2. Entry count 4 immediately after -> joins as #5!
        let ev4 = V6Event {
            id: "msg_4".into(),
            source: "wechat".into(),
            account_id: "wxid_me".into(),
            group_id: "58095805476@chatroom".into(),
            topic_id: None,
            event_type: "solitaire.received".into(),
            text: "#接龙\n今日用餐接龙\n1. A\n2. B\n3. C\n4. D".into(),
            sender: V6Sender {
                id: "wxid_d".into(),
                name: "D".into(),
            },
            timestamp: now_ts,
            is_self: false,
            solitaire: Some(V6SolitaireInfo {
                id: Some("author-time-v1:round1".into()),
                title: "#接龙\n今日用餐接龙".into(),
                message_id: "90002".into(),
                entry_count: Some(4),
                joined: Some(false),
            }),
        };
        engine.receive_event(ev4.clone(), &exec, |_| async {}).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // 3. Another message for the SAME round even with a new msg_id & no cooldown -> dedup blocks double-join!
        let mut ev4_dup = ev4.clone();
        ev4_dup.id = "msg_4_dup".into();
        if let Ok(mut g) = engine.state.lock() {
            g.rules[0].last_run = None;
        }
        engine.receive_event(ev4_dup, &exec, |_| async {}).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // 4. Stale timestamp (<= 1_000_000_000) is rejected before execution!
        let mut ev_stale = ev4;
        ev_stale.id = "msg_stale".into();
        ev_stale.timestamp = 1000;
        if let Ok(mut g) = engine.state.lock() {
            g.rules[0].last_run = None;
        }
        engine.receive_event(ev_stale, &exec, |_| async {}).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn rejects_forbidden_state_keys() {
        let engine = AutomationEngine::new();
        assert!(engine.set_state("__proto__", Value::Bool(true)).is_err());
        assert!(engine.set_state("constructor", Value::Bool(true)).is_err());
        assert!(engine.set_state("count", Value::from(1)).is_ok());
    }
}

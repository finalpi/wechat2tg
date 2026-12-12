use super::*;
use crate::interactions::PendingMentionSend;
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

type Scope = (i64, Option<i64>);
fn scope(m: &TgMessage) -> Scope {
    (m.chat.id, m.message_thread_id)
}
const PAGE: usize = 8;

fn truncate_label(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = chars.into_iter().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn format_member_label(
    wxid: &str,
    name: &str,
    nickname: Option<&str>,
    is_dup: bool,
    max_chars: usize,
) -> String {
    let base = if is_dup {
        let disambig = nickname
            .map(str::trim)
            .filter(|n| !n.is_empty() && *n != name);
        if let Some(nick) = disambig {
            format!("{name} ({nick})")
        } else {
            let tail: String = wxid
                .chars()
                .rev()
                .take(6)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            format!("{name} ({tail})")
        }
    } else {
        name.to_string()
    };
    truncate_label(&base, max_chars)
}

#[derive(Clone, Debug)]
enum Purpose {
    Mention { body: String, query: String },
    Create(String),
    Invite { room_name: String },
}
#[derive(Clone, Debug)]
struct Picker {
    purpose: Purpose,
    members: Vec<(String, String)>,
    nicks: BTreeMap<String, String>,
    selected: BTreeSet<usize>,
    all: bool,
    page: usize,
}
#[derive(Clone, Debug)]
enum Action {
    Picker(Picker),
    MentionPrompt,
    MentionDisambig {
        room_wxid: String,
        original_text: String,
        resolved_prefix: String,
        resolved_ids: Vec<String>,
        token: String,
        remaining: String,
        candidates: Vec<(String, String)>,
        source_msg_id: i64,
    },
    Friend {
        official: bool,
        v1: String,
        v2: String,
        title: String,
        signature: Option<String>,
    },
}
enum CardOutcome {
    ToastOnly(String),
    AlertOnly(String),
    Edit {
        html: String,
        rich_html: Option<String>,
        markup: Option<InlineKeyboardMarkup>,
        toast: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct CommandCard {
    scope: Scope,
    account: String,
    binding: Option<String>,
    created: Instant,
    action: Action,
}
#[derive(Debug, Clone)]
pub(crate) struct CommandPrompt {
    pub(crate) command: String,
    pub(crate) subject: Option<String>,
    pub(crate) account: String,
    pub(crate) binding: Option<String>,
    pub(crate) created: Instant,
    pub(crate) panel_ref: Option<telegram::CardMessageRef>,
}
fn button(title: impl Into<String>, token: &str, op: &str) -> InlineButton {
    InlineButton::callback(title, format!("op:{token}:{op}"))
}
fn reply_opts(msg: &TgMessage) -> SendOptions {
    SendOptions {
        topic_id: msg.message_thread_id,
        reply_to_message_id: Some(msg.message_id),
        ..Default::default()
    }
}
fn arg_parts(input: &str) -> (&str, &str) {
    input
        .trim()
        .split_once(char::is_whitespace)
        .map(|(a, b)| (a, b.trim()))
        .unwrap_or((input.trim(), ""))
}
fn parse_ai(arg: &str, default: i32, en: bool) -> Result<(i64, String, bool)> {
    let trimmed = arg.trim();
    let (mode, rest) = arg_parts(trimmed);
    if mode == "context" {
        let (raw, prompt) = arg_parts(rest);
        let msg = if en {
            "Usage: /ai context 1-200"
        } else {
            "请使用 /ai context 1-200"
        };
        let count = raw
            .parse::<i64>()
            .ok()
            .filter(|n| (1..=200).contains(n))
            .context(msg)?;
        ensure!(prompt.is_empty(), "{msg}");
        return Ok((count, String::new(), true));
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let mut count: Option<i64> = None;
    let mut prompt_parts: Vec<&str> = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i];
        if let Some(raw_eq) = tok.strip_prefix("--context=") {
            let n = raw_eq
                .parse::<i64>()
                .ok()
                .filter(|n| (1..=200).contains(n))
                .context(if en {
                    "Usage: /ai context 1-200 or /ai --context 1-200 <question>"
                } else {
                    "请使用 /ai context 1-200 或 /ai --context 1-200 问题"
                })?;
            count = Some(n);
            i += 1;
        } else if tok == "-n" || tok == "--context" {
            let raw = tokens.get(i + 1).copied().unwrap_or("");
            let n = raw
                .parse::<i64>()
                .ok()
                .filter(|n| (1..=200).contains(n))
                .context(if en {
                    "Usage: /ai context 1-200 or /ai -n 1-200 <question>"
                } else {
                    "请使用 /ai context 1-200 或 /ai -n 1-200 问题"
                })?;
            count = Some(n);
            i += 2;
        } else {
            prompt_parts.push(tok);
            i += 1;
        }
    }
    let final_count = count.unwrap_or_else(|| default.clamp(1, 200) as i64);
    let final_prompt = if count.is_some() {
        prompt_parts.join(" ")
    } else {
        trimmed.to_string()
    };
    Ok((final_count, final_prompt, false))
}
impl Picker {
    fn render(&self, tok: &str) -> (String, Option<String>, InlineKeyboardMarkup) {
        let pages = self.members.len().div_ceil(PAGE).max(1);
        let page = self.page.min(pages.saturating_sub(1));
        let mut rows = vec![];

        match &self.purpose {
            Purpose::Mention { body, query } => {
                rows.push(vec![button("@所有人", tok, "all")]);
                let buttons = self
                    .members
                    .iter()
                    .enumerate()
                    .skip(page * PAGE)
                    .take(PAGE)
                    .map(|(idx, (wxid, name))| {
                        let mark = if self.selected.contains(&idx) {
                            "✓ "
                        } else {
                            ""
                        };
                        let is_dup = self.members.iter().any(|(id, n)| n == name && id != wxid);
                        let nick = self.nicks.get(wxid).map(String::as_str);
                        let label = format_member_label(wxid, name, nick, is_dup, 20);
                        button(format!("{mark}{label}"), tok, &idx.to_string())
                    })
                    .collect::<Vec<_>>();
                rows.extend(buttons.chunks(2).map(|v| v.to_vec()));
                if pages > 1 {
                    let mut nav = vec![];
                    if page > 0 {
                        nav.push(button("‹ 上一页", tok, "prev"));
                    }
                    nav.push(button(format!("{} / {pages}", page + 1), tok, "noop"));
                    if page + 1 < pages {
                        nav.push(button("下一页 ›", tok, "next"));
                    }
                    rows.push(nav);
                }
                let selected_count = self.selected.len();
                let next_btn = if selected_count > 0 {
                    let label = if !body.is_empty() {
                        format!("确认发送（已选 {selected_count} 人）")
                    } else {
                        format!("下一步（已选 {selected_count} 人）")
                    };
                    button(label, tok, "go").with_style("primary")
                } else {
                    button("下一步", tok, "go")
                };
                rows.push(vec![
                    next_btn,
                    button("❌ 取消", tok, "cancel").with_style("danger"),
                ]);

                let chosen_names: Vec<String> = self
                    .selected
                    .iter()
                    .filter_map(|idx| self.members.get(*idx))
                    .map(|(_, label)| format!("@{label}"))
                    .collect();
                let meta_text = if !query.is_empty() {
                    format!("筛选：{query} · 共 {} 人", self.members.len())
                } else {
                    format!("共 {} 人 · 支持多选", self.members.len())
                };
                let header = format!(
                    "<b>选择要 @ 的群成员</b>（{}）",
                    escape_html(&meta_text)
                );
                let selected_line = if !chosen_names.is_empty() {
                    format!(
                        "\n已选 {} 人：<b>{}</b>\n直接发消息即可发出，或点下方按钮继续（发送 /cancel 取消）。",
                        chosen_names.len(),
                        escape_html(&chosen_names.join("、"))
                    )
                } else {
                    "\n点选 1 位或多位成员后，直接发送消息内容即可。".to_string()
                };
                let mut html = format!("{header}{selected_line}");
                if !body.is_empty() {
                    html += &format!("\n内容：{}", escape_html(&truncate_label(body, 460)));
                }
                let mut rich_blocks = vec![
                    "<h4><b>选择要 @ 的群成员</b></h4>".to_string(),
                    format!("<footer>{}</footer>", escape_html(&meta_text)),
                    "<hr/>".to_string(),
                ];
                if !chosen_names.is_empty() {
                    rich_blocks.push(format!(
                        "<p>已选 {} 人：<b>{}</b></p>",
                        chosen_names.len(),
                        escape_html(&chosen_names.join("、"))
                    ));
                    if !body.is_empty() {
                        rich_blocks.push(format!(
                            "<p>内容：{}</p>",
                            escape_html(&truncate_label(body, 460))
                        ));
                    }
                    rich_blocks.push("<footer>直接发消息即可发出，或点下方按钮继续</footer>".to_string());
                } else {
                    if !body.is_empty() {
                        rich_blocks.push(format!(
                            "<p>内容：{}</p>",
                            escape_html(&truncate_label(body, 460))
                        ));
                    }
                    rich_blocks.push("<footer>点选 1 位或多位成员后，直接发送消息内容即可</footer>".to_string());
                }
                (html, Some(rich_blocks.join("\n")), InlineKeyboardMarkup { rows })
            }
            Purpose::Create(name) => {
                let buttons = self
                    .members
                    .iter()
                    .enumerate()
                    .skip(page * PAGE)
                    .take(PAGE)
                    .map(|(idx, (wxid, mname))| {
                        let mark = if self.selected.contains(&idx) {
                            "✓ "
                        } else {
                            ""
                        };
                        let is_dup = self.members.iter().any(|(id, n)| n == mname && id != wxid);
                        let nick = self.nicks.get(wxid).map(String::as_str);
                        let label = format_member_label(wxid, mname, nick, is_dup, 14);
                        button(format!("{mark}{label}"), tok, &idx.to_string())
                    })
                    .collect::<Vec<_>>();
                rows.extend(buttons.chunks(2).map(|v| v.to_vec()));
                if pages > 1 {
                    let mut nav = vec![];
                    if page > 0 {
                        nav.push(button("‹ 上一页", tok, "prev"));
                    }
                    nav.push(button(format!("{}/{pages}", page + 1), tok, "noop"));
                    if page + 1 < pages {
                        nav.push(button("下一页 ›", tok, "next"));
                    }
                    rows.push(nav);
                }
                let ready = self.ready();
                let go_btn = if ready {
                    button(format!("✅ 创建群聊 ({}人)", self.selected.len()), tok, "go")
                        .with_style("success")
                } else {
                    button("至少选 2 人", tok, "go")
                };
                rows.push(vec![go_btn, button("取消", tok, "cancel")]);

                let selected_names: Vec<&str> = self
                    .selected
                    .iter()
                    .filter_map(|idx| self.members.get(*idx).map(|(_, n)| n.as_str()))
                    .collect();
                let mut lines = vec!["<b>👥 发起微信群聊</b>".to_string()];
                if !name.is_empty() {
                    lines.push(format!("预设群名称：<code>{}</code>", escape_html(name)));
                }
                if !selected_names.is_empty() {
                    let preview = selected_names
                        .iter()
                        .take(8)
                        .copied()
                        .collect::<Vec<_>>()
                        .join("、");
                    let more = if selected_names.len() > 8 {
                        format!(" 等 {} 人", selected_names.len())
                    } else {
                        String::new()
                    };
                    lines.push(format!(
                        "已选 <b>{}</b> 人：{}{more}",
                        selected_names.len(),
                        escape_html(&preview)
                    ));
                } else {
                    lines.push(format!(
                        "<i>请点选至少 2 位好友（共 {} 位可选，第 {}/{pages} 页）</i>",
                        self.members.len(),
                        page + 1
                    ));
                }
                let html = lines.join("\n\n");
                let rich = bridge_core::html_to_rich_html(&html);
                (html, Some(rich), InlineKeyboardMarkup { rows })
            }
            Purpose::Invite { room_name } => {
                let buttons = self
                    .members
                    .iter()
                    .enumerate()
                    .skip(page * PAGE)
                    .take(PAGE)
                    .map(|(idx, (wxid, mname))| {
                        let mark = if self.selected.contains(&idx) {
                            "✓ "
                        } else {
                            ""
                        };
                        let is_dup = self.members.iter().any(|(id, n)| n == mname && id != wxid);
                        let nick = self.nicks.get(wxid).map(String::as_str);
                        let label = format_member_label(wxid, mname, nick, is_dup, 14);
                        button(format!("{mark}{label}"), tok, &idx.to_string())
                    })
                    .collect::<Vec<_>>();
                rows.extend(buttons.chunks(2).map(|v| v.to_vec()));
                if pages > 1 {
                    let mut nav = vec![];
                    if page > 0 {
                        nav.push(button("‹ 上一页", tok, "prev"));
                    }
                    nav.push(button(format!("{}/{pages}", page + 1), tok, "noop"));
                    if page + 1 < pages {
                        nav.push(button("下一页 ›", tok, "next"));
                    }
                    rows.push(nav);
                }
                let ready = self.ready();
                let go_btn = if ready {
                    button(format!("✅ 确认邀请 ({}人)", self.selected.len()), tok, "go")
                        .with_style("success")
                } else {
                    button("请选择好友", tok, "go")
                };
                rows.push(vec![go_btn, button("取消", tok, "cancel")]);

                let selected_names: Vec<&str> = self
                    .selected
                    .iter()
                    .filter_map(|idx| self.members.get(*idx).map(|(_, n)| n.as_str()))
                    .collect();
                let mut lines = vec![format!(
                    "<b>➕ 邀请好友进群 · {}</b>",
                    escape_html(room_name)
                )];
                if !selected_names.is_empty() {
                    let preview = selected_names
                        .iter()
                        .take(8)
                        .copied()
                        .collect::<Vec<_>>()
                        .join("、");
                    let more = if selected_names.len() > 8 {
                        format!(" 等 {} 人", selected_names.len())
                    } else {
                        String::new()
                    };
                    lines.push(format!(
                        "已选 <b>{}</b> 人：{}{more}",
                        selected_names.len(),
                        escape_html(&preview)
                    ));
                } else {
                    lines.push(format!(
                        "<i>请点选至少 1 位好友（共 {} 位可选，第 {}/{pages} 页）</i>",
                        self.members.len(),
                        page + 1
                    ));
                }
                let html = lines.join("\n\n");
                let rich = bridge_core::html_to_rich_html(&html);
                (html, Some(rich), InlineKeyboardMarkup { rows })
            }
        }
    }
    fn ready(&self) -> bool {
        match self.purpose {
            Purpose::Create(_) => (2..=40).contains(&self.selected.len()),
            Purpose::Invite { .. } => (1..=40).contains(&self.selected.len()),
            Purpose::Mention { .. } => self.all || (1..=20).contains(&self.selected.len()),
        }
    }
    fn toggle(&mut self, op: &str) -> Result<()> {
        match op {
            "noop" => return Ok(()),
            "next" if (self.page + 1) * PAGE < self.members.len() => self.page += 1,
            "prev" if self.page > 0 => self.page -= 1,
            "all" if matches!(self.purpose, Purpose::Mention { .. }) => {
                self.selected.clear();
                self.all = !self.all;
            }
            _ => {
                let idx = op
                    .parse::<usize>()
                    .ok()
                    .filter(|i| *i < self.members.len())
                    .context("选项已失效")?;
                self.all = false;
                if !self.selected.remove(&idx) {
                    if matches!(self.purpose, Purpose::Mention { .. }) {
                        ensure!(self.selected.len() < 20, "单条消息最多 @ 20 位成员");
                    } else {
                        ensure!(self.selected.len() < 40, "单次最多选择 40 位好友");
                    }
                    self.selected.insert(idx);
                }
            }
        }
        Ok(())
    }
    fn choices(&self) -> Vec<(String, String)> {
        if self.all {
            vec![("notify@all".into(), "所有人".into())]
        } else {
            self.selected
                .iter()
                .filter_map(|&i| self.members.get(i).cloned())
                .collect()
        }
    }
}

fn decode_qr_luma(img: image::GrayImage) -> Result<Vec<String>> {
    let mut prepared = rqrr::PreparedImage::prepare(img);
    let mut out = Vec::new();
    for g in prepared.detect_grids() {
        if let Ok((_, s)) = g.decode()
            && !out.contains(&s)
        {
            out.push(s);
        }
    }
    Ok(out)
}

fn decode_qr(bytes: Vec<u8>) -> Result<String> {
    ensure!(bytes.len() <= 10 * 1024 * 1024, "二维码图片过大");
    let reader = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format()?;
    let (w, h) = reader.into_dimensions()?;
    ensure!(
        u64::from(w) * u64::from(h) <= 25_000_000,
        "二维码图片分辨率过高"
    );
    let img = image::load_from_memory(&bytes)?
        .thumbnail(2048, 2048)
        .into_luma8();
    let mut candidates: Vec<image::GrayImage> = Vec::with_capacity(7);
    candidates.push(img.clone());
    // Inverted grayscale pass (light-on-dark QR codes).
    let mut inverted = img.clone();
    for px in inverted.pixels_mut() {
        px.0[0] = 255u8.saturating_sub(px.0[0]);
    }
    candidates.push(inverted);
    // Contrast-normalized grayscale pass (low-contrast screenshots).
    let (mut min_v, mut max_v) = (255u8, 0u8);
    for px in img.pixels() {
        min_v = min_v.min(px.0[0]);
        max_v = max_v.max(px.0[0]);
    }
    if max_v > min_v && (max_v - min_v) < 220 {
        let span = u32::from(max_v - min_v);
        let mut stretched = img.clone();
        for px in stretched.pixels_mut() {
            let v = u32::from(px.0[0].saturating_sub(min_v)) * 255 / span;
            px.0[0] = v.min(255) as u8;
        }
        candidates.push(stretched);
    }
    // 4 half-crops (top, bottom, left, right) for tall/wide screenshots with QR in one region (`v6` parity).
    let (iw, ih) = img.dimensions();
    if iw >= 64 && ih >= 64 {
        let half_h = ih / 2;
        let half_w = iw / 2;
        candidates.push(image::imageops::crop_imm(&img, 0, 0, iw, half_h).to_image());
        candidates.push(image::imageops::crop_imm(&img, 0, ih - half_h, iw, half_h).to_image());
        candidates.push(image::imageops::crop_imm(&img, 0, 0, half_w, ih).to_image());
        candidates.push(image::imageops::crop_imm(&img, iw - half_w, 0, half_w, ih).to_image());
    }
    for pass in candidates {
        let decoded = decode_qr_luma(pass)?;
        if !decoded.is_empty() {
            ensure!(decoded.len() == 1, "请一次只提供一个二维码");
            return Ok(decoded.into_iter().next().unwrap());
        }
    }
    anyhow::bail!("无法识别二维码，请发送清晰截图或链接")
}
impl Bridge {
    pub(crate) async fn effective_ai_context_limit(&self) -> i32 {
        // Explicit saved `v6_bot_config` (`aiContextLimit`) takes precedence over `AI_CONTEXT_LIMIT`
        // even when explicitly set back to 20 via `/ai context 20` (`v6` parity).
        if let Ok(Some(saved_cfg)) = self.store.get_v6_bot_config().await
            && saved_cfg.ai_context_limit > 0
        {
            return saved_cfg.ai_context_limit.clamp(1, 200);
        }
        let cfg_limit = self.runtime_cfg.read().await.ai_context_limit;
        if cfg_limit > 0 && cfg_limit != 20 {
            return cfg_limit.clamp(1, 200);
        }
        if let Ok(Some(raw)) = bridge_webui::v6_setting(self.store.as_ref(), "AI_CONTEXT_LIMIT").await
            && let Ok(parsed) = raw.trim().parse::<i32>()
            && parsed > 0
        {
            return parsed.clamp(1, 200);
        }
        if cfg_limit > 0 {
            cfg_limit.clamp(1, 200)
        } else {
            20
        }
    }

    pub(crate) async fn ai_args(&self, arg: &str, en: bool) -> Result<(i64, String)> {
        let default_limit = self.effective_ai_context_limit().await;
        let (n, prompt, save) = parse_ai(arg, default_limit, en)?;
        if save {
            let mut cfg = self.runtime_cfg.write().await;
            let mut next = cfg.clone();
            next.ai_context_limit = n as i32;
            self.store
                .save_v6_bot_config(&next)
                .await
                .context(if en {
                    "Failed to save AI context limit"
                } else {
                    "上下文设置保存失败"
                })?;
            *cfg = next;
            // the caller displays this confirmation without making a model request
            return Ok((0, n.to_string()));
        }
        Ok((n, prompt))
    }
    async fn current_target(&self, msg: &TgMessage) -> Result<Option<String>> {
        Ok(self
            .store
            .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
            .await?
            .map(|b| b.wxid))
    }
    async fn prompt_for(&self, msg: &TgMessage, cmd: &str, account: &str, target: Option<String>) {
        let mut state = self.interactions.lock().await;
        state.clear_pending_prompt(&scope(msg));
        state.pending_mentions.remove(&scope(msg));
        state.command_prompts.insert(
            scope(msg),
            CommandPrompt {
                command: cmd.into(),
                subject: None,
                account: account.into(),
                binding: target,
                created: Instant::now(),
                panel_ref: None,
            },
        );
    }
    pub(crate) async fn handle_pending_command(&self, msg: &TgMessage) -> bool {
        if msg.real_reply().is_some() && msg.text.as_deref().is_some_and(|t| t.trim() == "收藏") {
            let reply = match self.collect_reply(msg).await {
                Ok(Some(text)) => text,
                Ok(None) => return false,
                Err(e) => crate::commands::collection::sanitize_collection_error(&e),
            };
            let target_id = msg.real_reply().map(|r| r.message_id).unwrap_or(msg.message_id);
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    &reply,
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        reply_to_message_id: Some(target_id),
                        disable_link_preview: Some(true),
                        ..Default::default()
                    },
                )
                .await;
            return true;
        }
        let Some(p) = self
            .interactions
            .lock()
            .await
            .command_prompts
            .remove(&scope(msg))
        else {
            return false;
        };
        let _route_guard = self.group_create_lock.read().await;
        let binding_ok = (p.command == "/remark" && p.subject.is_some())
            || matches!(self.current_target(msg).await, Ok(t) if t == p.binding);
        if p.created.elapsed() > Duration::from_secs(600)
            || self.active_wxid().await.as_deref() != Some(&p.account)
            || !binding_ok
        {
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    "操作已过期或绑定已改变，消息未发送。",
                    &reply_opts(msg),
                )
                .await;
            return true;
        }
        let text = msg.text.as_deref().unwrap_or("").trim();
        let override_target = p.subject.as_deref();
        if let Some(panel_ref) = p.panel_ref {
            match self
                .extra_action_with_target(msg, &p.command, text, true, None, override_target)
                .await
            {
                Ok(Some(banner)) => {
                    self.show_group_panel_card_ref(
                        msg.chat.id,
                        msg.message_thread_id,
                        Some(&panel_ref),
                        Some(&banner),
                    )
                    .await;
                }
                Ok(None) => {}
                Err(e) => {
                    let banner = format!("❌ 操作失败：{}", escape_html(&e.to_string()));
                    self.show_group_panel_card_ref(
                        msg.chat.id,
                        msg.message_thread_id,
                        Some(&panel_ref),
                        Some(&banner),
                    )
                    .await;
                }
            }
            return true;
        }
        let reply = match self
            .extra_action_with_target(msg, &p.command, text, true, None, override_target)
            .await
        {
            Ok(Some(s)) => s,
            Ok(None) => return true,
            Err(e) => escape_html(&e.to_string()),
        };
        let _ = self
            .tg
            .send_message(msg.chat.id, &reply, &reply_opts(msg))
            .await;
        true
    }
    pub(crate) async fn run_extra(&self, msg: &TgMessage, cmd: &str, arg: &str, prompted: bool) {
        Box::pin(self.run_extra_with_ref(msg, cmd, arg, prompted, None)).await;
    }

    pub(crate) async fn run_extra_with_ref(
        &self,
        msg: &TgMessage,
        cmd: &str,
        arg: &str,
        prompted: bool,
        edit_ref: Option<&telegram::CardMessageRef>,
    ) {
        let reply = match Box::pin(self.extra_action_with_ref(msg, cmd, arg, prompted, edit_ref))
            .await
        {
            Ok(Some(s)) => s,
            Ok(None) => return,
            Err(e) => escape_html(&e.to_string()),
        };
        let mut opts = reply_opts(msg);
        if cmd == "/location" && msg.chat.is_forum != Some(true) {
            opts.topic_id = None;
        }
        let _ = self.tg.send_message(msg.chat.id, &reply, &opts).await;
    }

    async fn extra_action_with_ref(
        &self,
        msg: &TgMessage,
        cmd: &str,
        arg: &str,
        prompted: bool,
        edit_ref: Option<&telegram::CardMessageRef>,
    ) -> Result<Option<String>> {
        self.extra_action_with_target(msg, cmd, arg, prompted, edit_ref, None)
            .await
    }

    async fn extra_action_with_target(
        &self,
        msg: &TgMessage,
        cmd: &str,
        arg: &str,
        prompted: bool,
        edit_ref: Option<&telegram::CardMessageRef>,
        override_target: Option<&str>,
    ) -> Result<Option<String>> {
        if cmd == "/location" {
            self.restore_location(msg).await?;
            return Ok(None);
        }
        let en = self.is_en().await;
        let account = self.active_wxid().await.context(if en {
            "Please log in to WeChat first."
        } else {
            "请先登录微信"
        })?;
        let binding = self.current_target(msg).await?;
        let mut heading = String::new();
        let action = match cmd {
            "/rename" | "/announce" => {
                let room = binding
                    .as_deref()
                    .filter(|v| v.ends_with("@chatroom"))
                    .context("请在绑定微信群的会话中操作")?;
                if arg.is_empty() && !prompted {
                    if cmd == "/rename" {
                        // Bare `/rename` opens the group management panel directly without early admin blocking (`v6` parity).
                        self.show_group_panel_card_ref(
                            msg.chat.id,
                            msg.message_thread_id,
                            edit_ref,
                            None,
                        )
                        .await;
                        return Ok(None);
                    }
                    let meta = self
                        .wx
                        .get_chatroom_meta(&account, room)
                        .await
                        .ok();
                    if let Some(ref m) = meta
                        && !m.owner_wxid.trim().is_empty()
                    {
                        let _ = self
                            .store
                            .set_kv(&format!("room-owner:{room}"), m.owner_wxid.trim())
                            .await;
                    }
                    let cached_owner = self
                        .store
                        .get_kv(&format!("room-owner:{room}"))
                        .await
                        .ok()
                        .flatten();
                    let live_owner_known = meta
                        .as_ref()
                        .is_some_and(|m| !m.owner_wxid.trim().is_empty());
                    let is_admin = meta
                        .as_ref()
                        .is_some_and(|m| m.is_admin || m.owner_wxid == account)
                        || (!live_owner_known
                            && cached_owner.as_deref() == Some(account.as_str()));
                    if !is_admin {
                        bail!("仅群主或群管理员可以修改群公告。");
                    }
                    self.prompt_for(msg, cmd, &account, binding).await;
                    let html = "<b>📢 修改群公告</b>\n\n请直接回复新群公告内容（发送 <code>-</code> 清空，发送 <code>/cancel</code> 取消）：";
                    let kb = InlineKeyboardMarkup::single_row(vec![
                        InlineButton::callback("❌ 取消", "gm:cancel"),
                    ]);
                    let compat = self.is_compat_mode(msg.chat.id).await;
                    let _ = self
                        .tg
                        .deliver_rich_card_ref(
                            msg.chat.id,
                            html,
                            None,
                            None,
                            edit_ref,
                            &SendOptions {
                                topic_id: msg.message_thread_id,
                                reply_markup: Some(kb),
                                ..Default::default()
                            },
                            compat,
                        )
                        .await;
                    return Ok(None);
                }
                ensure!(!arg.trim().is_empty(), "请输入文字内容");
                let cached_owner = self
                    .store
                    .get_kv(&format!("room-owner:{room}"))
                    .await
                    .ok()
                    .flatten();
                if cmd == "/rename" {
                    self.wx
                        .set_chatroom_name_with_fallback(
                            &account,
                            room,
                            arg,
                            cached_owner.as_deref(),
                        )
                        .await?;
                    let mut tg_synced = false;
                    let (target_title, avatar_url) =
                        if let Some(mut info) = self.store.get_room(room).await? {
                            info.name = arg.trim().into();
                            let _ = self.store.upsert_room(&info).await;
                            let title = self
                                .group_title(true, &info.name, &info.remark, room)
                                .await;
                            (title, info.avatar_url)
                        } else {
                            let title = self.group_title(true, arg.trim(), "", room).await;
                            (title, String::new())
                        };
                    if let Some(b) = self.store.get_binding_by_wxid(room).await? {
                        tg_synced = self
                            .sync_telegram_binding_metadata(
                                &b,
                                &target_title,
                                &avatar_url,
                                false,
                            )
                            .await;
                    }
                    let done = if tg_synced {
                        format!(
                            "✅ 群实际名称已更新为：<b>{}</b>\n已同步更新绑定的 Telegram 群名称。",
                            escape_html(arg.trim())
                        )
                    } else {
                        format!("✅ 群实际名称已更新为：<b>{}</b>", escape_html(arg.trim()))
                    };
                    if !prompted && msg.chat.id < 0 {
                        self.show_group_panel_card(
                            msg.chat.id,
                            msg.message_thread_id,
                            None,
                            Some(&done),
                        )
                        .await;
                        return Ok(None);
                    }
                    return Ok(Some(done));
                }
                self.wx
                    .set_chatroom_announcement_with_fallback(
                        &account,
                        room,
                        arg,
                        cached_owner.as_deref(),
                    )
                    .await?;
                let done = if arg == "-" || arg.eq_ignore_ascii_case("clear") {
                    "✅ 已清空群公告".to_string()
                } else {
                    let preview: String = arg.trim().chars().take(120).collect();
                    let suffix = if arg.trim().chars().count() > 120 { "…" } else { "" };
                    format!("✅ 群公告已发布：<b>{}{suffix}</b>", escape_html(&preview))
                };
                if !prompted && msg.chat.id < 0 {
                    self.show_group_panel_card(
                        msg.chat.id,
                        msg.message_thread_id,
                        None,
                        Some(&done),
                    )
                    .await;
                    return Ok(None);
                }
                return Ok(Some(done));
            }
            "/nick" | "/remark" => {
                let target = if let Some(explicit) = override_target {
                    Some(explicit.to_string())
                } else if msg.chat.id > 0 && !arg.is_empty() {
                    Some(arg_parts(arg).0.to_string())
                } else {
                    binding.clone()
                };
                let target = target.context(if cmd == "/nick" {
                    "请在微信群聊对应的 Telegram 群组/话题中使用 <code>/nick 新昵称</code>（传 <code>-</code> 清空），或直接发送 <code>/nick</code> 进入输入模式；\n也可在私聊中使用 <code>/nick 群ID@chatroom 新昵称</code>。"
                } else {
                    "请在好友对应的 Telegram 群组中使用 <code>/remark 新备注</code>（传 <code>-</code> 清空），或直接发送 <code>/remark</code> 进入输入模式；\n也可在私聊中使用 <code>/remark 好友wxid 新备注</code>。"
                })?;
                if cmd == "/nick" && !target.ends_with("@chatroom") {
                    bail!("仅支持在微信群聊对应的 Telegram 群组/话题中修改自己在群内的昵称。");
                }
                if cmd == "/remark" && !target.ends_with("@chatroom") {
                    let is_official = target.starts_with("gh_")
                        || target == "app"
                        || target.ends_with("@app")
                        || (!target.ends_with("@openim")
                            && self
                                .store
                                .get_contact(&target)
                                .await
                                .ok()
                                .flatten()
                                .and_then(|c| bridge_core::is_official_verify_flag(c.verify_flag))
                                == Some(true));
                    if is_official || crate::commands::is_system_wechat_id(&target) {
                        bail!("暂不支持修改公众号或系统账号备注。");
                    }
                }
                let input = if override_target.is_some() {
                    arg
                } else if msg.chat.id > 0 {
                    arg_parts(arg).1
                } else {
                    arg
                };
                let target_name = if target.ends_with("@chatroom") {
                    self.store
                        .get_room(&target)
                        .await
                        .ok()
                        .flatten()
                        .map(|r| r.display_name().to_string())
                        .unwrap_or_else(|| target.clone())
                } else {
                    self.store
                        .get_contact(&target)
                        .await
                        .ok()
                        .flatten()
                        .map(|c| c.display_name().to_string())
                        .unwrap_or_else(|| target.clone())
                };
                if input.is_empty() && !prompted {
                    if cmd == "/remark" && target.ends_with("@chatroom") && msg.chat.id < 0 {
                        // Bare `/remark` in a bound WeChat group opens the group panel (`v6` parity).
                        self.show_group_panel_card_ref(
                            msg.chat.id,
                            msg.message_thread_id,
                            edit_ref,
                            None,
                        )
                        .await;
                        return Ok(None);
                    }
                    self.prompt_for(msg, cmd, &account, binding).await;
                    if msg.chat.id > 0
                        && let Some(p) = self
                            .interactions
                            .lock()
                            .await
                            .command_prompts
                            .get_mut(&scope(msg))
                    {
                        p.subject = Some(target.clone());
                    }
                    let prompt = if cmd == "/nick" {
                        format!(
                            "请直接发送你在群 <b>{}</b> 内的新昵称（发送 <code>-</code> 清空自定义昵称，发送 <code>/cancel</code> 取消）。",
                            escape_html(&target_name)
                        )
                    } else if target.ends_with("@chatroom") {
                        "请直接发送新的群备注（发送 <code>-</code> 清空，仅自己可见，发送 <code>/cancel</code> 取消）。".to_string()
                    } else {
                        format!(
                            "请直接发送给 <b>{}</b> 设置的新备注（发送 <code>-</code> 清空备注，发送 <code>/cancel</code> 取消）。",
                            escape_html(&target_name)
                        )
                    };
                    return Ok(Some(prompt));
                }
                ensure!(!input.is_empty(), "请输入要修改的内容");
                let value = if input == "-" || input.eq_ignore_ascii_case("clear") {
                    ""
                } else {
                    input
                };
                let tg_synced = self.edit_name(&account, &target, cmd, value).await?;
                let done_text = if cmd == "/nick" {
                    if value.is_empty() {
                        format!(
                            "✅ 已清空你在群 <b>{}</b> 内的自定义昵称（恢复为默认微信昵称）",
                            escape_html(&target_name)
                        )
                    } else {
                        format!(
                            "✅ 已将你在群 <b>{}</b> 内的昵称修改为：<b>{}</b>",
                            escape_html(&target_name),
                            escape_html(value)
                        )
                    }
                } else if target.ends_with("@chatroom") {
                    if value.is_empty() {
                        if tg_synced {
                            "✅ 已清空群备注\n已同步更新绑定的 Telegram 群名称。".to_string()
                        } else {
                            "✅ 已清空群备注".to_string()
                        }
                    } else if tg_synced {
                        format!(
                            "✅ 群备注已更新为：<b>{}</b>\n已同步更新绑定的 Telegram 群名称。",
                            escape_html(value)
                        )
                    } else {
                        format!("✅ 群备注已更新为：<b>{}</b>", escape_html(value))
                    }
                } else if value.is_empty() {
                    if tg_synced {
                        "✅ 已清空好友备注\n已同步更新绑定的 Telegram 群名称。".to_string()
                    } else {
                        "✅ 已清空好友备注".to_string()
                    }
                } else if tg_synced {
                    format!(
                        "✅ 好友备注已更新为：<b>{}</b>\n已同步更新绑定的 Telegram 群名称。",
                        escape_html(value)
                    )
                } else {
                    format!("✅ 好友备注已更新为：<b>{}</b>", escape_html(value))
                };
                if !prompted && msg.chat.id < 0 && cmd == "/remark" && target.ends_with("@chatroom")
                {
                    self.show_group_panel_card(
                        msg.chat.id,
                        msg.message_thread_id,
                        None,
                        Some(&done_text),
                    )
                    .await;
                    return Ok(None);
                }
                return Ok(Some(done_text));
            }
            "/follow" | "/add" => {
                let official = cmd == "/follow";
                let qr = if prompted
                    || (official
                        && (msg.photo.as_ref().is_some_and(|p| !p.is_empty())
                            || msg.document.is_some()))
                {
                    Some(msg)
                } else {
                    msg.real_reply()
                };
                let input = if arg.is_empty() && official {
                    if let Some(qr) = qr {
                        let image_file = qr
                            .photo
                            .as_ref()
                            .and_then(|a| a.last().map(|p| &p.file_id))
                            .or_else(|| {
                                qr.document
                                    .as_ref()
                                    .filter(|d| {
                                        d.mime_type
                                            .as_deref()
                                            .is_some_and(|m| m.starts_with("image/"))
                                    })
                                    .map(|d| &d.file_id)
                            });
                        if let Some(file) = image_file {
                            let bytes = self.tg.download_file_bytes(file).await?.1;
                            tokio::task::spawn_blocking(move || decode_qr(bytes)).await??
                        } else if let Some(text) = qr.text.as_deref()
                            && !text.trim().starts_with('/')
                        {
                            let t = text.trim();
                            let looks_like_url = t.starts_with("http://")
                                || t.starts_with("https://")
                                || t.starts_with("weixin://")
                                || t.contains("weixin.qq.com");
                            if !looks_like_url {
                                if prompted {
                                    // Keep pending /follow prompt alive on non-URL text (`v6` parity).
                                    self.prompt_for(msg, cmd, &account, binding.clone()).await;
                                }
                                return Ok(Some(
                                    "请发送公众号二维码图片或有效的二维码链接（支持 http/https/weixin://，发送 /cancel 取消）。".into(),
                                ));
                            }
                            t.to_owned()
                        } else {
                            if prompted {
                                self.prompt_for(msg, cmd, &account, binding.clone()).await;
                            }
                            return Ok(Some(
                                "请发送公众号二维码图片（image/*）或二维码链接（发送 /cancel 取消）。".into(),
                            ));
                        }
                    } else {
                        self.prompt_for(msg, cmd, &account, binding).await;
                        return Ok(Some(
                            "请直接发送公众号二维码图片或二维码链接（支持截图，发送 /cancel 取消）。\n也可以回复已有二维码图片并发送 /follow，或直接发送 <code>/follow 二维码链接</code>。".into(),
                        ));
                    }
                } else {
                    arg.to_string()
                };
                let en = self.is_en().await;
                ensure!(
                    !input.is_empty(),
                    if en {
                        "Please provide a phone number after /add, e.g. /add 18888888888"
                    } else {
                        "请在 /add 命令后面加上你要添加的联系人的手机号，例如：/add 18888888888"
                    }
                );
                let (v1, v2, name) = self
                    .wx
                    .lookup_friend(&account, &input, official)
                    .await
                    .map_err(|e| {
                        if en && !official {
                            anyhow::anyhow!("Failed to find contact: {e}")
                        } else {
                            e
                        }
                    })?;
                let display_title = if name.trim().is_empty() {
                    input.clone()
                } else {
                    name
                };
                if !official {
                    // Exact `v6` behavior: `/add <phone>` sends the friend request immediately without extra confirmation step.
                    let greeting = if en { "Hello" } else { "你好" };
                    self.wx
                        .send_friend_request(&account, &v1, &v2, 3, greeting)
                        .await?;
                    return Ok(Some(if en {
                        "Friend request sent".into()
                    } else {
                        "好友请求已发送".into()
                    }));
                }
                let sig = self
                    .wx
                    .get_contact_profile(&account, &v1)
                    .await
                    .ok()
                    .flatten()
                    .map(|p| p.signature.trim().chars().take(200).collect::<String>())
                    .filter(|s| !s.is_empty());
                heading = if let Some(ref s) = sig {
                    format!(
                        "<b>{}</b> · 公众号\n\n<i>{}</i>",
                        escape_html(&display_title),
                        escape_html(s)
                    )
                } else {
                    format!("<b>{}</b> · 公众号", escape_html(&display_title))
                };
                Action::Friend {
                    official,
                    v1,
                    v2,
                    title: display_title,
                    signature: sig,
                }
            }
            "/creategroup" | "/invite" | "/at" => {
                let (query, body) = arg_parts(arg);
                let selected = BTreeSet::new();
                let mut all = false;
                let (purpose, members, nicks) = if cmd == "/at" {
                    let room = binding
                        .as_deref()
                        .filter(|v| v.ends_with("@chatroom"))
                        .context("请在已绑定的微信群聊中使用 /at。")?;
                    let raw_members = {
                        let cached = self.store.list_room_members(room).await?;
                        if !cached.is_empty() {
                            cached
                        } else if let Ok(live_members) =
                            self.wx.get_chatroom_members(&account, room).await
                            && !live_members.is_empty()
                        {
                            let _ = self.store.upsert_room_members(&live_members).await;
                            live_members
                        } else {
                            Vec::new()
                        }
                    };
                    let member_nicks: BTreeMap<String, String> = raw_members
                        .iter()
                        .filter(|m| !m.nickname.trim().is_empty())
                        .map(|m| (m.wxid.clone(), m.nickname.trim().to_string()))
                        .collect();
                    let mut people = raw_members
                        .into_iter()
                        .filter(|m| m.wxid != account)
                        .map(|m| (m.wxid.clone(), m.best_name().to_owned()))
                        .collect::<Vec<_>>();
                    let mut content = body.to_string();
                    let mut allow_direct = false;
                    let mut filter_query = String::new();
                    let reply_link = if let Some(reply) = msg.real_reply() {
                        self.store
                            .find_link_by_tg(msg.chat.id, reply.message_id)
                            .await?
                            .filter(|l| {
                                l.wx_conversation_id == room
                                    && l.tg_topic_id == msg.message_thread_id
                                    && !l.wx_sender_id.is_empty()
                            })
                    } else {
                        None
                    };
                    if let Some(raw_link) = reply_link {
                        ensure!(
                            raw_link.wx_sender_id != account,
                            "这条消息是你自己发的，无法 @ 自己。"
                        );
                        people.retain(|(id, _)| *id == raw_link.wx_sender_id);
                        if people.is_empty() {
                            let resolved_name = self
                                .resolve_member_mention_name(
                                    room,
                                    &raw_link.wx_sender_id,
                                    Some(&raw_link.wx_msg_id),
                                )
                                .await;
                            people.push((raw_link.wx_sender_id.clone(), resolved_name));
                        }
                        content = arg.into();
                        allow_direct = true;
                    } else if !query.is_empty() {
                        let raw_trimmed = arg.trim().trim_start_matches('@');
                        let q = query.trim_start_matches('@');
                        if q == "所有人" || q.eq_ignore_ascii_case("all") {
                            all = true;
                            allow_direct = true;
                        } else {
                            // Support member names containing spaces by preferring longest prefix match.
                            type SpacedMentionMatch = (Vec<(String, String)>, String, String);
                            let mut spaced_match: Option<SpacedMentionMatch> = None;
                            let mut best_len = 0usize;
                            for (id, name) in &people {
                                if !name.contains(' ') {
                                    continue;
                                }
                                let prefix: String =
                                    raw_trimmed.chars().take(name.chars().count()).collect();
                                if prefix.to_lowercase() == name.to_lowercase() {
                                    let rest_after = &raw_trimmed[prefix.len()..];
                                    if rest_after.is_empty()
                                        || rest_after.starts_with(char::is_whitespace)
                                    {
                                        if name.len() > best_len {
                                            best_len = name.len();
                                            spaced_match = Some((
                                                vec![(id.clone(), name.clone())],
                                                name.clone(),
                                                rest_after.trim().to_string(),
                                            ));
                                        } else if name.len() == best_len
                                            && let Some((ref mut list, _, _)) = spaced_match
                                        {
                                            list.push((id.clone(), name.clone()));
                                        }
                                    }
                                }
                            }
                            if let Some((matched, matched_q, rest_body)) = spaced_match {
                                people = matched;
                                filter_query = matched_q;
                                content = rest_body;
                                allow_direct = people.len() == 1 && !content.is_empty();
                            } else {
                                filter_query = q.to_string();
                                people.retain(|(id, n)| {
                                    id == q || n.to_lowercase().contains(&q.to_lowercase())
                                });
                                allow_direct = people.len() == 1 && !content.is_empty();
                            }
                        }
                    }
                    if !all && people.len() > 1 && !content.is_empty() && !filter_query.is_empty() {
                        let original_plain = format!("@{filter_query} {content}");
                        self.open_at_disambiguation(
                            msg,
                            &account,
                            room,
                            &original_plain,
                            String::new(),
                            Vec::new(),
                            &filter_query,
                            format!(" {content}"),
                            people,
                        )
                        .await;
                        return Ok(None);
                    }
                    if !all && people.is_empty() {
                        if !filter_query.is_empty() {
                            bail!(
                                "未找到匹配「{}」的群成员，发送 /at 查看全部成员。",
                                filter_query
                            );
                        }
                        bail!("当前微信群聊没有其他可 @ 的成员。");
                    }
                    if allow_direct {
                        let who = if all {
                            vec![("notify@all".to_owned(), "所有人".to_owned())]
                        } else {
                            vec![people[0].clone()]
                        };
                        if !content.is_empty() {
                            self.send_mention(msg, &account, room, &who, &content)
                                .await?;
                            return Ok(None);
                        }
                        // Exact v6 flow: send an ephemeral prompt card with `[❌ 取消 (danger)]`
                        // and arm `pending_mentions` immediately.
                        let prompt_token = uuid::Uuid::new_v4().simple().to_string();
                        let label_text = if all {
                            "@所有人".to_string()
                        } else {
                            format!("@{}", who[0].1)
                        };
                        let prompt_html = format!(
                            "已选择 <b>{}</b>，请直接发送消息内容。",
                            escape_html(&label_text)
                        );
                        let kb = InlineKeyboardMarkup::single_row(vec![
                            button("❌ 取消", &prompt_token, "cancel").with_style("danger"),
                        ]);
                        let user_id = msg
                            .from
                            .as_ref()
                            .filter(|u| !u.is_bot)
                            .map(|u| u.id)
                            .or_else(|| {
                                let owner = self.owner_id();
                                (owner > 0).then_some(owner)
                            });
                        let compat = self.is_compat_mode(msg.chat.id).await;
                        let delivered = self
                            .tg
                            .deliver_rich_card_ref(
                                msg.chat.id,
                                &prompt_html,
                                None,
                                None,
                                None,
                                &SendOptions {
                                    topic_id: msg.message_thread_id,
                                    reply_markup: Some(kb),
                                    ephemeral_user_id: user_id,
                                    ..Default::default()
                                },
                                compat,
                            )
                            .await
                            .context("无法打开操作面板")?;
                        let panel_ref = delivered.card_ref(msg.chat.id, user_id);
                        let (ids, labels): (Vec<_>, Vec<_>) = who.into_iter().unzip();
                        let room_wxid = room.to_string();
                        let mut store = self.interactions.lock().await;
                        store
                            .command_cards
                            .retain(|_, c| c.created.elapsed() < Duration::from_secs(600));
                        store.command_cards.insert(
                            prompt_token.clone(),
                            CommandCard {
                                scope: scope(msg),
                                account,
                                binding,
                                created: Instant::now(),
                                action: Action::MentionPrompt,
                            },
                        );
                        store.pending_mentions.insert(
                            scope(msg),
                            PendingMentionSend {
                                room_wxid,
                                at_wxids: ids,
                                at_labels: labels,
                                panel_ref,
                                ticket_id: Some(prompt_token),
                            },
                        );
                        return Ok(None);
                    }
                    (
                        Purpose::Mention {
                            body: content,
                            query: filter_query,
                        },
                        people,
                        member_nicks,
                    )
                } else {
                    let raw_contacts: Vec<_> = self
                        .store
                        .list_contacts((cmd == "/invite" && !arg.is_empty()).then_some(arg), 50000)
                        .await?
                        .into_iter()
                        .filter(|c| {
                            c.wxid != account
                                && !c.wxid.ends_with("@chatroom")
                                && !c.wxid.ends_with("@im.chatroom")
                                && !c.wxid.starts_with("gh_")
                                && !super::is_system_wechat_id(&c.wxid)
                                && !c.wxid.contains(',')
                                && (c.wxid.ends_with("@openim")
                                    || is_official_verify_flag(c.verify_flag) != Some(true))
                        })
                        .collect();
                    let contact_nicks: BTreeMap<String, String> = raw_contacts
                        .iter()
                        .filter(|c| !c.nickname.trim().is_empty())
                        .map(|c| (c.wxid.clone(), c.nickname.trim().to_string()))
                        .collect();
                    let mut people = raw_contacts
                        .into_iter()
                        .map(|c| (c.wxid.clone(), c.display_name().to_owned()))
                        .collect::<Vec<_>>();
                    let purpose = if cmd == "/invite" {
                        let room = binding
                            .as_deref()
                            .filter(|v| v.ends_with("@chatroom"))
                            .context("请在绑定的微信群中邀请好友")?;
                        let known = self
                            .store
                            .list_room_members(room)
                            .await?
                            .into_iter()
                            .map(|m| m.wxid)
                            .collect::<BTreeSet<_>>();
                        people.retain(|(id, _)| !known.contains(id));
                        let room_name = self
                            .store
                            .get_room(room)
                            .await
                            .ok()
                            .flatten()
                            .map(|r| r.display_name().to_string())
                            .unwrap_or_else(|| room.to_string());
                        Purpose::Invite { room_name }
                    } else {
                        ensure!(arg.encode_utf16().count() <= 64, "群名不能超过 64 个字符");
                        ensure!(
                            people.len() >= 2,
                            "当前可用好友不足 2 位，无法创建微信群聊（至少需要选择 2 位好友）。"
                        );
                        Purpose::Create(arg.trim().to_owned())
                    };
                    ensure!(
                        !people.is_empty(),
                        if cmd == "/invite" {
                            "没有可邀请的新好友（你的好友均已在该群内）。"
                        } else {
                            "没有找到可选的好友，请先 /sync 同步"
                        }
                    );
                    (purpose, people, contact_nicks)
                };
                Action::Picker(Picker {
                    purpose,
                    members,
                    nicks,
                    selected,
                    all,
                    page: 0,
                })
            }
            _ => bail!("无法识别操作"),
        };
        let ephemeral = matches!(
            &action,
            Action::Picker(Picker {
                purpose: Purpose::Mention { .. },
                ..
            }) | Action::Friend { .. }
        );
        let preselected_mention = if let Action::Picker(ref p) = action
            && matches!(p.purpose, Purpose::Mention { ref body, .. } if body.is_empty())
            && !p.selected.is_empty()
            && let Some(room) = binding.as_deref()
        {
            let (ids, labels): (Vec<_>, Vec<_>) = p.choices().into_iter().unzip();
            Some((room.to_string(), ids, labels))
        } else {
            None
        };
        let card = CommandCard {
            scope: scope(msg),
            account,
            binding,
            created: Instant::now(),
            action,
        };
        let token = uuid::Uuid::new_v4().simple().to_string();
        let (html, rich_html, kb) = match &card.action {
            Action::Picker(p) => p.render(&token),
            Action::Friend {
                official,
                title,
                signature,
                ..
            } => {
                let mut rh = format!(
                    "<h4><b>{}</b></h4>\n<footer>{}</footer>",
                    escape_html(title),
                    if *official { "公众号" } else { "微信好友" }
                );
                if let Some(sig) = signature.as_deref().filter(|s| !s.is_empty()) {
                    rh.push_str(&format!("\n<hr/>\n<p>{}</p>", escape_html(sig)));
                }
                let confirm_label = if *official {
                    "✅ 确认关注"
                } else {
                    "✅ 确认添加"
                };
                (
                    heading,
                    Some(rh),
                    InlineKeyboardMarkup::single_row(vec![
                        button(confirm_label, &token, "go").with_style("primary"),
                        button("❌ 取消", &token, "cancel").with_style("danger"),
                    ]),
                )
            }
            Action::MentionPrompt | Action::MentionDisambig { .. } => unreachable!(),
        };
        {
            let mut store = self.interactions.lock().await;
            store
                .command_cards
                .retain(|_, c| c.created.elapsed() < Duration::from_secs(600));
            ensure!(store.command_cards.len() < 64, "请先关闭其他选择面板");
            store.command_cards.insert(token.clone(), card);
        }
        let user_id = msg
            .from
            .as_ref()
            .filter(|u| !u.is_bot)
            .map(|u| u.id)
            .or_else(|| {
                let owner = self.owner_id();
                (owner > 0).then_some(owner)
            });
        let compat = self.is_compat_mode(msg.chat.id).await;
        let delivered = match self
            .tg
            .deliver_rich_card_ref(
                msg.chat.id,
                &html,
                rich_html.as_deref(),
                None,
                edit_ref,
                &SendOptions {
                    topic_id: msg.message_thread_id,
                    reply_markup: Some(kb),
                    ephemeral_user_id: if edit_ref.is_some() {
                        None
                    } else {
                        ephemeral.then_some(user_id).flatten()
                    },
                    ..Default::default()
                },
                compat,
            )
            .await
        {
            Ok(res) => res,
            Err(_) => {
                self.interactions.lock().await.command_cards.remove(&token);
                bail!("无法打开操作面板");
            }
        };
        if let Some((room_wxid, at_wxids, at_labels)) = preselected_mention {
            let panel_ref = delivered.card_ref(msg.chat.id, user_id);
            self.interactions.lock().await.pending_mentions.insert(
                scope(msg),
                PendingMentionSend {
                    room_wxid,
                    at_wxids,
                    at_labels,
                    panel_ref,
                    ticket_id: Some(token),
                },
            );
        }
        Ok(None)
    }

    /// Opens an ephemeral Bot API 10.2 disambiguation card matching `origin/v6:openAtDisambiguation`
    /// when a direct `@name` in a bound WeChat group matches multiple members.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open_at_disambiguation(
        &self,
        msg: &TgMessage,
        account: &str,
        room_wxid: &str,
        original_text: &str,
        resolved_prefix: String,
        resolved_ids: Vec<String>,
        mention_token: &str,
        remaining: String,
        candidates: Vec<(String, String)>,
    ) {
        let token = uuid::Uuid::new_v4().simple().to_string();
        let nick_map: BTreeMap<String, String> = self
            .store
            .list_room_members(room_wxid)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|m| !m.nickname.trim().is_empty())
            .map(|m| (m.wxid, m.nickname.trim().to_string()))
            .collect();
        let mut rows = Vec::new();
        let cand_buttons: Vec<InlineButton> = candidates
            .iter()
            .enumerate()
            .map(|(idx, (wxid, name))| {
                let is_dup = candidates.iter().any(|(id, n)| n == name && id != wxid);
                let nick = nick_map.get(wxid).map(String::as_str);
                let label = format_member_label(wxid, name, nick, is_dup, 20);
                button(format!("@{label}"), &token, &idx.to_string())
            })
            .collect();
        rows.extend(cand_buttons.chunks(2).map(|c| c.to_vec()));
        rows.push(vec![
            button("📝 按原文本直接发送", &token, "raw").with_style("primary"),
            button("❌ 取消", &token, "cancel").with_style("danger"),
        ]);
        let html = format!(
            "找到多位匹配 <b>@{}</b> 的群成员，请选择要 @ 的人：",
            escape_html(mention_token)
        );
        {
            let mut store = self.interactions.lock().await;
            store
                .command_cards
                .retain(|_, c| c.created.elapsed() < Duration::from_secs(600));
            store.command_cards.insert(
                token.clone(),
                CommandCard {
                    scope: scope(msg),
                    account: account.to_string(),
                    binding: Some(room_wxid.to_string()),
                    created: Instant::now(),
                    action: Action::MentionDisambig {
                        room_wxid: room_wxid.to_string(),
                        original_text: original_text.to_string(),
                        resolved_prefix,
                        resolved_ids,
                        token: mention_token.to_string(),
                        remaining,
                        candidates,
                        source_msg_id: msg.message_id,
                    },
                },
            );
        }
        let user_id = msg
            .from
            .as_ref()
            .filter(|u| !u.is_bot)
            .map(|u| u.id)
            .or_else(|| {
                let owner = self.owner_id();
                (owner > 0).then_some(owner)
            });
        let compat = self.is_compat_mode(msg.chat.id).await;
        if self
            .tg
            .deliver_rich_card_ref(
                msg.chat.id,
                &html,
                None,
                None,
                None,
                &SendOptions {
                    topic_id: msg.message_thread_id,
                    reply_markup: Some(InlineKeyboardMarkup { rows }),
                    ephemeral_user_id: user_id,
                    ..Default::default()
                },
                compat,
            )
            .await
            .is_err()
        {
            self.interactions.lock().await.command_cards.remove(&token);
        }
    }

    async fn send_mention(
        &self,
        msg: &TgMessage,
        account: &str,
        room: &str,
        who: &[(String, String)],
        body: &str,
    ) -> Result<()> {
        ensure!(
            self.current_target(msg).await?.as_deref() == Some(room),
            "群绑定已改变，消息未发送"
        );
        let prefix = who
            .iter()
            .map(|(_, n)| format!("@{n}\u{2005}"))
            .collect::<String>();
        let csv = who
            .iter()
            .map(|(w, _)| w.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let full_text = format!("{prefix}{body}");
        let conv_lock = self.conversation_send_lock(room).await;
        let _echo_guard = conv_lock.lock().await;
        let receipt = self
            .wx
            .send_text(account, room, &full_text, &csv)
            .await?;
        ensure!(
            !receipt.new_msg_id.is_empty() && receipt.new_msg_id != "0",
            "未收到微信回执，请先核对，避免重复发送"
        );
        if let Ok(Some(binding)) = self.store.get_binding_by_wxid(room).await {
            self.journal_telegram(
                &binding,
                msg.message_id,
                account,
                "text",
                "text",
                &full_text,
                None,
                &receipt,
            )
            .await;
        } else {
            let client_msg_id = receipt.effective_client_msg_id();
            let _ = self
                .store
                .save_message_link(&bridge_core::MessageLink {
                    wx_msg_id: receipt.new_msg_id,
                    wx_conversation_id: room.into(),
                    wx_sender_id: account.into(),
                    wx_client_msg_id: client_msg_id,
                    tg_chat_id: msg.chat.id,
                    tg_topic_id: msg.message_thread_id,
                    tg_message_id: msg.message_id,
                    created_at: Utc::now().timestamp(),
                })
                .await;
        }
        let _ = self
            .tg
            .set_message_reaction(msg.chat.id, msg.message_id, "👌")
            .await;
        Ok(())
    }

    pub(crate) async fn handle_card(&self, cb: &TgCallbackQuery, data: &str) {
        let Some(msg) = cb.message.as_ref() else {
            return;
        };
        let Some((token, op)) = data.split_once(':') else {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        };
        if op == "noop" {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        let card_ref = msg.card_ref(Some(cb.from.id));
        if op == "cancel" {
            let removed = {
                let mut store = self.interactions.lock().await;
                let removed = store.command_cards.remove(token);
                if store
                    .pending_mentions
                    .get(&scope(msg))
                    .and_then(|p| p.ticket_id.as_deref())
                    == Some(token)
                {
                    store.pending_mentions.remove(&scope(msg));
                }
                removed
            };
            let fallback = match removed.as_ref().map(|c| &c.action) {
                Some(Action::Picker(Picker {
                    purpose: Purpose::Mention { .. },
                    ..
                }))
                | Some(Action::MentionPrompt)
                | Some(Action::MentionDisambig { .. }) => "已取消 @ 群成员。",
                Some(Action::Friend {
                    official: true,
                    title,
                    ..
                }) => {
                    let fb = format!("已取消关注 <b>{}</b>", escape_html(title));
                    let _ = self
                        .tg
                        .dismiss_rich_card(msg, Some(cb.from.id), Some(&fb))
                        .await;
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("已取消"), false)
                        .await;
                    return;
                }
                _ => "<i>已取消操作。</i>",
            };
            let _ = self
                .tg
                .dismiss_rich_card(msg, Some(cb.from.id), Some(fallback))
                .await;
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("已取消"), false)
                .await;
            return;
        }

        let outcome = self.card_action(msg, cb.from.id, &card_ref, token, op).await;
        match outcome {
            Ok(CardOutcome::ToastOnly(toast)) => {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(&toast), false)
                    .await;
            }
            Ok(CardOutcome::AlertOnly(toast)) => {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(&toast), true)
                    .await;
            }
            Ok(CardOutcome::Edit {
                html,
                rich_html,
                markup,
                toast,
            }) => {
                let compat =
                    self.compatible_display(msg.chat.id).await || !self.cfg.rich_messages_enabled;
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        msg.chat.id,
                        &html,
                        rich_html.as_deref(),
                        None,
                        Some(&card_ref),
                        &SendOptions {
                            topic_id: msg.message_thread_id,
                            reply_markup: markup,
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, toast.as_deref(), false)
                    .await;
            }
            Err(e) => {
                let msg_text = e.to_string();
                let is_stale = msg_text.contains("过期") || msg_text.contains("无效操作");
                if !is_stale && op == "go" {
                    let err_html = format!("<b>❌ 操作失败</b>\n\n{}", escape_html(&msg_text));
                    let compat = self.is_compat_mode(msg.chat.id).await;
                    let _ = self
                        .tg
                        .deliver_rich_card_ref(
                            msg.chat.id,
                            &err_html,
                            None,
                            None,
                            Some(&card_ref),
                            &SendOptions {
                                topic_id: msg.message_thread_id,
                                ..Default::default()
                            },
                            compat,
                        )
                        .await;
                }
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(&msg_text), true)
                    .await;
            }
        }
    }

    async fn card_action(
        &self,
        msg: &TgMessage,
        _caller_id: i64,
        card_ref: &telegram::CardMessageRef,
        token: &str,
        op: &str,
    ) -> Result<CardOutcome> {
        let en = self.is_en().await;
        let account = self.active_wxid().await.context(if en {
            "Please log in to WeChat first."
        } else {
            "请先登录微信"
        })?;
        let current = self.current_target(msg).await?;
        let action = {
            let mut store = self.interactions.lock().await;
            let card = store
                .command_cards
                .get_mut(token)
                .context("操作已过期，请重新发送命令")?;
            ensure!(
                card.scope == scope(msg)
                    && card.account == account
                    && card.binding == current
                    && card.created.elapsed() < Duration::from_secs(600),
                "操作已过期或绑定有变，请重新发送命令"
            );

            // Handle MentionDisambig callbacks (`raw` or `<idx>`)
            if matches!(card.action, Action::MentionDisambig { .. }) {
                let removed = store.command_cards.remove(token).context("操作已过期")?;
                removed.action
            } else if op == "all"
                && matches!(
                    card.action,
                    Action::Picker(Picker {
                        purpose: Purpose::Mention { .. },
                        ..
                    })
                )
            {
                let Action::Picker(ref p) = card.action else {
                    unreachable!()
                };
                let Purpose::Mention { ref body, .. } = p.purpose else {
                    unreachable!()
                };
                if body.is_empty() {
                    let room = current.clone().context("未绑定微信群")?;
                    card.action = Action::MentionPrompt;
                    store.pending_mentions.insert(
                        scope(msg),
                        PendingMentionSend {
                            room_wxid: room,
                            at_wxids: vec!["notify@all".into()],
                            at_labels: vec!["所有人".into()],
                            panel_ref: Some(card_ref.clone()),
                            ticket_id: Some(token.to_string()),
                        },
                    );
                    let kb = InlineKeyboardMarkup::single_row(vec![
                        button("❌ 取消", token, "cancel").with_style("danger"),
                    ]);
                    return Ok(CardOutcome::Edit {
                        html: "已选择 <b>@所有人</b>，请直接发送消息内容。".into(),
                        rich_html: None,
                        markup: Some(kb),
                        toast: Some("请输入消息内容".into()),
                    });
                }
                let mut removed = store.command_cards.remove(token).context("操作已过期")?;
                if let Action::Picker(ref mut picker) = removed.action {
                    picker.selected.clear();
                    picker.all = true;
                }
                removed.action
            } else if op != "go" {
                let Action::Picker(ref mut picker) = card.action else {
                    bail!("无效操作")
                };
                if let Err(error) = picker.toggle(op) {
                    return Ok(CardOutcome::AlertOnly(error.to_string()));
                }
                let is_mention_empty_body = matches!(
                    picker.purpose,
                    Purpose::Mention { ref body, .. } if body.is_empty()
                );
                let selected_count = picker.selected.len();
                let (html, rich_html, kb) = picker.render(token);
                if is_mention_empty_body {
                    let choices = picker.choices();
                    if !choices.is_empty()
                        && let Some(room) = current.clone()
                    {
                        let (ids, labels): (Vec<_>, Vec<_>) = choices.into_iter().unzip();
                        store.pending_mentions.insert(
                            scope(msg),
                            PendingMentionSend {
                                room_wxid: room,
                                at_wxids: ids,
                                at_labels: labels,
                                panel_ref: Some(card_ref.clone()),
                                ticket_id: Some(token.to_string()),
                            },
                        );
                    } else if store
                        .pending_mentions
                        .get(&scope(msg))
                        .and_then(|p| p.ticket_id.as_deref())
                        == Some(token)
                    {
                        store.pending_mentions.remove(&scope(msg));
                    }
                    let toast = if op == "prev" || op == "next" {
                        None
                    } else if selected_count > 0 {
                        Some(format!("已选 {selected_count} 人，直接发消息即可"))
                    } else {
                        Some("已取消选择".into())
                    };
                    return Ok(CardOutcome::Edit {
                        html,
                        rich_html,
                        markup: Some(kb),
                        toast,
                    });
                }
                return Ok(CardOutcome::Edit {
                    html,
                    rich_html,
                    markup: Some(kb),
                    toast: None,
                });
            } else {
                // `op == "go"`: validate readiness BEFORE removing the card!
                if let Action::Picker(ref picker) = card.action
                    && !picker.ready()
                {
                    let msg_toast = match picker.purpose {
                        Purpose::Create(_) => "请至少选择 2 位好友",
                        Purpose::Invite { .. } => "请至少选择 1 位好友",
                        Purpose::Mention { .. } => "请先点击选择至少 1 位群成员",
                    };
                    return Ok(CardOutcome::AlertOnly(msg_toast.into()));
                }
                if let Action::Picker(ref picker) = card.action
                    && matches!(picker.purpose, Purpose::Mention { ref body, .. } if body.is_empty())
                {
                    let room = current.clone().context("未绑定微信群")?;
                    let choices = picker.choices();
                    let (ids, labels): (Vec<_>, Vec<_>) = choices.into_iter().unzip();
                    let display = labels
                        .iter()
                        .map(|n| format!("@{n}"))
                        .collect::<Vec<_>>()
                        .join(" ");
                    card.action = Action::MentionPrompt;
                    store.pending_mentions.insert(
                        scope(msg),
                        PendingMentionSend {
                            room_wxid: room,
                            at_wxids: ids,
                            at_labels: labels,
                            panel_ref: Some(card_ref.clone()),
                            ticket_id: Some(token.to_string()),
                        },
                    );
                    let kb = InlineKeyboardMarkup::single_row(vec![
                        button("❌ 取消", token, "cancel").with_style("danger"),
                    ]);
                    return Ok(CardOutcome::Edit {
                        html: format!(
                            "已选择 <b>{}</b>，请直接发送消息内容。",
                            escape_html(&display)
                        ),
                        rich_html: None,
                        markup: Some(kb),
                        toast: Some("请输入消息内容".into()),
                    });
                }
                store
                    .command_cards
                    .remove(token)
                    .context("操作已过期")?
                    .action
            }
        };

        let text = match action {
            Action::MentionPrompt => return Ok(CardOutcome::ToastOnly("请直接发送消息内容".into())),
            Action::MentionDisambig {
                room_wxid,
                original_text,
                mut resolved_prefix,
                mut resolved_ids,
                token: _mention_token,
                remaining,
                candidates,
                source_msg_id,
            } => {
                if op == "raw" {
                    let conv_lock = self.conversation_send_lock(&room_wxid).await;
                    let _echo_guard = conv_lock.lock().await;
                    let receipt = self
                        .wx
                        .send_text(&account, &room_wxid, &original_text, "")
                        .await?;
                    if !receipt.new_msg_id.is_empty() && receipt.new_msg_id != "0" {
                        if let Ok(Some(binding)) = self.store.get_binding_by_wxid(&room_wxid).await
                        {
                            self.journal_telegram(
                                &binding,
                                source_msg_id,
                                &account,
                                "text",
                                "text",
                                &original_text,
                                None,
                                &receipt,
                            )
                            .await;
                        } else {
                            let client_msg_id = receipt.effective_client_msg_id();
                            let _ = self
                                .store
                                .save_message_link(&bridge_core::MessageLink {
                                    wx_msg_id: receipt.new_msg_id,
                                    wx_conversation_id: room_wxid,
                                    wx_sender_id: account,
                                    wx_client_msg_id: client_msg_id,
                                    tg_chat_id: msg.chat.id,
                                    tg_topic_id: msg.message_thread_id,
                                    tg_message_id: source_msg_id,
                                    created_at: Utc::now().timestamp(),
                                })
                                .await;
                        }
                    }
                    "✅ 已按原文本直接发送（未带 @ 提醒）。".into()
                } else {
                    let idx = op
                        .parse::<usize>()
                        .ok()
                        .filter(|&i| i < candidates.len())
                        .context("成员不存在")?;
                    let (wxid, name) = candidates[idx].clone();
                    resolved_prefix.push('@');
                    resolved_prefix.push_str(&name);
                    resolved_prefix.push('\u{2005}');
                    if !resolved_ids.contains(&wxid) {
                        resolved_ids.push(wxid);
                    }
                    let members = self
                        .store
                        .list_room_members(&room_wxid)
                        .await
                        .unwrap_or_default();
                    match crate::bridge::resolve_direct_room_mentions_from(
                        resolved_prefix,
                        resolved_ids,
                        &remaining,
                        &members,
                        &account,
                    ) {
                        Ok((final_text, final_at_csv)) => {
                            let conv_lock = self.conversation_send_lock(&room_wxid).await;
                            let _echo_guard = conv_lock.lock().await;
                            let receipt = self
                                .wx
                                .send_text(&account, &room_wxid, &final_text, &final_at_csv)
                                .await?;
                            if !receipt.new_msg_id.is_empty() && receipt.new_msg_id != "0" {
                                if let Ok(Some(binding)) =
                                    self.store.get_binding_by_wxid(&room_wxid).await
                                {
                                    self.journal_telegram(
                                        &binding,
                                        source_msg_id,
                                        &account,
                                        "text",
                                        "text",
                                        &final_text,
                                        None,
                                        &receipt,
                                    )
                                    .await;
                                } else {
                                    let client_msg_id = receipt.effective_client_msg_id();
                                    let _ = self
                                        .store
                                        .save_message_link(&bridge_core::MessageLink {
                                            wx_msg_id: receipt.new_msg_id,
                                            wx_conversation_id: room_wxid,
                                            wx_sender_id: account,
                                            wx_client_msg_id: client_msg_id,
                                            tg_chat_id: msg.chat.id,
                                            tg_topic_id: msg.message_thread_id,
                                            tg_message_id: source_msg_id,
                                            created_at: Utc::now().timestamp(),
                                        })
                                        .await;
                                }
                                let _ = self
                                    .tg
                                    .set_message_reaction(msg.chat.id, source_msg_id, "👌")
                                    .await;
                            }
                            format!("✅ 已发送并 @ <b>@{}</b>", escape_html(&name))
                        }
                        Err(next_err) => {
                            let next_tok = uuid::Uuid::new_v4().simple().to_string();
                            let nick_map: BTreeMap<String, String> = self
                                .store
                                .list_room_members(&room_wxid)
                                .await
                                .unwrap_or_default()
                                .into_iter()
                                .filter(|m| !m.nickname.trim().is_empty())
                                .map(|m| (m.wxid, m.nickname.trim().to_string()))
                                .collect();
                            let mut rows = Vec::new();
                            let cand_buttons: Vec<InlineButton> = next_err
                                .candidates
                                .iter()
                                .enumerate()
                                .map(|(i, (cid, cname))| {
                                    let is_dup = next_err
                                        .candidates
                                        .iter()
                                        .any(|(id, n)| n == cname && id != cid);
                                    let nick = nick_map.get(cid).map(String::as_str);
                                    let label = format_member_label(cid, cname, nick, is_dup, 20);
                                    button(format!("@{label}"), &next_tok, &i.to_string())
                                })
                                .collect();
                            rows.extend(cand_buttons.chunks(2).map(|c| c.to_vec()));
                            rows.push(vec![
                                button("📝 按原文本直接发送", &next_tok, "raw")
                                    .with_style("primary"),
                                button("❌ 取消", &next_tok, "cancel").with_style("danger"),
                            ]);
                            let html = format!(
                                "已选 <b>@{}</b>，消息中还有多位匹配 <b>@{}</b> 的群成员，请继续选择：",
                                escape_html(&name),
                                escape_html(&next_err.token)
                            );
                            self.interactions.lock().await.command_cards.insert(
                                next_tok,
                                CommandCard {
                                    scope: scope(msg),
                                    account,
                                    binding: Some(room_wxid.clone()),
                                    created: Instant::now(),
                                    action: Action::MentionDisambig {
                                        room_wxid,
                                        original_text,
                                        resolved_prefix: next_err.resolved_prefix,
                                        resolved_ids: next_err.resolved_ids,
                                        token: next_err.token,
                                        remaining: next_err.remaining,
                                        candidates: next_err.candidates,
                                        source_msg_id,
                                    },
                                },
                            );
                            return Ok(CardOutcome::Edit {
                                html,
                                rich_html: None,
                                markup: Some(InlineKeyboardMarkup { rows }),
                                toast: Some(format!("已选择 @{name}，请继续确认下一位")),
                            });
                        }
                    }
                }
            }
            Action::Friend {
                official,
                v1,
                v2,
                title,
                ..
            } => {
                if official {
                    self.wx.follow_official(&account, &v1, &v2).await?;
                    format!(
                        "✅ 已关注公众号 <b>{}</b>\n<code>{}</code>",
                        escape_html(&title),
                        escape_html(&v1)
                    )
                } else {
                    self.wx.add_lookup_friend(&account, &v1, &v2).await?;
                    format!("✅ 已向 <b>{}</b> 发送好友申请", escape_html(&title))
                }
            }
            Action::Picker(p) => {
                ensure!(p.ready(), "请选择足够的成员后再确认");
                let choices = p.choices();
                ensure!(!choices.is_empty(), "未选择任何成员");
                let (ids, labels): (Vec<_>, Vec<_>) = choices.iter().cloned().unzip();
                match p.purpose {
                    Purpose::Create(name) => {
                        ensure!((2..=40).contains(&ids.len()), "请选择 2 至 40 位好友");
                        let id = self.wx.create_chatroom(&account, &ids).await?;
                        let renamed = !name.is_empty()
                            && self
                                .wx
                                .set_chatroom_name_unchecked(&account, &id, &name)
                                .await
                                .is_ok();
                        if let Ok((_, rooms)) = self
                            .wx
                            .get_contact_details(&account, std::slice::from_ref(&id))
                            .await
                            && let Some(r) = rooms.into_iter().find(|r| r.chatroom_id == id)
                        {
                            let _ = self.store.upsert_room(&r).await;
                        }
                        if let Ok(fresh_members) =
                            self.wx.get_chatroom_members(&account, &id).await
                            && !fresh_members.is_empty()
                        {
                            let _ = self.store.upsert_room_members(&fresh_members).await;
                        }
                        if let Some(ws) = &self.webui_state {
                            ws.publish_event(bridge_webui::WebUiEvent::Contacts);
                        }
                        let member_preview = labels
                            .iter()
                            .take(6)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join("、");
                        let more = if labels.len() > 6 {
                            format!(" 等 {} 人", labels.len())
                        } else {
                            String::new()
                        };
                        let name_line = if renamed {
                            format!("群名称：<code>{}</code>\n", escape_html(&name))
                        } else if !name.is_empty() {
                            "群名称：<i>已创建但改名未确认，请在微信核对</i>\n".to_owned()
                        } else {
                            "群名称：<code>未命名群聊</code>\n".to_owned()
                        };
                        format!(
                            "<b>✅ 微信群聊创建成功</b>\n\n{name_line}初始成员：{} 人（含自己，已选 {}{}）\n微信群 ID：<code>{}</code>\n\n<i>已自动刷新群聊缓存，可在 <code>/room</code> 或 WebUI 中直接查看和聊天。</i>",
                            ids.len() + 1,
                            escape_html(&member_preview),
                            more,
                            escape_html(&id)
                        )
                    }
                    Purpose::Invite { room_name } => {
                        let room = current.context("未绑定微信群")?;
                        let members = self.wx.get_chatroom_members(&account, &room).await?;
                        let ids = ids
                            .into_iter()
                            .filter(|id| !members.iter().any(|m| m.wxid == *id))
                            .collect::<Vec<_>>();
                        ensure!(!ids.is_empty(), "所选成员已在群内");
                        let mode = self
                            .wx
                            .invite_chatroom_members(&account, &room, &ids, members.len())
                            .await?;
                        if let Ok(fresh_members) =
                            self.wx.get_chatroom_members(&account, &room).await
                            && !fresh_members.is_empty()
                        {
                            let _ = self.store.upsert_room_members(&fresh_members).await;
                        }
                        if let Some(ws) = &self.webui_state {
                            ws.publish_event(bridge_webui::WebUiEvent::Contacts);
                        }
                        let detail = if mode == "added" {
                            format!("已直接拉入 {} 位好友进群", ids.len())
                        } else {
                            format!("已向 {} 位好友发送入群邀请（需对方确认或群主审核）", ids.len())
                        };
                        format!(
                            "<b>✅ 邀请操作已完成</b>\n\n{detail}\n\n<i>目标群：{}</i>",
                            escape_html(&room_name)
                        )
                    }
                    Purpose::Mention { body, .. } => {
                        let room = current.context("未绑定微信群")?;
                        self.send_mention(msg, &account, &room, &choices, &body)
                            .await?;
                        let display = labels
                            .iter()
                            .map(|n| format!("@{n}"))
                            .collect::<Vec<_>>()
                            .join(" ");
                        format!("✅ 已发送并 @ <b>{}</b>", escape_html(&display))
                    }
                }
            }
        };
        Ok(CardOutcome::Edit {
            html: text,
            rich_html: None,
            markup: None,
            toast: None,
        })
    }
    async fn edit_name(&self, account: &str, target: &str, cmd: &str, value: &str) -> Result<bool> {
        let room = target.ends_with("@chatroom");
        if cmd == "/nick" {
            ensure!(room, "该操作仅适用于微信群");
            self.wx
                .set_chatroom_nickname(account, target, value)
                .await?;
            return Ok(false);
        }
        let (name, photo) = if room {
            self.wx.set_chatroom_remarks(account, target, value).await?;
            let mut cached = self.store.get_room(target).await?;
            if cached.is_none()
                && let Ok((_, rooms)) = self
                    .wx
                    .get_contact_details(account, &[target.to_string()])
                    .await
                && let Some(fetched) = rooms.into_iter().find(|r| r.chatroom_id == target)
            {
                let _ = self.store.upsert_room(&fetched).await;
                cached = Some(fetched);
            }
            if let Some(mut r) = cached {
                r.remark = value.into();
                self.store.set_room_remark(target, value).await?;
                let title = self.group_title(true, &r.name, &r.remark, target).await;
                (title, r.avatar_url)
            } else {
                if value.trim().is_empty() {
                    // Preserve existing Telegram group/topic title when clearing remark without
                    // cached or live room metadata so we never clobber `binding.title` with raw ID.
                    return Ok(false);
                }
                let base_name = self
                    .store
                    .get_binding_by_wxid(target)
                    .await?
                    .map(|b| b.title)
                    .unwrap_or_default();
                let title = self.group_title(true, &base_name, value, target).await;
                (title, String::new())
            }
        } else {
            let contact = self.store.get_contact(target).await?;
            ensure!(
                !target.ends_with("@chatroom")
                    && !target.ends_with("@im.chatroom")
                    && !target.starts_with("gh_")
                    && target != "app"
                    && !target.ends_with("@app")
                    && !super::is_system_wechat_id(target)
                    && (target.ends_with("@openim")
                        || contact
                            .as_ref()
                            .and_then(|c| is_official_verify_flag(c.verify_flag))
                            != Some(true)),
                "只支持修改好友的备注"
            );
            self.wx.set_friend_remark(account, target, value).await?;
            let _ = self.store.set_contact_remark(target, value).await;
            if contact.is_none() && value.trim().is_empty() {
                // Preserve existing Telegram group/topic title when clearing remark without
                // cached contact metadata so we never clobber `binding.title` with raw `wxid`.
                return Ok(false);
            }
            let (nick, avatar) = contact
                .map(|c| (c.nickname, c.avatar_url))
                .unwrap_or_default();
            let title = self.group_title(false, &nick, value, target).await;
            (title, avatar)
        };
        if let Some(b) = self.store.get_binding_by_wxid(target).await? {
            return Ok(self
                .sync_telegram_binding_metadata(&b, &name, &photo, false)
                .await);
        }
        Ok(false)
    }
    async fn restore_location(&self, msg: &TgMessage) -> Result<()> {
        let en = self.is_en().await;
        let reply_hint = if en {
            "Please reply to a WeChat location card sent by the bot in the original chat or topic and send /location."
        } else {
            "请在原来的聊天或话题中，回复机器人发出的微信位置卡片并发送 /location。"
        };
        let unavailable_hint = if en {
            "Unable to restore the place name or address for this location card: the record may have been cleaned up, the message may be protected, or it only had coordinates."
        } else {
            "无法恢复这条位置卡片的地名或地址：原记录可能已清理，消息可能受保护，或原卡片只有坐标。"
        };
        let reply = msg
            .real_reply()
            .filter(|r| {
                r.chat.id == msg.chat.id && r.from.as_ref().is_some_and(|s| s.id == self.bot_id)
            })
            .context(reply_hint)?;
        ensure!(
            !reply.has_protected_content && !msg.has_protected_content,
            "{unavailable_hint}"
        );
        let (lat, lon, mut title, mut address) = if let Some(v) = &reply.venue {
            (
                v.location.latitude,
                v.location.longitude,
                v.title.clone(),
                v.address.clone(),
            )
        } else if let Some(v) = &reply.location {
            (v.latitude, v.longitude, String::new(), String::new())
        } else {
            bail!("{reply_hint}");
        };
        let link = self
            .store
            .find_link_by_tg(msg.chat.id, reply.message_id)
            .await?;
        let is_forum = msg.chat.is_forum == Some(true);
        let expected_topic = if is_forum { msg.message_thread_id } else { None };
        let link_topic = if is_forum {
            link.as_ref()
                .map(|l| l.tg_topic_id)
                .unwrap_or(reply.message_thread_id)
        } else {
            None
        };
        ensure!(link_topic == expected_topic, "{unavailable_hint}");
        let bound_target = self
            .store
            .get_binding_by_tg(msg.chat.id, expected_topic)
            .await?
            .map(|b| b.wxid);
        if (title.trim().is_empty() || address.trim().is_empty())
            && let Some(link) = link
            && bound_target.as_deref() == Some(&link.wx_conversation_id)
        {
            // Direct inbox lookup by (wx_conversation_id, wx_msg_id) without scanning 1000 rows (`v6` parity).
            let direct_row = if let Ok(Some(row_id)) = self
                .store
                .find_inbox_id(&link.wx_conversation_id, &link.wx_msg_id)
                .await
            {
                self.store.get_inbox_message(row_id).await.ok().flatten()
            } else {
                None
            };
            if let Some(row) = direct_row {
                if title.trim().is_empty() {
                    title = row.body.clone();
                }
                if let Some(details) = row
                    .details
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .filter(|v| v.is_object())
                {
                    if address.trim().is_empty() {
                        address = details["description"]
                            .as_str()
                            .or_else(|| details["address"].as_str())
                            .unwrap_or("")
                            .to_string();
                    }
                    if title.trim().is_empty()
                        && let Some(lbl) = details["title"].as_str().or_else(|| details["label"].as_str())
                    {
                        title = lbl.to_string();
                    }
                }
            }
        }
        if title.trim().is_empty()
            && let Some(rows) = reply
                .reply_markup
                .as_ref()
                .and_then(|m| m.get("inline_keyboard"))
                .and_then(|v| v.as_array())
            && rows.len() == 1
            && let Some(first_row) = rows[0].as_array()
            && first_row.len() == 1
            && first_row[0].get("callback_data").and_then(|v| v.as_str()) == Some("null")
            && let Some(btn_text) = first_row[0]
                .get("text")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            title = btn_text.to_string();
        }
        if title.trim().is_empty() && !address.trim().is_empty() {
            title = address.clone();
        }
        ensure!(!title.trim().is_empty(), "{unavailable_hint}");
        if address.is_empty() {
            address = title.clone();
        }
        let mut copy_row = Vec::new();
        let clip_copy = |s: &str| -> String {
            let mut out = String::new();
            for ch in s.trim().chars() {
                if out.len() + ch.len_utf8() > 256 {
                    break;
                }
                out.push(ch);
            }
            out
        };
        let t_copy = clip_copy(&title);
        if !t_copy.is_empty() {
            copy_row.push(InlineButton::copy_text("📋 复制地名", t_copy));
        }
        let a_copy = clip_copy(&address);
        if !a_copy.is_empty() && a_copy != title.trim() {
            copy_row.push(InlineButton::copy_text("📋 复制地址", a_copy));
        }
        if copy_row.is_empty() {
            copy_row.push(InlineButton::copy_text(
                "📋 复制坐标",
                format!("{lat:.6},{lon:.6}"),
            ));
        }
        let mut venue_opts = reply_opts(msg);
        venue_opts.topic_id = expected_topic;
        if !copy_row.is_empty() {
            venue_opts.reply_markup = Some(InlineKeyboardMarkup::single_row(copy_row));
        }
        self.tg
            .send_venue(msg.chat.id, lat, lon, &title, &address, &venue_opts)
            .await
            .map_err(|_| anyhow::anyhow!(if en { "Send failed" } else { "发送失败" }))?;
        Ok(())
    }

    async fn archive_moments(
        &self,
        account: &str,
        target: &str,
        daily: bool,
    ) -> Result<(usize, bool, usize)> {
        static ARCHIVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _guard = ARCHIVING.lock().await;
        let key = format!("moments:{account}:{target}");
        let mut posts = self.read_archive(&key).await?;
        let mut cursor = 0;
        let mut md5 = String::new();
        let mut complete = false;
        let deadline = Instant::now() + Duration::from_secs(15 * 60);
        let checkpoint = format!("moments-cursor:{account}:{target}");
        let mut pages = 0;
        // Daily sync always starts from the top (`cursor = 0`); full archive resumes its saved checkpoint (`v6` parity).
        if !daily
            && let Some(v) = self.store.get_kv(&checkpoint).await?
        {
            cursor = v.parse().unwrap_or_default();
        }
        while Instant::now() < deadline && pages < 200 {
            pages += 1;
            ensure!(
                self.active_wxid().await.as_deref() == Some(account),
                "账号已切换"
            );
            let (page, next, hash) = self
                .wx
                .moments_for_contact(account, target, cursor, &md5)
                .await?;
            let page_empty = page.is_empty();
            let already_seen = daily
                && !page_empty
                && page
                    .iter()
                    .all(|p| p["id"].as_u64().is_some_and(|id| posts.contains_key(&id)));
            let next = if page_empty || already_seen || next == cursor {
                0
            } else {
                next
            };
            for p in page {
                if let Some(id) = p["id"].as_u64() {
                    posts.insert(id, p);
                }
            }
            while posts.len() > 2000 {
                posts.pop_first();
            }
            ensure!(
                cursor == 0 || next == 0 || next < cursor,
                "微信返回了重复的朋友圈游标"
            );
            self.store
                .set_kv(&key, &serde_json::to_string(&posts)?)
                .await?;
            if !daily {
                self.store.set_kv(&checkpoint, &next.to_string()).await?;
            }
            if next == 0 {
                complete = true;
                break;
            }
            cursor = next;
            md5 = hash;
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        self.store
            .set_kv(&key, &serde_json::to_string(&posts)?)
            .await?;
        let skipped = self.save_post_photos(account, target, &posts).await?;
        Ok((posts.len(), complete, skipped))
    }
    async fn read_archive(&self, key: &str) -> Result<BTreeMap<u64, Value>> {
        Ok(match self.store.get_kv(key).await? {
            Some(raw) => serde_json::from_str(&raw)?,
            None => BTreeMap::new(),
        })
    }
    pub(crate) async fn sync_saved_moments(&self) {
        let Some(account) = self.active_wxid().await else {
            return;
        };
        if !self.interactions.lock().await.moment_save_jobs.is_empty() {
            return;
        }
        let mut targets = self
            .store
            .legacy_moments_targets(&legacy_scope(self.owner_id(), &account))
            .await
            .unwrap_or_default()
            .into_iter()
            .collect::<BTreeSet<_>>();
        if let Ok(binds) = self.store.list_bindings().await {
            targets.extend(binds.into_iter().filter(|b| !b.is_room).map(|b| b.wxid));
        }
        // Include unbound contacts enabled via `/moments <wxid>` (`moments-daily:{account}:{target}`).
        let daily_prefix = format!("moments-daily:{account}:");
        if let Ok(kv_rows) = self.store.list_kv_prefix(&daily_prefix).await {
            for (k, v) in kv_rows {
                if v == "true"
                    && let Some(t) = k.strip_prefix(&daily_prefix)
                    && !t.trim().is_empty()
                {
                    targets.insert(t.trim().to_string());
                }
            }
        }
        let now = Utc::now().timestamp();
        let mut due: Vec<(i64, String)> = Vec::new();
        for target in targets {
            let key = format!("moments-daily:{account}:{target}");
            let enabled = match self.store.get_kv(&key).await {
                Ok(Some(value)) => value == "true",
                Ok(None) => {
                    self.import_moments(&account, &target).await.is_ok()
                        && self.store.get_kv(&key).await.ok().flatten().as_deref() == Some("true")
                }
                _ => false,
            };
            if !enabled {
                continue;
            }
            let last_key = format!("moments-daily-run:{account}:{target}");
            let Ok(last) = self.store.get_kv(&last_key).await else {
                continue;
            };
            let last_ts = last.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
            if now.saturating_sub(last_ts) < 86400 {
                continue;
            }
            due.push((last_ts, target));
        }
        // Cap each 15-minute daily sweep at 5 due contacts sorted by oldest run (`v6:MomentsArchive.due` parity).
        due.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        for (_, target) in due.into_iter().take(5) {
            if self.active_wxid().await.as_deref() != Some(&account)
                || !self.interactions.lock().await.moment_save_jobs.is_empty()
            {
                break;
            }
            let last_key = format!("moments-daily-run:{account}:{target}");
            if self
                .store
                .set_kv(&last_key, &now.to_string())
                .await
                .is_err()
            {
                continue;
            }
            if self.archive_moments(&account, &target, true).await.is_err() {
                tracing::warn!("daily Moments sync failed");
            }
        }
    }
    pub(crate) async fn moments_command(
        self: &Arc<Self>,
        msg: &TgMessage,
        cmd: &str,
        arg: &str,
    ) -> Result<String> {
        let owner = msg
            .from
            .as_ref()
            .map(|u| u.id)
            .unwrap_or_else(|| self.owner_id());
        if owner > 0 {
            let mut inter = self.interactions.lock().await;
            if !inter.moment_busy.insert(owner) {
                return Ok(String::new());
            }
        }
        let res = Box::pin(self.moments_command_inner(msg, cmd, arg, None)).await;
        if owner > 0 {
            self.interactions.lock().await.moment_busy.remove(&owner);
        }
        res
    }

    async fn moments_command_inner(
        self: &Arc<Self>,
        msg: &TgMessage,
        cmd: &str,
        arg: &str,
        previous_msg: Option<(i64, &'static str)>,
    ) -> Result<String> {
        let account = self.active_wxid().await.context("微信未登录")?;
        let (target, arg) = if msg.chat.id > 0 {
            let (id, extra) = arg_parts(arg);
            (id.to_string(), extra)
        } else {
            (
                self.current_target(msg)
                    .await?
                    .context("请在绑定好友的会话中操作")?,
                arg,
            )
        };
        ensure!(
            !target.is_empty()
                && !target.ends_with("@chatroom")
                && !target.ends_with("@im.chatroom")
                && !target.starts_with("gh_")
                && target != "app"
                && !target.ends_with("@app")
                && !super::is_system_wechat_id(&target)
                && target
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@')),
            "请在好友会话中使用，或在私聊中指定微信 ID"
        );
        let contact = self.store.get_contact(&target).await?;
        ensure!(
            target.ends_with("@openim")
                || contact
                    .as_ref()
                    .and_then(|c| is_official_verify_flag(c.verify_flag))
                    != Some(true),
            "请指定普通好友"
        );
        let binding_title = self
            .store
            .get_binding_by_wxid(&target)
            .await
            .ok()
            .flatten()
            .map(|b| b.title)
            .filter(|s| !s.trim().is_empty());
        let display_name = contact
            .as_ref()
            .map(|c| c.display_name().to_string())
            .filter(|s| !s.trim().is_empty())
            .or(binding_title)
            .unwrap_or_else(|| target.clone());
        self.import_moments(&account, &target).await?;
        if cmd == "/moments" && !arg.starts_with("photo ") {
            let (local, cursor) = if arg == "local" {
                (true, "")
            } else if let Some(c) = arg.strip_prefix("local ") {
                (true, c)
            } else {
                (false, arg)
            };
            let cursor = if cursor.is_empty() {
                0
            } else {
                cursor.parse().context("请用 /moments 或 /moments local")?
            };
            if previous_msg.is_none() && cursor == 0 {
                // Fresh `/moments` or `/moments local` starts a clean screen at page 1
                // without stale `‹ 上一条` cursors from earlier contacts (`v6` parity).
                self.interactions
                    .lock()
                    .await
                    .moment_history
                    .remove(&scope(msg));
            }
            return Box::pin(self.show_moment(
                msg,
                &account,
                &target,
                &display_name,
                local,
                cursor,
                0,
                previous_msg,
                false,
            ))
            .await;
        }
        if cmd == "/savemoments" {
            if matches!(arg, "on" | "off") {
                ensure!(
                    msg.chat.id < 0 || self.store.get_binding_by_wxid(&target).await?.is_some(),
                    "请先绑定该好友"
                );
                self.store
                    .set_kv(
                        &format!("moments-daily:{account}:{target}"),
                        if arg == "on" { "true" } else { "false" },
                    )
                    .await?;
                return Ok(if arg == "on" {
                    "已开启该好友的每日图文归档。"
                } else {
                    "已关闭每日图文归档。"
                }
                .to_string());
            }
            ensure!(
                arg.is_empty(),
                "使用 /savemoments 保存，追加 on 或 off 切换每日图文归档"
            );
            let job_key = format!("{account}:{target}");
            {
                let mut inter = self.interactions.lock().await;
                if inter.moment_save_jobs.contains(&job_key) {
                    return Ok("该好友的朋友圈归档任务正在进行中，请稍候完成。".into());
                }
                if inter.moment_save_jobs.len() >= 2 {
                    return Ok("当前已有多个朋友圈归档任务在进行中，请稍后再试。".into());
                }
                inter.moment_save_jobs.insert(job_key.clone());
            }
            let bridge = self.clone();
            let chat = msg.chat.id;
            let topic = msg.message_thread_id;
            let progress_id = self
                .tg
                .send_message(
                    chat,
                    "⏳ 正在归档可见的朋友圈图文，请稍候…",
                    &SendOptions {
                        topic_id: topic,
                        protect_content: true,
                        disable_link_preview: Some(true),
                        ..Default::default()
                    },
                )
                .await
                .ok()
                .map(|m| m.message_id);
            let mom_code = if chat < 0 {
                self.store
                    .get_binding_by_tg(chat, topic)
                    .await
                    .ok()
                    .flatten()
                    .map(|b| super::guard::toggle_key(&b))
            } else {
                let tok = self
                    .interactions
                    .lock()
                    .await
                    .register_blacklist_target(&target);
                Some(format!("dm_{tok}"))
            };
            tokio::spawn(async move {
                let result = bridge.archive_moments(&account, &target, false).await;
                bridge.interactions.lock().await.moment_save_jobs.remove(&job_key);
                if bridge.active_wxid().await.as_deref() != Some(&account)
                    || (chat < 0
                        && !matches!(bridge.store.get_binding_by_tg(chat,topic).await,Ok(Some(b)) if b.wxid==target))
                {
                    return;
                }
                let mut kb: Option<InlineKeyboardMarkup> = None;
                let text = match result {
                    Ok((n, complete, skipped)) => {
                        if let Some(ref code) = mom_code {
                            let mut kb_rows = Vec::new();
                            if !complete {
                                kb_rows.push(vec![
                                    InlineButton::callback(
                                        "▶️ 继续保存",
                                        format!("mom:{code}:save"),
                                    )
                                    .with_style("primary"),
                                ]);
                            }
                            kb_rows.push(vec![
                                InlineButton::callback("📦 本地归档", format!("mom:{code}:local")),
                                InlineButton::callback("⚙️ 保存设置", format!("mom:{code}:cfg")),
                            ]);
                            kb = Some(InlineKeyboardMarkup { rows: kb_rows });
                        }
                        let suffix = if complete {
                            ""
                        } else {
                            "\n本次保存已到时间上限，点击「继续保存」可从当前页继续。"
                        };
                        let who = if chat > 0 {
                            format!("{target} ")
                        } else {
                            String::new()
                        };
                        format!(
                            "<b>✅ 朋友圈归档完成</b>\n\n本地已保存 <b>{n}</b> 条朋友圈，{skipped} 张图片未能保存。{suffix}\n使用 <code>/moments {who}local</code> 查看。"
                        )
                    }
                    Err(_) => "<b>❌ 归档未完成</b>\n\n请检查登录状态和本地空间。".to_string(),
                };
                let opts = SendOptions {
                    topic_id: topic,
                    reply_markup: kb,
                    protect_content: true,
                    disable_link_preview: Some(true),
                    ..Default::default()
                };
                if let Some(pid) = progress_id {
                    if bridge
                        .tg
                        .edit_message_text(chat, pid, &text, &opts)
                        .await
                        .is_err()
                    {
                        let _ = bridge.tg.send_message(chat, &text, &opts).await;
                    }
                } else {
                    let _ = bridge.tg.send_message(chat, &text, &opts).await;
                }
            });
            return Ok(String::new());
        }
        let (kind, offset) = arg_parts(arg);
        if kind == "photo" {
            let id = offset
                .parse::<u64>()
                .context("请从 /moments local 复制照片命令")?;
            return self.send_post_photos(&account, &target, id, msg).await;
        }
        let local = kind == "local";
        let raw = if local { offset } else { arg };
        let cursor = if raw.is_empty() {
            0
        } else {
            raw.parse::<u64>()
                .context("请使用 /moments 或 /moments local")?
        };
        let mut posts = if local {
            self.read_archive(&format!("moments:{account}:{target}"))
                .await?
                .into_iter()
                .rev()
                .filter(|(id, _)| cursor == 0 || *id < cursor)
                .take(6)
                .map(|(_, p)| p)
                .collect::<Vec<_>>()
        } else {
            self.wx
                .moments_for_contact(&account, &target, cursor, "")
                .await?
                .0
        };
        if posts.is_empty() {
            return Ok("当前没有可见的朋友圈内容。".into());
        }
        posts.sort_by_key(|p| std::cmp::Reverse(p["id"].as_u64()));
        let mut html = format!("<b>{} 的朋友圈</b>", escape_html(&display_name));
        let mut last = 0;
        for post in posts.iter().take(5) {
            let text = post["text"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("[非文字动态]");
            let ts = chrono::DateTime::from_timestamp(post["time"].as_i64().unwrap_or(0), 0)
                .unwrap_or_default()
                .with_timezone(&bridge_core::configured_tz_offset());
            html += &format!(
                "\n\n<b>{}</b>  👍 {}  💬 {}\n{}",
                ts.format("%Y-%m-%d %H:%M"),
                post["likes"].as_u64().unwrap_or(0),
                post["comments"].as_u64().unwrap_or(0),
                escape_html(&text.chars().take(520).collect::<String>())
            );
            last = post["id"].as_u64().unwrap_or(0);
            if let Some(photos) = post["photos"].as_array().filter(|v| !v.is_empty()) {
                let who = if msg.chat.id > 0 {
                    format!("{target} ")
                } else {
                    String::new()
                };
                if local {
                    html += &format!(
                        "\n📷 {} 张 · <code>/moments {who}photo {last}</code>",
                        photos.len()
                    );
                } else {
                    html += &format!("\n📷 {} 张，可先 /savemoments 归档", photos.len());
                }
            }
        }
        if !local || posts.len() > 5 {
            let who = if msg.chat.id > 0 {
                format!("{target} ")
            } else {
                String::new()
            };
            html += &format!(
                "\n\n下一页 <code>/moments {who}{}{last}</code>",
                if local { "local " } else { "" }
            );
        }
        Ok(html)
    }
}

impl CommandCard {
    pub(crate) fn is_scope(&self, scope: Scope) -> bool {
        self.scope == scope
    }
    pub(crate) fn belongs_to(&self, msg: &TgMessage) -> bool {
        self.scope == scope(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn context_modes() {
        assert_eq!(parse_ai("context 29", 15, false).unwrap(), (29, String::new(), true));
        assert_eq!(
            parse_ai("-n 16 hello there", 15, false).unwrap(),
            (16, "hello there".to_string(), false)
        );
        assert_eq!(
            parse_ai("hello -n 16 there", 15, false).unwrap(),
            (16, "hello there".to_string(), false)
        );
        assert_eq!(
            parse_ai("hello", 23, false).unwrap(),
            (23, "hello".to_string(), false)
        );
        assert_eq!(
            parse_ai("--context 25 hello", 15, false).unwrap(),
            (25, "hello".to_string(), false)
        );
        assert_eq!(
            parse_ai("hello --context=30", 15, false).unwrap(),
            (30, "hello".to_string(), false)
        );
        assert!(parse_ai("-n 0", 23, false).is_err());
        assert!(parse_ai("context 201", 23, true).is_err());
    }
    #[test]
    fn named_group_needs_two_members_and_caps_selection() {
        let mut p = Picker {
            purpose: Purpose::Create("组 <A>".into()),
            members: (0..45).map(|i| (format!("wx{i}"), i.to_string())).collect(),
            nicks: BTreeMap::new(),
            selected: BTreeSet::new(),
            all: false,
            page: 0,
        };
        assert!(p.render("t").0.contains("&lt;A&gt;"));
        p.toggle("0").unwrap();
        assert!(!p.ready());
        p.toggle("1").unwrap();
        assert!(p.ready());
        let json = p.render("t").2.to_telegram_json().unwrap().to_string();
        assert!(json.contains("\"style\":\"success\""));
        for n in 2..40 {
            p.toggle(&n.to_string()).unwrap();
        }
        assert!(p.toggle("40").is_err());
        assert_eq!(p.choices().len(), 40);
    }
    #[test]
    fn picker_preserves_indices_across_pages() {
        let mut p = Picker {
            purpose: Purpose::Mention {
                body: String::new(),
                query: String::new(),
            },
            nicks: BTreeMap::new(),
            selected: BTreeSet::new(),
            all: false,
            page: 0,
            members: (0..50)
                .map(|n| (n.to_string(), format!("name{n}")))
                .collect(),
        };
        let (html, rich, kb0) = p.render("tok");
        assert!(html.contains("选择要 @ 的群成员"));
        assert!(rich.unwrap().contains("<h4><b>选择要 @ 的群成员</b></h4>"));
        let j0 = kb0.to_telegram_json().unwrap().to_string();
        assert!(j0.contains("@所有人"));
        assert!(j0.contains("下一步"));
        assert!(j0.contains("\"style\":\"danger\""));
        p.toggle("1").unwrap();
        p.toggle("next").unwrap();
        p.toggle("10").unwrap();
        assert_eq!(p.choices()[1].0, "10");
        let json = p.render("tok").2.to_telegram_json().unwrap().to_string();
        assert!(json.contains("op:tok:10"));
        assert!(json.contains("\"style\":\"primary\""));
        p.toggle("all").unwrap();
        assert_eq!(p.choices()[0].0, "notify@all");
        assert!(p.toggle("9999").is_err());
    }
}

fn legacy_scope(owner: i64, account: &str) -> String {
    serde_json::json!([owner, account]).to_string()
}
fn legacy_post(row: &Value, target: &str) -> Option<(u64, Value, Vec<String>)> {
    let snapshot: Value = serde_json::from_str(row["post"].as_str()?).ok()?;
    let post = &snapshot["post"];
    if post["target"] != target {
        return None;
    }
    let id = post["id"].as_str()?.parse::<u64>().ok()?;
    if id == 0 || post["time"].as_i64()? <= 0 {
        return None;
    }
    let images: Vec<String> = serde_json::from_str(row["images"].as_str()?).ok()?;
    if images.len() > 9 || images.iter().map(|s| s.len()).sum::<usize>() > 12 * 1024 * 1024 {
        return None;
    }
    let value = serde_json::json!({
        "id":id,"text":post["text"],"time":post["time"],"comments":post["comments"],"likes":post["likes"],
        "photos":vec![Value::Null;images.len()]
    });
    Some((id, value, images))
}

impl Bridge {
    async fn import_moments(&self, account: &str, target: &str) -> Result<()> {
        static IMPORT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _guard = IMPORT.lock().await;
        let key = format!("moments:{account}:{target}");
        let marker = format!(
            "moments-imported:{}:{account}:{target}",
            self.owner_id()
        );
        if self.store.get_kv(&marker).await?.is_some() {
            return Ok(());
        }
        let scope = legacy_scope(self.owner_id(), account);
        let Some(legacy) = self.store.legacy_moments(&scope, target).await? else {
            return Ok(());
        };
        let mut posts = self.read_archive(&key).await?;
        let daily = format!("moments-daily:{account}:{target}");
        if legacy["enabled"] == true && self.store.get_kv(&daily).await?.is_none() {
            self.store.set_kv(&daily, "true").await?;
        }
        for row in legacy["posts"].as_array().into_iter().flatten() {
            if let Some((id, value, images)) = legacy_post(row, target) {
                super::moment_photos::import_images(account, target, id, images).await?;
                posts.entry(id).or_insert(value);
            }
        }
        while posts.len() > 2000 {
            posts.pop_first();
        }
        self.store
            .set_kv(&key, &serde_json::to_string(&posts)?)
            .await?;
        self.store.set_kv(&marker, "true").await?;
        Ok(())
    }
}

#[cfg(test)]
mod archive_tests {
    use super::*;
    #[test]
    fn legacy_contact_scope_is_checked() {
        let p = serde_json::json!({"post":{"target":"test","id":"18446744073709551615","time":100,"text":"Hi"}});
        let row = serde_json::json!({"post":p.to_string(),"images":"[]"});
        assert_eq!(legacy_scope(42, "wx_a"), "[42,\"wx_a\"]");
        assert_eq!(legacy_post(&row, "test").unwrap().0, u64::MAX);
        assert!(legacy_post(&row, "other").is_none());
    }
}

fn truncate_escaped_html_utf16(escaped: &str, max_utf16: usize) -> String {
    if escaped.encode_utf16().count() <= max_utf16 {
        return escaped.to_string();
    }
    let limit = max_utf16.saturating_sub(1);
    let mut used = 0usize;
    let mut cut = 0usize;
    for (idx, ch) in escaped.char_indices() {
        let w = ch.len_utf16();
        if used + w > limit {
            break;
        }
        used += w;
        cut = idx + ch.len_utf8();
    }
    let mut prefix = &escaped[..cut];
    if let Some(amp) = prefix.rfind('&')
        && !prefix[amp..].contains(';')
    {
        prefix = &prefix[..amp];
    }
    format!("{prefix}…")
}

fn format_moment_html(
    post_title: &str,
    meta_html: &str,
    text: &str,
    stats: &str,
    notes: &[String],
    max_utf16: usize,
) -> String {
    let header = format!("<b>{}</b>\n{meta_html}", escape_html(post_title));
    let notes_html: String = notes
        .iter()
        .map(|n| format!("\n{}", escape_html(n)))
        .collect();
    let footer = format!("\n\n{}{notes_html}", escape_html(stats));
    if text.trim().is_empty() {
        return format!("{header}{footer}");
    }
    let overhead = bridge_core::visible_utf16_len(&header)
        + bridge_core::visible_utf16_len(&footer)
        + 4; // `\n\n` + `\n\n`
    let budget = max_utf16.saturating_sub(overhead);
    let escaped = truncate_escaped_html_utf16(&escape_html(text), budget);
    format!("{header}\n\n<blockquote>{escaped}</blockquote>{footer}")
}

impl Bridge {
    #[allow(clippy::too_many_arguments)]
    async fn show_moment(
        &self,
        m: &TgMessage,
        account: &str,
        target: &str,
        name: &str,
        local: bool,
        cursor: u64,
        photo_idx: usize,
        previous_msg: Option<(i64, &'static str)>,
        is_photo_flip: bool,
    ) -> Result<String> {
        let code = if m.chat.id < 0 {
            let binding = self
                .store
                .get_binding_by_tg(m.chat.id, m.message_thread_id)
                .await?
                .context("会话未绑定")?;
            ensure!(binding.wxid == target && !binding.is_room, "会话绑定已更改");
            super::guard::toggle_key(&binding)
        } else {
            let tok = self
                .interactions
                .lock()
                .await
                .register_blacklist_target(target);
            format!("dm_{tok}")
        };
        let prev_extras = if previous_msg.is_some() {
            self.interactions
                .lock()
                .await
                .moment_extra_ids
                .remove(&scope(m))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut tip_text: Option<String> = None;
        let (mut posts, more, position_label) = if local {
            let archive = self
                .read_archive(&format!("moments:{account}:{target}"))
                .await?;
            let all_desc: Vec<(u64, Value)> = archive.into_iter().rev().collect();
            let total = all_desc.len();
            let filtered: Vec<(usize, Value)> = all_desc
                .into_iter()
                .enumerate()
                .filter(|(_, (id, _))| cursor == 0 || *id < cursor)
                .take(2)
                .map(|(idx, (_, v))| (idx + 1, v))
                .collect();
            let more = filtered.len() > 1;
            let pos = filtered
                .first()
                .map(|(n, _)| format!("{n}/{total}"))
                .unwrap_or_default();
            (filtered.into_iter().map(|(_, v)| v).collect::<Vec<_>>(), more, pos)
        } else {
            let cache_key = format!("{account}:{target}");
            let cached_hit = {
                let mut inter = self.interactions.lock().await;
                inter
                    .moment_page_cache
                    .retain(|_, (_, _, _, ts)| ts.elapsed() < Duration::from_secs(120));
                if cursor == 0 {
                    // Fresh /moments fetch starts a new online page buffer unless flipping photos on the current post.
                    if is_photo_flip {
                        inter.moment_page_cache.get(&cache_key).cloned()
                    } else {
                        None
                    }
                } else {
                    inter.moment_page_cache.get(&cache_key).and_then(|(map, next, tip, ts)| {
                        let remaining: Vec<Value> = map
                            .range(..cursor)
                            .rev()
                            .take(2)
                            .map(|(_, v)| v.clone())
                            .collect();
                        if remaining.is_empty() {
                            None
                        } else {
                            Some((
                                remaining.into_iter().filter_map(|v| v["id"].as_u64().map(|id| (id, v))).collect(),
                                *next,
                                tip.clone(),
                                *ts,
                            ))
                        }
                    })
                }
            };
            let (posts, more, tip) = if let Some((subset, cached_next, tip, _)) = cached_hit {
                let ordered: Vec<Value> = subset.into_values().rev().collect();
                let more = cached_next > 0 || ordered.len() > 1;
                (ordered, more, tip)
            } else {
                let md5_key = format!("moments-md5:{account}:{target}");
                let md5 = if cursor == 0 {
                    String::new()
                } else {
                    self.store.get_kv(&md5_key).await.ok().flatten().unwrap_or_default()
                };
                let (p, n, hash, tip) = self
                    .wx
                    .moments_for_contact_with_tip(account, target, cursor, &md5)
                    .await?;
                if !hash.is_empty() {
                    let _ = self.store.set_kv(&md5_key, &hash).await;
                }
                let tip_opt = (!tip.trim().is_empty()).then_some(tip);
                {
                    let mut inter = self.interactions.lock().await;
                    let entry = if cursor == 0 {
                        let mut m_map = BTreeMap::new();
                        for post in &p {
                            if let Some(pid) = post["id"].as_u64() {
                                m_map.insert(pid, post.clone());
                            }
                        }
                        (m_map, n, tip_opt.clone(), Instant::now())
                    } else {
                        let mut m_map = inter
                            .moment_page_cache
                            .remove(&cache_key)
                            .map(|(old, _, _, _)| old)
                            .unwrap_or_default();
                        for post in &p {
                            if let Some(pid) = post["id"].as_u64() {
                                m_map.insert(pid, post.clone());
                            }
                        }
                        (m_map, n, tip_opt.clone(), Instant::now())
                    };
                    inter.moment_page_cache.insert(cache_key, entry);
                }
                let more = n > 0 || p.len() > 1;
                (p, more, tip_opt)
            };
            tip_text = tip;
            let (depth, total_cached) = {
                let inter = self.interactions.lock().await;
                let d = inter
                    .moment_history
                    .get(&scope(m))
                    .map(|h| h.len() + 1)
                    .unwrap_or(1);
                let cached_n = inter
                    .moment_page_cache
                    .get(&format!("{account}:{target}"))
                    .map(|(map, _, _, _)| map.len())
                    .unwrap_or(posts.len());
                (d, cached_n.max(d))
            };
            let pos_label = if more {
                format!("{depth}/{total_cached}+")
            } else {
                format!("{depth}/{total_cached}")
            };
            (posts, more, pos_label)
        };
        posts.sort_by_key(|p| std::cmp::Reverse(p["id"].as_u64()));
        let short_name: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(48).collect();
        let short_name = if short_name.is_empty() {
            target.chars().take(48).collect::<String>()
        } else {
            short_name
        };
        let button =
            |label: &str, op: &str| InlineButton::callback(label, format!("mom:{code}:{op}"));
        let Some(post) = posts.first() else {
            let empty_msg = if local {
                format!("<b>{} · 本地归档</b>\n暂无已保存动态。", escape_html(&short_name))
            } else {
                let mut msg_html = format!(
                    "<b>{} · 朋友圈</b>\n{}",
                    escape_html(&short_name),
                    if cursor == 0 {
                        "没有可查看的朋友圈。对方可能未发布，或当前微信账号不可见。"
                    } else {
                        "没有更多可查看的动态。"
                    }
                );
                if let Some(tip) = tip_text.filter(|t| !t.trim().is_empty()) {
                    msg_html.push_str(&format!("\n\n<i>{}</i>", escape_html(tip.trim())));
                }
                msg_html
            };
            let kb = InlineKeyboardMarkup::single_row(if local {
                vec![
                    button("🌐 线上朋友圈", "online"),
                    button("⚙️ 保存设置", "cfg"),
                ]
            } else {
                vec![
                    button("📦 本地归档", "local"),
                    button("⚙️ 保存设置", "cfg"),
                ]
            });
            let empty_opts = SendOptions {
                topic_id: m.message_thread_id,
                reply_markup: Some(kb),
                protect_content: true,
                disable_link_preview: Some(true),
                ..Default::default()
            };
            let mut edited_in_place = false;
            if let Some((prev_id, "text")) = previous_msg
                && self
                    .tg
                    .edit_message_text(m.chat.id, prev_id, &empty_msg, &empty_opts)
                    .await
                    .is_ok()
            {
                edited_in_place = true;
                self.interactions
                    .lock()
                    .await
                    .moment_displayed_kind
                    .insert(scope(m), (prev_id, "text"));
            }
            if !edited_in_place
                && let Ok(sent) = self.tg.send_message(m.chat.id, &empty_msg, &empty_opts).await
            {
                self.interactions
                    .lock()
                    .await
                    .moment_displayed_kind
                    .insert(scope(m), (sent.message_id, "text"));
                if let Some((prev_id, _)) = previous_msg
                    && prev_id != sent.message_id
                {
                    let _ = self.tg.delete_message(m.chat.id, prev_id).await;
                }
            }
            for eid in prev_extras {
                let _ = self.tg.delete_message(m.chat.id, eid).await;
            }
            return Ok(String::new());
        };
        let id = post["id"].as_u64().context("无效的朋友圈 ID")?;
        let photos = super::moment_photos::preview(account, target, post, local).await;
        // Auto-archive viewed online posts unconditionally so `本地归档` count stays in sync (`v6:MomentsTelegram.ts:450`).
        if !local {
            let archive_key = format!("moments:{account}:{target}");
            if let Ok(mut archive) = self.read_archive(&archive_key).await
                && let std::collections::btree_map::Entry::Vacant(e) = archive.entry(id)
            {
                e.insert(post.clone());
                while archive.len() > 2000 {
                    archive.pop_first();
                }
                if let Ok(raw) = serde_json::to_string(&archive) {
                    let _ = self.store.set_kv(&archive_key, &raw).await;
                }
            }
            super::moment_photos::save_preview_bytes(account, target, id, &photos).await;
        }
        ensure!(
            self.active_wxid().await.as_deref() == Some(account)
                && (m.chat.id > 0 || self.bound_target(m, target).await),
            "账号或绑定已改变"
        );
        let has_prev = {
            let mut inter = self.interactions.lock().await;
            inter.moment_current.insert(scope(m), (local, cursor));
            inter
                .moment_history
                .get(&scope(m))
                .is_some_and(|h| !h.is_empty())
        };
        let mut nav = Vec::new();
        if has_prev {
            nav.push(button("‹ 上一条", "prev"));
        }
        if !position_label.is_empty() {
            nav.push(button(&position_label, "noop"));
        }
        if more {
            let next_label = if !local && posts.len() <= 1 {
                "加载更多 ›"
            } else {
                "下一条 ›"
            };
            nav.push(
                button(
                    next_label,
                    &format!("{}:{id}", if local { "local" } else { "online" }),
                )
                .with_style("primary"),
            );
        }
        let mut base_rows = Vec::new();
        if !nav.is_empty() {
            base_rows.push(nav);
        }
        base_rows.push(vec![
            if local {
                button("🌐 线上朋友圈", "online")
            } else {
                button("📦 本地归档", "local")
            },
            button("⚙️ 保存设置", "cfg"),
        ]);
        let opts = SendOptions {
            topic_id: m.message_thread_id,
            reply_markup: Some(InlineKeyboardMarkup {
                rows: base_rows.clone(),
            }),
            raw_wechat_content: true,
            protect_content: true,
            disable_link_preview: Some(true),
            ..Default::default()
        };
        let text = post["text"].as_str().unwrap_or_default();
        let has_other_media = post["otherMedia"].as_bool().unwrap_or(false);
        let unix_ts = post["time"].as_i64().unwrap_or_default();
        let tz = bridge_core::configured_tz_offset();
        let local_time = chrono::DateTime::from_timestamp(unix_ts, 0)
            .unwrap_or_default()
            .with_timezone(&tz)
            .format("%Y-%m-%d %H:%M")
            .to_string();
        let time_html = if unix_ts > 0 {
            format!("<tg-time unix=\"{unix_ts}\" format=\"dt\">{local_time}</tg-time>")
        } else {
            local_time
        };
        let meta_html = if position_label.is_empty() {
            time_html.clone()
        } else {
            format!("{time_html} · 第 {position_label} 条")
        };
        let post_title = format!(
            "{} · {}",
            short_name,
            if local { "本地归档" } else { "朋友圈" }
        );
        let expected_photos = post["photos"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(photos.len());
        let photo_stat = if expected_photos > 0 {
            format!("  ·  图片 {}/{}", photos.len(), expected_photos)
        } else {
            String::new()
        };
        let stats = format!(
            "赞 {}  ·  评论 {}{}",
            post["likes"].as_u64().unwrap_or(0),
            post["comments"].as_u64().unwrap_or(0),
            photo_stat
        );
        let mut notes: Vec<String> = Vec::new();
        if has_other_media {
            notes.push("另有暂不支持预览的附件。".to_string());
        }
        if let Some(tip) = tip_text.as_deref().filter(|t| !t.trim().is_empty()) {
            notes.push(tip.trim().to_string());
        }
        if !is_photo_flip
            && self.cfg.rich_messages_enabled
            && !self.is_compat_mode(m.chat.id).await
        {
            let mut blocks = vec![
                format!("<h4><b>{}</b></h4>", escape_html(&post_title)),
                format!("<footer>{meta_html}</footer>"),
                "<hr/>".to_string(),
            ];
            if !text.trim().is_empty() {
                blocks.push(format!("<p>{}</p>", escape_html(text).replace('\n', "<br>")));
            }
            if photos.len() == 1 {
                blocks.push(format!("<img src=\"tg://photo?id=img_{}\"/>", photos[0].id));
            } else if photos.len() > 1 {
                let imgs: String = photos
                    .iter()
                    .map(|p| format!("<img src=\"tg://photo?id=img_{}\"/>", p.id))
                    .collect();
                blocks.push(format!("<tg-collage>{imgs}</tg-collage>"));
            }
            blocks.push(format!("<footer>{}</footer>", escape_html(&stats)));
            for note in &notes {
                blocks.push(format!("<footer>{}</footer>", escape_html(note)));
            }
            let rich = blocks.join("\n");
            let rich_res = match self
                .tg
                .send_rich_message(m.chat.id, &rich, &photos, &opts)
                .await
            {
                Err(telegram::TelegramError::Api { code: 400, .. })
                    if rich.contains("<tg-time") =>
                {
                    let stripped = bridge_core::strip_tg_time_tags(&rich);
                    self.tg
                        .send_rich_message(m.chat.id, &stripped, &photos, &opts)
                        .await
                }
                other => other,
            };
            match rich_res {
                Ok(sent) => {
                    self.interactions
                        .lock()
                        .await
                        .moment_displayed_kind
                        .insert(scope(m), (sent.message_id, "rich"));
                    if let Some((prev_id, _)) = previous_msg
                        && prev_id != sent.message_id
                    {
                        let _ = self.tg.delete_message(m.chat.id, prev_id).await;
                    }
                    for eid in prev_extras {
                        let _ = self.tg.delete_message(m.chat.id, eid).await;
                    }
                    return Ok(String::new());
                }
                Err(ref err) if telegram::is_rich_rejected_err(err) => {
                    self.tg.reject_rich(m.chat.id);
                }
                Err(telegram::TelegramError::Api { code: 400, .. }) => {}
                Err(_) => return Ok("动态发送结果未确认，请核对当前会话。".into()),
            }
        }
        let safe_idx = if photos.is_empty() {
            0
        } else {
            photo_idx.min(photos.len() - 1)
        };
        let compat_stats = if expected_photos > 0 {
            if photos.len() > 1 {
                let extra_exp = if photos.len() < expected_photos {
                    format!("（共 {expected_photos} 张）")
                } else {
                    String::new()
                };
                format!(
                    "赞 {}  ·  评论 {}  ·  图片 {}/{}{}",
                    post["likes"].as_u64().unwrap_or(0),
                    post["comments"].as_u64().unwrap_or(0),
                    safe_idx + 1,
                    photos.len(),
                    extra_exp
                )
            } else {
                stats.clone()
            }
        } else {
            stats.clone()
        };
        let fallback_html = format_moment_html(&post_title, &meta_html, text, &compat_stats, &notes, 4096);
        // Compat mode single-photo card with in-place `editMessageMedia` flipping (`v6` parity).
        if !photos.is_empty() {
            let mut kb_rows = Vec::new();
            if photos.len() > 1 {
                let local_flag = if local { 1 } else { 0 };
                let mut pager_row = Vec::new();
                if safe_idx > 0 {
                    pager_row.push(button(
                        "‹ 上一张",
                        &format!("pic:{local_flag}:{cursor}:{}", safe_idx - 1),
                    ));
                }
                pager_row.push(button(&format!("{}/{}", safe_idx + 1, photos.len()), "noop"));
                if safe_idx + 1 < photos.len() {
                    pager_row.push(button(
                        "下一张 ›",
                        &format!("pic:{local_flag}:{cursor}:{}", safe_idx + 1),
                    ));
                }
                kb_rows.push(pager_row);
            }
            kb_rows.extend(base_rows.clone());
            let photo_opts = SendOptions {
                topic_id: m.message_thread_id,
                reply_markup: Some(InlineKeyboardMarkup { rows: kb_rows }),
                raw_wechat_content: true,
                protect_content: true,
                disable_link_preview: Some(true),
                ..Default::default()
            };
            let photo = &photos[safe_idx];
            if bridge_core::visible_utf16_len(&fallback_html) <= 1024 {
                if let Some((edit_mid, "photo")) = previous_msg {
                    let edit_res = match self
                        .tg
                        .edit_message_media_photo(
                            m.chat.id,
                            edit_mid,
                            &photo.file_name,
                            photo.bytes.clone(),
                            Some(&fallback_html),
                            &photo_opts,
                        )
                        .await
                    {
                        Err(telegram::TelegramError::Api { code: 400, .. })
                            if fallback_html.contains("<tg-time") =>
                        {
                            let stripped = bridge_core::strip_tg_time_tags(&fallback_html);
                            self.tg
                                .edit_message_media_photo(
                                    m.chat.id,
                                    edit_mid,
                                    &photo.file_name,
                                    photo.bytes.clone(),
                                    Some(&stripped),
                                    &photo_opts,
                                )
                                .await
                        }
                        other => other,
                    };
                    if edit_res.is_ok() {
                        let mut inter = self.interactions.lock().await;
                        inter
                            .moment_photo_index
                            .insert((m.chat.id, m.message_thread_id, edit_mid), safe_idx);
                        inter
                            .moment_displayed_kind
                            .insert(scope(m), (edit_mid, "photo"));
                        drop(inter);
                        for eid in prev_extras {
                            let _ = self.tg.delete_message(m.chat.id, eid).await;
                        }
                        return Ok(String::new());
                    }
                }
                let send_res = match self
                    .tg
                    .send_photo(
                        m.chat.id,
                        &photo.file_name,
                        photo.bytes.clone(),
                        Some(&fallback_html),
                        &photo_opts,
                    )
                    .await
                {
                    Err(telegram::TelegramError::Api { code: 400, .. })
                        if fallback_html.contains("<tg-time") =>
                    {
                        let stripped = bridge_core::strip_tg_time_tags(&fallback_html);
                        self.tg
                            .send_photo(
                                m.chat.id,
                                &photo.file_name,
                                photo.bytes.clone(),
                                Some(&stripped),
                                &photo_opts,
                            )
                            .await
                    }
                    other => other,
                };
                if let Ok(sent) = send_res {
                    let mut inter = self.interactions.lock().await;
                    inter
                        .moment_photo_index
                        .insert((m.chat.id, m.message_thread_id, sent.message_id), safe_idx);
                    inter
                        .moment_displayed_kind
                        .insert(scope(m), (sent.message_id, "photo"));
                    drop(inter);
                    if let Some((prev_id, _)) = previous_msg
                        && prev_id != sent.message_id
                    {
                        let _ = self.tg.delete_message(m.chat.id, prev_id).await;
                    }
                    for eid in prev_extras {
                        let _ = self.tg.delete_message(m.chat.id, eid).await;
                    }
                    return Ok(String::new());
                }
            } else {
                // Long caption (>1024 chars): send single photo + text card with full pager keyboard (`v6:294-313`).
                let photo_only_opts = SendOptions {
                    topic_id: m.message_thread_id,
                    protect_content: true,
                    ..Default::default()
                };
                let photo_id = self
                    .tg
                    .send_photo(
                        m.chat.id,
                        &photo.file_name,
                        photo.bytes.clone(),
                        None,
                        &photo_only_opts,
                    )
                    .await
                    .ok()
                    .map(|s| s.message_id);
                let sent_text = match self
                    .tg
                    .send_message(m.chat.id, &fallback_html, &photo_opts)
                    .await
                {
                    Err(telegram::TelegramError::Api { code: 400, .. })
                        if fallback_html.contains("<tg-time") =>
                    {
                        let stripped = bridge_core::strip_tg_time_tags(&fallback_html);
                        self.tg
                            .send_message(m.chat.id, &stripped, &photo_opts)
                            .await?
                    }
                    other => other?,
                };
                {
                    let mut inter = self.interactions.lock().await;
                    inter
                        .moment_displayed_kind
                        .insert(scope(m), (sent_text.message_id, "text"));
                    if let Some(pid) = photo_id {
                        inter.moment_extra_ids.insert(scope(m), vec![pid]);
                    }
                }
                if let Some((prev_id, _)) = previous_msg
                    && prev_id != sent_text.message_id
                {
                    let _ = self.tg.delete_message(m.chat.id, prev_id).await;
                }
                for eid in prev_extras {
                    let _ = self.tg.delete_message(m.chat.id, eid).await;
                }
                return Ok(String::new());
            }
        }
        // Text-only post (or photo send fallback): edit in-place when previous message is also text (`v6:326-344`).
        let mut edited_text = false;
        if let Some((edit_mid, "text")) = previous_msg {
            let edit_res = match self
                .tg
                .edit_message_text(m.chat.id, edit_mid, &fallback_html, &opts)
                .await
            {
                Err(telegram::TelegramError::Api { code: 400, .. })
                    if fallback_html.contains("<tg-time") =>
                {
                    let stripped = bridge_core::strip_tg_time_tags(&fallback_html);
                    self.tg
                        .edit_message_text(m.chat.id, edit_mid, &stripped, &opts)
                        .await
                }
                other => other,
            };
            if edit_res.is_ok() {
                edited_text = true;
                self.interactions
                    .lock()
                    .await
                    .moment_displayed_kind
                    .insert(scope(m), (edit_mid, "text"));
            }
        }
        if !edited_text {
            let sent = match self.tg.send_message(m.chat.id, &fallback_html, &opts).await {
                Err(telegram::TelegramError::Api { code: 400, .. })
                    if fallback_html.contains("<tg-time") =>
                {
                    let stripped = bridge_core::strip_tg_time_tags(&fallback_html);
                    self.tg.send_message(m.chat.id, &stripped, &opts).await?
                }
                other => other?,
            };
            self.interactions
                .lock()
                .await
                .moment_displayed_kind
                .insert(scope(m), (sent.message_id, "text"));
            if let Some((prev_id, _)) = previous_msg
                && prev_id != sent.message_id
            {
                let _ = self.tg.delete_message(m.chat.id, prev_id).await;
            }
        }
        for eid in prev_extras {
            let _ = self.tg.delete_message(m.chat.id, eid).await;
        }
        Ok(String::new())
    }

    pub(crate) async fn moment_action(self: &Arc<Self>, cb: &TgCallbackQuery, data: &str) {
        let owner = cb.from.id;
        {
            let mut inter = self.interactions.lock().await;
            if !inter.moment_busy.insert(owner) {
                drop(inter);
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("正在处理，请稍候。"), false)
                    .await;
                return;
            }
        }
        self.moment_action_inner(cb, data).await;
        self.interactions.lock().await.moment_busy.remove(&owner);
    }

    async fn moment_action_inner(self: &Arc<Self>, cb: &TgCallbackQuery, data: &str) {
        let Some(m) = cb.message.as_ref() else {
            return;
        };
        let lock = self.group_create_lock.read().await;
        let Some((code, operation)) = data.split_once(':') else {
            return;
        };
        if operation == "noop" {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        let target_wxid = if let Some(tok) = code.strip_prefix("dm_") {
            if m.chat.id != self.owner_id() {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("无权操作"), true)
                    .await;
                return;
            }
            let Some(wxid) = self
                .interactions
                .lock()
                .await
                .resolve_blacklist_target(tok)
            else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("原卡片已过期，请重新发送 /moments"), true)
                    .await;
                return;
            };
            wxid
        } else {
            let Ok(Some(binding)) = self
                .store
                .get_binding_by_tg(m.chat.id, m.message_thread_id)
                .await
            else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("原绑定已更改，请重新发送 /moments"), true)
                    .await;
                return;
            };
            if super::guard::toggle_key(&binding) != code || binding.is_room {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("原绑定已更改，请重新发送 /moments"), true)
                    .await;
                return;
            }
            binding.wxid
        };
        let prev_kind: &'static str = self
            .interactions
            .lock()
            .await
            .moment_displayed_kind
            .get(&scope(m))
            .filter(|(id, _)| *id == m.message_id)
            .map(|(_, k)| *k)
            .unwrap_or(if m.photo.is_some() { "photo" } else { "text" });
        let previous_msg = Some((m.message_id, prev_kind));
        let (action, cursor) = operation.split_once(':').unwrap_or((operation, ""));
        if action == "pic" {
            let Some(account) = self.active_wxid().await else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("微信未登录"), true)
                    .await;
                return;
            };
            let mut parts = cursor.splitn(3, ':');
            let is_local = parts.next() == Some("1");
            let cur_val = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let idx_val = parts.next().and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
            let display_name = self
                .store
                .get_contact(&target_wxid)
                .await
                .ok()
                .flatten()
                .map(|c| c.display_name().to_string())
                .filter(|s| !s.trim().is_empty());
            let display_name = match display_name {
                Some(n) => n,
                None => self
                    .store
                    .get_binding_by_wxid(&target_wxid)
                    .await
                    .ok()
                    .flatten()
                    .map(|b| b.title)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| target_wxid.clone()),
            };
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            let _ = Box::pin(self.show_moment(
                m,
                &account,
                &target_wxid,
                &display_name,
                is_local,
                cur_val,
                idx_val,
                Some((m.message_id, prev_kind)),
                true,
            ))
            .await;
            return;
        }
        if matches!(
            action,
            "cfg" | "clearask" | "clearconfirm" | "cfgon" | "cfgoff"
        ) {
            let Some(account) = self.active_wxid().await else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("微信未登录"), true)
                    .await;
                return;
            };
            let target = target_wxid.clone();
            let extra = self
                .interactions
                .lock()
                .await
                .moment_extra_ids
                .remove(&scope(m))
                .unwrap_or_default();
            for eid in extra {
                let _ = self.tg.delete_message(m.chat.id, eid).await;
            }
            let card_ref = m.card_ref(Some(cb.from.id));
            let compat = self.is_compat_mode(m.chat.id).await;
            let btn = |label: &str, op: &str| InlineButton::callback(label, format!("mom:{code}:{op}"));
            let friend_name = match self
                .store
                .get_contact(&target)
                .await
                .ok()
                .flatten()
                .map(|c| c.display_name().to_string())
                .filter(|s| !s.trim().is_empty())
            {
                Some(n) => n,
                None => self
                    .store
                    .get_binding_by_wxid(&target)
                    .await
                    .ok()
                    .flatten()
                    .map(|b| b.title)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| target.clone()),
            };
            if action == "cfgon" || action == "cfgoff" {
                let enable = action == "cfgon";
                let _ = self
                    .store
                    .set_kv(
                        &format!("moments-daily:{account}:{target}"),
                        if enable { "true" } else { "false" },
                    )
                    .await;
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if enable {
                            "已开启该好友的每日图文归档"
                        } else {
                            "已关闭每日图文归档"
                        }),
                        false,
                    )
                    .await;
            } else if action == "clearconfirm" {
                let job_key = format!("{account}:{target}");
                if self
                    .interactions
                    .lock()
                    .await
                    .moment_save_jobs
                    .contains(&job_key)
                {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some("朋友圈正在归档，请完成后再清空。"),
                            true,
                        )
                        .await;
                    return;
                }
                let _ = self
                    .store
                    .set_kv(&format!("moments:{account}:{target}"), "{}")
                    .await;
                let _ = self
                    .store
                    .set_kv(&format!("moments-cursor:{account}:{target}"), "0")
                    .await;
                super::moment_photos::clear_images(&account, &target).await;
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("已清空本地朋友圈归档"), false)
                    .await;
                // Fall through directly to settings screen (`v6:MomentsTelegram.ts:588`).
            } else if action == "clearask" {
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                let html = format!(
                    "确定删除 <b>{}</b> 的本地归档？不会影响微信里的朋友圈，也不会删除已发送到 Telegram 的消息。",
                    escape_html(&friend_name)
                );
                let kb = InlineKeyboardMarkup::single_row(vec![
                    btn("🗑 确认清空归档", "clearconfirm").with_style("danger"),
                    btn("❌ 取消", "cfg"),
                ]);
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        m.chat.id,
                        &html,
                        None,
                        None,
                        Some(&card_ref),
                        &SendOptions {
                            topic_id: m.message_thread_id,
                            reply_markup: Some(kb),
                            protect_content: true,
                            disable_link_preview: Some(true),
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
                return;
            } else {
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            }
            let daily = self
                .store
                .get_kv(&format!("moments-daily:{account}:{target}"))
                .await
                .ok()
                .flatten()
                .as_deref()
                == Some("true");
            let archived_cnt = self
                .read_archive(&format!("moments:{account}:{target}"))
                .await
                .map(|m| m.len())
                .unwrap_or(0);
            let html = format!(
                "<b>{} · 朋友圈保存</b>\n\n每日同步：<b>{}</b>\n本地归档：<b>{archived_cnt}</b> 条\n\n<i>每天最多检查一次。关闭不会删除已有内容。</i>",
                escape_html(&friend_name),
                if daily { "已开启" } else { "已关闭" }
            );
            let has_checkpoint = self
                .store
                .get_kv(&format!("moments-cursor:{account}:{target}"))
                .await
                .ok()
                .flatten()
                .and_then(|s| s.parse::<u64>().ok())
                .is_some_and(|c| c > 0);
            let mut cfg_rows = vec![vec![btn(
                if has_checkpoint {
                    "▶️ 继续上次未完成的保存"
                } else {
                    "💾 立即保存当前可见的全部动态"
                },
                "save",
            )
            .with_style("primary")]];
            cfg_rows.push(vec![if daily {
                btn("⏹ 停止每日同步", "cfgoff").with_style("danger")
            } else {
                btn("▶️ 开启每日同步", "cfgon").with_style("primary")
            }]);
            cfg_rows.push(vec![
                btn("📦 本地归档", "local"),
                btn("🌐 线上朋友圈", "online"),
            ]);
            if archived_cnt > 0 {
                cfg_rows.push(vec![btn("🗑 清空此人归档…", "clearask").with_style("danger")]);
            }
            let kb = InlineKeyboardMarkup { rows: cfg_rows };
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    None,
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        topic_id: m.message_thread_id,
                        reply_markup: Some(kb),
                        protect_content: true,
                        disable_link_preview: Some(true),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            return;
        }
        let dm_prefix = if m.chat.id > 0 {
            format!("{target_wxid} ")
        } else {
            String::new()
        };
        if matches!(action, "on" | "off") {
            let reply = Box::pin(self.moments_command_inner(
                m,
                "/savemoments",
                &format!("{dm_prefix}{action}"),
                None,
            ))
            .await
            .unwrap_or_else(|e| e.to_string());
            let _ = self.tg.answer_callback_query(&cb.id, Some(&reply), false).await;
            if let Some((cur_local, cur_cursor)) =
                self.interactions.lock().await.moment_current.get(&scope(m)).copied()
            {
                let cur_arg = if cur_local {
                    if cur_cursor == 0 {
                        format!("{dm_prefix}local")
                    } else {
                        format!("{dm_prefix}local {cur_cursor}")
                    }
                } else if cur_cursor == 0 {
                    dm_prefix.trim().to_string()
                } else {
                    format!("{dm_prefix}{cur_cursor}")
                };
                let _ = Box::pin(self.moments_command_inner(m, "/moments", &cur_arg, previous_msg))
                    .await;
            }
            drop(lock);
            return;
        }
        let (cmd, arg) = match action {
            "save" => ("/savemoments", dm_prefix.trim().to_string()),
            "prev" => {
                let prev = self
                    .interactions
                    .lock()
                    .await
                    .moment_history
                    .get_mut(&scope(m))
                    .and_then(|h| h.pop());
                let Some((was_local, prev_cursor)) = prev else {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("已经是第一条了"), false)
                        .await;
                    return;
                };
                let arg = if was_local {
                    if prev_cursor == 0 {
                        format!("{dm_prefix}local")
                    } else {
                        format!("{dm_prefix}local {prev_cursor}")
                    }
                } else if prev_cursor == 0 {
                    dm_prefix.trim().to_string()
                } else {
                    format!("{dm_prefix}{prev_cursor}")
                };
                ("/moments", arg)
            }
            "local" => {
                let mut inter = self.interactions.lock().await;
                if cursor.is_empty() {
                    inter.moment_history.remove(&scope(m));
                } else if let Some(prev_state) = inter.moment_current.get(&scope(m)).copied() {
                    let entry = inter.moment_history.entry(scope(m)).or_default();
                    if entry.len() < 100 {
                        entry.push(prev_state);
                    }
                }
                (
                    "/moments",
                    format!("{dm_prefix}local {cursor}").trim().to_owned(),
                )
            }
            "online" => {
                let mut inter = self.interactions.lock().await;
                if cursor.is_empty() {
                    inter.moment_history.remove(&scope(m));
                } else if let Some(prev_state) = inter.moment_current.get(&scope(m)).copied() {
                    let entry = inter.moment_history.entry(scope(m)).or_default();
                    if entry.len() < 100 {
                        entry.push(prev_state);
                    }
                }
                ("/moments", format!("{dm_prefix}{cursor}").trim().to_owned())
            }
            _ => return,
        };
        let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
        let pass_prev = if matches!(action, "local" | "online" | "prev") {
            previous_msg
        } else {
            None
        };
        let reply = Box::pin(self.moments_command_inner(m, cmd, &arg, pass_prev))
            .await
            .unwrap_or_else(|e| escape_html(&e.to_string()));
        if !reply.is_empty() {
            let _ = self
                .tg
                .send_message(
                    m.chat.id,
                    &reply,
                    &SendOptions {
                        protect_content: true,
                        ..reply_opts(m)
                    },
                )
                .await;
        }
        drop(lock);
    }
}

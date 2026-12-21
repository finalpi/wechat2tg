use super::*;
use crate::interactions::PendingMentionSend;
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

mod actions;
mod mentions;
mod moments;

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
    if is_dup {
        let disambig = nickname
            .map(str::trim)
            .filter(|n| !n.is_empty() && *n != name);
        let tag = if let Some(nick) = disambig {
            truncate_label(nick, 8)
        } else {
            wxid.chars()
                .rev()
                .take(6)
                .collect::<String>()
                .chars()
                .rev()
                .collect()
        };
        if !tag.is_empty() {
            let suffix = format!(" ({tag})");
            let head_budget = max_chars.saturating_sub(suffix.chars().count()).max(3);
            return format!("{}{suffix}", truncate_label(name, head_budget));
        }
    }
    truncate_label(name, max_chars)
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
        let en = bridge_core::is_default_language_en();
        let pages = self.members.len().div_ceil(PAGE).max(1);
        let page = self.page.min(pages.saturating_sub(1));
        let mut rows = vec![];
        let prev_lbl = if en { "‹ Prev" } else { "‹ 上一页" };
        let next_lbl = if en { "Next ›" } else { "下一页 ›" };
        let list_sep = if en { ", " } else { "、" };

        match &self.purpose {
            Purpose::Mention { body, query } => {
                rows.push(vec![button(
                    if en { "@All" } else { "@所有人" },
                    tok,
                    "all",
                )]);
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
                        nav.push(button(prev_lbl, tok, "prev"));
                    }
                    nav.push(button(format!("{} / {pages}", page + 1), tok, "noop"));
                    if page + 1 < pages {
                        nav.push(button(next_lbl, tok, "next"));
                    }
                    rows.push(nav);
                }
                let selected_count = self.selected.len();
                let next_btn = if selected_count > 0 {
                    let label = if !body.is_empty() {
                        if en {
                            format!("Send ({selected_count} selected)")
                        } else {
                            format!("确认发送（已选 {selected_count} 人）")
                        }
                    } else if en {
                        format!("Next ({selected_count} selected)")
                    } else {
                        format!("下一步（已选 {selected_count} 人）")
                    };
                    button(label, tok, "go").with_style("primary")
                } else {
                    button(if en { "Next" } else { "下一步" }, tok, "go")
                };
                rows.push(vec![
                    next_btn,
                    button(if en { "❌ Cancel" } else { "❌ 取消" }, tok, "cancel")
                        .with_style("danger"),
                ]);

                let chosen_names: Vec<String> = self
                    .selected
                    .iter()
                    .filter_map(|idx| self.members.get(*idx))
                    .map(|(_, label)| format!("@{label}"))
                    .collect();
                let meta_text = if !query.is_empty() {
                    if en {
                        format!("Filter: {query} · {} member(s)", self.members.len())
                    } else {
                        format!("筛选：{query} · 共 {} 人", self.members.len())
                    }
                } else if en {
                    format!("{} member(s) · Multi-select", self.members.len())
                } else {
                    format!("共 {} 人 · 支持多选", self.members.len())
                };
                let title = if en {
                    "Select group members to @"
                } else {
                    "选择要 @ 的群成员"
                };
                let header = if en {
                    format!("<b>{title}</b> ({})", escape_html(&meta_text))
                } else {
                    format!("<b>{title}</b>（{}）", escape_html(&meta_text))
                };
                let selected_line = if !chosen_names.is_empty() {
                    if en {
                        format!(
                            "\nSelected {}: <b>{}</b>\nSend your message directly, or tap Next below.",
                            chosen_names.len(),
                            escape_html(&chosen_names.join(list_sep))
                        )
                    } else {
                        format!(
                            "\n已选 {} 人：<b>{}</b>\n直接发消息即可发出，或点下方按钮继续。",
                            chosen_names.len(),
                            escape_html(&chosen_names.join(list_sep))
                        )
                    }
                } else if en {
                    "\nTap one or more members, then send your message.".to_string()
                } else {
                    "\n点选 1 位或多位成员后，直接发送消息内容即可。".to_string()
                };
                let mut html = format!("{header}{selected_line}");
                let body_lbl = if en { "Message: " } else { "内容：" };
                if !body.is_empty() {
                    html += &format!("\n{body_lbl}{}", escape_html(&truncate_label(body, 460)));
                }
                let mut rich_blocks = vec![
                    format!("<h4><b>{title}</b></h4>"),
                    format!("<footer>{}</footer>", escape_html(&meta_text)),
                    "<hr/>".to_string(),
                ];
                if !chosen_names.is_empty() {
                    rich_blocks.push(if en {
                        format!(
                            "<p>Selected {}: <b>{}</b></p>",
                            chosen_names.len(),
                            escape_html(&chosen_names.join(list_sep))
                        )
                    } else {
                        format!(
                            "<p>已选 {} 人：<b>{}</b></p>",
                            chosen_names.len(),
                            escape_html(&chosen_names.join(list_sep))
                        )
                    });
                    if !body.is_empty() {
                        rich_blocks.push(format!(
                            "<p>{body_lbl}{}</p>",
                            escape_html(&truncate_label(body, 460))
                        ));
                    }
                    rich_blocks.push(
                        if en {
                            "<footer>Send your message directly, or tap Next below</footer>"
                        } else {
                            "<footer>直接发消息即可发出，或点下方按钮继续</footer>"
                        }
                        .to_string(),
                    );
                } else {
                    if !body.is_empty() {
                        rich_blocks.push(format!(
                            "<p>{body_lbl}{}</p>",
                            escape_html(&truncate_label(body, 460))
                        ));
                    }
                    rich_blocks.push(
                        if en {
                            "<footer>Tap one or more members, then send your message</footer>"
                        } else {
                            "<footer>点选 1 位或多位成员后，直接发送消息内容即可</footer>"
                        }
                        .to_string(),
                    );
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
                        nav.push(button(prev_lbl, tok, "prev"));
                    }
                    nav.push(button(format!("{}/{pages}", page + 1), tok, "noop"));
                    if page + 1 < pages {
                        nav.push(button(next_lbl, tok, "next"));
                    }
                    rows.push(nav);
                }
                let ready = self.ready();
                let go_btn = if ready {
                    button(
                        if en {
                            format!("✅ Create Group ({})", self.selected.len())
                        } else {
                            format!("✅ 创建群聊 ({}人)", self.selected.len())
                        },
                        tok,
                        "go",
                    )
                    .with_style("success")
                } else {
                    button(
                        if en {
                            "Select at least 2"
                        } else {
                            "至少选 2 人"
                        },
                        tok,
                        "go",
                    )
                };
                rows.push(vec![
                    go_btn,
                    button(if en { "Cancel" } else { "取消" }, tok, "cancel"),
                ]);

                let selected_names: Vec<&str> = self
                    .selected
                    .iter()
                    .filter_map(|idx| self.members.get(*idx).map(|(_, n)| n.as_str()))
                    .collect();
                let mut lines = vec![
                    if en {
                        "<b>👥 Create WeChat Group</b>"
                    } else {
                        "<b>👥 发起微信群聊</b>"
                    }
                    .to_string(),
                ];
                if !name.is_empty() {
                    lines.push(if en {
                        format!("Preset group name: <code>{}</code>", escape_html(name))
                    } else {
                        format!("预设群名称：<code>{}</code>", escape_html(name))
                    });
                }
                if !selected_names.is_empty() {
                    let preview = selected_names
                        .iter()
                        .take(8)
                        .copied()
                        .collect::<Vec<_>>()
                        .join(list_sep);
                    let more = if selected_names.len() > 8 {
                        if en {
                            format!(" ({} total)", selected_names.len())
                        } else {
                            format!(" 等 {} 人", selected_names.len())
                        }
                    } else {
                        String::new()
                    };
                    lines.push(if en {
                        format!(
                            "Selected <b>{}</b>: {}{more}",
                            selected_names.len(),
                            escape_html(&preview)
                        )
                    } else {
                        format!(
                            "已选 <b>{}</b> 人：{}{more}",
                            selected_names.len(),
                            escape_html(&preview)
                        )
                    });
                } else {
                    lines.push(if en {
                        format!(
                            "<i>Tap at least 2 friends ({} available, Page {}/{pages})</i>",
                            self.members.len(),
                            page + 1
                        )
                    } else {
                        format!(
                            "<i>请点选至少 2 位好友（共 {} 位可选，第 {}/{pages} 页）</i>",
                            self.members.len(),
                            page + 1
                        )
                    });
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
                        nav.push(button(prev_lbl, tok, "prev"));
                    }
                    nav.push(button(format!("{}/{pages}", page + 1), tok, "noop"));
                    if page + 1 < pages {
                        nav.push(button(next_lbl, tok, "next"));
                    }
                    rows.push(nav);
                }
                let ready = self.ready();
                let go_btn = if ready {
                    button(
                        if en {
                            format!("✅ Confirm Invite ({})", self.selected.len())
                        } else {
                            format!("✅ 确认邀请 ({}人)", self.selected.len())
                        },
                        tok,
                        "go",
                    )
                    .with_style("success")
                } else {
                    button(
                        if en {
                            "Select friends"
                        } else {
                            "请选择好友"
                        },
                        tok,
                        "go",
                    )
                };
                rows.push(vec![
                    go_btn,
                    button(if en { "Cancel" } else { "取消" }, tok, "cancel"),
                ]);

                let selected_names: Vec<&str> = self
                    .selected
                    .iter()
                    .filter_map(|idx| self.members.get(*idx).map(|(_, n)| n.as_str()))
                    .collect();
                let mut lines = vec![if en {
                    format!("<b>➕ Invite Friends · {}</b>", escape_html(room_name))
                } else {
                    format!("<b>➕ 邀请好友进群 · {}</b>", escape_html(room_name))
                }];
                if !selected_names.is_empty() {
                    let preview = selected_names
                        .iter()
                        .take(8)
                        .copied()
                        .collect::<Vec<_>>()
                        .join(list_sep);
                    let more = if selected_names.len() > 8 {
                        if en {
                            format!(" ({} total)", selected_names.len())
                        } else {
                            format!(" 等 {} 人", selected_names.len())
                        }
                    } else {
                        String::new()
                    };
                    lines.push(if en {
                        format!(
                            "Selected <b>{}</b>: {}{more}",
                            selected_names.len(),
                            escape_html(&preview)
                        )
                    } else {
                        format!(
                            "已选 <b>{}</b> 人：{}{more}",
                            selected_names.len(),
                            escape_html(&preview)
                        )
                    });
                } else {
                    lines.push(if en {
                        format!(
                            "<i>Tap at least 1 friend ({} available, Page {}/{pages})</i>",
                            self.members.len(),
                            page + 1
                        )
                    } else {
                        format!(
                            "<i>请点选至少 1 位好友（共 {} 位可选，第 {}/{pages} 页）</i>",
                            self.members.len(),
                            page + 1
                        )
                    });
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
        let en = bridge_core::is_default_language_en();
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
                    .context(if en {
                        "Selection expired"
                    } else {
                        "选项已失效"
                    })?;
                self.all = false;
                if !self.selected.remove(&idx) {
                    if matches!(self.purpose, Purpose::Mention { .. }) {
                        ensure!(
                            self.selected.len() < 20,
                            if en {
                                "You can mention at most 20 members in one message"
                            } else {
                                "单条消息最多 @ 20 位成员"
                            }
                        );
                    } else {
                        ensure!(
                            self.selected.len() < 40,
                            if en {
                                "You can select at most 40 friends at once"
                            } else {
                                "单次最多选择 40 位好友"
                            }
                        );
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
    let en = bridge_core::is_default_language_en();
    ensure!(
        bytes.len() <= 10 * 1024 * 1024,
        if en {
            "QR code image is too large"
        } else {
            "二维码图片过大"
        }
    );
    let reader = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format()?;
    let (w, h) = reader.into_dimensions()?;
    ensure!(
        u64::from(w) * u64::from(h) <= 25_000_000,
        if en {
            "QR code image resolution is too high"
        } else {
            "二维码图片分辨率过高"
        }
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
            ensure!(
                decoded.len() == 1,
                if en {
                    "Please provide only one QR code at a time"
                } else {
                    "请一次只提供一个二维码"
                }
            );
            return Ok(decoded.into_iter().next().unwrap());
        }
    }
    anyhow::bail!(
        "{}",
        if en {
            "Could not recognize QR code. Please send a clearer screenshot or link."
        } else {
            "无法识别二维码，请发送清晰截图或链接"
        }
    )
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
        let en = self.is_en().await;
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
                    if en {
                        "Action expired or binding changed; message not sent."
                    } else {
                        "操作已过期或绑定已改变，消息未发送。"
                    },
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
                    let banner = if en {
                        format!("❌ Action failed: {}", escape_html(&e.to_string()))
                    } else {
                        format!("❌ 操作失败：{}", escape_html(&e.to_string()))
                    };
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


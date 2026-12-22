use crate::model::{ChatRecord, RecordEntry};
use std::collections::{BTreeSet, HashSet};

const COLLAPSE_ROW_THRESHOLD: usize = 12;
const COLLAPSE_CHAR_THRESHOLD: usize = 1500;
const MAX_HR_BLOCKS: usize = 420;

pub fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

pub const SENDER_LINK_URL: &str = "https://wx.invalid";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SenderLinkPreview {
    Disabled,
    Url(String),
}

/// When a message contains the synthetic group-sender link (`https://wx.invalid`),
/// disable preview unless the body contains another real HTTP(S) URL, in which
/// case point Telegram's `link_preview_options` at that real URL instead.
/// Exact parity with `origin/v6:src/util/MessageTemplates.ts:resolveSenderLinkPreview`.
pub fn resolve_sender_link_preview(html: &str) -> Option<SenderLinkPreview> {
    if !html.contains(SENDER_LINK_URL) {
        return None;
    }
    let stripped = strip_sender_links(html);
    if let Some(url) = find_first_http_url(&stripped) {
        Some(SenderLinkPreview::Url(url.replace("&amp;", "&")))
    } else {
        Some(SenderLinkPreview::Disabled)
    }
}

fn strip_sender_links(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0usize;
    while let Some(rel) = html[cursor..].find('<') {
        let lt = cursor + rel;
        out.push_str(&html[cursor..lt]);
        let rest = &html[lt..];
        let Some(gt_rel) = rest.find('>') else {
            out.push_str(rest);
            return out;
        };
        let open_tag = &rest[..=gt_rel];
        let lower_open = open_tag.to_ascii_lowercase();
        let is_sender_link = lower_open.starts_with("<a")
            && (lower_open.contains("\"https://wx.invalid\"")
                || lower_open.contains("'https://wx.invalid'"));
        if is_sender_link {
            let after_open = lt + gt_rel + 1;
            let lower_after = html[after_open..].to_ascii_lowercase();
            if let Some(close_rel) = lower_after.find("</a>") {
                cursor = after_open + close_rel + 4;
                continue;
            }
        }
        out.push_str(open_tag);
        cursor = lt + gt_rel + 1;
    }
    out.push_str(&html[cursor..]);
    out
}

fn find_first_http_url(text: &str) -> Option<&str> {
    let lower = text.to_ascii_lowercase();
    let mut best: Option<usize> = None;
    for scheme in ["https://", "http://"] {
        if let Some(pos) = lower.find(scheme) {
            best = Some(best.map_or(pos, |cur| cur.min(pos)));
        }
    }
    let start = best?;
    let tail = &text[start..];
    let end = tail
        .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))
        .unwrap_or(tail.len());
    (end > "http://".len()).then_some(&tail[..end])
}

pub fn format_quote_html(sender_name: &str, body_html: &str) -> String {
    let clean_body = strip_blockquote_tags(body_html);
    if sender_name.trim().is_empty() {
        format!("<blockquote>{clean_body}</blockquote>")
    } else {
        format!(
            "<blockquote><a href=\"{SENDER_LINK_URL}\">{}</a>\n{clean_body}</blockquote>",
            escape_html(sender_name.trim())
        )
    }
}

pub fn strip_blockquote_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(pos) = rest.find('<') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        if let Some(end) = after.find('>') {
            let tag = &after[1..end];
            let lower = tag.trim().to_ascii_lowercase();
            if lower.starts_with("blockquote") || lower.starts_with("/blockquote") {
                rest = &after[end + 1..];
                continue;
            }
            out.push_str(&after[..=end]);
            rest = &after[end + 1..];
        } else {
            out.push_str(after);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

/// Strips `<tg-time ...>...</tg-time>` wrapper tags while keeping inner fallback text.
pub fn strip_tg_time_tags(html: &str) -> String {
    if !html.contains("<tg-time") {
        return html.to_string();
    }
    let mut out = String::with_capacity(html.len());
    let mut i = 0usize;
    while i < html.len() {
        if html[i..].starts_with("<tg-time")
            && let Some(end) = html[i..].find('>')
        {
            i += end + 1;
            continue;
        }
        if html[i..].starts_with("</tg-time>") {
            i += "</tg-time>".len();
            continue;
        }
        let ch = html[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Computes the visible UTF-16 code unit count of Telegram HTML (ignoring tags and decoding entities).
pub fn visible_utf16_len(html: &str) -> usize {
    let mut used = 0usize;
    let mut rest = html;
    while !rest.is_empty() {
        if rest.starts_with('<')
            && let Some(end) = find_tag_end(rest)
        {
            rest = &rest[end + 1..];
            continue;
        }
        let ch = rest.chars().next().unwrap();
        let (len, visible) = next_text_unit(rest, ch);
        used += visible;
        rest = &rest[len..];
    }
    used
}

fn find_tag_end(rest: &str) -> Option<usize> {
    let mut quote = None;
    rest.char_indices().find_map(|(i, c)| {
        if quote == Some(c) {
            quote = None;
        } else if quote.is_none() {
            if matches!(c, '\'' | '"') {
                quote = Some(c);
            } else if c == '>' {
                return Some(i);
            }
        }
        None
    })
}

fn next_text_unit(rest: &str, ch: char) -> (usize, usize) {
    let (mut len, mut visible) = (ch.len_utf8(), ch.len_utf16());
    if ch == '&'
        && let Some(idx) = rest.bytes().take(16).position(|c| c == b';')
    {
        let entity = &rest[1..idx];
        let decoded = if let Some(hex) = entity
            .strip_prefix("#x")
            .or_else(|| entity.strip_prefix("#X"))
        {
            u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
        } else if let Some(dec) = entity.strip_prefix('#') {
            dec.parse().ok().and_then(char::from_u32)
        } else if matches!(entity, "amp" | "gt" | "lt" | "quot" | "apos") {
            Some(' ')
        } else {
            None
        };
        if let Some(value) = decoded {
            len = idx + 1;
            visible = value.len_utf16();
        }
    }
    (len, visible)
}

fn is_void_html_tag(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Count the displayed UTF-16 units. Close/reopen formatting across message
/// boundaries, never break a scalar, a quoted href, an HTML entity, or an
/// atomic `<tg-emoji>` / `<tg-time>` span, and never emit closing tags for void elements.
pub fn split_telegram_html(html: &str, max_chars: usize) -> Vec<String> {
    let mut result = Vec::new();
    let mut piece = String::new();
    let mut tags: Vec<(&str, &str)> = Vec::new();
    let mut used = 0;
    let mut rest = html;
    while !rest.is_empty() {
        if rest.starts_with('<')
            && let Some(end) = find_tag_end(rest)
        {
            let tag = &rest[..=end];
            let label = rest[1..end].trim();
            let name = label
                .trim_start_matches('/')
                .split_ascii_whitespace()
                .next()
                .unwrap_or_default()
                .trim_end_matches('/');
            let lower_name = name.to_ascii_lowercase();

            // Treat `<tg-emoji ...>...</tg-emoji>` and `<tg-time ...>...</tg-time>` as indivisible atomic spans.
            if !label.starts_with('/')
                && !label.ends_with('/')
                && matches!(lower_name.as_str(), "tg-emoji" | "tg-time")
            {
                let close_pat = format!("</{lower_name}>");
                let tail_after_open = &rest[end + 1..];
                if let Some(close_rel) = tail_after_open.to_ascii_lowercase().find(&close_pat) {
                    let span_end = end + 1 + close_rel + close_pat.len();
                    let span = &rest[..span_end];
                    let inner = &tail_after_open[..close_rel];
                    let visible = visible_utf16_len(inner).max(1);
                    if used > 0 && used + visible > max_chars {
                        for (tname, _) in tags.iter().rev() {
                            piece.push_str("</");
                            piece.push_str(tname);
                            piece.push('>');
                        }
                        result.push(std::mem::take(&mut piece));
                        for (_, open_tag) in &tags {
                            piece.push_str(open_tag);
                        }
                        used = 0;
                    }
                    piece.push_str(span);
                    used += visible;
                    rest = &rest[span_end..];
                    continue;
                }
            }

            if label.starts_with('/') {
                if tags
                    .last()
                    .is_some_and(|(open, _)| open.eq_ignore_ascii_case(name))
                {
                    tags.pop();
                }
            } else if !label.ends_with('/') && !name.is_empty() && !is_void_html_tag(name) {
                tags.push((name, tag));
            }
            piece.push_str(tag);
            rest = &rest[end + 1..];
            continue;
        }
        let ch = rest.chars().next().unwrap();
        let (len, visible) = next_text_unit(rest, ch);
        if used > 0 && used + visible > max_chars {
            for (name, _) in tags.iter().rev() {
                piece.push_str("</");
                piece.push_str(name);
                piece.push('>');
            }
            result.push(std::mem::take(&mut piece));
            for (_, tag) in &tags {
                piece.push_str(tag);
            }
            used = 0;
        }
        piece.push_str(&rest[..len]);
        used += visible;
        rest = &rest[len..];
    }
    if used > 0 {
        result.push(piece);
    }
    result
}

#[test]
fn split_utf16_and_nested_markup() {
    let text = "<a href=\"https://a.example/?q=1&amp;r=2\"><b>甲&amp;👋乙</b></a>";
    let parts = split_telegram_html(text, 3);
    assert_eq!(
        parts,
        vec![text.replace("👋乙", ""), text.replace("甲&amp;", "")]
    );
    assert_eq!(split_telegram_html("123\n456", 4), vec!["123\n", "456"]);
    assert_eq!(
        split_telegram_html("&#x1f600;&#10;a", 2),
        vec!["&#x1f600;", "&#10;a"]
    );
    assert!(split_telegram_html("", 10).is_empty());
}

#[derive(Debug, Clone)]
pub struct RenderedRecord {
    pub rich_html: String,
    pub compat_html: String,
}

struct RecordHeader {
    title: String,
    date: String,
    multi_days: bool,
}

fn build_record_header(record: &ChatRecord, standard: bool) -> RecordHeader {
    use chrono::{Datelike, NaiveDate, Utc};

    let en = crate::is_default_language_en();
    let raw_title = record.title.as_deref().unwrap_or("").trim();
    let escaped_raw = escape_html(raw_title);
    // Exact parity with `origin/v6:src/util/handleMsg.ts:105-108`
    let title = if !raw_title.is_empty() {
        escaped_raw
    } else {
        crate::i18n_text(en, "聊天记录", "Chat History").to_string()
    };
    let days: Vec<String> = record
        .entries
        .iter()
        .filter(|e| !e.day.is_empty())
        .map(|e| e.day.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let multi_days = days.len() > 1;
    let title_date = if multi_days {
        if en {
            format!("{} – {}", days[0], days[days.len() - 1])
        } else {
            format!("{} ～ {}", days[0], days[days.len() - 1])
        }
    } else if let Some(day) = days.first() {
        let day_unix = record
            .entries
            .iter()
            .find(|e| e.day == *day && e.unix_ts.is_some_and(|t| t > 0))
            .and_then(|e| e.unix_ts);
        // Keep native Telegram dates and the year on older records. WeChat also
        // supplies local wall-clock dates without an epoch or time zone.
        if standard
            && !en
            && day_unix.is_none()
            && let Ok(date) = NaiveDate::parse_from_str(day, "%Y/%m/%d")
            && date.year()
                == Utc::now()
                    .with_timezone(&crate::configured_tz_offset())
                    .year()
        {
            date.format("%-m月%-d日").to_string()
        } else {
            format_record_time_html(day_unix, day, "d")
        }
    } else {
        String::new()
    };

    RecordHeader {
        title,
        date: title_date,
        multi_days,
    }
}

/// Only the outer message knows who forwarded it. Nested records have no forwarder.
fn record_meta(date: &str, count: usize, forwarder: Option<&str>, en: bool) -> String {
    let mut parts = Vec::with_capacity(3);
    if !date.is_empty() {
        parts.push(date.to_string());
    }
    parts.push(if en {
        if count == 1 {
            "1 message".into()
        } else {
            format!("{count} messages")
        }
    } else {
        format!("{count} 条消息")
    });
    if let Some(name) = forwarder.map(str::trim).filter(|s| !s.is_empty()) {
        // The sender template already escaped the name and may include a link.
        parts.push(if en {
            format!("Forwarded by {name}")
        } else {
            format!("{name} 转发")
        });
    }
    parts.join(" · ")
}

/// Preserve the original metadata layout for custom MESSAGE_DISPLAY templates.
fn custom_record_meta(record: &ChatRecord, date: &str, hide_participants: bool) -> String {
    let en = crate::is_default_language_en();
    let mut seen = HashSet::new();
    let mut speaker_names: Vec<String> = Vec::new();
    for entry in &record.entries {
        if !hide_participants
            && !entry.sender_key.is_empty()
            && seen.insert(&entry.sender_key)
            && !entry.sender_name.is_empty()
        {
            speaker_names.push(escape_html(&entry.sender_name));
        }
    }

    let participants = if speaker_names.len() > 1 {
        let sep = if en { ", " } else { "、" };
        if speaker_names.len() <= 4 {
            speaker_names.join(sep)
        } else if en {
            format!(
                "{} and {} others",
                speaker_names[..3].join(", "),
                speaker_names.len() - 3
            )
        } else {
            format!(
                "{} 等 {} 人",
                speaker_names[..3].join("、"),
                speaker_names.len()
            )
        }
    } else {
        String::new()
    };

    let mut meta_parts = Vec::new();
    if !date.is_empty() {
        meta_parts.push(date.to_string());
    }
    meta_parts.push(if en {
        if record.entries.len() == 1 {
            "1 message".to_string()
        } else {
            format!("{} messages", record.entries.len())
        }
    } else {
        format!("共 {} 条", record.entries.len())
    });
    if !participants.is_empty() {
        meta_parts.push(participants);
    }

    meta_parts.join(" · ")
}

fn continues_record_turn(entry: &RecordEntry, previous: Option<&RecordEntry>) -> bool {
    previous.is_some_and(|prev| {
        !entry.sender_key.is_empty()
            && entry.sender_key == prev.sender_key
            && entry.sender_name == prev.sender_name
            && entry.day == prev.day
    })
}

fn record_time(entry: &RecordEntry) -> String {
    if entry.time.is_empty() {
        String::new()
    } else {
        format_record_time_html(entry.unix_ts, &entry.time, "t")
    }
}

fn timed_record_line(time: &str, body: &str) -> String {
    if time.is_empty() {
        body.to_string()
    } else {
        format!("{time}  {body}")
    }
}

fn format_record_time_html(unix_ts: Option<i64>, text: &str, format: &str) -> String {
    let escaped = escape_html(text);
    if let Some(ts) = unix_ts.filter(|&t| t > 0) {
        format!("<tg-time unix=\"{ts}\" format=\"{format}\">{escaped}</tg-time>")
    } else if format == "t" {
        format!("<code>{escaped}</code>")
    } else {
        escaped
    }
}

/// Attempts to render a forwarded WeChat chat record into Bot API 10.1+ Rich HTML.
/// Returns `None` when the record exceeds 150 rows or 30,000 HTML characters so the caller
/// cleanly falls back to un-truncated Compatibility HTML split across 4096-char messages
/// (matching `v6:src/util/TelegramRecordMessage.ts:138-145`).
pub fn try_render_record_rich_html(
    record: &ChatRecord,
    embedded_image_ids: &HashSet<String>,
    forwarder_prefix: Option<&str>,
) -> Option<String> {
    try_render_record_rich_html_with_display(record, embedded_image_ids, forwarder_prefix, None)
}

pub fn try_render_record_rich_html_with_display(
    record: &ChatRecord,
    embedded_image_ids: &HashSet<String>,
    forwarder_prefix: Option<&str>,
    message_display: Option<&str>,
) -> Option<String> {
    const MAX_RICH_ROWS: usize = 150;
    const MAX_RICH_CHARS: usize = 30_000;
    if record.entries.len() > MAX_RICH_ROWS {
        return None;
    }
    let html = render_record_rich_html_inner(
        record,
        embedded_image_ids,
        forwarder_prefix,
        message_display,
        false,
    );
    (html.len() <= MAX_RICH_CHARS).then_some(html)
}

/// Render consecutive messages from each speaker as one paragraph, keeping photos inline.
pub fn render_record_rich_html(
    record: &ChatRecord,
    embedded_image_ids: &HashSet<String>,
    forwarder_prefix: Option<&str>,
) -> String {
    render_record_rich_html_inner(record, embedded_image_ids, forwarder_prefix, None, true)
}

pub fn render_record_rich_html_with_display(
    record: &ChatRecord,
    embedded_image_ids: &HashSet<String>,
    forwarder_prefix: Option<&str>,
    message_display: Option<&str>,
) -> String {
    render_record_rich_html_inner(
        record,
        embedded_image_ids,
        forwarder_prefix,
        message_display,
        true,
    )
}

fn render_record_rich_html_inner(
    record: &ChatRecord,
    embedded_image_ids: &HashSet<String>,
    forwarder_prefix: Option<&str>,
    message_display: Option<&str>,
    allow_truncate: bool,
) -> String {
    let display_tpl = message_display
        .map(str::trim)
        .filter(|t| !t.is_empty() && t.contains("#[body]"));
    let body_only = display_tpl == Some("#[body]");
    let standard = display_tpl.is_none() || display_tpl == Some("#[identity]#[br]#[body]");
    let header = build_record_header(record, standard);
    let en = crate::is_default_language_en();
    let mut blocks: Vec<String> = Vec::new();
    let meta = if standard {
        record_meta(&header.date, record.entries.len(), forwarder_prefix, en)
    } else {
        if let Some(prefix) = forwarder_prefix.map(str::trim).filter(|s| !s.is_empty()) {
            blocks.push(format!("<p>{prefix}</p>"));
        }
        custom_record_meta(record, &header.date, body_only)
    };
    blocks.push(format!("<h4>{}</h4>", header.title));
    blocks.push(format!("<footer>{meta}</footer>"));
    blocks.push("<hr/>".to_string());

    let mut body_blocks: Vec<String> = Vec::new();
    let mut current_day = String::new();
    let mut previous: Option<&RecordEntry> = None;

    let mut pending_lines: Vec<String> = Vec::new();
    let mut pending_photos: Vec<String> = Vec::new();

    let flush_lines = |lines: &mut Vec<String>, out: &mut Vec<String>| {
        if !lines.is_empty() {
            out.push(format!("<p>{}</p>", lines.join("<br>")));
            lines.clear();
        }
    };
    let flush_photos = |photos: &mut Vec<String>, out: &mut Vec<String>| {
        if photos.len() == 1 {
            out.push(format!("<img src=\"tg://photo?id=img_{}\"/>", photos[0]));
        } else if photos.len() > 1 {
            let imgs: String = photos
                .iter()
                .map(|id| format!("<img src=\"tg://photo?id=img_{id}\"/>"))
                .collect();
            out.push(format!("<tg-collage>{imgs}</tg-collage>"));
        }
        photos.clear();
    };
    let push_divider = |out: &mut Vec<String>| {
        if !out.is_empty()
            && out.len() < MAX_HR_BLOCKS
            && out.last().map(String::as_str) != Some("<hr/>")
        {
            out.push("<hr/>".to_string());
        }
    };

    const MAX_RICH_ROWS: usize = 150;
    const MAX_RICH_CHARS: usize = 30_000;
    let mut rendered_chars = 0usize;
    let mut truncated_rest = 0usize;

    for (idx, entry) in record.entries.iter().enumerate() {
        if allow_truncate && (idx >= MAX_RICH_ROWS || rendered_chars >= MAX_RICH_CHARS) {
            truncated_rest = record.entries.len().saturating_sub(idx);
            break;
        }
        rendered_chars += entry.body_html.len() + entry.sender_name.len() + 32;
        let turn_break = if body_only {
            entry.day.is_empty() || previous.is_none_or(|prev| entry.day != prev.day)
        } else {
            !standard || !continues_record_turn(entry, previous)
        };
        let time_changed = !entry.time.is_empty()
            && (turn_break || previous.is_none_or(|prev| entry.time != prev.time));

        if header.multi_days && !entry.day.is_empty() && entry.day != current_day {
            flush_lines(&mut pending_lines, &mut body_blocks);
            flush_photos(&mut pending_photos, &mut body_blocks);
            push_divider(&mut body_blocks);
            current_day = entry.day.clone();
            body_blocks.push(format!(
                "<footer>{}</footer>",
                format_record_time_html(entry.unix_ts, &entry.day, "d")
            ));
        } else if turn_break {
            flush_lines(&mut pending_lines, &mut body_blocks);
            flush_photos(&mut pending_photos, &mut body_blocks);
            if !standard {
                push_divider(&mut body_blocks);
            }
        } else if time_changed {
            if !standard {
                flush_lines(&mut pending_lines, &mut body_blocks);
            }
            flush_photos(&mut pending_photos, &mut body_blocks);
        }

        let embedded_img = entry
            .image_id
            .as_ref()
            .filter(|id| embedded_image_ids.contains(*id));
        let body_clean = strip_blockquote_tags(&entry.body_html).replace('\n', "<br>");

        if standard {
            let time = record_time(entry);
            let name = (turn_break && !entry.sender_name.is_empty())
                .then(|| format!("<b>{}</b>", escape_html(&entry.sender_name)));
            if let Some(img_id) = embedded_img
                && entry.is_image_only
            {
                // A photo has no text line of its own. Keep its time next to the name
                // or share the preceding line's timestamp for same-minute photos.
                if let Some(name) = name {
                    pending_lines.push(if time.is_empty() {
                        name
                    } else {
                        format!("{name}  {time}")
                    });
                } else if time_changed {
                    pending_lines.push(time);
                }
                flush_lines(&mut pending_lines, &mut body_blocks);
                pending_photos.push(img_id.clone());
            } else {
                flush_photos(&mut pending_photos, &mut body_blocks);
                if let Some(name) = name {
                    pending_lines.push(name);
                }
                pending_lines.push(timed_record_line(&time, &body_clean));
                if let Some(img_id) = embedded_img {
                    flush_lines(&mut pending_lines, &mut body_blocks);
                    pending_photos.push(img_id.clone());
                }
            }
        } else if body_only {
            if time_changed && !entry.time.is_empty() {
                pending_lines.push(format_record_time_html(entry.unix_ts, &entry.time, "t"));
            }
            if let Some(img_id) = embedded_img
                && entry.is_image_only
            {
                flush_lines(&mut pending_lines, &mut body_blocks);
                pending_photos.push(img_id.clone());
            } else {
                flush_photos(&mut pending_photos, &mut body_blocks);
                pending_lines.push(body_clean);
                if let Some(img_id) = embedded_img {
                    flush_lines(&mut pending_lines, &mut body_blocks);
                    pending_photos.push(img_id.clone());
                }
            }
        } else {
            let tpl = display_tpl.unwrap_or("#[identity]#[br]#[body]");
            let identity = if !entry.sender_name.is_empty() {
                format!("<b>{}</b>", escape_html(&entry.sender_name))
            } else {
                String::new()
            };
            let formatted = tpl
                .replace("#[identity]", &identity)
                .replace("#[br]", "<br>")
                .replace("#[body]", &body_clean);
            let with_time = if !entry.time.is_empty() {
                format!(
                    "{formatted}  {}",
                    format_record_time_html(entry.unix_ts, &entry.time, "t")
                )
            } else {
                formatted
            };
            if let Some(img_id) = embedded_img
                && entry.is_image_only
            {
                if !identity.is_empty() || !entry.time.is_empty() {
                    let header_line = if !identity.is_empty() && !entry.time.is_empty() {
                        format!(
                            "{identity}  {}",
                            format_record_time_html(entry.unix_ts, &entry.time, "t")
                        )
                    } else if !identity.is_empty() {
                        identity
                    } else {
                        format_record_time_html(entry.unix_ts, &entry.time, "t")
                    };
                    pending_lines.push(header_line);
                }
                flush_lines(&mut pending_lines, &mut body_blocks);
                pending_photos.push(img_id.clone());
            } else {
                flush_photos(&mut pending_photos, &mut body_blocks);
                pending_lines.push(with_time);
                if let Some(img_id) = embedded_img {
                    flush_lines(&mut pending_lines, &mut body_blocks);
                    pending_photos.push(img_id.clone());
                }
            }
        }

        previous = Some(entry);
    }

    flush_lines(&mut pending_lines, &mut body_blocks);
    flush_photos(&mut pending_photos, &mut body_blocks);
    if truncated_rest > 0 {
        body_blocks.push(if en {
            if truncated_rest == 1 {
                "<footer>… 1 more message omitted</footer>".to_string()
            } else {
                format!("<footer>… {truncated_rest} more messages omitted</footer>")
            }
        } else {
            format!("<footer>… 其余 {truncated_rest} 条已省略</footer>")
        });
    }

    let total_chars: usize = record.entries.iter().map(|e| e.body_html.len()).sum();
    if record.entries.len() > COLLAPSE_ROW_THRESHOLD || total_chars > COLLAPSE_CHAR_THRESHOLD {
        let summary = if en {
            format!("Show all {} messages", record.entries.len())
        } else {
            format!("展开全部 {} 条消息", record.entries.len())
        };
        blocks.push(format!(
            "<details><summary>{summary}</summary>\n{}\n</details>",
            body_blocks.join("\n")
        ));
    } else {
        blocks.extend(body_blocks);
    }

    blocks.join("\n")
}

/// Compatibility fallback renderer using standard Telegram HTML `<blockquote expandable>`.
/// Renders ALL entries without truncation so long transcripts split cleanly across 4096-char
/// messages instead of dropping messages (matching `v6:src/util/TelegramRecordMessage.ts`).
pub fn render_record_compat_html(record: &ChatRecord) -> String {
    render_record_compat_html_with_display(record, None)
}

/// Default layout with the already formatted sender inside the metadata line.
pub fn render_record_compat_html_with_forwarder(record: &ChatRecord, forwarder: &str) -> String {
    render_record_compat_html_inner(record, None, Some(forwarder))
}

/// Compatibility fallback renderer that optionally honors a custom `MESSAGE_DISPLAY` template
/// (matching `v6:TelegramRecordMessage.ts`).
pub fn render_record_compat_html_with_display(
    record: &ChatRecord,
    message_display: Option<&str>,
) -> String {
    render_record_compat_html_inner(record, message_display, None)
}

fn render_record_compat_html_inner(
    record: &ChatRecord,
    message_display: Option<&str>,
    forwarder: Option<&str>,
) -> String {
    let display_tpl = message_display
        .map(str::trim)
        .filter(|t| !t.is_empty() && t.contains("#[body]"));
    let body_only = display_tpl == Some("#[body]");
    let standard = display_tpl.is_none() || display_tpl == Some("#[identity]#[br]#[body]");
    let header = build_record_header(record, standard);
    let meta = if standard {
        record_meta(
            &header.date,
            record.entries.len(),
            forwarder,
            crate::is_default_language_en(),
        )
    } else {
        custom_record_meta(record, &header.date, body_only)
    };
    let mut lines = vec![format!("<b>{}</b>", header.title), format!("<i>{meta}</i>")];
    if !record.entries.is_empty() {
        lines.push(String::new());
    }

    let mut last_shown_day = String::new();
    let mut previous: Option<&RecordEntry> = None;
    let mut just_inserted_day = false;

    for (idx, entry) in record.entries.iter().enumerate() {
        if header.multi_days && !entry.day.is_empty() && entry.day != last_shown_day {
            if idx > 0 {
                lines.push(String::new());
            }
            lines.push(format!(
                "<i>── {} ──</i>",
                format_record_time_html(entry.unix_ts, &entry.day, "d")
            ));
            last_shown_day = entry.day.clone();
            just_inserted_day = true;
        }

        let time_pill = record_time(entry);
        if standard {
            if !continues_record_turn(entry, previous) {
                if idx > 0 && !just_inserted_day {
                    lines.push(String::new());
                }
                if !entry.sender_name.is_empty() {
                    lines.push(format!("<b>{}</b>", escape_html(&entry.sender_name)));
                }
            }
            lines.push(timed_record_line(&time_pill, &entry.body_html));
        } else if body_only {
            let show_t = !time_pill.is_empty()
                && (entry.day.is_empty()
                    || previous
                        .is_none_or(|prev| entry.day != prev.day || entry.time != prev.time));
            if show_t {
                lines.push(time_pill);
            }
            lines.push(entry.body_html.clone());
        } else {
            if idx > 0 && !just_inserted_day {
                lines.push(String::new());
            }
            let tpl = display_tpl.unwrap_or("#[identity]#[br]#[body]");
            let identity = if !entry.sender_name.is_empty() {
                format!("<b>{}</b>", escape_html(&entry.sender_name))
            } else {
                String::new()
            };
            let formatted = tpl
                .replace("#[identity]", &identity)
                .replace("#[br]", "\n")
                .replace("#[body]", &entry.body_html);
            if !time_pill.is_empty() {
                lines.push(format!("{formatted}  {time_pill}"));
            } else {
                lines.push(formatted);
            }
        }

        just_inserted_day = false;
        previous = Some(entry);
    }

    let inner = strip_blockquote_tags(&lines.join("\n"));
    format!("<blockquote expandable>{inner}</blockquote>")
}

/// One key-value row in a Bot API 10.1+ Rich Table card (`origin/v6:src/util/TelegramRichBlocks.ts`).
#[derive(Debug, Clone)]
pub struct RichTableRow {
    pub label: String,
    pub value: String,
    pub raw_value_html: bool,
}

impl RichTableRow {
    pub fn plain(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            raw_value_html: false,
        }
    }

    pub fn raw(label: impl Into<String>, value_html: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value_html.into(),
            raw_value_html: true,
        }
    }
}

/// Builds a Bot API 10.1+ Rich HTML table card matching `origin/v6:buildRichTableCardHtml`.
pub fn build_rich_table_card_html(
    rows: &[RichTableRow],
    title: Option<&str>,
    subtitle: Option<&str>,
    footer: Option<&str>,
    photo_id: Option<&str>,
) -> String {
    let mut blocks = Vec::new();
    if let Some(pid) = photo_id
        && !pid.is_empty()
    {
        blocks.push(format!("<img src=\"tg://photo?id={}\"/>", escape_html(pid)));
    }
    if let Some(t) = title
        && !t.is_empty()
    {
        blocks.push(format!("<h4><b>{}</b></h4>", escape_html(t)));
    }
    if let Some(sub) = subtitle
        && !sub.is_empty()
    {
        blocks.push(format!("<footer>{}</footer>", escape_html(sub)));
    }
    let valid: Vec<&RichTableRow> = rows
        .iter()
        .filter(|r| !r.label.is_empty() && !r.value.is_empty())
        .collect();
    if !valid.is_empty() {
        let striped = if valid.len() >= 3 { " striped" } else { "" };
        let trs: String = valid
            .iter()
            .map(|r| {
                let val = if r.raw_value_html {
                    r.value.clone()
                } else {
                    escape_html(&r.value)
                };
                format!("<tr><th>{}</th><td>{val}</td></tr>", escape_html(&r.label))
            })
            .collect();
        blocks.push(format!("<table bordered{striped} compact>{trs}</table>"));
    }
    if let Some(f) = footer
        && !f.is_empty()
    {
        blocks.push(format!("<footer>{}</footer>", escape_html(f)));
    }
    blocks.join("\n")
}

/// Builds a lightweight Bot API 10.1+ Rich HTML status toggle card (`/message`, `/forward`)
/// matching `origin/v6:buildRichStatusCardHtml`.
pub fn build_rich_status_card_html(
    title: &str,
    subtitle: Option<&str>,
    status_label: &str,
    status_value: &str,
    note: Option<&str>,
) -> String {
    let mut blocks = vec![format!("<h4><b>{}</b></h4>", escape_html(title))];
    if let Some(sub) = subtitle
        && !sub.is_empty()
    {
        blocks.push(format!("<footer>{}</footer>", escape_html(sub)));
    }
    blocks.push("<hr/>".to_string());
    let sep = crate::i18n_text(crate::is_default_language_en(), "：", ": ");
    blocks.push(format!(
        "<p>{}{sep}<b>{}</b></p>",
        escape_html(status_label),
        escape_html(status_value)
    ));
    if let Some(n) = note
        && !n.is_empty()
    {
        blocks.push(format!("<footer>{}</footer>", escape_html(n)));
    }
    blocks.join("\n")
}

fn is_rich_heading_chunk(chunk: &str) -> bool {
    let Some(rest) = chunk.strip_prefix("<b>") else {
        return false;
    };
    let Some((inner, tail)) = rest.split_once("</b>") else {
        return false;
    };
    if inner.is_empty() {
        return false;
    }
    let tail = tail.trim();
    if tail.is_empty() {
        return true;
    }
    let Some(after_dot) = tail.strip_prefix('·').map(str::trim) else {
        return false;
    };
    (after_dot.starts_with("<i>") && after_dot.ends_with("</i>") && after_dot.len() > 7)
        || (after_dot.starts_with("<code>")
            && after_dot.ends_with("</code>")
            && after_dot.len() > 13)
}

/// Converts standard Telegram HTML paragraphs (`<b>`, `<i>`, `<code>`, `<blockquote>`) into
/// Bot API 10.1+ Rich HTML (`<h4>`, `<p>`, `<footer>`, `<blockquote>`), matching `origin/v6:htmlToRichHtml`.
pub fn html_to_rich_html(html: &str) -> String {
    let normalized = html.replace("\r\n", "\n").replace('\r', "\n");
    let parts: Vec<&str> = normalized
        .trim()
        .split("\n\n")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let mut blocks = Vec::with_capacity(parts.len());
    for (idx, chunk) in parts.iter().enumerate() {
        let lower = chunk.to_ascii_lowercase();
        if lower.starts_with("<blockquote") && lower.ends_with("</blockquote>") {
            blocks.push(chunk.replace('\n', "<br>"));
        } else if idx == 0 && !chunk.contains('\n') && is_rich_heading_chunk(chunk) {
            blocks.push(format!("<h4>{chunk}</h4>"));
        } else if idx + 1 == parts.len()
            && parts.len() > 1
            && !chunk.contains('\n')
            && chunk.starts_with("<i>")
            && chunk.ends_with("</i>")
        {
            blocks.push(format!("<footer>{}</footer>", &chunk[3..chunk.len() - 4]));
        } else {
            blocks.push(format!("<p>{}</p>", chunk.replace('\n', "<br>")));
        }
    }
    blocks.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(index: usize, sender: &str, day: &str, time: &str, body: &str) -> RecordEntry {
        RecordEntry {
            index,
            sender_key: sender.to_string(),
            sender_name: sender.to_string(),
            day: day.to_string(),
            time: time.to_string(),
            unix_ts: None,
            body_html: escape_html(body),
            image_id: None,
            is_image_only: false,
        }
    }

    #[test]
    fn forwarded_record_groups_speakers_around_the_inline_photo() {
        let this_year = chrono::Utc::now()
            .with_timezone(&crate::configured_tz_offset())
            .format("%Y")
            .to_string();
        let record = crate::parse_chat_record_top_level(
            &r#"<recordinfo><title>聊天记录</title><datalist>
                <dataitem datatype="4"><sourcename>A</sourcename><sourcetime>2026-12-22 14:03</sourcetime></dataitem>
                <dataitem datatype="2"><sourcename>A</sourcename><sourcetime>2026-12-22 14:03</sourcetime></dataitem>
                <dataitem datatype="1"><sourcename>B</sourcename><sourcetime>2026-12-22 14:08</sourcetime><datadesc>联网了吗？</datadesc></dataitem>
                <dataitem datatype="1"><sourcename>A</sourcename><sourcetime>2026-12-22 14:09</sourcetime><datadesc>有信号</datadesc></dataitem>
                <dataitem datatype="1"><sourcename>A</sourcename><sourcetime>2026-12-22 14:10</sourcetime><datadesc>我再看看</datadesc></dataitem>
            </datalist></recordinfo>"#.replace("2026", &this_year),
        );
        let sender = r#"<a href="https://wx.invalid">C &amp; D</a>"#;
        let html = try_render_record_rich_html_with_display(
            &record,
            &HashSet::from(["2".to_string()]),
            Some(sender),
            Some("#[identity]#[br]#[body]"),
        )
        .unwrap();
        assert_eq!(
            html,
            [
                "<h4>聊天记录</h4>",
                r#"<footer>12月22日 · 5 条消息 · <a href="https://wx.invalid">C &amp; D</a> 转发</footer>"#,
                "<hr/>",
                "<p><b>A</b><br><code>14:03</code>  [视频]</p>",
                r#"<img src="tg://photo?id=img_2"/>"#,
                "<p><b>B</b><br><code>14:08</code>  联网了吗？</p>",
                "<p><b>A</b><br><code>14:09</code>  有信号<br><code>14:10</code>  我再看看</p>",
            ]
            .join("\n")
        );
        let without_media = render_record_rich_html(&record, &HashSet::new(), None);
        assert!(without_media.contains("<code>14:03</code>  [图片]"));
        assert!(
            without_media
                .starts_with("<h4>聊天记录</h4>\n<footer>12月22日 · 5 条消息</footer>\n<hr/>")
        );
        let compat = render_record_compat_html_with_forwarder(&record, sender);
        assert!(compat.starts_with(&format!(
            "<blockquote expandable><b>聊天记录</b>\n<i>12月22日 · 5 条消息 · {sender} 转发</i>\n\n<b>A</b>"
        )));
        assert_eq!(compat.matches(sender).count(), 1);
    }

    #[test]
    fn photo_first_keeps_its_sender_and_following_text_in_order() {
        let mut photo = sample_entry(1, "甲", "2026/12/22", "09:01", "[图片]");
        photo.image_id = Some("1".into());
        photo.is_image_only = true;
        let record = ChatRecord {
            title: None,
            entries: vec![
                photo,
                sample_entry(2, "甲", "2026/12/22", "09:01", "看这里"),
                sample_entry(3, "甲", "2026/12/22", "09:02", "右上角"),
                sample_entry(4, "乙", "2026/12/22", "", "看到了"),
            ],
            attachments: vec![],
            nested_records: vec![],
        };
        let html = render_record_rich_html(&record, &HashSet::from(["1".into()]), None);
        assert!(html.ends_with(concat!(
            "<p><b>甲</b>  <code>09:01</code></p>\n",
            "<img src=\"tg://photo?id=img_1\"/>\n",
            "<p><code>09:01</code>  看这里<br><code>09:02</code>  右上角</p>\n",
            "<p><b>乙</b><br>看到了</p>"
        )));
        assert_eq!(html.matches("<b>甲</b>").count(), 1);
        assert!(!html.contains("[图片]"));
    }

    #[test]
    fn rich_record_keeps_custom_title_date_breaks_and_photo_collage() {
        let mut img1 = sample_entry(3, "张三", "2026/12/01", "09:10", "[图片]");
        img1.image_id = Some("3".into());
        img1.is_image_only = true;
        let mut img2 = sample_entry(4, "张三", "2026/12/01", "09:10", "[图片]");
        img2.image_id = Some("4".into());
        img2.is_image_only = true;

        let record = ChatRecord {
            title: Some("群聊的聊天记录".into()),
            entries: vec![
                sample_entry(1, "张三", "2026/12/01", "09:10", "早安"),
                sample_entry(2, "张三", "2026/12/01", "09:10", "开会吗"),
                img1,
                img2,
                sample_entry(5, "李四", "2026/12/02", "09:11", "开的"),
                sample_entry(6, "李四", "2026/12/02", "09:12", "10点见"),
            ],
            attachments: vec![],
            nested_records: vec![],
        };

        let embedded: HashSet<String> = ["3".into(), "4".into()].into_iter().collect();
        let html = render_record_rich_html(&record, &embedded, None);
        assert!(html.starts_with(
            "<h4>群聊的聊天记录</h4>\n<footer>2026/12/01 ～ 2026/12/02 · 6 条消息</footer>\n<hr/>"
        ));
        assert!(html.contains(
            "<p><b>张三</b><br><code>09:10</code>  早安<br><code>09:10</code>  开会吗</p>"
        ));
        assert!(html.contains("<tg-collage><img src=\"tg://photo?id=img_3\"/><img src=\"tg://photo?id=img_4\"/></tg-collage>"));
        assert!(html.contains("<hr/>\n<footer>2026/12/02</footer>\n<p><b>李四</b><br><code>09:11</code>  开的<br><code>09:12</code>  10点见</p>"));
        assert!(!html.contains("<tg-button"));
    }

    #[test]
    fn long_record_collapses_into_details() {
        let entries = (1..=14)
            .map(|i| sample_entry(i, "甲", "2020/12/03", "09:10", &format!("消息 {i}")))
            .collect();
        let record = ChatRecord {
            title: None,
            entries,
            attachments: vec![],
            nested_records: vec![],
        };
        let html = render_record_rich_html(&record, &HashSet::new(), None);
        assert!(
            html.starts_with("<h4>聊天记录</h4>\n<footer>2020/12/03 · 14 条消息</footer>\n<hr/>")
        );
        assert!(html.contains("<details><summary>展开全部 14 条消息</summary>"));
        assert!(!html.contains("🔵"));
    }

    #[test]
    fn compat_html_groups_turns_and_escapes_blockquotes() {
        let record = ChatRecord {
            title: Some("测试群".into()),
            entries: vec![
                sample_entry(1, "A", "2026/12/03", "09:10", "第一句"),
                sample_entry(2, "A", "2026/12/03", "09:10", "第二句"),
                sample_entry(3, "B", "2026/12/03", "09:11", "收到"),
            ],
            attachments: vec![],
            nested_records: vec![],
        };
        let compat = render_record_compat_html(&record);
        assert!(compat.starts_with("<blockquote expandable><b>测试群</b>"));
        assert!(compat.contains(
            "<b>A</b>\n<code>09:10</code>  第一句\n<code>09:10</code>  第二句\n\n<b>B</b>\n<code>09:11</code>  收到"
        ));
    }

    #[test]
    fn speaker_boundaries_preserve_identity_dates_and_native_timestamps() {
        let mut second = sample_entry(2, "A&B", "2026/12/22", "11:10", "第二人");
        second.sender_key = "other".into();
        second.unix_ts = Some(1_798_000_000);
        let mut next_day = sample_entry(3, "A&B", "2026/12/23", "", "次日");
        next_day.sender_key = second.sender_key.clone();
        let record = ChatRecord {
            title: Some("项目 <一>".into()),
            entries: vec![
                sample_entry(1, "A&B", "2026/12/22", "11:10", "<第一人>"),
                second,
                next_day,
            ],
            attachments: vec![],
            nested_records: vec![],
        };
        let rich = render_record_rich_html(&record, &HashSet::new(), Some("C"));
        assert!(rich.starts_with("<h4>项目 &lt;一&gt;</h4>\n<footer>2026/12/22 ～ 2026/12/23 · 3 条消息 · C 转发</footer>\n<hr/>"));
        for html in [rich, render_record_compat_html(&record)] {
            assert_eq!(html.matches("<b>A&amp;B</b>").count(), 3);
            assert!(
                html.contains(r#"<tg-time unix="1798000000" format="t">11:10</tg-time>  第二人"#)
            );
            assert!(html.contains("&lt;第一人&gt;"));
            assert!(!html.contains("<code></code>"));
        }
    }

    #[test]
    fn forwarded_header_handles_missing_dates_and_english_counts() {
        assert_eq!(record_meta("", 9, Some("  "), false), "9 条消息");
        assert_eq!(
            record_meta("Dec 22", 1, Some("A"), true),
            "Dec 22 · 1 message · Forwarded by A"
        );
        assert_eq!(record_meta("", 2, None, true), "2 messages");
        let mut record = ChatRecord {
            title: None,
            entries: vec![],
            attachments: vec![],
            nested_records: vec![],
        };
        assert_eq!(
            render_record_compat_html_with_forwarder(&record, "甲"),
            "<blockquote expandable><b>聊天记录</b>\n<i>0 条消息 · 甲 转发</i></blockquote>"
        );
        let mut entry = sample_entry(1, "甲", "2026/12/22", "11:10", "好");
        entry.unix_ts = Some(1_798_000_000);
        record.entries.push(entry);
        let rich = render_record_rich_html(&record, &HashSet::new(), Some("乙"));
        assert!(rich.contains(r#"<footer><tg-time unix="1798000000" format="d">2026/12/22</tg-time> · 1 条消息 · 乙 转发</footer>"#));
    }

    #[test]
    fn compat_split_keeps_a_single_forwarder_and_the_complete_body() {
        let record = ChatRecord {
            title: None,
            entries: vec![sample_entry(1, "甲", "", "", &"好".repeat(4500))],
            attachments: vec![],
            nested_records: vec![],
        };
        let html = render_record_compat_html_with_forwarder(&record, "乙");
        let parts = split_telegram_html(&html, 4096);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts.concat().matches("乙 转发").count(), 1);
        assert_eq!(parts.concat().matches('好').count(), 4500);
    }

    #[test]
    fn custom_and_body_only_record_templates_keep_their_layout() {
        let record = ChatRecord {
            title: None,
            entries: vec![
                sample_entry(1, "甲", "2026/12/22", "09:00", "你好"),
                sample_entry(2, "乙", "2026/12/22", "09:00", "早"),
            ],
            attachments: vec![],
            nested_records: vec![],
        };
        let rich =
            |tpl| render_record_rich_html_with_display(&record, &HashSet::new(), None, Some(tpl));
        let compat = |tpl| render_record_compat_html_with_display(&record, Some(tpl));
        let custom = "#[identity]：#[body]";
        assert!(rich(custom).contains("<footer>2026/12/22 · 共 2 条 · 甲、乙</footer>"));
        for html in [rich(custom), compat(custom)] {
            assert!(html.contains("<b>甲</b>：你好  <code>09:00</code>"));
        }
        for html in [rich("#[body]"), compat("#[body]")] {
            assert!(!html.contains('甲') && !html.contains('乙'));
            assert_eq!(html.matches("09:00").count(), 1);
        }
    }

    #[test]
    fn quote_and_sender_link_preview_match_v6() {
        assert_eq!(
            format_quote_html("Alice", "hello &amp; world"),
            r#"<blockquote><a href="https://wx.invalid">Alice</a>"#.to_string()
                + "\nhello &amp; world</blockquote>"
        );
        assert_eq!(
            resolve_sender_link_preview(r#"<a href="https://wx.invalid">Alice</a>\nhi"#),
            Some(SenderLinkPreview::Disabled)
        );
        assert_eq!(
            resolve_sender_link_preview(
                r#"<a href="https://wx.invalid">Alice</a>\ncheck https://example.com/a?x=1&amp;y=2 now"#
            ),
            Some(SenderLinkPreview::Url(
                "https://example.com/a?x=1&y=2".into()
            ))
        );
        assert_eq!(resolve_sender_link_preview("plain text"), None);
    }
}

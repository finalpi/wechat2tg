use crate::html::escape_html;
use std::collections::HashSet;

const WECHAT_MENTION_SPACE: char = '\u{2005}';

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SelfMentionDetection {
    pub mentioned_self: bool,
    pub mentioned_all: bool,
    pub self_index: Option<usize>,
    pub at_user_list: Vec<String>,
}

/// Extracts ordered, trimmed wxids from WeChat `<msgsource><atuserlist>...</atuserlist></msgsource>`.
/// Exact parity with `origin/v6:src/util/WechatSelfMention.ts:parseWechatAtUserList`.
pub fn parse_wechat_at_user_list(msg_source: &str) -> Vec<String> {
    let lower = msg_source.to_ascii_lowercase();
    let Some(open_start) = lower.find("<atuserlist") else {
        return Vec::new();
    };
    let Some(open_rel_end) = msg_source[open_start..].find('>') else {
        return Vec::new();
    };
    let content_start = open_start + open_rel_end + 1;
    let Some(close_rel) = lower[content_start..].find("</atuserlist>") else {
        return Vec::new();
    };
    let raw = msg_source[content_start..content_start + close_rel].trim();
    let unescaped = strip_cdata(raw);
    let stripped = unescaped.trim();
    if stripped.is_empty() {
        return Vec::new();
    }
    stripped
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn strip_cdata(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some((before, after)) = rest.split_once("<![CDATA[") {
        out.push_str(before);
        if let Some((inner, tail)) = after.split_once("]]>") {
            out.push_str(inner);
            rest = tail;
        } else {
            out.push_str(after);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Detects whether a WeChat group message mentions the current account directly or via `notify@all`.
/// Exact parity with `origin/v6:src/util/WechatSelfMention.ts:detectWechatSelfMention`.
pub fn detect_wechat_self_mention(
    msg_source: Option<&str>,
    self_wxid: &str,
) -> SelfMentionDetection {
    let Some(src) = msg_source else {
        return SelfMentionDetection::default();
    };
    let at_user_list = parse_wechat_at_user_list(src);
    let owner = self_wxid.trim();
    let mentioned_all = at_user_list
        .iter()
        .any(|id| id.eq_ignore_ascii_case("notify@all"));
    let self_index = if owner.is_empty() {
        None
    } else {
        at_user_list.iter().position(|id| id == owner)
    };
    SelfMentionDetection {
        mentioned_self: self_index.is_some(),
        mentioned_all,
        self_index,
        at_user_list,
    }
}

fn is_mention_boundary(after: &str) -> bool {
    let Some(ch) = after.chars().next() else {
        return true;
    };
    ch == WECHAT_MENTION_SPACE
        || ch.is_whitespace()
        || matches!(
            ch,
            '，' | '。' | '！' | '？' | ',' | '.' | '!' | '?' | ':' | ';' | '：' | '；' | '、'
        )
}

#[derive(Debug)]
enum HtmlPart<'a> {
    Text(&'a str),
    Markup(&'a str),
}

/// Splits Telegram HTML into alternating plain-text segments and opaque HTML markup
/// (treating entire `<a ...>...</a>` spans as opaque so existing links are never nested).
fn split_html_segments(html: &str) -> Vec<HtmlPart<'_>> {
    let mut parts = Vec::new();
    let mut cursor = 0usize;
    let bytes = html.as_bytes();
    while cursor < bytes.len() {
        let Some(rel_lt) = html[cursor..].find('<') else {
            parts.push(HtmlPart::Text(&html[cursor..]));
            break;
        };
        let lt = cursor + rel_lt;
        if lt > cursor {
            parts.push(HtmlPart::Text(&html[cursor..lt]));
        }
        let rest = &html[lt..];
        let Some(gt_rel) = rest.find('>') else {
            parts.push(HtmlPart::Text(rest));
            break;
        };
        let open_end = lt + gt_rel + 1;
        let tag_inner = html[lt + 1..lt + gt_rel].trim();
        let is_anchor = tag_inner
            .strip_prefix(|c: char| c == 'a' || c == 'A')
            .is_some_and(|after| {
                after.is_empty() || after.starts_with(|c: char| c.is_ascii_whitespace())
            });
        if is_anchor {
            let lower_tail = html[open_end..].to_ascii_lowercase();
            if let Some(close_rel) = lower_tail.find("</a>") {
                let close_end = open_end + close_rel + 4;
                parts.push(HtmlPart::Markup(&html[lt..close_end]));
                cursor = close_end;
                continue;
            }
        }
        parts.push(HtmlPart::Markup(&html[lt..open_end]));
        cursor = open_end;
    }
    parts
}

fn replace_token_in_segment(seg: &str, needle: &str, wrap: &impl Fn(&str) -> String) -> (String, bool) {
    if needle.is_empty() || !seg.contains(needle) {
        return (seg.to_string(), false);
    }
    let mut out = String::with_capacity(seg.len() + 32);
    let mut cursor = 0usize;
    let mut matched = false;
    while let Some(rel) = seg[cursor..].find(needle) {
        let start = cursor + rel;
        let end = start + needle.len();
        if is_mention_boundary(&seg[end..]) {
            out.push_str(&seg[cursor..start]);
            out.push_str(&wrap(&seg[start..end]));
            matched = true;
            cursor = end;
        } else {
            out.push_str(&seg[cursor..end]);
            cursor = end;
        }
    }
    out.push_str(&seg[cursor..]);
    (out, matched)
}

fn map_text_segments(
    html: &str,
    mut f: impl FnMut(&str) -> String,
) -> String {
    let mut out = String::with_capacity(html.len() + 32);
    for part in split_html_segments(html) {
        match part {
            HtmlPart::Text(t) => out.push_str(&f(t)),
            HtmlPart::Markup(m) => out.push_str(m),
        }
    }
    out
}

/// Turns real WeChat `@self` and `@所有人` mentions in an escaped Telegram HTML body
/// into real clickable Telegram `<a href="tg://user?id=...">` mentions.
/// Exact parity with `origin/v6:src/util/WechatSelfMention.ts:linkWechatSelfMentionsHtml`.
pub fn link_wechat_self_mentions_html(
    html: &str,
    tg_user_id: i64,
    self_names: &[&str],
    detection: &SelfMentionDetection,
) -> String {
    if html.is_empty() || tg_user_id <= 0 || (!detection.mentioned_self && !detection.mentioned_all)
    {
        return html.to_string();
    }
    let wrap = |label: &str| format!(r#"<a href="tg://user?id={tg_user_id}">{label}</a>"#);
    let mut result = html.to_string();
    let mut linked_all = false;
    let mut linked_self = false;

    if detection.mentioned_all {
        result = map_text_segments(&result, |seg| {
            let (next, hit) = replace_token_in_segment(seg, "@所有人", &wrap);
            if hit {
                linked_all = true;
            }
            next
        });
    }

    if detection.mentioned_self {
        let mut seen = HashSet::new();
        let mut unique_names: Vec<&str> = self_names
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && seen.insert(*s))
            .collect();
        unique_names.sort_by(|a, b| b.chars().count().cmp(&a.chars().count()));

        for name in unique_names {
            let escaped = escape_html(name);
            if escaped.is_empty() {
                continue;
            }
            let needle = format!("@{escaped}");
            result = map_text_segments(&result, |seg| {
                let (next, hit) = replace_token_in_segment(seg, &needle, &wrap);
                if hit {
                    linked_self = true;
                }
                next
            });
            if linked_self {
                break;
            }
        }

        // Positional fallback for sender-side private remarks: WeChat puts wxids in
        // `<atuserlist>` in the same order as native `@name\u2005` tokens in text.
        if !linked_self {
            let mut parts: Vec<(bool, String)> = split_html_segments(&result)
                .into_iter()
                .map(|p| match p {
                    HtmlPart::Text(t) => (true, t.to_string()),
                    HtmlPart::Markup(m) => (false, m.to_string()),
                })
                .collect();
            let mut occurrences: Vec<(usize, usize, usize)> = Vec::new();
            for (part_idx, (is_text, seg)) in parts.iter().enumerate() {
                if !is_text {
                    continue;
                }
                let mut search_from = 0usize;
                while let Some(rel_at) = seg[search_from..].find('@') {
                    let start = search_from + rel_at;
                    let tail = &seg[start + 1..];
                    let mut len_chars = 0usize;
                    let mut matched_end = None;
                    for (byte_idx, ch) in tail.char_indices() {
                        if ch == WECHAT_MENTION_SPACE {
                            if len_chars >= 1 && len_chars <= 64 {
                                matched_end = Some(start + 1 + byte_idx);
                            }
                            break;
                        }
                        if ch == '\r' || ch == '\n' || ch == '@' {
                            break;
                        }
                        len_chars += 1;
                        if len_chars > 64 {
                            break;
                        }
                    }
                    if let Some(end) = matched_end {
                        occurrences.push((part_idx, start, end));
                        search_from = end + WECHAT_MENTION_SPACE.len_utf8();
                    } else {
                        search_from = start + 1;
                    }
                }
            }
            let target_idx = match detection.self_index {
                Some(idx) if idx < occurrences.len() => Some(idx),
                _ if occurrences.len() == 1 => Some(0),
                _ => None,
            };
            if let Some(idx) = target_idx {
                let (part_idx, start, end) = occurrences[idx];
                let seg = &parts[part_idx].1;
                let token = &seg[start..end];
                parts[part_idx].1 = format!("{}{}{}", &seg[..start], wrap(token), &seg[end..]);
                result = parts.into_iter().map(|(_, s)| s).collect();
                linked_self = true;
            }
        }

        if !linked_self && !linked_all {
            result = format!("{} {result}", wrap("@你"));
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_self_and_all_with_cdata_and_spaces() {
        let d = detect_wechat_self_mention(
            Some("<msgsource><atuserlist><![CDATA[wxid_a, wxid_me , notify@all]]></atuserlist></msgsource>"),
            "wxid_me",
        );
        assert!(d.mentioned_self);
        assert!(d.mentioned_all);
        assert_eq!(d.self_index, Some(1));
        assert_eq!(d.at_user_list, vec!["wxid_a", "wxid_me", "notify@all"]);
    }

    #[test]
    fn links_inline_self_name_and_all_without_clobbering_existing_links() {
        let d = detect_wechat_self_mention(
            Some("<msgsource><atuserlist>wxid_me</atuserlist></msgsource>"),
            "wxid_me",
        );
        let linked = link_wechat_self_mentions_html("@Hayek 辛苦您了", 12345, &["Hayek"], &d);
        assert_eq!(
            linked,
            r#"<a href="tg://user?id=12345">@Hayek</a> 辛苦您了"#
        );

        let all_d = detect_wechat_self_mention(
            Some("<msgsource><atuserlist>notify@all</atuserlist></msgsource>"),
            "wxid_me",
        );
        let linked_all = link_wechat_self_mentions_html("@所有人\u{2005}开会了", 12345, &["Hayek"], &all_d);
        assert_eq!(
            linked_all,
            "<a href=\"tg://user?id=12345\">@所有人</a>\u{2005}开会了"
        );
    }

    #[test]
    fn positional_fallback_links_sender_side_custom_remark() {
        let d = detect_wechat_self_mention(
            Some("<msgsource><atuserlist>wxid_other,wxid_me</atuserlist></msgsource>"),
            "wxid_me",
        );
        let text = "@小明\u{2005}@大佬\u{2005}看一下";
        let linked = link_wechat_self_mentions_html(text, 99, &["真实昵称"], &d);
        assert_eq!(
            linked,
            "@小明\u{2005}<a href=\"tg://user?id=99\">@大佬</a>\u{2005}看一下"
        );
    }

    #[test]
    fn unmatched_self_mention_prepends_fallback_prefix() {
        let d = detect_wechat_self_mention(
            Some("<msgsource><atuserlist>wxid_me</atuserlist></msgsource>"),
            "wxid_me",
        );
        let linked = link_wechat_self_mentions_html("在吗", 77, &["Hayek"], &d);
        assert_eq!(linked, r#"<a href="tg://user?id=77">@你</a> 在吗"#);
    }
}

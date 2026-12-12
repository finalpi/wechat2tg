use std::sync::atomic::{AtomicBool, Ordering};

static BOT_UI_EMOJI_ENABLED: AtomicBool = AtomicBool::new(true);

pub fn is_bot_ui_emoji_enabled() -> bool {
    BOT_UI_EMOJI_ENABLED.load(Ordering::Relaxed)
}

pub fn set_bot_ui_emoji_enabled(enabled: bool) {
    BOT_UI_EMOJI_ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn bot_ui_prefix(prefix: &str) -> &str {
    if is_bot_ui_emoji_enabled() {
        prefix
    } else {
        ""
    }
}

/// Strips Bot UI decorative / action emojis while preserving HTML tags, newlines,
/// and the `✓` selection checkmark.
pub fn strip_bot_ui_emojis(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        // Preserve HTML tags verbatim (e.g. <a href="...">, <b>, <code>)
        if ch == '<'
            && i + 1 < chars.len()
            && (chars[i + 1].is_ascii_alphabetic()
                || (chars[i + 1] == '/'
                    && i + 2 < chars.len()
                    && chars[i + 2].is_ascii_alphabetic()))
            && let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '>')
        {
            for &tc in &chars[i..=i + 1 + rel_end] {
                out.push(tc);
            }
            i += rel_end + 2;
            continue;
        }
        // Keycap sequences: [0-9#*] + optional U+FE0F + U+20E3
        if matches!(ch, '0'..='9' | '#' | '*')
            && ((i + 1 < chars.len() && chars[i + 1] == '\u{20E3}')
                || (i + 2 < chars.len() && chars[i + 1] == '\u{FE0F}' && chars[i + 2] == '\u{20E3}'))
        {
            i += if chars[i + 1] == '\u{20E3}' { 2 } else { 3 };
            if i < chars.len() && chars[i] == ' ' {
                let prev = out.chars().last();
                let next = chars.get(i + 1).copied();
                if prev.is_none()
                    || matches!(
                        prev,
                        Some(' ' | '\n' | '>' | '「' | '『' | '(' | '（' | '[' | '【')
                    )
                    || matches!(next, Some('」' | '』' | ')' | '）' | ']' | '】' | ' '))
                {
                    i += 1;
                }
            }
            continue;
        }
        if is_ui_emoji_char(ch) {
            // Skip trailing variation selectors / ZWJ / keycap combiners / regional indicator pairs
            i += 1;
            while i < chars.len()
                && (is_emoji_modifier(chars[i]) || is_regional_indicator(chars[i]))
            {
                i += 1;
            }
            // Skip a single following space if stripping left a leading/double space
            if i < chars.len() && chars[i] == ' ' {
                let prev = out.chars().last();
                let next = chars.get(i + 1).copied();
                if prev.is_none()
                    || matches!(
                        prev,
                        Some(' ' | '\n' | '>' | '「' | '『' | '(' | '（' | '[' | '【')
                    )
                    || matches!(next, Some('」' | '』' | ')' | '）' | ']' | '】' | ' '))
                {
                    i += 1;
                }
            }
            continue;
        }
        out.push(ch);
        i += 1;
    }
    // Collapse duplicate spaces left by emoji removal and trim trailing spaces per line.
    let had_trailing_nl = out.ends_with('\n');
    let mut joined = out
        .lines()
        .map(|line| {
            let mut collapsed = String::with_capacity(line.len());
            let mut prev_space = false;
            for c in line.trim_end().chars() {
                if c == ' ' {
                    if !prev_space {
                        collapsed.push(' ');
                    }
                    prev_space = true;
                } else {
                    if prev_space && matches!(c, '」' | '』' | ')' | '）' | ']' | '】') {
                        collapsed.pop();
                    }
                    collapsed.push(c);
                    prev_space = false;
                }
            }
            collapsed
        })
        .collect::<Vec<_>>()
        .join("\n");
    if had_trailing_nl && !joined.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

/// Formats an inline button label according to the live `botUiEmoji` toggle,
/// preserving user-owned contact/group name buttons (e.g. `atm:`, `dl:*:s:`, `us:<wxid>`).
pub fn format_bot_ui_button_text(text: &str, callback_data: Option<&str>) -> String {
    if is_bot_ui_emoji_enabled() {
        return text.to_string();
    }
    if let Some(data) = callback_data
        && is_entity_name_callback(data)
    {
        return text.to_string();
    }
    let stripped = strip_bot_ui_emojis(text);
    if stripped.is_empty() {
        text.to_string()
    } else {
        stripped
    }
}

fn is_entity_name_callback(data: &str) -> bool {
    if data.starts_with("atm:") || data.starts_with("atd:") {
        return true;
    }
    if data.starts_with("dl:") && data.contains(":s:") {
        return true;
    }
    if let Some(rest) = data.strip_prefix("op:")
        && let Some((_, op)) = rest.split_once(':')
        && !op.is_empty()
        && op.chars().all(|c| c.is_ascii_digit())
    {
        return true;
    }
    if data.starts_with("bl:v:") || data.starts_with("bl:addpick:") {
        return true;
    }
    if let Some(rest) = data
        .strip_prefix("us:")
        .or_else(|| data.strip_prefix("of:"))
        .or_else(|| data.strip_prefix("ro:"))
        && !rest.starts_with("page-")
    {
        return true;
    }
    false
}

fn is_emoji_modifier(ch: char) -> bool {
    matches!(ch, '\u{FE0E}' | '\u{FE0F}' | '\u{200D}' | '\u{20E3}')
}

fn is_regional_indicator(ch: char) -> bool {
    (0x1F1E6..=0x1F1FF).contains(&(ch as u32))
}

fn is_ui_emoji_char(ch: char) -> bool {
    // Keep non-emoji Unicode symbols (`✓`, `✕`, `★`, `☆`, `♪`, `♫`) intact (`v6:BotUiEmoji.ts`).
    if matches!(
        ch,
        '\u{2713}' | '\u{2715}' | '\u{2605}' | '\u{2606}' | '\u{266A}' | '\u{266B}'
    ) {
        return false;
    }
    let cp = ch as u32;
    matches!(
        cp,
        0x1F1E6..=0x1F1FF
            | 0x1F300..=0x1FAFF
            | 0x2600..=0x26FF
            | 0x2700..=0x27BF
            | 0x23E9..=0x23FA
            | 0x232B
            | 0x25B6
            | 0x25C0
            | 0x2B05..=0x2B07
            | 0x2934..=0x2935
            | 0x2194..=0x21AA
            | 0x231A..=0x231B
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ui_emojis_and_preserves_checkmark_and_entity_buttons() {
        assert_eq!(strip_bot_ui_emojis("❌ 取消"), "取消");
        assert_eq!(strip_bot_ui_emojis("➡️ 下一步（已选 2 人）"), "下一步（已选 2 人）");
        assert_eq!(strip_bot_ui_emojis("🔗 打开页面"), "打开页面");
        assert_eq!(strip_bot_ui_emojis("📋 复制地名"), "复制地名");
        assert_eq!(strip_bot_ui_emojis("🧧 拆红包"), "拆红包");
        assert_eq!(strip_bot_ui_emojis("✅ 接收转账 ¥12.34"), "接收转账 ¥12.34");
        assert_eq!(strip_bot_ui_emojis("✓ 张三"), "✓ 张三");
        assert_eq!(
            strip_bot_ui_emojis("📄 <b>report.pdf</b>\n大小：<code>1.2 MiB</code>"),
            "<b>report.pdf</b>\n大小：<code>1.2 MiB</code>"
        );

        set_bot_ui_emoji_enabled(false);
        assert_eq!(format_bot_ui_button_text("❌ 取消", Some("atx:1")), "取消");
        assert_eq!(format_bot_ui_button_text("🔗 打开页面", None), "打开页面");
        assert_eq!(format_bot_ui_button_text("✓ 🔥张三", Some("atm:t1:0")), "✓ 🔥张三");
        assert_eq!(format_bot_ui_button_text("🔥张三", Some("us:wxid_1")), "🔥张三");
        assert_eq!(format_bot_ui_button_text("◀ 上一页", Some("us:page-1")), "上一页");
        set_bot_ui_emoji_enabled(true);
        assert_eq!(format_bot_ui_button_text("🔗 打开页面", None), "🔗 打开页面");
    }
}

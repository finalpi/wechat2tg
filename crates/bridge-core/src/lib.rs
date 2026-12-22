pub mod cards;
pub mod directory;
pub mod html;
pub mod mentions;
pub mod model;
pub mod streak;
pub mod wechat_emoji;
pub mod xml;

pub use cards::*;
pub use directory::{
    ParsedOfficialExt, contact_index_letter, matches_directory_query, parse_official_external_info,
};
pub use html::{
    RenderedRecord, RichTableRow, SENDER_LINK_URL, SenderLinkPreview, build_rich_status_card_html,
    build_rich_table_card_html, escape_html, format_quote_html, html_to_rich_html,
    render_record_compat_html, render_record_compat_html_with_display,
    render_record_compat_html_with_forwarder, render_record_rich_html,
    render_record_rich_html_with_display, resolve_sender_link_preview, split_telegram_html,
    strip_blockquote_tags, strip_tg_time_tags, try_render_record_rich_html,
    try_render_record_rich_html_with_display, visible_utf16_len,
};
pub use mentions::{
    SelfMentionDetection, detect_wechat_self_mention, link_wechat_self_mentions_html,
    parse_wechat_at_user_list,
};
pub use model::*;
pub use streak::TelegramSenderStreak;
pub use wechat_emoji::{
    emoji_fallback_links_enabled, render_wechat_custom_emoji_html,
    render_wechat_emoji_fallback_html, render_wechat_emoji_html, render_wechat_emoji_html_bounded,
    render_wechat_emoji_html_with_fallback, strip_telegram_custom_emoji,
};
pub use xml::{
    ParsedAppMsg, ParsedQuote, ParsedRevoke, configured_tz_offset, format_local_time_iso,
    parse_app_msg, parse_chat_record, parse_chat_record_top_level, parse_quote,
    parse_record_time_with_unix, parse_revoke, split_group_sender,
};

pub use wechat_emoji::{restore_wechat_aliases,may_have_pack_emoji};

static DEFAULT_LANGUAGE_EN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Updates the process-wide fallback language flag (`true` for `en*`, `false` for `zh*`),
/// used by pure formatting helpers and background notifications without async config access.
pub fn set_default_language_en(en: bool) {
    DEFAULT_LANGUAGE_EN.store(en, std::sync::atomic::Ordering::Relaxed);
}

/// Returns whether the process-wide fallback language is English.
#[inline]
pub fn is_default_language_en() -> bool {
    DEFAULT_LANGUAGE_EN.load(std::sync::atomic::Ordering::Relaxed)
}

/// Tiny bilingual selector for concise Rust i18n branches.
#[inline]
pub const fn i18n_text<'a>(en: bool, zh: &'a str, en_text: &'a str) -> &'a str {
    if en { en_text } else { zh }
}

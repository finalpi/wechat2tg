pub mod cards;
pub mod directory;
pub mod html;
pub mod model;
pub mod streak;
pub mod wechat_emoji;
pub mod xml;

pub use cards::*;
pub use directory::{
    ParsedOfficialExt, contact_index_letter, matches_directory_query, parse_official_external_info,
};
pub use html::{
    RenderedRecord, RichTableRow, build_rich_status_card_html, build_rich_table_card_html,
    escape_html, format_quote_html, html_to_rich_html, render_record_compat_html,
    render_record_rich_html, split_telegram_html,
};
pub use model::*;
pub use streak::TelegramSenderStreak;
pub use wechat_emoji::{render_wechat_custom_emoji_html, strip_telegram_custom_emoji};
pub use xml::{
    ParsedAppMsg, ParsedQuote, ParsedRevoke, parse_app_msg, parse_chat_record, parse_quote,
    parse_revoke, split_group_sender,
};

pub use wechat_emoji::{restore_wechat_aliases,may_have_pack_emoji};

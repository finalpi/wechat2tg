pub mod bot_ui_emoji;
pub mod client;
pub mod types;

pub use bot_ui_emoji::{
    bot_ui_prefix, format_bot_ui_button_text, is_bot_ui_emoji_enabled, set_bot_ui_emoji_enabled,
    strip_bot_ui_emojis,
};
pub use client::{
    RichMediaAttachment, SendOptions, TelegramClient, TelegramError, is_custom_emoji_rejected_err,
    is_photo_rejected_err,
    is_not_modified_err, is_rich_rejected_err, is_uneditable_err,
};
pub use types::*;

static DEFAULT_LANGUAGE_EN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn set_default_language_en(en: bool) {
    DEFAULT_LANGUAGE_EN.store(en, std::sync::atomic::Ordering::Relaxed);
}

#[inline]
pub fn is_default_language_en() -> bool {
    DEFAULT_LANGUAGE_EN.load(std::sync::atomic::Ordering::Relaxed)
}

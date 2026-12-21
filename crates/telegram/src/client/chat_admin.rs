use super::*;

impl TelegramClient {
    pub async fn reopen_forum_topic(
        &self,
        chat_id: i64,
        message_thread_id: i64,
    ) -> Result<bool, TelegramError> {
        self.post_json(
            "reopenForumTopic",
            &json!({ "chat_id": chat_id, "message_thread_id": message_thread_id }),
        )
        .await
    }

    pub async fn close_forum_topic(
        &self,
        chat_id: i64,
        message_thread_id: i64,
    ) -> Result<bool, TelegramError> {
        self.post_json(
            "closeForumTopic",
            &json!({ "chat_id": chat_id, "message_thread_id": message_thread_id }),
        )
        .await
    }

    pub async fn set_my_commands(&self, commands: &[BotCommand]) -> Result<bool, TelegramError> {
        self.post_json("setMyCommands", &json!({ "commands": commands }))
            .await
    }

    /// Installs the owner-only private chat WebApp menu button ("控制台") for Telegram Mini App.
    pub async fn set_chat_menu_button_webapp(
        &self,
        chat_id: i64,
        text: &str,
        url: &str,
    ) -> Result<bool, TelegramError> {
        self.post_json(
            "setChatMenuButton",
            &json!({
                "chat_id": chat_id,
                "menu_button": {
                    "type": "web_app",
                    "text": text,
                    "web_app": { "url": url }
                }
            }),
        )
        .await
    }

    pub async fn edit_forum_topic(
        &self,
        chat_id: i64,
        topic_id: i64,
        name: &str,
    ) -> Result<bool, TelegramError> {
        let clipped: String = name.trim().chars().take(128).collect();
        self.post_json(
            "editForumTopic",
            &json!({
                "chat_id": chat_id,
                "message_thread_id": topic_id,
                "name": clipped,
            }),
        )
        .await
    }

    pub async fn create_forum_topic(
        &self,
        chat_id: i64,
        name: &str,
    ) -> Result<TgForumTopic, TelegramError> {
        self.pace_chat(chat_id).await;
        let clipped: String = name.chars().take(128).collect();
        self.post_json(
            "createForumTopic",
            &json!({
                "chat_id": chat_id,
                "name": if clipped.trim().is_empty() {
                    if crate::is_default_language_en() { "WeChat Chat" } else { "微信会话" }
                } else {
                    clipped.trim()
                }
            }),
        )
        .await
    }

    pub async fn delete_forum_topic(
        &self,
        chat_id: i64,
        topic_id: i64,
    ) -> Result<bool, TelegramError> {
        self.pace_chat(chat_id).await;
        self.post_json(
            "deleteForumTopic",
            &json!({
                "chat_id": chat_id,
                "message_thread_id": topic_id
            }),
        )
        .await
    }

    pub async fn export_chat_invite_link(&self, chat_id: i64) -> Result<String, TelegramError> {
        self.pace_chat(chat_id).await;
        self.post_json("exportChatInviteLink", &json!({ "chat_id": chat_id }))
            .await
    }

}


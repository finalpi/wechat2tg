use super::*;

impl TelegramClient {
    pub async fn get_sticker_pack(&self, name: &str) -> Result<Option<Value>, TelegramError> {
        match self
            .post_json::<Value>("getStickerSet", &json!({"name":name}))
            .await
        {
            Ok(value) => Ok(Some(value)),
            Err(TelegramError::Api {
                code: 400,
                description,
            }) if description.contains("STICKERSET_INVALID") => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub async fn upload_collected_sticker(
        &self,
        owner: i64,
        format: &str,
        bytes: Vec<u8>,
    ) -> Result<Value, TelegramError> {
        let name = if format == "video" {
            "sticker.webm"
        } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            "sticker.webp"
        } else {
            "sticker.png"
        };
        let form = Form::new()
            .text("user_id", owner.to_string())
            .text("sticker_format", format.to_owned())
            .part("sticker", Part::bytes(bytes).file_name(name));
        self.post_multipart("uploadStickerFile", form).await
    }

    pub async fn save_collected_sticker(
        &self,
        owner: i64,
        name: &str,
        index: u32,
        existing: bool,
        file_id: &str,
        format: &str,
    ) -> Result<bool, TelegramError> {
        let sticker = json!({"sticker":file_id,"format":format,"emoji_list":["🙂"]});
        if existing {
            self.post_json(
                "addStickerToSet",
                &json!({"user_id":owner,"name":name,"sticker":sticker}),
            )
            .await
        } else {
            let pack_title = if crate::is_default_language_en() {
                format!("WeChat Stickers {index:02}")
            } else {
                format!("微信收藏 {index:02}")
            };
            self.post_json("createNewStickerSet",&json!({"user_id":owner,"name":name,"title":pack_title,"stickers":[sticker],"sticker_type":"regular"})).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn collect_only_new_owner_thumb() {
        let mut update:crate::TgMessageReaction=serde_json::from_value(json!({"chat":{"id":1,"type":"private"},"user":{"id":3,"is_bot":false,"first_name":"me"},"message_id":7,"date":5,"old_reaction":[],"new_reaction":[{"type":"emoji","emoji":"👍"}]})).unwrap();
        assert!(update.new_owner_thumb(3, 4));
        assert!(!update.new_owner_thumb(3, 6));
        assert!(!update.new_owner_thumb(1, 4));
        update.old_reaction = update.new_reaction.clone();
        assert!(!update.new_owner_thumb(3, 4));
    }
}

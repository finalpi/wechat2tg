use super::*;

fn photo_inputs(len: usize) -> Result<Vec<Value>, TelegramError> {
    if !(2..=10).contains(&len) {
        return Err(TelegramError::Api {
            code: 400,
            description: "An album requires 2–10 photos".into(),
        });
    }
    Ok((0..len)
        .map(|n| json!({"type":"photo", "media":format!("attach://photo_{n}")}))
        .collect())
}

impl TelegramClient {
    /// One Bot API operation per album. Never retry an ambiguous result as individual photos.
    pub async fn send_photo_album(
        &self,
        chat: i64,
        photos: Vec<Vec<u8>>,
        opts: &SendOptions,
    ) -> Result<Vec<TgMessage>, TelegramError> {
        let count = photos.len();
        if count == 1 {
            let image = photos.into_iter().next().expect("one photo");
            return self
                .send_photo(chat, "photo.jpg", image, None, opts)
                .await
                .map(|receipt| vec![receipt]);
        }
        let inputs = photo_inputs(count)?;
        let mut form = Form::new()
            .text("chat_id", chat.to_string())
            .text("media", Value::Array(inputs).to_string());
        for (n, bytes) in photos.into_iter().enumerate() {
            form = form.part(
                format!("photo_{n}"),
                Part::bytes(bytes).file_name(format!("photo_{n}.jpg")),
            );
        }
        let album_opts = SendOptions {
            topic_id: opts.topic_id,
            reply_to_message_id: opts.reply_to_message_id,
            ..Default::default()
        };
        form = apply_media_form_opts(form, None, &album_opts, false);
        self.pace_chat(chat).await;
        let result: Vec<TgMessage> = self.post_multipart("sendMediaGroup", form).await?;
        if result.len() != count
            || result
                .iter()
                .any(|m| m.message_id <= 0 || m.chat.id != chat)
        {
            return Err(TelegramError::Transport(
                "Incomplete sendMediaGroup receipt".into(),
            ));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attachments_are_ordered_and_bounded() {
        assert!(photo_inputs(1).is_err());
        assert!(photo_inputs(11).is_err());
        let inputs = photo_inputs(9).unwrap();
        assert_eq!(inputs[0]["type"], "photo");
        assert_eq!(inputs[8]["media"], "attach://photo_8");
    }
}

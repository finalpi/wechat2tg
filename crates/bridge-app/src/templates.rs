use crate::bridge::Bridge;
use bridge_core::escape_html;

fn expand(template: &str, tokens: &[(&str, &str)]) -> String {
    let mut tail = template;
    let mut out = String::new();
    while let Some((head, rest)) = tail.split_once("#[") {
        out.push_str(head);
        let mut depth = 1;
        let Some(end) = rest.char_indices().find_map(|(idx, c)| {
            match c {
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(idx)
        }) else {
            out.push_str("#[");
            tail = rest;
            break;
        };
        let part = &rest[..end];
        if let Some(&(key, val)) = tokens.iter().find(|(key, _)| part.contains(key)) {
            if !val.is_empty() {
                out.push_str(&part.replace(key, val));
            }
        } else {
            out.push_str(&tail[head.len()..head.len() + end + 3]);
        }
        tail = &rest[end + 1..];
    }
    out.push_str(tail);
    out
}

pub fn body(template: &str, prefix: &str, text: &str, sender: &str) -> String {
    expand(
        template,
        &[
            ("member_name", &escape_html(sender)),
            ("identity", prefix),
            ("body", text),
            ("br", "\n"),
        ],
    )
    .trim()
    .to_string()
}

fn identity(template: &str, name: &str, alias: &str, topic: &str, member: &str) -> String {
    let first = [alias, name, topic]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    let best = if !alias.is_empty() {
        alias
    } else if !member.is_empty() {
        member
    } else {
        first
    };
    expand(
        template,
        &[
            ("wechat_name", best),
            ("member_tag", if member == first { "" } else { member }),
            ("member_name", member),
            ("alias_first", first),
            ("alias", alias),
            ("name", name),
            ("topic", topic),
        ],
    )
}

impl Bridge {
    pub(crate) async fn template(&self, key: &str, default: &str) -> String {
        if let Ok(v) = std::env::var(key) {
            return v;
        }
        self.store
            .get_app_setting(key)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| default.to_string())
    }

    pub(crate) async fn group_title(
        &self,
        room: bool,
        name: &str,
        alias: &str,
        fallback: &str,
    ) -> String {
        let key = if room {
            "CREATE_ROOM_NAME"
        } else {
            "CREATE_CONTACT_NAME"
        };
        let template = self
            .template(
                key,
                if room {
                    "#[alias_first]"
                } else {
                    "#[alias]#[[name]]"
                },
            )
            .await;
        let title = identity(&template, name, alias, name, "");
        if title.trim().is_empty() {
            fallback.to_string()
        } else {
            title.chars().take(128).collect()
        }
    }

    pub(crate) async fn sender_label(
        &self,
        room: bool,
        official: bool,
        own: bool,
        sender: &str,
        topic: &str,
        sender_id: &str,
    ) -> String {
        let key = if room {
            "ROOM_MESSAGE_GROUP"
        } else if official {
            "OFFICIAL_MESSAGE_GROUP"
        } else {
            "CONTACT_MESSAGE_GROUP"
        };
        let default = if room {
            r#"<a href="https://wx.invalid">#[wechat_name]</a>"#
        } else if official {
            r#"<a href="https://wx.invalid">#[name]</a>"#
        } else {
            ""
        };
        let template = self.template(key, default).await;
        let sender = escape_html(sender);
        if template.is_empty() {
            return if own { sender } else { String::new() };
        }
        let contact = self.store.get_contact(sender_id).await.ok().flatten();
        let alias = contact
            .as_ref()
            .map(|c| escape_html(&c.remark))
            .unwrap_or_default();
        let name = contact
            .as_ref()
            .filter(|c| !c.nickname.is_empty())
            .map(|c| escape_html(&c.nickname))
            .unwrap_or_else(|| sender.clone());
        identity(&template, &name, &alias, &escape_html(topic), &sender)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conditional_placeholders() {
        assert_eq!(
            identity("#[alias]#[[name]]", "Alice", "A", "", ""),
            "A[Alice]"
        );
        assert_eq!(identity("#[alias_first]", "Alice", "", "", ""), "Alice");
        assert_eq!(body("#[identity]#[br]#[body]", "", "hello", ""), "hello");
        assert_eq!(
            body("#[identity]#[br]#[body]", "#[body]", "#[br]", ""),
            "#[body]\n#[br]"
        );
    }
}

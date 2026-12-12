use crate::bridge::Bridge;
use bridge_core::{SENDER_LINK_URL, escape_html};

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

/// Removes `#[...identity...]#[br]` when `identity` is empty, matching `v6:FormatUtils.ts:43-45`,
/// so empty sender prefixes never leave stray leading newlines while preserving body whitespace.
fn strip_empty_identity_break(template: &str) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some((head, after)) = rest.split_once("#[") {
        if let Some((part, tail)) = after.split_once("]#[br]")
            && !part.contains(']')
            && part.contains("identity")
        {
            out.push_str(head);
            rest = tail;
            continue;
        }
        out.push_str(head);
        out.push_str("#[");
        rest = after;
    }
    out.push_str(rest);
    out
}

pub fn body(template: &str, prefix: &str, text: &str, sender: &str) -> String {
    let effective = if prefix.is_empty() {
        strip_empty_identity_break(template)
    } else {
        template.to_string()
    };
    expand(
        &effective,
        &[
            ("member_name", &escape_html(sender)),
            ("identity", prefix),
            ("body", text),
            ("br", "\n"),
        ],
    )
}

fn identity(
    template: &str,
    name: &str,
    alias: &str,
    topic: &str,
    member: &str,
    sender_id: &str,
) -> String {
    let first = [alias, name, topic]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    let best = [alias, member, name, topic]
        .into_iter()
        .find(|s| !s.is_empty() && (sender_id.is_empty() || *s != sender_id))
        .or_else(|| {
            [alias, member, name, topic]
                .into_iter()
                .find(|s| !s.is_empty())
        })
        .unwrap_or_default();
    // Never emit a raw wxid/sender_id as `member_tag` when an alias/name already identifies the user.
    let member_tag = if member.is_empty()
        || member == first
        || (!sender_id.is_empty() && member == sender_id && !first.is_empty())
    {
        ""
    } else {
        member
    };
    expand(
        template,
        &[
            ("wechat_name", best),
            ("member_tag", member_tag),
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
        match bridge_webui::v6_setting(self.store.as_ref(), key)
            .await
            .ok()
            .flatten()
        {
            Some(val) => {
                if key == "MESSAGE_DISPLAY" {
                    if val.trim().is_empty() {
                        default.to_string()
                    } else {
                        val
                    }
                } else if val.trim().is_empty() {
                    // Explicit empty prefix disables header (matching v6:MessageTemplates.ts:83-85).
                    String::new()
                } else {
                    val
                }
            }
            None => default.to_string(),
        }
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
        let effective_alias = if alias.trim() == name.trim() { "" } else { alias };
        let title = identity(&template, name, effective_alias, name, "", "");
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
        let raw_sender = sender.trim();
        let escaped_sender = escape_html(raw_sender);
        if template.is_empty() {
            // Exact parity with `v6:MessageTemplates.ts:58-60`: in 1-on-1 contact chats where
            // prefix is omitted by default, still tag own messages with a blue sender link.
            return if !room && !official && own {
                let label = if escaped_sender.is_empty() {
                    "我".to_string()
                } else {
                    escaped_sender
                };
                format!(r#"<a href="{SENDER_LINK_URL}">{label}</a>"#)
            } else {
                String::new()
            };
        }

        let contact = self.store.get_contact(sender_id).await.ok().flatten();
        let raw_alias = contact
            .as_ref()
            .map(|c| c.remark.trim())
            .filter(|s| !s.is_empty() && *s != sender_id)
            .unwrap_or("");
        let raw_contact_name = contact
            .as_ref()
            .map(|c| c.nickname.trim())
            .filter(|s| !s.is_empty() && *s != sender_id)
            .unwrap_or("");

        // Prefer real display/nickname over raw sender_id so raw wxids never leak into templates.
        let resolved_member = if !raw_sender.is_empty() && raw_sender != sender_id {
            raw_sender
        } else if !raw_contact_name.is_empty() {
            raw_contact_name
        } else if !raw_alias.is_empty() {
            raw_alias
        } else {
            raw_sender
        };
        let resolved_name = if sender_id == "app" && official {
            "服务通知"
        } else if !raw_contact_name.is_empty() {
            raw_contact_name
        } else if !resolved_member.is_empty() {
            resolved_member
        } else if !raw_alias.is_empty() {
            raw_alias
        } else {
            raw_sender
        };
        let effective_alias = if !raw_alias.is_empty() && raw_alias != resolved_name {
            raw_alias
        } else if !raw_alias.is_empty() && room {
            // In rooms, keep remark as `alias` so `#[wechat_name]` still prefers friend remark.
            raw_alias
        } else {
            ""
        };

        identity(
            &template,
            &escape_html(resolved_name),
            &escape_html(effective_alias),
            &escape_html(topic),
            &escape_html(resolved_member),
            &escape_html(sender_id),
        )
    }

    pub(crate) async fn format_quote_display(
        &self,
        quoted_sender: &str,
        quoted_content: &str,
        reply_body: &str,
    ) -> Option<String> {
        let tpl = bridge_webui::v6_setting(self.store.as_ref(), "QUOTE_DISPLAY")
            .await
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())?;
        let clean_quoted = bridge_core::strip_blockquote_tags(quoted_content);
        let rendered = expand(
            &tpl,
            &[
                ("title", &escape_html(quoted_sender)),
                ("content", &escape_html(&clean_quoted)),
                ("body", reply_body),
                ("br", "\n"),
            ],
        );
        (!rendered.trim().is_empty()).then_some(rendered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditional_placeholders_and_v6_parity() {
        assert_eq!(
            identity("#[alias]#[[name]]", "Alice", "A", "", "", ""),
            "A[Alice]"
        );
        assert_eq!(
            identity("#[alias_first]", "Alice", "", "", "", ""),
            "Alice"
        );
        assert_eq!(body("#[identity]#[br]#[body]", "", "hello", ""), "hello");
        assert_eq!(
            body("#[identity]#[br]#[body]", "#[body]", "#[br]", ""),
            "#[body]\n#[br]"
        );
        // Remark ("ac") wins for #[wechat_name] even when nickname is literal "undefined"
        assert_eq!(
            identity(
                r#"<a href="https://wx.invalid">#[wechat_name]</a>"#,
                "undefined",
                "ac",
                "TestRoom",
                "undefined",
                "wxid_abc123"
            ),
            r#"<a href="https://wx.invalid">ac</a>"#
        );
        // Legacy member_tag never leaks raw sender_id when remark/alias exists
        assert_eq!(
            identity(
                r#"<b><a href="https://wx.invalid">#[alias_first]</a></b>#[ · <code>member_tag</code>]"#,
                "undefined",
                "ac",
                "TestRoom",
                "wxid_abc123",
                "wxid_abc123"
            ),
            r#"<b><a href="https://wx.invalid">ac</a></b>"#
        );
    }
}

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
    let best = [alias, member, name]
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SenderLabel {
    pub(crate) prefix: String,
    /// True when the label is the 1-on-1 fallback self tag emitted while
    /// `CONTACT_MESSAGE_GROUP` is empty (so peer messages have no header).
    /// Consecutive-sender collapsing must never strip this tag (Issue #95).
    pub(crate) is_fallback_self_tag: bool,
}

pub(crate) fn fallback_self_label(
    template: &str,
    room: bool,
    official: bool,
    own: bool,
    sender: &str,
) -> Option<SenderLabel> {
    if !template.trim().is_empty() {
        return None;
    }
    if !room && !official && own {
        let escaped = escape_html(sender.trim());
        let label = if escaped.is_empty() {
            bridge_core::i18n_text(bridge_core::is_default_language_en(), "我", "Me").to_string()
        } else {
            escaped
        };
        Some(SenderLabel {
            prefix: format!(r#"<a href="{SENDER_LINK_URL}">{label}</a>"#),
            is_fallback_self_tag: true,
        })
    } else {
        Some(SenderLabel::default())
    }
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
        self.sender_label_with_meta(room, official, own, sender, topic, sender_id)
            .await
            .prefix
    }

    pub(crate) async fn sender_label_with_meta(
        &self,
        room: bool,
        official: bool,
        own: bool,
        sender: &str,
        topic: &str,
        sender_id: &str,
    ) -> SenderLabel {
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
        if let Some(fallback) = fallback_self_label(&template, room, official, own, raw_sender) {
            return fallback;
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
            bridge_core::i18n_text(
                bridge_core::is_default_language_en(),
                "服务通知",
                "Service Notifications",
            )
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

        SenderLabel {
            prefix: identity(
                &template,
                &escape_html(resolved_name),
                &escape_html(effective_alias),
                &escape_html(topic),
                &escape_html(resolved_member),
                &escape_html(sender_id),
            ),
            is_fallback_self_tag: false,
        }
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

    #[test]
    fn private_chat_fallback_self_tag_never_collapses_on_bidirectional_switch() {
        use bridge_core::TelegramSenderStreak;
        use std::time::Duration;

        let simulate = |contact_tpl: &str| -> Vec<String> {
            let streak = TelegramSenderStreak::new(Duration::from_secs(300));
            let day = (2026, 12, 15);
            let seq = [
                ("wxid_me", true, "我", "A1", 1_000),
                ("wxid_me", true, "我", "A2", 2_000),
                ("wxid_me", true, "我", "A3", 3_000),
                ("wxid_peer", false, "张三", "B1", 4_000),
                ("wxid_peer", false, "张三", "B2", 5_000),
                ("wxid_peer", false, "张三", "B3", 6_000),
                ("wxid_me", true, "我", "A4", 7_000),
            ];
            let mut rendered = Vec::new();
            for (sid, own, name, text, ts) in seq {
                let lbl = if let Some(fb) = fallback_self_label(contact_tpl, false, false, own, name)
                {
                    fb
                } else {
                    SenderLabel {
                        prefix: identity(contact_tpl, &escape_html(name), "", "", "", sid),
                        is_fallback_self_tag: false,
                    }
                };
                let switch_prefix = if contact_tpl.trim().is_empty() && !own && lbl.prefix.is_empty()
                {
                    format!(r#"<a href="{SENDER_LINK_URL}">{}</a>"#, escape_html(name))
                } else {
                    String::new()
                };
                let mut switched_peer = false;
                let visible_prefix = if !switch_prefix.is_empty()
                    && streak.last_was_self_fallback(-500, None)
                {
                    switched_peer = true;
                    switch_prefix.as_str()
                } else if !lbl.prefix.is_empty()
                    && streak.should_collapse_at(-500, None, sid, &lbl.prefix, false, true, ts, day)
                {
                    ""
                } else {
                    lbl.prefix.as_str()
                };
                rendered.push(body("#[identity]#[br]#[body]", visible_prefix, text, name));
                if switched_peer {
                    streak.record_at_with_self_fallback(-500, None, sid, &switch_prefix, false, ts, day);
                } else if lbl.prefix.is_empty() {
                    streak.reset(-500, None);
                } else {
                    streak.record_at_with_self_fallback(
                        -500,
                        None,
                        sid,
                        &lbl.prefix,
                        lbl.is_fallback_self_tag,
                        ts,
                        day,
                    );
                }
            }
            rendered
        };

        // Default empty CONTACT_MESSAGE_GROUP: consecutive self messages collapse cleanly under
        // `me_tag`, and the very next peer message (`B1`) displays `peer_tag` so `B1..B3` never
        // appear to belong to `self`, then `A4` re-establishes `me_tag` on switch back.
        let default_out = simulate("");
        let me_tag = format!(r#"<a href="{SENDER_LINK_URL}">我</a>"#);
        let peer_tag = format!(r#"<a href="{SENDER_LINK_URL}">张三</a>"#);
        assert_eq!(
            default_out,
            vec![
                format!("{me_tag}\nA1"),
                "A2".to_string(),
                "A3".to_string(),
                format!("{peer_tag}\nB1"),
                "B2".to_string(),
                "B3".to_string(),
                format!("{me_tag}\nA4"),
            ]
        );

        // Explicit non-empty CONTACT_MESSAGE_GROUP collapses both sides symmetrically and tags B1 & A4 on switch.
        let custom_out = simulate(r#"<a href="https://wx.invalid">#[name]</a>"#);
        assert_eq!(
            custom_out,
            vec![
                format!("{me_tag}\nA1"),
                "A2".to_string(),
                "A3".to_string(),
                format!("{peer_tag}\nB1"),
                "B2".to_string(),
                "B3".to_string(),
                format!("{me_tag}\nA4"),
            ]
        );
    }
}

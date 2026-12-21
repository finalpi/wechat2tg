use super::*;

impl Bridge {
    /// Exact `origin/v6` `/group` rich management panel (`renderGroupPanel` / `handleGroupPanelCommand`).
    pub(crate) async fn show_group_panel_card(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        edit_msg_id: Option<i64>,
        status_banner: Option<&str>,
    ) {
        let edit_ref = edit_msg_id.map(|id| telegram::CardMessageRef::regular(chat_id, id));
        self.show_group_panel_card_ref(chat_id, topic_id, edit_ref.as_ref(), status_banner)
            .await;
    }

    pub(crate) async fn show_group_panel_card_ref(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        edit_ref: Option<&telegram::CardMessageRef>,
        status_banner: Option<&str>,
    ) {
        let en = self.is_en().await;
        let Some(self_wxid) = self.active_wxid().await else {
            let _ = self
                .tg
                .send_message(
                    chat_id,
                    if en {
                        "Please log in to WeChat first."
                    } else {
                        "请先登录微信"
                    },
                    &SendOptions {
                        topic_id,
                        ..Default::default()
                    },
                )
                .await;
            return;
        };
        let Ok(Some(b)) = self.store.get_binding_by_tg(chat_id, topic_id).await else {
            let _ = self
                .tg
                .send_message(
                    chat_id,
                    if en {
                        "Please run /group inside a bound WeChat group or friend chat (use /creategroup to create a new group)."
                    } else {
                        "请在已绑定的微信群或好友聊天中使用 /group（创建新群请使用 /creategroup）。"
                    },
                    &SendOptions {
                        topic_id,
                        ..Default::default()
                    },
                )
                .await;
            return;
        };

        let menu = self.open_group_session(&self_wxid, &b).await;
        let compat = self.compatible_display(chat_id).await || !self.cfg.rich_messages_enabled;
        let sep = if en { ": " } else { "：" };
        if b.is_room {
            let room = self.store.get_room(&b.wxid).await.ok().flatten();
            let members = self
                .store
                .list_room_members(&b.wxid)
                .await
                .unwrap_or_default();
            let live = self.wx.get_chatroom_meta(&self_wxid, &b.wxid).await.ok();
            let my_nick = members
                .iter()
                .find(|m| m.wxid == self_wxid)
                .map(|m| m.display_name.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or(if en {
                    "Default WeChat nickname"
                } else {
                    "默认微信昵称"
                });
            let actual_name = live
                .as_ref()
                .map(|m| m.name.trim())
                .filter(|s| !s.is_empty())
                .or_else(|| room.as_ref().map(|r| r.name.trim()))
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    let t = b.title.trim();
                    (!t.is_empty()).then_some(t)
                })
                .unwrap_or(if en { "Unnamed Group" } else { "未命名群聊" });
            let remark_raw = room
                .as_ref()
                .map(|r| r.remark.trim())
                .filter(|s| !s.is_empty());
            let display_title = remark_raw.unwrap_or(actual_name);
            let remark = remark_raw.unwrap_or(if en { "Not set" } else { "未设置" });
            if let Some(ref meta) = live
                && !meta.owner_wxid.trim().is_empty()
            {
                let _ = self
                    .store
                    .set_kv(&format!("room-owner:{}", b.wxid), meta.owner_wxid.trim())
                    .await;
            }
            let cached_owner = self
                .store
                .get_kv(&format!("room-owner:{}", b.wxid))
                .await
                .ok()
                .flatten();
            let is_cached_owner = cached_owner.as_deref() == Some(self_wxid.as_str());
            let live_owner_known = live
                .as_ref()
                .is_some_and(|m| !m.owner_wxid.trim().is_empty());
            let is_admin = live.as_ref().is_some_and(|m| m.is_admin)
                || (!live_owner_known && is_cached_owner);
            let role = match live.as_ref() {
                Some(m) if m.owner_wxid == self_wxid => {
                    if en { "Group Owner" } else { "群主" }
                }
                Some(m) if m.is_admin => {
                    if en { "Group Admin" } else { "群管理员" }
                }
                Some(m) if m.owner_wxid.trim().is_empty() && is_cached_owner => {
                    if en { "Group Owner" } else { "群主" }
                }
                None if is_cached_owner => {
                    if en { "Group Owner" } else { "群主" }
                }
                _ => {
                    if en { "Member" } else { "普通成员" }
                }
            };

            let panel_suffix = if en {
                "Group Management"
            } else {
                "微信群管理"
            };
            let mut sections = vec![format!(
                "<b>{} · {panel_suffix}</b>",
                escape_html(display_title)
            )];
            if let Some(banner) = status_banner
                && !banner.trim().is_empty()
            {
                sections.push(format!("<blockquote>{banner}</blockquote>"));
            }
            let lbl_name = if en { "Group name" } else { "群实际名称" };
            let lbl_remark = if en { "Group remark" } else { "群备注" };
            let lbl_nick = if en { "My group nickname" } else { "我的群昵称" };
            let lbl_role = if en { "My role" } else { "我的身份" };
            let lbl_ann = if en { "Announcement" } else { "群公告" };
            let lbl_wxid = if en { "WeChat group ID" } else { "微信群 ID" };
            let mut meta_lines = vec![
                format!("{lbl_name}{sep}<code>{}</code>", escape_html(actual_name)),
                format!("{lbl_remark}{sep}<code>{}</code>", escape_html(remark)),
                format!("{lbl_nick}{sep}<code>{}</code>", escape_html(my_nick)),
                format!("{lbl_role}{sep}<code>{role}</code>"),
            ];
            let mut table_rows = vec![
                RichTableRow::raw(lbl_name, format!("<code>{}</code>", escape_html(actual_name))),
                RichTableRow::raw(lbl_remark, format!("<code>{}</code>", escape_html(remark))),
                RichTableRow::raw(lbl_nick, format!("<code>{}</code>", escape_html(my_nick))),
                RichTableRow::raw(lbl_role, format!("<code>{role}</code>")),
            ];
            if let Some(meta) = &live {
                let raw_ann = meta.announcement.trim();
                if !raw_ann.is_empty() {
                    let preview: String = raw_ann.chars().take(120).collect();
                    let suffix = if raw_ann.chars().count() > 120 { "…" } else { "" };
                    meta_lines.push(format!("{lbl_ann}{sep}{}{suffix}", escape_html(&preview)));
                    table_rows.push(RichTableRow::plain(lbl_ann, format!("{preview}{suffix}")));
                }
            }
            meta_lines.push(format!("{lbl_wxid}{sep}<code>{}</code>", escape_html(&b.wxid)));
            table_rows.push(RichTableRow::raw(
                lbl_wxid,
                format!("<code>{}</code>", escape_html(&b.wxid)),
            ));
            sections.push(meta_lines.join("\n"));
            let no_live_note = if en {
                "Could not fetch live group permissions. Tap Refresh to try again."
            } else {
                "未能读取最新群权限，请刷新后再试。"
            };
            if live.is_none() {
                sections.push(no_live_note.into());
            }
            let footer_note = if is_admin {
                if en {
                    "You are a group owner/admin and can edit the group name and announcement. All members can @ mention, edit remark/nickname, or invite friends."
                } else {
                    "你是群主/管理员，可修改群名和群公告；所有成员均可 @ 成员、改群备注/群昵称或邀请好友进群。"
                }
            } else if en {
                "Only group owners or admins can edit the group name and announcement. You can still @ mention, edit remark/nickname, or invite friends."
            } else {
                "改群名和群公告仅限群主或群管理员操作；你仍可 @ 成员、改群备注/群昵称或邀请好友进群。"
            };
            sections.push(format!("<i>{footer_note}</i>"));
            let html = sections.join("\n\n");
            let mut rich_html = build_rich_table_card_html(
                &table_rows,
                Some(&format!("{display_title} · {panel_suffix}")),
                live.is_none().then_some(no_live_note),
                Some(footer_note),
                None,
            );
            if let Some(banner) = status_banner
                && !banner.trim().is_empty()
            {
                rich_html = format!("<blockquote>{}</blockquote>\n{rich_html}", banner.replace('\n', "<br>"));
            }
            let mut rows = vec![
                vec![
                    InlineButton::callback(
                        if en { "👥 Mention Members" } else { "👥 点选 @ 群成员" },
                        format!("gm:at:{menu}"),
                    ),
                    InlineButton::callback(
                        if en { "➕ Invite Friends" } else { "➕ 邀请好友进群" },
                        format!("gm:invite:{menu}"),
                    ),
                ],
                vec![
                    InlineButton::callback(
                        if en { "✏️ Edit Group Remark" } else { "✏️ 改群备注" },
                        format!("gm:remark:{menu}"),
                    ),
                    InlineButton::callback(
                        if en { "🪪 My Group Nickname" } else { "🪪 改我的群昵称" },
                        format!("gm:nick:{menu}"),
                    ),
                ],
            ];
            if is_admin {
                rows.push(vec![
                    InlineButton::callback(
                        if en { "🏷 Rename Group" } else { "🏷 改群实际名称" },
                        format!("gm:rename:{menu}"),
                    ),
                    InlineButton::callback(
                        if en { "📢 Edit Announcement" } else { "📢 改群公告" },
                        format!("gm:announce:{menu}"),
                    ),
                ]);
            }
            rows.push(vec![
                InlineButton::callback(
                    if en { "🔄 Refresh" } else { "🔄 刷新信息" },
                    format!("gm:refresh:{menu}"),
                ),
                InlineButton::callback(
                    if en { "🚪 Quit Group" } else { "🚪 退出群聊" },
                    format!("gm:quit:{menu}"),
                )
                .with_style("danger"),
            ]);
            let kb = InlineKeyboardMarkup { rows };
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    chat_id,
                    &html,
                    Some(&rich_html),
                    None,
                    edit_ref,
                    &SendOptions {
                        topic_id,
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
        } else {
            let contact = self.store.get_contact(&b.wxid).await.ok().flatten();
            let is_blocked_friend = b.wxid == self_wxid
                || is_system_wechat_id(&b.wxid)
                || b.wxid.starts_with("gh_")
                || b.wxid == "app"
                || b.wxid.ends_with("@app")
                || b.wxid.ends_with("@chatroom")
                || b.wxid.ends_with("@im.chatroom")
                || contact.as_ref().is_some_and(|v| {
                    !v.wxid.ends_with("@openim")
                        && is_official_verify_flag(v.verify_flag) == Some(true)
                });
            if is_blocked_friend {
                let _ = self
                    .tg
                    .send_message(
                        chat_id,
                        if en {
                            "Management panel is not supported in this chat (use it in a bound WeChat group or friend chat)."
                        } else {
                            "当前聊天不支持群管理面板（请在已绑定的微信群或普通好友聊天中使用）。"
                        },
                        &SendOptions {
                            topic_id,
                            ..Default::default()
                        },
                    )
                    .await;
                return;
            }
            let display_name = contact
                .as_ref()
                .map(|c| c.display_name().to_string())
                .unwrap_or_else(|| b.title.clone());
            let remark = contact
                .as_ref()
                .map(|c| c.remark.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or(if en { "Not set" } else { "未设置" });
            let friend_suffix = if en {
                "Friend Management"
            } else {
                "好友管理"
            };
            let lbl_remark = if en { "Current remark" } else { "当前备注" };
            let lbl_wxid = if en { "WeChat ID" } else { "微信 ID" };
            let mut sections = vec![format!(
                "<b>{} · {friend_suffix}</b>",
                escape_html(&display_name)
            )];
            if let Some(banner) = status_banner
                && !banner.trim().is_empty()
            {
                sections.push(format!("<blockquote>{banner}</blockquote>"));
            }
            sections.push(
                [
                    format!("{lbl_remark}{sep}<code>{}</code>", escape_html(remark)),
                    format!("{lbl_wxid}{sep}<code>{}</code>", escape_html(&b.wxid)),
                ]
                .join("\n"),
            );
            let friend_footer = if en {
                "Use the buttons below to edit this friend's remark or delete the friend after confirmation."
            } else {
                "点击下方按钮可修改好友备注，或在二次确认后删除该微信好友。"
            };
            sections.push(format!("<i>{friend_footer}</i>"));
            let html = sections.join("\n\n");
            let friend_rows = vec![
                RichTableRow::raw(lbl_remark, format!("<code>{}</code>", escape_html(remark))),
                RichTableRow::raw(lbl_wxid, format!("<code>{}</code>", escape_html(&b.wxid))),
            ];
            let mut rich_html = build_rich_table_card_html(
                &friend_rows,
                Some(&format!("{display_name} · {friend_suffix}")),
                None,
                Some(friend_footer),
                None,
            );
            if let Some(banner) = status_banner
                && !banner.trim().is_empty()
            {
                rich_html = format!("<blockquote>{}</blockquote>\n{rich_html}", banner.replace('\n', "<br>"));
            }
            let kb = InlineKeyboardMarkup::single_row(vec![
                InlineButton::callback(
                    if en { "✏️ Edit Remark" } else { "✏️ 修改好友备注" },
                    format!("gm:fremark:{menu}"),
                ),
                InlineButton::callback(
                    if en { "🗑 Delete Friend" } else { "🗑 删除好友" },
                    format!("df:{menu}"),
                )
                .with_style("danger"),
            ]);
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    chat_id,
                    &html,
                    Some(&rich_html),
                    None,
                    edit_ref,
                    &SendOptions {
                        topic_id,
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
        }
    }

}


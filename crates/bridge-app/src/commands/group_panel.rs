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
        let Some(self_wxid) = self.active_wxid().await else {
            let en = self.is_en().await;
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
                    "请在已绑定的微信群或好友聊天中使用 /group（创建新群请使用 /creategroup）。",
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
                .unwrap_or("默认微信昵称");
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
                .unwrap_or("未命名群聊");
            let remark = room
                .as_ref()
                .map(|r| r.remark.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("未设置");
            let display_title = if remark != "未设置" {
                remark
            } else {
                actual_name
            };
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
                Some(m) if m.owner_wxid == self_wxid => "群主",
                Some(m) if m.is_admin => "群管理员",
                Some(m) if m.owner_wxid.trim().is_empty() && is_cached_owner => "群主",
                None if is_cached_owner => "群主",
                _ => "普通成员",
            };

            let mut sections = vec![format!(
                "<b>{} · 微信群管理</b>",
                escape_html(display_title)
            )];
            if let Some(banner) = status_banner
                && !banner.trim().is_empty()
            {
                sections.push(format!("<blockquote>{banner}</blockquote>"));
            }
            let mut meta_lines = vec![
                format!("群实际名称：<code>{}</code>", escape_html(actual_name)),
                format!("群备注：<code>{}</code>", escape_html(remark)),
                format!("我的群昵称：<code>{}</code>", escape_html(my_nick)),
                format!("我的身份：<code>{role}</code>"),
            ];
            let mut table_rows = vec![
                RichTableRow::raw("群实际名称", format!("<code>{}</code>", escape_html(actual_name))),
                RichTableRow::raw("群备注", format!("<code>{}</code>", escape_html(remark))),
                RichTableRow::raw("我的群昵称", format!("<code>{}</code>", escape_html(my_nick))),
                RichTableRow::raw("我的身份", format!("<code>{role}</code>")),
            ];
            if let Some(meta) = &live {
                let raw_ann = meta.announcement.trim();
                if !raw_ann.is_empty() {
                    let preview: String = raw_ann.chars().take(120).collect();
                    let suffix = if raw_ann.chars().count() > 120 { "…" } else { "" };
                    meta_lines.push(format!("群公告：{}{suffix}", escape_html(&preview)));
                    table_rows.push(RichTableRow::plain("群公告", format!("{preview}{suffix}")));
                }
            }
            meta_lines.push(format!("微信群 ID：<code>{}</code>", escape_html(&b.wxid)));
            table_rows.push(RichTableRow::raw(
                "微信群 ID",
                format!("<code>{}</code>", escape_html(&b.wxid)),
            ));
            sections.push(meta_lines.join("\n"));
            if live.is_none() {
                sections.push("未能读取最新群权限，请刷新后再试。".into());
            }
            let footer_note = if is_admin {
                "你是群主/管理员，可修改群名和群公告；所有成员均可 @ 成员、改群备注/群昵称或邀请好友进群。"
            } else {
                "改群名和群公告仅限群主或群管理员操作；你仍可 @ 成员、改群备注/群昵称或邀请好友进群。"
            };
            sections.push(format!("<i>{footer_note}</i>"));
            let html = sections.join("\n\n");
            let mut rich_html = build_rich_table_card_html(
                &table_rows,
                Some(&format!("{display_title} · 微信群管理")),
                live.is_none().then_some("未能读取最新群权限，请刷新后再试。"),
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
                    InlineButton::callback("👥 点选 @ 群成员", format!("gm:at:{menu}")),
                    InlineButton::callback("➕ 邀请好友进群", format!("gm:invite:{menu}")),
                ],
                vec![
                    InlineButton::callback("✏️ 改群备注", format!("gm:remark:{menu}")),
                    InlineButton::callback("🪪 改我的群昵称", format!("gm:nick:{menu}")),
                ],
            ];
            if is_admin {
                rows.push(vec![
                    InlineButton::callback("🏷 改群实际名称", format!("gm:rename:{menu}")),
                    InlineButton::callback("📢 改群公告", format!("gm:announce:{menu}")),
                ]);
            }
            rows.push(vec![
                InlineButton::callback("🔄 刷新信息", format!("gm:refresh:{menu}")),
                InlineButton::callback("🚪 退出群聊", format!("gm:quit:{menu}"))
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
                        "当前聊天不支持群管理面板（请在已绑定的微信群或普通好友聊天中使用）。",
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
                .unwrap_or("未设置");
            let mut sections = vec![format!("<b>{} · 好友管理</b>", escape_html(&display_name))];
            if let Some(banner) = status_banner
                && !banner.trim().is_empty()
            {
                sections.push(format!("<blockquote>{banner}</blockquote>"));
            }
            sections.push(
                [
                    format!("当前备注：<code>{}</code>", escape_html(remark)),
                    format!("微信 ID：<code>{}</code>", escape_html(&b.wxid)),
                ]
                .join("\n"),
            );
            let friend_footer = "点击下方按钮可修改好友备注，或在二次确认后删除该微信好友。";
            sections.push(format!("<i>{friend_footer}</i>"));
            let html = sections.join("\n\n");
            let friend_rows = vec![
                RichTableRow::raw("当前备注", format!("<code>{}</code>", escape_html(remark))),
                RichTableRow::raw("微信 ID", format!("<code>{}</code>", escape_html(&b.wxid))),
            ];
            let mut rich_html = build_rich_table_card_html(
                &friend_rows,
                Some(&format!("{display_name} · 好友管理")),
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
                InlineButton::callback("✏️ 修改好友备注", format!("gm:fremark:{menu}")),
                InlineButton::callback("🗑 删除好友", format!("df:{menu}")).with_style("danger"),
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


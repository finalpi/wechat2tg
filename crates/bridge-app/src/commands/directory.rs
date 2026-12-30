use super::*;

impl Bridge {
    /// Exact `origin/v6` paginated directory card (`/user`, `/official`, `/room`, `/contacts`, `/members`, `/info`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn show_directory_page(
        &self,
        chat_id: i64,
        user_id: i64,
        topic_id: Option<i64>,
        kind: DirectoryKind,
        query: &str,
        page: usize,
        edit_msg_id: Option<i64>,
        compatibility: bool,
        room_id: Option<String>,
        bound_name: Option<String>,
        parent_token: Option<String>,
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

        let q = query.trim();
        let q_lower = q.to_ascii_lowercase();
        let mut notice: Option<String> = None;
        let items: Vec<DirectoryItem> = match kind {
            DirectoryKind::Gm => {
                let Some(rid) = room_id.as_deref() else {
                    return;
                };
                let mut members = self
                    .store
                    .list_room_members(rid)
                    .await
                    .unwrap_or_default();
                if members.is_empty()
                    && let Ok((fetched, _)) = self
                        .wx
                        .get_chatroom_members_with_avatars(&self_wxid, rid)
                        .await
                    && !fetched.is_empty()
                {
                    let _ = self.store.upsert_room_members(&fetched).await;
                    members = fetched;
                }
                let room = self.store.get_room(rid).await.ok().flatten();
                let room_label = room
                    .as_ref()
                    .map(|r| r.display_name().to_string())
                    .or_else(|| bound_name.clone())
                    .unwrap_or_else(|| rid.to_string());
                notice = Some(format!("{room_label}\n{rid}"));
                let mut out = Vec::with_capacity(members.len());
                for m in members {
                    let contact = self.store.get_contact(&m.wxid).await.ok().flatten();
                    let remark_str = contact
                        .as_ref()
                        .map(|c| c.remark.trim())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("");
                    let best_label = if !m.display_name.trim().is_empty() {
                        m.display_name.trim().to_string()
                    } else if !remark_str.is_empty() {
                        remark_str.to_string()
                    } else if !m.nickname.trim().is_empty() {
                        m.nickname.trim().to_string()
                    } else if let Some(c) = contact.as_ref() {
                        c.display_name().to_string()
                    } else {
                        m.wxid.clone()
                    };
                    let avatar_url = contact
                        .as_ref()
                        .map(|c| c.avatar_url.clone())
                        .unwrap_or_default();
                    let matched = q_lower.is_empty()
                        || m.wxid.to_ascii_lowercase().contains(&q_lower)
                        || bridge_core::matches_directory_query(&best_label, q)
                        || bridge_core::matches_directory_query(&m.nickname, q)
                        || bridge_core::matches_directory_query(&m.display_name, q)
                        || (!remark_str.is_empty()
                            && bridge_core::matches_directory_query(remark_str, q));
                    if matched {
                        out.push(DirectoryItem {
                            remark: best_label,
                            action: m.wxid,
                            avatar_url,
                        });
                    }
                }
                out
            }
            DirectoryKind::Ro | DirectoryKind::Gr => {
                let rooms = self
                    .store
                    .list_rooms((!q.is_empty()).then_some(q), 50000)
                    .await
                    .unwrap_or_default();
                rooms
                    .into_iter()
                    .map(|r| DirectoryItem {
                        remark: r.display_name().to_string(),
                        action: r.chatroom_id,
                        avatar_url: r.avatar_url,
                    })
                    .collect()
            }
            DirectoryKind::Us | DirectoryKind::Of | DirectoryKind::Ct => {
                let all = self
                    .store
                    .list_contacts((!q.is_empty()).then_some(q), 50000)
                    .await
                    .unwrap_or_default();
                let self_wxid = self.active_wxid().await;
                let mut unknown_count = 0usize;
                let mut filtered = Vec::new();
                for c in all {
                    if c.wxid.ends_with("@chatroom")
                        || c.wxid.ends_with("@im.chatroom")
                        || self_wxid.as_deref() == Some(c.wxid.as_str())
                    {
                        continue;
                    }
                    let official = if c.wxid.ends_with("@openim") {
                        Some(false)
                    } else {
                        is_official_verify_flag(c.verify_flag)
                    };
                    match (kind, official) {
                        (DirectoryKind::Of, Some(true)) => filtered.push(DirectoryItem {
                            remark: c.display_name().to_string(),
                            action: c.wxid,
                            avatar_url: c.avatar_url,
                        }),
                        (DirectoryKind::Us | DirectoryKind::Ct, Some(false)) => {
                            filtered.push(DirectoryItem {
                                remark: c.display_name().to_string(),
                                action: c.wxid,
                                avatar_url: c.avatar_url,
                            })
                        }
                        (_, None) => unknown_count += 1,
                        _ => {}
                    }
                }
                if unknown_count > 0 {
                    let en = self.is_en().await;
                    notice = Some(if en {
                        format!("{unknown_count} contacts have pending profile details; run /sync to update.")
                    } else {
                        format!("另有 {unknown_count} 条联系人资料待补齐，可发送 /sync 同步后查看。")
                    });
                }
                filtered
            }
        };

        let scope = DirectoryScope {
            chat_id,
            user_id,
            thread_id: topic_id,
            account_id: self.active_wxid().await,
        };
        let in_group = chat_id < 0;
        let en = self.is_en().await;
        let compatibility = compatibility || self.is_compat_mode(chat_id).await;
        let view = self.interactions.lock().await.render_directory(
            scope,
            kind,
            q,
            page,
            in_group,
            &items,
            notice.as_deref(),
            room_id,
            bound_name,
            parent_token,
            compatibility,
            en,
        );

        let send_opts = SendOptions {
            topic_id,
            reply_markup: Some(if compatibility {
                view.reply_markup.clone()
            } else {
                view.rich_reply_markup.clone()
            }),
            ..Default::default()
        };

        if !compatibility {
            let rich_res = if let Some(mid) = edit_msg_id {
                self.tg
                    .edit_rich_payload(chat_id, mid, &view.rich_message, &send_opts)
                    .await
                    .map(|_| mid)
            } else {
                self.tg
                    .send_rich_payload(chat_id, &view.rich_message, &send_opts)
                    .await
                    .map(|m| m.message_id)
            };
            match rich_res {
                Ok(_) => return,
                Err(ref err) if telegram::is_not_modified_err(err) => return,
                Err(ref err) if telegram::is_rich_rejected_err(err) => {
                    self.tg.reject_rich(chat_id);
                }
                Err(ref err) if telegram::is_uneditable_err(err) => {
                    // Only resend + delete old message on explicit uneditable transitions (e.g. photo -> rich).
                    if let Some(old_mid) = edit_msg_id {
                        match self
                            .tg
                            .send_rich_payload(chat_id, &view.rich_message, &send_opts)
                            .await
                        {
                            Ok(_) => {
                                let _ = self.tg.delete_message(chat_id, old_mid).await;
                                return;
                            }
                            Err(ref err) if telegram::is_rich_rejected_err(err) => {
                                self.tg.reject_rich(chat_id);
                            }
                            Err(_) => return,
                        }
                    } else {
                        return;
                    }
                }
                Err(_) => return,
            }
        }

        let compat_opts = SendOptions {
            topic_id,
            reply_markup: Some(view.reply_markup),
            ..Default::default()
        };
        if let Ok(new_mid) = self
            .tg
            .deliver_rich_card(chat_id, &view.html, None, None, edit_msg_id, &compat_opts, true)
            .await
            && let Some(old_mid) = edit_msg_id
            && new_mid != old_mid
        {
            let _ = self.tg.delete_message(chat_id, old_mid).await;
        }
    }

    /// Exact `origin/v6` read-only contact/member profile card (`showContactDetails`) with avatar photo.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn show_contact_detail_card(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        wxid: &str,
        bound_name: Option<&str>,
        group_nickname: Option<&str>,
        back_token: Option<&str>,
        edit_msg_id: Option<i64>,
    ) {
        let en = self.is_en().await;
        let mut contact = self.store.get_contact(wxid).await.ok().flatten();
        let was_stored_contact = contact.is_some();
        let profile = if let Some(self_wxid) = self.active_wxid().await {
            self.wx.get_contact_profile(&self_wxid, wxid).await.ok().flatten()
        } else {
            None
        };
        if contact
            .as_ref()
            .map(|c| c.avatar_url.trim().is_empty())
            .unwrap_or(true)
            && let Some(self_wxid) = self.active_wxid().await
            && let Ok((contacts, _)) = self
                .wx
                .get_contact_details(&self_wxid, &[wxid.to_string()])
                .await
            && let Some(fresh) = contacts.into_iter().next()
        {
            // Only update already-stored address-book contacts; viewing a non-friend
            // group member via `/members` must never insert them into `contacts`.
            if was_stored_contact {
                let _ = self.store.upsert_contact(&fresh).await;
            }
            contact = Some(fresh);
        }
        let nickname = contact
            .as_ref()
            .map(|c| c.nickname.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| profile.as_ref().map(|p| p.nickname.trim().to_string()).filter(|s| !s.is_empty()))
            .unwrap_or_default();
        let remark = contact
            .as_ref()
            .map(|c| c.remark.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| profile.as_ref().map(|p| p.remark.trim().to_string()).filter(|s| !s.is_empty()))
            .unwrap_or_default();
        let alias = contact
            .as_ref()
            .map(|c| c.alias.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| profile.as_ref().map(|p| p.alias.trim().to_string()).filter(|s| !s.is_empty()))
            .unwrap_or_default();
        let is_wecom = wxid.ends_with("@openim");
        let title = if !remark.is_empty() {
            remark.clone()
        } else if let Some(gn) = group_nickname.filter(|s| !s.trim().is_empty()) {
            gn.trim().to_string()
        } else if !nickname.is_empty() {
            nickname.clone()
        } else if let Some(bn) = bound_name.filter(|s| !s.trim().is_empty()) {
            bn.trim().to_string()
        } else {
            wxid.to_string()
        };

        let subtitle = if is_wecom {
            Some(if en { "WeCom" } else { "企业微信" })
        } else {
            None
        };

        let mut rows: Vec<RichTableRow> = Vec::new();
        let header_html = if let Some(sub) = subtitle {
            format!("<b>{}</b> · <i>{}</i>", escape_html(&title), escape_html(sub))
        } else {
            format!("<b>{}</b>", escape_html(&title))
        };
        let sep = if en { ": " } else { "：" };
        let mut field_lines: Vec<String> = Vec::new();

        if let Some(gn) = group_nickname.filter(|s| !s.trim().is_empty() && s.trim() != title) {
            let lbl = if en { "Name in group" } else { "群内名称" };
            rows.push(RichTableRow::plain(lbl, gn.trim()));
            field_lines.push(format!("{lbl}{sep}{}", escape_html(gn.trim())));
        }
        if let Some(bn) = bound_name.filter(|s| {
            !s.trim().is_empty()
                && s.trim() != title
                && s.trim() != wxid
                && s.trim() != nickname
                && s.trim() != remark
        }) {
            let lbl = if en { "Binding name" } else { "绑定名称" };
            rows.push(RichTableRow::plain(lbl, bn.trim()));
            field_lines.push(format!("{lbl}{sep}{}", escape_html(bn.trim())));
        }
        if !nickname.is_empty()
            && nickname != title
            && group_nickname.map(str::trim) != Some(nickname.as_str())
        {
            let lbl = if en { "Nickname" } else { "昵称" };
            rows.push(RichTableRow::plain(lbl, &nickname));
            field_lines.push(format!("{lbl}{sep}{}", escape_html(&nickname)));
        }
        if !remark.is_empty() && remark != title {
            let lbl = if en { "Remark" } else { "备注" };
            rows.push(RichTableRow::plain(lbl, &remark));
            field_lines.push(format!("{lbl}{sep}{}", escape_html(&remark)));
        }
        if !alias.is_empty() {
            let lbl = if en { "WeChat username" } else { "微信号" };
            rows.push(RichTableRow::raw(
                lbl,
                format!("<code>{}</code>", escape_html(&alias)),
            ));
            field_lines.push(format!("{lbl}{sep}<code>{}</code>", escape_html(&alias)));
        }
        if let Some(ref p) = profile {
            let sex_str = match p.sex {
                1 => Some(if en { "Male" } else { "男" }),
                2 => Some(if en { "Female" } else { "女" }),
                _ => None,
            };
            if let Some(sx) = sex_str {
                let lbl = if en { "Gender" } else { "性别" };
                rows.push(RichTableRow::plain(lbl, sx));
                field_lines.push(format!("{lbl}{sep}{}", escape_html(sx)));
            }
            if !p.region.trim().is_empty() {
                let lbl = if en { "Region" } else { "地区" };
                rows.push(RichTableRow::plain(lbl, p.region.trim()));
                field_lines.push(format!("{lbl}{sep}{}", escape_html(p.region.trim())));
            }
            if !p.signature.trim().is_empty() {
                let lbl = if en { "Signature" } else { "个性签名" };
                rows.push(RichTableRow::raw(
                    lbl,
                    format!("<i>{}</i>", escape_html(p.signature.trim())),
                ));
                field_lines.push(format!("{lbl}{sep}<i>{}</i>", escape_html(p.signature.trim())));
            }
            if !p.description.trim().is_empty() {
                let lbl = if en { "Description" } else { "描述" };
                rows.push(RichTableRow::raw(
                    lbl,
                    format!("<i>{}</i>", escape_html(p.description.trim())),
                ));
                field_lines.push(format!(
                    "{lbl}{sep}<i>{}</i>",
                    escape_html(p.description.trim())
                ));
            }
        }
        let wxid_lbl = if en { "WeChat ID" } else { "微信 ID" };
        rows.push(RichTableRow::raw(
            wxid_lbl,
            format!("<code>{}</code>", escape_html(wxid)),
        ));
        let wxid_html = format!("{wxid_lbl}{sep}<code>{}</code>", escape_html(wxid));

        let avatar_url = contact
            .as_ref()
            .map(|c| c.avatar_url.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                profile
                    .as_ref()
                    .map(|p| p.avatar_url.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_default();
        let raw_avatar = if !avatar_url.is_empty() {
            let hi_res = large_wechat_avatar_url(&avatar_url);
            match self.wx.download_url_bytes(&hi_res).await {
                Ok(b) if !b.is_empty() => Some(b),
                _ => self
                    .wx
                    .download_url_bytes(&avatar_url)
                    .await
                    .ok()
                    .filter(|b| !b.is_empty()),
            }
        } else {
            None
        };
        let avatar_jpeg = raw_avatar
            .as_ref()
            .map(|b| prepare_group_avatar_jpeg(b).unwrap_or_else(|_| b.clone()));
        let banner_jpeg = raw_avatar
            .as_ref()
            .and_then(|b| prepare_profile_header_banner_jpeg(b).ok());

        let mut sections = vec![header_html];
        if !field_lines.is_empty() {
            sections.push(field_lines.join("\n"));
        }
        sections.push(wxid_html);
        let html = sections.join("\n\n");
        let reply_markup = back_token.map(|tok| {
            InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                if en { "‹ Back to list" } else { "‹ 返回列表" },
                format!("dl:{tok}:b"),
            )])
        });
        let opts = SendOptions {
            topic_id,
            reply_markup,
            ..Default::default()
        };

        let compatible = self.is_compat_mode(chat_id).await;
        if let Some(photo_bytes) = avatar_jpeg {
            if !compatible && !self.tg.is_rich_rejected(chat_id) {
                let rich_bytes = banner_jpeg.unwrap_or_else(|| photo_bytes.clone());
                let rich_with_photo = build_rich_table_card_html(
                    &rows,
                    Some(&title),
                    subtitle,
                    None,
                    Some("img_profile"),
                );
                let attach = RichMediaAttachment {
                    id: "profile".into(),
                    file_name: "avatar.jpg".into(),
                    bytes: rich_bytes,
                };
                match self
                    .tg
                    .send_rich_message(chat_id, &rich_with_photo, &[attach], &opts)
                    .await
                {
                    Ok(_) => {
                        if let Some(old_mid) = edit_msg_id {
                            let _ = self.tg.delete_message(chat_id, old_mid).await;
                        }
                        return;
                    }
                    Err(ref err) if telegram::is_rich_rejected_err(err) => {
                        self.tg.reject_rich(chat_id);
                    }
                    Err(_) => {}
                }
            }
            let caption_fits = bridge_core::visible_utf16_len(&html) <= 1024;
            if caption_fits {
                if self
                    .tg
                    .send_photo(chat_id, "avatar.jpg", photo_bytes, Some(&html), &opts)
                    .await
                    .is_ok()
                {
                    if let Some(old_mid) = edit_msg_id {
                        let _ = self.tg.delete_message(chat_id, old_mid).await;
                    }
                    return;
                }
            } else {
                let photo_only_opts = SendOptions {
                    topic_id,
                    ..Default::default()
                };
                let _ = self
                    .tg
                    .send_photo(
                        chat_id,
                        "avatar.jpg",
                        photo_bytes,
                        Some(&format!("<b>{}</b>", escape_html(&title))),
                        &photo_only_opts,
                    )
                    .await;
                if self
                    .tg
                    .send_message(chat_id, &html, &opts)
                    .await
                    .is_ok()
                {
                    if let Some(old_mid) = edit_msg_id {
                        let _ = self.tg.delete_message(chat_id, old_mid).await;
                    }
                    return;
                }
            }
        }

        let rich_html = build_rich_table_card_html(&rows, Some(&title), subtitle, None, None);
        let _ = self
            .tg
            .deliver_rich_card(
                chat_id,
                &html,
                Some(&rich_html),
                None,
                edit_msg_id,
                &opts,
                compatible,
            )
            .await;
    }

    /// Handles all `dl:<token>:...` directory pagination and selection callbacks.
    pub(crate) async fn handle_directory_callback(&self, cb: &TgCallbackQuery, data: &str) {
        let Some(m) = cb.message.as_ref() else {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        };
        let scope = DirectoryScope {
            chat_id: m.chat.id,
            user_id: cb.from.id,
            thread_id: m.message_thread_id,
            account_id: self.active_wxid().await,
        };
        let resolved = self
            .interactions
            .lock()
            .await
            .resolve_directory(&scope, data);
        let Some(res) = resolved else {
            let en = self.is_en().await;
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "This list has expired. Please run /user, /room, /official, /contacts, or /members again."
                    } else {
                        "该列表已过期，请重新发送 /user、/room、/official、/contacts 或 /members。"
                    }),
                    true,
                )
                .await;
            return;
        };
        let _ = self.tg.answer_callback_query(&cb.id, None, false).await;

        match res {
            DirectoryResolution::Page { state, page } => {
                self.show_directory_page(
                    m.chat.id,
                    cb.from.id,
                    m.message_thread_id,
                    state.kind,
                    &state.query,
                    page,
                    Some(m.message_id),
                    state.compatibility,
                    state.room_id,
                    state.bound_name,
                    state.parent_token,
                )
                .await;
            }
            DirectoryResolution::Home { state } => {
                self.show_directory_page(
                    m.chat.id,
                    cb.from.id,
                    m.message_thread_id,
                    state.kind,
                    &state.query,
                    1,
                    Some(m.message_id),
                    state.compatibility,
                    state.room_id,
                    state.bound_name,
                    state.parent_token,
                )
                .await;
            }
            DirectoryResolution::All { state } => {
                self.show_directory_page(
                    m.chat.id,
                    cb.from.id,
                    m.message_thread_id,
                    state.kind,
                    "",
                    1,
                    Some(m.message_id),
                    state.compatibility,
                    state.room_id,
                    state.bound_name,
                    state.parent_token,
                )
                .await;
            }
            DirectoryResolution::Back { state } => {
                self.show_directory_page(
                    m.chat.id,
                    cb.from.id,
                    m.message_thread_id,
                    state.kind,
                    &state.query,
                    state.page,
                    Some(m.message_id),
                    state.compatibility,
                    state.room_id,
                    state.bound_name,
                    state.parent_token,
                )
                .await;
            }
            DirectoryResolution::Compat { state } => {
                self.show_directory_page(
                    m.chat.id,
                    cb.from.id,
                    m.message_thread_id,
                    state.kind,
                    &state.query,
                    state.page,
                    Some(m.message_id),
                    true,
                    state.room_id,
                    state.bound_name,
                    state.parent_token,
                )
                .await;
            }
            DirectoryResolution::Select { state, item } => match state.kind {
                DirectoryKind::Gr => {
                    self.show_directory_page(
                        m.chat.id,
                        cb.from.id,
                        m.message_thread_id,
                        DirectoryKind::Gm,
                        "",
                        1,
                        Some(m.message_id),
                        state.compatibility,
                        Some(item.action),
                        Some(item.remark),
                        Some(state.token),
                    )
                    .await;
                }
                DirectoryKind::Ct | DirectoryKind::Gm => {
                    let gn = (state.kind == DirectoryKind::Gm).then_some(item.remark.as_str());
                    self.show_contact_detail_card(
                        m.chat.id,
                        m.message_thread_id,
                        &item.action,
                        None,
                        gn,
                        Some(&state.token),
                        Some(m.message_id),
                    )
                    .await;
                }
                DirectoryKind::Us | DirectoryKind::Of | DirectoryKind::Ro => {
                    let is_room = state.kind == DirectoryKind::Ro;
                    let _route_guard = self.group_create_lock.write().await;
                    let en = self.is_en().await;
                    let live = self.interactions.lock().await.directories.contains_key(&state.token);
                    if !live {
                        let _ = self
                            .tg
                            .send_message(
                                m.chat.id,
                                if en {
                                    "This list has expired. Please select again."
                                } else {
                                    "原列表已失效，请重新选择。"
                                },
                                &SendOptions {
                                    topic_id: m.message_thread_id,
                                    ..Default::default()
                                },
                            )
                            .await;
                        return;
                    }
                    let back_kb = InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                        if en { "‹ Back to list" } else { "‹ 返回列表" },
                        format!("dl:{}:b", state.token),
                    )]);
                    let reply_opts = SendOptions {
                        topic_id: m.message_thread_id,
                        reply_markup: Some(back_kb),
                        ..Default::default()
                    };

                    if m.chat.id < 0 {
                        let is_managed_forum_general = m.message_thread_id.is_none()
                            && (m.chat.is_forum == Some(true)
                                || self
                                    .store
                                    .managed_forum_ids()
                                    .await
                                    .map(|ids| ids.contains(&m.chat.id))
                                    .unwrap_or(false));
                        if is_managed_forum_general {
                            let _ = self
                                .tg
                                .send_message(
                                    m.chat.id,
                                    if en {
                                        "Please bind inside the target group or a specific topic."
                                    } else {
                                        "请在目标群或具体话题内绑定。"
                                    },
                                    &reply_opts,
                                )
                                .await;
                            return;
                        }
                        let binding = Binding {
                            wxid: item.action.clone(),
                            tg_chat_id: m.chat.id,
                            tg_topic_id: m.message_thread_id,
                            title: item.remark.clone(),
                            is_room,
                            enabled: true,
                            forward_others: false,
                            avatar_hash: String::new(),
                            updated_at: Utc::now().timestamp(),
                        };
                        let html = match self
                            .bind_route_preserving_directory(&binding, Some(&state.token))
                            .await
                        {
                            Ok(()) => {
                                let (title, avatar_url) = self
                                    .resolve_fresh_conversation_meta(&binding.wxid, is_room)
                                    .await;
                                let sync_title = if !title.trim().is_empty() {
                                    title
                                } else {
                                    item.remark.clone()
                                };
                                let sync_avatar = if !avatar_url.trim().is_empty() {
                                    avatar_url
                                } else {
                                    item.avatar_url.clone()
                                };
                                self.sync_telegram_binding_metadata_opts(
                                    &binding,
                                    &sync_title,
                                    &sync_avatar,
                                    false,
                                    true,
                                )
                                .await;
                                if en {
                                    format!(
                                        "<b>✅ Binding successful</b>\n\nBound this chat to <b>{}</b> (<code>{}</code>).",
                                        escape_html(&item.remark),
                                        escape_html(&item.action)
                                    )
                                } else {
                                    format!(
                                        "<b>✅ 绑定成功</b>\n\n已将当前会话绑定至 <b>{}</b>（<code>{}</code>）。",
                                        escape_html(&item.remark),
                                        escape_html(&item.action)
                                    )
                                }
                            }
                            Err(e) => {
                                if en {
                                    format!("<b>❌ Bind failed</b>\n\n{}", escape_html(&e.to_string()))
                                } else {
                                    format!("<b>❌ 绑定失败</b>\n\n{}", escape_html(&e.to_string()))
                                }
                            }
                        };
                        let rh = html_to_rich_html(&html);
                        let compat = self.is_compat_mode(m.chat.id).await;
                        let _ = self
                            .tg
                            .deliver_rich_card(
                                m.chat.id,
                                &html,
                                Some(&rh),
                                None,
                                Some(m.message_id),
                                &reply_opts,
                                compat,
                            )
                            .await;
                    } else {
                        // In private chat: check existing binding or create Telegram group / official topic.
                        let en = self.is_en().await;
                        let compat = self.is_compat_mode(m.chat.id).await;
                        let back_btn = InlineButton::callback(
                            if en { "‹ Back to list" } else { "‹ 返回列表" },
                            format!("dl:{}:b", state.token),
                        );
                        if let Ok(Some(existing)) = self.store.get_binding_by_wxid(&item.action).await {
                            let jump_url = self
                                .build_chat_jump_url(existing.tg_chat_id, existing.tg_topic_id)
                                .await;
                            let loc = match (existing.tg_topic_id, en) {
                                (Some(tid), true) => format!(
                                    "Group <code>{}</code> · Topic <code>#{}</code>",
                                    existing.tg_chat_id, tid
                                ),
                                (None, true) => format!("Group <code>{}</code>", existing.tg_chat_id),
                                (Some(tid), false) => format!(
                                    "群 <code>{}</code> · 话题 <code>#{}</code>",
                                    existing.tg_chat_id, tid
                                ),
                                (None, false) => format!("群 <code>{}</code>", existing.tg_chat_id),
                            };
                            let html = if en {
                                format!(
                                    "<b>Already Bound</b>\n\n<b>{}</b> (<code>{}</code>) is already bound to {}.",
                                    escape_html(&item.remark),
                                    escape_html(&item.action),
                                    loc
                                )
                            } else {
                                format!(
                                    "<b>已存在绑定</b>\n\n<b>{}</b>（<code>{}</code>）已绑定到 {}。",
                                    escape_html(&item.remark),
                                    escape_html(&item.action),
                                    loc
                                )
                            };
                            let mut kb_rows = Vec::new();
                            if let Some(url) = jump_url {
                                kb_rows.push(vec![
                                    InlineButton::url(
                                        if en { "🚀 Open group" } else { "🚀 打开群组" },
                                        url,
                                    )
                                    .with_style("primary"),
                                ]);
                            }
                            kb_rows.push(vec![back_btn]);
                            let rh = html_to_rich_html(&html);
                            let _ = self
                                .tg
                                .deliver_rich_card(
                                    m.chat.id,
                                    &html,
                                    Some(&rh),
                                    None,
                                    Some(m.message_id),
                                    &SendOptions {
                                        topic_id: m.message_thread_id,
                                        reply_markup: Some(InlineKeyboardMarkup { rows: kb_rows }),
                                        ..Default::default()
                                    },
                                    compat,
                                )
                                .await;
                            return;
                        }
                        let rt_cfg = self.runtime_cfg.read().await.clone();
                        // Apply configured `CREATE_CONTACT_NAME` / `CREATE_ROOM_NAME` templates
                        // consistently with auto-creation and `/sync` (`v6:TelegramGroupOperateService`).
                        let (fmt_title, avatar_url) = self
                            .resolve_fresh_conversation_meta(&item.action, is_room)
                            .await;
                        let target_title = if !fmt_title.trim().is_empty() {
                            fmt_title
                        } else {
                            item.remark.clone()
                        };
                        if let Some(category) = self.forum_for(
                            state.kind == DirectoryKind::Of, is_room, &rt_cfg.forum_topics_mode,
                        ) {
                            let res = self.new_topic(category, &target_title, &item.action).await;
                            let mut kb_rows = Vec::new();
                            let html = match res {
                                Ok((fid, tid)) => {
                                    if self.bind_route(&Binding {
                                        wxid: item.action.clone(),
                                        tg_chat_id: fid,
                                        tg_topic_id: Some(tid),
                                        title: target_title.clone(),
                                        is_room,
                                        enabled: true,
                                        forward_others: false,
                                        avatar_hash: String::new(),
                                        updated_at: Utc::now().timestamp(),
                                    }).await.is_err() {
                                        let _ = self.tg.send_message(m.chat.id, if en { "Topic created, but saving binding failed. Please verify the binding." } else { "话题已创建，但保存绑定失败，请先核对绑定。" }, &reply_opts).await;
                                        return;
                                    }
                                    if state.kind == DirectoryKind::Of {
                                        let _ = self.store.upsert_official_topic(&item.action, fid, tid, &target_title).await;
                                    }
                                    if let Some(url) = self.build_chat_jump_url(fid, Some(tid)).await {
                                        kb_rows.push(vec![
                                            InlineButton::url(
                                                if en { "🚀 Open group" } else { "🚀 打开群组" },
                                                url,
                                            )
                                            .with_style("primary"),
                                        ]);
                                    }
                                    if en {
                                        format!(
                                            "<b>Group created</b>\n\n<b>{}</b> (<code>{}</code>) → Topic <code>#{}</code>",
                                            escape_html(&item.remark),
                                            escape_html(&item.action),
                                            tid
                                        )
                                    } else {
                                        format!(
                                            "<b>创建群组成功</b>\n\n<b>{}</b>（<code>{}</code>）→ 话题 <code>#{}</code>",
                                            escape_html(&item.remark),
                                            escape_html(&item.action),
                                            tid
                                        )
                                    }
                                }
                                Err(e) => if en {
                                    format!("<b>❌ Failed to create topic</b>\n\n{}", escape_html(&e.to_string()))
                                } else {
                                    format!("<b>❌ 创建话题失败</b>\n\n{}", escape_html(&e.to_string()))
                                },
                            };
                            kb_rows.push(vec![back_btn]);
                            let rh = html_to_rich_html(&html);
                            let _ = self
                                .tg
                                .deliver_rich_card(
                                    m.chat.id,
                                    &html,
                                    Some(&rh),
                                    None,
                                    Some(m.message_id),
                                    &SendOptions {
                                        topic_id: m.message_thread_id,
                                        reply_markup: Some(InlineKeyboardMarkup { rows: kb_rows }),
                                        ..Default::default()
                                    },
                                    compat,
                                )
                                .await;
                            return;
                        }
                        let mut kb_rows = Vec::new();
                        let html = match &self.user_mtproto {
                            Some(u) if u.is_authorized().await => {
                                match u
                                    .create_bound_group(
                                        &target_title,
                                        self.owner_id(),
                                        self.bot_id,
                                        self.bot_username.as_deref(),
                                    )
                                    .await
                                {
                                    Ok(chat_id) => {
                                        let binding = Binding {
                                            wxid: item.action.clone(),
                                            tg_chat_id: chat_id,
                                            tg_topic_id: None,
                                            title: target_title.clone(),
                                            is_room,
                                            enabled: true,
                                            forward_others: false,
                                            avatar_hash: String::new(),
                                            updated_at: Utc::now().timestamp(),
                                        };
                                        if self.bind_route(&binding).await.is_err() {
                                            let _ = self.tg.send_message(m.chat.id, if en { "Group created, but saving binding failed. Please verify the binding." } else { "群组已创建，但保存绑定失败，请先核对绑定。" }, &reply_opts).await;
                                            return;
                                        }
                                        // Place into WeChat folder immediately (matching origin/v6 TelegramGroupOperateService).
                                        if self.cfg.auto_organize_folder {
                                            let _ = u.add_chat_to_folder(chat_id).await;
                                        }
                                        // Sync full-res JPEG group avatar + cleanup notice without blocking the jump link.
                                        if self.cfg.auto_sync_group_meta {
                                            self.spawn_sync_group_avatar(
                                                u.clone(),
                                                binding,
                                                avatar_url,
                                            )
                                            .await;
                                        }
                                        if let Some(url) = self.build_chat_jump_url(chat_id, None).await {
                                            kb_rows.push(vec![
                                                InlineButton::url(
                                                    if en { "🚀 Open group" } else { "🚀 打开群组" },
                                                    url,
                                                )
                                                .with_style("primary"),
                                            ]);
                                        }
                                        if en {
                                            format!(
                                                "<b>Group created</b>\n\n<b>{}</b> (<code>{}</code>)",
                                                escape_html(&item.remark),
                                                escape_html(&item.action),
                                            )
                                        } else {
                                            format!(
                                                "<b>创建群组成功</b>\n\n<b>{}</b>（<code>{}</code>）",
                                                escape_html(&item.remark),
                                                escape_html(&item.action),
                                            )
                                        }
                                    }
                                    Err(e) => {
                                        if en {
                                            format!(
                                                "<b>❌ Failed to create Telegram group</b>\n\n{}",
                                                escape_html(&e.to_string())
                                            )
                                        } else {
                                            format!(
                                                "<b>❌ 创建 Telegram 群失败</b>\n\n{}",
                                                escape_html(&e.to_string())
                                            )
                                        }
                                    }
                                }
                            }
                            _ => if en {
                                "Please log in to your Telegram user account (/tglogin) first, or run /user or /room inside the target Telegram group to bind."
                            } else {
                                "请先登录 User MTProto 账号（/tglogin），或在目标 Telegram 群内直接发送 /user / /room 进行绑定。"
                            }
                            .into(),
                        };
                        kb_rows.push(vec![back_btn]);
                        let rh = html_to_rich_html(&html);
                        let _ = self
                            .tg
                            .deliver_rich_card(
                                m.chat.id,
                                &html,
                                Some(&rh),
                                None,
                                Some(m.message_id),
                                &SendOptions {
                                    topic_id: m.message_thread_id,
                                    reply_markup: Some(InlineKeyboardMarkup { rows: kb_rows }),
                                    ..Default::default()
                                },
                                compat,
                            )
                            .await;
                    }
                }
            },
        }
    }

}


use crate::bridge::Bridge;
#[path = "extra_commands.rs"]
pub(crate) mod extra;
#[path = "collection.rs"]
pub(crate) mod collection;
#[path = "group_sessions.rs"]
pub(crate) mod group_sessions;
#[path = "command_guard.rs"]
pub(crate) mod guard;
#[path = "welcome.rs"]
pub(crate) mod welcome;
#[path = "moment_photos.rs"]
mod moment_photos;
use crate::interactions::{
    DirectoryItem, DirectoryKind, DirectoryResolution, DirectoryScope, OrphanEntry,
    OrphanScanSession, PendingCallbackAction, PendingTextPrompt, render_forward_status_card,
    render_receive_status_card, render_settings_card,
};
use bridge_core::{
    Binding, BlacklistEntry, RichTableRow, build_rich_table_card_html, escape_html,
    html_to_rich_html, is_official_verify_flag,
};
use bridge_media::{
    large_wechat_avatar_url, prepare_group_avatar_jpeg, prepare_profile_header_banner_jpeg,
};
use chrono::Utc;
use std::sync::Arc;
use telegram::{
    InlineButton, InlineKeyboardMarkup, RichMediaAttachment, SendOptions, TgCallbackQuery,
    TgMessage, set_bot_ui_emoji_enabled,
};

impl Bridge {
    /// Builds a clickable Telegram jump link (`https://t.me/c/<id>/<topic>` for forum topics,
    /// or `exportChatInviteLink` for dedicated groups) matching `origin/v6:selectDirectoryItem`.
    pub(crate) async fn build_chat_jump_url(
        &self,
        tg_chat_id: i64,
        tg_topic_id: Option<i64>,
    ) -> Option<String> {
        if let Some(tid) = tg_topic_id {
            let raw = tg_chat_id.to_string();
            let stripped = raw.strip_prefix("-100").unwrap_or_else(|| raw.trim_start_matches('-'));
            return Some(format!("https://t.me/c/{stripped}/{tid}"));
        }
        if let Ok(link) = self.tg.export_chat_invite_link(tg_chat_id).await
            && !link.trim().is_empty()
        {
            return Some(link);
        }
        let raw = tg_chat_id.to_string();
        if let Some(stripped) = raw.strip_prefix("-100") {
            return Some(format!("https://t.me/c/{stripped}/1"));
        }
        None
    }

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
                let mut unknown_count = 0usize;
                let mut filtered = Vec::new();
                for c in all {
                    if c.wxid.ends_with("@chatroom") || c.wxid.ends_with("@im.chatroom") {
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

    pub(crate) async fn is_compat_mode(&self, chat_id: i64) -> bool {
        self.compatible_display(chat_id).await
            || !self.cfg.rich_messages_enabled
            || self.tg.is_rich_rejected(chat_id)
    }

    pub(crate) async fn is_en(&self) -> bool {
        self.runtime_cfg.read().await.language.starts_with("en")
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
            let _ = self.store.upsert_contact(&fresh).await;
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
        let mut field_lines: Vec<String> = Vec::new();

        if let Some(gn) = group_nickname.filter(|s| !s.trim().is_empty() && s.trim() != title) {
            let lbl = if en { "Name in group" } else { "群内名称" };
            rows.push(RichTableRow::plain(lbl, gn.trim()));
            field_lines.push(format!("{lbl}：{}", escape_html(gn.trim())));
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
            field_lines.push(format!("{lbl}：{}", escape_html(bn.trim())));
        }
        if !nickname.is_empty()
            && nickname != title
            && group_nickname.map(str::trim) != Some(nickname.as_str())
        {
            let lbl = if en { "Nickname" } else { "昵称" };
            rows.push(RichTableRow::plain(lbl, &nickname));
            field_lines.push(format!("{lbl}：{}", escape_html(&nickname)));
        }
        if !remark.is_empty() && remark != title {
            let lbl = if en { "Remark" } else { "备注" };
            rows.push(RichTableRow::plain(lbl, &remark));
            field_lines.push(format!("{lbl}：{}", escape_html(&remark)));
        }
        if !alias.is_empty() {
            let lbl = if en { "WeChat username" } else { "微信号" };
            rows.push(RichTableRow::raw(
                lbl,
                format!("<code>{}</code>", escape_html(&alias)),
            ));
            field_lines.push(format!("{lbl}：<code>{}</code>", escape_html(&alias)));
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
                field_lines.push(format!("{lbl}：{}", escape_html(sx)));
            }
            if !p.region.trim().is_empty() {
                let lbl = if en { "Region" } else { "地区" };
                rows.push(RichTableRow::plain(lbl, p.region.trim()));
                field_lines.push(format!("{lbl}：{}", escape_html(p.region.trim())));
            }
            if !p.signature.trim().is_empty() {
                let lbl = if en { "Signature" } else { "个性签名" };
                rows.push(RichTableRow::raw(
                    lbl,
                    format!("<i>{}</i>", escape_html(p.signature.trim())),
                ));
                field_lines.push(format!("{lbl}：<i>{}</i>", escape_html(p.signature.trim())));
            }
            if !p.description.trim().is_empty() {
                let lbl = if en { "Description" } else { "描述" };
                rows.push(RichTableRow::raw(
                    lbl,
                    format!("<i>{}</i>", escape_html(p.description.trim())),
                ));
                field_lines.push(format!(
                    "{lbl}：<i>{}</i>",
                    escape_html(p.description.trim())
                ));
            }
        }
        let wxid_lbl = if en { "WeChat ID" } else { "微信 ID" };
        rows.push(RichTableRow::raw(
            wxid_lbl,
            format!("<code>{}</code>", escape_html(wxid)),
        ));
        let wxid_html = format!("{wxid_lbl}：<code>{}</code>", escape_html(wxid));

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
            if !compatible {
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
                                .send_message(m.chat.id, "请在目标群或具体话题内绑定。", &reply_opts)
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
                                let (title, avatar_url) =
                                    self.conversation_meta(&binding.wxid, is_room).await;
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
                            let loc = match existing.tg_topic_id {
                                Some(tid) => format!("群 <code>{}</code> · 话题 <code>#{}</code>", existing.tg_chat_id, tid),
                                None => format!("群 <code>{}</code>", existing.tg_chat_id),
                            };
                            let html = if en {
                                format!(
                                    "<b>Already Bound</b>\n\n<b>{}</b> (<code>{}</code>) is already bound.",
                                    escape_html(&item.remark),
                                    escape_html(&item.action),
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
                        let (fmt_title, avatar_url) =
                            self.conversation_meta(&item.action, is_room).await;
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
                                        let _ = self.tg.send_message(m.chat.id, "话题已创建，但保存绑定失败，请先核对绑定。", &reply_opts).await;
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
                                Err(e) => format!("<b>❌ 创建话题失败</b>\n\n{}", escape_html(&e.to_string())),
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

    /// Exact `origin/v6` `/forum` interactive mode card (`renderForumModeCard`).
    pub(crate) async fn render_forum_mode_card(&self) -> (String, String, InlineKeyboardMarkup) {
        let rt = self.runtime_cfg.read().await.clone();
        let env_locked = self.cfg.forum_override.is_some();
        let effective = self.cfg.forum_mode(&rt.forum_topics_mode);
        let effective_mode = effective.as_str();
        let bindings = self.store.list_bindings().await.unwrap_or_default();
        let topic_count = bindings.iter().filter(|b| b.tg_topic_id.is_some()).count();
        let legacy_count = bindings.iter().filter(|b| b.tg_topic_id.is_none()).count();
        let mut forum_ids=bindings.iter().filter_map(|b|b.tg_topic_id.map(|_|b.tg_chat_id)).collect::<std::collections::BTreeSet<_>>();
        if let Ok(Some(id))=self.store.get_official_forum_chat_id().await {forum_ids.insert(id);}
        for key in ["contact","room","official","unified"]{
            if let Ok(Some(raw))=self.store.get_kv(&format!("forum:{key}")).await && let Ok(id)=raw.parse::<i64>() {forum_ids.insert(id);}
        }
        let forum_count=forum_ids.len();
        let forum_labels=if forum_count==0 {"未创建".into()}else{forum_ids.into_iter().map(|v|v.to_string()).collect::<Vec<_>>().join(", ")};

        let mode_label = match effective_mode {
            "official_only" => "仅公众号/服务号话题（好友与群聊保持独立群）",
            "categorized" => "分类 3 大群（好友 / 群聊 / 公众号）",
            "unified" => "单一总群（全部收入 1 个群）",
            _ => "关闭（独立群模式 · 默认）",
        };
        let (mig_running, mig_progress) = {
            let inter = self.interactions.lock().await;
            (
                inter.forum_migration_cancel.is_some(),
                inter.forum_migration_progress.clone(),
            )
        };
        let mut rows = vec![
            RichTableRow::plain("当前模式", mode_label),
            RichTableRow::plain(
                "话题总群",
                format!("{forum_count} 个 · 已建 {topic_count} 个话题"),
            ),
            RichTableRow::plain("独立群组", format!("{legacy_count} 个")),
            RichTableRow::plain(
                "公众号消息",
                if rt.receive_public_account {
                    if rt.only_receive_official_notify {
                        "开启（仅通知消息）"
                    } else {
                        "开启"
                    }
                } else {
                    "关闭"
                },
            ),
            RichTableRow::raw(
                "Forum 群 ID",
                format!(
                    "<code>{}</code>",
                    forum_labels
                ),
            ),
        ];
        if mig_running {
            rows.push(RichTableRow::plain(
                "迁移任务",
                mig_progress.as_deref().unwrap_or("正在执行后台批量迁移…"),
            ));
        }
        let footer = if env_locked {
            "当前模式由环境变量 FORUM_TOPICS_MODE 锁定；如需在 Bot 内切换请清空该环境变量。"
        } else if mig_running {
            "批量迁移正在后台运行；如需变更模式，请先等待完成或点击停止。"
        } else {
            "切换后新会话按新模式创建。已有会话可在主人私聊中预览迁移。"
        };
        let rich_html = build_rich_table_card_html(
            &rows,
            Some("话题聚合模式（Forum Topics）"),
            Some(if mig_running {
                "迁移中"
            } else if effective_mode == "off" {
                "未开启"
            } else {
                "运行中"
            }),
            Some(footer),
            None,
        );
        let mut html_lines = vec!["<b>话题聚合模式（Forum Topics）</b>".to_string()];
        for r in &rows {
            let v = if r.raw_value_html {
                r.value.clone()
            } else {
                escape_html(&r.value)
            };
            html_lines.push(format!("{}：{v}", escape_html(&r.label)));
        }
        html_lines.push(format!("<i>{}</i>", escape_html(footer)));
        let html = html_lines.join("\n");

        let mark = |m: &str, label: &str| {
            if effective_mode == m {
                format!("✓ {label}")
            } else {
                label.to_string()
            }
        };
        let mut kb_rows: Vec<Vec<InlineButton>> = Vec::new();
        if !env_locked && !mig_running {
            kb_rows.push(vec![
                InlineButton::callback(mark("off", "独立群"), "fm:mode:off"),
                InlineButton::callback(mark("official_only", "仅公众号话题"), "fm:mode:official_only"),
            ]);
            kb_rows.push(vec![
                InlineButton::callback(mark("categorized", "分类 3 群"), "fm:mode:categorized"),
                InlineButton::callback(mark("unified", "单一总群"), "fm:mode:unified"),
            ]);
        }
        if mig_running {
            kb_rows.push(vec![
                InlineButton::callback("刷新进度", "fm:refresh"),
                InlineButton::callback("暂停迁移", "fm:cancel").with_style("danger"),
            ]);
        } else {
            if effective_mode != "off" && legacy_count > 0 {
                kb_rows.push(vec![
                    InlineButton::callback("📦 仅归档旧群（零风控推荐）", "fm:archive_only")
                        .with_style("primary"),
                ]);
                kb_rows.push(vec![
                    InlineButton::callback("🚀 同步最近50条 → 话题", "fm:migrate"),
                    InlineButton::callback("🚀 同步50条并归档", "fm:migrate_archive"),
                ]);
            }
            if topic_count > 0 {
                let mut t2g = InlineButton::callback("🔄 话题批量还原为独立群", "fm:migrate_t2g");
                if effective_mode == "off" {
                    t2g = t2g.with_style("primary");
                }
                kb_rows.push(vec![t2g]);
            }
            let mut done_btn = InlineButton::callback("完成", "fm:close");
            if effective_mode == "off" && topic_count == 0 {
                done_btn = done_btn.with_style("primary");
            }
            kb_rows.push(vec![
                InlineButton::callback("预览迁移", "fm:preview"),
                InlineButton::callback("刷新状态", "fm:refresh"),
                done_btn,
            ]);
        }
        (html, rich_html, InlineKeyboardMarkup { rows: kb_rows })
    }

    /// Exact `origin/v6` `/forum` or `/popout` card inside a bound forum topic (`renderTopicSwitchCard`).
    pub(crate) async fn render_topic_switch_card(
        &self,
        chat_id: i64,
        thread_id: i64,
    ) -> Option<(String, String, InlineKeyboardMarkup)> {
        self.render_topic_switch_card_with_note(chat_id, thread_id, None)
            .await
    }

    pub(crate) async fn render_topic_switch_card_with_note(
        &self,
        chat_id: i64,
        thread_id: i64,
        note_banner: Option<&str>,
    ) -> Option<(String, String, InlineKeyboardMarkup)> {
        let binding = self
            .store
            .get_binding_by_tg(chat_id, Some(thread_id))
            .await
            .ok()??;
        let display_name = if !binding.title.trim().is_empty() {
            binding.title.trim().to_string()
        } else {
            binding.wxid.clone()
        };
        let legacy_chat_id = self
            .store
            .get_kv(&format!("route:standalone:{}", binding.wxid))
            .await
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<Binding>(&raw).ok())
            .map(|b| b.tg_chat_id)
            .filter(|id| *id < 0);
        let legacy_chat_id = if legacy_chat_id.is_some() {
            legacy_chat_id
        } else {
            self.store
                .get_kv(&format!("legacy-group:{}", binding.wxid))
                .await
                .ok()
                .flatten()
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|id| *id < 0)
        };
        let legacy_link = match legacy_chat_id {
            Some(cid) => self.build_chat_jump_url(cid, None).await,
            None => None,
        };
        let has_legacy = legacy_chat_id.is_some();
        let prefer_standalone = self
            .store
            .get_kv(&format!("prefer-standalone:{}", binding.wxid))
            .await
            .ok()
            .flatten()
            .as_deref()
            == Some("1");
        let watermark_key = format!(
            "route-history-v2:{}:{}:{:?}",
            binding.wxid, binding.tg_chat_id, binding.tg_topic_id
        );
        let watermark_val = self
            .store
            .get_kv(&watermark_key)
            .await
            .ok()
            .flatten()
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|&n| n > 0);
        let watermark_text = match watermark_val {
            Some(id) => format!("已同步至消息 #{id}"),
            None if has_legacy => "未复制旧群历史（免存两份）".to_string(),
            None => "新会话".to_string(),
        };
        let rows = vec![
            RichTableRow::plain("当前会话", &display_name),
            RichTableRow::plain(
                "当前形态",
                if prefer_standalone {
                    "话题模式（已标记偏好独立群）"
                } else {
                    "话题模式"
                },
            ),
            RichTableRow::plain(
                "原独立群",
                if has_legacy {
                    if legacy_link.is_some() {
                        "已存在（可复用且支持直达）"
                    } else {
                        "已存在普通群（位于已归档列表，可复用）"
                    }
                } else {
                    "未创建（提取时自动新建）"
                },
            ),
            RichTableRow::plain("同步水位", watermark_text),
        ];
        let footer = if has_legacy {
            "提取为独立群会自动取消归档原群，同步默认仅搬运最近新增消息并附带原发送时间（防频控、零重复）；也可零复制直接切回。"
        } else {
            "提取为独立群会新建专属私人群组并同步本话题历史消息（附带原发送时间），与全局话题模式共存。"
        };
        let footer_owned = match note_banner.filter(|s| !s.trim().is_empty()) {
            Some(note) => format!("{note}\n{footer}"),
            None => footer.to_string(),
        };
        let rich_html = build_rich_table_card_html(
            &rows,
            Some("话题 ↔ 独立群切换"),
            Some(&display_name),
            Some(&footer_owned),
            None,
        );
        let mut html_lines = vec!["<b>话题 ↔ 独立群切换</b>".to_string()];
        if let Some(note) = note_banner.filter(|s| !s.trim().is_empty()) {
            html_lines.push(format!("<blockquote>{}</blockquote>", escape_html(note)));
        }
        for r in &rows {
            html_lines.push(format!("{}：{}", escape_html(&r.label), escape_html(&r.value)));
        }
        html_lines.push(escape_html(footer));
        let mut kb_rows = vec![vec![
            InlineButton::callback("提取为独立群（同步最近50条·带时间）", "fm:pop:sync")
                .with_style("primary"),
        ]];
        kb_rows.push(vec![InlineButton::callback(
            if has_legacy {
                "仅切回原群（零复制）"
            } else {
                "仅提取为独立群（零复制）"
            },
            "fm:pop:link",
        )]);
        if has_legacy {
            let mut legacy_row = vec![InlineButton::callback(
                "拉取原群最近50条",
                "fm:pull:g2t",
            )];
            if let Some(url) = legacy_link {
                legacy_row.push(InlineButton::url("打开原归档群历史", url));
            }
            kb_rows.push(legacy_row);
        } else if let Some(url) = legacy_link {
            kb_rows.push(vec![InlineButton::url("打开原归档群历史", url)]);
        }
        kb_rows.push(vec![InlineButton::callback("关闭", "fm:close")]);
        Some((
            html_lines.join("\n"),
            rich_html,
            InlineKeyboardMarkup { rows: kb_rows },
        ))
    }

    /// Exact `origin/v6` `/forum` or `/fold` card inside a bound standalone group (`renderStandaloneSwitchCard`).
    pub(crate) async fn render_standalone_switch_card(
        &self,
        chat_id: i64,
    ) -> Option<(String, String, InlineKeyboardMarkup)> {
        let binding = self.store.get_binding_by_tg(chat_id, None).await.ok()??;
        let display_name = if !binding.title.trim().is_empty() {
            binding.title.trim().to_string()
        } else {
            binding.wxid.clone()
        };
        let rt_mode = self.runtime_cfg.read().await.forum_topics_mode.clone();
        let mode = self.cfg.forum_mode(&rt_mode);
        let contact = self.store.get_contact(&binding.wxid).await.ok().flatten();
        let is_official = if binding.wxid == "app" || binding.wxid.ends_with("@app") {
            true
        } else if binding.wxid.ends_with("@chatroom")
            || binding.wxid.ends_with("@im.chatroom")
            || binding.wxid.ends_with("@openim")
        {
            false
        } else if let Some(flag) = contact
            .as_ref()
            .and_then(|c| is_official_verify_flag(c.verify_flag))
        {
            flag
        } else if let Some(wx) = self.active_wxid().await {
            self.is_official_account(&wx, &binding.wxid, false)
                .await
                .unwrap_or(false)
        } else {
            false
        };
        let is_room = binding.wxid.ends_with("@chatroom") || binding.wxid.ends_with("@im.chatroom");
        let target_cat = self.forum_for(is_official, is_room, &rt_mode);
        let can_fold = target_cat.is_some();
        let prefer_standalone = self
            .store
            .get_kv(&format!("prefer-standalone:{}", binding.wxid))
            .await
            .ok()
            .flatten()
            .as_deref()
            == Some("1");
        let mut existing_topic: Option<(i64, i64)> = None;
        let mut cats_to_check: Vec<&str> = Vec::new();
        if let Some(c) = target_cat {
            cats_to_check.push(c);
        }
        for c in ["unified", "room", "contact", "official"] {
            if !cats_to_check.contains(&c) {
                cats_to_check.push(c);
            }
        }
        for cat in cats_to_check {
            if let Ok(Some(raw)) = self
                .store
                .get_kv(&format!("route:{cat}:{}", binding.wxid))
                .await
                && let Ok(prev) = serde_json::from_str::<Binding>(&raw)
                && let Some(tid) = prev.tg_topic_id
            {
                existing_topic = Some((prev.tg_chat_id, tid));
                break;
            }
        }
        if existing_topic.is_none() {
            existing_topic = self
                .store
                .get_kv(&format!("forum-topic:{}", binding.wxid))
                .await
                .ok()
                .flatten()
                .and_then(|raw| {
                    let (f, t) = raw.split_once(':')?;
                    Some((f.parse::<i64>().ok()?, t.parse::<i64>().ok()?))
                });
        }
        let existing_topic_url = match existing_topic {
            Some((fid, tid)) => self.build_chat_jump_url(fid, Some(tid)).await,
            None => None,
        };
        let topic_status = match existing_topic {
            Some((_, tid)) => format!("已存在（#{tid}）"),
            None => "尚未创建".to_string(),
        };
        let mode_text = match mode.as_str() {
            "off" => "未开启（请先私聊 /forum 开启）",
            "official_only" => "仅公众号/服务号话题",
            "categorized" => "分类 3 大群",
            _ => "单一总群",
        };
        let rows = vec![
            RichTableRow::plain("当前会话", &display_name),
            RichTableRow::plain(
                "当前形态",
                if prefer_standalone {
                    "共存独立群（话题模式例外）"
                } else {
                    "独立群模式"
                },
            ),
            RichTableRow::plain("全局话题模式", mode_text),
            RichTableRow::plain("对应话题", &topic_status),
        ];
        let footer = if mode == "off" {
            "先在 Bot 私聊发送 /forum 开启话题聚合模式后，即可将本群收进话题。"
        } else if !can_fold {
            "当前为「仅公众号/服务号话题」模式，普通好友与群聊保持独立群；如需收进话题请先在私聊 /forum 切换为分类 3 群或单一总群。"
        } else {
            "推荐「零复制仅归档」（防频控、原群保留直达链接）；如需带上下文，可选「同步最近 50 条并附带原发送时间」。"
        };
        let rich_html = build_rich_table_card_html(
            &rows,
            Some("独立群 ↔ 话题切换"),
            Some(&display_name),
            Some(footer),
            None,
        );
        let mut html_lines = vec!["<b>独立群 ↔ 话题切换</b>".to_string()];
        for r in &rows {
            html_lines.push(format!("{}：{}", escape_html(&r.label), escape_html(&r.value)));
        }
        html_lines.push(escape_html(footer));
        let mut kb_rows = Vec::new();
        if can_fold {
            kb_rows.push(vec![
                InlineButton::callback("仅切入话题并归档（零复制推荐）", "fm:fold:link")
                    .with_style("primary"),
            ]);
            kb_rows.push(vec![InlineButton::callback(
                "收入话题并同步最近50条（带时间）",
                "fm:fold:sync",
            )]);
        }
        if let Some(url) = existing_topic_url {
            kb_rows.push(vec![InlineButton::url("打开对应话题", url)]);
        }
        kb_rows.push(vec![InlineButton::callback("关闭", "fm:close")]);
        Some((
            html_lines.join("\n"),
            rich_html,
            InlineKeyboardMarkup { rows: kb_rows },
        ))
    }

    pub(crate) async fn handle_forum_callback(self: &Arc<Self>, cb: &TgCallbackQuery, data: &str) {
        let Some(m) = cb.message.as_ref() else {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        };
        let action = data.strip_prefix("fm:").unwrap_or("");
        if action == "close" {
            let _ = self.tg.dismiss_rich_card(m, Some(cb.from.id), None).await;
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        let card_ref = m.card_ref(Some(cb.from.id));
        if action == "archive_only" {
            let rt_mode = self.runtime_cfg.read().await.forum_topics_mode.clone();
            let effective = self.cfg.forum_mode(&rt_mode);
            if effective == "off" {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("请先开启话题聚合模式"), true)
                    .await;
                return;
            }
            let Some(user) = self.user_mtproto.as_ref() else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("请先登录 Telegram 个人账号"), true)
                    .await;
                return;
            };
            if !user.is_authorized().await {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("请先登录 Telegram 个人账号"), true)
                    .await;
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("正在批量归档独立群…"), false)
                .await;
            let active_wx = self.active_wxid().await;
            let bindings = self.store.list_bindings().await.unwrap_or_default();
            let mut standalone_bindings: Vec<Binding> = Vec::new();
            for b in bindings {
                if b.tg_topic_id.is_some() || b.tg_chat_id >= 0 {
                    continue;
                }
                if self
                    .store
                    .get_kv(&format!("prefer-standalone:{}", b.wxid))
                    .await
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some("1")
                {
                    continue;
                }
                if effective == "official_only" {
                    // Never archive personal friends or WeChat groups when in official_only mode (`v6` parity).
                    if b.is_room || b.wxid.ends_with("@openim") {
                        continue;
                    }
                    let cached_flag = self
                        .store
                        .get_contact(&b.wxid)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|c| is_official_verify_flag(c.verify_flag));
                    let is_official = if b.wxid == "app" || b.wxid.ends_with("@app") {
                        true
                    } else if let Some(f) = cached_flag {
                        f
                    } else if let Some(ref wx) = active_wx {
                        self.is_official_account(wx, &b.wxid, false).await == Some(true)
                    } else {
                        false
                    };
                    if !is_official {
                        continue;
                    }
                }
                standalone_bindings.push(b);
            }
            let mut archived = 0usize;
            let mut failed = 0usize;
            for chunk in standalone_bindings.chunks(20) {
                let ids: Vec<i64> = chunk.iter().map(|b| b.tg_chat_id).collect();
                match user.archive_chats(&ids, true).await {
                    Ok(()) => {
                        // Retire the active standalone binding FIRST, then persist `route:standalone:{wxid}`
                        // AFTER `delete_binding` (because `delete_binding` clears `route:standalone:{wxid}`),
                        // keeping archived groups protected from `/orphans` and reusable by `/popout` & `/route`.
                        let _guard = self.group_create_lock.write().await;
                        for b in chunk {
                            if let Ok(Some(cur)) = self.store.get_binding_by_wxid(&b.wxid).await
                                && cur.tg_topic_id.is_none()
                                && cur.tg_chat_id == b.tg_chat_id
                            {
                                let snap_raw = serde_json::to_string(&cur).ok();
                                let _ = self.store.delete_binding(&b.wxid).await;
                                if let Some(raw) = snap_raw {
                                    let _ = self
                                        .store
                                        .set_kv(&format!("route:standalone:{}", b.wxid), &raw)
                                        .await;
                                }
                            }
                        }
                        archived += chunk.len();
                    }
                    Err(err) => {
                        let msg_str = err.to_string();
                        failed += chunk.len();
                        if msg_str.contains("FLOOD_WAIT") {
                            break;
                        }
                    }
                }
            }
            if archived > 0
                && let Some(ref wui) = self.webui_state
            {
                wui.publish_event(bridge_webui::WebUiEvent::Contacts);
            }
            let html = format!(
                "<b>📦 独立旧群归档完成</b>\n\n• 已归档：<b>{archived}</b> 个（保留全部聊天记录，未触发复制）{}",
                if failed > 0 {
                    format!("\n• 未完成 / 跳过：<b>{failed}</b> 个")
                } else {
                    String::new()
                }
            );
            let kb = InlineKeyboardMarkup::single_row(vec![
                InlineButton::callback("‹ 返回话题管理", "fm:refresh"),
                InlineButton::callback("关闭", "fm:close"),
            ]);
            let compat = self.is_compat_mode(m.chat.id).await;
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    None,
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        topic_id: m.message_thread_id,
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            return;
        }
        if matches!(action, "migrate" | "migrate_archive" | "migrate_t2g") {
            if cb.from.id != self.owner_id() {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("仅机器人主人可执行批量迁移"), true)
                    .await;
                return;
            }
            let Some(account) = self.active_wxid().await else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("请先登录微信"), true)
                    .await;
                return;
            };
            let rt_mode = self.runtime_cfg.read().await.forum_topics_mode.clone();
            let effective = self.cfg.forum_mode(&rt_mode);
            let target_fold = action != "migrate_t2g";
            let sync_hist = true;
            let archive_legacy = action == "migrate_archive";
            if target_fold && effective == "off" {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("请先开启话题聚合模式"), true)
                    .await;
                return;
            }
            let cancel_flag = {
                let mut inter = self.interactions.lock().await;
                if inter.forum_migration_cancel.is_some() {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("已有批量迁移任务正在运行"), true)
                        .await;
                    return;
                }
                let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                inter.forum_migration_cancel = Some(std::sync::Arc::clone(&flag));
                inter.forum_migration_progress = Some("正在准备迁移队列…".into());
                flag
            };
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("已启动后台批量迁移…"), false)
                .await;
            let b_bg = Arc::clone(self);
            let chat_id = m.chat.id;
            let thread_id = m.message_thread_id;
            let card_ref_bg = card_ref.clone();
            tokio::spawn(async move {
                let compat = b_bg.is_compat_mode(chat_id).await;
                let active_wx = b_bg.active_wxid().await;
                let bindings = b_bg.store.list_bindings().await.unwrap_or_default();
                let mut queue: Vec<Binding> = Vec::new();
                for b in bindings {
                    if target_fold {
                        if b.tg_topic_id.is_some() {
                            continue;
                        }
                        if b_bg
                            .store
                            .get_kv(&format!("prefer-standalone:{}", b.wxid))
                            .await
                            .ok()
                            .flatten()
                            .as_deref()
                            == Some("1")
                        {
                            continue;
                        }
                        let is_official = if b.wxid == "app" || b.wxid.ends_with("@app") {
                            Some(true)
                        } else if b.is_room || b.wxid.ends_with("@openim") {
                            Some(false)
                        } else {
                            let cached = b_bg
                                .store
                                .get_contact(&b.wxid)
                                .await
                                .ok()
                                .flatten()
                                .and_then(|c| is_official_verify_flag(c.verify_flag));
                            if cached.is_some() {
                                cached
                            } else if let Some(ref wx) = active_wx {
                                b_bg.is_official_account(wx, &b.wxid, false).await
                            } else {
                                None
                            }
                        };
                        if is_official.is_none() && effective != "unified" {
                            continue;
                        }
                        if b_bg
                            .forum_for(is_official.unwrap_or(false), b.is_room, &effective)
                            .is_some()
                        {
                            queue.push(b);
                        }
                    } else if b.tg_topic_id.is_some() {
                        queue.push(b);
                    }
                }
                let total = queue.len();
                let mut done = 0usize;
                let mut copied = 0usize;
                let mut failed = 0usize;
                let mut aborted = false;
                let cancel_kb = InlineKeyboardMarkup::single_row(vec![
                    InlineButton::callback("⏹ 停止迁移", "fm:cancel").with_style("danger"),
                ]);
                let _ = b_bg
                    .tg
                    .deliver_rich_card_ref(
                        chat_id,
                        &format!("<b>⏳ 正在批量迁移…</b>\n\n进度：0 / {total}"),
                        None,
                        None,
                        Some(&card_ref_bg),
                        &SendOptions {
                            topic_id: thread_id,
                            reply_markup: Some(cancel_kb.clone()),
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
                for (idx, item) in queue.into_iter().enumerate() {
                    if cancel_flag.load(std::sync::atomic::Ordering::SeqCst)
                        || b_bg.active_wxid().await.as_deref() != Some(account.as_str())
                    {
                        aborted = true;
                        break;
                    }
                    let moved = {
                        let _g = b_bg.group_create_lock.write().await;
                        b_bg.move_route_opts(item, target_fold, archive_legacy).await
                    };
                    match moved {
                        Ok(next_b) => {
                            done += 1;
                            if sync_hist && b_bg.copy_history(&next_b).await.is_ok() {
                                copied += 1;
                            }
                        }
                        Err(err) => {
                            failed += 1;
                            if err.to_string().contains("FLOOD_WAIT") {
                                aborted = true;
                                break;
                            }
                        }
                    }
                    if (idx + 1) % 3 == 0 || idx + 1 == total {
                        let progress_line = format!(
                            "进度：{} / {total}（成功 {done} · 失败 {failed}）",
                            idx + 1
                        );
                        b_bg.interactions.lock().await.forum_migration_progress =
                            Some(progress_line.clone());
                        let _ = b_bg
                            .tg
                            .deliver_rich_card_ref(
                                chat_id,
                                &format!("<b>⏳ 正在批量迁移…</b>\n\n{progress_line}"),
                                None,
                                None,
                                Some(&card_ref_bg),
                                &SendOptions {
                                    topic_id: thread_id,
                                    reply_markup: Some(cancel_kb.clone()),
                                    ..Default::default()
                                },
                                compat,
                            )
                            .await;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                }
                {
                    let mut inter = b_bg.interactions.lock().await;
                    inter.forum_migration_cancel = None;
                    inter.forum_migration_progress = None;
                }
                let summary = format!(
                    "<b>{}</b>\n\n• 计划处理：<b>{total}</b> 个\n• 已切换：<b>{done}</b> 个{}{}",
                    if aborted {
                        "⏹ 批量迁移已暂停 / 中止"
                    } else {
                        "✅ 批量迁移完成"
                    },
                    if sync_hist {
                        format!("\n• 已同步历史：<b>{copied}</b> 个")
                    } else {
                        String::new()
                    },
                    if failed > 0 {
                        format!("\n• 失败：<b>{failed}</b> 个")
                    } else {
                        String::new()
                    }
                );
                let _ = b_bg
                    .tg
                    .deliver_rich_card_ref(
                        chat_id,
                        &summary,
                        None,
                        None,
                        Some(&card_ref_bg),
                        &SendOptions {
                            topic_id: thread_id,
                            reply_markup: Some(InlineKeyboardMarkup::single_row(vec![
                                InlineButton::callback("‹ 返回话题管理", "fm:refresh"),
                                InlineButton::callback("关闭", "fm:close"),
                            ])),
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
            });
            return;
        }
        if action == "pull:g2t" {
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("正在拉取原群最近 50 条历史…"), false)
                .await;
            let note = match self.switch_route(m, true, "sync").await {
                Ok(report) => format!("✅ 历史同步完成：{report}"),
                Err(err) => format!("❌ 拉取失败：{err}"),
            };
            let compat = self.is_compat_mode(m.chat.id).await;
            if let Some(tid) = m.message_thread_id
                && let Some((html, rich_html, kb)) = self
                    .render_topic_switch_card_with_note(m.chat.id, tid, Some(&note))
                    .await
            {
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        m.chat.id,
                        &html,
                        Some(&rich_html),
                        None,
                        Some(&card_ref),
                        &SendOptions {
                            topic_id: m.message_thread_id,
                            reply_markup: Some(kb),
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
            } else {
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        m.chat.id,
                        &escape_html(&note),
                        None,
                        None,
                        Some(&card_ref),
                        &SendOptions {
                            topic_id: m.message_thread_id,
                            reply_markup: Some(InlineKeyboardMarkup::single_row(vec![
                                InlineButton::callback("关闭", "fm:close"),
                            ])),
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
            }
            return;
        }
        if matches!(action, "pop:sync" | "pop:link" | "fold:sync" | "fold:link") {
            let is_fold = action.starts_with("fold:");
            let sync_arg = if action.ends_with(":sync") { "sync" } else { "" };
            let toast = match action {
                "fold:sync" => "正在同步增量并收入话题…",
                "fold:link" => "正在切入话题并归档…",
                _ => "正在切换为独立群…",
            };
            let _ = self.tg.answer_callback_query(&cb.id, Some(toast), false).await;
            let binding_before = self
                .store
                .get_binding_by_tg(m.chat.id, m.message_thread_id)
                .await
                .ok()
                .flatten();
            let display_name = binding_before
                .as_ref()
                .map(|b| {
                    if !b.title.trim().is_empty() {
                        b.title.trim().to_string()
                    } else {
                        b.wxid.clone()
                    }
                })
                .unwrap_or_else(|| "当前会话".into());
            let wxid_opt = binding_before.as_ref().map(|b| b.wxid.clone());
            match self.switch_route(m, is_fold, sync_arg).await {
                Ok(report) => {
                    let jump_url = if let Some(wxid) = wxid_opt.as_deref()
                        && let Ok(Some(next_b)) = self.store.get_binding_by_wxid(wxid).await
                    {
                        self.build_chat_jump_url(next_b.tg_chat_id, next_b.tg_topic_id)
                            .await
                    } else {
                        None
                    };
                    let header = if is_fold {
                        format!("<b>已收入话题模式</b> · {}", escape_html(&display_name))
                    } else {
                        format!("<b>已提取为独立群</b> · {}", escape_html(&display_name))
                    };
                    let html = format!("{header}\n• {report}");
                    let mut kb_rows = Vec::new();
                    if let Some(url) = jump_url {
                        kb_rows.push(vec![InlineButton::url(
                            if is_fold { "打开对应话题" } else { "打开独立群" },
                            url,
                        )]);
                    }
                    kb_rows.push(vec![InlineButton::callback("关闭提示", "fm:close")]);
                    let compat = self.is_compat_mode(m.chat.id).await;
                    let _ = self
                        .tg
                        .deliver_rich_card_ref(
                            m.chat.id,
                            &html,
                            None,
                            None,
                            Some(&card_ref),
                            &SendOptions {
                                topic_id: m.message_thread_id,
                                reply_markup: Some(InlineKeyboardMarkup { rows: kb_rows }),
                                ..Default::default()
                            },
                            compat,
                        )
                        .await;
                }
                Err(err) => {
                    let html = if is_fold {
                        format!("❌ 收入话题失败：{}", escape_html(&err.to_string()))
                    } else {
                        format!("❌ 操作失败：{}", escape_html(&err.to_string()))
                    };
                    let compat = self.is_compat_mode(m.chat.id).await;
                    let _ = self
                        .tg
                        .deliver_rich_card_ref(
                            m.chat.id,
                            &html,
                            None,
                            None,
                            Some(&card_ref),
                            &SendOptions {
                                topic_id: m.message_thread_id,
                                reply_markup: Some(InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback("关闭", "fm:close"),
                                ])),
                                ..Default::default()
                            },
                            compat,
                        )
                        .await;
                }
            }
            return;
        }
        if action == "preview" || action.starts_with("apply:") {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            let card_ref = m.card_ref(Some(cb.from.id));
            let operation = match action.split_once(':') {
                None => "migrate".to_string(),
                Some((_, rest)) => match rest.split_once(':') {
                    Some(("sync", token)) => format!("migrate confirm sync#{token}"),
                    Some(("move", token)) => format!("migrate confirm#{token}"),
                    _ => return,
                },
            };
            let result = self.migrate_routes(m, &operation).await;
            let mut opts = SendOptions {
                topic_id: m.message_thread_id,
                ..Default::default()
            };
            if result.is_ok()
                && action == "preview"
                && let Some((token, _, _)) = &self.interactions.lock().await.forum_preview
            {
                opts.reply_markup = Some(InlineKeyboardMarkup {
                    rows: vec![
                        vec![
                            InlineButton::callback("确认仅迁移", format!("fm:apply:move:{token}"))
                                .with_style("primary"),
                            InlineButton::callback(
                                "确认迁移并同步历史",
                                format!("fm:apply:sync:{token}"),
                            ),
                        ],
                        vec![
                            InlineButton::callback("‹ 返回", "fm:refresh"),
                            InlineButton::callback("取消", "fm:cancel").with_style("danger"),
                        ],
                    ],
                });
            } else {
                opts.reply_markup = Some(InlineKeyboardMarkup::single_row(vec![
                    InlineButton::callback("‹ 返回话题管理", "fm:refresh"),
                    InlineButton::callback("关闭", "fm:close"),
                ]));
            }
            let text = result.unwrap_or_else(|err| escape_html(&err.to_string()));
            let compat = self.is_compat_mode(m.chat.id).await;
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &text,
                    None,
                    None,
                    Some(&card_ref),
                    &opts,
                    compat,
                )
                .await;
            return;
        }
        if action == "cancel" {
            let had_running = {
                let mut inter = self.interactions.lock().await;
                inter.forum_preview = None;
                if let Some(flag) = &inter.forum_migration_cancel {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    true
                } else {
                    false
                }
            };
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if had_running {
                        "已请求停止批量迁移…"
                    } else {
                        "已取消"
                    }),
                    false,
                )
                .await;
            if !had_running {
                let _ = self.tg.dismiss_rich_card(m, Some(cb.from.id), None).await;
            }
            return;
        }
        let card_ref = m.card_ref(Some(cb.from.id));
        let compat = self.is_compat_mode(m.chat.id).await;
        if action == "refresh" {
            let (html, rich_html, kb) = self.render_forum_mode_card().await;
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    Some(&rich_html),
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        topic_id: m.message_thread_id,
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            let _ = self.tg.answer_callback_query(&cb.id, Some("已刷新"), false).await;
            return;
        }
        if let Some(next_mode) = action.strip_prefix("mode:") {
            if !matches!(next_mode, "off" | "official_only" | "categorized" | "unified") {
                let _ = self.tg.answer_callback_query(&cb.id, Some("无效模式"), false).await;
                return;
            }
            if let Err(e) = self.change_forum_mode(next_mode).await {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(&e.to_string()), true)
                    .await;
                return;
            }
            let (html, rich_html, kb) = self.render_forum_mode_card().await;
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    Some(&rich_html),
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        topic_id: m.message_thread_id,
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            let mode_name = match next_mode {
                "off" => "独立群模式",
                "official_only" => "仅公众号话题",
                "categorized" => "分类 3 群",
                _ => "单一总群",
            };
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some(&format!("已切换为 {mode_name}")), false)
                .await;
        }
    }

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
            if let Some(meta) = &live {
                let raw_ann = meta.announcement.trim();
                if !raw_ann.is_empty() {
                    let preview: String = raw_ann.chars().take(120).collect();
                    let suffix = if raw_ann.chars().count() > 120 { "…" } else { "" };
                    meta_lines.push(format!("群公告：{}{suffix}", escape_html(&preview)));
                }
            }
            meta_lines.push(format!("微信群 ID：<code>{}</code>", escape_html(&b.wxid)));
            sections.push(meta_lines.join("\n"));
            if live.is_none() {
                sections.push("未能读取最新群权限，请刷新后再试。".into());
            }
            sections.push(
                if is_admin {
                    "<i>你是群主/管理员，可修改群名和群公告；所有成员均可 @ 成员、改群备注/群昵称或邀请好友进群。</i>"
                } else {
                    "<i>改群名和群公告仅限群主或群管理员操作；你仍可 @ 成员、改群备注/群昵称或邀请好友进群。</i>"
                }
                .into(),
            );
            let html = sections.join("\n\n");
            let rich_html = html_to_rich_html(&html);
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
            sections.push("<i>点击下方按钮可修改好友备注，或在二次确认后删除该微信好友。</i>".into());
            let html = sections.join("\n\n");
            let rich_html = html_to_rich_html(&html);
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

    /// Dedicated Current Chat Quick Card when `/blacklist` is invoked inside a bound group/topic (`v6` parity).
    pub(crate) async fn show_blacklist_current_chat_card(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        edit_msg_id: Option<i64>,
    ) {
        let Ok(Some(bound)) = self.store.get_binding_by_tg(chat_id, topic_id).await else {
            if edit_msg_id.is_none() {
                let mut guard = self.interactions.lock().await;
                let st = guard
                    .blacklist_views
                    .entry((chat_id, topic_id))
                    .or_default();
                st.query.clear();
                st.page = 1;
            }
            self.show_blacklist_card(chat_id, topic_id, edit_msg_id).await;
            return;
        };
        self.sync_disabled_bindings_into_blacklist().await;
        let all = self.store.list_blacklist().await.unwrap_or_default();
        let entry = all.iter().find(|e| e.wxid == bound.wxid);
        let blocked = entry.is_some() || !bound.enabled;
        let display_name = if !bound.title.trim().is_empty() {
            bound.title.trim()
        } else {
            bound.wxid.as_str()
        };
        let verify_flag = if bound.is_room {
            None
        } else {
            self.store
                .get_contact(&bound.wxid)
                .await
                .ok()
                .flatten()
                .and_then(|c| c.verify_flag)
        };
        let kind_tag = if bound.is_room {
            "微信群"
        } else {
            match classify_blacklist_kind(&bound.wxid, verify_flag) {
                1 => "微信群",
                2 => "公众号",
                _ => "好友",
            }
        };
        let status = if blocked {
            "已在黑名单中（已屏蔽消息）"
        } else {
            "正常接收消息"
        };
        let mut lines = vec![
            "<b>当前会话黑名单状态</b>".to_string(),
            format!("会话：<b>{}</b> · {kind_tag}", escape_html(display_name)),
            format!("微信 ID：<code>{}</code>", escape_html(&bound.wxid)),
            format!("当前状态：<b>{status}</b>"),
        ];
        let mut rich_rows = vec![
            RichTableRow::plain("会话", format!("{display_name} · {kind_tag}")),
            RichTableRow::raw("微信 ID", format!("<code>{}</code>", escape_html(&bound.wxid))),
            RichTableRow::plain("当前状态", status),
        ];
        if let Some(e) = entry
            && !e.note.trim().is_empty()
        {
            lines.push(format!("备注：{}", escape_html(e.note.trim())));
            rich_rows.push(RichTableRow::plain("备注", e.note.trim()));
        }
        let html = lines.join("\n");
        let rich_html = build_rich_table_card_html(
            &rich_rows,
            Some("当前会话黑名单状态"),
            None,
            None,
            None,
        );
        let bl_tok = self
            .interactions
            .lock()
            .await
            .register_blacklist_target(&bound.wxid);
        let primary_row = if blocked {
            let mut row = vec![
                InlineButton::callback("移出黑名单", format!("bl:cur:rm:{bl_tok}"))
                    .with_style("primary"),
            ];
            if entry.is_some() {
                row.push(InlineButton::callback("✏️ 编辑备注", format!("bl:n:{bl_tok}")));
            }
            row
        } else {
            vec![
                InlineButton::callback("拉黑当前会话", format!("bl:cur:add:{bl_tok}"))
                    .with_style("danger"),
            ]
        };
        let kb = InlineKeyboardMarkup {
            rows: vec![
                primary_row,
                vec![
                    InlineButton::callback("查看全部黑名单", "bl:l:all:1"),
                    InlineButton::callback("关闭", "bl:close"),
                ],
            ],
        };
        let compat = self.compatible_display(chat_id).await || !self.cfg.rich_messages_enabled;
        let _ = self
            .tg
            .deliver_rich_card(
                chat_id,
                &html,
                Some(&rich_html),
                None,
                edit_msg_id,
                &SendOptions {
                    topic_id,
                    reply_markup: Some(kb),
                    ..Default::default()
                },
                compat,
            )
            .await;
    }

    /// Synchronize disabled bindings (`enabled == false`, e.g. muted via `/message`) into the blacklist table.
    pub(crate) async fn sync_disabled_bindings_into_blacklist(&self) {
        let bindings = self.store.list_bindings().await.unwrap_or_default();
        let existing: std::collections::HashSet<String> = self
            .store
            .list_blacklist()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|e| e.wxid)
            .collect();
        let now = Utc::now().timestamp_millis();
        for b in bindings {
            if b.enabled || existing.contains(&b.wxid) {
                continue;
            }
            let verify_flag = self
                .store
                .get_contact(&b.wxid)
                .await
                .ok()
                .flatten()
                .and_then(|c| c.verify_flag);
            let kind = if b.is_room {
                1
            } else {
                classify_blacklist_kind(&b.wxid, verify_flag)
            };
            let _ = self
                .store
                .upsert_blacklist(&BlacklistEntry {
                    wxid: b.wxid.clone(),
                    name: if b.title.trim().is_empty() {
                        b.wxid.clone()
                    } else {
                        b.title.clone()
                    },
                    kind,
                    note: String::new(),
                    source: "group_mute".into(),
                    created_at: now,
                    updated_at: now,
                })
                .await;
        }
    }

    /// Exact `origin/v6` `/blacklist` interactive paginated filter card.
    pub(crate) async fn show_blacklist_card(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        edit_msg_id: Option<i64>,
    ) {
        self.sync_disabled_bindings_into_blacklist().await;
        let view = self
            .interactions
            .lock()
            .await
            .blacklist_views
            .entry((chat_id, topic_id))
            .or_default()
            .clone();
        let all = self.store.list_blacklist().await.unwrap_or_default();
        let rooms_cnt = all.iter().filter(|e| e.kind == 1).count();
        let friends_cnt = all.iter().filter(|e| e.kind == 0).count();
        let officials_cnt = all.iter().filter(|e| e.kind == 2).count();
        let q_lower = view.query.trim().to_ascii_lowercase();
        let filtered: Vec<&BlacklistEntry> = all
            .iter()
            .filter(|e| {
                let kind_ok = match view.filter.as_str() {
                    "friend" => e.kind == 0,
                    "room" => e.kind == 1,
                    "official" => e.kind == 2,
                    _ => true,
                };
                let kw_ok = q_lower.is_empty()
                    || e.wxid.to_ascii_lowercase().contains(&q_lower)
                    || e.name.to_ascii_lowercase().contains(&q_lower)
                    || e.note.to_ascii_lowercase().contains(&q_lower);
                kind_ok && kw_ok
            })
            .collect();

        const PAGE_SIZE: usize = 6;
        let total = filtered.len();
        let pages = total.div_ceil(PAGE_SIZE).max(1);
        let page = view.page.clamp(1, pages);
        let start = (page - 1) * PAGE_SIZE;
        let page_items: Vec<&BlacklistEntry> = filtered
            .into_iter()
            .skip(start)
            .take(PAGE_SIZE)
            .collect();

        let mut html_lines = vec![
            "<b>黑名单管理</b>".to_string(),
            format!(
                "共 <b>{}</b> 项 · 群聊 {} · 好友 {} · 公众号 {}",
                all.len(),
                rooms_cnt,
                friends_cnt,
                officials_cnt
            ),
        ];
        if !view.query.trim().is_empty() {
            html_lines.push(format!(
                "当前搜索：<code>{}</code>（命中 {} 项）",
                escape_html(view.query.trim()),
                total
            ));
        }

        let mut kb_rows: Vec<Vec<InlineButton>> = Vec::new();
        let fbtn = |code: &str, label: &str| {
            let text = if view.filter == code {
                format!("✓ {label}")
            } else {
                label.to_string()
            };
            InlineButton::callback(text, format!("bl:f:{code}"))
        };
        kb_rows.push(vec![
            fbtn("all", "全部"),
            fbtn("room", "群聊"),
            fbtn("friend", "好友"),
            fbtn("official", "公众号"),
        ]);

        if page_items.is_empty() {
            let empty_msg = if !view.query.trim().is_empty() {
                "未在黑名单中找到匹配项，可直接去通讯录搜索并添加。"
            } else if all.is_empty() {
                "当前黑名单为空。群内用 /message 屏蔽的群聊，或手动添加的会话都会统一显示在这里。"
            } else {
                "当前分类下暂无黑名单记录。"
            };
            html_lines.push(format!("<i>{empty_msg}</i>"));
        } else {
            html_lines.push("点击条目查看详情、编辑备注或移出黑名单：".to_string());
            let mut inter = self.interactions.lock().await;
            for item in &page_items {
                let tag = match item.kind {
                    1 => "[群]",
                    2 => "[公]",
                    _ => "[友]",
                };
                let label = if item.name.trim().is_empty() {
                    item.wxid.as_str()
                } else {
                    item.name.as_str()
                };
                let note_trimmed = item.note.trim();
                let tok = inter.register_blacklist_target(&item.wxid);
                let btn_label = if note_trimmed.is_empty() {
                    format!("{tag} {}", label.chars().take(24).collect::<String>())
                } else {
                    format!(
                        "{tag} {} · {}",
                        label.chars().take(14).collect::<String>(),
                        note_trimmed.chars().take(10).collect::<String>()
                    )
                };
                kb_rows.push(vec![InlineButton::callback(
                    btn_label,
                    format!("bl:v:{tok}"),
                )]);
            }
        }

        if pages > 1 {
            let mut nav = Vec::new();
            if page > 1 {
                nav.push(InlineButton::callback("‹ 上一页", format!("bl:p:{}", page - 1)));
            }
            nav.push(InlineButton::callback(format!("{page}/{pages}"), "bl:noop"));
            if page < pages {
                nav.push(InlineButton::callback("下一页 ›", format!("bl:p:{}", page + 1)));
            }
            kb_rows.push(nav);
        }

        if page_items.is_empty() && !view.query.trim().is_empty() {
            kb_rows.push(vec![
                InlineButton::callback("🔍 去通讯录搜索并添加", "bl:aq").with_style("primary"),
                InlineButton::callback("清除搜索", "bl:clear"),
            ]);
        } else {
            kb_rows.push(vec![
                InlineButton::callback("添加黑名单", "bl:add").with_style("primary"),
                if !view.query.trim().is_empty() {
                    InlineButton::callback("清除搜索", "bl:clear")
                } else {
                    InlineButton::callback("搜索", "bl:search")
                },
            ]);
        }
        kb_rows.push(vec![InlineButton::callback("关闭", "bl:close")]);

        let subtitle = format!(
            "共 {} 项 · 群聊 {} · 好友 {} · 公众号 {}",
            all.len(),
            rooms_cnt,
            friends_cnt,
            officials_cnt
        );
        let footer = if page_items.is_empty() {
            if !view.query.trim().is_empty() {
                "未在黑名单中找到匹配项，可直接去通讯录搜索并添加。"
            } else if all.is_empty() {
                "当前黑名单为空。群内用 /message 屏蔽的群聊，或手动添加的会话都会统一显示在这里。"
            } else {
                "当前分类下暂无黑名单记录。"
            }
        } else {
            "点击条目查看详情或移出黑名单，或使用下方按钮添加 / 搜索。"
        };
        let mut rich_blocks = vec![
            "<h4><b>黑名单管理</b></h4>".to_string(),
            format!("<footer>{}</footer>", escape_html(&subtitle)),
        ];
        if !view.query.trim().is_empty() {
            rich_blocks.push(format!(
                "<p>当前搜索：<code>{}</code>（命中 {} 项）</p>",
                escape_html(view.query.trim()),
                total
            ));
        }
        rich_blocks.push("<hr/>".to_string());
        rich_blocks.push(format!("<footer>{}</footer>", escape_html(footer)));
        let rich_html = rich_blocks.join("\n");
        let html = html_lines.join("\n");
        let compat = self.compatible_display(chat_id).await || !self.cfg.rich_messages_enabled;
        let _ = self
            .tg
            .deliver_rich_card(
                chat_id,
                &html,
                Some(&rich_html),
                None,
                edit_msg_id,
                &SendOptions {
                    topic_id,
                    reply_markup: Some(InlineKeyboardMarkup { rows: kb_rows }),
                    ..Default::default()
                },
                compat,
            )
            .await;
    }

    pub(crate) async fn show_blacklist_candidate_picker(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        sess_tok: &str,
        page: usize,
        edit_msg_id: Option<i64>,
    ) {
        const PAGE_SIZE: usize = 8;
        let snapshot = {
            let mut inter = self.interactions.lock().await;
            inter
                .blacklist_pick_sessions
                .retain(|_, s| s.created.elapsed() < std::time::Duration::from_secs(600));
            inter.blacklist_pick_sessions.get(sess_tok).cloned()
        };
        let Some(sess) = snapshot else {
            self.show_blacklist_card(chat_id, topic_id, edit_msg_id)
                .await;
            return;
        };
        let total = sess.candidates.len();
        let total_pages = total.div_ceil(PAGE_SIZE).max(1);
        let cur_page = page.clamp(1, total_pages);
        let start = (cur_page - 1) * PAGE_SIZE;
        let slice = &sess.candidates[start..total.min(start + PAGE_SIZE)];
        let mut kb_rows: Vec<Vec<InlineButton>> = {
            let mut inter = self.interactions.lock().await;
            slice
                .iter()
                .map(|(id, name, kind)| {
                    let tag = match kind {
                        1 => "[群]",
                        2 => "[公]",
                        _ => "[友]",
                    };
                    let tok = inter.register_blacklist_target(id);
                    if !sess.note.is_empty() {
                        inter
                            .blacklist_pick_notes
                            .insert(tok.clone(), sess.note.clone());
                    }
                    vec![InlineButton::callback(
                        format!(
                            "➕ {tag} {}",
                            name.chars().take(20).collect::<String>()
                        ),
                        format!("bl:addpick:{tok}"),
                    )]
                })
                .collect()
        };
        if total_pages > 1 {
            let mut nav = Vec::new();
            if cur_page > 1 {
                nav.push(InlineButton::callback(
                    "‹ 上一页",
                    format!("bl:addpage:{sess_tok}:{}", cur_page - 1),
                ));
            }
            nav.push(InlineButton::callback(
                format!("{cur_page}/{total_pages}"),
                "bl:noop",
            ));
            if cur_page < total_pages {
                nav.push(InlineButton::callback(
                    "下一页 ›",
                    format!("bl:addpage:{sess_tok}:{}", cur_page + 1),
                ));
            }
            kb_rows.push(nav);
        }
        if sess.include_research {
            kb_rows.push(vec![
                InlineButton::callback("重新搜索", "bl:add"),
                InlineButton::callback("‹ 返回列表", "bl:list"),
            ]);
        } else {
            kb_rows.push(vec![InlineButton::callback("‹ 返回列表", "bl:list")]);
        }
        let html = format!(
            "<b>选择要拉黑的会话</b>\n\n关键词：<code>{}</code>（共 {total} 项）\n点击下方候选条目确认加入黑名单：",
            escape_html(&sess.query)
        );
        let compat = self.compatible_display(chat_id).await || !self.cfg.rich_messages_enabled;
        let _ = self
            .tg
            .deliver_rich_card(
                chat_id,
                &html,
                None,
                None,
                edit_msg_id,
                &SendOptions {
                    topic_id,
                    reply_markup: Some(InlineKeyboardMarkup { rows: kb_rows }),
                    ..Default::default()
                },
                compat,
            )
            .await;
    }

    pub(crate) async fn show_blacklist_detail_card(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        wxid: &str,
        edit_msg_id: Option<i64>,
    ) {
        let all = self.store.list_blacklist().await.unwrap_or_default();
        let Some(item) = all.into_iter().find(|e| e.wxid == wxid) else {
            self.show_blacklist_card(chat_id, topic_id, edit_msg_id)
                .await;
            return;
        };
        let kind_label = match item.kind {
            1 => "群聊",
            2 => "公众号",
            _ => "好友",
        };
        let display = if item.name.trim().is_empty() {
            item.wxid.as_str()
        } else {
            item.name.as_str()
        };
        let binding_status = match self.store.get_binding_by_wxid(&item.wxid).await {
            Ok(Some(b)) => {
                if b.tg_topic_id.is_some() {
                    "已绑定（话题模式）"
                } else if !b.enabled {
                    "已绑定（独立群 · 已静音）"
                } else {
                    "已绑定（独立群 · 正常）"
                }
            }
            _ => "未绑定（不会自动建群）",
        };
        let source_label = match item.source.as_str() {
            "group" | "group_mute" | "message" => "群内 /message 屏蔽",
            "webui" => "WebUI",
            _ => "手动添加",
        };
        let tz = bridge_core::configured_tz_offset();
        let updated_str = chrono::DateTime::from_timestamp_millis(item.updated_at)
            .or_else(|| chrono::DateTime::from_timestamp(item.updated_at, 0))
            .map(|dt| dt.with_timezone(&tz).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|| "未知".into());
        let note_display = if item.note.trim().is_empty() {
            "无"
        } else {
            item.note.trim()
        };
        let rows = vec![
            RichTableRow::plain("名称", display),
            RichTableRow::plain("类型", kind_label),
            RichTableRow::raw("微信 ID", format!("<code>{}</code>", escape_html(&item.wxid))),
            RichTableRow::plain("屏蔽来源", source_label),
            RichTableRow::plain("绑定状态", binding_status),
            RichTableRow::plain("屏蔽备注", note_display),
            RichTableRow::plain("更新时间", &updated_str),
        ];
        let lines = [
            "<b>黑名单详情</b>".to_string(),
            format!("名称：<b>{}</b>", escape_html(display)),
            format!("类型：{kind_label}"),
            format!("微信 ID：<code>{}</code>", escape_html(&item.wxid)),
            format!("屏蔽来源：{source_label}"),
            format!("绑定状态：{binding_status}"),
            format!("屏蔽备注：{}", escape_html(note_display)),
            format!("更新时间：<code>{updated_str}</code>"),
        ];
        let rich_html =
            build_rich_table_card_html(&rows, Some("黑名单详情"), Some(display), None, None);
        let tok = self
            .interactions
            .lock()
            .await
            .register_blacklist_target(&item.wxid);
        let kb = InlineKeyboardMarkup {
            rows: vec![
                vec![
                    InlineButton::callback("✏️ 编辑备注", format!("bl:n:{tok}")),
                    InlineButton::callback("🏷 编辑名称", format!("bl:m:{tok}")),
                ],
                vec![
                    InlineButton::callback("移出黑名单", format!("bl:rm:{tok}"))
                        .with_style("primary"),
                ],
                vec![InlineButton::callback("‹ 返回列表", "bl:list")],
            ],
        };
        let compat = self.is_compat_mode(chat_id).await;
        let _ = self
            .tg
            .deliver_rich_card(
                chat_id,
                &lines.join("\n"),
                Some(&rich_html),
                None,
                edit_msg_id,
                &SendOptions {
                    topic_id,
                    reply_markup: Some(kb),
                    ..Default::default()
                },
                compat,
            )
            .await;
    }

    pub(crate) async fn handle_blacklist_callback(&self, cb: &TgCallbackQuery, data: &str) {
        let Some(m) = cb.message.as_ref() else {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        };
        let rest = data.strip_prefix("bl:").unwrap_or("");
        if rest == "noop" {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        if rest == "close" || rest == "cancel" {
            let prev_prompt = self
                .interactions
                .lock()
                .await
                .take_pending_prompt(&(m.chat.id, m.message_thread_id));
            if rest == "cancel" {
                let _ = self.tg.answer_callback_query(&cb.id, Some("已取消"), false).await;
                match prev_prompt {
                    Some(
                        PendingTextPrompt::BlacklistEditNote { wxid, .. }
                        | PendingTextPrompt::BlacklistEditName { wxid, .. },
                    ) => {
                        self.show_blacklist_detail_card(
                            m.chat.id,
                            m.message_thread_id,
                            &wxid,
                            Some(m.message_id),
                        )
                        .await;
                    }
                    _ => {
                        self.show_blacklist_card(
                            m.chat.id,
                            m.message_thread_id,
                            Some(m.message_id),
                        )
                        .await;
                    }
                }
            } else {
                let _ = self.tg.dismiss_rich_card(m, Some(cb.from.id), None).await;
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            }
            return;
        }
        // Clear any pending text prompt on all non-prompt-entering blacklist callbacks (`v6` parity).
        let enters_prompt = matches!(rest, "add" | "a" | "search" | "s")
            || rest.starts_with("n:")
            || rest.starts_with("m:");
        if !enters_prompt {
            self.interactions
                .lock()
                .await
                .clear_pending_prompt(&(m.chat.id, m.message_thread_id));
        }
        // Legacy v6 `bl:l:<filter>:<page>` alias
        if let Some(l_rest) = rest.strip_prefix("l:") {
            let mut parts = l_rest.splitn(2, ':');
            let raw_filter = parts.next().unwrap_or("all");
            let filter = if raw_filter == "contact" {
                "friend"
            } else {
                raw_filter
            };
            let page: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
            {
                let mut guard = self.interactions.lock().await;
                let st = guard
                    .blacklist_views
                    .entry((m.chat.id, m.message_thread_id))
                    .or_default();
                st.filter = filter.to_string();
                st.page = page.max(1);
            }
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            self.show_blacklist_card(m.chat.id, m.message_thread_id, Some(m.message_id))
                .await;
            return;
        }
        if rest == "list" {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            self.show_blacklist_card(m.chat.id, m.message_thread_id, Some(m.message_id))
                .await;
            return;
        }
        if rest == "clear" || rest == "sc" {
            {
                let mut guard = self.interactions.lock().await;
                let st = guard
                    .blacklist_views
                    .entry((m.chat.id, m.message_thread_id))
                    .or_default();
                st.query.clear();
                st.page = 1;
            }
            let _ = self.tg.answer_callback_query(&cb.id, Some("已清除搜索"), false).await;
            self.show_blacklist_card(m.chat.id, m.message_thread_id, Some(m.message_id))
                .await;
            return;
        }
        if rest == "refresh" {
            let _ = self.tg.answer_callback_query(&cb.id, Some("已刷新"), false).await;
            self.show_blacklist_card(m.chat.id, m.message_thread_id, Some(m.message_id))
                .await;
            return;
        }
        if rest == "add" || rest == "a" {
            self.interactions.lock().await.set_pending_prompt(
                (m.chat.id, m.message_thread_id),
                PendingTextPrompt::BlacklistAdd {
                    panel_msg_id: Some(m.message_id),
                },
            );
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            let html = "<b>添加黑名单</b>\n\n可直接发送要拉黑的<b>群名 / 好友昵称 / 备注 / 微信 ID</b>，或点击下方按分类浏览通讯录（发送 <code>/cancel</code> 取消）：";
            let kb = InlineKeyboardMarkup {
                rows: vec![
                    vec![
                        InlineButton::callback("👥 浏览群聊", "bl:ab:room:0"),
                        InlineButton::callback("👤 浏览好友", "bl:ab:contact:0"),
                        InlineButton::callback("📰 浏览公众号", "bl:ab:official:0"),
                    ],
                    vec![InlineButton::callback("‹ 返回列表", "bl:list")],
                ],
            };
            let compat = self.is_compat_mode(m.chat.id).await;
            let _ = self
                .tg
                .deliver_rich_card(
                    m.chat.id,
                    html,
                    None,
                    None,
                    Some(m.message_id),
                    &SendOptions {
                        topic_id: m.message_thread_id,
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            return;
        }
        if rest == "aq" || rest.starts_with("aq:") {
            let page: usize = rest
                .strip_prefix("aq:")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let query = self
                .interactions
                .lock()
                .await
                .blacklist_views
                .get(&(m.chat.id, m.message_thread_id))
                .map(|v| v.query.trim().to_string())
                .unwrap_or_default();
            if query.is_empty() {
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                self.show_blacklist_card(m.chat.id, m.message_thread_id, Some(m.message_id))
                    .await;
                return;
            }
            let blocked_set: std::collections::HashSet<String> = self
                .store
                .list_blacklist()
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|e| e.wxid)
                .collect();
            let mut candidates: Vec<(String, String, &'static str, bool)> = Vec::new();
            let mut seen_wxids = std::collections::HashSet::new();
            for r in self.store.list_rooms(Some(&query), 200).await.unwrap_or_default() {
                if seen_wxids.insert(r.chatroom_id.clone()) {
                    let blocked = blocked_set.contains(&r.chatroom_id);
                    candidates.push((r.chatroom_id.clone(), r.display_name().to_string(), "[群]", blocked));
                }
            }
            for c in self
                .store
                .list_contacts(Some(&query), 200)
                .await
                .unwrap_or_default()
            {
                if c.wxid.ends_with("@chatroom") || c.wxid.ends_with("@im.chatroom") {
                    continue;
                }
                if seen_wxids.insert(c.wxid.clone()) {
                    let tag = match classify_blacklist_kind(&c.wxid, c.verify_flag) {
                        1 => "[群]",
                        2 => "[公]",
                        _ => "[友]",
                    };
                    let blocked = blocked_set.contains(&c.wxid);
                    candidates.push((c.wxid.clone(), c.display_name().to_string(), tag, blocked));
                }
            }
            let q_low = query.to_ascii_lowercase();
            for b in self.store.list_bindings().await.unwrap_or_default() {
                if seen_wxids.contains(&b.wxid) {
                    continue;
                }
                let name = if b.title.trim().is_empty() {
                    b.wxid.clone()
                } else {
                    b.title.trim().to_string()
                };
                if b.wxid.to_ascii_lowercase().contains(&q_low)
                    || name.to_ascii_lowercase().contains(&q_low)
                {
                    seen_wxids.insert(b.wxid.clone());
                    let tag = if b.is_room {
                        "[群]"
                    } else {
                        match classify_blacklist_kind(&b.wxid, None) {
                            1 => "[群]",
                            2 => "[公]",
                            _ => "[友]",
                        }
                    };
                    let blocked = blocked_set.contains(&b.wxid);
                    candidates.push((b.wxid, name, tag, blocked));
                }
            }
            const PAGE_SIZE: usize = 6;
            let total = candidates.len();
            let pages = total.div_ceil(PAGE_SIZE).max(1);
            let page = page.min(pages - 1);
            let mut rows = Vec::new();
            {
                let mut inter = self.interactions.lock().await;
                for (wxid, name, tag, blocked) in
                    candidates.iter().skip(page * PAGE_SIZE).take(PAGE_SIZE)
                {
                    let tok = inter.register_blacklist_target(wxid);
                    let lbl: String = name.chars().take(20).collect();
                    if *blocked {
                        rows.push(vec![InlineButton::callback(
                            format!("✓ 已拉黑 · {tag} {lbl}"),
                            format!("bl:v:{tok}"),
                        )]);
                    } else {
                        rows.push(vec![InlineButton::callback(
                            format!("➕ {tag} {lbl}"),
                            format!("bl:addpick:{tok}"),
                        )]);
                    }
                }
                let looks_like_wxid = !query.contains(char::is_whitespace)
                    && (query == "app"
                        || query.ends_with("@app")
                        || query.starts_with("wxid_")
                        || query.starts_with("gh_")
                        || query.ends_with("@chatroom")
                        || query.ends_with("@im.chatroom")
                        || query.ends_with("@openim"));
                if looks_like_wxid
                    && !blocked_set.contains(&query)
                    && !seen_wxids.contains(&query)
                {
                    let tok = inter.register_blacklist_target(&query);
                    rows.push(vec![
                        InlineButton::callback(
                            format!("➕ 直接按微信 ID 拉黑 ({})", query.chars().take(18).collect::<String>()),
                            format!("bl:addpick:{tok}"),
                        )
                        .with_style("primary"),
                    ]);
                }
            }
            if pages > 1 {
                let mut nav = Vec::new();
                if page > 0 {
                    nav.push(InlineButton::callback(
                        "‹ 上一页",
                        format!("bl:aq:{}", page - 1),
                    ));
                }
                nav.push(InlineButton::callback(
                    format!("{}/{pages}", page + 1),
                    "bl:noop",
                ));
                if page + 1 < pages {
                    nav.push(InlineButton::callback(
                        "下一页 ›",
                        format!("bl:aq:{}", page + 1),
                    ));
                }
                rows.push(nav);
            }
            rows.push(vec![
                InlineButton::callback("重新搜索", "bl:add"),
                InlineButton::callback("‹ 返回列表", "bl:list"),
            ]);
            let html = if candidates.is_empty() {
                format!(
                    "<b>通讯录搜索：<code>{}</code></b>\n\n<i>未在通讯录中找到匹配项（可先发送 /sync 同步通讯录）。</i>",
                    escape_html(&query)
                )
            } else {
                format!(
                    "<b>通讯录搜索：<code>{}</code>（命中 {} 项 · 第 {}/{} 页）</b>\n\n点击未拉黑条目直接加入黑名单，或点击已拉黑条目查看详情：",
                    escape_html(&query),
                    total,
                    page + 1,
                    pages
                )
            };
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            let compat = self.is_compat_mode(m.chat.id).await;
            let _ = self
                .tg
                .deliver_rich_card(
                    m.chat.id,
                    &html,
                    None,
                    None,
                    Some(m.message_id),
                    &SendOptions {
                        topic_id: m.message_thread_id,
                        reply_markup: Some(InlineKeyboardMarkup { rows }),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            return;
        }
        if let Some(ab_rest) = rest.strip_prefix("ab:") {
            let mut parts = ab_rest.splitn(2, ':');
            let cat = parts.next().unwrap_or("room");
            let page: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let blocked_set: std::collections::HashSet<String> = self
                .store
                .list_blacklist()
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|e| e.wxid)
                .collect();
            let mut candidates: Vec<(String, String, bool)> = match cat {
                "room" => {
                    let mut out: Vec<(String, String, bool)> = self
                        .store
                        .list_rooms(None, 100_000)
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .map(|r| {
                            let b = blocked_set.contains(&r.chatroom_id);
                            (r.chatroom_id.clone(), r.display_name().to_string(), b)
                        })
                        .collect();
                    let seen: std::collections::HashSet<String> =
                        out.iter().map(|(id, _, _)| id.clone()).collect();
                    for bd in self.store.list_bindings().await.unwrap_or_default() {
                        if bd.is_room && !seen.contains(&bd.wxid) {
                            let bl = blocked_set.contains(&bd.wxid);
                            let name = if bd.title.trim().is_empty() {
                                bd.wxid.clone()
                            } else {
                                bd.title.trim().to_string()
                            };
                            out.push((bd.wxid, name, bl));
                        }
                    }
                    out
                }
                "official" => {
                    let mut out: Vec<(String, String, bool)> = self
                        .store
                        .list_contacts(None, 100_000)
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|c| classify_blacklist_kind(&c.wxid, c.verify_flag) == 2)
                        .map(|c| {
                            let b = blocked_set.contains(&c.wxid);
                            (c.wxid.clone(), c.display_name().to_string(), b)
                        })
                        .collect();
                    let seen: std::collections::HashSet<String> =
                        out.iter().map(|(id, _, _)| id.clone()).collect();
                    for bd in self.store.list_bindings().await.unwrap_or_default() {
                        if !bd.is_room
                            && !seen.contains(&bd.wxid)
                            && classify_blacklist_kind(&bd.wxid, None) == 2
                        {
                            let bl = blocked_set.contains(&bd.wxid);
                            let name = if bd.title.trim().is_empty() {
                                bd.wxid.clone()
                            } else {
                                bd.title.trim().to_string()
                            };
                            out.push((bd.wxid, name, bl));
                        }
                    }
                    out
                }
                _ => {
                    let all_contacts = self
                        .store
                        .list_contacts(None, 100_000)
                        .await
                        .unwrap_or_default();
                    // Track ALL known contacts BEFORE filtering so bound non-`gh_` official
                    // accounts (classified via `verify_flag & 8`) never leak into Friends browse.
                    let seen: std::collections::HashSet<String> =
                        all_contacts.iter().map(|c| c.wxid.clone()).collect();
                    let mut out: Vec<(String, String, bool)> = all_contacts
                        .into_iter()
                        .filter(|c| classify_blacklist_kind(&c.wxid, c.verify_flag) == 0)
                        .map(|c| {
                            let b = blocked_set.contains(&c.wxid);
                            (c.wxid.clone(), c.display_name().to_string(), b)
                        })
                        .collect();
                    for bd in self.store.list_bindings().await.unwrap_or_default() {
                        if !bd.is_room
                            && !seen.contains(&bd.wxid)
                            && classify_blacklist_kind(&bd.wxid, None) == 0
                        {
                            let bl = blocked_set.contains(&bd.wxid);
                            let name = if bd.title.trim().is_empty() {
                                bd.wxid.clone()
                            } else {
                                bd.title.trim().to_string()
                            };
                            out.push((bd.wxid, name, bl));
                        }
                    }
                    out
                }
            };
            candidates.sort_by(|a, b| a.1.cmp(&b.1));
            const PAGE_SIZE: usize = 6;
            let total = candidates.len();
            let pages = total.div_ceil(PAGE_SIZE).max(1);
            let page = page.min(pages - 1);
            let cat_label = match cat {
                "room" => "微信群",
                "official" => "公众号",
                _ => "好友",
            };
            let mut rows = Vec::new();
            {
                let mut inter = self.interactions.lock().await;
                for (wxid, name, blocked) in candidates.iter().skip(page * PAGE_SIZE).take(PAGE_SIZE) {
                    let tok = inter.register_blacklist_target(wxid);
                    let lbl: String = name.chars().take(20).collect();
                    if *blocked {
                        rows.push(vec![InlineButton::callback(
                            format!("✓ 已拉黑 · {lbl}"),
                            format!("bl:v:{tok}"),
                        )]);
                    } else {
                        rows.push(vec![InlineButton::callback(
                            format!("➕ {lbl}"),
                            format!("bl:addpick:{tok}"),
                        )]);
                    }
                }
            }
            if pages > 1 {
                let mut nav = Vec::new();
                if page > 0 {
                    nav.push(InlineButton::callback(
                        "‹ 上一页",
                        format!("bl:ab:{cat}:{}", page - 1),
                    ));
                }
                nav.push(InlineButton::callback(
                    format!("{}/{pages}", page + 1),
                    "bl:noop",
                ));
                if page + 1 < pages {
                    nav.push(InlineButton::callback(
                        "下一页 ›",
                        format!("bl:ab:{cat}:{}", page + 1),
                    ));
                }
                rows.push(nav);
            }
            rows.push(vec![
                InlineButton::callback("重新搜索", "bl:add"),
                InlineButton::callback("‹ 返回列表", "bl:list"),
            ]);
            let html = if total == 0 {
                format!("<b>浏览{cat_label}</b>\n\n<i>暂无可添加的{cat_label}（可先发送 /sync 同步通讯录）。</i>")
            } else {
                format!(
                    "<b>浏览{cat_label} · 共 {total} 个</b>\n\n点击条目直接加入黑名单（第 {}/{} 页）：",
                    page + 1,
                    pages
                )
            };
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            let compat = self.is_compat_mode(m.chat.id).await;
            let _ = self
                .tg
                .deliver_rich_card(
                    m.chat.id,
                    &html,
                    None,
                    None,
                    Some(m.message_id),
                    &SendOptions {
                        topic_id: m.message_thread_id,
                        reply_markup: Some(InlineKeyboardMarkup { rows }),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            return;
        }
        if let Some(raw_tok) = rest.strip_prefix("n:") {
            let resolved = {
                let mut inter = self.interactions.lock().await;
                if let Some(wxid) = inter.resolve_blacklist_target(raw_tok) {
                    let tok = inter.register_blacklist_target(&wxid);
                    inter.set_pending_prompt(
                        (m.chat.id, m.message_thread_id),
                        PendingTextPrompt::BlacklistEditNote {
                            wxid: wxid.clone(),
                            panel_msg_id: Some(m.message_id),
                        },
                    );
                    Some((wxid, tok))
                } else {
                    None
                }
            };
            let Some((wxid, tok)) = resolved else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("操作已过期，请刷新列表。"), true)
                    .await;
                self.show_blacklist_card(m.chat.id, m.message_thread_id, Some(m.message_id))
                    .await;
                return;
            };
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            let entry = self
                .store
                .list_blacklist()
                .await
                .ok()
                .and_then(|list| list.into_iter().find(|e| e.wxid == wxid));
            let display_name = entry
                .as_ref()
                .map(|e| e.name.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or(&wxid);
            let cur_note = entry
                .as_ref()
                .map(|e| e.note.trim())
                .filter(|s| !s.is_empty())
                .map(escape_html)
                .unwrap_or_else(|| "无".to_string());
            let html = format!(
                "<b>编辑屏蔽备注</b> · {}\n当前备注：{}\n\n请直接发送新的屏蔽备注（发送 <code>-</code> 可清空备注，发送 <code>/cancel</code> 取消）：",
                escape_html(display_name),
                cur_note
            );
            let kb = InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                "取消",
                format!("bl:v:{tok}"),
            )]);
            let compat = self.is_compat_mode(m.chat.id).await;
            let _ = self
                .tg
                .deliver_rich_card(
                    m.chat.id,
                    &html,
                    None,
                    None,
                    Some(m.message_id),
                    &SendOptions {
                        topic_id: m.message_thread_id,
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            return;
        }
        if let Some(raw_tok) = rest.strip_prefix("m:") {
            let resolved = {
                let mut inter = self.interactions.lock().await;
                if let Some(wxid) = inter.resolve_blacklist_target(raw_tok) {
                    let tok = inter.register_blacklist_target(&wxid);
                    inter.set_pending_prompt(
                        (m.chat.id, m.message_thread_id),
                        PendingTextPrompt::BlacklistEditName {
                            wxid: wxid.clone(),
                            panel_msg_id: Some(m.message_id),
                        },
                    );
                    Some((wxid, tok))
                } else {
                    None
                }
            };
            let Some((wxid, tok)) = resolved else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("操作已过期，请刷新列表。"), true)
                    .await;
                self.show_blacklist_card(m.chat.id, m.message_thread_id, Some(m.message_id))
                    .await;
                return;
            };
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            let entry = self
                .store
                .list_blacklist()
                .await
                .ok()
                .and_then(|list| list.into_iter().find(|e| e.wxid == wxid));
            let cur_name = entry
                .as_ref()
                .map(|e| e.name.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or(&wxid);
            let html = format!(
                "<b>编辑显示名称</b> · <code>{}</code>\n当前名称：{}\n\n请直接发送新的显示名称（发送 <code>/cancel</code> 取消）：",
                escape_html(&wxid),
                escape_html(cur_name)
            );
            let kb = InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                "取消",
                format!("bl:v:{tok}"),
            )]);
            let compat = self.is_compat_mode(m.chat.id).await;
            let _ = self
                .tg
                .deliver_rich_card(
                    m.chat.id,
                    &html,
                    None,
                    None,
                    Some(m.message_id),
                    &SendOptions {
                        topic_id: m.message_thread_id,
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            return;
        }
        if let Some(rest_page) = rest.strip_prefix("addpage:") {
            let Some((sess_tok, page_str)) = rest_page.split_once(':') else {
                let _ = self.tg.answer_callback_query(&cb.id, Some("分页参数无效"), false).await;
                return;
            };
            let page = page_str.parse::<usize>().unwrap_or(1).max(1);
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            self.show_blacklist_candidate_picker(
                m.chat.id,
                m.message_thread_id,
                sess_tok,
                page,
                Some(m.message_id),
            )
            .await;
            return;
        }
        if rest == "search" || rest == "s" {
            self.interactions.lock().await.set_pending_prompt(
                (m.chat.id, m.message_thread_id),
                PendingTextPrompt::BlacklistSearch {
                    panel_msg_id: Some(m.message_id),
                },
            );
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            let html = "<b>搜索黑名单</b>\n\n请直接发送关键词（支持按名称、微信 ID 或备注搜索；发送 <code>-</code> 清空）：";
            let kb = InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                "取消",
                "bl:list",
            )]);
            let compat = self.compatible_display(m.chat.id).await || !self.cfg.rich_messages_enabled;
            let _ = self
                .tg
                .deliver_rich_card(
                    m.chat.id,
                    html,
                    None,
                    None,
                    Some(m.message_id),
                    &SendOptions {
                        topic_id: m.message_thread_id,
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            return;
        }
        if let Some(raw_tok) = rest.strip_prefix("v:") {
            let Some(wxid) = self
                .interactions
                .lock()
                .await
                .resolve_blacklist_target(raw_tok)
            else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("操作已过期，请刷新列表。"), true)
                    .await;
                self.show_blacklist_card(m.chat.id, m.message_thread_id, Some(m.message_id))
                    .await;
                return;
            };
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            self.show_blacklist_detail_card(
                m.chat.id,
                m.message_thread_id,
                &wxid,
                Some(m.message_id),
            )
            .await;
            return;
        }
        if let Some(filter) = rest.strip_prefix("f:") {
            {
                let mut guard = self.interactions.lock().await;
                let st = guard
                    .blacklist_views
                    .entry((m.chat.id, m.message_thread_id))
                    .or_default();
                st.filter = filter.to_string();
                st.page = 1;
            }
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            self.show_blacklist_card(m.chat.id, m.message_thread_id, Some(m.message_id))
                .await;
            return;
        }
        if let Some(p_str) = rest.strip_prefix("p:") {
            if let Ok(p) = p_str.parse::<usize>() {
                {
                    let mut guard = self.interactions.lock().await;
                    let st = guard
                        .blacklist_views
                        .entry((m.chat.id, m.message_thread_id))
                        .or_default();
                    st.page = p.max(1);
                }
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                self.show_blacklist_card(m.chat.id, m.message_thread_id, Some(m.message_id))
                    .await;
                return;
            }
            // Legacy v6 `bl:p:<tok>:<idx>` picker token support
            if let Some((tok, _idx)) = p_str.split_once(':')
                && let Some(wxid) = self
                    .interactions
                    .lock()
                    .await
                    .resolve_blacklist_target(tok)
            {
                let note = self
                    .interactions
                    .lock()
                    .await
                    .blacklist_pick_notes
                    .remove(tok)
                    .unwrap_or_default();
                let is_room = wxid.ends_with("@chatroom") || wxid.ends_with("@im.chatroom");
                let (title, _) = self.conversation_meta(&wxid, is_room).await;
                let verify_flag = self
                    .store
                    .get_contact(&wxid)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|c| c.verify_flag);
                let kind = classify_blacklist_kind(&wxid, verify_flag);
                let now = Utc::now().timestamp_millis();
                let _ = self
                    .store
                    .upsert_blacklist(&BlacklistEntry {
                        wxid: wxid.clone(),
                        name: title,
                        kind,
                        note,
                        source: "telegram".into(),
                        created_at: now,
                        updated_at: now,
                    })
                    .await;
                if let Ok(Some(mut b)) = self.store.get_binding_by_wxid(&wxid).await
                    && b.enabled
                {
                    b.enabled = false;
                    b.updated_at = Utc::now().timestamp();
                    let _ = self.store.update_binding(&b).await;
                }
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("已加入黑名单"), false)
                    .await;
                self.show_blacklist_detail_card(
                    m.chat.id,
                    m.message_thread_id,
                    &wxid,
                    Some(m.message_id),
                )
                .await;
                return;
            }
        }
        if rest == "cur:del" || rest.starts_with("cur:rm:") {
            let wxid_opt = if let Some(raw_tok) = rest.strip_prefix("cur:rm:") {
                self.interactions
                    .lock()
                    .await
                    .resolve_blacklist_target(raw_tok)
            } else {
                self.store
                    .get_binding_by_tg(m.chat.id, m.message_thread_id)
                    .await
                    .ok()
                    .flatten()
                    .map(|b| b.wxid)
            };
            let Some(wxid) = wxid_opt else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("操作已过期，请刷新列表。"), true)
                    .await;
                self.show_blacklist_current_chat_card(
                    m.chat.id,
                    m.message_thread_id,
                    Some(m.message_id),
                )
                .await;
                return;
            };
            let _ = self.store.delete_blacklist(&wxid).await;
            if let Ok(Some(mut b)) = self.store.get_binding_by_wxid(&wxid).await
                && !b.enabled
            {
                b.enabled = true;
                b.updated_at = Utc::now().timestamp();
                let _ = self.store.update_binding(&b).await;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("已移出黑名单并恢复接收消息"), false)
                .await;
            self.show_blacklist_current_chat_card(
                m.chat.id,
                m.message_thread_id,
                Some(m.message_id),
            )
            .await;
            return;
        }
        if let Some(raw_tok) = rest
            .strip_prefix("rm:")
            .or_else(|| rest.strip_prefix("d:"))
        {
            let Some(wxid) = self
                .interactions
                .lock()
                .await
                .resolve_blacklist_target(raw_tok)
            else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("操作已过期，请刷新列表。"), true)
                    .await;
                self.show_blacklist_card(m.chat.id, m.message_thread_id, Some(m.message_id))
                    .await;
                return;
            };
            let _ = self.store.delete_blacklist(&wxid).await;
            if let Ok(Some(mut b)) = self.store.get_binding_by_wxid(&wxid).await
                && !b.enabled
            {
                b.enabled = true;
                b.updated_at = Utc::now().timestamp();
                let _ = self.store.update_binding(&b).await;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("已移出黑名单并恢复接收消息"), false)
                .await;
            self.show_blacklist_card(m.chat.id, m.message_thread_id, Some(m.message_id))
                .await;
            return;
        }
        let is_cur_add = rest == "cur:add" || rest.starts_with("cur:add:") || rest.starts_with("cur:");
        if is_cur_add || rest.starts_with("addpick:") {
            let (wxid_opt, pick_note) = if rest == "cur:add" {
                (
                    self.store
                        .get_binding_by_tg(m.chat.id, m.message_thread_id)
                        .await
                        .ok()
                        .flatten()
                        .map(|b| b.wxid),
                    String::new(),
                )
            } else {
                let raw_tok = rest
                    .strip_prefix("cur:add:")
                    .or_else(|| rest.strip_prefix("cur:"))
                    .or_else(|| rest.strip_prefix("addpick:"))
                    .unwrap_or("");
                let mut inter = self.interactions.lock().await;
                let resolved = inter.resolve_blacklist_target(raw_tok);
                let note = inter
                    .blacklist_pick_notes
                    .remove(raw_tok)
                    .unwrap_or_default();
                (resolved, note)
            };
            let Some(wxid_owned) = wxid_opt else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("操作已过期，请刷新列表。"), true)
                    .await;
                if is_cur_add {
                    self.show_blacklist_current_chat_card(
                        m.chat.id,
                        m.message_thread_id,
                        Some(m.message_id),
                    )
                    .await;
                } else {
                    self.show_blacklist_card(m.chat.id, m.message_thread_id, Some(m.message_id))
                        .await;
                }
                return;
            };
            let wxid = wxid_owned.as_str();
            let is_room = wxid.ends_with("@chatroom") || wxid.ends_with("@im.chatroom");
            let (title, _) = self.conversation_meta(wxid, is_room).await;
            let verify_flag = self
                .store
                .get_contact(wxid)
                .await
                .ok()
                .flatten()
                .and_then(|c| c.verify_flag);
            let kind = classify_blacklist_kind(wxid, verify_flag);
            let now = Utc::now().timestamp_millis();
            let _ = self
                .store
                .upsert_blacklist(&BlacklistEntry {
                    wxid: wxid.to_string(),
                    name: title,
                    kind,
                    note: pick_note,
                    source: "telegram".into(),
                    created_at: now,
                    updated_at: now,
                })
                .await;
            if let Ok(Some(mut b)) = self.store.get_binding_by_wxid(wxid).await
                && b.enabled
            {
                b.enabled = false;
                b.updated_at = Utc::now().timestamp();
                let _ = self.store.update_binding(&b).await;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("已加入黑名单"), false)
                .await;
            if is_cur_add {
                self.show_blacklist_current_chat_card(
                    m.chat.id,
                    m.message_thread_id,
                    Some(m.message_id),
                )
                .await;
            } else {
                self.show_blacklist_detail_card(
                    m.chat.id,
                    m.message_thread_id,
                    wxid,
                    Some(m.message_id),
                )
                .await;
            }
        }
    }

    /// Exact `origin/v6` `/sync` command with live progress card edited in-place upon completion.
    pub(crate) async fn handle_sync_command(self: &Arc<Self>, msg: &TgMessage, raw_arg: &str) {
        let en = self.is_en().await;
        let Some(wxid) = self.active_wxid().await else {
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    if en {
                        "Please log in to WeChat first."
                    } else {
                        "请先登录微信"
                    },
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        ..Default::default()
                    },
                )
                .await;
            return;
        };

        let force_all = raw_arg.trim().eq_ignore_ascii_case("all");
        let is_group = msg.chat.id < 0;
        let base_opts = SendOptions {
            topic_id: msg.message_thread_id,
            ..Default::default()
        };

        if is_group && !force_all {
            if msg.chat.is_forum == Some(true) && msg.message_thread_id.is_none() {
                let _ = self
                    .tg
                    .send_message(
                        msg.chat.id,
                        "请在具体话题内执行此命令，不要在 General 总话题操作。",
                        &base_opts,
                    )
                    .await;
                return;
            }
            let _route_guard = self.group_create_lock.read().await;
            let Ok(Some(bound)) = self
                .store
                .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                .await
            else {
                let _ = self
                    .tg
                    .send_message(
                        msg.chat.id,
                        if en {
                            "This group is not bound yet."
                        } else {
                            "该群组暂未绑定"
                        },
                        &base_opts,
                    )
                    .await;
                return;
            };
            let compat = self.is_compat_mode(msg.chat.id).await;
            let start_html = if bound.is_room {
                "<b>⏳ 正在同步微信群及全部群成员信息…</b>"
            } else {
                "<b>⏳ 正在同步微信联系人最新资料…</b>"
            };
            let start_rich = html_to_rich_html(start_html);
            let progress_id = self
                .tg
                .deliver_rich_card(
                    msg.chat.id,
                    start_html,
                    Some(&start_rich),
                    None,
                    None,
                    &base_opts,
                    compat,
                )
                .await
                .ok();

            if bound.is_room
                && (bound.wxid.ends_with("@chatroom") || bound.wxid.ends_with("@im.chatroom"))
            {
                let mut actual_name = bound.title.clone();
                let mut remark = String::new();
                let mut avatar_url = String::new();
                if let Ok((_, rooms)) = self
                    .wx
                    .get_contact_details(&wxid, std::slice::from_ref(&bound.wxid))
                    .await
                    && let Some(r) = rooms.into_iter().next()
                {
                    if !r.name.trim().is_empty() {
                        actual_name = r.name.clone();
                    }
                    remark = r.remark.clone();
                    avatar_url = r.avatar_url.clone();
                    let _ = self.store.upsert_room(&r).await;
                }
                let member_count = match self
                    .wx
                    .get_chatroom_members_with_avatars(&wxid, &bound.wxid)
                    .await
                {
                    Ok((members, _)) => {
                        let n = members.len();
                        let _ = self.store.upsert_room_members(&members).await;
                        n
                    }
                    Err(_) => self
                        .store
                        .list_room_members(&bound.wxid)
                        .await
                        .map(|m| m.len())
                        .unwrap_or(0),
                };
                let target_title = self
                    .group_title(true, &actual_name, &remark, &bound.wxid)
                    .await;
                let tg_synced = self
                    .sync_telegram_binding_metadata_opts(&bound, &target_title, &avatar_url, false, true)
                    .await;
                let done_html = [
                    "<b>✅ 微信群信息同步完成</b>".to_string(),
                    [
                        format!("群实际名称：<code>{}</code>", escape_html(&actual_name)),
                        format!(
                            "群备注：<code>{}</code>",
                            escape_html(if remark.is_empty() { "未设置" } else { &remark })
                        ),
                        format!("群成员资料：<code>共 {member_count} 人</code>"),
                        format!(
                            "Telegram 群同步：<code>{}</code>",
                            if tg_synced { "已同步头像与群名" } else { "已更新本地绑定资料" }
                        ),
                    ]
                    .join("\n"),
                    "<i>提示：在机器人私聊发送 /sync 或群内发送 /sync all 可全量同步全部联系人、群组及所有群成员。</i>".into(),
                ]
                .join("\n\n");
                let done_rich = html_to_rich_html(&done_html);
                let _ = self
                    .tg
                    .deliver_rich_card(
                        msg.chat.id,
                        &done_html,
                        Some(&done_rich),
                        None,
                        progress_id,
                        &base_opts,
                        compat,
                    )
                    .await;
                return;
            }

            // 1-on-1 contact / official account sync
            let done_html = match self
                .wx
                .get_contact_details_with_ext(&wxid, std::slice::from_ref(&bound.wxid))
                .await
            {
                Ok((contacts, _, official_exts)) => {
                    for (official_wxid, ext) in official_exts {
                        if let Some(st) = ext.service_type {
                            let _ = self
                                .store
                                .set_app_setting(
                                    &format!("official-service-type:{official_wxid}"),
                                    &st.to_string(),
                                )
                                .await;
                        }
                        if let Some(menu) = ext.menu_json {
                            let _ = self
                                .store
                                .set_app_setting(&format!("official-menu:{official_wxid}"), &menu)
                                .await;
                        }
                    }
                    if let Some(c) = contacts.into_iter().next() {
                        let _ = self.store.upsert_contact(&c).await;
                        let target_title = self
                            .group_title(false, &c.nickname, &c.remark, &c.wxid)
                            .await;
                        let tg_synced = self
                            .sync_telegram_binding_metadata_opts(
                                &bound,
                                &target_title,
                                &c.avatar_url,
                                false,
                                true,
                            )
                            .await;
                        let mut lines = vec![
                            format!("昵称：<code>{}</code>", escape_html(&c.nickname)),
                            format!(
                                "备注：<code>{}</code>",
                                escape_html(if c.remark.is_empty() { "未设置" } else { &c.remark })
                            ),
                        ];
                        if !c.alias.is_empty() {
                            lines.push(format!("微信号：<code>{}</code>", escape_html(&c.alias)));
                        }
                        lines.push(format!(
                            "Telegram 群同步：<code>{}</code>",
                            if tg_synced { "已同步头像与群名" } else { "已更新本地绑定资料" }
                        ));
                        format!("<b>✅ 微信联系人同步完成</b>\n\n{}", lines.join("\n"))
                    } else {
                        "<b>❌ 同步失败</b>\n\n未能从微信接口获取到该联系人的最新资料。".into()
                    }
                }
                Err(e) => format!("<b>❌ 同步失败</b>\n\n{}", escape_html(&e.to_string())),
            };
            let done_rich = html_to_rich_html(&done_html);
            let _ = self
                .tg
                .deliver_rich_card(
                    msg.chat.id,
                    &done_html,
                    Some(&done_rich),
                    None,
                    progress_id,
                    &base_opts,
                    compat,
                )
                .await;
            return;
        }

        // Private chat or `/sync all`
        static FULL_SYNC_ACTIVE: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        if FULL_SYNC_ACTIVE
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_err()
        {
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    "⏳ 微信资料全量同步正在进行中，请稍候完成。",
                    &base_opts,
                )
                .await;
            return;
        }
        let start_html = "<b>⏳ 正在全量同步微信资料…</b>\n\n正在从微信接口同步：个人联系人、全部微信群以及群内所有成员信息，请稍候。";
        let start_rich = html_to_rich_html(start_html);
        let compat = self.compatible_display(msg.chat.id).await || !self.cfg.rich_messages_enabled;
        let progress_id = self
            .tg
            .deliver_rich_card(
                msg.chat.id,
                start_html,
                Some(&start_rich),
                None,
                None,
                &base_opts,
                compat,
            )
            .await
            .ok();

        let bridge = Arc::clone(self);
        let chat_id = msg.chat.id;
        let topic_id = msg.message_thread_id;
        tokio::spawn(async move {
            struct ResetGuard;
            impl Drop for ResetGuard {
                fn drop(&mut self) {
                    FULL_SYNC_ACTIVE.store(false, std::sync::atomic::Ordering::SeqCst);
                }
            }
            let _reset = ResetGuard;
            let started = std::time::Instant::now();
            bridge.run_directory_sync_now(&wxid).await;
            let contacts = bridge
                .store
                .list_contacts(None, 5000)
                .await
                .unwrap_or_default();
            let official_cnt = contacts
                .iter()
                .filter(|c| {
                    !c.wxid.ends_with("@openim") && is_official_verify_flag(c.verify_flag) == Some(true)
                })
                .count();
            let personal_cnt = contacts
                .iter()
                .filter(|c| {
                    c.wxid.ends_with("@openim") || is_official_verify_flag(c.verify_flag) == Some(false)
                })
                .count();
            let rooms = bridge
                .store
                .list_rooms(None, 2000)
                .await
                .unwrap_or_default();
            let room_cnt = rooms.len();
            let mut tg_synced_cnt = 0usize;
            if let Ok(all_bindings) = bridge.store.list_bindings().await {
                let contact_map: std::collections::HashMap<&str, (&str, &str, &str)> = contacts
                    .iter()
                    .map(|c| {
                        (
                            c.wxid.as_str(),
                            (c.nickname.as_str(), c.remark.as_str(), c.avatar_url.as_str()),
                        )
                    })
                    .collect();
                let room_map: std::collections::HashMap<&str, (&str, &str, &str)> = rooms
                    .iter()
                    .map(|r| {
                        (
                            r.chatroom_id.as_str(),
                            (r.name.as_str(), r.remark.as_str(), r.avatar_url.as_str()),
                        )
                    })
                    .collect();
                for original in all_bindings {
                    let _route_guard = bridge.group_create_lock.read().await;
                    if bridge.active_wxid().await.as_deref() != Some(&wxid) {
                        return;
                    }
                    let Ok(Some(b)) = bridge
                        .store
                        .get_binding_by_tg(original.tg_chat_id, original.tg_topic_id)
                        .await
                    else {
                        continue;
                    };
                    if b.wxid != original.wxid {
                        continue;
                    }
                    if let Some(&(name, remark, avatar)) = if b.is_room {
                        room_map.get(b.wxid.as_str())
                    } else {
                        contact_map.get(b.wxid.as_str())
                    } {
                        let title = bridge.group_title(b.is_room, name, remark, &b.wxid).await;
                        if bridge
                            .sync_telegram_binding_metadata_opts(&b, &title, avatar, false, true)
                            .await
                        {
                            tg_synced_cnt += 1;
                        }
                    }
                }
            }
            let elapsed_s = started.elapsed().as_secs_f32();
            if let Some(ref wui) = bridge.webui_state {
                wui.publish_event(bridge_webui::WebUiEvent::Contacts);
            }
            let done_html = [
                "<b>✅ 微信资料全量同步完成</b>".to_string(),
                [
                    format!("个人联系人：<code>{personal_cnt} 位</code>"),
                    format!("公众号：<code>{official_cnt} 个</code>"),
                    format!("微信群聊：<code>{room_cnt} 个</code>"),
                    format!("Telegram 绑定群更新：<code>{tg_synced_cnt} 个</code>"),
                    format!("耗时：<code>{elapsed_s:.1}s</code>"),
                ]
                .join("\n"),
                "<i>已刷新本地缓存，可直接通过 /user、/official、/room、/info、/at 查看最新信息。</i>".into(),
            ]
            .join("\n\n");
            let done_rich = html_to_rich_html(&done_html);
            let _ = bridge
                .tg
                .deliver_rich_card(
                    chat_id,
                    &done_html,
                    Some(&done_rich),
                    None,
                    progress_id,
                    &SendOptions {
                        topic_id,
                        ..Default::default()
                    },
                    compat,
                )
                .await;
        });
    }

    /// Handles `/settings` (`st:` / `cfg:` / `lang:switch`), `/message` (`message`), and `/forward` (`forward`) callbacks.
    pub(crate) async fn handle_v6_toggle_callback(
        self: &Arc<Self>,
        cb: &TgCallbackQuery,
        data: &str,
    ) -> bool {
        let Some(m) = cb.message.as_ref() else {
            return false;
        };
        if let Some(key) = data.strip_prefix("intro:") {
            self.welcome_action(cb, key).await;
            return true;
        }
        if let Some(action) = data.strip_prefix("ob:") {
            self.onboarding_action(cb, action).await;
            return true;
        }
        let card_ref = m.card_ref(Some(cb.from.id));
        let compat = self.compatible_display(m.chat.id).await || !self.cfg.rich_messages_enabled;
        if data == "st:close" {
            let _ = self.tg.dismiss_rich_card(m, Some(cb.from.id), None).await;
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return true;
        }
        if data == "lang:switch" {
            let snapshot = {
                let mut cfg = self.runtime_cfg.write().await;
                cfg.language = if cfg.language.starts_with("en") {
                    "zh-CN".into()
                } else {
                    "en-US".into()
                };
                cfg.clone()
            };
            let _ = self.store.save_v6_bot_config(&snapshot).await;
            let (html, rich_html, kb) = render_settings_card(&snapshot);
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    Some(&rich_html),
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        topic_id: m.message_thread_id,
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            let _ = self
                .tg
                .set_my_commands(&welcome::commands_for(&snapshot.language))
                .await;
            let toast = if snapshot.language.starts_with("en") {
                "Language changed to English"
            } else {
                "语言已切换为中文"
            };
            let _ = self.tg.answer_callback_query(&cb.id, Some(toast), false).await;
            return true;
        }
        if let Some(key) = data.strip_prefix("st:").or_else(|| data.strip_prefix("cfg:")) {
            let mut cfg = self.runtime_cfg.write().await;
            if crate::interactions::apply_settings_toggle(&mut cfg, key).is_some() {
                set_bot_ui_emoji_enabled(cfg.bot_ui_emoji);
                let snapshot = cfg.clone();
                drop(cfg);
                let _ = self.store.save_v6_bot_config(&snapshot).await;
                if matches!(key, "collapseConsecutiveSender" | "collapse_consecutive_sender")
                    && !snapshot.collapse_consecutive_sender
                {
                    self.sender_streak.clear();
                }
                if matches!(key, "autoArchive" | "auto_archive") && snapshot.auto_archive {
                    self.trigger_auto_archive_sweep();
                }
                let (html, rich_html, kb) = render_settings_card(&snapshot);
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        m.chat.id,
                        &html,
                        Some(&rich_html),
                        None,
                        Some(&card_ref),
                        &SendOptions {
                            topic_id: m.message_thread_id,
                            reply_markup: Some(kb),
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                return true;
            }
        }
        if let Some(key) = data.strip_prefix("message:") {
            let en = self.runtime_cfg.read().await.language.starts_with("en");
            if let Ok(Some(mut b)) = self
                .store
                .get_binding_by_tg(m.chat.id, m.message_thread_id)
                .await
            {
                if key != guard::toggle_key(&b) {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Binding changed. Please run the command again."
                            } else {
                                "绑定已改变，请重新发送命令。"
                            }),
                            true,
                        )
                        .await;
                    return true;
                }
                b.enabled = !b.enabled;
                b.updated_at = Utc::now().timestamp();
                if self.store.update_binding(&b).await.is_err() {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Binding changed or save failed. Please check again."
                            } else {
                                "绑定已改变或保存失败，请重新检查"
                            }),
                            true,
                        )
                        .await;
                    return true;
                }
                // Sync mute state into blacklist table matching `origin/v6:syncReceiveState`.
                if !b.enabled {
                    let verify_flag = self
                        .store
                        .get_contact(&b.wxid)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|c| c.verify_flag);
                    let kind = if b.is_room {
                        1
                    } else {
                        classify_blacklist_kind(&b.wxid, verify_flag)
                    };
                    let now = Utc::now().timestamp_millis();
                    let _ = self
                        .store
                        .upsert_blacklist(&BlacklistEntry {
                            wxid: b.wxid.clone(),
                            name: b.title.clone(),
                            kind,
                            note: String::new(),
                            source: "group".into(),
                            created_at: now,
                            updated_at: now,
                        })
                        .await;
                } else {
                    let _ = self.store.delete_blacklist(&b.wxid).await;
                }
                let (html, rich_html, kb) =
                    render_receive_status_card(b.enabled, &guard::toggle_key(&b), en);
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        m.chat.id,
                        &html,
                        Some(&rich_html),
                        None,
                        Some(&card_ref),
                        &SendOptions {
                            topic_id: m.message_thread_id,
                            reply_markup: Some(kb),
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            } else {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "This group is not bound yet"
                        } else {
                            "该群组暂未绑定"
                        }),
                        true,
                    )
                    .await;
            }
            return true;
        }
        if let Some(key) = data.strip_prefix("forward:") {
            let en = self.runtime_cfg.read().await.language.starts_with("en");
            if let Ok(Some(mut b)) = self
                .store
                .get_binding_by_tg(m.chat.id, m.message_thread_id)
                .await
            {
                if key != guard::toggle_key(&b) {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Binding changed. Please run the command again."
                            } else {
                                "绑定已改变，请重新发送命令。"
                            }),
                            true,
                        )
                        .await;
                    return true;
                }
                b.forward_others = !b.forward_others;
                b.updated_at = Utc::now().timestamp();
                if self.store.update_binding(&b).await.is_err() {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Binding changed or save failed. Please check again."
                            } else {
                                "绑定已改变或保存失败，请重新检查"
                            }),
                            true,
                        )
                        .await;
                    return true;
                }
                let (html, rich_html, kb) =
                    render_forward_status_card(b.forward_others, &guard::toggle_key(&b), en);
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        m.chat.id,
                        &html,
                        Some(&rich_html),
                        None,
                        Some(&card_ref),
                        &SendOptions {
                            topic_id: m.message_thread_id,
                            reply_markup: Some(kb),
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            } else {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "This group is not bound yet"
                        } else {
                            "该群组暂未绑定"
                        }),
                        true,
                    )
                    .await;
            }
            return true;
        }
        if let Some(menu) = data.strip_prefix("df:") {
            let _route_guard = self.group_create_lock.read().await;
            let self_wxid = self.active_wxid().await.unwrap_or_default();
            let binding = self.resolve_group_session(menu, m).await;
            if let Some(binding) = binding.filter(|b| {
                !b.is_room
                    && !b.wxid.ends_with("@chatroom")
                    && !b.wxid.ends_with("@im.chatroom")
                    && b.wxid != self_wxid
                    && !is_system_wechat_id(&b.wxid)
            }) {
                let wxid = binding.wxid;
                let friend = self.store.get_contact(&wxid).await.ok().flatten();
                if friend.as_ref().is_some_and(|f| {
                    !f.wxid.ends_with("@openim")
                        && is_official_verify_flag(f.verify_flag) == Some(true)
                }) {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("公众号不支持删除好友操作"), true)
                        .await;
                    return true;
                }
                let display_name = friend
                    .as_ref()
                    .map(|f| f.display_name().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        if !binding.title.trim().is_empty() {
                            binding.title.clone()
                        } else {
                            wxid.clone()
                        }
                    });
                // Do not consume `group_sessions` before final confirmation so cancel/back still works.
                let tok = self
                    .interactions
                    .lock()
                    .await
                    .register_callback(PendingCallbackAction::DeleteFriendConfirm {
                        wxid: wxid.clone(),
                        display_name: display_name.clone(),
                    });
                let kb = InlineKeyboardMarkup::single_row(vec![
                    InlineButton::callback("⚠️ 确认删除好友", format!("dfc:{tok}"))
                        .with_style("danger"),
                    InlineButton::callback("取消", format!("gm:cancel:{menu}")),
                ]);
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("请再次确认删除操作"), false)
                    .await;
                let html = format!(
                    "<b>⚠️ 确认删除微信好友？</b>\n\n目标好友：<b>{}</b>\n微信 ID：<code>{}</code>\n\n<i>此操作将在微信端直接删除该好友且不可撤销；本地联系人缓存和绑定关系会一并解除，Telegram 已有聊天记录不会被删除。</i>",
                    escape_html(&display_name),
                    escape_html(&wxid)
                );
                let rh = html_to_rich_html(&html);
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        m.chat.id,
                        &html,
                        Some(&rh),
                        None,
                        Some(&card_ref),
                        &SendOptions {
                            topic_id: m.message_thread_id,
                            reply_markup: Some(kb),
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
            } else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("操作已过期"), true)
                    .await;
            }
            return true;
        }
        if let Some(tok) = data.strip_prefix("dfc:") {
            let action = self.interactions.lock().await.callbacks.remove(tok);
            if let Some(PendingCallbackAction::DeleteFriendConfirm {
                wxid,
                display_name,
            }) = action
            {
                let Some(self_wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("请先登录微信"), true)
                        .await;
                    return true;
                };
                let _guard = self.group_create_lock.write().await;
                if !matches!(self.store.get_binding_by_tg(m.chat.id, m.message_thread_id).await, Ok(Some(b)) if !b.is_room && b.wxid == wxid)
                {
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("好友绑定已改变，请重新操作"), true)
                        .await;
                    return true;
                }
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("正在删除好友…"), false)
                    .await;
                let res = self.wx.delete_friend(&self_wxid, &wxid).await;
                let text = match res {
                    Ok(()) => {
                        if let Ok(Some(current)) = self.store.get_binding_by_wxid(&wxid).await {
                            self.forget_route(&current).await;
                        }
                        let _ = self.store.delete_contact(&wxid).await;
                        if let Some(ws) = &self.webui_state {
                            ws.publish_event(bridge_webui::WebUiEvent::Contacts);
                        }
                        if !matches!(self.store.delete_binding(&wxid).await, Ok(true)) {
                            format!(
                                "<b>⚠️ 微信好友已删除，但本地解绑失败</b>\n\n好友：<code>{}</code> (<code>{}</code>)\n\n<i>请手动核对当前群组绑定。</i>",
                                escape_html(&display_name),
                                escape_html(&wxid)
                            )
                        } else {
                            format!(
                                "<b>✅ 已删除微信好友</b>\n\n好友：<code>{}</code> (<code>{}</code>)\n\n<i>已同步清理本地联系人缓存与绑定关系。</i>",
                                escape_html(&display_name),
                                escape_html(&wxid)
                            )
                        }
                    }
                    Err(e) => format!(
                        "<b>❌ 删除好友失败</b>\n\n{}",
                        escape_html(&e.to_string())
                    ),
                };
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        m.chat.id,
                        &text,
                        None,
                        None,
                        Some(&card_ref),
                        &SendOptions {
                            topic_id: m.message_thread_id,
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
            } else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("操作已过期"), true)
                    .await;
            }
            return true;
        }
        false
    }

    /// Exact `origin/v6` interactive `/orphans` scan & management card (`TelegramOrphanCommandHandler`).
    pub(crate) async fn show_orphans_card(
        &self,
        chat_id: i64,
        edit_ref: Option<&telegram::CardMessageRef>,
    ) {
        let en = self.is_en().await;
        let compat = self.is_compat_mode(chat_id).await;
        let owner_id = self.owner_id();
        if chat_id != owner_id {
            let _ = self
                .tg
                .send_message(
                    chat_id,
                    if en {
                        "Please run /orphans in a private chat with the bot."
                    } else {
                        "请在与机器人的私聊中使用 /orphans 扫描和清理未绑定的孤儿群。"
                    },
                    &SendOptions::default(),
                )
                .await;
            return;
        }
        let Some(user) = self.user_mtproto.as_ref() else {
            let _ = self
                .tg
                .send_message(
                    chat_id,
                    if en {
                        "Please log in to your Telegram user account first."
                    } else {
                        "请先登录 Telegram 个人账号。"
                    },
                    &SendOptions::default(),
                )
                .await;
            return;
        };
        if user.self_user_id().await != Some(owner_id) {
            let _ = self
                .tg
                .send_message(
                    chat_id,
                    if en {
                        "Please log in to the bot owner's Telegram user account first."
                    } else {
                        "请先登录机器人主人的 Telegram 个人账号。"
                    },
                    &SendOptions::default(),
                )
                .await;
            return;
        }

        // Snapshot protected/bound IDs fail-closed without holding `group_create_lock.write()` across MTProto RPCs.
        let mut protected: std::collections::HashSet<i64> = match self
            .store
            .protected_group_ids()
            .await
        {
            Ok(ids) => ids.into_iter().collect(),
            Err(e) => {
                let html = format!(
                    "❌ 读取受保护群列表失败，已中止扫描：{}",
                    escape_html(&e.to_string())
                );
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        chat_id,
                        &html,
                        None,
                        None,
                        edit_ref,
                        &SendOptions::default(),
                        compat,
                    )
                    .await;
                return;
            }
        };
        match self.store.list_bindings().await {
            Ok(bindings) => protected.extend(bindings.into_iter().map(|b| b.tg_chat_id)),
            Err(e) => {
                let html = format!(
                    "❌ 读取已绑定群列表失败，已中止扫描：{}",
                    escape_html(&e.to_string())
                );
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        chat_id,
                        &html,
                        None,
                        None,
                        edit_ref,
                        &SendOptions::default(),
                        compat,
                    )
                    .await;
                return;
            }
        }

        let dialogs = match user.dialog_snapshots().await {
            Ok(d) => d,
            Err(e) => {
                let html = format!("❌ 扫描孤儿群失败：{}", escape_html(&e.to_string()));
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        chat_id,
                        &html,
                        None,
                        None,
                        edit_ref,
                        &SendOptions::default(),
                        compat,
                    )
                    .await;
                return;
            }
        };

        let mut orphans: Vec<OrphanEntry> = Vec::new();
        let mut skipped_counts: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let mut truncated = false;
        let mut flood_wait_secs: Option<u64> = None;
        let mut rpc_count = 0usize;
        for snap in dialogs {
            let id = snap.chat_id;
            if id >= 0 || id <= -1_000_000_000_000 {
                continue;
            }
            if !snap.is_active_basic_group || snap.participants_count != Some(2) {
                *skipped_counts.entry("非仅你与 Bot 双人群".into()).or_insert(0) += 1;
                continue;
            }
            if protected.contains(&id) {
                *skipped_counts.entry("已绑定/受保护".into()).or_insert(0) += 1;
                continue;
            }
            if orphans.len() >= 100 || rpc_count >= 100 {
                truncated = true;
                break;
            }
            rpc_count += 1;
            let (ids, creator) = match user.basic_participants(id).await {
                Ok(v) => v,
                Err(err) => {
                    if let Some(wait) = parse_flood_wait_secs(&err.to_string()) {
                        flood_wait_secs = Some(wait);
                        break;
                    }
                    *skipped_counts.entry("读取成员失败".into()).or_insert(0) += 1;
                    continue;
                }
            };
            if ids.len() != 2 || !ids.contains(&self.bot_id) || !ids.contains(&owner_id) {
                *skipped_counts.entry("非仅你与 Bot 双人群".into()).or_insert(0) += 1;
                continue;
            }
            orphans.push(OrphanEntry {
                chat_id: id,
                title: snap.title,
                archived: snap.archived,
                is_owner_creator: creator == Some(owner_id),
                date_ts: (snap.last_message_date > 0).then_some(snap.last_message_date),
            });
        }
        // Sort oldest-first so stale orphan groups appear first (`v6` parity).
        orphans.sort_by_key(|o| o.date_ts.unwrap_or(i64::MAX));

        if orphans.is_empty() {
            let kb = InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                "重新扫描",
                "orp:rescan",
            )]);
            let empty_msg = match flood_wait_secs {
                Some(wait) => format!(
                    "✅ 未发现未绑定的双人孤儿群。\n\n⚠️ 扫描过程中触发 Telegram 频率限制（FloodWait {wait}s），部分群组未能完成校验，请稍后重试。"
                ),
                None => "✅ 未发现未绑定的双人孤儿群。".to_string(),
            };
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    chat_id,
                    &empty_msg,
                    None,
                    None,
                    edit_ref,
                    &SendOptions {
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            return;
        }

        let token = {
            let mut inter = self.interactions.lock().await;
            let now = std::time::Instant::now();
            inter
                .orphan_sessions
                .retain(|_, s| now.duration_since(s.created).as_secs() < 600);
            let tok = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
            inter.orphan_sessions.insert(
                tok.clone(),
                OrphanScanSession {
                    orphans: orphans.clone(),
                    created: now,
                },
            );
            tok
        };

        let unarchived_count = orphans.iter().filter(|o| !o.archived).count();
        let deletable_count = orphans.iter().filter(|o| o.is_owner_creator).count();
        let _ = skipped_counts;
        let mut lines = vec![
            format!("<b>🧹 扫描到 {} 个未绑定双人孤儿群</b>", orphans.len()),
            String::new(),
            "安全筛选条件：未在绑定表、非管理话题群、普通群、且实时校验群成员<b>严格为 2 人（仅你和当前 Bot）</b>。".to_string(),
            format!(
                "状态统计：主列表未归档 <b>{}</b> 个 · 已归档 <b>{}</b> 个 · 可安全清理（你是群主）<b>{}</b> 个",
                unarchived_count,
                orphans.len() - unarchived_count,
                deletable_count
            ),
        ];
        if let Some(wait) = flood_wait_secs {
            lines.push(format!(
                "⚠️ 扫描触发 Telegram 频率限制（FloodWait {wait}s），仅展示已校验的部分结果。"
            ));
        }
        if truncated {
            lines.push("⚠️ 候选群数量较多，本次仅展示前 100 个已实时校验的结果。".to_string());
        }
        lines.push(String::new());
        for item in orphans.iter().take(20) {
            let mut flags = Vec::new();
            if item.archived {
                flags.push("已归档");
            }
            if !item.is_owner_creator {
                flags.push("非群主-不可删除");
            }
            let tag = if flags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", flags.join(" · "))
            };
            let date_suffix = item
                .date_ts
                .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
                .map(|dt| format!(" · {}", dt.format("%Y-%m-%d")))
                .unwrap_or_else(|| " · 未知时间".into());
            lines.push(format!(
                "• <b>{}</b> (<code>{}</code>){date_suffix}{tag}",
                escape_html(&item.title),
                item.chat_id
            ));
        }
        if orphans.len() > 20 {
            lines.push(format!("…及其他 <b>{}</b> 个群", orphans.len() - 20));
        }
        lines.push(String::new());
        lines.push(
            "⚠️ 提示：选择「清理并删除」会进入二次确认，确认后将永久解散群组并删除聊天记录；如只想收起，可先点「仅归档」。".to_string(),
        );

        let mut kb_rows = Vec::new();
        if unarchived_count > 0 {
            kb_rows.push(vec![
                InlineButton::callback(
                    format!("📦 仅归档未归档的 {unarchived_count} 个群（不删记录）"),
                    format!("orp:arc:{token}"),
                )
                .with_style("primary"),
            ]);
        }
        if deletable_count > 0 {
            kb_rows.push(vec![
                InlineButton::callback(
                    format!("🗑 清理并删除这 {deletable_count} 个孤儿群…"),
                    format!("orp:ask:{token}"),
                )
                .with_style("danger"),
            ]);
        }
        kb_rows.push(vec![
            InlineButton::callback("🔄 重新扫描", "orp:rescan"),
            InlineButton::callback("取消", format!("orp:cancel:{token}")),
        ]);
        let html = lines.join("\n");
        let _ = self
            .tg
            .deliver_rich_card_ref(
                chat_id,
                &html,
                None,
                None,
                edit_ref,
                &SendOptions {
                    reply_markup: Some(InlineKeyboardMarkup { rows: kb_rows }),
                    ..Default::default()
                },
                compat,
            )
            .await;
    }

    pub(crate) async fn handle_orphans_callback(&self, cb: &TgCallbackQuery, data: &str) {
        let Some(m) = cb.message.as_ref() else {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        };
        if cb.from.id != self.owner_id() {
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("仅机器人主人可操作。"), true)
                .await;
            return;
        }
        let card_ref = m.card_ref(Some(cb.from.id));
        let compat = self.is_compat_mode(m.chat.id).await;
        let mut parts = data.split(':');
        let _prefix = parts.next();
        let action = parts.next().unwrap_or("");
        let token = parts.next().unwrap_or("");

        if action == "cancel" {
            if !token.is_empty() {
                self.interactions.lock().await.orphan_sessions.remove(token);
            }
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    "已取消孤儿群操作，未删除任何群组或聊天记录。",
                    None,
                    None,
                    Some(&card_ref),
                    &SendOptions::default(),
                    compat,
                )
                .await;
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("已取消"), false)
                .await;
            return;
        }

        if action == "rescan" {
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("正在重新扫描…"), false)
                .await;
            self.show_orphans_card(m.chat.id, Some(&card_ref)).await;
            return;
        }

        let Some(user) = self.user_mtproto.as_ref() else {
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("请先登录 Telegram 个人账号。"), true)
                .await;
            return;
        };

        let session = {
            let mut inter = self.interactions.lock().await;
            let now = std::time::Instant::now();
            inter
                .orphan_sessions
                .retain(|_, s| now.duration_since(s.created).as_secs() < 600);
            if action == "del" {
                inter.orphan_sessions.remove(token)
            } else {
                inter.orphan_sessions.get(token).cloned()
            }
        };
        let Some(session) = session else {
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some("操作已过期或已执行，请重新发送 /orphans 扫描。"),
                    true,
                )
                .await;
            return;
        };

        if action == "arc" {
            let targets: Vec<i64> = session
                .orphans
                .iter()
                .filter(|o| !o.archived)
                .map(|o| o.chat_id)
                .collect();
            if targets.is_empty() {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("没有需要归档的孤儿群。"), false)
                    .await;
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(&format!("正在归档 {} 个孤儿群…", targets.len())),
                    false,
                )
                .await;
            let protected: std::collections::HashSet<i64> = match self
                .store
                .protected_group_ids()
                .await
            {
                Ok(ids) => ids.into_iter().collect(),
                Err(e) => {
                    let html = format!(
                        "❌ 读取受保护群列表失败，已中止归档：{}",
                        escape_html(&e.to_string())
                    );
                    let _ = self
                        .tg
                        .deliver_rich_card_ref(
                            m.chat.id,
                            &html,
                            None,
                            None,
                            Some(&card_ref),
                            &SendOptions::default(),
                            compat,
                        )
                        .await;
                    return;
                }
            };
            let mut verified = Vec::with_capacity(targets.len());
            let mut skip_reasons: std::collections::BTreeMap<&'static str, usize> =
                std::collections::BTreeMap::new();
            let mut flood_wait_secs: Option<u64> = None;
            for cid in targets {
                let still_unbound = !protected.contains(&cid)
                    && matches!(self.store.get_binding_by_tg(cid, None).await, Ok(None));
                if !still_unbound {
                    *skip_reasons.entry("已重新绑定/受保护").or_insert(0) += 1;
                    continue;
                }
                match user.basic_participants(cid).await {
                    Ok((ids, _))
                        if ids.len() == 2
                            && ids.contains(&self.bot_id)
                            && ids.contains(&self.owner_id()) =>
                    {
                        verified.push(cid);
                    }
                    Ok(_) => {
                        *skip_reasons.entry("群成员已变化").or_insert(0) += 1;
                    }
                    Err(err) => {
                        if let Some(wait) = parse_flood_wait_secs(&err.to_string()) {
                            flood_wait_secs = Some(wait);
                            break;
                        }
                        *skip_reasons.entry("读取成员失败").or_insert(0) += 1;
                    }
                }
            }
            let mut archived = 0usize;
            if flood_wait_secs.is_none() {
                for chunk in verified.chunks(20) {
                    match user.archive_chats(chunk, true).await {
                        Ok(()) => archived += chunk.len(),
                        Err(err) => {
                            *skip_reasons.entry("归档接口失败").or_insert(0) += chunk.len();
                            if let Some(wait) = parse_flood_wait_secs(&err.to_string()) {
                                flood_wait_secs = Some(wait);
                                break;
                            } else if err.to_string().contains("FLOOD_WAIT") {
                                flood_wait_secs = Some(60);
                                break;
                            }
                        }
                    }
                }
            }
            let skipped: usize = skip_reasons.values().sum();
            let mut lines = vec![
                "<b>📦 孤儿群归档完成</b>".to_string(),
                format!("• 已归档：<b>{archived}</b> 个（保留全部聊天记录）"),
            ];
            if skipped > 0 {
                let detail = skip_reasons
                    .iter()
                    .map(|(k, v)| format!("{k}×{v}"))
                    .collect::<Vec<_>>()
                    .join("、");
                lines.push(format!("• 已跳过：<b>{skipped}</b> 个（{detail}）"));
            }
            if let Some(wait) = flood_wait_secs {
                lines.push(format!(
                    "⚠️ 触发 Telegram 频率限制（FloodWait {wait}s），已提前停止，请稍后重试。"
                ));
            }
            let kb = InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                "🔄 重新扫描",
                "orp:rescan",
            )]);
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &lines.join("\n"),
                    None,
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            return;
        }

        if action == "ask" {
            let deletable: Vec<&OrphanEntry> = session
                .orphans
                .iter()
                .filter(|o| o.is_owner_creator)
                .collect();
            if deletable.is_empty() {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("没有可由你作为群主删除的孤儿群。"), true)
                    .await;
                return;
            }
            let mut lines = vec![
                format!(
                    "<b>⚠️ 危险操作警告：即将永久解散并删除 {} 个孤儿群</b>",
                    deletable.len()
                ),
                String::new(),
                "• <b>会永久删除这些 Telegram 群组及其全部 Telegram 聊天记录，无法恢复！</b>".to_string(),
                "• 不会影响微信侧群聊或联系人，也不会触碰任何当前已绑定的群。".to_string(),
                "• 删除前会再次逐群实时校验：仍未绑定、群成员<b>严格为 2 人（仅你和当前 Bot）</b>、且你是群主；任一条件不符会自动跳过。".to_string(),
                String::new(),
                format!("<b>待删除列表（共 {} 个）：</b>", deletable.len()),
            ];
            for item in deletable.iter().take(20) {
                let tag = if item.archived { " [已归档]" } else { "" };
                let date_suffix = item
                    .date_ts
                    .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
                    .map(|dt| format!(" · {}", dt.format("%Y-%m-%d")))
                    .unwrap_or_else(|| " · 未知时间".into());
                lines.push(format!(
                    "• <b>{}</b> (<code>{}</code>){date_suffix}{tag}",
                    escape_html(&item.title),
                    item.chat_id
                ));
            }
            if deletable.len() > 20 {
                lines.push(format!("…及其他 <b>{}</b> 个群", deletable.len() - 20));
            }
            let kb = InlineKeyboardMarkup {
                rows: vec![
                    vec![
                        InlineButton::callback(
                            format!("⚠️ 确认永久删除这 {} 个群", deletable.len()),
                            format!("orp:del:{token}"),
                        )
                        .with_style("danger"),
                    ],
                    vec![InlineButton::callback(
                        "返回 / 取消",
                        format!("orp:cancel:{token}"),
                    )],
                ],
            };
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &lines.join("\n"),
                    None,
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("请仔细核对列表后再确认删除"), false)
                .await;
            return;
        }

        if action == "del" {
            let deletable: Vec<OrphanEntry> = session
                .orphans
                .into_iter()
                .filter(|o| o.is_owner_creator)
                .collect();
            if deletable.is_empty() {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some("没有可删除的孤儿群。"), false)
                    .await;
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("开始二次校验并清理…"), false)
                .await;
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &format!(
                        "⏳ 正在二次校验并永久清理 <b>{}</b> 个双人孤儿群，请稍候…",
                        deletable.len()
                    ),
                    None,
                    None,
                    Some(&card_ref),
                    &SendOptions::default(),
                    compat,
                )
                .await;

            let _guard = self.group_create_lock.write().await;
            let protected: std::collections::HashSet<i64> = match self
                .store
                .protected_group_ids()
                .await
            {
                Ok(ids) => ids.into_iter().collect(),
                Err(e) => {
                    let html = format!(
                        "❌ 读取受保护群列表失败，已中止清理：{}",
                        escape_html(&e.to_string())
                    );
                    let _ = self
                        .tg
                        .deliver_rich_card_ref(
                            m.chat.id,
                            &html,
                            None,
                            None,
                            Some(&card_ref),
                            &SendOptions::default(),
                            compat,
                        )
                        .await;
                    return;
                }
            };
            let mut deleted = 0usize;
            let mut skip_reasons: std::collections::BTreeMap<&'static str, usize> =
                std::collections::BTreeMap::new();
            let mut failed = 0usize;
            let mut flood_wait_secs: Option<u64> = None;
            for item in deletable {
                let still_unbound = !protected.contains(&item.chat_id)
                    && matches!(
                        self.store.get_binding_by_tg(item.chat_id, None).await,
                        Ok(None)
                    );
                if !still_unbound {
                    *skip_reasons.entry("已重新绑定/受保护").or_insert(0) += 1;
                    continue;
                }
                let (ids, creator) = match user.basic_participants(item.chat_id).await {
                    Ok(v) => v,
                    Err(err) => {
                        if let Some(wait) = parse_flood_wait_secs(&err.to_string()) {
                            flood_wait_secs = Some(wait);
                            break;
                        } else if err.to_string().contains("FLOOD_WAIT") {
                            flood_wait_secs = Some(60);
                            break;
                        }
                        *skip_reasons.entry("读取成员失败").or_insert(0) += 1;
                        continue;
                    }
                };
                if ids.len() != 2
                    || !ids.contains(&self.bot_id)
                    || !ids.contains(&self.owner_id())
                {
                    *skip_reasons.entry("群成员已变化").or_insert(0) += 1;
                    continue;
                }
                if creator != Some(self.owner_id()) {
                    *skip_reasons.entry("非群主").or_insert(0) += 1;
                    continue;
                }
                match user.delete_or_quit_group(item.chat_id).await {
                    Ok(()) => {
                        deleted += 1;
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    }
                    Err(err) => {
                        failed += 1;
                        if let Some(wait) = parse_flood_wait_secs(&err.to_string()) {
                            flood_wait_secs = Some(wait);
                            break;
                        } else if err.to_string().contains("FLOOD_WAIT") {
                            flood_wait_secs = Some(60);
                            break;
                        }
                    }
                }
            }
            drop(_guard);

            let skipped: usize = skip_reasons.values().sum();
            let mut lines = vec![
                "<b>🧹 孤儿群清理完成</b>".to_string(),
                format!("• 已永久解散并删除：<b>{deleted}</b> 个"),
            ];
            if skipped > 0 {
                let detail = skip_reasons
                    .iter()
                    .map(|(k, v)| format!("{k}×{v}"))
                    .collect::<Vec<_>>()
                    .join("、");
                lines.push(format!(
                    "• 安全跳过（二次校验未通过）：<b>{skipped}</b> 个（{detail}）"
                ));
            }
            if failed > 0 {
                lines.push(format!("• 删除失败：<b>{failed}</b> 个"));
            }
            if let Some(wait) = flood_wait_secs {
                lines.push(format!(
                    "⚠️ 触发 Telegram 频率限制（FloodWait {wait}s），已安全暂停，请稍后重新扫描。"
                ));
            }
            let kb = InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                "🔄 重新扫描",
                "orp:rescan",
            )]);
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &lines.join("\n"),
                    None,
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            return;
        }

        let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
    }
}

pub(crate) fn classify_blacklist_kind(wxid: &str, verify_flag: Option<i32>) -> i32 {
    if wxid.ends_with("@chatroom") || wxid.ends_with("@im.chatroom") {
        1
    } else if wxid.starts_with("gh_")
        || wxid == "app"
        || wxid.ends_with("@app")
        || (!wxid.ends_with("@openim") && is_official_verify_flag(verify_flag) == Some(true))
    {
        2
    } else {
        0
    }
}

pub(crate) fn is_system_wechat_id(wxid: &str) -> bool {
    matches!(
        wxid,
        "filehelper"
            | "weixin"
            | "fmessage"
            | "medianote"
            | "newsapp"
            | "floatbottle"
            | "qmessage"
            | "tmessage"
            | "qqmail"
            | "mphelper"
            | "weibo"
            | "qqsafe"
            | "brandsessionholder"
            | "notification_messages"
            | "exmail_tool"
            | "chatroom_session_box"
            | "appbrand_notify_message"
    )
}

pub(crate) fn parse_flood_wait_secs(err: &str) -> Option<u64> {
    let idx = err.find("FLOOD_WAIT")?;
    let tail = &err[idx + "FLOOD_WAIT".len()..];
    let digits: String = tail
        .trim_start_matches(['_', ':', ' '])
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if let Ok(secs) = digits.parse::<u64>()
        && secs > 0
    {
        Some(secs)
    } else {
        Some(30)
    }
}

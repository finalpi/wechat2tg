use super::*;

impl Bridge {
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
                        if en {
                            "Please run this command inside a specific topic, not in the General topic."
                        } else {
                            "请在具体话题内执行此命令，不要在 General 总话题操作。"
                        },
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
                if en {
                    "<b>⏳ Syncing WeChat group info and all members…</b>"
                } else {
                    "<b>⏳ 正在同步微信群及全部群成员信息…</b>"
                }
            } else if en {
                "<b>⏳ Syncing WeChat contact profile…</b>"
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
                let tg_sync_label = if tg_synced {
                    if en {
                        "Synced avatar and group title"
                    } else {
                        "已同步头像与群名"
                    }
                } else if en {
                    "Updated local binding metadata"
                } else {
                    "已更新本地绑定资料"
                };
                let remark_label = if remark.is_empty() {
                    if en { "Not set" } else { "未设置" }
                } else {
                    &remark
                };
                let sync_tip = if en {
                    "Tip: Send /sync in a private chat with the bot or /sync all in a group to full-sync all contacts, groups, and members."
                } else {
                    "提示：在机器人私聊发送 /sync 或群内发送 /sync all 可全量同步全部联系人、群组及所有群成员。"
                };
                let done_title = if en {
                    "✅ WeChat group sync complete"
                } else {
                    "✅ 微信群信息同步完成"
                };
                let done_html = if en {
                    [
                        format!("<b>{done_title}</b>"),
                        [
                            format!("Group name: <code>{}</code>", escape_html(&actual_name)),
                            format!("Group remark: <code>{}</code>", escape_html(remark_label)),
                            format!("Members: <code>{member_count} total</code>"),
                            format!("Telegram sync: <code>{tg_sync_label}</code>"),
                        ]
                        .join("\n"),
                        format!("<i>{sync_tip}</i>"),
                    ]
                    .join("\n\n")
                } else {
                    [
                        format!("<b>{done_title}</b>"),
                        [
                            format!("群实际名称：<code>{}</code>", escape_html(&actual_name)),
                            format!("群备注：<code>{}</code>", escape_html(remark_label)),
                            format!("群成员资料：<code>共 {member_count} 人</code>"),
                            format!("Telegram 群同步：<code>{tg_sync_label}</code>"),
                        ]
                        .join("\n"),
                        format!("<i>{sync_tip}</i>"),
                    ]
                    .join("\n\n")
                };
                let done_rows = if en {
                    vec![
                        RichTableRow::raw("Group name", format!("<code>{}</code>", escape_html(&actual_name))),
                        RichTableRow::raw("Group remark", format!("<code>{}</code>", escape_html(remark_label))),
                        RichTableRow::raw("Members", format!("<code>{member_count} total</code>")),
                        RichTableRow::raw("Telegram sync", format!("<code>{tg_sync_label}</code>")),
                    ]
                } else {
                    vec![
                        RichTableRow::raw("群实际名称", format!("<code>{}</code>", escape_html(&actual_name))),
                        RichTableRow::raw("群备注", format!("<code>{}</code>", escape_html(remark_label))),
                        RichTableRow::raw("群成员资料", format!("<code>共 {member_count} 人</code>")),
                        RichTableRow::raw("Telegram 群同步", format!("<code>{tg_sync_label}</code>")),
                    ]
                };
                let done_rich = build_rich_table_card_html(
                    &done_rows,
                    Some(done_title),
                    None,
                    Some(sync_tip),
                    None,
                );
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
            let (done_html, done_rich) = match self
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
                        let remark_label = if c.remark.is_empty() {
                            if en { "Not set" } else { "未设置" }
                        } else {
                            &c.remark
                        };
                        let tg_sync_label = if tg_synced {
                            if en {
                                "Synced avatar and group title"
                            } else {
                                "已同步头像与群名"
                            }
                        } else if en {
                            "Updated local binding metadata"
                        } else {
                            "已更新本地绑定资料"
                        };
                        let sep = if en { ": " } else { "：" };
                        let nick_lbl = if en { "Nickname" } else { "昵称" };
                        let remark_lbl = if en { "Remark" } else { "备注" };
                        let alias_lbl = if en { "WeChat ID" } else { "微信号" };
                        let sync_lbl = if en { "Telegram sync" } else { "Telegram 群同步" };
                        let done_title = if en {
                            "✅ WeChat contact sync complete"
                        } else {
                            "✅ 微信联系人同步完成"
                        };
                        let mut lines = vec![
                            format!("{nick_lbl}{sep}<code>{}</code>", escape_html(&c.nickname)),
                            format!("{remark_lbl}{sep}<code>{}</code>", escape_html(remark_label)),
                        ];
                        let mut rows = vec![
                            RichTableRow::raw(nick_lbl, format!("<code>{}</code>", escape_html(&c.nickname))),
                            RichTableRow::raw(remark_lbl, format!("<code>{}</code>", escape_html(remark_label))),
                        ];
                        if !c.alias.is_empty() {
                            lines.push(format!("{alias_lbl}{sep}<code>{}</code>", escape_html(&c.alias)));
                            rows.push(RichTableRow::raw(
                                alias_lbl,
                                format!("<code>{}</code>", escape_html(&c.alias)),
                            ));
                        }
                        lines.push(format!("{sync_lbl}{sep}<code>{tg_sync_label}</code>"));
                        rows.push(RichTableRow::raw(
                            sync_lbl,
                            format!("<code>{tg_sync_label}</code>"),
                        ));
                        let html = format!("<b>{done_title}</b>\n\n{}", lines.join("\n"));
                        let rich = build_rich_table_card_html(
                            &rows,
                            Some(done_title),
                            None,
                            None,
                            None,
                        );
                        (html, rich)
                    } else {
                        let html = if en {
                            "<b>❌ Sync failed</b>\n\nCould not fetch the latest profile for this contact from WeChat."
                        } else {
                            "<b>❌ 同步失败</b>\n\n未能从微信接口获取到该联系人的最新资料。"
                        }
                        .to_string();
                        let rich = html_to_rich_html(&html);
                        (html, rich)
                    }
                }
                Err(e) => {
                    let html = if en {
                        format!("<b>❌ Sync failed</b>\n\n{}", escape_html(&e.to_string()))
                    } else {
                        format!("<b>❌ 同步失败</b>\n\n{}", escape_html(&e.to_string()))
                    };
                    let rich = html_to_rich_html(&html);
                    (html, rich)
                }
            };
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
                    if en {
                        "⏳ A full WeChat directory sync is already in progress. Please wait."
                    } else {
                        "⏳ 微信资料全量同步正在进行中，请稍候完成。"
                    },
                    &base_opts,
                )
                .await;
            return;
        }
        let start_html = if en {
            "<b>⏳ Running full WeChat directory sync…</b>\n\nSyncing personal contacts, all WeChat groups, and all group members from WeChat API. Please wait."
        } else {
            "<b>⏳ 正在全量同步微信资料…</b>\n\n正在从微信接口同步：个人联系人、全部微信群以及群内所有成员信息，请稍候。"
        };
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
            let en = bridge.is_en().await;
            let sync_done_footer = if en {
                "Local cache refreshed. Use /user, /official, /room, /info, or /at to view the latest data."
            } else {
                "已刷新本地缓存，可直接通过 /user、/official、/room、/info、/at 查看最新信息。"
            };
            let done_title = if en {
                "✅ Full WeChat directory sync complete"
            } else {
                "✅ 微信资料全量同步完成"
            };
            let done_html = if en {
                [
                    format!("<b>{done_title}</b>"),
                    [
                        format!("Contacts: <code>{personal_cnt}</code>"),
                        format!("Official accounts: <code>{official_cnt}</code>"),
                        format!("WeChat groups: <code>{room_cnt}</code>"),
                        format!("Bound Telegram chats updated: <code>{tg_synced_cnt}</code>"),
                        format!("Elapsed: <code>{elapsed_s:.1}s</code>"),
                    ]
                    .join("\n"),
                    format!("<i>{sync_done_footer}</i>"),
                ]
                .join("\n\n")
            } else {
                [
                    format!("<b>{done_title}</b>"),
                    [
                        format!("个人联系人：<code>{personal_cnt} 位</code>"),
                        format!("公众号：<code>{official_cnt} 个</code>"),
                        format!("微信群聊：<code>{room_cnt} 个</code>"),
                        format!("Telegram 绑定群更新：<code>{tg_synced_cnt} 个</code>"),
                        format!("耗时：<code>{elapsed_s:.1}s</code>"),
                    ]
                    .join("\n"),
                    format!("<i>{sync_done_footer}</i>"),
                ]
                .join("\n\n")
            };
            let done_rows = if en {
                vec![
                    RichTableRow::raw("Contacts", format!("<code>{personal_cnt}</code>")),
                    RichTableRow::raw("Official accounts", format!("<code>{official_cnt}</code>")),
                    RichTableRow::raw("WeChat groups", format!("<code>{room_cnt}</code>")),
                    RichTableRow::raw(
                        "Bound Telegram chats updated",
                        format!("<code>{tg_synced_cnt}</code>"),
                    ),
                    RichTableRow::raw("Elapsed", format!("<code>{elapsed_s:.1}s</code>")),
                ]
            } else {
                vec![
                    RichTableRow::raw("个人联系人", format!("<code>{personal_cnt} 位</code>")),
                    RichTableRow::raw("公众号", format!("<code>{official_cnt} 个</code>")),
                    RichTableRow::raw("微信群聊", format!("<code>{room_cnt} 个</code>")),
                    RichTableRow::raw(
                        "Telegram 绑定群更新",
                        format!("<code>{tg_synced_cnt} 个</code>"),
                    ),
                    RichTableRow::raw("耗时", format!("<code>{elapsed_s:.1}s</code>")),
                ]
            };
            let done_rich = build_rich_table_card_html(
                &done_rows,
                Some(done_title),
                None,
                Some(sync_done_footer),
                None,
            );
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
        if let Some(action) = data.strip_prefix("dp:") {
            self.handle_display_callback(cb, m, action).await;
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
            let en_flag = snapshot.language.starts_with("en");
            bridge_core::set_default_language_en(en_flag);
            bridge_automation::set_default_language_en(en_flag);
            telegram::set_default_language_en(en_flag);
            telegram_mtproto::set_default_language_en(en_flag);
            let _ = self.store.save_v6_bot_config(&snapshot).await;
            self.refresh_mini_app_menu(m.chat.id).await;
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
            let en = self.is_en().await;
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
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Official accounts do not support deleting as a friend"
                            } else {
                                "公众号不支持删除好友操作"
                            }),
                            true,
                        )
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
                    InlineButton::callback(
                        if en {
                            "⚠️ Confirm Delete Friend"
                        } else {
                            "⚠️ 确认删除好友"
                        },
                        format!("dfc:{tok}"),
                    )
                    .with_style("danger"),
                    InlineButton::callback(
                        if en { "Cancel" } else { "取消" },
                        format!("gm:cancel:{menu}"),
                    ),
                ]);
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Please confirm deletion"
                        } else {
                            "请再次确认删除操作"
                        }),
                        false,
                    )
                    .await;
                let html = if en {
                    format!(
                        "<b>⚠️ Confirm deleting WeChat friend?</b>\n\nFriend: <b>{}</b>\nWeChat ID: <code>{}</code>\n\n<i>This will permanently delete this friend on WeChat and cannot be undone. Local contact cache and binding will also be removed; existing Telegram chat history will be preserved.</i>",
                        escape_html(&display_name),
                        escape_html(&wxid)
                    )
                } else {
                    format!(
                        "<b>⚠️ 确认删除微信好友？</b>\n\n目标好友：<b>{}</b>\n微信 ID：<code>{}</code>\n\n<i>此操作将在微信端直接删除该好友且不可撤销；本地联系人缓存和绑定关系会一并解除，Telegram 已有聊天记录不会被删除。</i>",
                        escape_html(&display_name),
                        escape_html(&wxid)
                    )
                };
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
                    .answer_callback_query(
                        &cb.id,
                        Some(if en { "Action expired" } else { "操作已过期" }),
                        true,
                    )
                    .await;
            }
            return true;
        }
        if let Some(tok) = data.strip_prefix("dfc:") {
            let en = self.is_en().await;
            let action = self.interactions.lock().await.callbacks.remove(tok);
            if let Some(PendingCallbackAction::DeleteFriendConfirm {
                wxid,
                display_name,
            }) = action
            {
                let Some(self_wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Please log in to WeChat first"
                            } else {
                                "请先登录微信"
                            }),
                            true,
                        )
                        .await;
                    return true;
                };
                let _guard = self.group_create_lock.write().await;
                if !matches!(self.store.get_binding_by_tg(m.chat.id, m.message_thread_id).await, Ok(Some(b)) if !b.is_room && b.wxid == wxid)
                {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Friend binding changed. Please try again."
                            } else {
                                "好友绑定已改变，请重新操作"
                            }),
                            true,
                        )
                        .await;
                    return true;
                }
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Deleting friend…"
                        } else {
                            "正在删除好友…"
                        }),
                        false,
                    )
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
                            if en {
                                format!(
                                    "<b>⚠️ WeChat friend deleted, but local unbind failed</b>\n\nFriend: <code>{}</code> (<code>{}</code>)\n\n<i>Please verify the current group binding manually.</i>",
                                    escape_html(&display_name),
                                    escape_html(&wxid)
                                )
                            } else {
                                format!(
                                    "<b>⚠️ 微信好友已删除，但本地解绑失败</b>\n\n好友：<code>{}</code> (<code>{}</code>)\n\n<i>请手动核对当前群组绑定。</i>",
                                    escape_html(&display_name),
                                    escape_html(&wxid)
                                )
                            }
                        } else if en {
                            format!(
                                "<b>✅ WeChat friend deleted</b>\n\nFriend: <code>{}</code> (<code>{}</code>)\n\n<i>Local contact cache and binding have been cleared.</i>",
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
                    Err(e) => if en {
                        format!(
                            "<b>❌ Failed to delete friend</b>\n\n{}",
                            escape_html(&e.to_string())
                        )
                    } else {
                        format!(
                            "<b>❌ 删除好友失败</b>\n\n{}",
                            escape_html(&e.to_string())
                        )
                    },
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
                    .answer_callback_query(
                        &cb.id,
                        Some(if en { "Action expired" } else { "操作已过期" }),
                        true,
                    )
                    .await;
            }
            return true;
        }
        false
    }

}


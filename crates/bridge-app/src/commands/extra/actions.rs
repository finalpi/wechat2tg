use super::*;

impl Bridge {
    pub(super) async fn extra_action_with_ref(
        &self,
        msg: &TgMessage,
        cmd: &str,
        arg: &str,
        prompted: bool,
        edit_ref: Option<&telegram::CardMessageRef>,
    ) -> Result<Option<String>> {
        self.extra_action_with_target(msg, cmd, arg, prompted, edit_ref, None)
            .await
    }

    pub(super) async fn extra_action_with_target(
        &self,
        msg: &TgMessage,
        cmd: &str,
        arg: &str,
        prompted: bool,
        edit_ref: Option<&telegram::CardMessageRef>,
        override_target: Option<&str>,
    ) -> Result<Option<String>> {
        if cmd == "/location" {
            self.restore_location(msg).await?;
            return Ok(None);
        }
        let en = self.is_en().await;
        let account = self.active_wxid().await.context(if en {
            "Please log in to WeChat first."
        } else {
            "请先登录微信"
        })?;
        let binding = self.current_target(msg).await?;
        let mut heading = String::new();
        let action = match cmd {
            "/rename" | "/announce" => {
                let room = binding
                    .as_deref()
                    .filter(|v| v.ends_with("@chatroom"))
                    .context(if en {
                        "Please run this in a chat bound to a WeChat group"
                    } else {
                        "请在绑定微信群的会话中操作"
                    })?;
                if arg.is_empty() && !prompted {
                    if cmd == "/rename" {
                        // Bare `/rename` opens the group management panel directly without early admin blocking (`v6` parity).
                        self.show_group_panel_card_ref(
                            msg.chat.id,
                            msg.message_thread_id,
                            edit_ref,
                            None,
                        )
                        .await;
                        return Ok(None);
                    }
                    let meta = self
                        .wx
                        .get_chatroom_meta(&account, room)
                        .await
                        .ok();
                    if let Some(ref m) = meta
                        && !m.owner_wxid.trim().is_empty()
                    {
                        let _ = self
                            .store
                            .set_kv(&format!("room-owner:{room}"), m.owner_wxid.trim())
                            .await;
                    }
                    let cached_owner = self
                        .store
                        .get_kv(&format!("room-owner:{room}"))
                        .await
                        .ok()
                        .flatten();
                    let live_owner_known = meta
                        .as_ref()
                        .is_some_and(|m| !m.owner_wxid.trim().is_empty());
                    let is_admin = meta
                        .as_ref()
                        .is_some_and(|m| m.is_admin || m.owner_wxid == account)
                        || (!live_owner_known
                            && cached_owner.as_deref() == Some(account.as_str()));
                    if !is_admin {
                        bail!(
                            "{}",
                            if en {
                                "Only the group owner or admins can edit the group announcement."
                            } else {
                                "仅群主或群管理员可以修改群公告。"
                            }
                        );
                    }
                    self.prompt_for(msg, cmd, &account, binding).await;
                    let html = if en {
                        "<b>📢 Edit Group Announcement</b>\n\nReply with the new announcement (send <code>-</code> to clear):"
                    } else {
                        "<b>📢 修改群公告</b>\n\n请直接回复新群公告内容（发送 <code>-</code> 清空）："
                    };
                    let kb = crate::bridge::prompt_cancel_markup(en);
                    let compat = self.is_compat_mode(msg.chat.id).await;
                    let _ = self
                        .tg
                        .deliver_rich_card_ref(
                            msg.chat.id,
                            html,
                            None,
                            None,
                            edit_ref,
                            &SendOptions {
                                topic_id: msg.message_thread_id,
                                reply_markup: Some(kb),
                                ..Default::default()
                            },
                            compat,
                        )
                        .await;
                    return Ok(None);
                }
                ensure!(
                    !arg.trim().is_empty(),
                    if en {
                        "Please enter text content"
                    } else {
                        "请输入文字内容"
                    }
                );
                let cached_owner = self
                    .store
                    .get_kv(&format!("room-owner:{room}"))
                    .await
                    .ok()
                    .flatten();
                if cmd == "/rename" {
                    self.wx
                        .set_chatroom_name_with_fallback(
                            &account,
                            room,
                            arg,
                            cached_owner.as_deref(),
                        )
                        .await?;
                    let mut tg_synced = false;
                    let (target_title, avatar_url) =
                        if let Some(mut info) = self.store.get_room(room).await? {
                            info.name = arg.trim().into();
                            let _ = self.store.upsert_room(&info).await;
                            let title = self
                                .group_title(true, &info.name, &info.remark, room)
                                .await;
                            (title, info.avatar_url)
                        } else {
                            let title = self.group_title(true, arg.trim(), "", room).await;
                            (title, String::new())
                        };
                    if let Some(b) = self.store.get_binding_by_wxid(room).await? {
                        tg_synced = self
                            .sync_telegram_binding_metadata(
                                &b,
                                &target_title,
                                &avatar_url,
                                false,
                            )
                            .await;
                    }
                    let done = if tg_synced {
                        if en {
                            format!(
                                "✅ Group name updated to: <b>{}</b>\nSynced bound Telegram group title.",
                                escape_html(arg.trim())
                            )
                        } else {
                            format!(
                                "✅ 群实际名称已更新为：<b>{}</b>\n已同步更新绑定的 Telegram 群名称。",
                                escape_html(arg.trim())
                            )
                        }
                    } else if en {
                        format!("✅ Group name updated to: <b>{}</b>", escape_html(arg.trim()))
                    } else {
                        format!("✅ 群实际名称已更新为：<b>{}</b>", escape_html(arg.trim()))
                    };
                    if !prompted && msg.chat.id < 0 {
                        self.show_group_panel_card(
                            msg.chat.id,
                            msg.message_thread_id,
                            None,
                            Some(&done),
                        )
                        .await;
                        return Ok(None);
                    }
                    return Ok(Some(done));
                }
                self.wx
                    .set_chatroom_announcement_with_fallback(
                        &account,
                        room,
                        arg,
                        cached_owner.as_deref(),
                    )
                    .await?;
                let done = if arg == "-" || arg.eq_ignore_ascii_case("clear") {
                    if en {
                        "✅ Group announcement cleared".to_string()
                    } else {
                        "✅ 已清空群公告".to_string()
                    }
                } else {
                    let preview: String = arg.trim().chars().take(120).collect();
                    let suffix = if arg.trim().chars().count() > 120 { "…" } else { "" };
                    if en {
                        format!(
                            "✅ Group announcement posted: <b>{}{suffix}</b>",
                            escape_html(&preview)
                        )
                    } else {
                        format!("✅ 群公告已发布：<b>{}{suffix}</b>", escape_html(&preview))
                    }
                };
                if !prompted && msg.chat.id < 0 {
                    self.show_group_panel_card(
                        msg.chat.id,
                        msg.message_thread_id,
                        None,
                        Some(&done),
                    )
                    .await;
                    return Ok(None);
                }
                return Ok(Some(done));
            }
            "/nick" | "/remark" => {
                let target = if let Some(explicit) = override_target {
                    Some(explicit.to_string())
                } else if msg.chat.id > 0 && !arg.is_empty() {
                    Some(arg_parts(arg).0.to_string())
                } else {
                    binding.clone()
                };
                let Some(target) = target else {
                    return Ok(Some(
                        if cmd == "/nick" {
                            if en {
                                "Use <code>/nick NewNickname</code> (or <code>-</code> to clear) in a bound WeChat group/topic, or send <code>/nick</code> to enter input mode;\nin DM you can also use <code>/nick groupID@chatroom NewNickname</code>."
                            } else {
                                "请在微信群聊对应的 Telegram 群组/话题中使用 <code>/nick 新昵称</code>（传 <code>-</code> 清空），或直接发送 <code>/nick</code> 进入输入模式；\n也可在私聊中使用 <code>/nick 群ID@chatroom 新昵称</code>。"
                            }
                        } else if en {
                            "Use <code>/remark NewRemark</code> (or <code>-</code> to clear) in a bound friend's Telegram chat, or send <code>/remark</code> to enter input mode;\nin DM you can also use <code>/remark friend_wxid NewRemark</code>."
                        } else {
                            "请在好友对应的 Telegram 群组中使用 <code>/remark 新备注</code>（传 <code>-</code> 清空），或直接发送 <code>/remark</code> 进入输入模式；\n也可在私聊中使用 <code>/remark 好友wxid 新备注</code>。"
                        }
                        .to_string(),
                    ));
                };
                if cmd == "/nick" && !target.ends_with("@chatroom") {
                    bail!(
                        "{}",
                        if en {
                            "Group nickname can only be edited in a Telegram group/topic bound to a WeChat group."
                        } else {
                            "仅支持在微信群聊对应的 Telegram 群组/话题中修改自己在群内的昵称。"
                        }
                    );
                }
                if cmd == "/remark" && !target.ends_with("@chatroom") {
                    let is_official = target.starts_with("gh_")
                        || target == "app"
                        || target.ends_with("@app")
                        || (!target.ends_with("@openim")
                            && self
                                .store
                                .get_contact(&target)
                                .await
                                .ok()
                                .flatten()
                                .and_then(|c| bridge_core::is_official_verify_flag(c.verify_flag))
                                == Some(true));
                    if is_official || crate::commands::is_system_wechat_id(&target) {
                        bail!(
                            "{}",
                            if en {
                                "Editing remarks for official accounts or system accounts is not supported."
                            } else {
                                "暂不支持修改公众号或系统账号备注。"
                            }
                        );
                    }
                }
                let input = if override_target.is_some() {
                    arg
                } else if msg.chat.id > 0 {
                    arg_parts(arg).1
                } else {
                    arg
                };
                let target_name = if target.ends_with("@chatroom") {
                    self.store
                        .get_room(&target)
                        .await
                        .ok()
                        .flatten()
                        .map(|r| r.display_name().to_string())
                        .unwrap_or_else(|| target.clone())
                } else {
                    self.store
                        .get_contact(&target)
                        .await
                        .ok()
                        .flatten()
                        .map(|c| c.display_name().to_string())
                        .unwrap_or_else(|| target.clone())
                };
                if input.is_empty() && !prompted {
                    if cmd == "/remark" && target.ends_with("@chatroom") && msg.chat.id < 0 {
                        // Bare `/remark` in a bound WeChat group opens the group panel (`v6` parity).
                        self.show_group_panel_card_ref(
                            msg.chat.id,
                            msg.message_thread_id,
                            edit_ref,
                            None,
                        )
                        .await;
                        return Ok(None);
                    }
                    self.prompt_for(msg, cmd, &account, binding).await;
                    if msg.chat.id > 0
                        && let Some(p) = self
                            .interactions
                            .lock()
                            .await
                            .command_prompts
                            .get_mut(&scope(msg))
                    {
                        p.subject = Some(target.clone());
                    }
                    let prompt = if cmd == "/nick" {
                        if en {
                            format!(
                                "Send your new nickname for group <b>{}</b> (send <code>-</code> to clear).",
                                escape_html(&target_name)
                            )
                        } else {
                            format!(
                                "请直接发送你在群 <b>{}</b> 内的新昵称（发送 <code>-</code> 清空自定义昵称）。",
                                escape_html(&target_name)
                            )
                        }
                    } else if target.ends_with("@chatroom") {
                        if en {
                            "Send the new group remark (send <code>-</code> to clear; visible only to you)."
                        } else {
                            "请直接发送新的群备注（发送 <code>-</code> 清空，仅自己可见）。"
                        }
                        .to_string()
                    } else if en {
                        format!(
                            "Send the new remark for <b>{}</b> (send <code>-</code> to clear).",
                            escape_html(&target_name)
                        )
                    } else {
                        format!(
                            "请直接发送给 <b>{}</b> 设置的新备注（发送 <code>-</code> 清空备注）。",
                            escape_html(&target_name)
                        )
                    };
                    let mut opts = reply_opts(msg);
                    opts.reply_markup = Some(crate::bridge::prompt_cancel_markup(en));
                    let _ = self.tg.send_message(msg.chat.id, &prompt, &opts).await;
                    return Ok(None);
                }
                ensure!(
                    !input.is_empty(),
                    if en {
                        "Please enter the new value"
                    } else {
                        "请输入要修改的内容"
                    }
                );
                let value = if input == "-" || input.eq_ignore_ascii_case("clear") {
                    ""
                } else {
                    input
                };
                let tg_synced = self.edit_name(&account, &target, cmd, value).await?;
                let done_text = if cmd == "/nick" {
                    if value.is_empty() {
                        if en {
                            format!(
                                "✅ Cleared your custom nickname in group <b>{}</b> (restored to default WeChat nickname)",
                                escape_html(&target_name)
                            )
                        } else {
                            format!(
                                "✅ 已清空你在群 <b>{}</b> 内的自定义昵称（恢复为默认微信昵称）",
                                escape_html(&target_name)
                            )
                        }
                    } else if en {
                        format!(
                            "✅ Updated your nickname in group <b>{}</b> to: <b>{}</b>",
                            escape_html(&target_name),
                            escape_html(value)
                        )
                    } else {
                        format!(
                            "✅ 已将你在群 <b>{}</b> 内的昵称修改为：<b>{}</b>",
                            escape_html(&target_name),
                            escape_html(value)
                        )
                    }
                } else if target.ends_with("@chatroom") {
                    if value.is_empty() {
                        if tg_synced {
                            if en {
                                "✅ Group remark cleared\nSynced bound Telegram group title."
                            } else {
                                "✅ 已清空群备注\n已同步更新绑定的 Telegram 群名称。"
                            }
                        } else if en {
                            "✅ Group remark cleared"
                        } else {
                            "✅ 已清空群备注"
                        }
                        .to_string()
                    } else if tg_synced {
                        if en {
                            format!(
                                "✅ Group remark updated to: <b>{}</b>\nSynced bound Telegram group title.",
                                escape_html(value)
                            )
                        } else {
                            format!(
                                "✅ 群备注已更新为：<b>{}</b>\n已同步更新绑定的 Telegram 群名称。",
                                escape_html(value)
                            )
                        }
                    } else if en {
                        format!("✅ Group remark updated to: <b>{}</b>", escape_html(value))
                    } else {
                        format!("✅ 群备注已更新为：<b>{}</b>", escape_html(value))
                    }
                } else if value.is_empty() {
                    if tg_synced {
                        if en {
                            "✅ Friend remark cleared\nSynced bound Telegram group title."
                        } else {
                            "✅ 已清空好友备注\n已同步更新绑定的 Telegram 群名称。"
                        }
                    } else if en {
                        "✅ Friend remark cleared"
                    } else {
                        "✅ 已清空好友备注"
                    }
                    .to_string()
                } else if tg_synced {
                    if en {
                        format!(
                            "✅ Friend remark updated to: <b>{}</b>\nSynced bound Telegram group title.",
                            escape_html(value)
                        )
                    } else {
                        format!(
                            "✅ 好友备注已更新为：<b>{}</b>\n已同步更新绑定的 Telegram 群名称。",
                            escape_html(value)
                        )
                    }
                } else if en {
                    format!("✅ Friend remark updated to: <b>{}</b>", escape_html(value))
                } else {
                    format!("✅ 好友备注已更新为：<b>{}</b>", escape_html(value))
                };
                if !prompted && msg.chat.id < 0 && cmd == "/remark" && target.ends_with("@chatroom")
                {
                    self.show_group_panel_card(
                        msg.chat.id,
                        msg.message_thread_id,
                        None,
                        Some(&done_text),
                    )
                    .await;
                    return Ok(None);
                }
                return Ok(Some(done_text));
            }
            "/follow" | "/add" => {
                let official = cmd == "/follow";
                let qr = if prompted
                    || (official
                        && (msg.photo.as_ref().is_some_and(|p| !p.is_empty())
                            || msg.document.is_some()))
                {
                    Some(msg)
                } else {
                    msg.real_reply()
                };
                let input = if arg.is_empty() && official {
                    if let Some(qr) = qr {
                        let image_file = qr
                            .photo
                            .as_ref()
                            .and_then(|a| a.last().map(|p| &p.file_id))
                            .or_else(|| {
                                qr.document
                                    .as_ref()
                                    .filter(|d| {
                                        d.mime_type
                                            .as_deref()
                                            .is_some_and(|m| m.starts_with("image/"))
                                    })
                                    .map(|d| &d.file_id)
                            });
                        if let Some(file) = image_file {
                            let bytes = self.tg.download_file_bytes(file).await?.1;
                            tokio::task::spawn_blocking(move || decode_qr(bytes)).await??
                        } else if let Some(text) = qr.text.as_deref()
                            && !text.trim().starts_with('/')
                        {
                            let t = text.trim();
                            let looks_like_url = t.starts_with("http://")
                                || t.starts_with("https://")
                                || t.starts_with("weixin://")
                                || t.contains("weixin.qq.com");
                            if !looks_like_url {
                                if prompted {
                                    // Keep pending /follow prompt alive on non-URL text (`v6` parity).
                                    self.prompt_for(msg, cmd, &account, binding.clone()).await;
                                }
                                let mut opts = reply_opts(msg);
                                opts.reply_markup = Some(crate::bridge::prompt_cancel_markup(en));
                                let _ = self
                                    .tg
                                    .send_message(
                                        msg.chat.id,
                                        if en {
                                            "Please send an official account QR code image or a valid QR link (http/https/weixin://)."
                                        } else {
                                            "请发送公众号二维码图片或有效的二维码链接（支持 http/https/weixin://）。"
                                        },
                                        &opts,
                                    )
                                    .await;
                                return Ok(None);
                            }
                            t.to_owned()
                        } else {
                            if prompted {
                                self.prompt_for(msg, cmd, &account, binding.clone()).await;
                            }
                            let mut opts = reply_opts(msg);
                            opts.reply_markup = Some(crate::bridge::prompt_cancel_markup(en));
                            let _ = self
                                .tg
                                .send_message(
                                    msg.chat.id,
                                    if en {
                                        "Please send an official account QR code image (image/*) or QR link."
                                    } else {
                                        "请发送公众号二维码图片（image/*）或二维码链接。"
                                    },
                                    &opts,
                                )
                                .await;
                            return Ok(None);
                        }
                    } else {
                        self.prompt_for(msg, cmd, &account, binding).await;
                        let mut opts = reply_opts(msg);
                        opts.reply_markup = Some(crate::bridge::prompt_cancel_markup(en));
                        let _ = self
                            .tg
                            .send_message(
                                msg.chat.id,
                                if en {
                                    "Send an official account QR code image or QR link directly (screenshots supported).\nYou can also reply to a QR code image with /follow, or send <code>/follow QR_link</code>."
                                } else {
                                    "请直接发送公众号二维码图片或二维码链接（支持截图）。\n也可以回复已有二维码图片并发送 /follow，或直接发送 <code>/follow 二维码链接</code>。"
                                },
                                &opts,
                            )
                            .await;
                        return Ok(None);
                    }
                } else {
                    arg.to_string()
                };
                ensure!(
                    !input.is_empty(),
                    if en {
                        "Please provide a phone number after /add, e.g. /add 18888888888"
                    } else {
                        "请在 /add 命令后面加上你要添加的联系人的手机号，例如：/add 18888888888"
                    }
                );
                let (v1, v2, name) = self
                    .wx
                    .lookup_friend(&account, &input, official)
                    .await
                    .map_err(|e| {
                        if en && !official {
                            anyhow::anyhow!("Failed to find contact: {e}")
                        } else {
                            e
                        }
                    })?;
                let display_title = if name.trim().is_empty() {
                    input.clone()
                } else {
                    name
                };
                if !official {
                    // Exact `v6` behavior: `/add <phone>` sends the friend request immediately without extra confirmation step.
                    let greeting = if en { "Hello" } else { "你好" };
                    self.wx
                        .send_friend_request(&account, &v1, &v2, 3, greeting)
                        .await?;
                    return Ok(Some(if en {
                        "Friend request sent".into()
                    } else {
                        "好友请求已发送".into()
                    }));
                }
                let sig = self
                    .wx
                    .get_contact_profile(&account, &v1)
                    .await
                    .ok()
                    .flatten()
                    .map(|p| p.signature.trim().chars().take(200).collect::<String>())
                    .filter(|s| !s.is_empty());
                let oa_tag = if en { "Official Account" } else { "公众号" };
                heading = if let Some(ref s) = sig {
                    format!(
                        "<b>{}</b> · {oa_tag}\n\n<i>{}</i>",
                        escape_html(&display_title),
                        escape_html(s)
                    )
                } else {
                    format!("<b>{}</b> · {oa_tag}", escape_html(&display_title))
                };
                Action::Friend {
                    official,
                    v1,
                    v2,
                    title: display_title,
                    signature: sig,
                }
            }
            "/creategroup" | "/invite" | "/at" => {
                let (query, body) = arg_parts(arg);
                let selected = BTreeSet::new();
                let mut all = false;
                let (purpose, members, nicks) = if cmd == "/at" {
                    let room = binding
                        .as_deref()
                        .filter(|v| v.ends_with("@chatroom"))
                        .context(if en {
                            "Please run /at inside a bound WeChat group chat."
                        } else {
                            "请在已绑定的微信群聊中使用 /at。"
                        })?;
                    let raw_members = {
                        let cached = self.store.list_room_members(room).await?;
                        if !cached.is_empty() {
                            cached
                        } else if let Ok(live_members) =
                            self.wx.get_chatroom_members(&account, room).await
                            && !live_members.is_empty()
                        {
                            let _ = self.store.upsert_room_members(&live_members).await;
                            live_members
                        } else {
                            Vec::new()
                        }
                    };
                    let member_nicks: BTreeMap<String, String> = raw_members
                        .iter()
                        .filter(|m| !m.nickname.trim().is_empty())
                        .map(|m| (m.wxid.clone(), m.nickname.trim().to_string()))
                        .collect();
                    let mut people = raw_members
                        .into_iter()
                        .filter(|m| m.wxid != account)
                        .map(|m| (m.wxid.clone(), m.best_name().to_owned()))
                        .collect::<Vec<_>>();
                    let mut content = body.to_string();
                    let mut allow_direct = false;
                    let mut filter_query = String::new();
                    let reply_link = if let Some(reply) = msg.real_reply() {
                        self.store
                            .find_link_by_tg(msg.chat.id, reply.message_id)
                            .await?
                            .filter(|l| {
                                l.wx_conversation_id == room
                                    && l.tg_topic_id == msg.message_thread_id
                                    && !l.wx_sender_id.is_empty()
                            })
                    } else {
                        None
                    };
                    if let Some(raw_link) = reply_link {
                        ensure!(
                            raw_link.wx_sender_id != account,
                            if en {
                                "This message was sent by yourself; you cannot @ yourself."
                            } else {
                                "这条消息是你自己发的，无法 @ 自己。"
                            }
                        );
                        people.retain(|(id, _)| *id == raw_link.wx_sender_id);
                        if people.is_empty() {
                            let resolved_name = self
                                .resolve_member_mention_name(
                                    room,
                                    &raw_link.wx_sender_id,
                                    Some(&raw_link.wx_msg_id),
                                )
                                .await;
                            people.push((raw_link.wx_sender_id.clone(), resolved_name));
                        }
                        content = arg.into();
                        allow_direct = true;
                    } else if !query.is_empty() {
                        let raw_trimmed = arg.trim().trim_start_matches('@');
                        let q = query.trim_start_matches('@');
                        if q == "所有人" || q.eq_ignore_ascii_case("all") {
                            all = true;
                            allow_direct = true;
                        } else {
                            // Support member names containing spaces by preferring longest prefix match.
                            type SpacedMentionMatch = (Vec<(String, String)>, String, String);
                            let mut spaced_match: Option<SpacedMentionMatch> = None;
                            let mut best_len = 0usize;
                            for (id, name) in &people {
                                if !name.contains(' ') {
                                    continue;
                                }
                                let prefix: String =
                                    raw_trimmed.chars().take(name.chars().count()).collect();
                                if prefix.to_lowercase() == name.to_lowercase() {
                                    let rest_after = &raw_trimmed[prefix.len()..];
                                    if rest_after.is_empty()
                                        || rest_after.starts_with(char::is_whitespace)
                                    {
                                        if name.len() > best_len {
                                            best_len = name.len();
                                            spaced_match = Some((
                                                vec![(id.clone(), name.clone())],
                                                name.clone(),
                                                rest_after.trim().to_string(),
                                            ));
                                        } else if name.len() == best_len
                                            && let Some((ref mut list, _, _)) = spaced_match
                                        {
                                            list.push((id.clone(), name.clone()));
                                        }
                                    }
                                }
                            }
                            if let Some((matched, matched_q, rest_body)) = spaced_match {
                                people = matched;
                                filter_query = matched_q;
                                content = rest_body;
                                allow_direct = people.len() == 1 && !content.is_empty();
                            } else {
                                filter_query = q.to_string();
                                people.retain(|(id, n)| {
                                    id == q || n.to_lowercase().contains(&q.to_lowercase())
                                });
                                allow_direct = people.len() == 1 && !content.is_empty();
                            }
                        }
                    }
                    if !all && people.len() > 1 && !content.is_empty() && !filter_query.is_empty() {
                        let original_plain = format!("@{filter_query} {content}");
                        self.open_at_disambiguation(
                            msg,
                            &account,
                            room,
                            &original_plain,
                            String::new(),
                            Vec::new(),
                            &filter_query,
                            content.to_string(),
                            people,
                        )
                        .await;
                        return Ok(None);
                    }
                    if !all && people.is_empty() {
                        if !filter_query.is_empty() {
                            if en {
                                bail!(
                                    "No group member matched \"{}\". Send /at to browse all members.",
                                    filter_query
                                );
                            }
                            bail!(
                                "未找到匹配「{}」的群成员，发送 /at 查看全部成员。",
                                filter_query
                            );
                        }
                        bail!(
                            "{}",
                            if en {
                                "No other group members available to mention."
                            } else {
                                "当前微信群聊没有其他可 @ 的成员。"
                            }
                        );
                    }
                    if allow_direct {
                        let who = if all {
                            vec![("notify@all".to_owned(), "所有人".to_owned())]
                        } else {
                            vec![people[0].clone()]
                        };
                        if !content.is_empty() {
                            self.send_mention(msg, &account, room, &who, &content)
                                .await?;
                            return Ok(None);
                        }
                        // Exact v6 flow: send an ephemeral prompt card with `[❌ 取消 (danger)]`
                        // and arm `pending_mentions` immediately.
                        let prompt_token = uuid::Uuid::new_v4().simple().to_string();
                        let label_text = if all {
                            if en { "@All" } else { "@所有人" }.to_string()
                        } else {
                            format!("@{}", who[0].1)
                        };
                        let prompt_html = if en {
                            format!(
                                "Selected <b>{}</b>. Send your message now.",
                                escape_html(&label_text)
                            )
                        } else {
                            format!(
                                "已选择 <b>{}</b>，请直接发送消息内容。",
                                escape_html(&label_text)
                            )
                        };
                        let kb = InlineKeyboardMarkup::single_row(vec![
                            button(
                                if en { "❌ Cancel" } else { "❌ 取消" },
                                &prompt_token,
                                "cancel",
                            )
                            .with_style("danger"),
                        ]);
                        let user_id = msg
                            .from
                            .as_ref()
                            .filter(|u| !u.is_bot)
                            .map(|u| u.id)
                            .or_else(|| {
                                let owner = self.owner_id();
                                (owner > 0).then_some(owner)
                            });
                        let compat = self.is_compat_mode(msg.chat.id).await;
                        let delivered = self
                            .tg
                            .deliver_rich_card_ref(
                                msg.chat.id,
                                &prompt_html,
                                None,
                                None,
                                None,
                                &SendOptions {
                                    topic_id: msg.message_thread_id,
                                    reply_markup: Some(kb),
                                    ephemeral_user_id: user_id,
                                    ..Default::default()
                                },
                                compat,
                            )
                            .await
                            .context(if en {
                                "Failed to open action panel"
                            } else {
                                "无法打开操作面板"
                            })?;
                        let panel_ref = delivered.card_ref(msg.chat.id, user_id);
                        let (ids, labels): (Vec<_>, Vec<_>) = who.into_iter().unzip();
                        let room_wxid = room.to_string();
                        let mut store = self.interactions.lock().await;
                        store
                            .command_cards
                            .retain(|_, c| c.created.elapsed() < Duration::from_secs(600));
                        store.command_cards.insert(
                            prompt_token.clone(),
                            CommandCard {
                                scope: scope(msg),
                                account,
                                binding,
                                created: Instant::now(),
                                action: Action::MentionPrompt,
                            },
                        );
                        store.pending_mentions.insert(
                            scope(msg),
                            PendingMentionSend {
                                room_wxid,
                                at_wxids: ids,
                                at_labels: labels,
                                panel_ref,
                                ticket_id: Some(prompt_token),
                            },
                        );
                        return Ok(None);
                    }
                    (
                        Purpose::Mention {
                            body: content,
                            query: filter_query,
                        },
                        people,
                        member_nicks,
                    )
                } else {
                    let raw_contacts: Vec<_> = self
                        .store
                        .list_contacts((cmd == "/invite" && !arg.is_empty()).then_some(arg), 50000)
                        .await?
                        .into_iter()
                        .filter(|c| {
                            c.wxid != account
                                && !c.wxid.ends_with("@chatroom")
                                && !c.wxid.ends_with("@im.chatroom")
                                && !c.wxid.starts_with("gh_")
                                && !super::is_system_wechat_id(&c.wxid)
                                && !c.wxid.contains(',')
                                && (c.wxid.ends_with("@openim")
                                    || is_official_verify_flag(c.verify_flag) != Some(true))
                        })
                        .collect();
                    let contact_nicks: BTreeMap<String, String> = raw_contacts
                        .iter()
                        .filter(|c| !c.nickname.trim().is_empty())
                        .map(|c| (c.wxid.clone(), c.nickname.trim().to_string()))
                        .collect();
                    let mut people = raw_contacts
                        .into_iter()
                        .map(|c| (c.wxid.clone(), c.display_name().to_owned()))
                        .collect::<Vec<_>>();
                    let purpose = if cmd == "/invite" {
                        let room = binding
                            .as_deref()
                            .filter(|v| v.ends_with("@chatroom"))
                            .context(if en {
                                "Please run /invite inside a bound WeChat group"
                            } else {
                                "请在绑定的微信群中邀请好友"
                            })?;
                        let known = self
                            .store
                            .list_room_members(room)
                            .await?
                            .into_iter()
                            .map(|m| m.wxid)
                            .collect::<BTreeSet<_>>();
                        people.retain(|(id, _)| !known.contains(id));
                        let room_name = self
                            .store
                            .get_room(room)
                            .await
                            .ok()
                            .flatten()
                            .map(|r| r.display_name().to_string())
                            .unwrap_or_else(|| room.to_string());
                        Purpose::Invite { room_name }
                    } else {
                        ensure!(
                            arg.encode_utf16().count() <= 64,
                            if en {
                                "Group name cannot exceed 64 characters"
                            } else {
                                "群名不能超过 64 个字符"
                            }
                        );
                        ensure!(
                            people.len() >= 2,
                            if en {
                                "At least 2 friends are required to create a WeChat group."
                            } else {
                                "当前可用好友不足 2 位，无法创建微信群聊（至少需要选择 2 位好友）。"
                            }
                        );
                        Purpose::Create(arg.trim().to_owned())
                    };
                    ensure!(
                        !people.is_empty(),
                        if cmd == "/invite" {
                            if en {
                                "No eligible friends left to invite (all your friends are already in this group)."
                            } else {
                                "没有可邀请的新好友（你的好友均已在该群内）。"
                            }
                        } else if en {
                            "No friends found. Please run /sync first."
                        } else {
                            "没有找到可选的好友，请先 /sync 同步"
                        }
                    );
                    (purpose, people, contact_nicks)
                };
                Action::Picker(Picker {
                    purpose,
                    members,
                    nicks,
                    selected,
                    all,
                    page: 0,
                })
            }
            _ => bail!("{}", if en { "Unknown action" } else { "无法识别操作" }),
        };
        let ephemeral = matches!(
            &action,
            Action::Picker(Picker {
                purpose: Purpose::Mention { .. },
                ..
            }) | Action::Friend { .. }
        );
        let preselected_mention = if let Action::Picker(ref p) = action
            && matches!(p.purpose, Purpose::Mention { ref body, .. } if body.is_empty())
            && !p.selected.is_empty()
            && let Some(room) = binding.as_deref()
        {
            let (ids, labels): (Vec<_>, Vec<_>) = p.choices().into_iter().unzip();
            Some((room.to_string(), ids, labels))
        } else {
            None
        };
        let card = CommandCard {
            scope: scope(msg),
            account,
            binding,
            created: Instant::now(),
            action,
        };
        let token = uuid::Uuid::new_v4().simple().to_string();
        let (html, rich_html, kb) = match &card.action {
            Action::Picker(p) => p.render(&token),
            Action::Friend {
                official,
                title,
                signature,
                ..
            } => {
                let mut rh = format!(
                    "<h4><b>{}</b></h4>\n<footer>{}</footer>",
                    escape_html(title),
                    if *official {
                        if en { "Official Account" } else { "公众号" }
                    } else if en {
                        "WeChat Friend"
                    } else {
                        "微信好友"
                    }
                );
                if let Some(sig) = signature.as_deref().filter(|s| !s.is_empty()) {
                    rh.push_str(&format!("\n<hr/>\n<p>{}</p>", escape_html(sig)));
                }
                let confirm_label = if *official {
                    if en { "✅ Confirm Follow" } else { "✅ 确认关注" }
                } else if en {
                    "✅ Confirm Add"
                } else {
                    "✅ 确认添加"
                };
                (
                    heading,
                    Some(rh),
                    InlineKeyboardMarkup::single_row(vec![
                        button(confirm_label, &token, "go").with_style("primary"),
                        button(if en { "❌ Cancel" } else { "❌ 取消" }, &token, "cancel")
                            .with_style("danger"),
                    ]),
                )
            }
            Action::MentionPrompt | Action::MentionDisambig { .. } => unreachable!(),
        };
        {
            let mut store = self.interactions.lock().await;
            store
                .command_cards
                .retain(|_, c| c.created.elapsed() < Duration::from_secs(600));
            ensure!(
                store.command_cards.len() < 64,
                if en {
                    "Please close other selection panels first"
                } else {
                    "请先关闭其他选择面板"
                }
            );
            store.command_cards.insert(token.clone(), card);
        }
        let user_id = msg
            .from
            .as_ref()
            .filter(|u| !u.is_bot)
            .map(|u| u.id)
            .or_else(|| {
                let owner = self.owner_id();
                (owner > 0).then_some(owner)
            });
        let compat = self.is_compat_mode(msg.chat.id).await;
        let delivered = match self
            .tg
            .deliver_rich_card_ref(
                msg.chat.id,
                &html,
                rich_html.as_deref(),
                None,
                edit_ref,
                &SendOptions {
                    topic_id: msg.message_thread_id,
                    reply_markup: Some(kb),
                    ephemeral_user_id: if edit_ref.is_some() {
                        None
                    } else {
                        ephemeral.then_some(user_id).flatten()
                    },
                    ..Default::default()
                },
                compat,
            )
            .await
        {
            Ok(res) => res,
            Err(_) => {
                self.interactions.lock().await.command_cards.remove(&token);
                bail!(
                    "{}",
                    if en {
                        "Failed to open action panel"
                    } else {
                        "无法打开操作面板"
                    }
                );
            }
        };
        if let Some((room_wxid, at_wxids, at_labels)) = preselected_mention {
            let panel_ref = delivered.card_ref(msg.chat.id, user_id);
            self.interactions.lock().await.pending_mentions.insert(
                scope(msg),
                PendingMentionSend {
                    room_wxid,
                    at_wxids,
                    at_labels,
                    panel_ref,
                    ticket_id: Some(token),
                },
            );
        }
        Ok(None)
    }

    pub(crate) async fn handle_card(&self, cb: &TgCallbackQuery, data: &str) {
        let Some(msg) = cb.message.as_ref() else {
            return;
        };
        let Some((token, op)) = data.split_once(':') else {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        };
        if op == "noop" {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        let en = self.is_en().await;
        let card_ref = msg.card_ref(Some(cb.from.id));
        if op == "cancel" {
            let removed = {
                let mut store = self.interactions.lock().await;
                let removed = store.command_cards.remove(token);
                if store
                    .pending_mentions
                    .get(&scope(msg))
                    .and_then(|p| p.ticket_id.as_deref())
                    == Some(token)
                {
                    store.pending_mentions.remove(&scope(msg));
                }
                removed
            };
            let cancelled_toast = if en { "Cancelled" } else { "已取消" };
            let fallback = match removed.as_ref().map(|c| &c.action) {
                Some(Action::Picker(Picker {
                    purpose: Purpose::Mention { .. },
                    ..
                }))
                | Some(Action::MentionPrompt)
                | Some(Action::MentionDisambig { .. }) => {
                    if en {
                        "Mention cancelled."
                    } else {
                        "已取消 @ 群成员。"
                    }
                }
                Some(Action::Friend {
                    official: true,
                    title,
                    ..
                }) => {
                    let fb = if en {
                        format!("Cancelled following <b>{}</b>", escape_html(title))
                    } else {
                        format!("已取消关注 <b>{}</b>", escape_html(title))
                    };
                    let _ = self
                        .tg
                        .dismiss_rich_card(msg, Some(cb.from.id), Some(&fb))
                        .await;
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some(cancelled_toast), false)
                        .await;
                    return;
                }
                _ => {
                    if en {
                        "<i>Action cancelled.</i>"
                    } else {
                        "<i>已取消操作。</i>"
                    }
                }
            };
            let _ = self
                .tg
                .dismiss_rich_card(msg, Some(cb.from.id), Some(fallback))
                .await;
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some(cancelled_toast), false)
                .await;
            return;
        }

        let outcome = self.card_action(msg, cb.from.id, &card_ref, token, op).await;
        match outcome {
            Ok(CardOutcome::ToastOnly(toast)) => {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(&toast), false)
                    .await;
            }
            Ok(CardOutcome::AlertOnly(toast)) => {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(&toast), true)
                    .await;
            }
            Ok(CardOutcome::Edit {
                html,
                rich_html,
                markup,
                toast,
            }) => {
                let compat =
                    self.compatible_display(msg.chat.id).await || !self.cfg.rich_messages_enabled;
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        msg.chat.id,
                        &html,
                        rich_html.as_deref(),
                        None,
                        Some(&card_ref),
                        &SendOptions {
                            topic_id: msg.message_thread_id,
                            reply_markup: markup,
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, toast.as_deref(), false)
                    .await;
            }
            Err(e) => {
                let msg_text = e.to_string();
                let is_stale = msg_text.contains("过期")
                    || msg_text.contains("无效操作")
                    || msg_text.to_ascii_lowercase().contains("expired")
                    || msg_text.contains("Invalid action");
                if !is_stale && op == "go" {
                    let err_html = if en {
                        format!("<b>❌ Action failed</b>\n\n{}", escape_html(&msg_text))
                    } else {
                        format!("<b>❌ 操作失败</b>\n\n{}", escape_html(&msg_text))
                    };
                    let compat = self.is_compat_mode(msg.chat.id).await;
                    let _ = self
                        .tg
                        .deliver_rich_card_ref(
                            msg.chat.id,
                            &err_html,
                            None,
                            None,
                            Some(&card_ref),
                            &SendOptions {
                                topic_id: msg.message_thread_id,
                                ..Default::default()
                            },
                            compat,
                        )
                        .await;
                }
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(&msg_text), true)
                    .await;
            }
        }
    }

    pub(super) async fn card_action(
        &self,
        msg: &TgMessage,
        _caller_id: i64,
        card_ref: &telegram::CardMessageRef,
        token: &str,
        op: &str,
    ) -> Result<CardOutcome> {
        let en = self.is_en().await;
        let account = self.active_wxid().await.context(if en {
            "Please log in to WeChat first."
        } else {
            "请先登录微信"
        })?;
        let current = self.current_target(msg).await?;
        let expired_short = if en { "Action expired" } else { "操作已过期" };
        let not_bound_group = if en {
            "Not bound to a WeChat group"
        } else {
            "未绑定微信群"
        };
        let cancel_lbl = if en { "❌ Cancel" } else { "❌ 取消" };
        let action = {
            let mut store = self.interactions.lock().await;
            let card = store
                .command_cards
                .get_mut(token)
                .context(if en {
                    "Action expired. Please run the command again."
                } else {
                    "操作已过期，请重新发送命令"
                })?;
            ensure!(
                card.scope == scope(msg)
                    && card.account == account
                    && card.binding == current
                    && card.created.elapsed() < Duration::from_secs(600),
                if en {
                    "Action expired or binding changed. Please run the command again."
                } else {
                    "操作已过期或绑定有变，请重新发送命令"
                }
            );

            // Handle MentionDisambig callbacks (`raw` or `<idx>`)
            if matches!(card.action, Action::MentionDisambig { .. }) {
                let removed = store.command_cards.remove(token).context(expired_short)?;
                removed.action
            } else if op == "all"
                && matches!(
                    card.action,
                    Action::Picker(Picker {
                        purpose: Purpose::Mention { .. },
                        ..
                    })
                )
            {
                let Action::Picker(ref p) = card.action else {
                    unreachable!()
                };
                let Purpose::Mention { ref body, .. } = p.purpose else {
                    unreachable!()
                };
                if body.is_empty() {
                    let room = current.clone().context(not_bound_group)?;
                    card.action = Action::MentionPrompt;
                    store.pending_mentions.insert(
                        scope(msg),
                        PendingMentionSend {
                            room_wxid: room,
                            at_wxids: vec!["notify@all".into()],
                            at_labels: vec!["所有人".into()],
                            panel_ref: Some(card_ref.clone()),
                            ticket_id: Some(token.to_string()),
                        },
                    );
                    let kb = InlineKeyboardMarkup::single_row(vec![
                        button(cancel_lbl, token, "cancel").with_style("danger"),
                    ]);
                    return Ok(CardOutcome::Edit {
                        html: if en {
                            "Selected <b>@All</b>. Send your message now."
                        } else {
                            "已选择 <b>@所有人</b>，请直接发送消息内容。"
                        }
                        .into(),
                        rich_html: None,
                        markup: Some(kb),
                        toast: Some(
                            if en {
                                "Please send your message"
                            } else {
                                "请输入消息内容"
                            }
                            .into(),
                        ),
                    });
                }
                let mut removed = store.command_cards.remove(token).context(expired_short)?;
                if let Action::Picker(ref mut picker) = removed.action {
                    picker.selected.clear();
                    picker.all = true;
                }
                removed.action
            } else if op != "go" {
                let Action::Picker(ref mut picker) = card.action else {
                    bail!("{}", if en { "Invalid action" } else { "无效操作" })
                };
                if let Err(error) = picker.toggle(op) {
                    return Ok(CardOutcome::AlertOnly(error.to_string()));
                }
                let is_mention_empty_body = matches!(
                    picker.purpose,
                    Purpose::Mention { ref body, .. } if body.is_empty()
                );
                let selected_count = picker.selected.len();
                let (html, rich_html, kb) = picker.render(token);
                if is_mention_empty_body {
                    let choices = picker.choices();
                    if !choices.is_empty()
                        && let Some(room) = current.clone()
                    {
                        let (ids, labels): (Vec<_>, Vec<_>) = choices.into_iter().unzip();
                        store.pending_mentions.insert(
                            scope(msg),
                            PendingMentionSend {
                                room_wxid: room,
                                at_wxids: ids,
                                at_labels: labels,
                                panel_ref: Some(card_ref.clone()),
                                ticket_id: Some(token.to_string()),
                            },
                        );
                    } else if store
                        .pending_mentions
                        .get(&scope(msg))
                        .and_then(|p| p.ticket_id.as_deref())
                        == Some(token)
                    {
                        store.pending_mentions.remove(&scope(msg));
                    }
                    let toast = if op == "prev" || op == "next" {
                        None
                    } else if selected_count > 0 {
                        Some(if en {
                            format!("{selected_count} selected — send your message now")
                        } else {
                            format!("已选 {selected_count} 人，直接发消息即可")
                        })
                    } else {
                        Some(
                            if en {
                                "Selection cleared"
                            } else {
                                "已取消选择"
                            }
                            .into(),
                        )
                    };
                    return Ok(CardOutcome::Edit {
                        html,
                        rich_html,
                        markup: Some(kb),
                        toast,
                    });
                }
                return Ok(CardOutcome::Edit {
                    html,
                    rich_html,
                    markup: Some(kb),
                    toast: None,
                });
            } else {
                // `op == "go"`: validate readiness BEFORE removing the card!
                if let Action::Picker(ref picker) = card.action
                    && !picker.ready()
                {
                    let msg_toast = match (&picker.purpose, en) {
                        (Purpose::Create(_), true) => "Please select at least 2 friends",
                        (Purpose::Invite { .. }, true) => "Please select at least 1 friend",
                        (Purpose::Mention { .. }, true) => {
                            "Please select at least 1 group member first"
                        }
                        (Purpose::Create(_), false) => "请至少选择 2 位好友",
                        (Purpose::Invite { .. }, false) => "请至少选择 1 位好友",
                        (Purpose::Mention { .. }, false) => "请先点击选择至少 1 位群成员",
                    };
                    return Ok(CardOutcome::AlertOnly(msg_toast.into()));
                }
                if let Action::Picker(ref picker) = card.action
                    && matches!(picker.purpose, Purpose::Mention { ref body, .. } if body.is_empty())
                {
                    let room = current.clone().context(not_bound_group)?;
                    let choices = picker.choices();
                    let (ids, labels): (Vec<_>, Vec<_>) = choices.into_iter().unzip();
                    let display = labels
                        .iter()
                        .map(|n| format!("@{n}"))
                        .collect::<Vec<_>>()
                        .join(" ");
                    card.action = Action::MentionPrompt;
                    store.pending_mentions.insert(
                        scope(msg),
                        PendingMentionSend {
                            room_wxid: room,
                            at_wxids: ids,
                            at_labels: labels,
                            panel_ref: Some(card_ref.clone()),
                            ticket_id: Some(token.to_string()),
                        },
                    );
                    let kb = InlineKeyboardMarkup::single_row(vec![
                        button(cancel_lbl, token, "cancel").with_style("danger"),
                    ]);
                    return Ok(CardOutcome::Edit {
                        html: if en {
                            format!(
                                "Selected <b>{}</b>. Send your message now.",
                                escape_html(&display)
                            )
                        } else {
                            format!(
                                "已选择 <b>{}</b>，请直接发送消息内容。",
                                escape_html(&display)
                            )
                        },
                        rich_html: None,
                        markup: Some(kb),
                        toast: Some(
                            if en {
                                "Please send your message"
                            } else {
                                "请输入消息内容"
                            }
                            .into(),
                        ),
                    });
                }
                store
                    .command_cards
                    .remove(token)
                    .context(expired_short)?
                    .action
            }
        };

        let text = match action {
            Action::MentionPrompt => {
                return Ok(CardOutcome::ToastOnly(
                    if en {
                        "Please send your message directly"
                    } else {
                        "请直接发送消息内容"
                    }
                    .into(),
                ));
            }
            Action::MentionDisambig {
                room_wxid,
                original_text,
                mut resolved_prefix,
                mut resolved_ids,
                token: _mention_token,
                remaining,
                candidates,
                source_msg_id,
            } => {
                if op == "raw" {
                    let conv_lock = self.conversation_send_lock(&room_wxid).await;
                    let _echo_guard = conv_lock.lock().await;
                    let receipt = self
                        .wx
                        .send_text(&account, &room_wxid, &original_text, "")
                        .await?;
                    if !receipt.new_msg_id.is_empty() && receipt.new_msg_id != "0" {
                        if let Ok(Some(binding)) = self.store.get_binding_by_wxid(&room_wxid).await
                        {
                            self.journal_telegram(
                                &binding,
                                source_msg_id,
                                &account,
                                "text",
                                "text",
                                &original_text,
                                None,
                                &receipt,
                            )
                            .await;
                        } else {
                            let client_msg_id = receipt.effective_client_msg_id();
                            let _ = self
                                .store
                                .save_message_link(&bridge_core::MessageLink {
                                    wx_msg_id: receipt.new_msg_id,
                                    wx_conversation_id: room_wxid,
                                    wx_sender_id: account,
                                    wx_client_msg_id: client_msg_id,
                                    tg_chat_id: msg.chat.id,
                                    tg_topic_id: msg.message_thread_id,
                                    tg_message_id: source_msg_id,
                                    created_at: Utc::now().timestamp(),
                                })
                                .await;
                        }
                    }
                    if en {
                        "✅ Sent as plain text (without @ mention)."
                    } else {
                        "✅ 已按原文本直接发送（未带 @ 提醒）。"
                    }
                    .into()
                } else {
                    let idx = op
                        .parse::<usize>()
                        .ok()
                        .filter(|&i| i < candidates.len())
                        .context(if en {
                            "Member not found"
                        } else {
                            "成员不存在"
                        })?;
                    let (wxid, name) = candidates[idx].clone();
                    resolved_prefix.push('@');
                    resolved_prefix.push_str(&name);
                    resolved_prefix.push('\u{2005}');
                    if !resolved_ids.contains(&wxid) {
                        resolved_ids.push(wxid);
                    }
                    let members = self
                        .store
                        .list_room_members(&room_wxid)
                        .await
                        .unwrap_or_default();
                    match crate::bridge::resolve_direct_room_mentions_from(
                        resolved_prefix,
                        resolved_ids,
                        &remaining,
                        &members,
                        &account,
                    ) {
                        Ok((final_text, final_at_csv)) => {
                            let conv_lock = self.conversation_send_lock(&room_wxid).await;
                            let _echo_guard = conv_lock.lock().await;
                            let receipt = self
                                .wx
                                .send_text(&account, &room_wxid, &final_text, &final_at_csv)
                                .await?;
                            if !receipt.new_msg_id.is_empty() && receipt.new_msg_id != "0" {
                                if let Ok(Some(binding)) =
                                    self.store.get_binding_by_wxid(&room_wxid).await
                                {
                                    self.journal_telegram(
                                        &binding,
                                        source_msg_id,
                                        &account,
                                        "text",
                                        "text",
                                        &final_text,
                                        None,
                                        &receipt,
                                    )
                                    .await;
                                } else {
                                    let client_msg_id = receipt.effective_client_msg_id();
                                    let _ = self
                                        .store
                                        .save_message_link(&bridge_core::MessageLink {
                                            wx_msg_id: receipt.new_msg_id,
                                            wx_conversation_id: room_wxid,
                                            wx_sender_id: account,
                                            wx_client_msg_id: client_msg_id,
                                            tg_chat_id: msg.chat.id,
                                            tg_topic_id: msg.message_thread_id,
                                            tg_message_id: source_msg_id,
                                            created_at: Utc::now().timestamp(),
                                        })
                                        .await;
                                }
                                let _ = self
                                    .tg
                                    .set_message_reaction(msg.chat.id, source_msg_id, "👌")
                                    .await;
                            }
                            if en {
                                format!("✅ Sent with @<b>@{}</b>", escape_html(&name))
                            } else {
                                format!("✅ 已发送并 @ <b>@{}</b>", escape_html(&name))
                            }
                        }
                        Err(next_err) => {
                            let next_tok = uuid::Uuid::new_v4().simple().to_string();
                            let nick_map: BTreeMap<String, String> = self
                                .store
                                .list_room_members(&room_wxid)
                                .await
                                .unwrap_or_default()
                                .into_iter()
                                .filter(|m| !m.nickname.trim().is_empty())
                                .map(|m| (m.wxid, m.nickname.trim().to_string()))
                                .collect();
                            let mut rows = Vec::new();
                            let cand_buttons: Vec<InlineButton> = next_err
                                .candidates
                                .iter()
                                .enumerate()
                                .map(|(i, (cid, cname))| {
                                    let is_dup = next_err
                                        .candidates
                                        .iter()
                                        .any(|(id, n)| n == cname && id != cid);
                                    let nick = nick_map.get(cid).map(String::as_str);
                                    let label = format_member_label(cid, cname, nick, is_dup, 20);
                                    button(format!("@{label}"), &next_tok, &i.to_string())
                                })
                                .collect();
                            rows.extend(cand_buttons.chunks(2).map(|c| c.to_vec()));
                            rows.push(vec![
                                button(
                                    if en {
                                        "📝 Send as plain text"
                                    } else {
                                        "📝 按原文本直接发送"
                                    },
                                    &next_tok,
                                    "raw",
                                )
                                .with_style("primary"),
                                button(cancel_lbl, &next_tok, "cancel").with_style("danger"),
                            ]);
                            let html = if en {
                                format!(
                                    "Selected <b>@{}</b>. Multiple members also match <b>@{}</b> — please pick next:",
                                    escape_html(&name),
                                    escape_html(&next_err.token)
                                )
                            } else {
                                format!(
                                    "已选 <b>@{}</b>，消息中还有多位匹配 <b>@{}</b> 的群成员，请继续选择：",
                                    escape_html(&name),
                                    escape_html(&next_err.token)
                                )
                            };
                            self.interactions.lock().await.command_cards.insert(
                                next_tok,
                                CommandCard {
                                    scope: scope(msg),
                                    account,
                                    binding: Some(room_wxid.clone()),
                                    created: Instant::now(),
                                    action: Action::MentionDisambig {
                                        room_wxid,
                                        original_text,
                                        resolved_prefix: next_err.resolved_prefix,
                                        resolved_ids: next_err.resolved_ids,
                                        token: next_err.token,
                                        remaining: next_err.remaining,
                                        candidates: next_err.candidates,
                                        source_msg_id,
                                    },
                                },
                            );
                            return Ok(CardOutcome::Edit {
                                html,
                                rich_html: None,
                                markup: Some(InlineKeyboardMarkup { rows }),
                                toast: Some(if en {
                                    format!("Selected @{name}; please pick the next match")
                                } else {
                                    format!("已选择 @{name}，请继续确认下一位")
                                }),
                            });
                        }
                    }
                }
            }
            Action::Friend {
                official,
                v1,
                v2,
                title,
                ..
            } => {
                if official {
                    self.wx.follow_official(&account, &v1, &v2).await?;
                    if en {
                        format!(
                            "✅ Followed official account <b>{}</b>\n<code>{}</code>",
                            escape_html(&title),
                            escape_html(&v1)
                        )
                    } else {
                        format!(
                            "✅ 已关注公众号 <b>{}</b>\n<code>{}</code>",
                            escape_html(&title),
                            escape_html(&v1)
                        )
                    }
                } else {
                    self.wx.add_lookup_friend(&account, &v1, &v2).await?;
                    if en {
                        format!("✅ Sent friend request to <b>{}</b>", escape_html(&title))
                    } else {
                        format!("✅ 已向 <b>{}</b> 发送好友申请", escape_html(&title))
                    }
                }
            }
            Action::Picker(p) => {
                ensure!(
                    p.ready(),
                    if en {
                        "Please select enough members before confirming"
                    } else {
                        "请选择足够的成员后再确认"
                    }
                );
                let choices = p.choices();
                ensure!(
                    !choices.is_empty(),
                    if en {
                        "No members selected"
                    } else {
                        "未选择任何成员"
                    }
                );
                let (ids, labels): (Vec<_>, Vec<_>) = choices.iter().cloned().unzip();
                match p.purpose {
                    Purpose::Create(name) => {
                        ensure!(
                            (2..=40).contains(&ids.len()),
                            if en {
                                "Please select between 2 and 40 friends"
                            } else {
                                "请选择 2 至 40 位好友"
                            }
                        );
                        let id = self.wx.create_chatroom(&account, &ids).await?;
                        let renamed = !name.is_empty()
                            && self
                                .wx
                                .set_chatroom_name_unchecked(&account, &id, &name)
                                .await
                                .is_ok();
                        if let Ok((_, rooms)) = self
                            .wx
                            .get_contact_details(&account, std::slice::from_ref(&id))
                            .await
                            && let Some(r) = rooms.into_iter().find(|r| r.chatroom_id == id)
                        {
                            let _ = self.store.upsert_room(&r).await;
                        }
                        if let Ok(fresh_members) =
                            self.wx.get_chatroom_members(&account, &id).await
                            && !fresh_members.is_empty()
                        {
                            let _ = self.store.upsert_room_members(&fresh_members).await;
                        }
                        if let Some(ws) = &self.webui_state {
                            ws.publish_event(bridge_webui::WebUiEvent::Contacts);
                        }
                        let member_preview = labels
                            .iter()
                            .take(6)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(if en { ", " } else { "、" });
                        let more = if labels.len() > 6 {
                            if en {
                                format!(" ({} total)", labels.len())
                            } else {
                                format!(" 等 {} 人", labels.len())
                            }
                        } else {
                            String::new()
                        };
                        if en {
                            let name_line = if renamed {
                                format!("Group name: <code>{}</code>\n", escape_html(&name))
                            } else if !name.is_empty() {
                                "Group name: <i>created, but renaming was unconfirmed — please verify in WeChat</i>\n"
                                    .to_owned()
                            } else {
                                "Group name: <code>Unnamed Group</code>\n".to_owned()
                            };
                            format!(
                                "<b>✅ WeChat group created</b>\n\n{name_line}Initial members: {} (including you; selected {}{})\nWeChat group ID: <code>{}</code>\n\n<i>Group cache refreshed. You can view and chat via <code>/room</code> or WebUI.</i>",
                                ids.len() + 1,
                                escape_html(&member_preview),
                                more,
                                escape_html(&id)
                            )
                        } else {
                            let name_line = if renamed {
                                format!("群名称：<code>{}</code>\n", escape_html(&name))
                            } else if !name.is_empty() {
                                "群名称：<i>已创建但改名未确认，请在微信核对</i>\n".to_owned()
                            } else {
                                "群名称：<code>未命名群聊</code>\n".to_owned()
                            };
                            format!(
                                "<b>✅ 微信群聊创建成功</b>\n\n{name_line}初始成员：{} 人（含自己，已选 {}{}）\n微信群 ID：<code>{}</code>\n\n<i>已自动刷新群聊缓存，可在 <code>/room</code> 或 WebUI 中直接查看和聊天。</i>",
                                ids.len() + 1,
                                escape_html(&member_preview),
                                more,
                                escape_html(&id)
                            )
                        }
                    }
                    Purpose::Invite { room_name } => {
                        let room = current.context(not_bound_group)?;
                        let members = self.wx.get_chatroom_members(&account, &room).await?;
                        let ids = ids
                            .into_iter()
                            .filter(|id| !members.iter().any(|m| m.wxid == *id))
                            .collect::<Vec<_>>();
                        ensure!(
                            !ids.is_empty(),
                            if en {
                                "Selected members are already in the group"
                            } else {
                                "所选成员已在群内"
                            }
                        );
                        let mode = self
                            .wx
                            .invite_chatroom_members(&account, &room, &ids, members.len())
                            .await?;
                        if let Ok(fresh_members) =
                            self.wx.get_chatroom_members(&account, &room).await
                            && !fresh_members.is_empty()
                        {
                            let _ = self.store.upsert_room_members(&fresh_members).await;
                        }
                        if let Some(ws) = &self.webui_state {
                            ws.publish_event(bridge_webui::WebUiEvent::Contacts);
                        }
                        if en {
                            let detail = if mode == "added" {
                                format!("Directly added {} friend(s) to the group", ids.len())
                            } else {
                                format!(
                                    "Sent group invitations to {} friend(s) (requires confirmation or admin approval)",
                                    ids.len()
                                )
                            };
                            format!(
                                "<b>✅ Invitation complete</b>\n\n{detail}\n\n<i>Target group: {}</i>",
                                escape_html(&room_name)
                            )
                        } else {
                            let detail = if mode == "added" {
                                format!("已直接拉入 {} 位好友进群", ids.len())
                            } else {
                                format!("已向 {} 位好友发送入群邀请（需对方确认或群主审核）", ids.len())
                            };
                            format!(
                                "<b>✅ 邀请操作已完成</b>\n\n{detail}\n\n<i>目标群：{}</i>",
                                escape_html(&room_name)
                            )
                        }
                    }
                    Purpose::Mention { body, .. } => {
                        let room = current.context(not_bound_group)?;
                        self.send_mention(msg, &account, &room, &choices, &body)
                            .await?;
                        let display = labels
                            .iter()
                            .map(|n| format!("@{n}"))
                            .collect::<Vec<_>>()
                            .join(" ");
                        if en {
                            format!("✅ Sent with @ <b>{}</b>", escape_html(&display))
                        } else {
                            format!("✅ 已发送并 @ <b>{}</b>", escape_html(&display))
                        }
                    }
                }
            }
        };
        Ok(CardOutcome::Edit {
            html: text,
            rich_html: None,
            markup: None,
            toast: None,
        })
    }

    pub(super) async fn edit_name(&self, account: &str, target: &str, cmd: &str, value: &str) -> Result<bool> {
        let en = self.is_en().await;
        let room = target.ends_with("@chatroom");
        if cmd == "/nick" {
            ensure!(
                room,
                if en {
                    "This action is only available in WeChat groups"
                } else {
                    "该操作仅适用于微信群"
                }
            );
            self.wx
                .set_chatroom_nickname(account, target, value)
                .await?;
            return Ok(false);
        }
        let (name, photo) = if room {
            self.wx.set_chatroom_remarks(account, target, value).await?;
            let mut cached = self.store.get_room(target).await?;
            if cached.is_none()
                && let Ok((_, rooms)) = self
                    .wx
                    .get_contact_details(account, &[target.to_string()])
                    .await
                && let Some(fetched) = rooms.into_iter().find(|r| r.chatroom_id == target)
            {
                let _ = self.store.upsert_room(&fetched).await;
                cached = Some(fetched);
            }
            if let Some(mut r) = cached {
                r.remark = value.into();
                self.store.set_room_remark(target, value).await?;
                let title = self.group_title(true, &r.name, &r.remark, target).await;
                (title, r.avatar_url)
            } else {
                if value.trim().is_empty() {
                    // Preserve existing Telegram group/topic title when clearing remark without
                    // cached or live room metadata so we never clobber `binding.title` with raw ID.
                    return Ok(false);
                }
                let base_name = self
                    .store
                    .get_binding_by_wxid(target)
                    .await?
                    .map(|b| b.title)
                    .unwrap_or_default();
                let title = self.group_title(true, &base_name, value, target).await;
                (title, String::new())
            }
        } else {
            let contact = self.store.get_contact(target).await?;
            ensure!(
                !target.ends_with("@chatroom")
                    && !target.ends_with("@im.chatroom")
                    && !target.starts_with("gh_")
                    && target != "app"
                    && !target.ends_with("@app")
                    && !super::is_system_wechat_id(target)
                    && (target.ends_with("@openim")
                        || contact
                            .as_ref()
                            .and_then(|c| is_official_verify_flag(c.verify_flag))
                            != Some(true)),
                if en {
                    "Remarks can only be edited for friends"
                } else {
                    "只支持修改好友的备注"
                }
            );
            self.wx.set_friend_remark(account, target, value).await?;
            let _ = self.store.set_contact_remark(target, value).await;
            if contact.is_none() && value.trim().is_empty() {
                // Preserve existing Telegram group/topic title when clearing remark without
                // cached contact metadata so we never clobber `binding.title` with raw `wxid`.
                return Ok(false);
            }
            let (nick, avatar) = contact
                .map(|c| (c.nickname, c.avatar_url))
                .unwrap_or_default();
            let title = self.group_title(false, &nick, value, target).await;
            (title, avatar)
        };
        if let Some(b) = self.store.get_binding_by_wxid(target).await? {
            return Ok(self
                .sync_telegram_binding_metadata(&b, &name, &photo, false)
                .await);
        }
        Ok(false)
    }

    pub(super) async fn restore_location(&self, msg: &TgMessage) -> Result<()> {
        let en = self.is_en().await;
        let reply_hint = if en {
            "Please reply to a WeChat location card sent by the bot in the original chat or topic and send /location."
        } else {
            "请在原来的聊天或话题中，回复机器人发出的微信位置卡片并发送 /location。"
        };
        let unavailable_hint = if en {
            "Unable to restore the place name or address for this location card: the record may have been cleaned up, the message may be protected, or it only had coordinates."
        } else {
            "无法恢复这条位置卡片的地名或地址：原记录可能已清理，消息可能受保护，或原卡片只有坐标。"
        };
        let reply = msg
            .real_reply()
            .filter(|r| {
                r.chat.id == msg.chat.id && r.from.as_ref().is_some_and(|s| s.id == self.bot_id)
            })
            .context(reply_hint)?;
        ensure!(
            !reply.has_protected_content && !msg.has_protected_content,
            "{unavailable_hint}"
        );
        let (lat, lon, mut title, mut address) = if let Some(v) = &reply.venue {
            (
                v.location.latitude,
                v.location.longitude,
                v.title.clone(),
                v.address.clone(),
            )
        } else if let Some(v) = &reply.location {
            (v.latitude, v.longitude, String::new(), String::new())
        } else {
            bail!("{reply_hint}");
        };
        let link = self
            .store
            .find_link_by_tg(msg.chat.id, reply.message_id)
            .await?;
        let is_forum = msg.chat.is_forum == Some(true);
        let expected_topic = if is_forum { msg.message_thread_id } else { None };
        let link_topic = if is_forum {
            link.as_ref()
                .map(|l| l.tg_topic_id)
                .unwrap_or(reply.message_thread_id)
        } else {
            None
        };
        ensure!(link_topic == expected_topic, "{unavailable_hint}");
        let bound_target = self
            .store
            .get_binding_by_tg(msg.chat.id, expected_topic)
            .await?
            .map(|b| b.wxid);
        if (title.trim().is_empty() || address.trim().is_empty())
            && let Some(link) = link
            && bound_target.as_deref() == Some(&link.wx_conversation_id)
        {
            // Direct inbox lookup by (wx_conversation_id, wx_msg_id) without scanning 1000 rows (`v6` parity).
            let direct_row = if let Ok(Some(row_id)) = self
                .store
                .find_inbox_id(&link.wx_conversation_id, &link.wx_msg_id)
                .await
            {
                self.store.get_inbox_message(row_id).await.ok().flatten()
            } else {
                None
            };
            if let Some(row) = direct_row {
                if title.trim().is_empty() {
                    title = row.body.clone();
                }
                if let Some(details) = row
                    .details
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .filter(|v| v.is_object())
                {
                    if address.trim().is_empty() {
                        address = details["description"]
                            .as_str()
                            .or_else(|| details["address"].as_str())
                            .unwrap_or("")
                            .to_string();
                    }
                    if title.trim().is_empty()
                        && let Some(lbl) = details["title"].as_str().or_else(|| details["label"].as_str())
                    {
                        title = lbl.to_string();
                    }
                }
            }
        }
        if title.trim().is_empty()
            && let Some(rows) = reply
                .reply_markup
                .as_ref()
                .and_then(|m| m.get("inline_keyboard"))
                .and_then(|v| v.as_array())
            && rows.len() == 1
            && let Some(first_row) = rows[0].as_array()
            && first_row.len() == 1
            && first_row[0].get("callback_data").and_then(|v| v.as_str()) == Some("null")
            && let Some(btn_text) = first_row[0]
                .get("text")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            title = btn_text.to_string();
        }
        if title.trim().is_empty() && !address.trim().is_empty() {
            title = address.clone();
        }
        ensure!(!title.trim().is_empty(), "{unavailable_hint}");
        if address.is_empty() {
            address = title.clone();
        }
        let mut copy_row = Vec::new();
        let clip_copy = |s: &str| -> String {
            let mut out = String::new();
            for ch in s.trim().chars() {
                if out.len() + ch.len_utf8() > 256 {
                    break;
                }
                out.push(ch);
            }
            out
        };
        let t_copy = clip_copy(&title);
        if !t_copy.is_empty() {
            copy_row.push(InlineButton::copy_text(
                if en { "📋 Copy Name" } else { "📋 复制地名" },
                t_copy,
            ));
        }
        let a_copy = clip_copy(&address);
        if !a_copy.is_empty() && a_copy != title.trim() {
            copy_row.push(InlineButton::copy_text(
                if en { "📋 Copy Address" } else { "📋 复制地址" },
                a_copy,
            ));
        }
        if copy_row.is_empty() {
            copy_row.push(InlineButton::copy_text(
                if en {
                    "📋 Copy Coordinates"
                } else {
                    "📋 复制坐标"
                },
                format!("{lat:.6},{lon:.6}"),
            ));
        }
        let mut venue_opts = reply_opts(msg);
        venue_opts.topic_id = expected_topic;
        if !copy_row.is_empty() {
            venue_opts.reply_markup = Some(InlineKeyboardMarkup::single_row(copy_row));
        }
        self.tg
            .send_venue(msg.chat.id, lat, lon, &title, &address, &venue_opts)
            .await
            .map_err(|_| anyhow::anyhow!(if en { "Send failed" } else { "发送失败" }))?;
        Ok(())
    }

}


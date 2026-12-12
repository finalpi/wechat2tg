use super::*;

impl Bridge {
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

}


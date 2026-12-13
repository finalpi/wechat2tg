use super::*;

impl Bridge {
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
            format!("{} · {kind_tag}", escape_html(display_name)),
            String::new(),
            format!("当前状态：<b>{status}</b>"),
            format!("微信 ID：<code>{}</code>", escape_html(&bound.wxid)),
        ];
        let mut rich_rows = vec![
            RichTableRow::plain("会话", format!("{display_name} · {kind_tag}")),
            RichTableRow::plain("当前状态", status),
            RichTableRow::raw("微信 ID", format!("<code>{}</code>", escape_html(&bound.wxid))),
        ];
        if let Some(e) = entry
            && !e.note.trim().is_empty()
        {
            lines.push(format!("屏蔽备注：{}", escape_html(e.note.trim())));
            rich_rows.push(RichTableRow::plain("屏蔽备注", e.note.trim()));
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
            html_lines.push(String::new());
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
        if !page_items.is_empty() {
            let mut trs = String::from("<tr><th>类型</th><th>名称</th><th>备注</th></tr>");
            for item in &page_items {
                let kind_label = match item.kind {
                    1 => "群聊",
                    2 => "公众号",
                    _ => "好友",
                };
                let label = if item.name.trim().is_empty() {
                    item.wxid.as_str()
                } else {
                    item.name.as_str()
                };
                let note = if item.note.trim().is_empty() {
                    "—"
                } else {
                    item.note.trim()
                };
                trs.push_str(&format!(
                    "<tr><th>{}</th><td>{}</td><td>{}</td></tr>",
                    kind_label,
                    escape_html(label),
                    escape_html(note)
                ));
            }
            let striped = if page_items.len() >= 3 { " striped" } else { "" };
            rich_blocks.push(format!("<table bordered{striped} compact>{trs}</table>"));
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
        let mut rich_trs = String::from("<tr><th>类型</th><th>名称</th></tr>");
        for (_id, name, kind) in slice {
            let kind_label = match kind {
                1 => "群聊",
                2 => "公众号",
                _ => "好友",
            };
            rich_trs.push_str(&format!(
                "<tr><th>{}</th><td>{}</td></tr>",
                kind_label,
                escape_html(name)
            ));
        }
        let striped = if slice.len() >= 3 { " striped" } else { "" };
        let rich_html = format!(
            "<h4><b>选择要拉黑的会话</b></h4>\n<footer>关键词：{} · 共 {total} 项 · 第 {cur_page}/{total_pages} 页</footer>\n<table bordered{striped} compact>{rich_trs}</table>\n<hr/>\n<footer>点击下方候选条目确认加入黑名单</footer>",
            escape_html(&sess.query)
        );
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
            let html = "<b>添加黑名单</b>\n\n可直接发送要拉黑的<b>群名 / 好友昵称 / 备注 / 微信 ID</b>，或点击下方按分类浏览通讯录：";
            let kb = InlineKeyboardMarkup {
                rows: vec![
                    vec![
                        InlineButton::callback("👥 浏览群聊", "bl:ab:room:0"),
                        InlineButton::callback("👤 浏览好友", "bl:ab:contact:0"),
                        InlineButton::callback("📰 浏览公众号", "bl:ab:official:0"),
                    ],
                    vec![InlineButton::callback("❌ 取消", "bl:list").with_style("danger")],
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
            let rich_html = if candidates.is_empty() {
                None
            } else {
                let mut trs = String::from("<tr><th>类型</th><th>名称</th><th>状态</th></tr>");
                for (_wxid, name, tag, blocked) in
                    candidates.iter().skip(page * PAGE_SIZE).take(PAGE_SIZE)
                {
                    let kind_label = match *tag {
                        "[群]" => "群聊",
                        "[公]" => "公众号",
                        _ => "好友",
                    };
                    let state_label = if *blocked { "已拉黑" } else { "未拉黑" };
                    trs.push_str(&format!(
                        "<tr><th>{}</th><td>{}</td><td>{}</td></tr>",
                        kind_label,
                        escape_html(name),
                        state_label
                    ));
                }
                let page_len = candidates.iter().skip(page * PAGE_SIZE).take(PAGE_SIZE).count();
                let striped = if page_len >= 3 { " striped" } else { "" };
                Some(format!(
                    "<h4><b>通讯录搜索</b></h4>\n<footer>关键词：{} · 命中 {total} 项 · 第 {}/{pages} 页</footer>\n<table bordered{striped} compact>{trs}</table>\n<hr/>\n<footer>点击下方未拉黑条目直接加入黑名单，或点击已拉黑条目查看详情</footer>",
                    escape_html(&query),
                    page + 1
                ))
            };
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            let compat = self.is_compat_mode(m.chat.id).await;
            let _ = self
                .tg
                .deliver_rich_card(
                    m.chat.id,
                    &html,
                    rich_html.as_deref(),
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
            let rich_html = if total == 0 {
                None
            } else {
                let mut trs = String::from("<tr><th>名称</th><th>状态</th></tr>");
                let page_slice: Vec<_> = candidates
                    .iter()
                    .skip(page * PAGE_SIZE)
                    .take(PAGE_SIZE)
                    .collect();
                for (_wxid, name, blocked) in &page_slice {
                    trs.push_str(&format!(
                        "<tr><td>{}</td><td>{}</td></tr>",
                        escape_html(name),
                        if *blocked { "已拉黑" } else { "未拉黑" }
                    ));
                }
                let striped = if page_slice.len() >= 3 { " striped" } else { "" };
                Some(format!(
                    "<h4><b>浏览{cat_label}</b></h4>\n<footer>共 {total} 个 · 第 {}/{pages} 页</footer>\n<table bordered{striped} compact>{trs}</table>\n<hr/>\n<footer>点击下方条目直接加入黑名单或查看详情</footer>",
                    page + 1
                ))
            };
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            let compat = self.is_compat_mode(m.chat.id).await;
            let _ = self
                .tg
                .deliver_rich_card(
                    m.chat.id,
                    &html,
                    rich_html.as_deref(),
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
                "<b>编辑屏蔽备注</b> · {}\n当前备注：{}\n\n请直接发送新的屏蔽备注（发送 <code>-</code> 可清空备注）：",
                escape_html(display_name),
                cur_note
            );
            let kb = InlineKeyboardMarkup::single_row(vec![
                InlineButton::callback("❌ 取消", format!("bl:v:{tok}")).with_style("danger"),
            ]);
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
                "<b>编辑显示名称</b> · <code>{}</code>\n当前名称：{}\n\n请直接发送新的显示名称：",
                escape_html(&wxid),
                escape_html(cur_name)
            );
            let kb = InlineKeyboardMarkup::single_row(vec![
                InlineButton::callback("❌ 取消", format!("bl:v:{tok}")).with_style("danger"),
            ]);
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
            let kb = InlineKeyboardMarkup::single_row(vec![
                InlineButton::callback("❌ 取消", "bl:list").with_style("danger"),
            ]);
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

}


use super::*;

fn bl_kind_tag(kind: i32, en: bool) -> &'static str {
    match (kind, en) {
        (1, true) => "[Group]",
        (2, true) => "[OA]",
        (_, true) => "[Friend]",
        (1, false) => "[群]",
        (2, false) => "[公]",
        (_, false) => "[友]",
    }
}

fn bl_kind_label(kind: i32, en: bool) -> &'static str {
    match (kind, en) {
        (1, true) => "Group",
        (2, true) => "Official Account",
        (_, true) => "Friend",
        (1, false) => "群聊",
        (2, false) => "公众号",
        (_, false) => "好友",
    }
}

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
        let en = self.is_en().await;
        let sep = if en { ": " } else { "：" };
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
        let kind_code = if bound.is_room {
            1
        } else {
            classify_blacklist_kind(&bound.wxid, verify_flag)
        };
        let kind_tag = match (kind_code, en) {
            (1, true) => "WeChat Group",
            (2, true) => "Official Account",
            (_, true) => "Friend",
            (1, false) => "微信群",
            (2, false) => "公众号",
            (_, false) => "好友",
        };
        let status = if blocked {
            if en {
                "Blacklisted (messages blocked)"
            } else {
                "已在黑名单中（已屏蔽消息）"
            }
        } else if en {
            "Receiving messages normally"
        } else {
            "正常接收消息"
        };
        let title_txt = if en {
            "Current Chat Blacklist Status"
        } else {
            "当前会话黑名单状态"
        };
        let lbl_chat = if en { "Chat" } else { "会话" };
        let lbl_status = if en { "Status" } else { "当前状态" };
        let lbl_wxid = if en { "WeChat ID" } else { "微信 ID" };
        let lbl_note = if en { "Block note" } else { "屏蔽备注" };
        let mut lines = vec![
            format!("<b>{title_txt}</b>"),
            format!("{} · {kind_tag}", escape_html(display_name)),
            String::new(),
            format!("{lbl_status}{sep}<b>{status}</b>"),
            format!("{lbl_wxid}{sep}<code>{}</code>", escape_html(&bound.wxid)),
        ];
        let mut rich_rows = vec![
            RichTableRow::plain(lbl_chat, format!("{display_name} · {kind_tag}")),
            RichTableRow::plain(lbl_status, status),
            RichTableRow::raw(lbl_wxid, format!("<code>{}</code>", escape_html(&bound.wxid))),
        ];
        if let Some(e) = entry
            && !e.note.trim().is_empty()
        {
            lines.push(format!("{lbl_note}{sep}{}", escape_html(e.note.trim())));
            rich_rows.push(RichTableRow::plain(lbl_note, e.note.trim()));
        }
        let html = lines.join("\n");
        let rich_html = build_rich_table_card_html(
            &rich_rows,
            Some(title_txt),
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
                InlineButton::callback(
                    if en {
                        "Remove from Blacklist"
                    } else {
                        "移出黑名单"
                    },
                    format!("bl:cur:rm:{bl_tok}"),
                )
                .with_style("primary"),
            ];
            if entry.is_some() {
                row.push(InlineButton::callback(
                    if en { "✏️ Edit Note" } else { "✏️ 编辑备注" },
                    format!("bl:n:{bl_tok}"),
                ));
            }
            row
        } else {
            vec![
                InlineButton::callback(
                    if en {
                        "Blacklist Current Chat"
                    } else {
                        "拉黑当前会话"
                    },
                    format!("bl:cur:add:{bl_tok}"),
                )
                .with_style("danger"),
            ]
        };
        let kb = InlineKeyboardMarkup {
            rows: vec![
                primary_row,
                vec![
                    InlineButton::callback(
                        if en {
                            "View All Blacklist"
                        } else {
                            "查看全部黑名单"
                        },
                        "bl:l:all:1",
                    ),
                    InlineButton::callback(if en { "Close" } else { "关闭" }, "bl:close"),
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

        let en = self.is_en().await;
        let title_txt = if en {
            "Blacklist Management"
        } else {
            "黑名单管理"
        };
        let mut html_lines = vec![
            format!("<b>{title_txt}</b>"),
            if en {
                format!(
                    "Total <b>{}</b> · Groups {} · Friends {} · Official {}",
                    all.len(),
                    rooms_cnt,
                    friends_cnt,
                    officials_cnt
                )
            } else {
                format!(
                    "共 <b>{}</b> 项 · 群聊 {} · 好友 {} · 公众号 {}",
                    all.len(),
                    rooms_cnt,
                    friends_cnt,
                    officials_cnt
                )
            },
        ];
        if !view.query.trim().is_empty() {
            html_lines.push(if en {
                format!(
                    "Search: <code>{}</code> ({} matched)",
                    escape_html(view.query.trim()),
                    total
                )
            } else {
                format!(
                    "当前搜索：<code>{}</code>（命中 {} 项）",
                    escape_html(view.query.trim()),
                    total
                )
            });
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
            fbtn("all", if en { "All" } else { "全部" }),
            fbtn("room", if en { "Groups" } else { "群聊" }),
            fbtn("friend", if en { "Friends" } else { "好友" }),
            fbtn("official", if en { "Official" } else { "公众号" }),
        ]);

        if page_items.is_empty() {
            let empty_msg = if !view.query.trim().is_empty() {
                if en {
                    "No matching items in blacklist. You can search contacts and add directly."
                } else {
                    "未在黑名单中找到匹配项，可直接去通讯录搜索并添加。"
                }
            } else if all.is_empty() {
                if en {
                    "Blacklist is empty. Groups muted with /message or manually added chats will appear here."
                } else {
                    "当前黑名单为空。群内用 /message 屏蔽的群聊，或手动添加的会话都会统一显示在这里。"
                }
            } else if en {
                "No blacklist entries in this category."
            } else {
                "当前分类下暂无黑名单记录。"
            };
            html_lines.push(format!("<i>{empty_msg}</i>"));
        } else {
            html_lines.push(String::new());
            html_lines.push(
                if en {
                    "Tap an entry to view details, edit note, or remove from blacklist:"
                } else {
                    "点击条目查看详情、编辑备注或移出黑名单："
                }
                .to_string(),
            );
            let mut inter = self.interactions.lock().await;
            for item in &page_items {
                let tag = bl_kind_tag(item.kind, en);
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
                nav.push(InlineButton::callback(
                    if en { "‹ Prev" } else { "‹ 上一页" },
                    format!("bl:p:{}", page - 1),
                ));
            }
            nav.push(InlineButton::callback(format!("{page}/{pages}"), "bl:noop"));
            if page < pages {
                nav.push(InlineButton::callback(
                    if en { "Next ›" } else { "下一页 ›" },
                    format!("bl:p:{}", page + 1),
                ));
            }
            kb_rows.push(nav);
        }

        if page_items.is_empty() && !view.query.trim().is_empty() {
            kb_rows.push(vec![
                InlineButton::callback(
                    if en {
                        "🔍 Search Contacts & Add"
                    } else {
                        "🔍 去通讯录搜索并添加"
                    },
                    "bl:aq",
                )
                .with_style("primary"),
                InlineButton::callback(
                    if en { "Clear Search" } else { "清除搜索" },
                    "bl:clear",
                ),
            ]);
        } else {
            kb_rows.push(vec![
                InlineButton::callback(
                    if en { "Add to Blacklist" } else { "添加黑名单" },
                    "bl:add",
                )
                .with_style("primary"),
                if !view.query.trim().is_empty() {
                    InlineButton::callback(
                        if en { "Clear Search" } else { "清除搜索" },
                        "bl:clear",
                    )
                } else {
                    InlineButton::callback(if en { "Search" } else { "搜索" }, "bl:search")
                },
            ]);
        }
        kb_rows.push(vec![InlineButton::callback(
            if en { "Close" } else { "关闭" },
            "bl:close",
        )]);

        let subtitle = if en {
            format!(
                "Total {} · Groups {} · Friends {} · Official {}",
                all.len(),
                rooms_cnt,
                friends_cnt,
                officials_cnt
            )
        } else {
            format!(
                "共 {} 项 · 群聊 {} · 好友 {} · 公众号 {}",
                all.len(),
                rooms_cnt,
                friends_cnt,
                officials_cnt
            )
        };
        let footer = if page_items.is_empty() {
            if !view.query.trim().is_empty() {
                if en {
                    "No matching items in blacklist. You can search contacts and add directly."
                } else {
                    "未在黑名单中找到匹配项，可直接去通讯录搜索并添加。"
                }
            } else if all.is_empty() {
                if en {
                    "Blacklist is empty. Groups muted with /message or manually added chats will appear here."
                } else {
                    "当前黑名单为空。群内用 /message 屏蔽的群聊，或手动添加的会话都会统一显示在这里。"
                }
            } else if en {
                "No blacklist entries in this category."
            } else {
                "当前分类下暂无黑名单记录。"
            }
        } else if en {
            "Tap an entry to view details or remove from blacklist, or use the buttons below to add / search."
        } else {
            "点击条目查看详情或移出黑名单，或使用下方按钮添加 / 搜索。"
        };
        let mut rich_blocks = vec![
            format!("<h4><b>{title_txt}</b></h4>"),
            format!("<footer>{}</footer>", escape_html(&subtitle)),
        ];
        if !view.query.trim().is_empty() {
            rich_blocks.push(if en {
                format!(
                    "<p>Search: <code>{}</code> ({} matched)</p>",
                    escape_html(view.query.trim()),
                    total
                )
            } else {
                format!(
                    "<p>当前搜索：<code>{}</code>（命中 {} 项）</p>",
                    escape_html(view.query.trim()),
                    total
                )
            });
        }
        if !page_items.is_empty() {
            let mut trs = String::from(if en {
                "<tr><th>Type</th><th>Name</th><th>Note</th></tr>"
            } else {
                "<tr><th>类型</th><th>名称</th><th>备注</th></tr>"
            });
            for item in &page_items {
                let kind_label = bl_kind_label(item.kind, en);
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
        let en = self.is_en().await;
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
                    let tag = bl_kind_tag(*kind, en);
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
                    if en { "‹ Prev" } else { "‹ 上一页" },
                    format!("bl:addpage:{sess_tok}:{}", cur_page - 1),
                ));
            }
            nav.push(InlineButton::callback(
                format!("{cur_page}/{total_pages}"),
                "bl:noop",
            ));
            if cur_page < total_pages {
                nav.push(InlineButton::callback(
                    if en { "Next ›" } else { "下一页 ›" },
                    format!("bl:addpage:{sess_tok}:{}", cur_page + 1),
                ));
            }
            kb_rows.push(nav);
        }
        let back_lbl = if en { "‹ Back to List" } else { "‹ 返回列表" };
        if sess.include_research {
            kb_rows.push(vec![
                InlineButton::callback(if en { "Search Again" } else { "重新搜索" }, "bl:add"),
                InlineButton::callback(back_lbl, "bl:list"),
            ]);
        } else {
            kb_rows.push(vec![InlineButton::callback(back_lbl, "bl:list")]);
        }
        let html = if en {
            format!(
                "<b>Select chat to blacklist</b>\n\nKeyword: <code>{}</code> ({total} total)\nTap a candidate below to add it to the blacklist:",
                escape_html(&sess.query)
            )
        } else {
            format!(
                "<b>选择要拉黑的会话</b>\n\n关键词：<code>{}</code>（共 {total} 项）\n点击下方候选条目确认加入黑名单：",
                escape_html(&sess.query)
            )
        };
        let mut rich_trs = String::from(if en {
            "<tr><th>Type</th><th>Name</th></tr>"
        } else {
            "<tr><th>类型</th><th>名称</th></tr>"
        });
        for (_id, name, kind) in slice {
            let kind_label = bl_kind_label(*kind, en);
            rich_trs.push_str(&format!(
                "<tr><th>{}</th><td>{}</td></tr>",
                kind_label,
                escape_html(name)
            ));
        }
        let striped = if slice.len() >= 3 { " striped" } else { "" };
        let rich_html = if en {
            format!(
                "<h4><b>Select chat to blacklist</b></h4>\n<footer>Keyword: {} · {total} total · Page {cur_page}/{total_pages}</footer>\n<table bordered{striped} compact>{rich_trs}</table>\n<hr/>\n<footer>Tap a candidate below to add it to the blacklist</footer>",
                escape_html(&sess.query)
            )
        } else {
            format!(
                "<h4><b>选择要拉黑的会话</b></h4>\n<footer>关键词：{} · 共 {total} 项 · 第 {cur_page}/{total_pages} 页</footer>\n<table bordered{striped} compact>{rich_trs}</table>\n<hr/>\n<footer>点击下方候选条目确认加入黑名单</footer>",
                escape_html(&sess.query)
            )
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
        let en = self.is_en().await;
        let sep = if en { ": " } else { "：" };
        let kind_label = bl_kind_label(item.kind, en);
        let display = if item.name.trim().is_empty() {
            item.wxid.as_str()
        } else {
            item.name.as_str()
        };
        let binding_status = match self.store.get_binding_by_wxid(&item.wxid).await {
            Ok(Some(b)) => {
                if b.tg_topic_id.is_some() {
                    if en {
                        "Bound (Topic mode)"
                    } else {
                        "已绑定（话题模式）"
                    }
                } else if !b.enabled {
                    if en {
                        "Bound (Standalone group · Muted)"
                    } else {
                        "已绑定（独立群 · 已静音）"
                    }
                } else if en {
                    "Bound (Standalone group · Active)"
                } else {
                    "已绑定（独立群 · 正常）"
                }
            }
            _ => {
                if en {
                    "Unbound (won't auto-create group)"
                } else {
                    "未绑定（不会自动建群）"
                }
            }
        };
        let source_label = match item.source.as_str() {
            "group" | "group_mute" | "message" => {
                if en {
                    "Muted via /message"
                } else {
                    "群内 /message 屏蔽"
                }
            }
            "webui" => "WebUI",
            _ => {
                if en { "Manually added" } else { "手动添加" }
            }
        };
        let tz = bridge_core::configured_tz_offset();
        let updated_str = chrono::DateTime::from_timestamp_millis(item.updated_at)
            .or_else(|| chrono::DateTime::from_timestamp(item.updated_at, 0))
            .map(|dt| dt.with_timezone(&tz).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|| if en { "Unknown".into() } else { "未知".into() });
        let note_display = if item.note.trim().is_empty() {
            if en { "None" } else { "无" }
        } else {
            item.note.trim()
        };
        let title_txt = if en {
            "Blacklist Details"
        } else {
            "黑名单详情"
        };
        let lbl_name = if en { "Name" } else { "名称" };
        let lbl_type = if en { "Type" } else { "类型" };
        let lbl_wxid = if en { "WeChat ID" } else { "微信 ID" };
        let lbl_src = if en { "Source" } else { "屏蔽来源" };
        let lbl_bind = if en { "Binding" } else { "绑定状态" };
        let lbl_note = if en { "Note" } else { "屏蔽备注" };
        let lbl_upd = if en { "Updated" } else { "更新时间" };
        let rows = vec![
            RichTableRow::plain(lbl_name, display),
            RichTableRow::plain(lbl_type, kind_label),
            RichTableRow::raw(lbl_wxid, format!("<code>{}</code>", escape_html(&item.wxid))),
            RichTableRow::plain(lbl_src, source_label),
            RichTableRow::plain(lbl_bind, binding_status),
            RichTableRow::plain(lbl_note, note_display),
            RichTableRow::plain(lbl_upd, &updated_str),
        ];
        let lines = [
            format!("<b>{title_txt}</b>"),
            format!("{lbl_name}{sep}<b>{}</b>", escape_html(display)),
            format!("{lbl_type}{sep}{kind_label}"),
            format!("{lbl_wxid}{sep}<code>{}</code>", escape_html(&item.wxid)),
            format!("{lbl_src}{sep}{source_label}"),
            format!("{lbl_bind}{sep}{binding_status}"),
            format!("{lbl_note}{sep}{}", escape_html(note_display)),
            format!("{lbl_upd}{sep}<code>{updated_str}</code>"),
        ];
        let rich_html =
            build_rich_table_card_html(&rows, Some(title_txt), Some(display), None, None);
        let tok = self
            .interactions
            .lock()
            .await
            .register_blacklist_target(&item.wxid);
        let kb = InlineKeyboardMarkup {
            rows: vec![
                vec![
                    InlineButton::callback(
                        if en { "✏️ Edit Note" } else { "✏️ 编辑备注" },
                        format!("bl:n:{tok}"),
                    ),
                    InlineButton::callback(
                        if en { "🏷 Edit Name" } else { "🏷 编辑名称" },
                        format!("bl:m:{tok}"),
                    ),
                ],
                vec![
                    InlineButton::callback(
                        if en {
                            "Remove from Blacklist"
                        } else {
                            "移出黑名单"
                        },
                        format!("bl:rm:{tok}"),
                    )
                    .with_style("primary"),
                ],
                vec![InlineButton::callback(
                    if en { "‹ Back to List" } else { "‹ 返回列表" },
                    "bl:list",
                )],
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
        let en = self.is_en().await;
        let expired_msg = if en {
            "Action expired. Please refresh the list."
        } else {
            "操作已过期，请刷新列表。"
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
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en { "Cancelled" } else { "已取消" }),
                        false,
                    )
                    .await;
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
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en { "Search cleared" } else { "已清除搜索" }),
                    false,
                )
                .await;
            self.show_blacklist_card(m.chat.id, m.message_thread_id, Some(m.message_id))
                .await;
            return;
        }
        if rest == "refresh" {
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en { "Refreshed" } else { "已刷新" }),
                    false,
                )
                .await;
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
            let html = if en {
                "<b>Add to Blacklist</b>\n\nSend a <b>group name / friend nickname / remark / WeChat ID</b> to block, or browse contacts by category below:"
            } else {
                "<b>添加黑名单</b>\n\n可直接发送要拉黑的<b>群名 / 好友昵称 / 备注 / 微信 ID</b>，或点击下方按分类浏览通讯录："
            };
            let kb = InlineKeyboardMarkup {
                rows: vec![
                    vec![
                        InlineButton::callback(
                            if en { "👥 Browse Groups" } else { "👥 浏览群聊" },
                            "bl:ab:room:0",
                        ),
                        InlineButton::callback(
                            if en { "👤 Browse Friends" } else { "👤 浏览好友" },
                            "bl:ab:contact:0",
                        ),
                        InlineButton::callback(
                            if en { "📰 Browse Official" } else { "📰 浏览公众号" },
                            "bl:ab:official:0",
                        ),
                    ],
                    vec![
                        InlineButton::callback(if en { "❌ Cancel" } else { "❌ 取消" }, "bl:list")
                            .with_style("danger"),
                    ],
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
            let mut candidates: Vec<(String, String, i32, bool)> = Vec::new();
            let mut seen_wxids = std::collections::HashSet::new();
            for r in self.store.list_rooms(Some(&query), 200).await.unwrap_or_default() {
                if seen_wxids.insert(r.chatroom_id.clone()) {
                    let blocked = blocked_set.contains(&r.chatroom_id);
                    candidates.push((r.chatroom_id.clone(), r.display_name().to_string(), 1, blocked));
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
                    let kind = classify_blacklist_kind(&c.wxid, c.verify_flag);
                    let blocked = blocked_set.contains(&c.wxid);
                    candidates.push((c.wxid.clone(), c.display_name().to_string(), kind, blocked));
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
                    let kind = if b.is_room {
                        1
                    } else {
                        classify_blacklist_kind(&b.wxid, None)
                    };
                    let blocked = blocked_set.contains(&b.wxid);
                    candidates.push((b.wxid, name, kind, blocked));
                }
            }
            const PAGE_SIZE: usize = 6;
            let total = candidates.len();
            let pages = total.div_ceil(PAGE_SIZE).max(1);
            let page = page.min(pages - 1);
            let mut rows = Vec::new();
            {
                let mut inter = self.interactions.lock().await;
                for (wxid, name, kind, blocked) in
                    candidates.iter().skip(page * PAGE_SIZE).take(PAGE_SIZE)
                {
                    let tag = bl_kind_tag(*kind, en);
                    let tok = inter.register_blacklist_target(wxid);
                    let lbl: String = name.chars().take(20).collect();
                    if *blocked {
                        rows.push(vec![InlineButton::callback(
                            if en {
                                format!("✓ Blocked · {tag} {lbl}")
                            } else {
                                format!("✓ 已拉黑 · {tag} {lbl}")
                            },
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
                            if en {
                                format!(
                                    "➕ Block by WeChat ID ({})",
                                    query.chars().take(18).collect::<String>()
                                )
                            } else {
                                format!(
                                    "➕ 直接按微信 ID 拉黑 ({})",
                                    query.chars().take(18).collect::<String>()
                                )
                            },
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
                        if en { "‹ Prev" } else { "‹ 上一页" },
                        format!("bl:aq:{}", page - 1),
                    ));
                }
                nav.push(InlineButton::callback(
                    format!("{}/{pages}", page + 1),
                    "bl:noop",
                ));
                if page + 1 < pages {
                    nav.push(InlineButton::callback(
                        if en { "Next ›" } else { "下一页 ›" },
                        format!("bl:aq:{}", page + 1),
                    ));
                }
                rows.push(nav);
            }
            rows.push(vec![
                InlineButton::callback(if en { "Search Again" } else { "重新搜索" }, "bl:add"),
                InlineButton::callback(
                    if en { "‹ Back to List" } else { "‹ 返回列表" },
                    "bl:list",
                ),
            ]);
            let html = if candidates.is_empty() {
                if en {
                    format!(
                        "<b>Directory Search: <code>{}</code></b>\n\n<i>No matching contacts found (try /sync first).</i>",
                        escape_html(&query)
                    )
                } else {
                    format!(
                        "<b>通讯录搜索：<code>{}</code></b>\n\n<i>未在通讯录中找到匹配项（可先发送 /sync 同步通讯录）。</i>",
                        escape_html(&query)
                    )
                }
            } else if en {
                format!(
                    "<b>Directory Search: <code>{}</code> ({} matched · Page {}/{})</b>\n\nTap an unblocked entry to add to blacklist, or tap a blocked entry to view details:",
                    escape_html(&query),
                    total,
                    page + 1,
                    pages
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
                let mut trs = String::from(if en {
                    "<tr><th>Type</th><th>Name</th><th>Status</th></tr>"
                } else {
                    "<tr><th>类型</th><th>名称</th><th>状态</th></tr>"
                });
                for (_wxid, name, kind, blocked) in
                    candidates.iter().skip(page * PAGE_SIZE).take(PAGE_SIZE)
                {
                    let kind_label = bl_kind_label(*kind, en);
                    let state_label = if *blocked {
                        if en { "Blocked" } else { "已拉黑" }
                    } else if en {
                        "Active"
                    } else {
                        "未拉黑"
                    };
                    trs.push_str(&format!(
                        "<tr><th>{}</th><td>{}</td><td>{}</td></tr>",
                        kind_label,
                        escape_html(name),
                        state_label
                    ));
                }
                let page_len = candidates.iter().skip(page * PAGE_SIZE).take(PAGE_SIZE).count();
                let striped = if page_len >= 3 { " striped" } else { "" };
                Some(if en {
                    format!(
                        "<h4><b>Directory Search</b></h4>\n<footer>Keyword: {} · {total} matched · Page {}/{pages}</footer>\n<table bordered{striped} compact>{trs}</table>\n<hr/>\n<footer>Tap an unblocked entry to blacklist, or a blocked entry to view details</footer>",
                        escape_html(&query),
                        page + 1
                    )
                } else {
                    format!(
                        "<h4><b>通讯录搜索</b></h4>\n<footer>关键词：{} · 命中 {total} 项 · 第 {}/{pages} 页</footer>\n<table bordered{striped} compact>{trs}</table>\n<hr/>\n<footer>点击下方未拉黑条目直接加入黑名单，或点击已拉黑条目查看详情</footer>",
                        escape_html(&query),
                        page + 1
                    )
                })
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
            let cat_label = match (cat, en) {
                ("room", true) => "WeChat Groups",
                ("official", true) => "Official Accounts",
                (_, true) => "Friends",
                ("room", false) => "微信群",
                ("official", false) => "公众号",
                (_, false) => "好友",
            };
            let mut rows = Vec::new();
            {
                let mut inter = self.interactions.lock().await;
                for (wxid, name, blocked) in candidates.iter().skip(page * PAGE_SIZE).take(PAGE_SIZE) {
                    let tok = inter.register_blacklist_target(wxid);
                    let lbl: String = name.chars().take(20).collect();
                    if *blocked {
                        rows.push(vec![InlineButton::callback(
                            if en {
                                format!("✓ Blocked · {lbl}")
                            } else {
                                format!("✓ 已拉黑 · {lbl}")
                            },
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
                        if en { "‹ Prev" } else { "‹ 上一页" },
                        format!("bl:ab:{cat}:{}", page - 1),
                    ));
                }
                nav.push(InlineButton::callback(
                    format!("{}/{pages}", page + 1),
                    "bl:noop",
                ));
                if page + 1 < pages {
                    nav.push(InlineButton::callback(
                        if en { "Next ›" } else { "下一页 ›" },
                        format!("bl:ab:{cat}:{}", page + 1),
                    ));
                }
                rows.push(nav);
            }
            rows.push(vec![
                InlineButton::callback(if en { "Search Again" } else { "重新搜索" }, "bl:add"),
                InlineButton::callback(
                    if en { "‹ Back to List" } else { "‹ 返回列表" },
                    "bl:list",
                ),
            ]);
            let html = if total == 0 {
                if en {
                    format!(
                        "<b>Browse {cat_label}</b>\n\n<i>No {cat_label} available to add (try /sync first).</i>"
                    )
                } else {
                    format!(
                        "<b>浏览{cat_label}</b>\n\n<i>暂无可添加的{cat_label}（可先发送 /sync 同步通讯录）。</i>"
                    )
                }
            } else if en {
                format!(
                    "<b>Browse {cat_label} · {total} total</b>\n\nTap an entry to add to blacklist (Page {}/{}):",
                    page + 1,
                    pages
                )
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
                let mut trs = String::from(if en {
                    "<tr><th>Name</th><th>Status</th></tr>"
                } else {
                    "<tr><th>名称</th><th>状态</th></tr>"
                });
                let page_slice: Vec<_> = candidates
                    .iter()
                    .skip(page * PAGE_SIZE)
                    .take(PAGE_SIZE)
                    .collect();
                for (_wxid, name, blocked) in &page_slice {
                    trs.push_str(&format!(
                        "<tr><td>{}</td><td>{}</td></tr>",
                        escape_html(name),
                        if *blocked {
                            if en { "Blocked" } else { "已拉黑" }
                        } else if en {
                            "Active"
                        } else {
                            "未拉黑"
                        }
                    ));
                }
                let striped = if page_slice.len() >= 3 { " striped" } else { "" };
                Some(if en {
                    format!(
                        "<h4><b>Browse {cat_label}</b></h4>\n<footer>{total} total · Page {}/{pages}</footer>\n<table bordered{striped} compact>{trs}</table>\n<hr/>\n<footer>Tap an entry below to blacklist or view details</footer>",
                        page + 1
                    )
                } else {
                    format!(
                        "<h4><b>浏览{cat_label}</b></h4>\n<footer>共 {total} 个 · 第 {}/{pages} 页</footer>\n<table bordered{striped} compact>{trs}</table>\n<hr/>\n<footer>点击下方条目直接加入黑名单或查看详情</footer>",
                        page + 1
                    )
                })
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
                    .answer_callback_query(&cb.id, Some(expired_msg), true)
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
                .unwrap_or_else(|| if en { "None".to_string() } else { "无".to_string() });
            let html = if en {
                format!(
                    "<b>Edit Block Note</b> · {}\nCurrent note: {}\n\nSend the new note (send <code>-</code> to clear):",
                    escape_html(display_name),
                    cur_note
                )
            } else {
                format!(
                    "<b>编辑屏蔽备注</b> · {}\n当前备注：{}\n\n请直接发送新的屏蔽备注（发送 <code>-</code> 可清空备注）：",
                    escape_html(display_name),
                    cur_note
                )
            };
            let kb = InlineKeyboardMarkup::single_row(vec![
                InlineButton::callback(
                    if en { "❌ Cancel" } else { "❌ 取消" },
                    format!("bl:v:{tok}"),
                )
                .with_style("danger"),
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
                    .answer_callback_query(&cb.id, Some(expired_msg), true)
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
            let html = if en {
                format!(
                    "<b>Edit Display Name</b> · <code>{}</code>\nCurrent name: {}\n\nSend the new display name:",
                    escape_html(&wxid),
                    escape_html(cur_name)
                )
            } else {
                format!(
                    "<b>编辑显示名称</b> · <code>{}</code>\n当前名称：{}\n\n请直接发送新的显示名称：",
                    escape_html(&wxid),
                    escape_html(cur_name)
                )
            };
            let kb = InlineKeyboardMarkup::single_row(vec![
                InlineButton::callback(
                    if en { "❌ Cancel" } else { "❌ 取消" },
                    format!("bl:v:{tok}"),
                )
                .with_style("danger"),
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
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Invalid pagination parameter"
                        } else {
                            "分页参数无效"
                        }),
                        false,
                    )
                    .await;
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
            let html = if en {
                "<b>Search Blacklist</b>\n\nSend a keyword (matches name, WeChat ID, or note; send <code>-</code> to clear):"
            } else {
                "<b>搜索黑名单</b>\n\n请直接发送关键词（支持按名称、微信 ID 或备注搜索；发送 <code>-</code> 清空）："
            };
            let kb = InlineKeyboardMarkup::single_row(vec![
                InlineButton::callback(if en { "❌ Cancel" } else { "❌ 取消" }, "bl:list")
                    .with_style("danger"),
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
                    .answer_callback_query(&cb.id, Some(expired_msg), true)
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
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Added to blacklist"
                        } else {
                            "已加入黑名单"
                        }),
                        false,
                    )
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
                    .answer_callback_query(&cb.id, Some(expired_msg), true)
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
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Removed from blacklist and resumed receiving messages"
                    } else {
                        "已移出黑名单并恢复接收消息"
                    }),
                    false,
                )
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
                    .answer_callback_query(&cb.id, Some(expired_msg), true)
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
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Removed from blacklist and resumed receiving messages"
                    } else {
                        "已移出黑名单并恢复接收消息"
                    }),
                    false,
                )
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
                    .answer_callback_query(&cb.id, Some(expired_msg), true)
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
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Added to blacklist"
                    } else {
                        "已加入黑名单"
                    }),
                    false,
                )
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


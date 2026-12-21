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
        let forum_count = forum_ids.len();
        let migrated_count = topic_count;

        let en = rt.language.starts_with("en");
        let sep = if en { ": " } else { "：" };
        let mode_label = match (effective_mode, en) {
            ("official_only", true) => {
                "Official Accounts Topics Only (friends & groups stay standalone)"
            }
            ("categorized", true) => "3 Categorized Forums (Friends / Groups / Official)",
            ("unified", true) => "Single Unified Forum (all chats in 1 forum)",
            (_, true) => "Off (Standalone Groups · Default)",
            ("official_only", false) => "仅公众号/服务号话题（好友与群聊保持独立群）",
            ("categorized", false) => "分类 3 大群（好友 / 群聊 / 公众号）",
            ("unified", false) => "单一总群（全部收入 1 个群）",
            (_, false) => "关闭（独立群模式 · 默认）",
        };
        let (mig_running, mig_progress) = {
            let inter = self.interactions.lock().await;
            (
                inter.forum_migration_cancel.is_some(),
                inter.forum_migration_progress.clone(),
            )
        };
        let mut rows = if en {
            vec![
                RichTableRow::plain("Current mode", mode_label),
                RichTableRow::plain(
                    "Forum supergroups",
                    format!("{forum_count} · {topic_count} topic(s) created"),
                ),
                RichTableRow::plain(
                    "Standalone groups",
                    format!("{legacy_count} ({migrated_count} migrated)"),
                ),
            ]
        } else {
            vec![
                RichTableRow::plain("当前模式", mode_label),
                RichTableRow::plain(
                    "话题总群",
                    format!("{forum_count} 个 · 已建 {topic_count} 个话题"),
                ),
                RichTableRow::plain(
                    "独立群组",
                    format!("{legacy_count} 个（已迁移 {migrated_count} 个）"),
                ),
            ]
        };
        if mig_running {
            rows.push(RichTableRow::plain(
                if en { "Migration" } else { "迁移任务" },
                mig_progress.as_deref().unwrap_or(if en {
                    "Running background batch migration…"
                } else {
                    "正在执行后台批量迁移…"
                }),
            ));
        }
        let footer = if env_locked {
            if en {
                "Locked by FORUM_TOPICS_MODE env var. To avoid Telegram rate limits, \"Archive Old Groups Only\" is recommended for batch runs; history sync copies only the latest 50 messages with timestamps."
            } else {
                "当前由环境变量 FORUM_TOPICS_MODE 锁定；为防 TG 群频控，批量推荐「仅归档旧群」，同步默认仅搬运最近 50 条并附带原发送时间。"
            }
        } else if en {
            "To avoid Telegram rate limits (~20 msgs/min), zero-copy \"Archive Old Groups Only\" with direct jump links is recommended; history sync copies only the latest 50 messages with timestamps."
        } else {
            "为防 TG 群频控（~20条/分），批量推荐零复制「仅归档旧群」并保留直达链接；同步默认仅搬运最近 50 条并附带原发送时间。"
        };
        let title_txt = if en {
            "Forum Topics Mode"
        } else {
            "话题聚合模式（Forum Topics）"
        };
        let status_badge = if mig_running {
            if en { "Migrating" } else { "迁移中" }
        } else if effective_mode == "off" {
            if en { "Off" } else { "未开启" }
        } else if en {
            "Active"
        } else {
            "运行中"
        };
        let rich_html = build_rich_table_card_html(
            &rows,
            Some(title_txt),
            Some(status_badge),
            Some(footer),
            None,
        );
        let mut html_lines = vec![format!("<b>{title_txt}</b>")];
        for r in &rows {
            let v = if r.raw_value_html {
                r.value.clone()
            } else {
                escape_html(&r.value)
            };
            html_lines.push(format!("{}{sep}{v}", escape_html(&r.label)));
        }
        html_lines.push(escape_html(footer));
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
                InlineButton::callback(
                    mark("off", if en { "Standalone" } else { "独立群" }),
                    "fm:mode:off",
                ),
                InlineButton::callback(
                    mark(
                        "official_only",
                        if en {
                            "Official Topics"
                        } else {
                            "仅公众号话题"
                        },
                    ),
                    "fm:mode:official_only",
                ),
            ]);
            kb_rows.push(vec![
                InlineButton::callback(
                    mark("categorized", if en { "3 Forums" } else { "分类 3 群" }),
                    "fm:mode:categorized",
                ),
                InlineButton::callback(
                    mark("unified", if en { "1 Forum" } else { "单一总群" }),
                    "fm:mode:unified",
                ),
            ]);
        }
        if mig_running {
            kb_rows.push(vec![
                InlineButton::callback(
                    if en { "Refresh Progress" } else { "刷新进度" },
                    "fm:refresh",
                ),
                InlineButton::callback(
                    if en { "Pause Migration" } else { "暂停迁移" },
                    "fm:cancel",
                )
                .with_style("danger"),
            ]);
        } else {
            if effective_mode != "off" && legacy_count > 0 {
                kb_rows.push(vec![
                    InlineButton::callback(
                        if en {
                            "Archive Old Groups Only (Recommended)"
                        } else {
                            "仅归档旧群（零风控推荐）"
                        },
                        "fm:archive_only",
                    )
                    .with_style("primary"),
                ]);
                kb_rows.push(vec![
                    InlineButton::callback(
                        if en {
                            "Sync Last 50 → Topics"
                        } else {
                            "同步最近50条 → 话题"
                        },
                        "fm:migrate",
                    ),
                    InlineButton::callback(
                        if en {
                            "Sync 50 & Archive"
                        } else {
                            "同步50条并归档"
                        },
                        "fm:migrate_archive",
                    ),
                ]);
            }
            if topic_count > 0 {
                let mut t2g = InlineButton::callback(
                    if en {
                        "Sync Last 50 → Standalone"
                    } else {
                        "同步最近50条 → 独立群"
                    },
                    "fm:migrate_t2g",
                );
                if effective_mode == "off" {
                    t2g = t2g.with_style("primary");
                }
                kb_rows.push(vec![t2g]);
            }
            let mut done_btn = InlineButton::callback(if en { "Done" } else { "完成" }, "fm:close");
            if effective_mode == "off" && topic_count == 0 {
                done_btn = done_btn.with_style("primary");
            }
            kb_rows.push(vec![
                InlineButton::callback(if en { "Refresh" } else { "刷新状态" }, "fm:refresh"),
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
        let en = self.is_en().await;
        let sep = if en { ": " } else { "：" };
        let watermark_text = match (watermark_val, en) {
            (Some(id), true) => format!("Synced up to msg #{id}"),
            (None, true) if has_legacy => "Old group history not copied (zero-duplicate)".to_string(),
            (None, true) => "New chat".to_string(),
            (Some(id), false) => format!("已同步至消息 #{id}"),
            (None, false) if has_legacy => "未复制旧群历史（免存两份）".to_string(),
            (None, false) => "新会话".to_string(),
        };
        let rows = vec![
            RichTableRow::plain(if en { "Chat" } else { "当前会话" }, &display_name),
            RichTableRow::plain(
                if en { "Layout" } else { "当前形态" },
                if prefer_standalone {
                    if en {
                        "Topic mode (marked prefer standalone)"
                    } else {
                        "话题模式（已标记偏好独立群）"
                    }
                } else if en {
                    "Topic mode"
                } else {
                    "话题模式"
                },
            ),
            RichTableRow::plain(
                if en { "Original group" } else { "原独立群" },
                if has_legacy {
                    if legacy_link.is_some() {
                        if en {
                            "Exists (reusable with direct link)"
                        } else {
                            "已存在（可复用且支持直达）"
                        }
                    } else if en {
                        "Exists as basic group (in Archived Chats, reusable)"
                    } else {
                        "已存在普通群（位于已归档列表，可复用）"
                    }
                } else if en {
                    "Not created (will create automatically on popout)"
                } else {
                    "未创建（提取时自动新建）"
                },
            ),
            RichTableRow::plain(if en { "Sync cursor" } else { "同步水位" }, watermark_text),
        ];
        let footer = if has_legacy {
            if en {
                "Popping out to a standalone group automatically unarchives the original group. Sync copies only recent messages with timestamps (rate-limit safe, no duplicates), or switch back with zero copy."
            } else {
                "提取为独立群会自动取消归档原群，同步默认仅搬运最近新增消息并附带原发送时间（防频控、零重复）；也可零复制直接切回。"
            }
        } else if en {
            "Popping out creates a dedicated private group and syncs this topic's history with timestamps, coexisting with global topic mode."
        } else {
            "提取为独立群会新建专属私人群组并同步本话题历史消息（附带原发送时间），与全局话题模式共存。"
        };
        let footer_owned = match note_banner.filter(|s| !s.trim().is_empty()) {
            Some(note) => format!("{note}\n{footer}"),
            None => footer.to_string(),
        };
        let card_title = if en {
            "Topic ↔ Standalone Switch"
        } else {
            "话题 ↔ 独立群切换"
        };
        let rich_html = build_rich_table_card_html(
            &rows,
            Some(card_title),
            Some(&display_name),
            Some(&footer_owned),
            None,
        );
        let mut html_lines = vec![format!("<b>{card_title}</b>")];
        if let Some(note) = note_banner.filter(|s| !s.trim().is_empty()) {
            html_lines.push(format!("<blockquote>{}</blockquote>", escape_html(note)));
        }
        for r in &rows {
            html_lines.push(format!(
                "{}{sep}{}",
                escape_html(&r.label),
                escape_html(&r.value)
            ));
        }
        html_lines.push(escape_html(footer));
        let mut kb_rows = vec![vec![
            InlineButton::callback(
                if en {
                    "Pop Out to Standalone (Sync Last 50)"
                } else {
                    "提取为独立群（同步最近50条·带时间）"
                },
                "fm:pop:sync",
            )
            .with_style("primary"),
        ]];
        kb_rows.push(vec![InlineButton::callback(
            if has_legacy {
                if en {
                    "Switch Back Only (Zero Copy)"
                } else {
                    "仅切回原群（零复制）"
                }
            } else if en {
                "Pop Out Only (Zero Copy)"
            } else {
                "仅提取为独立群（零复制）"
            },
            "fm:pop:link",
        )]);
        let open_legacy_lbl = if en {
            "Open Archived Group History"
        } else {
            "打开原归档群历史"
        };
        if has_legacy {
            let mut legacy_row = vec![InlineButton::callback(
                if en {
                    "Pull Last 50 from Old Group"
                } else {
                    "拉取原群最近50条"
                },
                "fm:pull:g2t",
            )];
            if let Some(url) = legacy_link {
                legacy_row.push(InlineButton::url(open_legacy_lbl, url));
            }
            kb_rows.push(legacy_row);
        } else if let Some(url) = legacy_link {
            kb_rows.push(vec![InlineButton::url(open_legacy_lbl, url)]);
        }
        kb_rows.push(vec![InlineButton::callback(
            if en { "Close" } else { "关闭" },
            "fm:close",
        )]);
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
        let en = self.is_en().await;
        let sep = if en { ": " } else { "：" };
        let topic_status = match (existing_topic, en) {
            (Some((_, tid)), true) => format!("Exists (#{tid})"),
            (None, true) => "Not created yet".to_string(),
            (Some((_, tid)), false) => format!("已存在（#{tid}）"),
            (None, false) => "尚未创建".to_string(),
        };
        let mode_text = match (mode.as_str(), en) {
            ("off", true) => "Off (enable in DM via /forum first)",
            ("official_only", true) => "Official Accounts Topics Only",
            ("categorized", true) => "3 Categorized Forums",
            (_, true) => "Single Unified Forum",
            ("off", false) => "未开启（请先私聊 /forum 开启）",
            ("official_only", false) => "仅公众号/服务号话题",
            ("categorized", false) => "分类 3 大群",
            (_, false) => "单一总群",
        };
        let rows = vec![
            RichTableRow::plain(if en { "Chat" } else { "当前会话" }, &display_name),
            RichTableRow::plain(
                if en { "Layout" } else { "当前形态" },
                if prefer_standalone {
                    if en {
                        "Standalone exception (coexists with topic mode)"
                    } else {
                        "共存独立群（话题模式例外）"
                    }
                } else if en {
                    "Standalone group"
                } else {
                    "独立群模式"
                },
            ),
            RichTableRow::plain(if en { "Global topic mode" } else { "全局话题模式" }, mode_text),
            RichTableRow::plain(if en { "Target topic" } else { "对应话题" }, &topic_status),
        ];
        let footer = if mode == "off" {
            if en {
                "Enable Forum Topics mode in a private chat with the bot via /forum first to fold this group into a topic."
            } else {
                "先在 Bot 私聊发送 /forum 开启话题聚合模式后，即可将本群收进话题。"
            }
        } else if !can_fold {
            if en {
                "Current mode is \"Official Accounts Topics Only\", so friends and groups stay standalone. Switch to 3 Forums or Single Forum via /forum in DM to fold this chat."
            } else {
                "当前为「仅公众号/服务号话题」模式，普通好友与群聊保持独立群；如需收进话题请先在私聊 /forum 切换为分类 3 群或单一总群。"
            }
        } else if en {
            "\"Zero-copy & Archive\" is recommended (rate-limit safe, keeps a direct jump link to this group); or choose \"Sync Last 50\" to bring recent context with timestamps."
        } else {
            "推荐「零复制仅归档」（防频控、原群保留直达链接）；如需带上下文，可选「同步最近 50 条并附带原发送时间」。"
        };
        let card_title = if en {
            "Standalone ↔ Topic Switch"
        } else {
            "独立群 ↔ 话题切换"
        };
        let rich_html = build_rich_table_card_html(
            &rows,
            Some(card_title),
            Some(&display_name),
            Some(footer),
            None,
        );
        let mut html_lines = vec![format!("<b>{card_title}</b>")];
        for r in &rows {
            html_lines.push(format!(
                "{}{sep}{}",
                escape_html(&r.label),
                escape_html(&r.value)
            ));
        }
        html_lines.push(escape_html(footer));
        let mut kb_rows = Vec::new();
        if can_fold {
            kb_rows.push(vec![
                InlineButton::callback(
                    if en {
                        "Fold & Archive Only (Zero Copy · Recommended)"
                    } else {
                        "仅切入话题并归档（零复制推荐）"
                    },
                    "fm:fold:link",
                )
                .with_style("primary"),
            ]);
            kb_rows.push(vec![InlineButton::callback(
                if en {
                    "Fold & Sync Last 50 (with Timestamps)"
                } else {
                    "收入话题并同步最近50条（带时间）"
                },
                "fm:fold:sync",
            )]);
        }
        if let Some(url) = existing_topic_url {
            kb_rows.push(vec![InlineButton::url(
                if en { "Open Topic" } else { "打开对应话题" },
                url,
            )]);
        }
        kb_rows.push(vec![InlineButton::callback(
            if en { "Close" } else { "关闭" },
            "fm:close",
        )]);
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
        let en = self.is_en().await;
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
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Please enable Forum Topics mode first"
                        } else {
                            "请先开启话题聚合模式"
                        }),
                        true,
                    )
                    .await;
                return;
            }
            let tg_login_msg = if en {
                "Please log in to your Telegram user account first"
            } else {
                "请先登录 Telegram 个人账号"
            };
            let Some(user) = self.user_mtproto.as_ref() else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(tg_login_msg), true)
                    .await;
                return;
            };
            if !user.is_authorized().await {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(tg_login_msg), true)
                    .await;
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Archiving standalone groups…"
                    } else {
                        "正在批量归档独立群…"
                    }),
                    false,
                )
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
            let html = if en {
                format!(
                    "<b>📦 Standalone Groups Archived</b>\n\n• Archived: <b>{archived}</b> (all chat history preserved, zero copy){}",
                    if failed > 0 {
                        format!("\n• Unfinished / skipped: <b>{failed}</b>")
                    } else {
                        String::new()
                    }
                )
            } else {
                format!(
                    "<b>📦 独立旧群归档完成</b>\n\n• 已归档：<b>{archived}</b> 个（保留全部聊天记录，未触发复制）{}",
                    if failed > 0 {
                        format!("\n• 未完成 / 跳过：<b>{failed}</b> 个")
                    } else {
                        String::new()
                    }
                )
            };
            let kb = InlineKeyboardMarkup::single_row(vec![
                InlineButton::callback(
                    if en {
                        "‹ Back to Forum Settings"
                    } else {
                        "‹ 返回话题管理"
                    },
                    "fm:refresh",
                ),
                InlineButton::callback(if en { "Close" } else { "关闭" }, "fm:close"),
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
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Only the bot owner can run batch migration"
                        } else {
                            "仅机器人主人可执行批量迁移"
                        }),
                        true,
                    )
                    .await;
                return;
            }
            let Some(account) = self.active_wxid().await else {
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
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Please enable Forum Topics mode first"
                        } else {
                            "请先开启话题聚合模式"
                        }),
                        true,
                    )
                    .await;
                return;
            }
            let cancel_flag = {
                let mut inter = self.interactions.lock().await;
                if inter.forum_migration_cancel.is_some() {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "A batch migration is already running"
                            } else {
                                "已有批量迁移任务正在运行"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                inter.forum_migration_cancel = Some(std::sync::Arc::clone(&flag));
                inter.forum_migration_progress = Some(
                    if en {
                        "Preparing migration queue…"
                    } else {
                        "正在准备迁移队列…"
                    }
                    .into(),
                );
                flag
            };
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Background batch migration started…"
                    } else {
                        "已启动后台批量迁移…"
                    }),
                    false,
                )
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
                let en = b_bg.is_en().await;
                let total = queue.len();
                let mut done = 0usize;
                let mut copied = 0usize;
                let mut failed = 0usize;
                let mut aborted = false;
                let cancel_kb = InlineKeyboardMarkup::single_row(vec![
                    InlineButton::callback(
                        if en { "⏹ Stop Migration" } else { "⏹ 停止迁移" },
                        "fm:cancel",
                    )
                    .with_style("danger"),
                ]);
                let _ = b_bg
                    .tg
                    .deliver_rich_card_ref(
                        chat_id,
                        &if en {
                            format!("<b>⏳ Running batch migration…</b>\n\nProgress: 0 / {total}")
                        } else {
                            format!("<b>⏳ 正在批量迁移…</b>\n\n进度：0 / {total}")
                        },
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
                        let progress_line = if en {
                            format!(
                                "Progress: {} / {total} (OK {done} · Failed {failed})",
                                idx + 1
                            )
                        } else {
                            format!(
                                "进度：{} / {total}（成功 {done} · 失败 {failed}）",
                                idx + 1
                            )
                        };
                        b_bg.interactions.lock().await.forum_migration_progress =
                            Some(progress_line.clone());
                        let _ = b_bg
                            .tg
                            .deliver_rich_card_ref(
                                chat_id,
                                &if en {
                                    format!("<b>⏳ Running batch migration…</b>\n\n{progress_line}")
                                } else {
                                    format!("<b>⏳ 正在批量迁移…</b>\n\n{progress_line}")
                                },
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
                let summary = if en {
                    format!(
                        "<b>{}</b>\n\n• Planned: <b>{total}</b>\n• Switched: <b>{done}</b>{}{}",
                        if aborted {
                            "⏹ Batch migration paused / aborted"
                        } else {
                            "✅ Batch migration complete"
                        },
                        if sync_hist {
                            format!("\n• History synced: <b>{copied}</b>")
                        } else {
                            String::new()
                        },
                        if failed > 0 {
                            format!("\n• Failed: <b>{failed}</b>")
                        } else {
                            String::new()
                        }
                    )
                } else {
                    format!(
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
                    )
                };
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
                                InlineButton::callback(
                                    if en {
                                        "‹ Back to Forum Settings"
                                    } else {
                                        "‹ 返回话题管理"
                                    },
                                    "fm:refresh",
                                ),
                                InlineButton::callback(
                                    if en { "Close" } else { "关闭" },
                                    "fm:close",
                                ),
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
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Pulling last 50 messages from old group…"
                    } else {
                        "正在拉取原群最近 50 条历史…"
                    }),
                    false,
                )
                .await;
            let note = match self.switch_route(m, true, "sync").await {
                Ok(report) => {
                    if en {
                        format!("✅ History sync complete: {report}")
                    } else {
                        format!("✅ 历史同步完成：{report}")
                    }
                }
                Err(err) => {
                    if en {
                        format!("❌ Pull failed: {err}")
                    } else {
                        format!("❌ 拉取失败：{err}")
                    }
                }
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
                                InlineButton::callback(
                                    if en { "Close" } else { "关闭" },
                                    "fm:close",
                                ),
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
            let toast = match (action, en) {
                ("fold:sync", true) => "Syncing history and folding into topic…",
                ("fold:link", true) => "Folding into topic and archiving…",
                (_, true) => "Switching to standalone group…",
                ("fold:sync", false) => "正在同步增量并收入话题…",
                ("fold:link", false) => "正在切入话题并归档…",
                (_, false) => "正在切换为独立群…",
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
                .unwrap_or_else(|| {
                    if en {
                        "Current chat".into()
                    } else {
                        "当前会话".into()
                    }
                });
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
                        if en {
                            format!("<b>Folded into Topic Mode</b> · {}", escape_html(&display_name))
                        } else {
                            format!("<b>已收入话题模式</b> · {}", escape_html(&display_name))
                        }
                    } else if en {
                        format!(
                            "<b>Popped Out to Standalone Group</b> · {}",
                            escape_html(&display_name)
                        )
                    } else {
                        format!("<b>已提取为独立群</b> · {}", escape_html(&display_name))
                    };
                    let html = format!("{header}\n• {report}");
                    let mut kb_rows = Vec::new();
                    if let Some(url) = jump_url {
                        kb_rows.push(vec![InlineButton::url(
                            if is_fold {
                                if en { "Open Topic" } else { "打开对应话题" }
                            } else if en {
                                "Open Standalone Group"
                            } else {
                                "打开独立群"
                            },
                            url,
                        )]);
                    }
                    kb_rows.push(vec![InlineButton::callback(
                        if en { "Close" } else { "关闭提示" },
                        "fm:close",
                    )]);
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
                        if en {
                            format!("❌ Failed to fold into topic: {}", escape_html(&err.to_string()))
                        } else {
                            format!("❌ 收入话题失败：{}", escape_html(&err.to_string()))
                        }
                    } else if en {
                        format!("❌ Action failed: {}", escape_html(&err.to_string()))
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
                                    InlineButton::callback(
                                        if en { "Close" } else { "关闭" },
                                        "fm:close",
                                    ),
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
                            InlineButton::callback(
                                if en { "Confirm Switch Only" } else { "确认仅迁移" },
                                format!("fm:apply:move:{token}"),
                            )
                            .with_style("primary"),
                            InlineButton::callback(
                                if en {
                                    "Confirm & Sync History"
                                } else {
                                    "确认迁移并同步历史"
                                },
                                format!("fm:apply:sync:{token}"),
                            ),
                        ],
                        vec![
                            InlineButton::callback(
                                if en { "‹ Back" } else { "‹ 返回" },
                                "fm:refresh",
                            ),
                            InlineButton::callback(
                                if en { "Cancel" } else { "取消" },
                                "fm:cancel",
                            )
                            .with_style("danger"),
                        ],
                    ],
                });
            } else {
                opts.reply_markup = Some(InlineKeyboardMarkup::single_row(vec![
                    InlineButton::callback(
                        if en {
                            "‹ Back to Forum Settings"
                        } else {
                            "‹ 返回话题管理"
                        },
                        "fm:refresh",
                    ),
                    InlineButton::callback(if en { "Close" } else { "关闭" }, "fm:close"),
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
                        if en {
                            "Requested to stop batch migration…"
                        } else {
                            "已请求停止批量迁移…"
                        }
                    } else if en {
                        "Cancelled"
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
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en { "Refreshed" } else { "已刷新" }),
                    false,
                )
                .await;
            return;
        }
        if let Some(next_mode) = action.strip_prefix("mode:") {
            if !matches!(next_mode, "off" | "official_only" | "categorized" | "unified") {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en { "Invalid mode" } else { "无效模式" }),
                        false,
                    )
                    .await;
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
            let mode_name = match (next_mode, en) {
                ("off", true) => "Standalone Groups",
                ("official_only", true) => "Official Topics Only",
                ("categorized", true) => "3 Forums",
                (_, true) => "Single Forum",
                ("off", false) => "独立群模式",
                ("official_only", false) => "仅公众号话题",
                ("categorized", false) => "分类 3 群",
                (_, false) => "单一总群",
            };
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(&if en {
                        format!("Switched to {mode_name}")
                    } else {
                        format!("已切换为 {mode_name}")
                    }),
                    false,
                )
                .await;
        }
    }

}


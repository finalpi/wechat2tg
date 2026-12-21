use super::*;

impl Bridge {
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
                        "Please log in to user bot first"
                    } else {
                        "请先登录 user bot"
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
                let html = if en {
                    format!(
                        "❌ Failed to load protected group list; scan aborted: {}",
                        escape_html(&e.to_string())
                    )
                } else {
                    format!(
                        "❌ 读取受保护群列表失败，已中止扫描：{}",
                        escape_html(&e.to_string())
                    )
                };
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
                let html = if en {
                    format!(
                        "❌ Failed to load bound group list; scan aborted: {}",
                        escape_html(&e.to_string())
                    )
                } else {
                    format!(
                        "❌ 读取已绑定群列表失败，已中止扫描：{}",
                        escape_html(&e.to_string())
                    )
                };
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
                let html = if en {
                    format!(
                        "❌ Failed to scan orphan groups: {}",
                        escape_html(&e.to_string())
                    )
                } else {
                    format!("❌ 扫描孤儿群失败：{}", escape_html(&e.to_string()))
                };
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
        let reason_not_two = if en {
            "Not a 2-member group with bot"
        } else {
            "非仅你与 Bot 双人群"
        };
        let reason_protected = if en {
            "Bound/protected"
        } else {
            "已绑定/受保护"
        };
        let reason_members_err = if en {
            "Failed to read members"
        } else {
            "读取成员失败"
        };
        for snap in dialogs {
            let id = snap.chat_id;
            if id >= 0 || id <= -1_000_000_000_000 {
                continue;
            }
            if !snap.is_active_basic_group || snap.participants_count != Some(2) {
                *skipped_counts.entry(reason_not_two.into()).or_insert(0) += 1;
                continue;
            }
            if protected.contains(&id) {
                *skipped_counts.entry(reason_protected.into()).or_insert(0) += 1;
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
                    *skipped_counts.entry(reason_members_err.into()).or_insert(0) += 1;
                    continue;
                }
            };
            if ids.len() != 2 || !ids.contains(&self.bot_id) || !ids.contains(&owner_id) {
                *skipped_counts.entry(reason_not_two.into()).or_insert(0) += 1;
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
                if en { "Rescan" } else { "重新扫描" },
                "orp:rescan",
            )]);
            let empty_msg = match (flood_wait_secs, en) {
                (Some(wait), true) => format!(
                    "✅ No unbound 2-member orphan groups found.\n\n⚠️ Hit Telegram rate limit (FloodWait {wait}s) during scan; some groups could not be verified. Please try again later."
                ),
                (None, true) => "✅ No unbound 2-member orphan groups found.".to_string(),
                (Some(wait), false) => format!(
                    "✅ 未发现未绑定的双人孤儿群。\n\n⚠️ 扫描过程中触发 Telegram 频率限制（FloodWait {wait}s），部分群组未能完成校验，请稍后重试。"
                ),
                (None, false) => "✅ 未发现未绑定的双人孤儿群。".to_string(),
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
        let mut lines = if en {
            vec![
                format!("<b>🧹 Found {} unbound 2-member orphan group(s)</b>", orphans.len()),
                String::new(),
                "Safety filter: not in bindings, not a managed forum, basic group, and live-verified to have <b>strictly 2 members (only you and this bot)</b>.".to_string(),
                format!(
                    "Summary: Main list (unarchived) <b>{}</b> · Archived <b>{}</b> · Deletable (you are creator) <b>{}</b>",
                    unarchived_count,
                    orphans.len() - unarchived_count,
                    deletable_count
                ),
            ]
        } else {
            vec![
                format!("<b>🧹 扫描到 {} 个未绑定双人孤儿群</b>", orphans.len()),
                String::new(),
                "安全筛选条件：未在绑定表、非管理话题群、普通群、且实时校验群成员<b>严格为 2 人（仅你和当前 Bot）</b>。".to_string(),
                format!(
                    "状态统计：主列表未归档 <b>{}</b> 个 · 已归档 <b>{}</b> 个 · 可安全清理（你是群主）<b>{}</b> 个",
                    unarchived_count,
                    orphans.len() - unarchived_count,
                    deletable_count
                ),
            ]
        };
        if let Some(wait) = flood_wait_secs {
            lines.push(if en {
                format!(
                    "⚠️ Hit Telegram rate limit (FloodWait {wait}s); showing only verified results so far."
                )
            } else {
                format!(
                    "⚠️ 扫描触发 Telegram 频率限制（FloodWait {wait}s），仅展示已校验的部分结果。"
                )
            });
        }
        if truncated {
            lines.push(
                if en {
                    "⚠️ Many candidate groups found; showing the first 100 live-verified results."
                } else {
                    "⚠️ 候选群数量较多，本次仅展示前 100 个已实时校验的结果。"
                }
                .to_string(),
            );
        }
        lines.push(String::new());
        for item in orphans.iter().take(20) {
            let mut flags = Vec::new();
            if item.archived {
                flags.push(if en { "Archived" } else { "已归档" });
            }
            if !item.is_owner_creator {
                flags.push(if en {
                    "Not creator - cannot delete"
                } else {
                    "非群主-不可删除"
                });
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
                .unwrap_or_else(|| {
                    if en {
                        " · Unknown date".into()
                    } else {
                        " · 未知时间".into()
                    }
                });
            lines.push(format!(
                "• <b>{}</b> (<code>{}</code>){date_suffix}{tag}",
                escape_html(&item.title),
                item.chat_id
            ));
        }
        if orphans.len() > 20 {
            lines.push(if en {
                format!("…and <b>{}</b> more group(s)", orphans.len() - 20)
            } else {
                format!("…及其他 <b>{}</b> 个群", orphans.len() - 20)
            });
        }
        lines.push(String::new());
        let warn_tip = if en {
            "⚠️ Tip: \"Clean & Delete\" asks for confirmation before permanently deleting groups and chat history. If you only want to hide them, choose \"Archive Only\"."
        } else {
            "⚠️ 提示：选择「清理并删除」会进入二次确认，确认后将永久解散群组并删除聊天记录；如只想收起，可先点「仅归档」。"
        };
        lines.push(warn_tip.to_string());

        let mut kb_rows = Vec::new();
        if unarchived_count > 0 {
            kb_rows.push(vec![
                InlineButton::callback(
                    if en {
                        format!("📦 Archive {unarchived_count} unarchived group(s) (keep history)")
                    } else {
                        format!("📦 仅归档未归档的 {unarchived_count} 个群（不删记录）")
                    },
                    format!("orp:arc:{token}"),
                )
                .with_style("primary"),
            ]);
        }
        if deletable_count > 0 {
            kb_rows.push(vec![
                InlineButton::callback(
                    if en {
                        format!("🗑 Clean & delete these {deletable_count} orphan group(s)…")
                    } else {
                        format!("🗑 清理并删除这 {deletable_count} 个孤儿群…")
                    },
                    format!("orp:ask:{token}"),
                )
                .with_style("danger"),
            ]);
        }
        kb_rows.push(vec![
            InlineButton::callback(
                if en { "🔄 Rescan" } else { "🔄 重新扫描" },
                "orp:rescan",
            ),
            InlineButton::callback(
                if en { "Cancel" } else { "取消" },
                format!("orp:cancel:{token}"),
            ),
        ]);
        let mut rich_blocks = if en {
            vec![
                format!("<h4><b>🧹 Found {} orphan group(s)</b></h4>", orphans.len()),
                format!(
                    "<footer>Unarchived {} · Archived {} · Deletable (you are creator) {}</footer>",
                    unarchived_count,
                    orphans.len() - unarchived_count,
                    deletable_count
                ),
            ]
        } else {
            vec![
                format!("<h4><b>🧹 发现 {} 个孤儿群</b></h4>", orphans.len()),
                format!(
                    "<footer>主列表未归档 {} 个 · 已归档 {} 个 · 可安全清理（你是群主）{} 个</footer>",
                    unarchived_count,
                    orphans.len() - unarchived_count,
                    deletable_count
                ),
            ]
        };
        if let Some(wait) = flood_wait_secs {
            rich_blocks.push(if en {
                format!(
                    "<p>⚠️ Hit Telegram rate limit (FloodWait {wait}s); showing only verified results so far.</p>"
                )
            } else {
                format!(
                    "<p>⚠️ 扫描触发 Telegram 频率限制（FloodWait {wait}s），仅展示已校验的部分结果。</p>"
                )
            });
        }
        if truncated {
            rich_blocks.push(
                if en {
                    "<p>⚠️ Many candidate groups found; showing the first 100 live-verified results.</p>"
                } else {
                    "<p>⚠️ 候选群数量较多，本次仅展示前 100 个已实时校验的结果。</p>"
                }
                .to_string(),
            );
        }
        let mut table_trs = String::from(if en {
            "<tr><th>Group Name</th><th>Chat ID</th><th>Status / Date</th></tr>"
        } else {
            "<tr><th>群名称</th><th>Chat ID</th><th>状态 / 时间</th></tr>"
        });
        for item in orphans.iter().take(20) {
            let mut meta_parts = Vec::new();
            if let Some(dt) = item
                .date_ts
                .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
            {
                meta_parts.push(dt.format("%Y-%m-%d").to_string());
            } else {
                meta_parts.push(if en { "Unknown date" } else { "未知时间" }.into());
            }
            if item.archived {
                meta_parts.push(if en { "Archived" } else { "已归档" }.into());
            }
            if !item.is_owner_creator {
                meta_parts.push(if en { "Not creator" } else { "非群主" }.into());
            }
            table_trs.push_str(&format!(
                "<tr><td><b>{}</b></td><td><code>{}</code></td><td>{}</td></tr>",
                escape_html(&item.title),
                item.chat_id,
                escape_html(&meta_parts.join(" · "))
            ));
        }
        rich_blocks.push(format!("<table bordered striped compact>{table_trs}</table>"));
        if orphans.len() > 20 {
            rich_blocks.push(if en {
                format!(
                    "<footer>…and {} more orphan group(s) not shown</footer>",
                    orphans.len() - 20
                )
            } else {
                format!(
                    "<footer>…及其他 {} 个孤儿群未展开</footer>",
                    orphans.len() - 20
                )
            });
        }
        rich_blocks.push("<hr/>".to_string());
        rich_blocks.push(format!("<footer>{warn_tip}</footer>"));
        let rich_html = rich_blocks.join("\n");
        let html = lines.join("\n");
        let _ = self
            .tg
            .deliver_rich_card_ref(
                chat_id,
                &html,
                Some(&rich_html),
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
        let en = self.is_en().await;
        if cb.from.id != self.owner_id() {
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Only the bot owner can perform this action."
                    } else {
                        "仅机器人主人可操作。"
                    }),
                    true,
                )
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
                    if en {
                        "Orphan group action cancelled. No groups or chat history were deleted."
                    } else {
                        "已取消孤儿群操作，未删除任何群组或聊天记录。"
                    },
                    None,
                    None,
                    Some(&card_ref),
                    &SendOptions::default(),
                    compat,
                )
                .await;
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en { "Cancelled" } else { "已取消" }),
                    false,
                )
                .await;
            return;
        }

        if action == "rescan" {
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en { "Rescanning…" } else { "正在重新扫描…" }),
                    false,
                )
                .await;
            self.show_orphans_card(m.chat.id, Some(&card_ref)).await;
            return;
        }

        let Some(user) = self.user_mtproto.as_ref() else {
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Please log in to your Telegram user account first."
                    } else {
                        "请先登录 Telegram 个人账号。"
                    }),
                    true,
                )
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
                    Some(if en {
                        "This session has expired or already completed. Please run /orphans again."
                    } else {
                        "操作已过期或已执行，请重新发送 /orphans 扫描。"
                    }),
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
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "No orphan groups need archiving."
                        } else {
                            "没有需要归档的孤儿群。"
                        }),
                        false,
                    )
                    .await;
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(&if en {
                        format!("Archiving {} orphan group(s)…", targets.len())
                    } else {
                        format!("正在归档 {} 个孤儿群…", targets.len())
                    }),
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
                    let html = if en {
                        format!(
                            "❌ Failed to load protected group list; archiving aborted: {}",
                            escape_html(&e.to_string())
                        )
                    } else {
                        format!(
                            "❌ 读取受保护群列表失败，已中止归档：{}",
                            escape_html(&e.to_string())
                        )
                    };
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
            let reason_rebound = if en {
                "Re-bound/protected"
            } else {
                "已重新绑定/受保护"
            };
            let reason_changed = if en {
                "Members changed"
            } else {
                "群成员已变化"
            };
            let reason_read_err = if en {
                "Failed to read members"
            } else {
                "读取成员失败"
            };
            let reason_arc_err = if en {
                "Archive API failed"
            } else {
                "归档接口失败"
            };
            for cid in targets {
                let still_unbound = !protected.contains(&cid)
                    && matches!(self.store.get_binding_by_tg(cid, None).await, Ok(None));
                if !still_unbound {
                    *skip_reasons.entry(reason_rebound).or_insert(0) += 1;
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
                        *skip_reasons.entry(reason_changed).or_insert(0) += 1;
                    }
                    Err(err) => {
                        if let Some(wait) = parse_flood_wait_secs(&err.to_string()) {
                            flood_wait_secs = Some(wait);
                            break;
                        }
                        *skip_reasons.entry(reason_read_err).or_insert(0) += 1;
                    }
                }
            }
            let mut archived = 0usize;
            if flood_wait_secs.is_none() {
                for chunk in verified.chunks(20) {
                    match user.archive_chats(chunk, true).await {
                        Ok(()) => archived += chunk.len(),
                        Err(err) => {
                            *skip_reasons.entry(reason_arc_err).or_insert(0) += chunk.len();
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
            let mut lines = if en {
                vec![
                    "<b>📦 Orphan groups archived</b>".to_string(),
                    format!("• Archived: <b>{archived}</b> (all chat history preserved)"),
                ]
            } else {
                vec![
                    "<b>📦 孤儿群归档完成</b>".to_string(),
                    format!("• 已归档：<b>{archived}</b> 个（保留全部聊天记录）"),
                ]
            };
            if skipped > 0 {
                let detail = skip_reasons
                    .iter()
                    .map(|(k, v)| format!("{k}×{v}"))
                    .collect::<Vec<_>>()
                    .join(if en { ", " } else { "、" });
                lines.push(if en {
                    format!("• Skipped: <b>{skipped}</b> ({detail})")
                } else {
                    format!("• 已跳过：<b>{skipped}</b> 个（{detail}）")
                });
            }
            if let Some(wait) = flood_wait_secs {
                lines.push(if en {
                    format!(
                        "⚠️ Hit Telegram rate limit (FloodWait {wait}s); stopped early. Please try again later."
                    )
                } else {
                    format!(
                        "⚠️ 触发 Telegram 频率限制（FloodWait {wait}s），已提前停止，请稍后重试。"
                    )
                });
            }
            let kb = InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                if en { "🔄 Rescan" } else { "🔄 重新扫描" },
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
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "No orphan groups found where you are the creator."
                        } else {
                            "没有可由你作为群主删除的孤儿群。"
                        }),
                        true,
                    )
                    .await;
                return;
            }
            let mut lines = if en {
                vec![
                    format!(
                        "<b>⚠️ Danger: About to permanently disband and delete {} orphan group(s)</b>",
                        deletable.len()
                    ),
                    String::new(),
                    "• <b>These Telegram groups and all their Telegram chat history will be permanently deleted and cannot be recovered!</b>".to_string(),
                    "• WeChat chats/contacts and any currently bound groups will NOT be affected.".to_string(),
                    "• Each group will be live-verified again before deletion (still unbound, <b>strictly 2 members: only you and this bot</b>, and you are creator); any mismatch is skipped.".to_string(),
                    String::new(),
                    format!("<b>Groups to delete ({}):</b>", deletable.len()),
                ]
            } else {
                vec![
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
                ]
            };
            for item in deletable.iter().take(20) {
                let tag = if item.archived {
                    if en { " [Archived]" } else { " [已归档]" }
                } else {
                    ""
                };
                let date_suffix = item
                    .date_ts
                    .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
                    .map(|dt| format!(" · {}", dt.format("%Y-%m-%d")))
                    .unwrap_or_else(|| {
                        if en {
                            " · Unknown date".into()
                        } else {
                            " · 未知时间".into()
                        }
                    });
                lines.push(format!(
                    "• <b>{}</b> (<code>{}</code>){date_suffix}{tag}",
                    escape_html(&item.title),
                    item.chat_id
                ));
            }
            if deletable.len() > 20 {
                lines.push(if en {
                    format!("…and <b>{}</b> more group(s)", deletable.len() - 20)
                } else {
                    format!("…及其他 <b>{}</b> 个群", deletable.len() - 20)
                });
            }
            let kb = InlineKeyboardMarkup {
                rows: vec![
                    vec![
                        InlineButton::callback(
                            if en {
                                format!("⚠️ Confirm permanently deleting {} group(s)", deletable.len())
                            } else {
                                format!("⚠️ 确认永久删除这 {} 个群", deletable.len())
                            },
                            format!("orp:del:{token}"),
                        )
                        .with_style("danger"),
                    ],
                    vec![InlineButton::callback(
                        if en { "Back / Cancel" } else { "返回 / 取消" },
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
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Please review the list carefully before confirming"
                    } else {
                        "请仔细核对列表后再确认删除"
                    }),
                    false,
                )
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
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "No deletable orphan groups."
                        } else {
                            "没有可删除的孤儿群。"
                        }),
                        false,
                    )
                    .await;
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Starting live re-verification and cleanup…"
                    } else {
                        "开始二次校验并清理…"
                    }),
                    false,
                )
                .await;
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &if en {
                        format!(
                            "⏳ Live-verifying and permanently deleting <b>{}</b> orphan group(s), please wait…",
                            deletable.len()
                        )
                    } else {
                        format!(
                            "⏳ 正在二次校验并永久清理 <b>{}</b> 个双人孤儿群，请稍候…",
                            deletable.len()
                        )
                    },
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
                    let html = if en {
                        format!(
                            "❌ Failed to load protected group list; cleanup aborted: {}",
                            escape_html(&e.to_string())
                        )
                    } else {
                        format!(
                            "❌ 读取受保护群列表失败，已中止清理：{}",
                            escape_html(&e.to_string())
                        )
                    };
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
            let reason_rebound = if en {
                "Re-bound/protected"
            } else {
                "已重新绑定/受保护"
            };
            let reason_read_err = if en {
                "Failed to read members"
            } else {
                "读取成员失败"
            };
            let reason_changed = if en {
                "Members changed"
            } else {
                "群成员已变化"
            };
            let reason_not_creator = if en { "Not creator" } else { "非群主" };
            for item in deletable {
                let still_unbound = !protected.contains(&item.chat_id)
                    && matches!(
                        self.store.get_binding_by_tg(item.chat_id, None).await,
                        Ok(None)
                    );
                if !still_unbound {
                    *skip_reasons.entry(reason_rebound).or_insert(0) += 1;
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
                        *skip_reasons.entry(reason_read_err).or_insert(0) += 1;
                        continue;
                    }
                };
                if ids.len() != 2
                    || !ids.contains(&self.bot_id)
                    || !ids.contains(&self.owner_id())
                {
                    *skip_reasons.entry(reason_changed).or_insert(0) += 1;
                    continue;
                }
                if creator != Some(self.owner_id()) {
                    *skip_reasons.entry(reason_not_creator).or_insert(0) += 1;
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
            let mut lines = if en {
                vec![
                    "<b>🧹 Orphan group cleanup complete</b>".to_string(),
                    format!("• Permanently deleted: <b>{deleted}</b>"),
                ]
            } else {
                vec![
                    "<b>🧹 孤儿群清理完成</b>".to_string(),
                    format!("• 已永久解散并删除：<b>{deleted}</b> 个"),
                ]
            };
            if skipped > 0 {
                let detail = skip_reasons
                    .iter()
                    .map(|(k, v)| format!("{k}×{v}"))
                    .collect::<Vec<_>>()
                    .join(if en { ", " } else { "、" });
                lines.push(if en {
                    format!("• Safely skipped (re-verification failed): <b>{skipped}</b> ({detail})")
                } else {
                    format!(
                        "• 安全跳过（二次校验未通过）：<b>{skipped}</b> 个（{detail}）"
                    )
                });
            }
            if failed > 0 {
                lines.push(if en {
                    format!("• Failed to delete: <b>{failed}</b>")
                } else {
                    format!("• 删除失败：<b>{failed}</b> 个")
                });
            }
            if let Some(wait) = flood_wait_secs {
                lines.push(if en {
                    format!(
                        "⚠️ Hit Telegram rate limit (FloodWait {wait}s); safely paused. Please rescan later."
                    )
                } else {
                    format!(
                        "⚠️ 触发 Telegram 频率限制（FloodWait {wait}s），已安全暂停，请稍后重新扫描。"
                    )
                });
            }
            let kb = InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                if en { "🔄 Rescan" } else { "🔄 重新扫描" },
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


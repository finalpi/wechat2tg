use super::*;

impl Bridge {
    pub(super) async fn archive_moments(
        &self,
        account: &str,
        target: &str,
        daily: bool,
    ) -> Result<(usize, bool, usize)> {
        static ARCHIVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _guard = ARCHIVING.lock().await;
        let key = format!("moments:{account}:{target}");
        let mut posts = self.read_archive(&key).await?;
        let mut cursor = 0;
        let mut md5 = String::new();
        let mut complete = false;
        let deadline = Instant::now() + Duration::from_secs(15 * 60);
        let checkpoint = format!("moments-cursor:{account}:{target}");
        let mut pages = 0;
        // Daily sync always starts from the top (`cursor = 0`); full archive resumes its saved checkpoint (`v6` parity).
        if !daily
            && let Some(v) = self.store.get_kv(&checkpoint).await?
        {
            cursor = v.parse().unwrap_or_default();
        }
        let en = self.is_en().await;
        while Instant::now() < deadline && pages < 200 {
            pages += 1;
            ensure!(
                self.active_wxid().await.as_deref() == Some(account),
                if en { "Account changed" } else { "账号已切换" }
            );
            let (page, next, hash) = self
                .wx
                .moments_for_contact(account, target, cursor, &md5)
                .await?;
            let page_empty = page.is_empty();
            let already_seen = daily
                && !page_empty
                && page
                    .iter()
                    .all(|p| p["id"].as_u64().is_some_and(|id| posts.contains_key(&id)));
            let next = if page_empty || already_seen || next == cursor {
                0
            } else {
                next
            };
            for p in page {
                if let Some(id) = p["id"].as_u64() {
                    posts.insert(id, p);
                }
            }
            while posts.len() > 2000 {
                posts.pop_first();
            }
            ensure!(
                cursor == 0 || next == 0 || next < cursor,
                if en {
                    "WeChat returned a duplicate Moments cursor"
                } else {
                    "微信返回了重复的朋友圈游标"
                }
            );
            self.store
                .set_kv(&key, &serde_json::to_string(&posts)?)
                .await?;
            if !daily {
                self.store.set_kv(&checkpoint, &next.to_string()).await?;
            }
            if next == 0 {
                complete = true;
                break;
            }
            cursor = next;
            md5 = hash;
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        self.store
            .set_kv(&key, &serde_json::to_string(&posts)?)
            .await?;
        let skipped = self.save_post_photos(account, target, &posts).await?;
        Ok((posts.len(), complete, skipped))
    }

    pub(super) async fn read_archive(&self, key: &str) -> Result<BTreeMap<u64, Value>> {
        Ok(match self.store.get_kv(key).await? {
            Some(raw) => serde_json::from_str(&raw)?,
            None => BTreeMap::new(),
        })
    }

    pub(crate) async fn sync_saved_moments(&self) {
        let Some(account) = self.active_wxid().await else {
            return;
        };
        if !self.interactions.lock().await.moment_save_jobs.is_empty() {
            return;
        }
        let mut targets = self
            .store
            .legacy_moments_targets(&legacy_scope(self.owner_id(), &account))
            .await
            .unwrap_or_default()
            .into_iter()
            .collect::<BTreeSet<_>>();
        if let Ok(binds) = self.store.list_bindings().await {
            targets.extend(binds.into_iter().filter(|b| !b.is_room).map(|b| b.wxid));
        }
        // Include unbound contacts enabled via `/moments <wxid>` (`moments-daily:{account}:{target}`).
        let daily_prefix = format!("moments-daily:{account}:");
        if let Ok(kv_rows) = self.store.list_kv_prefix(&daily_prefix).await {
            for (k, v) in kv_rows {
                if v == "true"
                    && let Some(t) = k.strip_prefix(&daily_prefix)
                    && !t.trim().is_empty()
                {
                    targets.insert(t.trim().to_string());
                }
            }
        }
        let now = Utc::now().timestamp();
        let mut due: Vec<(i64, String)> = Vec::new();
        for target in targets {
            let key = format!("moments-daily:{account}:{target}");
            let enabled = match self.store.get_kv(&key).await {
                Ok(Some(value)) => value == "true",
                Ok(None) => {
                    self.import_moments(&account, &target).await.is_ok()
                        && self.store.get_kv(&key).await.ok().flatten().as_deref() == Some("true")
                }
                _ => false,
            };
            if !enabled {
                continue;
            }
            let last_key = format!("moments-daily-run:{account}:{target}");
            let Ok(last) = self.store.get_kv(&last_key).await else {
                continue;
            };
            let last_ts = last.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
            if now.saturating_sub(last_ts) < 86400 {
                continue;
            }
            due.push((last_ts, target));
        }
        // Cap each 15-minute daily sweep at 5 due contacts sorted by oldest run (`v6:MomentsArchive.due` parity).
        due.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        for (_, target) in due.into_iter().take(5) {
            if self.active_wxid().await.as_deref() != Some(&account)
                || !self.interactions.lock().await.moment_save_jobs.is_empty()
            {
                break;
            }
            let last_key = format!("moments-daily-run:{account}:{target}");
            if self
                .store
                .set_kv(&last_key, &now.to_string())
                .await
                .is_err()
            {
                continue;
            }
            if self.archive_moments(&account, &target, true).await.is_err() {
                tracing::warn!("daily Moments sync failed");
            }
        }
    }

    pub(crate) async fn moments_command(
        self: &Arc<Self>,
        msg: &TgMessage,
        cmd: &str,
        arg: &str,
    ) -> Result<String> {
        let owner = msg
            .from
            .as_ref()
            .map(|u| u.id)
            .unwrap_or_else(|| self.owner_id());
        if owner > 0 {
            let mut inter = self.interactions.lock().await;
            if !inter.moment_busy.insert(owner) {
                return Ok(String::new());
            }
        }
        let res = Box::pin(self.moments_command_inner(msg, cmd, arg, None)).await;
        if owner > 0 {
            self.interactions.lock().await.moment_busy.remove(&owner);
        }
        res
    }

    pub(super) async fn moments_command_inner(
        self: &Arc<Self>,
        msg: &TgMessage,
        cmd: &str,
        arg: &str,
        previous_msg: Option<(i64, &'static str)>,
    ) -> Result<String> {
        let en = self.is_en().await;
        let account = self.active_wxid().await.context(if en {
            "WeChat is not logged in"
        } else {
            "微信未登录"
        })?;
        let (target, arg) = if msg.chat.id > 0 {
            let (id, extra) = arg_parts(arg);
            (id.to_string(), extra)
        } else {
            (
                self.current_target(msg).await?.context(if en {
                    "Please run this in a chat bound to a friend"
                } else {
                    "请在绑定好友的会话中操作"
                })?,
                arg,
            )
        };
        ensure!(
            !target.is_empty()
                && !target.ends_with("@chatroom")
                && !target.ends_with("@im.chatroom")
                && !target.starts_with("gh_")
                && target != "app"
                && !target.ends_with("@app")
                && !super::is_system_wechat_id(&target)
                && target
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@')),
            if en {
                "This chat is not bound to an individual WeChat contact. Please run this command inside a chat or topic bound to that contact."
            } else {
                "当前聊天未绑定单个微信联系人，请在已绑定该联系人的聊天或话题里使用此命令。"
            }
        );
        let contact = self.store.get_contact(&target).await?;
        ensure!(
            target.ends_with("@openim")
                || contact
                    .as_ref()
                    .and_then(|c| is_official_verify_flag(c.verify_flag))
                    != Some(true),
            if en {
                "Please specify a regular friend"
            } else {
                "请指定普通好友"
            }
        );
        let binding_title = self
            .store
            .get_binding_by_wxid(&target)
            .await
            .ok()
            .flatten()
            .map(|b| b.title)
            .filter(|s| !s.trim().is_empty());
        let display_name = contact
            .as_ref()
            .map(|c| c.display_name().to_string())
            .filter(|s| !s.trim().is_empty())
            .or(binding_title)
            .unwrap_or_else(|| target.clone());
        self.import_moments(&account, &target).await?;
        if cmd == "/moments" && !arg.starts_with("photo ") {
            let (local, cursor) = if arg == "local" {
                (true, "")
            } else if let Some(c) = arg.strip_prefix("local ") {
                (true, c)
            } else {
                (false, arg)
            };
            let cursor = if cursor.is_empty() {
                0
            } else {
                cursor.parse().context(if en {
                    "Usage: /moments or /moments local"
                } else {
                    "请用 /moments 或 /moments local"
                })?
            };
            if previous_msg.is_none() && cursor == 0 {
                // Fresh `/moments` or `/moments local` starts a clean screen at page 1
                // without stale `‹ 上一条` cursors from earlier contacts (`v6` parity).
                self.interactions
                    .lock()
                    .await
                    .moment_history
                    .remove(&scope(msg));
            }
            return Box::pin(self.show_moment(
                msg,
                &account,
                &target,
                &display_name,
                local,
                cursor,
                0,
                previous_msg,
                false,
            ))
            .await;
        }
        if cmd == "/savemoments" {
            if matches!(arg, "on" | "off") {
                ensure!(
                    msg.chat.id < 0 || self.store.get_binding_by_wxid(&target).await?.is_some(),
                    if en {
                        "Please bind this friend first"
                    } else {
                        "请先绑定该好友"
                    }
                );
                self.store
                    .set_kv(
                        &format!("moments-daily:{account}:{target}"),
                        if arg == "on" { "true" } else { "false" },
                    )
                    .await?;
                return Ok(if arg == "on" {
                    if en {
                        "Enabled daily Moments archiving for this friend."
                    } else {
                        "已开启该好友的每日图文归档。"
                    }
                } else if en {
                    "Disabled daily Moments archiving."
                } else {
                    "已关闭每日图文归档。"
                }
                .to_string());
            }
            ensure!(
                arg.is_empty(),
                if en {
                    "Use /savemoments to archive now, or add on / off to toggle daily archiving"
                } else {
                    "使用 /savemoments 保存，追加 on 或 off 切换每日图文归档"
                }
            );
            let job_key = format!("{account}:{target}");
            {
                let mut inter = self.interactions.lock().await;
                if inter.moment_save_jobs.contains(&job_key) {
                    return Ok(if en {
                        "A Moments archiving task is already running for this friend. Please wait."
                    } else {
                        "该好友的朋友圈归档任务正在进行中，请稍候完成。"
                    }
                    .into());
                }
                if inter.moment_save_jobs.len() >= 2 {
                    return Ok(if en {
                        "Multiple Moments archiving tasks are already running. Please try again later."
                    } else {
                        "当前已有多个朋友圈归档任务在进行中，请稍后再试。"
                    }
                    .into());
                }
                inter.moment_save_jobs.insert(job_key.clone());
            }
            let bridge = self.clone();
            let chat = msg.chat.id;
            let topic = msg.message_thread_id;
            let progress_id = self
                .tg
                .send_message(
                    chat,
                    if en {
                        "⏳ Archiving visible Moments posts and photos, please wait…"
                    } else {
                        "⏳ 正在归档可见的朋友圈图文，请稍候…"
                    },
                    &SendOptions {
                        topic_id: topic,
                        protect_content: true,
                        disable_link_preview: Some(true),
                        ..Default::default()
                    },
                )
                .await
                .ok()
                .map(|m| m.message_id);
            let mom_code = if chat < 0 {
                self.store
                    .get_binding_by_tg(chat, topic)
                    .await
                    .ok()
                    .flatten()
                    .map(|b| super::guard::toggle_key(&b))
            } else {
                let tok = self
                    .interactions
                    .lock()
                    .await
                    .register_blacklist_target(&target);
                Some(format!("dm_{tok}"))
            };
            tokio::spawn(async move {
                let result = bridge.archive_moments(&account, &target, false).await;
                bridge.interactions.lock().await.moment_save_jobs.remove(&job_key);
                if bridge.active_wxid().await.as_deref() != Some(&account)
                    || (chat < 0
                        && !matches!(bridge.store.get_binding_by_tg(chat,topic).await,Ok(Some(b)) if b.wxid==target))
                {
                    return;
                }
                let en = bridge.is_en().await;
                let mut kb: Option<InlineKeyboardMarkup> = None;
                let text = match result {
                    Ok((n, complete, skipped)) => {
                        if let Some(ref code) = mom_code {
                            let mut kb_rows = Vec::new();
                            if !complete {
                                kb_rows.push(vec![
                                    InlineButton::callback(
                                        if en { "▶️ Continue Saving" } else { "▶️ 继续保存" },
                                        format!("mom:{code}:save"),
                                    )
                                    .with_style("primary"),
                                ]);
                            }
                            kb_rows.push(vec![
                                InlineButton::callback(
                                    if en { "📦 Local Archive" } else { "📦 本地归档" },
                                    format!("mom:{code}:local"),
                                ),
                                InlineButton::callback(
                                    if en { "⚙️ Save Settings" } else { "⚙️ 保存设置" },
                                    format!("mom:{code}:cfg"),
                                ),
                            ]);
                            kb = Some(InlineKeyboardMarkup { rows: kb_rows });
                        }
                        let suffix = if complete {
                            ""
                        } else if en {
                            "\nReached time limit for this run; tap \"Continue Saving\" to resume from the current page."
                        } else {
                            "\n本次保存已到时间上限，点击「继续保存」可从当前页继续。"
                        };
                        let who = if chat > 0 {
                            format!("{target} ")
                        } else {
                            String::new()
                        };
                        if en {
                            format!(
                                "<b>✅ Moments archive complete</b>\n\nSaved <b>{n}</b> post(s) locally ({skipped} photo(s) failed to save).{suffix}\nUse <code>/moments {who}local</code> to browse."
                            )
                        } else {
                            format!(
                                "<b>✅ 朋友圈归档完成</b>\n\n本地已保存 <b>{n}</b> 条朋友圈，{skipped} 张图片未能保存。{suffix}\n使用 <code>/moments {who}local</code> 查看。"
                            )
                        }
                    }
                    Err(_) => if en {
                        "<b>❌ Archive incomplete</b>\n\nPlease check login status and local disk space."
                    } else {
                        "<b>❌ 归档未完成</b>\n\n请检查登录状态和本地空间。"
                    }
                    .to_string(),
                };
                let opts = SendOptions {
                    topic_id: topic,
                    reply_markup: kb,
                    protect_content: true,
                    disable_link_preview: Some(true),
                    ..Default::default()
                };
                if let Some(pid) = progress_id {
                    if bridge
                        .tg
                        .edit_message_text(chat, pid, &text, &opts)
                        .await
                        .is_err()
                    {
                        let _ = bridge.tg.send_message(chat, &text, &opts).await;
                    }
                } else {
                    let _ = bridge.tg.send_message(chat, &text, &opts).await;
                }
            });
            return Ok(String::new());
        }
        let (kind, offset) = arg_parts(arg);
        if kind == "photo" {
            let id = offset.parse::<u64>().context(if en {
                "Please copy the photo command from /moments local"
            } else {
                "请从 /moments local 复制照片命令"
            })?;
            return self.send_post_photos(&account, &target, id, msg).await;
        }
        let local = kind == "local";
        let raw = if local { offset } else { arg };
        let cursor = if raw.is_empty() {
            0
        } else {
            raw.parse::<u64>().context(if en {
                "Usage: /moments or /moments local"
            } else {
                "请使用 /moments 或 /moments local"
            })?
        };
        let mut posts = if local {
            self.read_archive(&format!("moments:{account}:{target}"))
                .await?
                .into_iter()
                .rev()
                .filter(|(id, _)| cursor == 0 || *id < cursor)
                .take(6)
                .map(|(_, p)| p)
                .collect::<Vec<_>>()
        } else {
            self.wx
                .moments_for_contact(&account, &target, cursor, "")
                .await?
                .0
        };
        if posts.is_empty() {
            return Ok(if en {
                "No visible Moments content right now."
            } else {
                "当前没有可见的朋友圈内容。"
            }
            .into());
        }
        posts.sort_by_key(|p| std::cmp::Reverse(p["id"].as_u64()));
        let mut html = if en {
            format!("<b>{}'s Moments</b>", escape_html(&display_name))
        } else {
            format!("<b>{} 的朋友圈</b>", escape_html(&display_name))
        };
        let mut last = 0;
        for post in posts.iter().take(5) {
            let text = post["text"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(if en { "[Non-text post]" } else { "[非文字动态]" });
            let ts = chrono::DateTime::from_timestamp(post["time"].as_i64().unwrap_or(0), 0)
                .unwrap_or_default()
                .with_timezone(&bridge_core::configured_tz_offset());
            html += &format!(
                "\n\n<b>{}</b>  👍 {}  💬 {}\n{}",
                ts.format("%Y-%m-%d %H:%M"),
                post["likes"].as_u64().unwrap_or(0),
                post["comments"].as_u64().unwrap_or(0),
                escape_html(&text.chars().take(520).collect::<String>())
            );
            last = post["id"].as_u64().unwrap_or(0);
            if let Some(photos) = post["photos"].as_array().filter(|v| !v.is_empty()) {
                let who = if msg.chat.id > 0 {
                    format!("{target} ")
                } else {
                    String::new()
                };
                if local {
                    html += &if en {
                        format!(
                            "\n📷 {} photo(s) · <code>/moments {who}photo {last}</code>",
                            photos.len()
                        )
                    } else {
                        format!(
                            "\n📷 {} 张 · <code>/moments {who}photo {last}</code>",
                            photos.len()
                        )
                    };
                } else {
                    html += &if en {
                        format!("\n📷 {} photo(s) — run /savemoments to archive", photos.len())
                    } else {
                        format!("\n📷 {} 张，可先 /savemoments 归档", photos.len())
                    };
                }
            }
        }
        if !local || posts.len() > 5 {
            let who = if msg.chat.id > 0 {
                format!("{target} ")
            } else {
                String::new()
            };
            html += &if en {
                format!(
                    "\n\nNext page <code>/moments {who}{}{last}</code>",
                    if local { "local " } else { "" }
                )
            } else {
                format!(
                    "\n\n下一页 <code>/moments {who}{}{last}</code>",
                    if local { "local " } else { "" }
                )
            };
        }
        Ok(html)
    }

    pub(super) async fn import_moments(&self, account: &str, target: &str) -> Result<()> {
        static IMPORT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _guard = IMPORT.lock().await;
        let key = format!("moments:{account}:{target}");
        let marker = format!(
            "moments-imported:{}:{account}:{target}",
            self.owner_id()
        );
        if self.store.get_kv(&marker).await?.is_some() {
            return Ok(());
        }
        let scope = legacy_scope(self.owner_id(), account);
        let Some(legacy) = self.store.legacy_moments(&scope, target).await? else {
            return Ok(());
        };
        let mut posts = self.read_archive(&key).await?;
        let daily = format!("moments-daily:{account}:{target}");
        if legacy["enabled"] == true && self.store.get_kv(&daily).await?.is_none() {
            self.store.set_kv(&daily, "true").await?;
        }
        for row in legacy["posts"].as_array().into_iter().flatten() {
            if let Some((id, value, images)) = legacy_post(row, target) {
                super::moment_photos::import_images(account, target, id, images).await?;
                posts.entry(id).or_insert(value);
            }
        }
        while posts.len() > 2000 {
            posts.pop_first();
        }
        self.store
            .set_kv(&key, &serde_json::to_string(&posts)?)
            .await?;
        self.store.set_kv(&marker, "true").await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn show_moment(
        &self,
        m: &TgMessage,
        account: &str,
        target: &str,
        name: &str,
        local: bool,
        cursor: u64,
        photo_idx: usize,
        previous_msg: Option<(i64, &'static str)>,
        is_photo_flip: bool,
    ) -> Result<String> {
        let en = self.is_en().await;
        let code = if m.chat.id < 0 {
            let binding = self
                .store
                .get_binding_by_tg(m.chat.id, m.message_thread_id)
                .await?
                .context(if en {
                    "Chat is not bound"
                } else {
                    "会话未绑定"
                })?;
            ensure!(
                binding.wxid == target && !binding.is_room,
                if en {
                    "Chat binding changed"
                } else {
                    "会话绑定已更改"
                }
            );
            super::guard::toggle_key(&binding)
        } else {
            let tok = self
                .interactions
                .lock()
                .await
                .register_blacklist_target(target);
            format!("dm_{tok}")
        };
        let prev_extras = if previous_msg.is_some() {
            self.interactions
                .lock()
                .await
                .moment_extra_ids
                .remove(&scope(m))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut tip_text: Option<String> = None;
        let (mut posts, more, position_label) = if local {
            let archive = self
                .read_archive(&format!("moments:{account}:{target}"))
                .await?;
            let all_desc: Vec<(u64, Value)> = archive.into_iter().rev().collect();
            let total = all_desc.len();
            let filtered: Vec<(usize, Value)> = all_desc
                .into_iter()
                .enumerate()
                .filter(|(_, (id, _))| cursor == 0 || *id < cursor)
                .take(2)
                .map(|(idx, (_, v))| (idx + 1, v))
                .collect();
            let more = filtered.len() > 1;
            let pos = filtered
                .first()
                .map(|(n, _)| format!("{n}/{total}"))
                .unwrap_or_default();
            (filtered.into_iter().map(|(_, v)| v).collect::<Vec<_>>(), more, pos)
        } else {
            let cache_key = format!("{account}:{target}");
            let cached_hit = {
                let mut inter = self.interactions.lock().await;
                inter
                    .moment_page_cache
                    .retain(|_, (_, _, _, ts)| ts.elapsed() < Duration::from_secs(120));
                if cursor == 0 {
                    // Fresh /moments fetch starts a new online page buffer unless flipping photos on the current post.
                    if is_photo_flip {
                        inter.moment_page_cache.get(&cache_key).cloned()
                    } else {
                        None
                    }
                } else {
                    inter.moment_page_cache.get(&cache_key).and_then(|(map, next, tip, ts)| {
                        let remaining: Vec<Value> = map
                            .range(..cursor)
                            .rev()
                            .take(2)
                            .map(|(_, v)| v.clone())
                            .collect();
                        if remaining.is_empty() {
                            None
                        } else {
                            Some((
                                remaining.into_iter().filter_map(|v| v["id"].as_u64().map(|id| (id, v))).collect(),
                                *next,
                                tip.clone(),
                                *ts,
                            ))
                        }
                    })
                }
            };
            let (posts, more, tip) = if let Some((subset, cached_next, tip, _)) = cached_hit {
                let ordered: Vec<Value> = subset.into_values().rev().collect();
                let more = cached_next > 0 || ordered.len() > 1;
                (ordered, more, tip)
            } else {
                let md5_key = format!("moments-md5:{account}:{target}");
                let md5 = if cursor == 0 {
                    String::new()
                } else {
                    self.store.get_kv(&md5_key).await.ok().flatten().unwrap_or_default()
                };
                let (p, n, hash, tip) = self
                    .wx
                    .moments_for_contact_with_tip(account, target, cursor, &md5)
                    .await?;
                if !hash.is_empty() {
                    let _ = self.store.set_kv(&md5_key, &hash).await;
                }
                let tip_opt = (!tip.trim().is_empty()).then_some(tip);
                {
                    let mut inter = self.interactions.lock().await;
                    let entry = if cursor == 0 {
                        let mut m_map = BTreeMap::new();
                        for post in &p {
                            if let Some(pid) = post["id"].as_u64() {
                                m_map.insert(pid, post.clone());
                            }
                        }
                        (m_map, n, tip_opt.clone(), Instant::now())
                    } else {
                        let mut m_map = inter
                            .moment_page_cache
                            .remove(&cache_key)
                            .map(|(old, _, _, _)| old)
                            .unwrap_or_default();
                        for post in &p {
                            if let Some(pid) = post["id"].as_u64() {
                                m_map.insert(pid, post.clone());
                            }
                        }
                        (m_map, n, tip_opt.clone(), Instant::now())
                    };
                    inter.moment_page_cache.insert(cache_key, entry);
                }
                let more = n > 0 || p.len() > 1;
                (p, more, tip_opt)
            };
            tip_text = tip;
            let (depth, total_cached) = {
                let inter = self.interactions.lock().await;
                let d = inter
                    .moment_history
                    .get(&scope(m))
                    .map(|h| h.len() + 1)
                    .unwrap_or(1);
                let cached_n = inter
                    .moment_page_cache
                    .get(&format!("{account}:{target}"))
                    .map(|(map, _, _, _)| map.len())
                    .unwrap_or(posts.len());
                (d, cached_n.max(d))
            };
            let pos_label = if more {
                format!("{depth}/{total_cached}+")
            } else {
                format!("{depth}/{total_cached}")
            };
            (posts, more, pos_label)
        };
        posts.sort_by_key(|p| std::cmp::Reverse(p["id"].as_u64()));
        let short_name: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(48).collect();
        let short_name = if short_name.is_empty() {
            target.chars().take(48).collect::<String>()
        } else {
            short_name
        };
        let button =
            |label: &str, op: &str| InlineButton::callback(label, format!("mom:{code}:{op}"));
        let online_lbl = if en { "🌐 Online Moments" } else { "🌐 线上朋友圈" };
        let local_lbl = if en { "📦 Local Archive" } else { "📦 本地归档" };
        let cfg_lbl = if en { "⚙️ Save Settings" } else { "⚙️ 保存设置" };
        let Some(post) = posts.first() else {
            let empty_msg = if local {
                if en {
                    format!(
                        "<b>{} · Local Archive</b>\nNo saved posts yet.",
                        escape_html(&short_name)
                    )
                } else {
                    format!("<b>{} · 本地归档</b>\n暂无已保存动态。", escape_html(&short_name))
                }
            } else {
                let mut msg_html = if en {
                    format!(
                        "<b>{} · Moments</b>\n{}",
                        escape_html(&short_name),
                        if cursor == 0 {
                            "No visible Moments. The contact may not have posted, or Moments are restricted."
                        } else {
                            "No more posts to view."
                        }
                    )
                } else {
                    format!(
                        "<b>{} · 朋友圈</b>\n{}",
                        escape_html(&short_name),
                        if cursor == 0 {
                            "没有可查看的朋友圈。对方可能未发布，或当前微信账号不可见。"
                        } else {
                            "没有更多可查看的动态。"
                        }
                    )
                };
                if let Some(tip) = tip_text.filter(|t| !t.trim().is_empty()) {
                    msg_html.push_str(&format!("\n\n<i>{}</i>", escape_html(tip.trim())));
                }
                msg_html
            };
            let kb = InlineKeyboardMarkup::single_row(if local {
                vec![button(online_lbl, "online"), button(cfg_lbl, "cfg")]
            } else {
                vec![button(local_lbl, "local"), button(cfg_lbl, "cfg")]
            });
            let empty_opts = SendOptions {
                topic_id: m.message_thread_id,
                reply_markup: Some(kb),
                protect_content: true,
                disable_link_preview: Some(true),
                ..Default::default()
            };
            let mut edited_in_place = false;
            if let Some((prev_id, "text")) = previous_msg
                && self
                    .tg
                    .edit_message_text(m.chat.id, prev_id, &empty_msg, &empty_opts)
                    .await
                    .is_ok()
            {
                edited_in_place = true;
                self.interactions
                    .lock()
                    .await
                    .moment_displayed_kind
                    .insert(scope(m), (prev_id, "text"));
            }
            if !edited_in_place
                && let Ok(sent) = self.tg.send_message(m.chat.id, &empty_msg, &empty_opts).await
            {
                self.interactions
                    .lock()
                    .await
                    .moment_displayed_kind
                    .insert(scope(m), (sent.message_id, "text"));
                if let Some((prev_id, _)) = previous_msg
                    && prev_id != sent.message_id
                {
                    let _ = self.tg.delete_message(m.chat.id, prev_id).await;
                }
            }
            for eid in prev_extras {
                let _ = self.tg.delete_message(m.chat.id, eid).await;
            }
            return Ok(String::new());
        };
        let id = post["id"].as_u64().context(if en {
            "Invalid Moments post ID"
        } else {
            "无效的朋友圈 ID"
        })?;
        let photos = super::moment_photos::preview(account, target, post, local).await;
        // Auto-archive viewed online posts unconditionally so `本地归档` count stays in sync (`v6:MomentsTelegram.ts:450`).
        if !local {
            let archive_key = format!("moments:{account}:{target}");
            if let Ok(mut archive) = self.read_archive(&archive_key).await
                && let std::collections::btree_map::Entry::Vacant(e) = archive.entry(id)
            {
                e.insert(post.clone());
                while archive.len() > 2000 {
                    archive.pop_first();
                }
                if let Ok(raw) = serde_json::to_string(&archive) {
                    let _ = self.store.set_kv(&archive_key, &raw).await;
                }
            }
            super::moment_photos::save_preview_bytes(account, target, id, &photos).await;
        }
        ensure!(
            self.active_wxid().await.as_deref() == Some(account)
                && (m.chat.id > 0 || self.bound_target(m, target).await),
            if en {
                "Account or binding changed"
            } else {
                "账号或绑定已改变"
            }
        );
        let has_prev = {
            let mut inter = self.interactions.lock().await;
            inter.moment_current.insert(scope(m), (local, cursor));
            inter
                .moment_history
                .get(&scope(m))
                .is_some_and(|h| !h.is_empty())
        };
        let mut nav = Vec::new();
        if has_prev {
            nav.push(button(if en { "‹ Prev" } else { "‹ 上一条" }, "prev"));
        }
        if !position_label.is_empty() {
            nav.push(button(&position_label, "noop"));
        }
        if more {
            let next_label = if !local && posts.len() <= 1 {
                if en { "Load More ›" } else { "加载更多 ›" }
            } else if en {
                "Next ›"
            } else {
                "下一条 ›"
            };
            nav.push(
                button(
                    next_label,
                    &format!("{}:{id}", if local { "local" } else { "online" }),
                )
                .with_style("primary"),
            );
        }
        let mut base_rows = Vec::new();
        if !nav.is_empty() {
            base_rows.push(nav);
        }
        base_rows.push(vec![
            if local {
                button(online_lbl, "online")
            } else {
                button(local_lbl, "local")
            },
            button(cfg_lbl, "cfg"),
        ]);
        let opts = SendOptions {
            topic_id: m.message_thread_id,
            reply_markup: Some(InlineKeyboardMarkup {
                rows: base_rows.clone(),
            }),
            raw_wechat_content: true,
            protect_content: true,
            disable_link_preview: Some(true),
            ..Default::default()
        };
        let text = post["text"].as_str().unwrap_or_default();
        let has_other_media = post["otherMedia"].as_bool().unwrap_or(false);
        let unix_ts = post["time"].as_i64().unwrap_or_default();
        let tz = bridge_core::configured_tz_offset();
        let local_time = chrono::DateTime::from_timestamp(unix_ts, 0)
            .unwrap_or_default()
            .with_timezone(&tz)
            .format("%Y-%m-%d %H:%M")
            .to_string();
        let time_html = if unix_ts > 0 {
            format!("<tg-time unix=\"{unix_ts}\" format=\"dt\">{local_time}</tg-time>")
        } else {
            local_time
        };
        let meta_html = if position_label.is_empty() {
            time_html.clone()
        } else if en {
            format!("{time_html} · #{position_label}")
        } else {
            format!("{time_html} · 第 {position_label} 条")
        };
        let post_title = format!(
            "{} · {}",
            short_name,
            if local {
                if en { "Local Archive" } else { "本地归档" }
            } else if en {
                "Moments"
            } else {
                "朋友圈"
            }
        );
        let expected_photos = post["photos"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(photos.len());
        let photo_stat = if expected_photos > 0 {
            if en {
                format!("  ·  Photos {}/{}", photos.len(), expected_photos)
            } else {
                format!("  ·  图片 {}/{}", photos.len(), expected_photos)
            }
        } else {
            String::new()
        };
        let stats = if en {
            format!(
                "Likes {}  ·  Comments {}{}",
                post["likes"].as_u64().unwrap_or(0),
                post["comments"].as_u64().unwrap_or(0),
                photo_stat
            )
        } else {
            format!(
                "赞 {}  ·  评论 {}{}",
                post["likes"].as_u64().unwrap_or(0),
                post["comments"].as_u64().unwrap_or(0),
                photo_stat
            )
        };
        let mut notes: Vec<String> = Vec::new();
        if has_other_media {
            notes.push(
                if en {
                    "Contains additional attachments that cannot be previewed."
                } else {
                    "另有暂不支持预览的附件。"
                }
                .to_string(),
            );
        }
        if let Some(tip) = tip_text.as_deref().filter(|t| !t.trim().is_empty()) {
            notes.push(tip.trim().to_string());
        }
        if !is_photo_flip
            && self.cfg.rich_messages_enabled
            && !self.is_compat_mode(m.chat.id).await
            && !self.tg.is_rich_rejected(m.chat.id)
        {
            let mut blocks = vec![
                format!("<h4><b>{}</b></h4>", escape_html(&post_title)),
                format!("<footer>{meta_html}</footer>"),
                "<hr/>".to_string(),
            ];
            if !text.trim().is_empty() {
                blocks.push(format!("<p>{}</p>", escape_html(text).replace('\n', "<br>")));
            }
            if photos.len() == 1 {
                blocks.push(format!("<img src=\"tg://photo?id=img_{}\"/>", photos[0].id));
            } else if photos.len() > 1 {
                let imgs: String = photos
                    .iter()
                    .map(|p| format!("<img src=\"tg://photo?id=img_{}\"/>", p.id))
                    .collect();
                blocks.push(format!("<tg-collage>{imgs}</tg-collage>"));
            }
            blocks.push(format!("<footer>{}</footer>", escape_html(&stats)));
            for note in &notes {
                blocks.push(format!("<footer>{}</footer>", escape_html(note)));
            }
            let rich = blocks.join("\n");
            let rich_res = match self
                .tg
                .send_rich_message(m.chat.id, &rich, &photos, &opts)
                .await
            {
                Err(telegram::TelegramError::Api { code: 400, .. })
                    if rich.contains("<tg-time") =>
                {
                    let stripped = bridge_core::strip_tg_time_tags(&rich);
                    self.tg
                        .send_rich_message(m.chat.id, &stripped, &photos, &opts)
                        .await
                }
                other => other,
            };
            match rich_res {
                Ok(sent) => {
                    self.interactions
                        .lock()
                        .await
                        .moment_displayed_kind
                        .insert(scope(m), (sent.message_id, "rich"));
                    if let Some((prev_id, _)) = previous_msg
                        && prev_id != sent.message_id
                    {
                        let _ = self.tg.delete_message(m.chat.id, prev_id).await;
                    }
                    for eid in prev_extras {
                        let _ = self.tg.delete_message(m.chat.id, eid).await;
                    }
                    return Ok(String::new());
                }
                Err(ref err) if telegram::is_rich_rejected_err(err) => {
                    self.tg.reject_rich(m.chat.id);
                }
                Err(telegram::TelegramError::Api { code: 400, .. }) => {}
                Err(_) => {
                    return Ok(if en {
                        "Post delivery status could not be confirmed; please check the current chat."
                    } else {
                        "动态发送结果未确认，请核对当前会话。"
                    }
                    .into());
                }
            }
        }
        let safe_idx = if photos.is_empty() {
            0
        } else {
            photo_idx.min(photos.len() - 1)
        };
        let compat_stats = if expected_photos > 0 {
            if photos.len() > 1 {
                let extra_exp = if photos.len() < expected_photos {
                    if en {
                        format!(" ({expected_photos} total)")
                    } else {
                        format!("（共 {expected_photos} 张）")
                    }
                } else {
                    String::new()
                };
                if en {
                    format!(
                        "Likes {}  ·  Comments {}  ·  Photo {}/{}{}",
                        post["likes"].as_u64().unwrap_or(0),
                        post["comments"].as_u64().unwrap_or(0),
                        safe_idx + 1,
                        photos.len(),
                        extra_exp
                    )
                } else {
                    format!(
                        "赞 {}  ·  评论 {}  ·  图片 {}/{}{}",
                        post["likes"].as_u64().unwrap_or(0),
                        post["comments"].as_u64().unwrap_or(0),
                        safe_idx + 1,
                        photos.len(),
                        extra_exp
                    )
                }
            } else {
                stats.clone()
            }
        } else {
            stats.clone()
        };
        let fallback_html = format_moment_html(&post_title, &meta_html, text, &compat_stats, &notes, 4096);
        // Compat mode single-photo card with in-place `editMessageMedia` flipping (`v6` parity).
        if !photos.is_empty() {
            let mut kb_rows = Vec::new();
            if photos.len() > 1 {
                let local_flag = if local { 1 } else { 0 };
                let mut pager_row = Vec::new();
                if safe_idx > 0 {
                    pager_row.push(button(
                        if en { "‹ Prev Photo" } else { "‹ 上一张" },
                        &format!("pic:{local_flag}:{cursor}:{}", safe_idx - 1),
                    ));
                }
                pager_row.push(button(&format!("{}/{}", safe_idx + 1, photos.len()), "noop"));
                if safe_idx + 1 < photos.len() {
                    pager_row.push(button(
                        if en { "Next Photo ›" } else { "下一张 ›" },
                        &format!("pic:{local_flag}:{cursor}:{}", safe_idx + 1),
                    ));
                }
                kb_rows.push(pager_row);
            }
            kb_rows.extend(base_rows.clone());
            let photo_opts = SendOptions {
                topic_id: m.message_thread_id,
                reply_markup: Some(InlineKeyboardMarkup { rows: kb_rows }),
                raw_wechat_content: true,
                protect_content: true,
                disable_link_preview: Some(true),
                ..Default::default()
            };
            let photo = &photos[safe_idx];
            if bridge_core::visible_utf16_len(&fallback_html) <= 1024 {
                if let Some((edit_mid, "photo")) = previous_msg {
                    let edit_res = match self
                        .tg
                        .edit_message_media_photo(
                            m.chat.id,
                            edit_mid,
                            &photo.file_name,
                            photo.bytes.clone(),
                            Some(&fallback_html),
                            &photo_opts,
                        )
                        .await
                    {
                        Err(telegram::TelegramError::Api { code: 400, .. })
                            if fallback_html.contains("<tg-time") =>
                        {
                            let stripped = bridge_core::strip_tg_time_tags(&fallback_html);
                            self.tg
                                .edit_message_media_photo(
                                    m.chat.id,
                                    edit_mid,
                                    &photo.file_name,
                                    photo.bytes.clone(),
                                    Some(&stripped),
                                    &photo_opts,
                                )
                                .await
                        }
                        other => other,
                    };
                    if edit_res.is_ok() {
                        let mut inter = self.interactions.lock().await;
                        inter
                            .moment_photo_index
                            .insert((m.chat.id, m.message_thread_id, edit_mid), safe_idx);
                        inter
                            .moment_displayed_kind
                            .insert(scope(m), (edit_mid, "photo"));
                        drop(inter);
                        for eid in prev_extras {
                            let _ = self.tg.delete_message(m.chat.id, eid).await;
                        }
                        return Ok(String::new());
                    }
                }
                let send_res = match self
                    .tg
                    .send_photo(
                        m.chat.id,
                        &photo.file_name,
                        photo.bytes.clone(),
                        Some(&fallback_html),
                        &photo_opts,
                    )
                    .await
                {
                    Err(telegram::TelegramError::Api { code: 400, .. })
                        if fallback_html.contains("<tg-time") =>
                    {
                        let stripped = bridge_core::strip_tg_time_tags(&fallback_html);
                        self.tg
                            .send_photo(
                                m.chat.id,
                                &photo.file_name,
                                photo.bytes.clone(),
                                Some(&stripped),
                                &photo_opts,
                            )
                            .await
                    }
                    other => other,
                };
                if let Ok(sent) = send_res {
                    let mut inter = self.interactions.lock().await;
                    inter
                        .moment_photo_index
                        .insert((m.chat.id, m.message_thread_id, sent.message_id), safe_idx);
                    inter
                        .moment_displayed_kind
                        .insert(scope(m), (sent.message_id, "photo"));
                    drop(inter);
                    if let Some((prev_id, _)) = previous_msg
                        && prev_id != sent.message_id
                    {
                        let _ = self.tg.delete_message(m.chat.id, prev_id).await;
                    }
                    for eid in prev_extras {
                        let _ = self.tg.delete_message(m.chat.id, eid).await;
                    }
                    return Ok(String::new());
                }
            } else {
                // Long caption (>1024 chars): send single photo + text card with full pager keyboard (`v6:294-313`).
                let photo_only_opts = SendOptions {
                    topic_id: m.message_thread_id,
                    protect_content: true,
                    ..Default::default()
                };
                let photo_id = self
                    .tg
                    .send_photo(
                        m.chat.id,
                        &photo.file_name,
                        photo.bytes.clone(),
                        None,
                        &photo_only_opts,
                    )
                    .await
                    .ok()
                    .map(|s| s.message_id);
                let sent_text = match self
                    .tg
                    .send_message(m.chat.id, &fallback_html, &photo_opts)
                    .await
                {
                    Err(telegram::TelegramError::Api { code: 400, .. })
                        if fallback_html.contains("<tg-time") =>
                    {
                        let stripped = bridge_core::strip_tg_time_tags(&fallback_html);
                        self.tg
                            .send_message(m.chat.id, &stripped, &photo_opts)
                            .await?
                    }
                    other => other?,
                };
                {
                    let mut inter = self.interactions.lock().await;
                    inter
                        .moment_displayed_kind
                        .insert(scope(m), (sent_text.message_id, "text"));
                    if let Some(pid) = photo_id {
                        inter.moment_extra_ids.insert(scope(m), vec![pid]);
                    }
                }
                if let Some((prev_id, _)) = previous_msg
                    && prev_id != sent_text.message_id
                {
                    let _ = self.tg.delete_message(m.chat.id, prev_id).await;
                }
                for eid in prev_extras {
                    let _ = self.tg.delete_message(m.chat.id, eid).await;
                }
                return Ok(String::new());
            }
        }
        // Text-only post (or photo send fallback): edit in-place when previous message is also text (`v6:326-344`).
        let mut edited_text = false;
        if let Some((edit_mid, "text")) = previous_msg {
            let edit_res = match self
                .tg
                .edit_message_text(m.chat.id, edit_mid, &fallback_html, &opts)
                .await
            {
                Err(telegram::TelegramError::Api { code: 400, .. })
                    if fallback_html.contains("<tg-time") =>
                {
                    let stripped = bridge_core::strip_tg_time_tags(&fallback_html);
                    self.tg
                        .edit_message_text(m.chat.id, edit_mid, &stripped, &opts)
                        .await
                }
                other => other,
            };
            if edit_res.is_ok() {
                edited_text = true;
                self.interactions
                    .lock()
                    .await
                    .moment_displayed_kind
                    .insert(scope(m), (edit_mid, "text"));
            }
        }
        if !edited_text {
            let sent = match self.tg.send_message(m.chat.id, &fallback_html, &opts).await {
                Err(telegram::TelegramError::Api { code: 400, .. })
                    if fallback_html.contains("<tg-time") =>
                {
                    let stripped = bridge_core::strip_tg_time_tags(&fallback_html);
                    self.tg.send_message(m.chat.id, &stripped, &opts).await?
                }
                other => other?,
            };
            self.interactions
                .lock()
                .await
                .moment_displayed_kind
                .insert(scope(m), (sent.message_id, "text"));
            if let Some((prev_id, _)) = previous_msg
                && prev_id != sent.message_id
            {
                let _ = self.tg.delete_message(m.chat.id, prev_id).await;
            }
        }
        for eid in prev_extras {
            let _ = self.tg.delete_message(m.chat.id, eid).await;
        }
        Ok(String::new())
    }

    pub(crate) async fn moment_action(self: &Arc<Self>, cb: &TgCallbackQuery, data: &str) {
        let owner = cb.from.id;
        {
            let mut inter = self.interactions.lock().await;
            if !inter.moment_busy.insert(owner) {
                drop(inter);
                let en = self.is_en().await;
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Processing, please wait."
                        } else {
                            "正在处理，请稍候。"
                        }),
                        false,
                    )
                    .await;
                return;
            }
        }
        self.moment_action_inner(cb, data).await;
        self.interactions.lock().await.moment_busy.remove(&owner);
    }

    pub(super) async fn moment_action_inner(self: &Arc<Self>, cb: &TgCallbackQuery, data: &str) {
        let Some(m) = cb.message.as_ref() else {
            return;
        };
        let en = self.is_en().await;
        let wx_offline_msg = if en {
            "WeChat is not logged in"
        } else {
            "微信未登录"
        };
        let binding_changed_msg = if en {
            "Binding changed. Please run /moments again."
        } else {
            "原绑定已更改，请重新发送 /moments"
        };
        let lock = self.group_create_lock.read().await;
        let Some((code, operation)) = data.split_once(':') else {
            return;
        };
        if operation == "noop" {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        let target_wxid = if let Some(tok) = code.strip_prefix("dm_") {
            if m.chat.id != self.owner_id() {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en { "Not authorized" } else { "无权操作" }),
                        true,
                    )
                    .await;
                return;
            }
            let Some(wxid) = self
                .interactions
                .lock()
                .await
                .resolve_blacklist_target(tok)
            else {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Card expired. Please run /moments again."
                        } else {
                            "原卡片已过期，请重新发送 /moments"
                        }),
                        true,
                    )
                    .await;
                return;
            };
            wxid
        } else {
            let Ok(Some(binding)) = self
                .store
                .get_binding_by_tg(m.chat.id, m.message_thread_id)
                .await
            else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(binding_changed_msg), true)
                    .await;
                return;
            };
            if super::guard::toggle_key(&binding) != code || binding.is_room {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(binding_changed_msg), true)
                    .await;
                return;
            }
            binding.wxid
        };
        let prev_kind: &'static str = self
            .interactions
            .lock()
            .await
            .moment_displayed_kind
            .get(&scope(m))
            .filter(|(id, _)| *id == m.message_id)
            .map(|(_, k)| *k)
            .unwrap_or(if m.photo.is_some() { "photo" } else { "text" });
        let previous_msg = Some((m.message_id, prev_kind));
        let (action, cursor) = operation.split_once(':').unwrap_or((operation, ""));
        if action == "pic" {
            let Some(account) = self.active_wxid().await else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(wx_offline_msg), true)
                    .await;
                return;
            };
            let mut parts = cursor.splitn(3, ':');
            let is_local = parts.next() == Some("1");
            let cur_val = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let idx_val = parts.next().and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
            let display_name = self
                .store
                .get_contact(&target_wxid)
                .await
                .ok()
                .flatten()
                .map(|c| c.display_name().to_string())
                .filter(|s| !s.trim().is_empty());
            let display_name = match display_name {
                Some(n) => n,
                None => self
                    .store
                    .get_binding_by_wxid(&target_wxid)
                    .await
                    .ok()
                    .flatten()
                    .map(|b| b.title)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| target_wxid.clone()),
            };
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            let _ = Box::pin(self.show_moment(
                m,
                &account,
                &target_wxid,
                &display_name,
                is_local,
                cur_val,
                idx_val,
                Some((m.message_id, prev_kind)),
                true,
            ))
            .await;
            return;
        }
        if matches!(
            action,
            "cfg" | "clearask" | "clearconfirm" | "cfgon" | "cfgoff"
        ) {
            let Some(account) = self.active_wxid().await else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(wx_offline_msg), true)
                    .await;
                return;
            };
            let target = target_wxid.clone();
            let extra = self
                .interactions
                .lock()
                .await
                .moment_extra_ids
                .remove(&scope(m))
                .unwrap_or_default();
            for eid in extra {
                let _ = self.tg.delete_message(m.chat.id, eid).await;
            }
            let card_ref = m.card_ref(Some(cb.from.id));
            let compat = self.is_compat_mode(m.chat.id).await;
            let btn = |label: &str, op: &str| InlineButton::callback(label, format!("mom:{code}:{op}"));
            let friend_name = match self
                .store
                .get_contact(&target)
                .await
                .ok()
                .flatten()
                .map(|c| c.display_name().to_string())
                .filter(|s| !s.trim().is_empty())
            {
                Some(n) => n,
                None => self
                    .store
                    .get_binding_by_wxid(&target)
                    .await
                    .ok()
                    .flatten()
                    .map(|b| b.title)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| target.clone()),
            };
            if action == "cfgon" || action == "cfgoff" {
                let enable = action == "cfgon";
                let _ = self
                    .store
                    .set_kv(
                        &format!("moments-daily:{account}:{target}"),
                        if enable { "true" } else { "false" },
                    )
                    .await;
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if enable {
                            if en {
                                "Enabled daily Moments archiving for this friend"
                            } else {
                                "已开启该好友的每日图文归档"
                            }
                        } else if en {
                            "Disabled daily Moments archiving"
                        } else {
                            "已关闭每日图文归档"
                        }),
                        false,
                    )
                    .await;
            } else if action == "clearconfirm" {
                let job_key = format!("{account}:{target}");
                if self
                    .interactions
                    .lock()
                    .await
                    .moment_save_jobs
                    .contains(&job_key)
                {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Moments archiving is in progress. Please wait until it finishes before clearing."
                            } else {
                                "朋友圈正在归档，请完成后再清空。"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                let _ = self
                    .store
                    .set_kv(&format!("moments:{account}:{target}"), "{}")
                    .await;
                let _ = self
                    .store
                    .set_kv(&format!("moments-cursor:{account}:{target}"), "0")
                    .await;
                super::moment_photos::clear_images(&account, &target).await;
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Cleared local Moments archive"
                        } else {
                            "已清空本地朋友圈归档"
                        }),
                        false,
                    )
                    .await;
                // Fall through directly to settings screen (`v6:MomentsTelegram.ts:588`).
            } else if action == "clearask" {
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                let html = if en {
                    format!(
                        "Delete local archive for <b>{}</b>? This will not affect Moments on WeChat or messages already sent to Telegram.",
                        escape_html(&friend_name)
                    )
                } else {
                    format!(
                        "确定删除 <b>{}</b> 的本地归档？不会影响微信里的朋友圈，也不会删除已发送到 Telegram 的消息。",
                        escape_html(&friend_name)
                    )
                };
                let kb = InlineKeyboardMarkup::single_row(vec![
                    btn(
                        if en {
                            "🗑 Confirm Clear Archive"
                        } else {
                            "🗑 确认清空归档"
                        },
                        "clearconfirm",
                    )
                    .with_style("danger"),
                    btn(if en { "❌ Cancel" } else { "❌ 取消" }, "cfg"),
                ]);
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
                            protect_content: true,
                            disable_link_preview: Some(true),
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
                return;
            } else {
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            }
            let daily = self
                .store
                .get_kv(&format!("moments-daily:{account}:{target}"))
                .await
                .ok()
                .flatten()
                .as_deref()
                == Some("true");
            let archived_cnt = self
                .read_archive(&format!("moments:{account}:{target}"))
                .await
                .map(|m| m.len())
                .unwrap_or(0);
            let html = if en {
                format!(
                    "<b>{} · Moments Archive</b>\n\nDaily sync: <b>{}</b>\nLocal archive: <b>{archived_cnt}</b> post(s)\n\n<i>Checks at most once per day. Turning off will not delete saved posts.</i>",
                    escape_html(&friend_name),
                    if daily { "On" } else { "Off" }
                )
            } else {
                format!(
                    "<b>{} · 朋友圈保存</b>\n\n每日同步：<b>{}</b>\n本地归档：<b>{archived_cnt}</b> 条\n\n<i>每天最多检查一次。关闭不会删除已有内容。</i>",
                    escape_html(&friend_name),
                    if daily { "已开启" } else { "已关闭" }
                )
            };
            let has_checkpoint = self
                .store
                .get_kv(&format!("moments-cursor:{account}:{target}"))
                .await
                .ok()
                .flatten()
                .and_then(|s| s.parse::<u64>().ok())
                .is_some_and(|c| c > 0);
            let mut cfg_rows = vec![vec![btn(
                if has_checkpoint {
                    if en {
                        "▶️ Resume Unfinished Save"
                    } else {
                        "▶️ 继续上次未完成的保存"
                    }
                } else if en {
                    "💾 Save All Currently Visible Posts"
                } else {
                    "💾 立即保存当前可见的全部动态"
                },
                "save",
            )
            .with_style("primary")]];
            cfg_rows.push(vec![if daily {
                btn(
                    if en {
                        "⏹ Stop Daily Sync"
                    } else {
                        "⏹ 停止每日同步"
                    },
                    "cfgoff",
                )
                .with_style("danger")
            } else {
                btn(
                    if en {
                        "▶️ Enable Daily Sync"
                    } else {
                        "▶️ 开启每日同步"
                    },
                    "cfgon",
                )
                .with_style("primary")
            }]);
            cfg_rows.push(vec![
                btn(if en { "📦 Local Archive" } else { "📦 本地归档" }, "local"),
                btn(
                    if en {
                        "🌐 Online Moments"
                    } else {
                        "🌐 线上朋友圈"
                    },
                    "online",
                ),
            ]);
            if archived_cnt > 0 {
                cfg_rows.push(vec![
                    btn(
                        if en {
                            "🗑 Clear Archive…"
                        } else {
                            "🗑 清空此人归档…"
                        },
                        "clearask",
                    )
                    .with_style("danger"),
                ]);
            }
            let kb = InlineKeyboardMarkup { rows: cfg_rows };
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
                        protect_content: true,
                        disable_link_preview: Some(true),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            return;
        }
        let dm_prefix = if m.chat.id > 0 {
            format!("{target_wxid} ")
        } else {
            String::new()
        };
        if matches!(action, "on" | "off") {
            let reply = Box::pin(self.moments_command_inner(
                m,
                "/savemoments",
                &format!("{dm_prefix}{action}"),
                None,
            ))
            .await
            .unwrap_or_else(|e| e.to_string());
            let _ = self.tg.answer_callback_query(&cb.id, Some(&reply), false).await;
            if let Some((cur_local, cur_cursor)) =
                self.interactions.lock().await.moment_current.get(&scope(m)).copied()
            {
                let cur_arg = if cur_local {
                    if cur_cursor == 0 {
                        format!("{dm_prefix}local")
                    } else {
                        format!("{dm_prefix}local {cur_cursor}")
                    }
                } else if cur_cursor == 0 {
                    dm_prefix.trim().to_string()
                } else {
                    format!("{dm_prefix}{cur_cursor}")
                };
                let _ = Box::pin(self.moments_command_inner(m, "/moments", &cur_arg, previous_msg))
                    .await;
            }
            drop(lock);
            return;
        }
        let (cmd, arg) = match action {
            "save" => ("/savemoments", dm_prefix.trim().to_string()),
            "prev" => {
                let prev = self
                    .interactions
                    .lock()
                    .await
                    .moment_history
                    .get_mut(&scope(m))
                    .and_then(|h| h.pop());
                let Some((was_local, prev_cursor)) = prev else {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Already on the first post"
                            } else {
                                "已经是第一条了"
                            }),
                            false,
                        )
                        .await;
                    return;
                };
                let arg = if was_local {
                    if prev_cursor == 0 {
                        format!("{dm_prefix}local")
                    } else {
                        format!("{dm_prefix}local {prev_cursor}")
                    }
                } else if prev_cursor == 0 {
                    dm_prefix.trim().to_string()
                } else {
                    format!("{dm_prefix}{prev_cursor}")
                };
                ("/moments", arg)
            }
            "local" => {
                let mut inter = self.interactions.lock().await;
                if cursor.is_empty() {
                    inter.moment_history.remove(&scope(m));
                } else if let Some(prev_state) = inter.moment_current.get(&scope(m)).copied() {
                    let entry = inter.moment_history.entry(scope(m)).or_default();
                    if entry.len() < 100 {
                        entry.push(prev_state);
                    }
                }
                (
                    "/moments",
                    format!("{dm_prefix}local {cursor}").trim().to_owned(),
                )
            }
            "online" => {
                let mut inter = self.interactions.lock().await;
                if cursor.is_empty() {
                    inter.moment_history.remove(&scope(m));
                } else if let Some(prev_state) = inter.moment_current.get(&scope(m)).copied() {
                    let entry = inter.moment_history.entry(scope(m)).or_default();
                    if entry.len() < 100 {
                        entry.push(prev_state);
                    }
                }
                ("/moments", format!("{dm_prefix}{cursor}").trim().to_owned())
            }
            _ => return,
        };
        let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
        let pass_prev = if matches!(action, "local" | "online" | "prev") {
            previous_msg
        } else {
            None
        };
        let reply = Box::pin(self.moments_command_inner(m, cmd, &arg, pass_prev))
            .await
            .unwrap_or_else(|e| escape_html(&e.to_string()));
        if !reply.is_empty() {
            let _ = self
                .tg
                .send_message(
                    m.chat.id,
                    &reply,
                    &SendOptions {
                        protect_content: true,
                        ..reply_opts(m)
                    },
                )
                .await;
        }
        drop(lock);
    }

}

pub(super) fn legacy_scope(owner: i64, account: &str) -> String {
    serde_json::json!([owner, account]).to_string()
}

pub(super) fn legacy_post(row: &Value, target: &str) -> Option<(u64, Value, Vec<String>)> {
    let snapshot: Value = serde_json::from_str(row["post"].as_str()?).ok()?;
    let post = &snapshot["post"];
    if post["target"] != target {
        return None;
    }
    let id = post["id"].as_str()?.parse::<u64>().ok()?;
    if id == 0 || post["time"].as_i64()? <= 0 {
        return None;
    }
    let images: Vec<String> = serde_json::from_str(row["images"].as_str()?).ok()?;
    if images.len() > 9 || images.iter().map(|s| s.len()).sum::<usize>() > 12 * 1024 * 1024 {
        return None;
    }
    let value = serde_json::json!({
        "id":id,"text":post["text"],"time":post["time"],"comments":post["comments"],"likes":post["likes"],
        "photos":vec![Value::Null;images.len()]
    });
    Some((id, value, images))
}

pub(super) fn truncate_escaped_html_utf16(escaped: &str, max_utf16: usize) -> String {
    if escaped.encode_utf16().count() <= max_utf16 {
        return escaped.to_string();
    }
    let limit = max_utf16.saturating_sub(1);
    let mut used = 0usize;
    let mut cut = 0usize;
    for (idx, ch) in escaped.char_indices() {
        let w = ch.len_utf16();
        if used + w > limit {
            break;
        }
        used += w;
        cut = idx + ch.len_utf8();
    }
    let mut prefix = &escaped[..cut];
    if let Some(amp) = prefix.rfind('&')
        && !prefix[amp..].contains(';')
    {
        prefix = &prefix[..amp];
    }
    format!("{prefix}…")
}

pub(super) fn format_moment_html(
    post_title: &str,
    meta_html: &str,
    text: &str,
    stats: &str,
    notes: &[String],
    max_utf16: usize,
) -> String {
    let header = format!("<b>{}</b>\n{meta_html}", escape_html(post_title));
    let notes_html: String = notes
        .iter()
        .map(|n| format!("\n{}", escape_html(n)))
        .collect();
    let footer = format!("\n\n{}{notes_html}", escape_html(stats));
    if text.trim().is_empty() {
        return format!("{header}{footer}");
    }
    let overhead = bridge_core::visible_utf16_len(&header)
        + bridge_core::visible_utf16_len(&footer)
        + 4; // `\n\n` + `\n\n`
    let budget = max_utf16.saturating_sub(overhead);
    let escaped = truncate_escaped_html_utf16(&escape_html(text), budget);
    format!("{header}\n\n<blockquote>{escaped}</blockquote>{footer}")
}

#[cfg(test)]
mod archive_tests {
    use super::*;
    #[test]
    fn legacy_contact_scope_is_checked() {
        let p = serde_json::json!({"post":{"target":"test","id":"18446744073709551615","time":100,"text":"Hi"}});
        let row = serde_json::json!({"post":p.to_string(),"images":"[]"});
        assert_eq!(legacy_scope(42, "wx_a"), "[42,\"wx_a\"]");
        assert_eq!(legacy_post(&row, "test").unwrap().0, u64::MAX);
        assert!(legacy_post(&row, "other").is_none());
    }
}


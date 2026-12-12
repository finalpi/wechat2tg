use crate::bridge::Bridge;
use anyhow::{Context, Result, ensure};
use bridge_core::{Binding, escape_html};
use chrono::Utc;
use std::collections::HashSet;
use telegram::{SendOptions, TgMessage};

fn category(mode: &str, official: bool, room: bool, legacy: bool) -> Option<&'static str> {
    match mode {
        "unified" => Some("unified"),
        "categorized" if !official => Some(if room { "room" } else { "contact" }),
        _ if official && (legacy || matches!(mode, "categorized" | "official_only")) => {
            Some("official")
        }
        _ => None,
    }
}

impl Bridge {
    pub(crate) fn forum_for(&self, official: bool, room: bool, mode: &str) -> Option<&'static str> {
        category(&self.cfg.forum_mode(mode), official, room, false)
    }

    pub(crate) async fn change_forum_mode(&self, next: &str) -> Result<()> {
        ensure!(
            matches!(next, "off" | "official_only" | "categorized" | "unified"),
            "无效模式"
        );
        ensure!(
            self.cfg.forum_override.is_none(),
            "话题模式已由 FORUM_TOPICS_MODE 指定。"
        );
        ensure!(
            self.cfg.forum_mode(next) == next,
            "公众号话题已由环境配置开启。"
        );
        let mut locked = self.runtime_cfg.write().await;
        let mut config = locked.clone();
        config.forum_topics_mode = next.to_string();
        self.store
            .save_v6_bot_config(&config)
            .await
            .context("保存话题模式失败")?;
        *locked = config;
        Ok(())
    }

    pub(crate) async fn compatible_display(&self, chat: i64) -> bool {
        if let Ok(mode) = std::env::var("TELEGRAM_DISPLAY_MODE")
            && matches!(mode.as_str(), "compatible" | "enhanced")
        {
            return mode == "compatible";
        }
        let value = bridge_webui::display_policy(self.store.as_ref())
            .await
            .unwrap_or_default();
        value["chats"][chat.to_string()]
            .as_str()
            .filter(|v| *v != "inherit")
            .or_else(|| value["global"].as_str())
            == Some("compatible")
    }

    pub(crate) async fn new_topic(
        &self,
        category: &str,
        title: &str,
        wxid: &str,
    ) -> Result<(i64, i64)> {
        let key = format!("forum:{category}");
        let env_key = format!(
            "{}_FORUM_CHAT_ID",
            if category == "official" {
                "OFFICIAL_ACCOUNT".into()
            } else {
                category.to_uppercase()
            }
        );
        let mut chat = std::env::var(env_key)
            .ok()
            .and_then(|s| s.trim().parse::<i64>().ok())
            .filter(|n| *n < 0);
        if chat.is_none() && category == "unified" {
            chat = self.cfg.tg_forum_chat_id;
        }
        if chat.is_none() {
            chat = self.store.get_kv(&key).await?.and_then(|s| s.parse().ok());
        }
        if category == "official" && chat.is_none() {
            chat = self.store.get_official_forum_chat_id().await?;
        }
        if let Some(user) = &self.user_mtproto
            && user.is_authorized().await
        {
            let id = if let Some(id) = chat {
                id
            } else {
                let name = match category {
                    "contact" => "WeChat 好友",
                    "room" => "WeChat 群聊",
                    "official" => "WeChat 公众号",
                    _ => "WeChat",
                };
                let id = user
                    .create_official_forum(name, self.bot_id, self.bot_username.as_deref())
                    .await?;
                self.store.set_kv(&key, &id.to_string()).await?;
                if category == "official" {
                    self.store.save_official_forum_chat_id(id).await?;
                }
                id
            };
            return self.provision_topic(id, title, wxid, Some(user)).await;
        }
        let id = chat.context("请先登录 Telegram 个人账号或指定话题群")?;
        self.provision_topic(id, title, wxid, None).await
    }

    async fn provision_topic(
        &self,
        chat: i64,
        title: &str,
        wxid: &str,
        user: Option<&telegram_mtproto::UserMtprotoClient>,
    ) -> Result<(i64, i64)> {
        let account = self.active_wxid().await.context("微信未登录")?;
        let key = format!("topic-intent:{account}:{chat}:{wxid}");
        let existing = self.store.get_kv(&key).await?;
        if let Some(ready) = existing.as_deref().and_then(|s| s.strip_prefix("ready:")) {
            let topic = ready.parse::<i64>()?;
            let current = self.store.get_binding_by_tg(chat, Some(topic)).await?;
            ensure!(
                current.is_none_or(|b| b.wxid == wxid),
                "原话题已被其他会话占用"
            );
            return Ok((chat, topic));
        }
        let result = if let Some(user) = user {
            let random_id = if let Some(raw) = existing {
                raw.strip_prefix("processing:")
                    .context("旧话题创建结果未知，请先检查 Telegram 并手动绑定。")?
                    .parse::<i64>()?
            } else {
                let random_id = (uuid::Uuid::new_v4().as_u128() as i64) | 1;
                self.store
                    .set_kv(&key, &format!("processing:{random_id}"))
                    .await?;
                random_id
            };
            i64::from(user.create_topic_with_id(chat, title, random_id).await?)
        } else {
            ensure!(
                existing.is_none(),
                "话题创建结果未知，请先检查 Telegram 并手动绑定。"
            );
            self.store.set_kv(&key, "checking").await?;
            self.tg
                .create_forum_topic(chat, title)
                .await?
                .message_thread_id
        };
        self.store.set_kv(&key, &format!("ready:{result}")).await?;
        Ok((chat, result))
    }

    pub(crate) async fn unbind_chat(
        &self,
        msg: &TgMessage,
        delete: bool,
    ) -> Result<Option<String>> {
        let _guard = self.group_create_lock.write().await;
        let en = self.runtime_cfg.read().await.language.starts_with("en");
        let id = msg.chat.id;
        ensure!(
            id < 0,
            if en {
                "Only supported in group chats"
            } else {
                "仅支持群组中使用"
            }
        );
        let current = self
            .store
            .get_binding_by_tg(id, msg.message_thread_id)
            .await?
            .context(if en {
                "This group is not bound yet"
            } else {
                "该群组暂未绑定"
            })?;
        let remove_topic = delete && msg.message_thread_id.is_some();
        let remove_group = delete && msg.message_thread_id.is_none();
        if remove_group {
            ensure!(
                msg.chat.is_forum != Some(true)
                    && !self
                        .store
                        .list_bindings()
                        .await?
                        .iter()
                        .any(|b| b.tg_chat_id == id && b.tg_topic_id.is_some()),
                if en {
                    "Cannot delete a shared Forum Topics group. Use /official or run inside a specific topic."
                } else {
                    "公众号/共享话题群不支持整群解绑或解散，请在具体话题内操作或在私聊中使用 /official。"
                }
            );
            let login_hint = if en {
                "Please log in to your Telegram user account first."
            } else {
                "请先登录 Telegram 个人账号"
            };
            let user = self.user_mtproto.as_ref().context(login_hint)?;
            ensure!(user.is_authorized().await, "{login_hint}");
            user.delete_or_quit_group(id).await?;
        }
        ensure!(
            self.store.delete_binding(&current.wxid).await?,
            if en {
                "Binding changed, please refresh"
            } else {
                "绑定已变化，请刷新"
            }
        );
        self.forget_route(&current).await;
        if remove_topic
            && let Some(tid) = msg.message_thread_id
        {
            let _ = self.tg.delete_forum_topic(id, tid).await;
            return Ok(None);
        }
        Ok((!remove_group).then(|| {
            if en {
                "Unbound successfully".to_string()
            } else {
                "解绑成功".to_string()
            }
        }))
    }

    pub(crate) async fn switch_route(
        &self,
        msg: &TgMessage,
        fold: bool,
        arg: &str,
    ) -> Result<String> {
        let _guard = self.group_create_lock.write().await;
        let current = self
            .store
            .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
            .await?
            .context("请在已绑定的会话中使用")?;
        ensure!(
            arg.is_empty() || arg == "sync",
            "不带参数仅切换会话，附加 sync 同步已保存历史"
        );
        if current.tg_topic_id.is_some() == fold && arg == "sync" {
            drop(_guard);
            return self.report_history(&current).await;
        }
        ensure!(
            current.tg_topic_id.is_none() == fold,
            "请在独立群使用 /fold，在话题使用 /popout"
        );
        let next = self.move_route(current, fold).await?;
        drop(_guard);
        let mut report = format!(
            "已切换到 <code>{}</code>，原聊天记录保留。",
            next.tg_chat_id
        );
        if arg == "sync" {
            match self.report_history(&next).await {
                Ok(text) => report.push_str(&text),
                Err(err) => report.push_str(&format!(
                    "历史同步中断：{}。可在目标聊天再次发送原命令续传。",
                    escape_html(&err.to_string())
                )),
            }
        }
        Ok(report)
    }

    async fn move_route(&self, old: Binding, fold: bool) -> Result<Binding> {
        let mode = self
            .cfg
            .forum_mode(&self.runtime_cfg.read().await.forum_topics_mode);
        let official = self
            .store
            .get_contact(&old.wxid)
            .await?
            .and_then(|c| bridge_core::is_official_verify_flag(c.verify_flag))
            == Some(true);
        let to = if fold {
            self.forum_for(official, old.is_room, &mode)
                .context("请先通过 /forum 开启适用的话题模式")?
        } else {
            "standalone"
        };
        let slot = format!("route:{to}:{}", old.wxid);
        let mut next = old.clone();
        let previous = self
            .store
            .get_kv(&slot)
            .await?
            .and_then(|s| serde_json::from_str::<Binding>(&s).ok());
        if let Some(prev) =
            previous.filter(|p| p.wxid == old.wxid && p.tg_topic_id.is_some() == fold)
        {
            ensure!(
                self.store
                    .get_binding_by_tg(prev.tg_chat_id, prev.tg_topic_id)
                    .await?
                    .is_none(),
                "原会话已被其他绑定占用"
            );
            next.tg_chat_id = prev.tg_chat_id;
            next.tg_topic_id = prev.tg_topic_id;
            if !fold && let Some(user) = &self.user_mtproto {
                user.archive_chats(&[prev.tg_chat_id], false).await?;
            }
        } else if fold {
            let (chat, topic) = self.new_topic(to, &old.title, &old.wxid).await?;
            next.tg_chat_id = chat;
            next.tg_topic_id = Some(topic);
        } else {
            let user = self
                .user_mtproto
                .as_ref()
                .context("请先登录 Telegram 个人账号")?;
            ensure!(user.is_authorized().await, "请先登录 Telegram 个人账号");
            next.tg_chat_id = user
                .create_bound_group(
                    &old.title,
                    self.cfg.tg_owner_id,
                    self.bot_id,
                    self.bot_username.as_deref(),
                )
                .await?;
            next.tg_topic_id = None;
            next.avatar_hash.clear();
            if self.cfg.auto_organize_folder {
                let _ = user.add_chat_to_folder(next.tg_chat_id).await;
            }
        }
        let from = if old.tg_topic_id.is_none() {
            "standalone".to_string()
        } else {
            self.store
                .get_kv(&format!("active-topic:{}", old.wxid))
                .await?
                .unwrap_or_else(|| {
                    self.forum_for(official, old.is_room, &mode)
                        .unwrap_or("unified")
                        .to_owned()
                })
        };
        self.store
            .set_kv(
                &format!("route:{from}:{}", old.wxid),
                &serde_json::to_string(&old)?,
            )
            .await?;
        if fold {
            self.store
                .set_kv(&format!("active-topic:{}", old.wxid), to)
                .await?;
        }
        next.updated_at = Utc::now().timestamp();
        let opts = SendOptions {
            topic_id: next.tg_topic_id,
            ..Default::default()
        };
        self.tg
            .send_message(
                next.tg_chat_id,
                &format!("正在切换会话 <b>{}</b>", escape_html(&next.title)),
                &opts,
            )
            .await?;
        self.bind_route(&next).await?;
        if old.tg_topic_id.is_none()
            && fold
            && let Some(user) = &self.user_mtproto
        {
            let _ = user.archive_chats(&[old.tg_chat_id], true).await;
        }
        Ok(next)
    }

    /// An explicit private command is required before changing any existing chat.
    pub(crate) async fn migrate_routes(&self, msg: &TgMessage, arg: &str) -> Result<String> {
        ensure!(
            msg.chat.kind == "private" && msg.chat.id == self.cfg.tg_owner_id,
            "请在主人私聊中执行批量迁移"
        );
        let mode = self
            .cfg
            .forum_mode(&self.runtime_cfg.read().await.forum_topics_mode);
        let (arg, approval) = arg
            .split_once('#')
            .map_or((arg, None), |(a, b)| (a, Some(b)));
        let (apply, sync) = match arg {
            "migrate" => (false, false),
            "migrate confirm" => (true, false),
            "migrate confirm sync" => (true, true),
            _ => anyhow::bail!("用 /forum migrate 预览后再确认"),
        };
        let account = self.active_wxid().await.context("微信未登录")?;
        let mut changes = Vec::new();
        let mut history = Vec::new();
        let mut unknown = 0;
        for b in self.store.list_bindings().await? {
            let flag = if b.is_room || b.wxid.ends_with("@openim") {
                Some(false)
            } else {
                self.store
                    .get_contact(&b.wxid)
                    .await?
                    .and_then(|c| bridge_core::is_official_verify_flag(c.verify_flag))
            };
            if flag.is_none() && mode != "unified" && mode != "off" {
                unknown += 1;
                continue;
            }
            let to = self.forum_for(flag.unwrap_or(false), b.is_room, &mode);
            let active = self
                .store
                .get_kv(&format!("active-topic:{}", b.wxid))
                .await?;
            let same = if b.tg_topic_id.is_none() {
                to.is_none()
            } else {
                to.is_some()
                    && (active.as_deref() == to
                        || active.is_none()
                            && self
                                .store
                                .get_kv(&format!("forum:{}", to.unwrap_or_default()))
                                .await?
                                .as_deref()
                                == Some(&b.tg_chat_id.to_string()))
            };
            if same {
                if sync && self.store.get_kv(&Self::history_key(&b)).await?.is_some() {
                    history.push(b);
                }
            } else {
                changes.push((b, to.is_some()));
            }
        }
        let mut ids = changes
            .iter()
            .map(|(b, fold)| (b.wxid.clone(), b.tg_chat_id, b.tg_topic_id, *fold))
            .collect::<Vec<_>>();
        ids.sort_unstable();
        use sha2::{Digest, Sha256};
        let mark = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(&account, msg.chat.id, &mode, ids))?)
        );
        if let Some(key) = approval {
            let context = self.interactions.lock().await.forum_preview.take();
            ensure!(
                context.is_some_and(|(token, checksum, when)| token == key
                    && checksum == mark
                    && when.elapsed() < std::time::Duration::from_secs(900)),
                "迁移预览已过期或绑定已变化，请重新预览。"
            );
        }
        if !apply {
            let token = uuid::Uuid::new_v4().simple().to_string();
            self.interactions.lock().await.forum_preview =
                Some((token, mark, std::time::Instant::now()));
            return Ok(format!(
                "按当前模式 <code>{}</code> 预计调整 {} 条绑定，跳过未分类 {} 条。将收起原群并保留记录。仅切换请发 <code>/forum migrate confirm</code>，同时迁移可用历史请发 <code>/forum migrate confirm sync</code>。",
                escape_html(&mode),
                changes.len(),
                unknown
            ));
        }
        let mut count = 0;
        let mut copied = 0;
        let mut failed = 0;
        for (b, fold) in changes {
            let _guard = self.group_create_lock.write().await;
            ensure!(
                self.active_wxid().await.as_deref() == Some(&account)
                    && self
                        .cfg
                        .forum_mode(&self.runtime_cfg.read().await.forum_topics_mode)
                        == mode,
                "登录或模式已改变，已中止"
            );
            if !self.bound_id_matches(&b).await {
                failed += 1;
                continue;
            }
            match self.move_route(b, fold).await {
                Ok(next) => {
                    count += 1;
                    if sync {
                        history.push(next);
                    }
                }
                Err(_) => {
                    failed += 1;
                    break;
                }
            }
        }
        for b in history {
            if self.copy_history(&b).await.is_ok() {
                copied += 1;
            } else {
                failed += 1;
            }
        }
        Ok(format!(
            "已切换 {count} 个会话，完成 {copied} 个历史同步，跳过未分类 {unknown} 条，失败 {failed} 个。可重新预览剩余任务。"
        ))
    }

    async fn bound_id_matches(&self, b: &Binding) -> bool {
        matches!(self.store.get_binding_by_tg(b.tg_chat_id,b.tg_topic_id).await, Ok(Some(current)) if current.wxid==b.wxid)
    }
    fn history_key(b: &Binding) -> String {
        format!(
            "route-history-v2:{}:{}:{:?}",
            b.wxid, b.tg_chat_id, b.tg_topic_id
        )
    }
    async fn report_history(&self, b: &Binding) -> Result<String> {
        let (n, skipped) = self.copy_history(b).await?;
        Ok(format!(
            "已同步 {n} 条，略过已撤回、未确认或无可用内容的 {skipped} 条。"
        ))
    }
    async fn copy_history(&self, b: &Binding) -> Result<(usize, usize)> {
        static JOB: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _job = JOB.lock().await;
        let account = self.active_wxid().await.context("请先登录微信")?;
        let key = Self::history_key(b);
        let mut last = self
            .store
            .get_kv(&key)
            .await?
            .map(|v| v.parse::<i64>())
            .transpose()?
            .unwrap_or(0);
        let until = self.store.latest_inbox_id().await?;
        let opts = SendOptions {
            topic_id: b.tg_topic_id,
            ..Default::default()
        };
        self.store.set_kv(&key, &last.to_string()).await?;
        let mut copied = 0;
        let mut skipped = 0;
        while last < until {
            let rows = self.store.inbox_next(&b.wxid, last, 100).await?;
            if rows.is_empty() {
                break;
            }
            for m in rows {
                if m.id > until {
                    return Ok((copied, skipped));
                }
                ensure!(m.id > last && m.wxid == b.wxid, "历史游标异常");
                let _guard = self.group_create_lock.read().await;
                ensure!(
                    self.active_wxid().await.as_deref() == Some(&account)
                        && self.bound_id_matches(b).await,
                    "会话已改变"
                );
                let mut sent = false;
                if m.hidden == 0
                    && m.revoke_status.as_deref() != Some("revoked")
                    && !matches!(m.status.as_str(), "failed" | "sending" | "unknown")
                {
                    let source = match m
                        .remote_id
                        .as_deref()
                        .filter(|s| !s.is_empty() && *s != "0")
                    {
                        Some(id) => self
                            .store
                            .find_link_by_wx_msg_id(id)
                            .await?
                            .filter(|l| l.wx_conversation_id == b.wxid && l.tg_message_id > 0),
                        None => None,
                    };
                    if let Some(ref link) = source {
                        if link.tg_chat_id != b.tg_chat_id || link.tg_topic_id != b.tg_topic_id {
                            let receipt = format!("{key}:{}:copy", m.id);
                            match self.history_part(&receipt, b, Some(link), "", &opts).await {
                                Ok(ok) => sent = ok,
                                Err(e) => return Err(e),
                            }
                        } else {
                            last = m.id;
                            self.store.set_kv(&key, &last.to_string()).await?;
                            continue;
                        }
                    }
                    if !sent && !m.body.trim().is_empty() {
                        let text = format!(
                            "{} · {}",
                            m.sender_name.as_deref().unwrap_or("历史"),
                            m.body
                        );
                        for (idx, part) in text.chars().collect::<Vec<_>>().chunks(1800).enumerate()
                        {
                            let receipt = format!("{key}:{}:text:{idx}", m.id);
                            self.history_part(
                                &receipt,
                                b,
                                None,
                                &escape_html(&part.iter().collect::<String>()),
                                &opts,
                            )
                            .await?;
                        }
                        sent = true;
                    }
                }
                if sent {
                    copied += 1;
                } else {
                    skipped += 1;
                }
                last = m.id;
                self.store.set_kv(&key, &last.to_string()).await?;
            }
        }
        Ok((copied, skipped))
    }

    /// Persist intent before any remote copy. An indeterminate network result
    /// requires reconciliation and must not be retried on a later run.
    async fn history_part(
        &self,
        key: &str,
        b: &Binding,
        link: Option<&bridge_core::MessageLink>,
        body: &str,
        opts: &SendOptions,
    ) -> Result<bool> {
        match self.store.get_kv(key).await?.as_deref() {
            Some("unknown") => anyhow::bail!("有上一笔未确认的复制，已停止自动重发"),
            Some("missing") => return Ok(false),
            Some("retry") | None => (),
            Some(_) => return Ok(true),
        }
        self.store.set_kv(key, "unknown").await?;
        let result = if let Some(src) = link {
            self.tg
                .copy_history_message(
                    src.tg_chat_id,
                    src.tg_message_id,
                    b.tg_chat_id,
                    b.tg_topic_id,
                )
                .await
        } else {
            self.tg
                .send_message(b.tg_chat_id, body, opts)
                .await
                .map(|m| m.message_id)
        };
        match result {
            Ok(id) => {
                self.store.set_kv(key, &id.to_string()).await?;
                Ok(true)
            }
            Err(telegram::TelegramError::Api {
                code: 400,
                description,
            }) if link.is_some() && description.to_lowercase().contains("not found") => {
                self.store.set_kv(key, "missing").await?;
                Ok(false)
            }
            Err(
                e @ (telegram::TelegramError::Api {
                    code: 400..=499, ..
                }
                | telegram::TelegramError::RateLimited { .. }),
            ) => {
                self.store.set_kv(key, "retry").await?;
                Err(e.into())
            }
            Err(e) => Err(e.into()),
        }
    }
    pub(crate) async fn orphan_groups(&self, msg: &TgMessage, arg: &str) -> Result<String> {
        ensure!(
            msg.chat.kind == "private" && msg.chat.id == self.cfg.tg_owner_id,
            "请在主人私聊中使用 /orphans"
        );
        let user = self
            .user_mtproto
            .as_ref()
            .context("需要登录 Telegram 个人账号")?;
        ensure!(
            user.self_user_id().await == Some(self.cfg.tg_owner_id),
            "请登录主人账号"
        );
        let _guard = self.group_create_lock.write().await;
        let mut protected = self
            .store
            .protected_group_ids()
            .await?
            .into_iter()
            .collect::<HashSet<_>>();
        protected.extend(
            self.store
                .list_bindings()
                .await?
                .into_iter()
                .map(|b| b.tg_chat_id),
        );
        let (action, choice, offset) = if arg.is_empty() {
            ("", None, 0)
        } else {
            let (op, v) = arg
                .split_once(' ')
                .context("使用 /orphans 查看可处理的群")?;
            match op {
                "page" => (op, None, v.parse::<usize>()?),
                "archive" | "confirm" => (op, Some(v.parse::<i64>()?), 0),
                _ => anyhow::bail!("使用 /orphans 查看当前未绑定群"),
            }
        };
        let mut rows = vec![];
        let mut index = 0;
        for (id, archived, title) in user.orphan_dialogs().await? {
            if id >= 0
                || id <= -1_000_000_000_000
                || protected.contains(&id)
                || choice.is_some_and(|n| n != id)
            {
                continue;
            }
            let Ok((ids, creator)) = user.basic_participants(id).await else {
                continue;
            };
            if ids.len() != 2 || !ids.contains(&self.bot_id) || !ids.contains(&self.cfg.tg_owner_id)
            {
                continue;
            }
            if choice == Some(id) {
                ensure!(
                    !self.store.protected_group_ids().await?.contains(&id)
                        && self.store.get_binding_by_tg(id, None).await?.is_none(),
                    "该群需保留"
                );
                if action == "archive" {
                    user.archive_chats(&[id], true).await?;
                    return Ok(format!("已归档 {id}，聊天记录保留。"));
                }
                ensure!(creator == Some(self.cfg.tg_owner_id), "仅能删除你创建的群");
                user.delete_or_quit_group(id).await?;
                return Ok(format!("已删除未绑定双人群 {id}。"));
            }
            index += 1;
            if index <= offset {
                continue;
            }
            if rows.len() >= 12 {
                rows.push(format!("下一页 <code>/orphans page {}</code>", index - 1));
                break;
            }
            let mut text = format!(
                "{} · <code>{id}</code> · {}",
                escape_html(&title.chars().take(48).collect::<String>()),
                if archived { "已归档" } else { "主列表" }
            );
            if !archived {
                text += &format!("\n仅归档 <code>/orphans archive {id}</code>");
            }
            if creator == Some(self.cfg.tg_owner_id) {
                text += &format!("\n永久删除 <code>/orphans confirm {id}</code>");
            }
            rows.push(text);
        }
        if rows.is_empty() {
            return Ok("未找到符合条件的未绑定双人群。".into());
        }
        Ok(format!(
            "仅列出你和机器人的双人群。已排除回迁目标。删除将永久丢失聊天记录，请先核对。\n\n{}",
            rows.join("\n\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn forum_modes() {
        for (official, room, expected) in [
            (true, false, "official"),
            (false, true, "room"),
            (false, false, "contact"),
        ] {
            assert_eq!(category("off", official, room, false), None);
            assert_eq!(
                category("official_only", official, room, false),
                official.then_some("official")
            );
            assert_eq!(
                category("categorized", official, room, false),
                Some(expected)
            );
            assert_eq!(category("unified", official, room, false), Some("unified"));
        }
    }
}

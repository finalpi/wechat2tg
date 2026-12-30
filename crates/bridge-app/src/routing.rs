use crate::bridge::Bridge;
use anyhow::{Context, Result, ensure};
use bridge_core::{Binding, escape_html};
use chrono::Utc;
use std::collections::HashSet;
use telegram::{SendOptions, TgMessage};
use tracing::warn;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DisplayMode {
    Auto,
    Compatible,
    Enhanced,
}

impl DisplayMode {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "compatible" => Some(Self::Compatible),
            "enhanced" => Some(Self::Enhanced),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Compatible => "compatible",
            Self::Enhanced => "enhanced",
        }
    }
}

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
        let en = self.is_en().await;
        ensure!(
            matches!(next, "off" | "official_only" | "categorized" | "unified"),
            if en { "Invalid mode" } else { "无效模式" }
        );
        ensure!(
            self.cfg.forum_override.is_none(),
            if en {
                "Topic mode is locked by FORUM_TOPICS_MODE."
            } else {
                "话题模式已由 FORUM_TOPICS_MODE 指定。"
            }
        );
        ensure!(
            self.cfg.forum_mode(next) == next,
            if en {
                "Official account topics are enabled by environment configuration."
            } else {
                "公众号话题已由环境配置开启。"
            }
        );
        let mut locked = self.runtime_cfg.write().await;
        let mut config = locked.clone();
        config.forum_topics_mode = next.to_string();
        self.store
            .save_v6_bot_config(&config)
            .await
            .context(if en {
                "Failed to save topic mode"
            } else {
                "保存话题模式失败"
            })?;
        *locked = config;
        Ok(())
    }

    pub(crate) async fn resolve_display_mode(&self, chat: i64) -> DisplayMode {
        let value = bridge_webui::display_policy(self.store.as_ref())
            .await
            .unwrap_or_default();
        // Priority matches Node `v6:TelegramDisplayPolicy.ts`:
        // per-chat override > startup env `TELEGRAM_DISPLAY_MODE`
        // > DB `display_policy["global"]` (`/display`) > WebUI saved `TELEGRAM_DISPLAY_MODE` > Auto.
        if let Some(chat_mode) = value["chats"][chat.to_string()]
            .as_str()
            .and_then(DisplayMode::parse)
        {
            return chat_mode;
        }
        if let Ok(env_mode) = std::env::var("TELEGRAM_DISPLAY_MODE")
            && let Some(mode) = DisplayMode::parse(&env_mode)
        {
            return mode;
        }
        if let Some(global_mode) = value["global"].as_str().and_then(DisplayMode::parse) {
            return global_mode;
        }
        if let Some(mode) = bridge_webui::v6_setting(self.store.as_ref(), "TELEGRAM_DISPLAY_MODE")
            .await
            .ok()
            .flatten()
            .and_then(|s| DisplayMode::parse(&s))
        {
            return mode;
        }
        DisplayMode::Auto
    }

    pub(crate) async fn compatible_display(&self, chat: i64) -> bool {
        self.resolve_display_mode(chat).await == DisplayMode::Compatible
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
        let configured_raw = bridge_webui::v6_setting(self.store.as_ref(), &env_key)
            .await
            .ok()
            .flatten()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let configured_chat = if let Some(ref raw) = configured_raw {
            let parsed = raw
                .parse::<i64>()
                .ok()
                .filter(|n| *n < 0)
                .with_context(|| {
                    format!("{env_key} must be a supergroup Bot API chat ID (-100…)")
                })?;
            if category == "official" {
                ensure!(
                    raw.starts_with("-100"),
                    "OFFICIAL_ACCOUNT_FORUM_CHAT_ID must be a supergroup Bot API chat ID (-100…)"
                );
            }
            Some(parsed)
        } else if category == "unified" {
            self.cfg.tg_forum_chat_id
        } else {
            None
        };
        let mut stored_chat = self.store.get_kv(&key).await?.and_then(|s| s.parse::<i64>().ok());
        if category == "official" && stored_chat.is_none() {
            stored_chat = self.store.get_official_forum_chat_id().await?;
        }
        if let (Some(cfg_id), Some(existing_id)) = (configured_chat, stored_chat)
            && cfg_id != existing_id
        {
            anyhow::bail!(
                "{env_key} conflicts with the established forum ({existing_id}); no state was reset"
            );
        }
        let chat = configured_chat.or(stored_chat);
        let creating_key = format!("forum-creating:{category}");
        if let Some(user) = &self.user_mtproto
            && user.is_authorized().await
        {
            let mut forum_id = if let Some(id) = chat {
                let _ = self.store.set_kv(&creating_key, "").await;
                if stored_chat != Some(id) {
                    let _ = self.store.set_kv(&key, &id.to_string()).await;
                    if category == "official" {
                        let _ = self.store.save_official_forum_chat_id(id).await;
                    }
                }
                match user
                    .ensure_forum_ready(id, self.bot_id, self.bot_username.as_deref())
                    .await
                {
                    Ok(()) => {
                        // Also verify Bot API still sees this forum (catches deleted/kicked forums).
                        if let Err(err) = self.tg.get_chat(id).await
                            && is_deleted_forum_err(&err.to_string())
                            && configured_chat.is_none()
                        {
                            warn!(category, chat_id = id, %err, "stored forum unreachable via Bot API; clearing for recreate");
                            let _ = self.store.set_kv(&key, "").await;
                            if category == "official" {
                                let _ = self.store.save_official_forum_chat_id(0).await;
                            }
                            None
                        } else {
                            Some(id)
                        }
                    }
                    Err(err) if is_deleted_forum_err(&err.to_string()) && configured_chat.is_none() => {
                        warn!(category, chat_id = id, %err, "stored forum deleted/inaccessible; clearing for recreate");
                        let _ = self.store.set_kv(&key, "").await;
                        if category == "official" {
                            let _ = self.store.save_official_forum_chat_id(0).await;
                        }
                        None
                    }
                    Err(err) => {
                        warn!(category, chat_id = id, %err, "ensure_forum_ready failed; attempting topic anyway");
                        Some(id)
                    }
                }
            } else {
                None
            };
            if forum_id.is_none() {
                if category == "official"
                    && self
                        .store
                        .get_kv(&creating_key)
                        .await?
                        .as_deref()
                        .is_some_and(|v| !v.trim().is_empty())
                {
                    anyhow::bail!(
                        "Previous {category} forum creation did not confirm; inspect Telegram groups and set {env_key} to recover without creating a duplicate forum."
                    );
                }
                self.store.set_kv(&creating_key, "creating").await?;
                let name = match category {
                    "contact" => "WeChat Contacts",
                    "room" => "WeChat Groups",
                    "official" => "WeChat Official Accounts",
                    _ => "WeChat",
                };
                match user
                    .create_official_forum_with_folder(
                        name,
                        self.bot_id,
                        self.bot_username.as_deref(),
                        self.cfg.auto_organize_folder,
                    )
                    .await
                {
                    Ok(id) => {
                        self.store.set_kv(&key, &id.to_string()).await?;
                        if category == "official" {
                            self.store.save_official_forum_chat_id(id).await?;
                        }
                        let _ = self.store.set_kv(&creating_key, "").await;
                        forum_id = Some(id);
                    }
                    Err(err) => {
                        // Only Official Account forum fails closed (`v6:OfficialAccountForumService.ts:156-178`);
                        // clear transient creating lock for contact/room/unified forums (`ChatForumService.ts:486-492`).
                        if category != "official" {
                            let _ = self.store.set_kv(&creating_key, "").await;
                        }
                        return Err(err);
                    }
                }
            }
            let en = self.is_en().await;
            let id = forum_id.context("failed to resolve forum chat id")?;
            match self.provision_topic(id, title, wxid, Some(user)).await {
                Ok(pair) => return Ok(pair),
                Err(err) if is_deleted_forum_err(&err.to_string()) && configured_chat.is_none() => {
                    warn!(category, chat_id = id, %err, "forum deleted during topic creation; rebuilding once");
                    let creating_val = self
                        .store
                        .get_kv(&creating_key)
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    ensure!(
                        creating_val.is_empty(),
                        if en {
                            "Previous forum creation is still unconfirmed; please check your Telegram group list or configure a fixed forum chat ID."
                        } else {
                            "话题群上次创建结果待确认，请先检查 Telegram 群列表或配置固定话题群 ID"
                        }
                    );
                    let _ = self.store.set_kv(&key, "").await;
                    if category == "official" {
                        let _ = self.store.save_official_forum_chat_id(0).await;
                    }
                    self.store.set_kv(&creating_key, "creating").await?;
                    let name = match category {
                        "contact" => "WeChat Contacts",
                        "room" => "WeChat Groups",
                        "official" => "WeChat Official Accounts",
                        _ => "WeChat",
                    };
                    let rebuilt = match user
                        .create_official_forum_with_folder(
                            name,
                            self.bot_id,
                            self.bot_username.as_deref(),
                            self.cfg.auto_organize_folder,
                        )
                        .await
                    {
                        Ok(new_id) => new_id,
                        Err(e) => {
                            if category != "official" {
                                let _ = self.store.set_kv(&creating_key, "").await;
                            }
                            return Err(e);
                        }
                    };
                    self.store.set_kv(&key, &rebuilt.to_string()).await?;
                    if category == "official" {
                        self.store.save_official_forum_chat_id(rebuilt).await?;
                    }
                    let _ = self.store.set_kv(&creating_key, "").await;
                    return self.provision_topic(rebuilt, title, wxid, Some(user)).await;
                }
                Err(err) => return Err(err),
            }
        }
        let en = self.is_en().await;
        let id = chat.context(if en {
            "Please log in to your Telegram user account or configure a forum chat ID first."
        } else {
            "请先登录 Telegram 个人账号或指定话题群"
        })?;
        let _ = self.store.set_kv(&creating_key, "").await;
        self.provision_topic(id, title, wxid, None).await
    }

    async fn provision_topic(
        &self,
        chat: i64,
        title: &str,
        wxid: &str,
        user: Option<&telegram_mtproto::UserMtprotoClient>,
    ) -> Result<(i64, i64)> {
        let en = self.is_en().await;
        let account = self.active_wxid().await.context(if en {
            "WeChat is not logged in"
        } else {
            "微信未登录"
        })?;
        let key = format!("topic-intent:{account}:{chat}:{wxid}");
        let existing = self
            .store
            .get_kv(&key)
            .await?
            .filter(|s| !s.trim().is_empty());
        if let Some(ready) = existing.as_deref().and_then(|s| s.strip_prefix("ready:")) {
            let topic = ready.parse::<i64>()?;
            let current = self.store.get_binding_by_tg(chat, Some(topic)).await?;
            ensure!(
                current.is_none_or(|b| b.wxid == wxid),
                if en {
                    "The original topic is already occupied by another chat"
                } else {
                    "原话题已被其他会话占用"
                }
            );
            return Ok((chat, topic));
        }
        let result = if let Some(user) = user {
            let random_id = if let Some(raw) = existing {
                raw.strip_prefix("processing:")
                    .context(if en {
                        "Previous topic creation result is unknown; please check Telegram and bind manually."
                    } else {
                        "旧话题创建结果未知，请先检查 Telegram 并手动绑定。"
                    })?
                    .parse::<i64>()?
            } else {
                let random_id = (uuid::Uuid::new_v4().as_u128() as i64) | 1;
                self.store
                    .set_kv(&key, &format!("processing:{random_id}"))
                    .await?;
                random_id
            };
            match user.create_topic_with_id(chat, title, random_id).await {
                Ok(tid) => i64::from(tid),
                Err(err) => {
                    if is_deleted_forum_err(&err.to_string()) {
                        let _ = self.store.set_kv(&key, "").await;
                    }
                    return Err(err);
                }
            }
        } else {
            ensure!(
                existing.is_none(),
                if en {
                    "Topic creation result is unknown; please check Telegram and bind manually."
                } else {
                    "话题创建结果未知，请先检查 Telegram 并手动绑定。"
                }
            );
            self.store.set_kv(&key, "checking").await?;
            match self.tg.create_forum_topic(chat, title).await {
                Ok(t) => t.message_thread_id,
                Err(err) => {
                    if is_deleted_forum_err(&err.to_string()) {
                        let _ = self.store.set_kv(&key, "").await;
                    }
                    return Err(err.into());
                }
            }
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
                "Only supported in groups"
            } else {
                "仅支持群组中使用"
            }
        );
        // Block whole-group /unbind or /quit inside any managed Forum / Official Account Forum General topic (`v6` parity).
        let is_managed_forum = self
            .store
            .managed_forum_ids()
            .await
            .unwrap_or_default()
            .contains(&id);
        if msg.message_thread_id.is_none() && (is_managed_forum || msg.chat.is_forum == Some(true))
        {
            anyhow::bail!(
                "{}",
                if en {
                    "Cannot unbind or delete a shared Forum Topics group. Use /official or run inside a specific topic."
                } else {
                    "公众号/共享话题群不支持整群解绑或解散，请在具体话题内操作或在私聊中使用 /official。"
                }
            );
        }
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
            for cat in ["unified", "room", "contact", "official"] {
                let slot = format!("route:{cat}:{}", current.wxid);
                if let Ok(Some(raw)) = self.store.get_kv(&slot).await
                    && let Ok(prev) = serde_json::from_str::<Binding>(&raw)
                    && prev.tg_chat_id == id
                    && prev.tg_topic_id == Some(tid)
                {
                    let _ = self.store.set_kv(&slot, "").await;
                }
            }
            let ft_key = format!("forum-topic:{}", current.wxid);
            if self.store.get_kv(&ft_key).await.ok().flatten().as_deref()
                == Some(format!("{id}:{tid}").as_str())
            {
                let _ = self.store.set_kv(&ft_key, "").await;
            }
            if self.tg.delete_forum_topic(id, tid).await.is_err()
                && self.tg.close_forum_topic(id, tid).await.is_err()
                && let Some(user) = &self.user_mtproto
                && user.is_authorized().await
            {
                let _ = user
                    .edit_forum_topic(id, tid as i32, None, Some(true), None)
                    .await;
            }
            return Ok(None);
        }
        Ok((!remove_group).then(|| {
            if en {
                "Unbinding successful".to_string()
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
        let en = self.is_en().await;
        let _guard = self.group_create_lock.write().await;
        let current = self
            .store
            .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
            .await?
            .context(if en {
                "Please run this in a bound chat"
            } else {
                "请在已绑定的会话中使用"
            })?;
        ensure!(
            arg.is_empty() || arg == "sync",
            if en {
                "Run without arguments to switch chat only, or add sync to migrate saved history"
            } else {
                "不带参数仅切换会话，附加 sync 同步已保存历史"
            }
        );
        if current.tg_topic_id.is_some() == fold && arg == "sync" {
            drop(_guard);
            return self.report_history(&current).await;
        }
        ensure!(
            current.tg_topic_id.is_none() == fold,
            if en {
                "Use /fold in a standalone group and /popout in a topic"
            } else {
                "请在独立群使用 /fold，在话题使用 /popout"
            }
        );
        let next = self.move_route(current, fold).await?;
        drop(_guard);
        let mut lines = if fold {
            if en {
                vec![
                    "Folded into the matching Forum topic (original standalone group history preserved).".to_string(),
                    "New messages will go directly to that topic; run /popout inside the topic to restore the standalone group.".to_string(),
                ]
            } else {
                vec![
                    "已收进对应话题群（原独立群历史记录已保留）".to_string(),
                    "后续新消息将直接进入该话题；如需恢复独立群，可在话题内发送 /popout。".to_string(),
                ]
            }
        } else if en {
            vec![
                "Popped out to a standalone group (auto-unarchived, old topic closed).".to_string(),
                "New messages will go directly to this standalone group, and batch migration will skip it.".to_string(),
            ]
        } else {
            vec![
                "已提取为独立群（已自动移出归档，原话题已关闭）".to_string(),
                "后续新消息将直接进入该独立群，批量迁移也会跳过此群。".to_string(),
            ]
        };
        if arg == "sync" {
            match self.report_history(&next).await {
                Ok(text) if !text.trim().is_empty() => lines.push(text.trim().to_string()),
                Ok(_) => {}
                Err(err) => lines.push(if en {
                    format!(
                        "History sync interrupted: {}. Send the same command again in the target chat to resume.",
                        escape_html(&err.to_string())
                    )
                } else {
                    format!(
                        "历史同步中断：{}。可在目标聊天再次发送原命令续传。",
                        escape_html(&err.to_string())
                    )
                }),
            }
        }
        Ok(lines.join("\n"))
    }

    pub(crate) async fn move_route(&self, old: Binding, fold: bool) -> Result<Binding> {
        self.move_route_with_pref(old, fold, true, !fold).await
    }

    pub(crate) async fn move_route_opts(
        &self,
        old: Binding,
        fold: bool,
        archive_legacy: bool,
    ) -> Result<Binding> {
        let mode = self
            .cfg
            .forum_mode(&self.runtime_cfg.read().await.forum_topics_mode);
        let set_prefer_standalone = !fold && mode != "off";
        self.move_route_with_pref(old, fold, archive_legacy, set_prefer_standalone)
            .await
    }

    pub(crate) async fn move_route_with_pref(
        &self,
        old: Binding,
        fold: bool,
        archive_legacy: bool,
        set_prefer_standalone: bool,
    ) -> Result<Binding> {
        let mode = self
            .cfg
            .forum_mode(&self.runtime_cfg.read().await.forum_topics_mode);
        let official = if old.wxid == "app" || old.wxid.ends_with("@app") {
            true
        } else if let Some(flag) = self
            .store
            .get_contact(&old.wxid)
            .await?
            .and_then(|c| bridge_core::is_official_verify_flag(c.verify_flag))
        {
            flag
        } else if let Some(wxid) = self.active_wxid().await {
            self.is_official_account(&wxid, &old.wxid, false)
                .await
                .unwrap_or(false)
        } else {
            false
        };
        let en = self.is_en().await;
        let to = if fold {
            self.forum_for(official, old.is_room, &mode).context(if en {
                "Please enable an applicable topic mode via /forum first"
            } else {
                "请先通过 /forum 开启适用的话题模式"
            })?
        } else {
            "standalone"
        };
        let slot = format!("route:{to}:{}", old.wxid);
        let mut next = old.clone();
        let mut created_standalone = false;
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
                if en {
                    "The original chat is already occupied by another binding"
                } else {
                    "原会话已被其他绑定占用"
                }
            );
            next.tg_chat_id = prev.tg_chat_id;
            next.tg_topic_id = prev.tg_topic_id;
            if fold
                && let Some(tid) = prev.tg_topic_id
                && tid > 1
            {
                let _ = self.tg.reopen_forum_topic(prev.tg_chat_id, tid).await;
            }
            if !fold
                && let Some(user) = &self.user_mtproto
                && user.is_authorized().await
            {
                // Best-effort unarchive matching `v6:ForumMigrationService.ts:875` so offline/rate-limited MTProto never aborts `/popout`.
                let _ = user.archive_chats(&[prev.tg_chat_id], false).await;
            }
        } else if fold {
            if next.title.trim().is_empty()
                || next.title == next.wxid
                || crate::bridge::is_likely_raw_wxid(&next.title)
            {
                let (fresh_title, _) = self
                    .resolve_fresh_conversation_meta(&next.wxid, next.is_room)
                    .await;
                if !fresh_title.trim().is_empty() {
                    next.title = fresh_title;
                }
            }
            let (chat, topic) = self.new_topic(to, &next.title, &old.wxid).await?;
            next.tg_chat_id = chat;
            next.tg_topic_id = Some(topic);
        } else {
            let login_hint = if en {
                "Please log in to your Telegram user account first"
            } else {
                "请先登录 Telegram 个人账号"
            };
            let user = self.user_mtproto.as_ref().context(login_hint)?;
            ensure!(user.is_authorized().await, "{login_hint}");
            if next.title.trim().is_empty()
                || next.title == next.wxid
                || crate::bridge::is_likely_raw_wxid(&next.title)
            {
                let (fresh_title, _) = self
                    .resolve_fresh_conversation_meta(&next.wxid, next.is_room)
                    .await;
                if !fresh_title.trim().is_empty() {
                    next.title = fresh_title;
                }
            }
            next.tg_chat_id = user
                .create_bound_group(
                    &next.title,
                    self.owner_id(),
                    self.bot_id,
                    self.bot_username.as_deref(),
                )
                .await?;
            next.tg_topic_id = None;
            next.avatar_hash.clear();
            created_standalone = true;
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
        let pref_key = format!("prefer-standalone:{}", old.wxid);
        if fold {
            self.store
                .set_kv(&format!("active-topic:{}", old.wxid), to)
                .await?;
            let _ = self.store.set_kv(&pref_key, "").await;
        } else if set_prefer_standalone {
            let _ = self.store.set_kv(&pref_key, "1").await;
        } else {
            let _ = self.store.set_kv(&pref_key, "").await;
        }
        next.updated_at = Utc::now().timestamp();
        self.bind_route(&next).await?;
        if created_standalone
            && self.cfg.auto_sync_group_meta
            && let Some(user) = &self.user_mtproto
        {
            let (_, avatar_url) = self.conversation_meta(&next.wxid, next.is_room).await;
            self.spawn_sync_group_avatar(user.clone(), next.clone(), avatar_url)
                .await;
        }
        if old.tg_topic_id.is_none() && fold {
            if archive_legacy && let Some(user) = &self.user_mtproto {
                let _ = user.archive_chats(&[old.tg_chat_id], true).await;
            }
            // Post a zero-copy jump anchor into the new topic pointing back to the original group (`v6` parity).
            let jump_url = self.build_chat_jump_url(old.tg_chat_id, None).await;
            let archive_note = if archive_legacy {
                if en { " (archived)" } else { "（已归档）" }
            } else {
                ""
            };
            let anchor_text = match (jump_url, en) {
                (Some(url), true) => format!(
                    "📌 History is preserved in the original standalone group{archive_note}: <a href=\"{}\">Open original group</a>",
                    escape_html(&url)
                ),
                (None, true) => format!(
                    "📌 History is preserved in the original standalone group{archive_note} (Group ID <code>{}</code>).",
                    old.tg_chat_id
                ),
                (Some(url), false) => format!(
                    "📌 历史记录保留在原独立群{archive_note}：<a href=\"{}\">点此直达原群查看历史</a>",
                    escape_html(&url)
                ),
                (None, false) => format!(
                    "📌 历史记录保留在原独立群{archive_note}（群 ID <code>{}</code>）。",
                    old.tg_chat_id
                ),
            };
            let _ = self
                .tg
                .send_message(
                    next.tg_chat_id,
                    &anchor_text,
                    &SendOptions {
                        topic_id: next.tg_topic_id,
                        disable_notification: true,
                        ..Default::default()
                    },
                )
                .await;
        }
        // Close the old topic cleanly when popping out to a standalone group (`v6` parity).
        if !fold
            && let Some(old_tid) = old.tg_topic_id
            && old_tid > 1
        {
            let _ = self.tg.close_forum_topic(old.tg_chat_id, old_tid).await;
        }
        Ok(next)
    }

    /// An explicit private command is required before changing any existing chat.
    pub(crate) async fn migrate_routes(&self, msg: &TgMessage, arg: &str) -> Result<String> {
        let en = self.is_en().await;
        ensure!(
            msg.chat.kind == "private" && msg.chat.id == self.owner_id(),
            if en {
                "Please run batch migration in a private chat with the bot"
            } else {
                "请在主人私聊中执行批量迁移"
            }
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
            _ => anyhow::bail!(
                "{}",
                if en {
                    "Use /forum migrate to preview before confirming"
                } else {
                    "用 /forum migrate 预览后再确认"
                }
            ),
        };
        let account = self.active_wxid().await.context(if en {
            "WeChat is not logged in"
        } else {
            "微信未登录"
        })?;
        let mut changes = Vec::new();
        let mut history = Vec::new();
        let mut unknown = 0;
        for b in self.store.list_bindings().await? {
            let flag = if b.wxid == "app" || b.wxid.ends_with("@app") {
                Some(true)
            } else if b.is_room || b.wxid.ends_with("@openim") {
                Some(false)
            } else {
                let cached = self
                    .store
                    .get_contact(&b.wxid)
                    .await?
                    .and_then(|c| bridge_core::is_official_verify_flag(c.verify_flag));
                if cached.is_some() {
                    cached
                } else {
                    self.is_official_account(&account, &b.wxid, false).await
                }
            };
            if flag.is_none() && mode != "unified" && mode != "off" {
                unknown += 1;
                continue;
            }
            let to = self.forum_for(flag.unwrap_or(false), b.is_room, &mode);
            if b.tg_topic_id.is_none()
                && to.is_some()
                && self
                    .store
                    .get_kv(&format!("prefer-standalone:{}", b.wxid))
                    .await?
                    .as_deref()
                    == Some("1")
            {
                continue;
            }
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
                if en {
                    "Migration preview expired or bindings changed. Please preview again."
                } else {
                    "迁移预览已过期或绑定已变化，请重新预览。"
                }
            );
        }
        if !apply {
            let token = uuid::Uuid::new_v4().simple().to_string();
            self.interactions.lock().await.forum_preview =
                Some((token, mark, std::time::Instant::now()));
            return Ok(if en {
                format!(
                    "Mode <code>{}</code> will adjust {} binding(s) and skip {} unclassified binding(s). Original groups will be archived with history preserved. Send <code>/forum migrate confirm</code> to switch only, or <code>/forum migrate confirm sync</code> to also sync available history.",
                    escape_html(&mode),
                    changes.len(),
                    unknown
                )
            } else {
                format!(
                    "按当前模式 <code>{}</code> 预计调整 {} 条绑定，跳过未分类 {} 条。将收起原群并保留记录。仅切换请发 <code>/forum migrate confirm</code>，同时迁移可用历史请发 <code>/forum migrate confirm sync</code>。",
                    escape_html(&mode),
                    changes.len(),
                    unknown
                )
            });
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
                if en {
                    "Login or mode changed; aborted"
                } else {
                    "登录或模式已改变，已中止"
                }
            );
            if !self.bound_id_matches(&b).await {
                failed += 1;
                continue;
            }
            match self.move_route_opts(b, fold, true).await {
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
        Ok(if en {
            format!(
                "Switched {count} chat(s), synced history for {copied}, skipped {unknown} unclassified, failed {failed}. You can preview remaining items again."
            )
        } else {
            format!(
                "已切换 {count} 个会话，完成 {copied} 个历史同步，跳过未分类 {unknown} 条，失败 {failed} 个。可重新预览剩余任务。"
            )
        })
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
        let en = self.is_en().await;
        let (n, skipped) = self.copy_history(b).await?;
        Ok(if en {
            format!(
                "Synced {n} message(s); skipped {skipped} recalled, unconfirmed, or empty message(s)."
            )
        } else {
            format!(
                "已同步 {n} 条，略过已撤回、未确认或无可用内容的 {skipped} 条。"
            )
        })
    }
    pub(crate) async fn copy_history(&self, b: &Binding) -> Result<(usize, usize)> {
        static JOB: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _job = JOB.lock().await;
        let en = self.is_en().await;
        let account = self.active_wxid().await.context(if en {
            "Please log in to WeChat first"
        } else {
            "请先登录微信"
        })?;
        let key = Self::history_key(b);
        let mut last = self
            .store
            .get_kv(&key)
            .await?
            .map(|v| v.parse::<i64>())
            .transpose()?
            .unwrap_or(0);
        // Cap to the latest 50 messages (matching `v6` "同步最近50条·带时间" contract)
        // and sort ascending by `id` so out-of-order timestamps never abort the cursor.
        let recent = self.store.list_inbox_messages(&b.wxid, None, 50).await?;
        let mut rows: Vec<_> = recent
            .into_iter()
            .filter(|m| m.id > last)
            .collect();
        rows.sort_by_key(|m| m.id);
        if rows.is_empty() {
            return Ok((0, 0));
        }
        let opts = SendOptions {
            topic_id: b.tg_topic_id,
            disable_notification: true,
            raw_wechat_content: true,
            ..Default::default()
        };
        let tz = bridge_core::configured_tz_offset();
        let mut copied = 0;
        let mut skipped = 0;
        let mut last_cluster_ts: Option<i64> = None;
        for m in rows {
            ensure!(
                m.id > last && m.wxid == b.wxid,
                if en {
                    "Invalid history cursor"
                } else {
                    "历史游标异常"
                }
            );
            if copied > 0 {
                let pause_ms = if copied % 15 == 0 { 1500 } else { 250 };
                tokio::time::sleep(std::time::Duration::from_millis(pause_ms)).await;
            }
            let _guard = self.group_create_lock.read().await;
            ensure!(
                self.active_wxid().await.as_deref() == Some(&account)
                    && self.bound_id_matches(b).await,
                if en {
                    "Chat binding changed"
                } else {
                    "会话已改变"
                }
            );
            let mut sent = false;
            if m.hidden == 0
                && m.revoke_status.as_deref() != Some("revoked")
                && !matches!(m.status.as_str(), "failed" | "sending" | "unknown")
            {
                let ts_secs = if m.timestamp > 10_000_000_000 {
                    m.timestamp / 1000
                } else {
                    m.timestamp
                };
                // Insert 30-min time-cluster header (matching `v6` ForumMigrationService).
                if ts_secs > 0
                    && last_cluster_ts.is_none_or(|prev| (ts_secs - prev).abs() >= 1800)
                    && let Some(dt) = chrono::DateTime::from_timestamp(ts_secs, 0)
                {
                    let label = format!("🕒 {}", dt.with_timezone(&tz).format("%Y-%m-%d %H:%M"));
                    let _ = self
                        .tg
                        .send_message(b.tg_chat_id, &format!("<i>{label}</i>"), &opts)
                        .await;
                    last_cluster_ts = Some(ts_secs);
                }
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
                            Ok(Some(new_tg_id)) => {
                                sent = true;
                                if let Some(remote_id) = m.remote_id.as_deref() {
                                    let _ = self
                                        .store
                                        .save_message_link(&bridge_core::MessageLink {
                                            wx_msg_id: remote_id.to_string(),
                                            wx_conversation_id: b.wxid.clone(),
                                            wx_sender_id: link.wx_sender_id.clone(),
                                            wx_client_msg_id: link.wx_client_msg_id,
                                            tg_chat_id: b.tg_chat_id,
                                            tg_topic_id: b.tg_topic_id,
                                            tg_message_id: new_tg_id,
                                            created_at: Utc::now().timestamp(),
                                        })
                                        .await;
                                }
                            }
                            Ok(None) => {}
                            Err(e) => return Err(e),
                        }
                    } else {
                        last = m.id;
                        self.store.set_kv(&key, &last.to_string()).await?;
                        continue;
                    }
                }
                if !sent && !m.body.trim().is_empty() {
                    let ts_str = chrono::DateTime::from_timestamp(ts_secs, 0)
                        .map(|d| d.with_timezone(&tz).format("%m-%d %H:%M").to_string())
                        .unwrap_or_default();
                    let fallback_sender = if en { "History" } else { "历史" };
                    let text = if ts_str.is_empty() {
                        format!(
                            "<b>{}</b>\n{}",
                            escape_html(m.sender_name.as_deref().unwrap_or(fallback_sender)),
                            escape_html(&m.body)
                        )
                    } else {
                        format!(
                            "<b>{}</b> <code>{ts_str}</code>\n{}",
                            escape_html(m.sender_name.as_deref().unwrap_or(fallback_sender)),
                            escape_html(&m.body)
                        )
                    };
                    let mut last_new_id = None;
                    for (idx, part) in bridge_core::split_telegram_html(&text, 1800)
                        .into_iter()
                        .enumerate()
                    {
                        let receipt = format!("{key}:{}:text:{idx}", m.id);
                        if let Some(new_id) = self
                            .history_part(&receipt, b, None, &part, &opts)
                            .await?
                        {
                            last_new_id = Some(new_id);
                        }
                    }
                    if let (Some(new_tg_id), Some(remote_id)) = (last_new_id, m.remote_id.as_deref())
                    {
                        let _ = self
                            .store
                            .save_message_link(&bridge_core::MessageLink {
                                wx_msg_id: remote_id.to_string(),
                                wx_conversation_id: b.wxid.clone(),
                                wx_sender_id: m.sender_id.clone().unwrap_or_default(),
                                wx_client_msg_id: None,
                                tg_chat_id: b.tg_chat_id,
                                tg_topic_id: b.tg_topic_id,
                                tg_message_id: new_tg_id,
                                created_at: Utc::now().timestamp(),
                            })
                            .await;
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
    ) -> Result<Option<i64>> {
        let en = self.is_en().await;
        match self.store.get_kv(key).await?.as_deref() {
            Some("unknown") => anyhow::bail!(
                "{}",
                if en {
                    "Previous copy is unconfirmed; stopped automatic retry"
                } else {
                    "有上一笔未确认的复制，已停止自动重发"
                }
            ),
            Some("missing") => return Ok(None),
            Some("retry") | None => (),
            Some(saved) => return Ok(saved.parse::<i64>().ok()),
        }
        self.store.set_kv(key, "unknown").await?;
        for attempt in 0..3u8 {
            let result = if let Some(src) = link {
                match self
                    .tg
                    .forward_history_message(
                        src.tg_chat_id,
                        src.tg_message_id,
                        b.tg_chat_id,
                        b.tg_topic_id,
                    )
                    .await
                {
                    Ok(id) => Ok(id),
                    Err(telegram::TelegramError::Api { code: 400, .. }) => {
                        self.tg
                            .copy_history_message(
                                src.tg_chat_id,
                                src.tg_message_id,
                                b.tg_chat_id,
                                b.tg_topic_id,
                            )
                            .await
                    }
                    Err(e) => Err(e),
                }
            } else {
                self.tg
                    .send_message(b.tg_chat_id, body, opts)
                    .await
                    .map(|m| m.message_id)
            };
            match result {
                Ok(id) => {
                    self.store.set_kv(key, &id.to_string()).await?;
                    return Ok(Some(id));
                }
                Err(telegram::TelegramError::Api {
                    code: 400,
                    description,
                }) if link.is_some() && description.to_lowercase().contains("not found") => {
                    self.store.set_kv(key, "missing").await?;
                    return Ok(None);
                }
                Err(telegram::TelegramError::RateLimited {
                    retry_after_sec, ..
                }) if attempt < 2 => {
                    let wait = retry_after_sec.clamp(1, 30);
                    tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                }
                Err(
                    e @ (telegram::TelegramError::Api {
                        code: 400..=499, ..
                    }
                    | telegram::TelegramError::RateLimited { .. }),
                ) => {
                    self.store.set_kv(key, "retry").await?;
                    return Err(e.into());
                }
                Err(e) => return Err(e.into()),
            }
        }
        self.store.set_kv(key, "retry").await?;
        anyhow::bail!(
            "{}",
            if en {
                "History delivery hit Telegram rate limit. Please try again later."
            } else {
                "历史消息发送触发 Telegram 限流，请稍后重试"
            }
        )
    }
    pub(crate) async fn orphan_groups(&self, msg: &TgMessage, arg: &str) -> Result<String> {
        let en = self.is_en().await;
        let owner_id = self.owner_id();
        ensure!(
            msg.chat.kind == "private" && msg.chat.id == owner_id,
            if en {
                "Please use /orphans in a private chat with the bot"
            } else {
                "请在主人私聊中使用 /orphans"
            }
        );
        let user = self.user_mtproto.as_ref().context(if en {
            "Please log in to your Telegram user account first"
        } else {
            "需要登录 Telegram 个人账号"
        })?;
        ensure!(
            user.self_user_id().await == Some(owner_id),
            if en {
                "Please log in to the owner's Telegram account"
            } else {
                "请登录主人账号"
            }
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
            let (op, v) = arg.split_once(' ').context(if en {
                "Use /orphans to inspect eligible groups"
            } else {
                "使用 /orphans 查看可处理的群"
            })?;
            match op {
                "page" => (op, None, v.parse::<usize>()?),
                "archive" | "confirm" => (op, Some(v.parse::<i64>()?), 0),
                _ => anyhow::bail!(
                    "{}",
                    if en {
                        "Use /orphans to view unbound groups"
                    } else {
                        "使用 /orphans 查看当前未绑定群"
                    }
                ),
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
            if ids.len() != 2 || !ids.contains(&self.bot_id) || !ids.contains(&owner_id)
            {
                continue;
            }
            if choice == Some(id) {
                ensure!(
                    !self.store.protected_group_ids().await?.contains(&id)
                        && self.store.get_binding_by_tg(id, None).await?.is_none(),
                    if en {
                        "This group must be preserved"
                    } else {
                        "该群需保留"
                    }
                );
                if action == "archive" {
                    user.archive_chats(&[id], true).await?;
                    return Ok(if en {
                        format!("Archived {id}; chat history preserved.")
                    } else {
                        format!("已归档 {id}，聊天记录保留。")
                    });
                }
                ensure!(
                    creator == Some(owner_id),
                    if en {
                        "You can only delete groups you created"
                    } else {
                        "仅能删除你创建的群"
                    }
                );
                user.delete_or_quit_group(id).await?;
                return Ok(if en {
                    format!("Deleted unbound 2-member group {id}.")
                } else {
                    format!("已删除未绑定双人群 {id}。")
                });
            }
            index += 1;
            if index <= offset {
                continue;
            }
            if rows.len() >= 12 {
                rows.push(if en {
                    format!("Next page <code>/orphans page {}</code>", index - 1)
                } else {
                    format!("下一页 <code>/orphans page {}</code>", index - 1)
                });
                break;
            }
            let mut text = format!(
                "{} · <code>{id}</code> · {}",
                escape_html(&title.chars().take(48).collect::<String>()),
                if archived {
                    if en { "Archived" } else { "已归档" }
                } else if en {
                    "Main list"
                } else {
                    "主列表"
                }
            );
            if !archived {
                text += &if en {
                    format!("\nArchive only <code>/orphans archive {id}</code>")
                } else {
                    format!("\n仅归档 <code>/orphans archive {id}</code>")
                };
            }
            if creator == Some(owner_id) {
                text += &if en {
                    format!("\nDelete permanently <code>/orphans confirm {id}</code>")
                } else {
                    format!("\n永久删除 <code>/orphans confirm {id}</code>")
                };
            }
            rows.push(text);
        }
        if rows.is_empty() {
            return Ok(if en {
                "No eligible unbound 2-member groups found."
            } else {
                "未找到符合条件的未绑定双人群。"
            }
            .into());
        }
        Ok(if en {
            format!(
                "Only 2-member groups containing you and this bot are listed. Protected/migration targets are excluded. Deleting permanently erases chat history — please review carefully.\n\n{}",
                rows.join("\n\n")
            )
        } else {
            format!(
                "仅列出你和机器人的双人群。已排除回迁目标。删除将永久丢失聊天记录，请先核对。\n\n{}",
                rows.join("\n\n")
            )
        })
    }
}

fn is_deleted_forum_err(err_msg: &str) -> bool {
    let lower = err_msg.to_ascii_lowercase();
    lower.contains("channel_invalid")
        || lower.contains("channel_private")
        || lower.contains("chat not found")
        || lower.contains("bot was kicked")
        || lower.contains("bot is not a member")
        || lower.contains("chat_id_invalid")
        || lower.contains("deactivated")
        || lower.contains("not a forum")
        || lower.contains("peer_id_invalid")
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

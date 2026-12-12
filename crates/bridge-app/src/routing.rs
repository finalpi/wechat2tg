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
        category(
            mode,
            official,
            room,
            self.cfg.official_account_forum_enabled,
        )
    }

    pub(crate) async fn compatible_display(&self, chat: i64) -> bool {
        if let Ok(mode) = std::env::var("TELEGRAM_DISPLAY_MODE")
            && matches!(mode.as_str(), "compatible" | "enhanced")
        {
            return mode == "compatible";
        }
        let value = self
            .store
            .get_app_setting("telegram-display-policy")
            .await
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .unwrap_or_default();
        value["chats"][chat.to_string()]
            .as_str()
            .filter(|v| *v != "inherit")
            .or_else(|| value["global"].as_str())
            == Some("compatible")
    }

    pub(crate) async fn new_topic(&self, category: &str, title: &str) -> Result<(i64, i64)> {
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
            return Ok((id, i64::from(user.create_forum_topic(id, title).await?)));
        }
        let id = chat.context("请先登录 Telegram 个人账号或指定话题群")?;
        Ok((
            id,
            self.tg
                .create_forum_topic(id, title)
                .await?
                .message_thread_id,
        ))
    }

    pub(crate) async fn unbind_chat(
        &self,
        msg: &TgMessage,
        delete: bool,
    ) -> Result<Option<String>> {
        let _guard = self.group_create_lock.write().await;
        let id = msg.chat.id;
        ensure!(id < 0, "仅限群组");
        let current = self
            .store
            .get_binding_by_tg(id, msg.message_thread_id)
            .await?
            .context("当前会话没有绑定")?;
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
                "不能删除共享话题群"
            );
            let user = self
                .user_mtproto
                .as_ref()
                .context("请先登录 Telegram 个人账号")?;
            ensure!(user.is_authorized().await, "请先登录 Telegram 个人账号");
            user.delete_or_quit_group(id).await?;
        }
        ensure!(
            self.store.delete_binding(&current.wxid).await?,
            "绑定已变化，请刷新"
        );
        Ok((!remove_group).then(|| format!("已解绑 <code>{}</code>", escape_html(&current.wxid))))
    }

    // Keep the old chat intact. Copying content across chats is explicit and limited
    // to the local history for this exact wxid. Never copy unrelated shared topics.
    pub(crate) async fn switch_route(
        &self,
        msg: &TgMessage,
        fold: bool,
        arg: &str,
    ) -> Result<String> {
        let _guard = self.group_create_lock.write().await;
        let old = self
            .store
            .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
            .await?
            .context("请在已绑定的会话中使用")?;
        ensure!(
            old.tg_topic_id.is_none() == fold,
            "请在独立群使用 /fold，在具体话题使用 /popout"
        );
        ensure!(
            arg.is_empty() || arg == "sync",
            "不带参数仅切换会话，附加 sync 可同步最近 50 条本地文字"
        );
        let mode = self.runtime_cfg.read().await.forum_topics_mode.clone();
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
            let (chat, topic) = self.new_topic(to, &old.title).await?;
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
        let from = if fold {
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
        self.store.upsert_binding(&next).await?;
        if fold && let Some(user) = &self.user_mtproto {
            let _ = user.archive_chats(&[old.tg_chat_id], true).await;
        }
        let mut report = format!(
            "已切换到 <code>{}</code>，原聊天记录保留。",
            next.tg_chat_id
        );
        if arg == "sync" {
            match self.copy_history(&next, &opts).await {
                Ok(n) => report.push_str(&format!("已补充 {n} 条文字。")),
                Err(_) => report.push_str("历史同步中断，已保留进度。"),
            }
        }
        Ok(report)
    }

    async fn copy_history(&self, b: &Binding, opts: &SendOptions) -> Result<usize> {
        let key = format!("history:{}:{}:{:?}", b.wxid, b.tg_chat_id, b.tg_topic_id);
        let last = self
            .store
            .get_kv(&key)
            .await?
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        let mut list = self.store.list_inbox_messages(&b.wxid, None, 50).await?;
        list.sort_by_key(|m| m.id);
        let mut n = 0;
        for m in list.into_iter().filter(|m| {
            m.id > last
                && m.msg_type.as_deref() == Some("text")
                && m.revoke_status.as_deref() != Some("revoked")
                && !m.body.is_empty()
        }) {
            let text = format!(
                "{} · {}",
                m.sender_name.as_deref().unwrap_or("历史"),
                m.body
            );
            self.tg
                .send_message(
                    b.tg_chat_id,
                    &escape_html(&text.chars().take(3500).collect::<String>()),
                    opts,
                )
                .await?;
            self.store.set_kv(&key, &m.id.to_string()).await?;
            n += 1;
        }
        Ok(n)
    }

    pub(crate) async fn orphan_groups(&self, msg: &TgMessage, arg: &str) -> Result<String> {
        ensure!(msg.chat.kind == "private", "请在主人私聊中使用 /orphans");
        let user = self
            .user_mtproto
            .as_ref()
            .context("需要登录 Telegram 个人账号")?;
        ensure!(
            user.self_user_id().await == Some(self.cfg.tg_owner_id),
            "请登录主人账号"
        );
        let _guard = self.group_create_lock.write().await;
        let mut bound: HashSet<i64> = self
            .store
            .list_bindings()
            .await?
            .into_iter()
            .map(|b| b.tg_chat_id)
            .collect();
        let choice = if arg.is_empty() {
            None
        } else {
            Some(
                arg.strip_prefix("confirm ")
                    .context("用法 /orphans 或 /orphans confirm 群ID")?
                    .parse::<i64>()?,
            )
        };
        let mut rows = vec![];
        for (id, _) in user.dialog_folders().await? {
            if id <= -1_000_000_000_000 || bound.contains(&id) || choice.is_some_and(|c| c != id) {
                continue;
            }
            if let Ok(ids) = user.get_basic_chat_member_ids(id).await
                && ids.len() == 2
                && ids.contains(&self.bot_id)
                && ids.contains(&self.cfg.tg_owner_id)
            {
                if choice == Some(id) {
                    ensure!(
                        self.store.get_binding_by_tg(id, None).await?.is_none(),
                        "该群已绑定"
                    );
                    user.delete_or_quit_group(id).await?;
                    return Ok(format!("已处理未绑定双人群 {id}"));
                }
                bound.insert(id);
                rows.push(format!("<code>/orphans confirm {id}</code>"));
                if rows.len() >= 30 {
                    break;
                }
            }
        }
        if rows.is_empty() {
            return Ok("未找到符合条件的未绑定双人群。".into());
        }
        Ok(format!(
            "以下群仅有你和机器人。确认无需保留后，单独发送对应命令解散或退出群聊。\n{}",
            rows.join("\n")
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

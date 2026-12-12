use crate::bridge::Bridge;
use bridge_core::Binding;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use telegram::TgMessage;

type Scope = (i64, Option<i64>);

#[derive(Debug)]
pub(crate) struct GroupSession {
    account: String,
    target: String,
    scope: Scope,
    expires: Instant,
}
impl GroupSession {
    pub(crate) fn matches_route(&self, scope: Scope) -> bool {
        self.scope == scope
    }
    fn matches(&self, account: &str, scope: Scope, target: &str, now: Instant) -> bool {
        self.expires > now
            && self.account == account
            && self.scope == scope
            && self.target == target
    }
}
type Sessions = HashMap<String, GroupSession>;

fn open(
    sessions: &mut Sessions,
    account: &str,
    scope: Scope,
    target: &str,
    now: Instant,
) -> String {
    sessions.retain(|_, s| s.expires > now && s.scope != scope);
    if sessions.len() >= 64
        && let Some(old) = sessions
            .iter()
            .min_by_key(|(_, s)| s.expires)
            .map(|(k, _)| k.clone())
    {
        sessions.remove(&old);
    }
    let token = uuid::Uuid::new_v4().simple().to_string();
    sessions.insert(
        token.clone(),
        GroupSession {
            account: account.into(),
            target: target.into(),
            scope,
            expires: now + Duration::from_secs(900),
        },
    );
    token
}

impl Bridge {
    pub(crate) async fn open_group_session(&self, account: &str, b: &Binding) -> String {
        let mut state = self.interactions.lock().await;
        open(
            &mut state.group_sessions,
            account,
            (b.tg_chat_id, b.tg_topic_id),
            &b.wxid,
            Instant::now(),
        )
    }
    pub(crate) async fn resolve_group_session(
        &self,
        token: &str,
        m: &TgMessage,
    ) -> Option<Binding> {
        let account = self.active_wxid().await?;
        let b = self
            .store
            .get_binding_by_tg(m.chat.id, m.message_thread_id)
            .await
            .ok()??;
        self.interactions
            .lock()
            .await
            .group_sessions
            .get(token)?
            .matches(
                &account,
                (m.chat.id, m.message_thread_id),
                &b.wxid,
                Instant::now(),
            )
            .then_some(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn group_menu_expires_on_refresh_account_topic_or_target_change() {
        let now = Instant::now();
        let scope = (-123, Some(3));
        let mut sessions = Sessions::new();
        let token = open(&mut sessions, "a", scope, "b", now);
        let s = &sessions[&token];
        assert!(s.matches("a", scope, "b", now));
        assert!(!s.matches("a", (-123, Some(4)), "b", now));
        assert!(!s.matches("c", scope, "b", now));
        assert!(!s.matches("a", scope, "new", now));
        assert!(!s.matches("a", scope, "b", now + Duration::from_secs(901)));
        open(&mut sessions, "a", scope, "b", now);
        assert!(!sessions.contains_key(&token));
    }
}

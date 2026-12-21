use bridge_core::{
    BotRuntimeConfig, build_rich_status_card_html, escape_html,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use telegram::{BotCommand, InlineButton, InlineKeyboardMarkup};

#[derive(Debug, Clone)]
pub struct OrphanEntry {
    pub chat_id: i64,
    pub title: String,
    pub archived: bool,
    pub is_owner_creator: bool,
    pub date_ts: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct OrphanScanSession {
    pub orphans: Vec<OrphanEntry>,
    pub created: std::time::Instant,
}

#[derive(Debug, Clone)]
pub enum PendingCallbackAction {
    RedPacket {
        xml: String,
        send_id: String,
        conversation: String,
        scene_id: String,
    },
    AddFriendCard {
        username: String,
        antispam_ticket: String,
        scene: i32,
    },
    Transfer {
        payer: String,
        transfer_id: String,
        transaction_id: String,
        invalid_time: String,
        fee_desc: String,
    },
    QuitGroupConfirm {
        room_wxid: String,
        title: String,
    },
    DeleteFriendConfirm {
        wxid: String,
        display_name: String,
    },
    SolitaireJoin {
        to_wxid: String,
        new_msg_id: String,
        title: String,
    },
    VoiceTranscript {
        talker: String,
        new_msg_id: String,
        inbox_row_id: Option<i64>,
    },
    FriendRequest {
        from_username: String,
        encrypt_username: String,
        ticket: String,
        scene: i32,
        nickname: String,
    },
    MediaRetry {
        conversation: String,
        kind: String, // image | video | voice | emoji | file
        raw_msg_id: i64,
        raw_xml: String,
        prefix_html: String,
    },
    FileDownload {
        conversation: String,
        raw_msg_id: i64,
        new_msg_id: String,
        title: String,
        attach_id: String,
        total_len: u64,
        aes_key: String,
        cdn_url: String,
        tp_url: String,
        tp_auth_key: String,
        xml: String,
        prefix_html: String,
    },
    NestedRecord {
        title: String,
        raw_xml: String,
        conversation: String,
    },
    RecordAttachment {
        att: bridge_core::RecordAttachmentRef,
        conversation: String,
    },
    ArticlePreview {
        conversation: String,
        url: String,
        title: String,
        digest: String,
        cover_url: String,
        fallback_author: String,
    },
    StatusAlert {
        text: String,
    },
}

#[derive(Debug, Clone)]
pub struct PendingMentionSend {
    pub room_wxid: String,
    pub at_wxids: Vec<String>,
    pub at_labels: Vec<String>,
    pub panel_ref: Option<telegram::CardMessageRef>,
    pub ticket_id: Option<String>,
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub enum TgAuthInteractiveState {
    AwaitingPhone {
        prompt_msg_id: Option<i64>,
        chain_wx: bool,
        created: std::time::Instant,
    },
    AwaitingCode {
        prompt_msg_id: i64,
        digits: String,
        chain_wx: bool,
        created: std::time::Instant,
    },
    AwaitingPassword {
        prompt_msg_id: Option<i64>,
        chain_wx: bool,
        created: std::time::Instant,
    },
}

#[derive(Debug, Clone)]
pub enum PendingTextPrompt {
    BlacklistAdd {
        panel_msg_id: Option<i64>,
    },
    BlacklistSearch {
        panel_msg_id: Option<i64>,
    },
    BlacklistEditNote {
        wxid: String,
        panel_msg_id: Option<i64>,
    },
    BlacklistEditName {
        wxid: String,
        panel_msg_id: Option<i64>,
    },
    SolitaireJoinCustom {
        to_wxid: String,
        new_msg_id: String,
        title: String,
    },
}

// -----------------------------------------------------------------------------
// Exact `origin/v6` DirectoryPager (`src/util/DirectoryPager.ts`)
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryKind {
    /// `/user` — bind/create personal contact
    Us,
    /// `/official` — bind/create official account
    Of,
    /// `/room` — bind/create WeChat room
    Ro,
    /// `/contacts` — read-only contact directory
    Ct,
    /// `/members` — read-only group picker
    Gr,
    /// `/info` / `/members` — read-only room member directory
    Gm,
}

impl DirectoryKind {
    pub fn title(self, en: bool) -> &'static str {
        if en {
            match self {
                Self::Us => "Contacts",
                Self::Ct => "Contact details",
                Self::Of => "Official Accounts",
                Self::Ro => "WeChat Groups",
                Self::Gr => "Browse WeChat group members",
                Self::Gm => "Group Members",
            }
        } else {
            match self {
                Self::Us => "联系人",
                Self::Ct => "联系人详情",
                Self::Of => "公众号",
                Self::Ro => "微信群",
                Self::Gr => "查看微信群成员",
                Self::Gm => "群成员",
            }
        }
    }

    pub fn prompt(self, in_group: bool, en: bool) -> &'static str {
        if en {
            match (self, in_group) {
                (Self::Us, true) => "Bind Contact",
                (Self::Us, false) => "Create Contact Group",
                (Self::Of, true) => "Bind Official Account",
                (Self::Of, false) => "Create Official Account Group",
                (Self::Ro, true) => "Bind WeChat Group",
                (Self::Ro, false) => "Create WeChat Group",
                (Self::Ct, _) => "Tap a name to view details (read-only).",
                (Self::Gr, _) => "Tap a group to view members (read-only).",
                (Self::Gm, _) => "Tap a member to view details.",
            }
        } else {
            match (self, in_group) {
                (Self::Us, true) => "绑定联系人",
                (Self::Us, false) => "创建联系人群组",
                (Self::Of, true) => "绑定公众号",
                (Self::Of, false) => "创建公众号群组",
                (Self::Ro, true) => "绑定微信群",
                (Self::Ro, false) => "创建微信群群组",
                (Self::Ct, _) => "点击姓名查看资料（不会绑定或建群）。",
                (Self::Gr, _) => "点击微信群查看成员（不会修改绑定）。",
                (Self::Gm, _) => "点击成员查看资料。",
            }
        }
    }

    pub fn empty_text(self, en: bool) -> &'static str {
        if en {
            match self {
                Self::Us | Self::Ct => "No matching contacts found.",
                Self::Of => "No confirmed official accounts found (try /sync first).",
                Self::Ro | Self::Gr => "No matching WeChat groups found.",
                Self::Gm => "No cached group members yet (try /sync first).",
            }
        } else {
            match self {
                Self::Us | Self::Ct => "未查找到联系人",
                Self::Of => "未查找到公众号",
                Self::Ro | Self::Gr => "未查找到群组",
                Self::Gm => "当前群暂无缓存成员，请先执行 /sync 同步。",
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryScope {
    pub chat_id: i64,
    pub user_id: i64,
    pub thread_id: Option<i64>,
    pub account_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DirectoryItem {
    pub remark: String,
    pub action: String,
    #[allow(dead_code)]
    pub avatar_url: String,
}

#[derive(Debug, Clone)]
pub struct DirectoryState {
    pub token: String,
    pub scope: DirectoryScope,
    pub kind: DirectoryKind,
    pub query: String,
    pub page: usize,
    pub room_id: Option<String>,
    pub bound_name: Option<String>,
    pub parent_token: Option<String>,
    pub items: Vec<DirectoryItem>,
    pub compatibility: bool,
    pub expires_at: i64,
}

pub struct DirectoryView {
    pub rich_message: Value,
    pub rich_reply_markup: InlineKeyboardMarkup,
    pub html: String,
    pub reply_markup: InlineKeyboardMarkup,
    #[allow(dead_code)]
    pub state: DirectoryState,
}

#[derive(Debug, Clone)]
pub enum DirectoryResolution {
    Page { state: DirectoryState, page: usize },
    Select { state: DirectoryState, item: DirectoryItem },
    Back { state: DirectoryState },
    Home { state: DirectoryState },
    All { state: DirectoryState },
    Compat { state: DirectoryState },
}

const DIRECTORY_PAGE_SIZE: usize = 30;
const DIRECTORY_TTL_SECS: i64 = 30 * 60;

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = chars.into_iter().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[derive(Debug, Clone)]
pub struct BlacklistViewState {
    pub filter: String, // all | friend | room | official
    pub page: usize,
    pub query: String,
}

impl Default for BlacklistViewState {
    fn default() -> Self {
        Self {
            filter: "all".into(),
            page: 1,
            query: String::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BlacklistCandidateSession {
    pub query: String,
    pub note: String,
    pub candidates: Vec<(String, String, i32)>,
    pub include_research: bool,
    pub created: std::time::Instant,
}

pub type MomentCursor = (bool, u64);
pub type MomentPageCacheEntry = (
    std::collections::BTreeMap<u64, Value>,
    u64,
    Option<String>,
    std::time::Instant,
);

#[derive(Default)]
pub struct InteractionStore {
    pub forum_preview: Option<(String,String,std::time::Instant)>,
    pub group_sessions: HashMap<String,crate::commands::group_sessions::GroupSession>,
    callback_expiry: HashMap<String,std::time::Instant>,
    pub command_prompts: HashMap<(i64, Option<i64>), crate::commands::extra::CommandPrompt>,
    pub command_cards: HashMap<String, crate::commands::extra::CommandCard>,
    pub callbacks: HashMap<String, PendingCallbackAction>,
    pub pending_mentions: HashMap<(i64, Option<i64>), PendingMentionSend>,
    pub pending_prompts: HashMap<(i64, Option<i64>), PendingTextPrompt>,
    pub pending_prompt_ts: HashMap<(i64, Option<i64>), std::time::Instant>,
    /// Latest solitaire `(to_wxid, new_msg_id, title)` per `(chat_id, topic_id)` for `/join`.
    pub latest_solitaire: HashMap<(i64, Option<i64>), (String, String, String)>,
    /// Active paginated directory cards (`dl:<token>:...`).
    pub directories: HashMap<String, DirectoryState>,
    /// Active `/blacklist` view state per `(chat_id, topic_id)`.
    pub blacklist_views: HashMap<(i64, Option<i64>), BlacklistViewState>,
    /// Short callback tokens (`12-hex`) mapped to full `wxid` so Telegram's 64-byte `callback_data` limit never overflows.
    pub blacklist_targets: HashMap<String, String>,
    /// Optional note carried by candidate picker tokens (`tok -> note`) for `/blacklist add <kw> | <note>`.
    pub blacklist_pick_notes: HashMap<String, String>,
    /// Paginated `/blacklist add` candidate sessions (`sess_tok -> session`).
    pub blacklist_pick_sessions: HashMap<String, BlacklistCandidateSession>,
    /// Extra Telegram message IDs (e.g. compatible-mode photo albums) attached to the latest `/moments` card per scope.
    pub moment_extra_ids: HashMap<(i64, Option<i64>), Vec<i64>>,
    /// Back-stack of `(local, cursor)` visited in `/moments` per scope for `‹ 上一条`.
    pub moment_history: HashMap<(i64, Option<i64>), Vec<MomentCursor>>,
    /// Current `(local, cursor)` rendered in `/moments` per scope.
    pub moment_current: HashMap<(i64, Option<i64>), MomentCursor>,
    /// Active `/orphans` scan sessions keyed by token (`orp:<action>:<token>`).
    pub orphan_sessions: HashMap<String, OrphanScanSession>,
    /// Active interactive Telegram User MTProto login state in owner DM (`v6` parity).
    pub tg_auth_state: Option<TgAuthInteractiveState>,
    /// Cancellation token for an active background `/forum` batch migration.
    pub forum_migration_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Live status string of an active background `/forum` batch migration.
    pub forum_migration_progress: Option<String>,
    /// Short-lived per-(account, target) `/moments` online page buffer `(posts_by_id, next_cursor, tip, fetched_at)`.
    pub moment_page_cache: HashMap<String, MomentPageCacheEntry>,
    /// Active background `/savemoments` jobs (`"account:target"`) enforcing per-target + global (<2) lock (`v6` parity).
    pub moment_save_jobs: std::collections::HashSet<String>,
    /// Current photo index for Compat-mode in-place `/moments` photo flipping `(chat, topic, msg_id) -> idx`.
    pub moment_photo_index: HashMap<(i64, Option<i64>, i64), usize>,
    /// Owners currently executing a `/moments` command or callback (`v6` busy guard).
    pub moment_busy: std::collections::HashSet<i64>,
    /// Latest displayed `/moments` card `(message_id, "text"|"photo"|"rich")` per scope for in-place editing.
    pub moment_displayed_kind: HashMap<(i64, Option<i64>), (i64, &'static str)>,
    /// Single-flight active QR login card `(chat_id, message_id, started_at)` to avoid duplicate QR codes.
    pub active_qr_chat: Option<(i64, i64, std::time::Instant)>,
    /// Cancellation token for the currently active QR polling loop.
    pub qr_poll_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Owner's Telegram Premium status observed from Bot API `from.is_premium` (`v6` parity).
    pub owner_is_premium: Option<bool>,
    /// In-flight / recent WeChat native voice-to-text requests (`talker:new_msg_id` -> started time)
    /// to prevent parallel duplicate ASR calls on double-tap (10-min dedup matching `v6`).
    pub wvt_recent: HashMap<String, std::time::Instant>,
    /// In-flight `wmr:` media download retries (`chat_id:msg_id`) to deduplicate concurrent taps.
    pub wmr_active: std::collections::HashSet<String>,
    /// In-flight red-packet claim keys (`wxid:send_id`) to prevent concurrent double claims.
    pub rp_in_flight: std::collections::HashSet<String>,
    /// In-flight Telegraph article preview callbacks (`row:<id>:<idx>` or `tok:<tok>`) to deduplicate double-taps.
    pub wap_active: std::collections::HashSet<String>,
}

impl InteractionStore {
    pub fn set_pending_prompt(&mut self, scope: (i64, Option<i64>), prompt: PendingTextPrompt) {
        let now = std::time::Instant::now();
        self.pending_prompt_ts
            .retain(|_, ts| now.duration_since(*ts).as_secs() < 300);
        self.pending_prompts
            .retain(|k, _| self.pending_prompt_ts.contains_key(k));
        self.pending_prompts.insert(scope, prompt);
        self.pending_prompt_ts.insert(scope, now);
    }

    pub fn clear_pending_prompt(&mut self, scope: &(i64, Option<i64>)) {
        self.pending_prompts.remove(scope);
        self.pending_prompt_ts.remove(scope);
    }

    pub fn take_pending_prompt(
        &mut self,
        scope: &(i64, Option<i64>),
    ) -> Option<PendingTextPrompt> {
        let now = std::time::Instant::now();
        let prompt = self.pending_prompts.remove(scope)?;
        let ts = self.pending_prompt_ts.remove(scope);
        if let Some(t) = ts
            && now.duration_since(t).as_secs() >= 300
        {
            return None;
        }
        Some(prompt)
    }

    pub fn is_pending_prompt_fresh(&self, scope: &(i64, Option<i64>)) -> bool {
        if !self.pending_prompts.contains_key(scope) {
            return false;
        }
        self.pending_prompt_ts
            .get(scope)
            .is_none_or(|t| t.elapsed().as_secs() < 300)
    }
    pub fn prune_callbacks(&mut self) {
        let now=std::time::Instant::now();
        self.callback_expiry.retain(|_,deadline|*deadline>now);
        self.callbacks.retain(|token,_|self.callback_expiry.contains_key(token));
        self.callback_expiry.retain(|token,_|self.callbacks.contains_key(token));
    }

    pub fn register_callback(&mut self, action: PendingCallbackAction) -> String {
        if self.callbacks.len()>=2048 || self.callback_expiry.len()>=2048 {
            self.prune_callbacks();
            if self.callbacks.len()>=2048 && let Some(oldest)=self.callback_expiry.iter().min_by_key(|(_,t)|**t).map(|(key,_)|key.clone()){
                self.callbacks.remove(&oldest);
                self.callback_expiry.remove(&oldest);
            }
        }
        let token = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
        let ttl = match &action {
            PendingCallbackAction::DeleteFriendConfirm{..}|PendingCallbackAction::QuitGroupConfirm{..}=>900,
            _=>86400,
        };
        self.callback_expiry.insert(token.clone(),std::time::Instant::now()+std::time::Duration::from_secs(ttl));
        self.callbacks.insert(token.clone(), action);
        token
    }

    pub fn register_blacklist_target(&mut self, wxid: &str) -> String {
        use sha2::{Digest, Sha256};
        if self.blacklist_targets.len() >= 4096 {
            self.blacklist_targets.clear();
        }
        let digest = Sha256::digest(wxid.as_bytes());
        let tok: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
        self.blacklist_targets.insert(tok.clone(), wxid.to_string());
        tok
    }

    pub fn resolve_blacklist_target(&self, raw_or_tok: &str) -> Option<String> {
        self.blacklist_targets.get(raw_or_tok).cloned()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_directory(
        &mut self,
        scope: DirectoryScope,
        kind: DirectoryKind,
        query: &str,
        requested_page: usize,
        in_group: bool,
        all_items: &[DirectoryItem],
        notice: Option<&str>,
        room_id: Option<String>,
        bound_name: Option<String>,
        parent_token: Option<String>,
        compatibility: bool,
        en: bool,
    ) -> DirectoryView {
        let now = chrono::Utc::now().timestamp();
        self.directories.retain(|_, v| v.expires_at > now);
        if self.directories.len() >= 256 {
            self.directories.clear();
        }

        let total = all_items.len();
        let page_count = (total.div_ceil(DIRECTORY_PAGE_SIZE)).max(1);
        let page = requested_page.clamp(1, page_count);
        let start = (page - 1) * DIRECTORY_PAGE_SIZE;
        let visible: Vec<DirectoryItem> = all_items
            .iter()
            .skip(start)
            .take(DIRECTORY_PAGE_SIZE)
            .cloned()
            .collect();

        let token = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let state = DirectoryState {
            token: token.clone(),
            scope,
            kind,
            query: query.to_string(),
            page,
            room_id,
            bound_name,
            parent_token: parent_token.clone(),
            items: visible.clone(),
            compatibility,
            expires_at: now + DIRECTORY_TTL_SECS,
        };

        let title = kind.title(en);
        let meta = if en {
            format!("Page {page} / {page_count} · {total} entries")
        } else {
            format!("第 {page} / {page_count} 页 · 共 {total} 条")
        };
        let prompt = kind.prompt(in_group, en);

        let mut html_lines = vec![
            format!("<b>{}</b>", escape_html(title)),
            escape_html(&meta),
        ];
        let mut blocks: Vec<Value> = vec![
            json!({ "type": "heading", "size": 4, "text": { "type": "bold", "text": title } }),
            json!({ "type": "footer", "text": format!("{meta} · {prompt}") }),
        ];

        if !query.is_empty() {
            let search_prefix = if en { "Search: " } else { "搜索：" };
            html_lines.push(format!("{search_prefix}<code>{}</code>", escape_html(query)));
            blocks.push(json!({
                "type": "paragraph",
                "text": [search_prefix, { "type": "code", "text": query }]
            }));
        }
        if let Some(n) = notice
            && !n.trim().is_empty()
        {
            html_lines.push(escape_html(n));
            blocks.push(json!({ "type": "footer", "text": n }));
        }
        html_lines.push(escape_html(prompt));

        let mut item_buttons: Vec<InlineButton> = Vec::with_capacity(visible.len());
        let mut table_rows: Vec<Vec<Value>> = Vec::with_capacity(visible.len().div_ceil(2));
        for (idx, item) in visible.iter().enumerate() {
            let label = if item.remark.trim().is_empty() {
                item.action.as_str()
            } else {
                item.remark.as_str()
            };
            let cb = format!("dl:{token}:s:{idx}");
            let rich_cell = json!({
                "text": {
                    "type": "button",
                    "button": {
                        "text": truncate_chars(label, 140),
                        "callback_data": cb,
                        "style": "link"
                    }
                },
                "align": "left",
                "valign": "middle"
            });
            if idx % 2 == 0 {
                table_rows.push(vec![rich_cell]);
            } else if let Some(last_row) = table_rows.last_mut() {
                last_row.push(rich_cell);
            }
            item_buttons.push(InlineButton::callback(truncate_chars(label, 48), cb));
        }
        if table_rows.len() > 1
            && let Some(last_row) = table_rows.last_mut()
            && last_row.len() == 1
        {
            last_row.push(json!({
                "align": "left",
                "valign": "middle"
            }));
        }
        if !table_rows.is_empty() {
            blocks.push(json!({
                "type": "table",
                "is_bordered": true,
                "is_striped": table_rows.len() >= 3,
                "is_compact": true,
                "cells": table_rows
            }));
        }

        if visible.is_empty()
            && (kind == DirectoryKind::Gm || notice.is_none_or(|n| n.trim().is_empty()))
        {
            let empty = kind.empty_text(en);
            html_lines.push(escape_html(empty));
            blocks.push(json!({ "type": "paragraph", "text": empty }));
        }

        let mut rows: Vec<Vec<InlineButton>> = item_buttons
            .chunks(2)
            .map(|c| c.to_vec())
            .collect();

        let mut nav: Vec<(String, String)> = Vec::new();
        if page > 1 {
            nav.push((
                if en { "‹ Previous" } else { "‹ 上一页" }.into(),
                format!("dl:{token}:p:{}", page - 1),
            ));
        }
        if page < page_count {
            nav.push((
                if en { "Next ›" } else { "下一页 ›" }.into(),
                format!("dl:{token}:p:{}", page + 1),
            ));
        }
        let mut shortcuts: Vec<(String, String)> = Vec::new();
        if page > 1 {
            shortcuts.push((
                if en { "« First" } else { "« 首页" }.into(),
                format!("dl:{token}:h"),
            ));
        }
        if !query.is_empty() {
            shortcuts.push((
                if en { "📋 Back to full list" } else { "📋 返回完整列表" }.into(),
                format!("dl:{token}:a"),
            ));
        }
        let parent_row: Vec<(String, String)> = parent_token
            .map(|pt| {
                vec![(
                    if en { "↩️ Back to groups" } else { "↩️ 返回群组列表" }.into(),
                    format!("dl:{pt}:b"),
                )]
            })
            .unwrap_or_default();

        let has_controls = !nav.is_empty() || !shortcuts.is_empty() || !parent_row.is_empty();
        if has_controls {
            blocks.push(json!({ "type": "divider" }));
        }
        for ctrl_row in [&nav, &shortcuts, &parent_row] {
            if ctrl_row.is_empty() {
                continue;
            }
            rows.push(
                ctrl_row
                    .iter()
                    .map(|(text, cb)| InlineButton::callback(text.clone(), cb.clone()))
                    .collect(),
            );
            let rich_btns: Vec<Value> = ctrl_row
                .iter()
                .map(|(text, cb)| {
                    json!({
                        "text": text,
                        "callback_data": cb
                    })
                })
                .collect();
            blocks.push(json!({
                "type": "buttons",
                "align": "left",
                "buttons": rich_btns
            }));
        }

        self.directories.insert(token.clone(), state.clone());

        DirectoryView {
            rich_message: json!({ "blocks": blocks, "skip_entity_detection": true }),
            rich_reply_markup: InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                if en {
                    "🔁 Compatibility mode"
                } else {
                    "🔁 兼容模式"
                },
                format!("dl:{token}:c"),
            )]),
            html: html_lines.join("\n"),
            reply_markup: InlineKeyboardMarkup { rows },
            state,
        }
    }

    pub fn resolve_directory(
        &mut self,
        scope: &DirectoryScope,
        data: &str,
    ) -> Option<DirectoryResolution> {
        let now = chrono::Utc::now().timestamp();
        self.directories.retain(|_, v| v.expires_at > now);
        let rest = data.strip_prefix("dl:")?;
        let mut parts = rest.split(':');
        let token = parts.next()?;
        let op = parts.next()?;
        let state = self.directories.get(token)?.clone();
        if state.scope.chat_id != scope.chat_id
            || state.scope.thread_id != scope.thread_id
            || state.scope.user_id != scope.user_id
            || state.scope.account_id != scope.account_id
        {
            return None;
        }
        match op {
            "p" => {
                let page = parts.next()?.parse::<usize>().ok()?;
                (page >= 1).then_some(DirectoryResolution::Page { state, page })
            }
            "s" => {
                let idx = parts.next()?.parse::<usize>().ok()?;
                let item = state.items.get(idx)?.clone();
                Some(DirectoryResolution::Select { state, item })
            }
            "b" => Some(DirectoryResolution::Back { state }),
            "h" => Some(DirectoryResolution::Home { state }),
            "a" => Some(DirectoryResolution::All { state }),
            "c" => Some(DirectoryResolution::Compat { state }),
            _ => None,
        }
    }
}

// -----------------------------------------------------------------------------
// Exact `origin/v6` Telegram Command Menu & `/help` (`TelegramCommandHelper.ts`)
// -----------------------------------------------------------------------------

const V6_COMMAND_SECTIONS: &[(&str, &[(&str, &str)])] = &[
    (
        "只读查询",
        &[
            ("info", "查看当前绑定的微信资料；群聊附成员列表"),
            ("contacts", "查看联系人详情（含企业微信，只读）"),
            ("members", "查看微信群成员（只读）"),
        ],
    ),
    (
        "查找与绑定",
        &[
            ("user", "选择微信联系人：绑定当前群或创建 Telegram 群"),
            ("room", "选择微信群：绑定当前群或创建 Telegram 群"),
            ("official", "选择微信公众号并绑定或创建会话"),
            ("sync", "从微信接口同步联系人、群组及群成员最新信息"),
        ],
    ),
    (
        "消息转发",
        &[
            ("message", "设置是否接收微信 → Telegram 的消息"),
            ("blacklist", "黑名单管理（增删改查屏蔽列表，含群内已屏蔽会话）"),
            ("forward", "设置是否将其他 Telegram 群成员的消息转发到微信"),
            ("revoke", "撤回消息"),
            ("location", "回复旧位置卡片，恢复可转发的地点"),
        ],
    ),
    (
        "互动与工具",
        &[
            ("add", "根据手机号添加好友，在后面加上你需要添加用户的手机号"),
            ("creategroup", "选择好友创建微信群聊"),
            ("group", "群/好友管理面板（改群名/群公告/群备注/邀人/退群/删好友）"),
            ("invite", "邀请好友加入当前微信群聊"),
            ("announce", "修改当前微信群公告（仅群主/管理员）"),
            ("quitgroup", "退出当前微信群聊（二次确认）"),
            ("remark", "修改当前好友备注（传 - 清空）"),
            ("nick", "修改我在当前微信群的昵称（传 - 清空）"),
            ("at", "在微信群聊中 @ 群成员或 @所有人"),
            ("follow", "扫码关注公众号"),
            ("getqr", "获取我的二维码名片"),
            ("ai", "AI 回复建议"),
            ("solitaire", "发起微信群接龙"),
            ("join", "用自定义内容参与接龙"),
            ("moments", "查看联系人朋友圈与本地归档"),
            ("savemoments", "保存指定联系人当前可见的朋友圈"),
        ],
    ),
    (
        "登录、设置与帮助",
        &[
            ("start", "开始"),
            ("login", "登录"),
            ("relogin", "二次登录（意外掉线时使用）"),
            ("settings", "程序设置"),
            ("forum", "全量话题聚合模式、双向记录迁移与当前会话切换"),
            ("popout", "将当前话题提取为独立群（复用原归档群并增量同步）"),
            ("fold", "将当前独立群收进话题群（支持增量同步或仅留链接）"),
            ("display", "Telegram 展示模式与会员状态"),
            ("help", "帮助"),
        ],
    ),
    (
        "解绑、解散与退出",
        &[
            ("unbind", "解绑群组"),
            ("quit", "解散当前 Telegram 群并解绑（不会解散微信群）"),
            ("orphans", "扫描并清理未绑定的双人孤儿群"),
            ("logout", "退出登录并清空缓存"),
        ],
    ),
];

pub fn v6_command_sections() -> &'static [(&'static str, &'static [(&'static str, &'static str)])] {
    V6_COMMAND_SECTIONS
}

pub fn v6_bot_commands() -> Vec<BotCommand> {
    V6_COMMAND_SECTIONS
        .iter()
        .flat_map(|(_, items)| {
            items.iter().map(|(cmd, desc)| BotCommand {
                command: (*cmd).to_string(),
                description: (*desc).to_string(),
            })
        })
        .collect()
}

pub fn v6_help_html() -> String {
    V6_COMMAND_SECTIONS
        .iter()
        .map(|(section, items)| {
            let mut lines = Vec::with_capacity(items.len() + 1);
            lines.push(format!("<b>{}</b>", escape_html(section)));
            for (cmd, desc) in *items {
                lines.push(format!("/{cmd} — {}", escape_html(desc)));
            }
            lines.join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

// -----------------------------------------------------------------------------
// Exact `origin/v6` `/settings`, `/message`, `/forward` cards
// -----------------------------------------------------------------------------

/// Returns `(html, rich_html, reply_markup)` matching `origin/v6:renderSettingsCard`.
pub fn render_settings_card(cfg: &BotRuntimeConfig) -> (String, String, InlineKeyboardMarkup) {
    let entries: &[(&str, &str, bool)] = &[
        ("receivePublicAccount", "公众号消息", cfg.receive_public_account),
        (
            "onlyReceiveOfficialNotify",
            "仅公众号通知",
            cfg.only_receive_official_notify,
        ),
        ("emojiPicture", "表情图片链接", cfg.emoji_picture),
        ("selfMessage", "转发自己消息", cfg.self_message),
        ("syncWechat", "启动同步群组", cfg.sync_wechat),
        (
            "deleteAvatarNotices",
            "删头像通知",
            cfg.delete_avatar_notices,
        ),
        ("deleteTitleNotices", "删改名通知", cfg.delete_title_notices),
        ("autoTranscript", "语音转文字", cfg.auto_transcript),
        ("botUiEmoji", "界面 Emoji", cfg.bot_ui_emoji),
        (
            "collapseConsecutiveSender",
            "折叠重复名称",
            cfg.collapse_consecutive_sender,
        ),
        ("autoArchive", "7天自动归档", cfg.auto_archive),
    ];

    let enabled = entries.iter().filter(|(_, _, on)| *on).count();
    let total = entries.len();
    let en = cfg.language.starts_with("en");
    let summary = if en {
        format!("{enabled} / {total} enabled · Tap to toggle")
    } else {
        format!("已开启 {enabled} / {total} 项 · 点击开关即时生效")
    };

    let mut cells: Vec<InlineButton> = entries
        .iter()
        .map(|(key, short_label, on)| {
            let mark = if *on { "✓ " } else { "○ " };
            let label = if en {
                crate::commands::welcome::english(key)
            } else {
                *short_label
            };
            InlineButton::callback(format!("{mark}{label}"), format!("st:{key}"))
        })
        .collect();

    let lang_label = if cfg.language.starts_with("en") {
        "Language · English"
    } else {
        "语言 · 中文"
    };
    let lang_btn = InlineButton::callback(lang_label, "lang:switch");
    let done_btn =
        InlineButton::callback(if en { "Done" } else { "完成" }, "st:close").with_style("primary");

    let mut rows: Vec<Vec<InlineButton>> = Vec::new();
    if cells.len().is_multiple_of(2) {
        for chunk in cells.chunks(2) {
            rows.push(chunk.to_vec());
        }
        rows.push(vec![lang_btn, done_btn]);
    } else {
        cells.push(lang_btn);
        for chunk in cells.chunks(2) {
            rows.push(chunk.to_vec());
        }
        rows.push(vec![done_btn]);
    }

    let title = if en { "Program settings" } else { "程序设置" };
    let html = format!("<b>{title}</b>\n{}", escape_html(&summary));
    let rich_html = format!(
        "<h4><b>{title}</b></h4>\n<footer>{}</footer>",
        escape_html(&summary)
    );
    (html, rich_html, InlineKeyboardMarkup { rows })
}

pub fn apply_settings_toggle(cfg: &mut BotRuntimeConfig, key: &str) -> Option<&'static str> {
    let en = cfg.language.starts_with("en");
    match key {
        "receivePublicAccount" | "receive_public_account" => {
            cfg.receive_public_account = !cfg.receive_public_account;
            Some(if en {
                "Receive official account messages"
            } else {
                "接收公众号消息"
            })
        }
        "onlyReceiveOfficialNotify" | "only_receive_official_notify" => {
            cfg.only_receive_official_notify = !cfg.only_receive_official_notify;
            Some(if en {
                "Official accounts: notifications only"
            } else {
                "公众号仅接收通知消息"
            })
        }
        "emojiPicture" | "emoji_picture" => {
            cfg.emoji_picture = !cfg.emoji_picture;
            Some(if en {
                "Show WeChat emoji as image links"
            } else {
                "微信emoji以图片链接显示"
            })
        }
        "selfMessage" | "self_message" => {
            cfg.self_message = !cfg.self_message;
            Some(if en {
                "Forward your own WeChat messages"
            } else {
                "转发自己在微信发送的消息"
            })
        }
        "syncWechat" | "sync_wechat" => {
            cfg.sync_wechat = !cfg.sync_wechat;
            Some(if en {
                "Sync group info on startup"
            } else {
                "启动时同步群组信息"
            })
        }
        "deleteAvatarNotices" | "delete_avatar_notices" => {
            cfg.delete_avatar_notices = !cfg.delete_avatar_notices;
            Some(if en {
                "Auto-delete avatar change notices"
            } else {
                "自动删除联系人头像更换通知"
            })
        }
        "deleteTitleNotices" | "delete_title_notices" => {
            cfg.delete_title_notices = !cfg.delete_title_notices;
            Some(if en {
                "Auto-delete name change notices"
            } else {
                "自动删除名称更改通知"
            })
        }
        "autoTranscript" | "auto_transcript" => {
            cfg.auto_transcript = !cfg.auto_transcript;
            Some(if en {
                "Voice to text"
            } else {
                "语音转文字"
            })
        }
        "botUiEmoji" | "bot_ui_emoji" => {
            cfg.bot_ui_emoji = !cfg.bot_ui_emoji;
            Some(if en {
                "Show Bot UI Emoji"
            } else {
                "Bot 界面展示 Emoji"
            })
        }
        "collapseConsecutiveSender" | "collapse_consecutive_sender" => {
            cfg.collapse_consecutive_sender = !cfg.collapse_consecutive_sender;
            Some(if en {
                "Collapse consecutive sender names"
            } else {
                "折叠连续发言人名称"
            })
        }
        "autoArchive" | "auto_archive" => {
            cfg.auto_archive = !cfg.auto_archive;
            Some(if en {
                "Auto-archive after 7 days inactive"
            } else {
                "7 天无消息自动归档"
            })
        }
        _ => None,
    }
}

/// Exact `origin/v6` `/message` receive status toggle card.
pub fn render_receive_status_card(
    is_receive: bool,
    key: &str,
    en: bool,
) -> (String, String, InlineKeyboardMarkup) {
    let status = if en {
        if is_receive {
            "Receiving messages"
        } else {
            "Blocking messages"
        }
    } else if is_receive {
        "接收消息"
    } else {
        "屏蔽消息"
    };
    let note = if en {
        if is_receive {
            "Turn off to pause forwarding new messages from this WeChat chat."
        } else {
            "Turn on to resume forwarding new messages from this WeChat chat."
        }
    } else if is_receive {
        "关闭后将暂停把此微信群的新消息同步到本群。"
    } else {
        "开启后将恢复把此微信群的新消息同步到本群。"
    };
    let title = if en {
        "Whether to receive messages from this group"
    } else {
        "是否接收该群组消息"
    };
    let status_label = if en { "Current" } else { "当前状态" };
    let sep = if en { ": " } else { "：" };
    let html = format!(
        "<b>{}</b>\n{status_label}{sep}<b>{}</b>",
        escape_html(title),
        escape_html(status)
    );
    let rich_html = build_rich_status_card_html(title, None, status_label, status, Some(note));
    let btn_label = if en {
        if is_receive {
            "🔕 Switch to Blocking messages".to_string()
        } else {
            "🔔 Switch to Receiving messages".to_string()
        }
    } else if is_receive {
        "🔕 切换为屏蔽消息".to_string()
    } else {
        "🔔 切换为接收消息".to_string()
    };
    let btn = InlineButton::callback(btn_label, format!("message:{key}"))
        .with_style(if is_receive { "danger" } else { "primary" });
    (html, rich_html, InlineKeyboardMarkup::single_row(vec![btn]))
}

/// Exact `origin/v6` `/forward` forward-others toggle card.
pub fn render_forward_status_card(
    is_forward_others: bool,
    key: &str,
    en: bool,
) -> (String, String, InlineKeyboardMarkup) {
    let status = if en {
        if is_forward_others {
            "Forward"
        } else {
            "Do not forward"
        }
    } else if is_forward_others {
        "转发"
    } else {
        "不转发"
    };
    let note = if en {
        if is_forward_others {
            "Messages from other Telegram group members are relayed to WeChat."
        } else {
            "Only your own messages are relayed to WeChat."
        }
    } else if is_forward_others {
        "当前会转发本群其他 Telegram 成员的消息到微信。"
    } else {
        "当前仅转发你自己的消息到微信。"
    };
    let title = if en {
        "Whether to forward messages from others in the group"
    } else {
        "是否转发群组内其他人的消息"
    };
    let status_label = if en { "Current" } else { "当前状态" };
    let sep = if en { ": " } else { "：" };
    let html = format!(
        "<b>{}</b>\n{status_label}{sep}<b>{}</b>",
        escape_html(title),
        escape_html(status)
    );
    let rich_html = build_rich_status_card_html(title, None, status_label, status, Some(note));
    let btn_label = if en {
        if is_forward_others {
            "🚫 Switch to Do not forward".to_string()
        } else {
            "➡️ Switch to Forward".to_string()
        }
    } else if is_forward_others {
        "🚫 切换为不转发".to_string()
    } else {
        "➡️ 切换为转发".to_string()
    };
    let btn = InlineButton::callback(btn_label, format!("forward:{key}"))
        .with_style(if is_forward_others { "danger" } else { "primary" });
    (html, rich_html, InlineKeyboardMarkup::single_row(vec![btn]))
}

#[cfg(test)]
mod callback_tests {
    use super::*;
    #[test]
    fn expired_confirmation_is_removed_without_clearing_other_menus() {
        let mut state=InteractionStore::default();
        let action=PendingCallbackAction::DeleteFriendConfirm{wxid:"id".into(),display_name:"test".into()};
        let expired=state.register_callback(action.clone());
        let valid=state.register_callback(action);
        state.callback_expiry.insert(expired.clone(),std::time::Instant::now());
        state.prune_callbacks();
        assert!(!state.callbacks.contains_key(&expired));
        assert!(state.callbacks.contains_key(&valid));
    }

    #[test]
    fn directory_rich_uses_aligned_table_without_numbers_and_divides_action_buttons() {
        let mut store = InteractionStore::default();
        let items: Vec<DirectoryItem> = (1..=35)
            .map(|i| DirectoryItem {
                remark: format!("好友{i}"),
                action: format!("wxid_{i}"),
                avatar_url: String::new(),
            })
            .collect();
        let view = store.render_directory(
            DirectoryScope {
                chat_id: 100,
                user_id: 200,
                thread_id: None,
                account_id: Some("self".into()),
            },
            DirectoryKind::Us,
            "好友",
            2,
            false,
            &items,
            None,
            None,
            None,
            None,
            false,
            false,
        );
        let blocks = view.rich_message["blocks"].as_array().unwrap();
        let table_idx = blocks
            .iter()
            .position(|b| b["type"] == "table")
            .expect("directory list must render as a table block");
        let divider_idx = blocks
            .iter()
            .position(|b| b["type"] == "divider")
            .expect("action controls must be separated from the table by a divider");
        let buttons_idx = blocks
            .iter()
            .position(|b| b["type"] == "buttons")
            .expect("action controls must render as a buttons block");
        assert!(table_idx < divider_idx && divider_idx < buttons_idx);

        // Page 2 has 5 items -> 3 rows, last row padded with empty aligned cell, no numeric prefixes.
        let cells = blocks[table_idx]["cells"].as_array().unwrap();
        assert_eq!(cells.len(), 3);
        assert_eq!(cells[2].as_array().unwrap().len(), 2);
        assert!(cells[2][1].get("text").is_none());
        let first_text = cells[0][0]["text"]["button"]["text"].as_str().unwrap();
        assert_eq!(first_text, "好友31");
    }
}

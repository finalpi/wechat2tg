use crate::types::{ApiResponse, ChatRoomMeta, ProxyInfo, QrLoginInfo, SendReceipt, SyncData};
#[path = "friends.rs"]
mod friends;
#[path = "group_management.rs"]
mod group_management;
use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use bridge_core::{Contact, ContactKind, Room, RoomMember, normalize_verify_flag};
use chrono::Utc;
use reqwest::Client;
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use std::time::Duration;

/// One page of contact `VerifyFlag` entries from `POST /Directory/Query`.
#[derive(Debug, Clone)]
pub struct DirectoryContactsPage {
    pub raw_count: usize,
    pub total: usize,
    pub flags: Vec<(String, i32)>,
}

/// Extended profile fields returned by `/Friend/GetContractDetail` for Contact Detail & New-Friend cards.
#[derive(Debug, Clone, Default)]
pub struct ContactProfile {
    pub sex: i32,
    pub region: String,
    pub signature: String,
    pub description: String,
    pub nickname: String,
    pub remark: String,
    pub alias: String,
    pub avatar_url: String,
}

/// Outcome of calling `/TenPay/Collectmoney`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferSubmitOutcome {
    /// Outer HTTP 200 / Code 0 returned; receipt still needs WeChat native `paySubType=3` confirmation.
    SubmittedPendingReceipt,
    /// Pad server returned 404/405.
    Unavailable(String),
    /// Server/TenPay explicitly rejected the transfer acceptance.
    Failed(String),
    /// Network timeout or ambiguous response; do not retry blindly.
    Unknown,
}

#[derive(Clone)]
pub struct WechatPadClient {
    base_url: String,
    http: Client,
    no_redirect_http: Client,
    proxy: Option<ProxyInfo>,
    send_timeout: Duration,
    connect_retries: u32,
}

impl WechatPadClient {
    pub fn new(base_url: impl Into<String>, proxy: Option<ProxyInfo>) -> Result<Self> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(90))
            .pool_idle_timeout(Duration::from_secs(60))
            .build()?;
        let no_redirect_http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(90))
            .pool_idle_timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            http,
            no_redirect_http,
            proxy: proxy.filter(ProxyInfo::is_configured),
            send_timeout: Duration::from_secs(30),
            connect_retries: 3,
        })
    }

    pub fn with_send_settings(
        mut self,
        saved: &std::collections::BTreeMap<String, String>,
    ) -> Self {
        let value = |k: &str| {
            std::env::var(k)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .or_else(|| saved.get(k).cloned())
        };
        if let Some(ms) = value("SEND_TO_WX_TIMEOUT").and_then(|n| n.trim().parse::<u64>().ok()) {
            self.send_timeout = Duration::from_millis(ms.clamp(1000, 3600000));
        }
        if let Some(n) = value("SEND_TO_WX_MAX_RETRIES").and_then(|n| n.trim().parse().ok()) {
            self.connect_retries = n;
        }
        self
    }

    // Replay JSON only on pre-connect failures. An error after writing or
    // receiving any HTTP response is not proof that WeChat rejected the send.
    async fn submit_message(&self, request: reqwest::RequestBuilder) -> Result<ApiResponse<Value>> {
        let mut request = request.build()?;
        let mut failures = 0u32;
        loop {
            let retry = request.try_clone();
            match self.http.execute(request).await {
                Ok(resp) => return Ok(resp.error_for_status()?.json().await?),
                Err(err)
                    if err.is_connect()
                        && (self.connect_retries == 0 || failures < self.connect_retries)
                        && retry.is_some() =>
                {
                    request = retry.expect("clonable JSON request");
                    let seconds = (1u64 << failures.min(6)).min(60);
                    failures = failures.saturating_add(1);
                    tokio::time::sleep(Duration::from_secs(seconds)).await;
                }
                Err(err) => return Err(err.into()),
            }
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    /// Queries `/Tools/Version` to detect protocol generation (`"857"` vs newer).
    pub async fn server_version(&self) -> Option<String> {
        let resp: ApiResponse<Value> = self
            .http
            .get(self.url("/Tools/Version"))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        if resp.code != 0 || !resp.success {
            return None;
        }
        resp.data
            .and_then(|v| match v {
                Value::String(s) => Some(s.trim().to_string()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .filter(|s| !s.is_empty())
    }

    pub async fn get_qr(
        &self,
        device_type: &str,
        device_id: &str,
        device_name: &str,
    ) -> Result<QrLoginInfo> {
        let lower = device_type.to_ascii_lowercase();
        let endpoint = match lower.as_str() {
            "mac" => "/Login/LoginGetQRMac",
            "win" => "/Login/LoginGetQRWin",
            "winunified" => "/Login/LoginGetQRWinUnified",
            "winuwp" => "/Login/LoginGetQRWinUwp",
            "car" => "/Login/LoginGetQRCar",
            "pad" => "/Login/LoginGetQRPad",
            "padx" => "/Login/LoginGetQRPadx",
            "ipadx" => {
                if self.server_version().await.is_some_and(|v| v != "857") {
                    "/Login/LoginGetQRNotCodePush"
                } else {
                    "/Login/LoginGetQRx"
                }
            }
            _ => "/Login/LoginGetQR",
        };
        let proxy = self.proxy.clone().unwrap_or_default();
        let body = json!({
            "DeviceID": device_id,
            "DeviceName": device_name,
            "Proxy": {
                "ProxyIp": proxy.proxy_ip,
                "ProxyUser": proxy.proxy_user,
                "ProxyPassword": proxy.proxy_password,
            }
        });
        let resp: ApiResponse<QrLoginInfo> = self
            .http
            .post(self.url(endpoint))
            .json(&body)
            .send()
            .await?
            .json()
            .await?;
        if resp.code != 0 || !resp.success {
            bail!("get_qr failed ({}): {}", resp.code, resp.message);
        }
        resp.data.context("get_qr missing Data payload")
    }

    /// Reads the server-cached device fingerprint (`Deviceid_str`, `DeviceName`) so
    /// subsequent logins reuse the exact same device identity and avoid WeChat risk control.
    pub async fn get_cache_info(&self, wxid: &str) -> Result<Option<(String, String)>> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Login/GetCacheInfo"))
            .query(&[("wxid", wxid)])
            .send()
            .await?
            .json()
            .await?;
        if resp.code != 0 || !resp.success {
            return Ok(None);
        }
        let Some(data) = resp.data else {
            return Ok(None);
        };
        let dev_id = data
            .get("Deviceid_str")
            .or_else(|| data.get("DeviceId"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let dev_name = data
            .get("DeviceName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if dev_id.is_empty() && dev_name.is_empty() {
            return Ok(None);
        }
        Ok(Some((dev_id, dev_name)))
    }

    /// Triggers phone-side awaken login (`/Login/LoginAwaken`) without changing device fingerprint.
    pub async fn awaken_login(&self, wxid: &str) -> Result<ApiResponse<Value>> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Login/LoginAwaken"))
            .query(&[("wxid", wxid)])
            .send()
            .await?
            .json()
            .await?;
        Ok(resp)
    }

    pub async fn check_qr(&self, uuid: &str) -> Result<ApiResponse<Value>> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Login/LoginCheckQR"))
            .query(&[("uuid", uuid)])
            .send()
            .await?
            .json()
            .await?;
        Ok(resp)
    }

    pub async fn twice_auto_auth(&self, wxid: &str) -> Result<ApiResponse<Value>> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Login/LoginTwiceAutoAuth"))
            .query(&[("wxid", wxid)])
            .send()
            .await?
            .json()
            .await?;
        Ok(resp)
    }

    pub async fn heartbeat(&self, wxid: &str) -> Result<ApiResponse<Value>> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Login/HeartBeat"))
            .query(&[("wxid", wxid)])
            .send()
            .await?
            .json()
            .await?;
        Ok(resp)
    }

    /// Verifies BOTH outer `Code == 0 && Success == true` AND inner `Data.BaseResponse.ret == 0`
    /// (matching `v6:wx2tg-puppet/dist/index.js:702-732`).
    pub async fn heartbeat_alive(&self, wxid: &str) -> Result<bool> {
        let resp = self.heartbeat(wxid).await?;
        if resp.code != 0 || !resp.success {
            return Ok(false);
        }
        if let Some(base_ret) = resp.data.as_ref().and_then(|d| {
            d.pointer("/BaseResponse/ret")
                .or_else(|| d.pointer("/BaseResponse/Ret"))
                .or_else(|| d.pointer("/baseResponse/ret"))
                .and_then(Value::as_i64)
        }) {
            return Ok(base_ret == 0);
        }
        Ok(true)
    }

    pub async fn enable_auto_heartbeat(&self, wxid: &str) -> Result<ApiResponse<Value>> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Login/AutoHeartBeat"))
            .query(&[("wxid", wxid)])
            .send()
            .await?
            .json()
            .await?;
        Ok(resp)
    }

    /// Logs out the WeChat session (`/Login/LogOut`).
    pub async fn logout(&self, wxid: &str) -> Result<()> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Login/LogOut"))
            .query(&[("wxid", wxid)])
            .timeout(Duration::from_secs(15))
            .send()
            .await?
            .json()
            .await?;
        if resp.code != 0 || !resp.success {
            bail!("LogOut failed ({}): {}", resp.code, resp.message);
        }
        Ok(())
    }

    pub async fn sync_messages(&self, wxid: &str) -> Result<ApiResponse<SyncData>> {
        let resp: ApiResponse<SyncData> = self
            .http
            .post(self.url("/Msg/Sync"))
            .json(&json!({
                "Wxid": wxid,
                "Scene": 0,
                "Synckey": ""
            }))
            .send()
            .await?
            .json()
            .await?;
        Ok(resp)
    }

    pub async fn get_contact_list(
        &self,
        wxid: &str,
        wx_seq: i64,
        room_seq: i64,
    ) -> Result<ApiResponse<Value>> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Friend/GetContractList"))
            .json(&json!({
                "Wxid": wxid,
                "CurrentWxcontactSeq": wx_seq,
                "CurrentChatRoomContactSeq": room_seq
            }))
            .send()
            .await?
            .json()
            .await?;
        Ok(resp)
    }

    pub async fn get_contact_details(
        &self,
        wxid: &str,
        target_wxids: &[String],
    ) -> Result<(Vec<Contact>, Vec<Room>)> {
        let (contacts, rooms, _) = self.get_contact_details_with_ext(wxid, target_wxids).await?;
        Ok((contacts, rooms))
    }

    pub async fn get_contact_details_with_ext(
        &self,
        wxid: &str,
        target_wxids: &[String],
    ) -> Result<(
        Vec<Contact>,
        Vec<Room>,
        Vec<(String, bridge_core::ParsedOfficialExt)>,
    )> {
        if target_wxids.is_empty() {
            return Ok((Vec::new(), Vec::new(), Vec::new()));
        }
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Friend/GetContractDetail"))
            .timeout(Duration::from_secs(15))
            .json(&json!({
                "Wxid": wxid,
                "ChatRoom": "",
                "Towxids": target_wxids.join(",")
            }))
            .send()
            .await?
            .json()
            .await?;
        if resp.code != 0 {
            bail!("GetContractDetail failed ({}): {}", resp.code, resp.message);
        }

        let now = Utc::now().timestamp();
        let mut contacts = Vec::new();
        let mut rooms = Vec::new();
        let mut official_exts = Vec::new();
        let list = resp
            .data
            .as_ref()
            .and_then(|d| d.get("ContactList"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        for item in list {
            let user_name = item
                .pointer("/UserName/string")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if user_name.is_empty() {
                continue;
            }
            let nickname = item
                .pointer("/NickName/string")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let remark = item
                .pointer("/Remark/string")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let alias = item
                .get("Alias")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let avatar_url = item
                .get("SmallHeadImgUrl")
                .or_else(|| item.get("BigHeadImgUrl"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let verify_flag = item
                .get("VerifyFlag")
                .and_then(Value::as_i64)
                .and_then(normalize_verify_flag);

            if user_name.ends_with("@chatroom") || user_name.ends_with("@im.chatroom") {
                let member_count = item
                    .pointer("/NewChatroomData/MemberCount")
                    .and_then(Value::as_i64)
                    .unwrap_or(0) as i32;
                rooms.push(Room {
                    chatroom_id: user_name,
                    name: nickname,
                    remark,
                    avatar_url,
                    member_count,
                    updated_at: now,
                });
            } else {
                if bridge_core::is_official_verify_flag(verify_flag) == Some(true)
                    && let Some(ext_raw) = item
                        .pointer("/CustomizedInfo/ExternalInfo")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                {
                    let parsed = bridge_core::parse_official_external_info(ext_raw);
                    if parsed.service_type.is_some() || parsed.menu_json.is_some() {
                        official_exts.push((user_name.clone(), parsed));
                    }
                }
                let kind = ContactKind::classify(&user_name, verify_flag);
                contacts.push(Contact {
                    wxid: user_name,
                    nickname,
                    remark,
                    alias,
                    avatar_url,
                    verify_flag,
                    kind,
                    updated_at: now,
                });
            }
        }
        // Also parse OpenIMContactList for WeCom (@openim) accounts when returned by wx2tg-server.
        let openim_list = resp
            .data
            .as_ref()
            .and_then(|d| d.get("OpenIMContactList"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for item in openim_list {
            let user_name = json_string_field(&item, "tpUserName")
                .or_else(|| json_string_field(&item, "UserName"))
                .unwrap_or_default();
            if user_name.is_empty() {
                continue;
            }
            let nickname = json_string_field(&item, "nickname")
                .or_else(|| json_string_field(&item, "NickName"))
                .unwrap_or_default();
            let remark = json_string_field(&item, "remark")
                .or_else(|| json_string_field(&item, "Remark"))
                .unwrap_or_default();
            let avatar_url = json_string_field(&item, "smallHeadimg")
                .or_else(|| json_string_field(&item, "bigHeadimg"))
                .or_else(|| json_string_field(&item, "SmallHeadImgUrl"))
                .or_else(|| json_string_field(&item, "BigHeadImgUrl"))
                .unwrap_or_default();
            // Merge into any existing `ContactList` stub for this `@openim` contact instead of
            // discarding `OpenIMContactList` (`v6:WechatSyncService.ts:130-156`).
            if let Some(existing) = contacts.iter_mut().find(|c| c.wxid == user_name) {
                if existing.nickname.trim().is_empty() && !nickname.is_empty() {
                    existing.nickname = nickname;
                }
                if existing.remark.trim().is_empty() && !remark.is_empty() {
                    existing.remark = remark;
                }
                if existing.avatar_url.trim().is_empty() && !avatar_url.is_empty() {
                    existing.avatar_url = avatar_url;
                }
                if existing.verify_flag.is_none() {
                    existing.verify_flag = Some(0);
                }
                continue;
            }
            let kind = ContactKind::classify(&user_name, Some(0));
            contacts.push(Contact {
                wxid: user_name,
                nickname,
                remark,
                alias: String::new(),
                avatar_url,
                verify_flag: Some(0),
                kind,
                updated_at: now,
            });
        }
        Ok((contacts, rooms, official_exts))
    }

    /// Queries the `wx2tg-server` contact directory (`POST /Directory/Query`, `Kind="contact"`)
    /// to backfill authoritative server `verify_flag` values in bulk.
    /// Exact parity with `origin/v6:src/service/WechatAccountClassificationService.ts`.
    pub async fn query_directory_contacts(
        &self,
        wxid: &str,
        limit: usize,
        offset: usize,
        timeout: Duration,
    ) -> Result<DirectoryContactsPage> {
        let resp: Value = self
            .http
            .post(self.url("/Directory/Query"))
            .timeout(timeout)
            .json(&json!({
                "Wxid": wxid,
                "Kind": "contact",
                "Limit": limit,
                "Offset": offset,
            }))
            .send()
            .await
            .context("POST /Directory/Query failed")?
            .json()
            .await
            .context("invalid JSON from /Directory/Query")?;

        if resp.get("Success").and_then(Value::as_bool) == Some(false)
            || resp
                .get("Code")
                .and_then(Value::as_i64)
                .is_some_and(|c| c != 0)
        {
            bail!("Directory/Query unavailable");
        }
        let data = resp
            .get("Data")
            .context("Directory/Query missing Data payload")?;
        let raw_list = data
            .get("list")
            .and_then(Value::as_array)
            .context("Directory/Query missing Data.list")?;
        let total = data
            .get("total")
            .and_then(Value::as_i64)
            .filter(|t| *t >= 0)
            .context("Directory/Query invalid Data.total")? as usize;

        let mut flags = Vec::new();
        for row in raw_list {
            let acct_ok = row
                .get("account_wxid")
                .and_then(Value::as_str)
                .is_some_and(|a| a == wxid);
            let kind_ok = row
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| k == "contact");
            let not_deleted = match row.get("deleted") {
                Some(Value::Bool(false)) => true,
                Some(Value::Number(n)) => n.as_i64() == Some(0),
                _ => false,
            };
            if !acct_ok || !kind_ok || !not_deleted {
                continue;
            }
            let Some(item_wxid) = row.get("wxid").and_then(Value::as_str) else {
                continue;
            };
            if item_wxid.is_empty()
                || item_wxid.ends_with("@chatroom")
                || item_wxid.ends_with("@im.chatroom")
            {
                continue;
            }
            if let Some(vf) = row
                .pointer("/profile/verify_flag")
                .and_then(Value::as_i64)
                .and_then(normalize_verify_flag)
            {
                flags.push((item_wxid.to_string(), vf));
            }
        }
        Ok(DirectoryContactsPage {
            raw_count: raw_list.len(),
            total,
            flags,
        })
    }

    /// Downloads an HTTP(S) image/resource (such as WeChat `wx.qlogo.cn` avatar URLs) and returns `(bytes, content_type)`.
    pub async fn fetch_url_bytes(&self, url: &str) -> Result<(Vec<u8>, String)> {
        self.fetch_url_with_hops(url, Duration::from_secs(12), false, 50 * 1024 * 1024)
            .await
    }

    async fn fetch_url_with_hops(
        &self,
        initial_url: &str,
        timeout: Duration,
        avatar_only: bool,
        max_bytes: usize,
    ) -> Result<(Vec<u8>, String)> {
        let mut current = initial_url.trim().to_string();
        for _hop in 0..=4 {
            if avatar_only {
                if !is_allowed_avatar_url(&current) {
                    bail!("avatar url host not allowed");
                }
            } else {
                validate_remote_media_url(&current)?;
            }
            let parsed = reqwest::Url::parse(&current).context("invalid remote URL")?;
            let host = parsed.host_str().context("missing remote URL host")?;
            let port = parsed.port_or_known_default().unwrap_or(443);
            validate_remote_host_ips(host, port).await?;

            let mut resp = self
                .no_redirect_http
                .get(parsed.clone())
                .timeout(timeout)
                .send()
                .await?;
            if resp.status().is_redirection() {
                let loc = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .context("redirect missing Location header")?;
                let next = parsed.join(loc).context("invalid redirect URL")?;
                current = next.to_string();
                continue;
            }
            if !resp.status().is_success() {
                bail!("HTTP {} fetching {}", resp.status(), current);
            }
            if let Some(len) = resp.content_length()
                && len > max_bytes as u64
            {
                bail!("remote resource exceeds max size ({len} > {max_bytes})");
            }
            let ct = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("image/jpeg")
                .to_string();
            let mut buf = Vec::new();
            while let Some(chunk) = resp.chunk().await? {
                if buf.len().saturating_add(chunk.len()) > max_bytes {
                    bail!("remote resource exceeded max size ({max_bytes})");
                }
                buf.extend_from_slice(&chunk);
            }
            return Ok((buf, ct));
        }
        bail!("too many redirects fetching remote resource")
    }

    pub async fn get_chatroom_members(
        &self,
        wxid: &str,
        chatroom_id: &str,
    ) -> Result<Vec<RoomMember>> {
        let (members, _) = self
            .get_chatroom_members_with_avatars(wxid, chatroom_id)
            .await?;
        Ok(members)
    }

    pub async fn get_chatroom_members_with_avatars(
        &self,
        wxid: &str,
        chatroom_id: &str,
    ) -> Result<(Vec<RoomMember>, std::collections::HashMap<String, String>)> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Group/GetChatRoomMemberDetail"))
            .timeout(Duration::from_secs(15))
            .json(&json!({
                "Wxid": wxid,
                "QID": chatroom_id
            }))
            .send()
            .await?
            .json()
            .await?;
        if resp.code != 0 {
            bail!(
                "GetChatRoomMemberDetail failed ({}): {}",
                resp.code,
                resp.message
            );
        }
        let arr = resp
            .data
            .as_ref()
            .and_then(|d| d.pointer("/NewChatroomData/ChatRoomMember"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut avatars = std::collections::HashMap::new();
        let mut members: Vec<RoomMember> = arr
            .into_iter()
            .filter_map(|m| {
                let member_wxid = json_string_field(&m, "UserName")?;
                if member_wxid.is_empty() {
                    return None;
                }
                if let Some(url) = json_string_field(&m, "SmallHeadImgUrl")
                    .or_else(|| json_string_field(&m, "BigHeadImgUrl"))
                    .or_else(|| json_string_field(&m, "HeadImgUrl"))
                    .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
                {
                    avatars.insert(member_wxid.clone(), url);
                }
                // Match v6 (GroupMemberNameService.ts & mentions.ts): only discard empty or
                // placeholder "no name"; a WeChat user's real nickname may literally be "undefined".
                let nickname = json_string_field(&m, "NickName")
                    .filter(|s| !s.is_empty() && s != "no name" && s != &member_wxid)
                    .unwrap_or_default();
                let display_name = json_string_field(&m, "DisplayName")
                    .filter(|s| !s.is_empty() && s != "no name" && s != &member_wxid)
                    .unwrap_or_default();
                Some(RoomMember {
                    chatroom_id: chatroom_id.to_string(),
                    wxid: member_wxid,
                    nickname,
                    display_name,
                })
            })
            .collect();

        // Enrich unnamed group members (especially WeCom @openim accounts whose NickName
        // is omitted from GetChatRoomMemberDetail) via one batched GetContractDetail call,
        // matching `v6:src/webui/mentions.ts:enrichMissingMemberNames`.
        let missing_ids: Vec<String> = members
            .iter()
            .filter(|m| m.display_name.is_empty() && m.nickname.is_empty())
            .take(20)
            .map(|m| m.wxid.clone())
            .collect();
        if !missing_ids.is_empty()
            && let Ok(detail_resp) = self
                .http
                .post(self.url("/Friend/GetContractDetail"))
                .timeout(Duration::from_secs(10))
                .json(&json!({
                    "Wxid": wxid,
                    "ChatRoom": chatroom_id,
                    "Towxids": missing_ids.join(",")
                }))
                .send()
                .await
            && let Ok(parsed) = detail_resp.json::<ApiResponse<Value>>().await
            && let Some(data) = parsed.data
        {
            let mut resolved: std::collections::HashMap<String, (String, Option<String>)> =
                std::collections::HashMap::new();
            if let Some(list) = data.get("ContactList").and_then(Value::as_array) {
                for raw in list {
                    let Some(id) = json_string_field(raw, "UserName") else {
                        continue;
                    };
                    let nick = json_string_field(raw, "NickName")
                        .filter(|s| !s.is_empty() && s != "no name" && s != &id);
                    let avatar = json_string_field(raw, "SmallHeadImgUrl")
                        .or_else(|| json_string_field(raw, "BigHeadImgUrl"))
                        .filter(|s| s.starts_with("http://") || s.starts_with("https://"));
                    if let Some(n) = nick {
                        resolved.insert(id, (n, avatar));
                    }
                }
            }
            if let Some(list) = data.get("OpenIMContactList").and_then(Value::as_array) {
                for raw in list {
                    let Some(id) = json_string_field(raw, "tpUserName")
                        .or_else(|| json_string_field(raw, "UserName"))
                    else {
                        continue;
                    };
                    let nick = json_string_field(raw, "nickname")
                        .or_else(|| json_string_field(raw, "NickName"))
                        .filter(|s| !s.is_empty() && s != "no name" && s != &id);
                    let avatar = json_string_field(raw, "smallHeadimg")
                        .or_else(|| json_string_field(raw, "bigHeadimg"))
                        .filter(|s| s.starts_with("http://") || s.starts_with("https://"));
                    if let Some(n) = nick {
                        resolved.entry(id).or_insert((n, avatar));
                    }
                }
            }
            for m in &mut members {
                if m.nickname.is_empty()
                    && let Some((nick, avatar)) = resolved.get(&m.wxid)
                {
                    m.nickname = nick.clone();
                    if !avatars.contains_key(&m.wxid)
                        && let Some(url) = avatar
                    {
                        avatars.insert(m.wxid.clone(), url.clone());
                    }
                }
            }
        }
        Ok((members, avatars))
    }

    pub async fn set_chatroom_announcement(
        &self,
        wxid: &str,
        chatroom_id: &str,
        announcement: &str,
    ) -> Result<()> {
        self.set_chatroom_announcement_with_fallback(wxid, chatroom_id, announcement, None)
            .await
    }

    pub async fn set_chatroom_announcement_with_fallback(
        &self,
        wxid: &str,
        chatroom_id: &str,
        announcement: &str,
        cached_owner: Option<&str>,
    ) -> Result<()> {
        let announcement = group_management::clearable(announcement, 2000)?;
        self.require_admin_with_fallback(wxid, chatroom_id, cached_owner)
            .await?;
        let http_resp = self
            .http
            .post(self.url("/Group/SetChatRoomAnnouncement"))
            .timeout(Duration::from_secs(15))
            .json(&json!({
                "Wxid": wxid,
                "QID": chatroom_id,
                "Content": announcement
            }))
            .send()
            .await?;
        if matches!(http_resp.status().as_u16(), 404 | 405) {
            bail!("endpointUnsupported: /Group/SetChatRoomAnnouncement");
        }
        let resp: ApiResponse<Value> = http_resp.error_for_status()?.json().await?;
        if !group_management::accepted(&resp) {
            bail!(
                "SetChatRoomAnnouncement failed ({}): {}",
                resp.code,
                resp.message
            );
        }
        Ok(())
    }

    pub async fn send_text(
        &self,
        wxid: &str,
        to_wxid: &str,
        content: &str,
        at_wxids: &str,
    ) -> Result<SendReceipt> {
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendTxt"))
                    .timeout(self.send_timeout)
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Content": content,
                        "Type": 1,
                        "At": at_wxids
                    })),
            )
            .await?;
        verify_send_receipt("SendTxt", resp, to_wxid)
    }

    pub async fn send_image(
        &self,
        wxid: &str,
        to_wxid: &str,
        image_bytes: &[u8],
    ) -> Result<SendReceipt> {
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/UploadImg"))
                    .timeout(Duration::from_secs(180))
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Base64": B64.encode(image_bytes)
                    })),
            )
            .await?;
        verify_send_receipt("UploadImg", resp, to_wxid)
    }

    pub async fn send_voice(
        &self,
        wxid: &str,
        to_wxid: &str,
        silk_bytes: &[u8],
        duration_ms: u32,
        voice_type: i32,
    ) -> Result<SendReceipt> {
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendVoice"))
                    .timeout(self.send_timeout)
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Base64": B64.encode(silk_bytes),
                        "VoiceTime": duration_ms,
                        "Type": voice_type
                    })),
            )
            .await?;
        verify_send_receipt("SendVoice", resp, to_wxid)
    }

    pub async fn send_file(
        &self,
        wxid: &str,
        to_wxid: &str,
        file_name: &str,
        bytes: Vec<u8>,
    ) -> Result<SendReceipt> {
        const LARGE_FILE_THRESHOLD: usize = 25 * 1024 * 1024 - 16;
        let size = bytes.len() as u64;
        let is_large = bytes.len() >= LARGE_FILE_THRESHOLD;
        let part = Part::bytes(bytes)
            .file_name(file_name.to_string())
            .mime_str("application/octet-stream")?;
        if is_large {
            return self
                .send_large_file_part(wxid, to_wxid, file_name, part, size)
                .await;
        }
        self.send_file_part(wxid, to_wxid, file_name, part).await
    }

    pub async fn send_file_path(
        &self,
        wxid: &str,
        to_wxid: &str,
        file_name: &str,
        path: &std::path::Path,
    ) -> Result<SendReceipt> {
        const LARGE_FILE_THRESHOLD: u64 = 25 * 1024 * 1024 - 16;
        let size = tokio::fs::metadata(path).await?.len();
        let part = Part::file(path)
            .await?
            .file_name(file_name.to_string())
            .mime_str("application/octet-stream")?;
        if size >= LARGE_FILE_THRESHOLD {
            return self
                .send_large_file_part(wxid, to_wxid, file_name, part, size)
                .await;
        }
        self.send_file_part(wxid, to_wxid, file_name, part).await
    }

    /// Streams files >= 25 MiB - 16 via `/Msg/SendLargeFileBinary` (matching `v6:WechatLargeFile.ts`).
    async fn send_large_file_part(
        &self,
        wxid: &str,
        to_wxid: &str,
        file_name: &str,
        part: Part,
        size_bytes: u64,
    ) -> Result<SendReceipt> {
        let form = Form::new()
            .text("wxid", wxid.to_string())
            .text("toWxid", to_wxid.to_string())
            .text("fileName", file_name.to_string())
            .part("file", part);
        // Scale timeout dynamically: 2.5s/MiB + 60s, clamped to [max(send_timeout, 180s), 3600s].
        let mib = size_bytes / (1024 * 1024);
        let min_secs = self.send_timeout.as_secs().clamp(180, 3600);
        let timeout_secs = (mib.saturating_mul(5) / 2 + 60).clamp(min_secs, 3600);
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendLargeFileBinary"))
                    .timeout(Duration::from_secs(timeout_secs))
                    .multipart(form),
            )
            .await?;
        verify_send_receipt("SendLargeFileBinary", resp, to_wxid)
    }

    async fn send_file_part(
        &self,
        wxid: &str,
        to_wxid: &str,
        file_name: &str,
        part: Part,
    ) -> Result<SendReceipt> {
        let form = Form::new()
            .text("wxid", wxid.to_string())
            .part("file", part);

        let upload_resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Tools/UploadFileBinary"))
            .timeout(Duration::from_secs(300))
            .multipart(form)
            .send()
            .await?
            .json()
            .await?;
        if upload_resp.code != 0 || !upload_resp.success {
            bail!(
                "UploadFileBinary failed ({}): {}",
                upload_resp.code,
                upload_resp.message
            );
        }
        let data = upload_resp.data.context("UploadFileBinary missing Data")?;
        let media_id = data
            .get("mediaId")
            .and_then(Value::as_str)
            .context("UploadFileBinary missing mediaId")?;
        let total_len = data.get("totalLen").and_then(Value::as_u64).unwrap_or(0);
        let ext = file_name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");

        let escaped_title = bridge_core::escape_html(file_name);
        let escaped_media_id = bridge_core::escape_html(media_id);
        let escaped_ext = bridge_core::escape_html(ext);
        let xml = format!(
            "<appmsg appid='wxeb7ec651dd0aefa9' sdkver=''><title>{escaped_title}</title><des></des><action></action><type>6</type><content></content><url></url><lowurl></lowurl><appattach><totallen>{total_len}</totallen><attachid>{escaped_media_id}</attachid><fileext>{escaped_ext}</fileext></appattach><extinfo></extinfo></appmsg>"
        );
        let send_resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendApp"))
                    .timeout(self.send_timeout)
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Type": 6,
                        "Xml": xml
                    })),
            )
            .await?;
        verify_send_receipt("SendApp file", send_resp, to_wxid)
    }

    /// Downloads an image via `/Tools/CdnDownloadImage` (primary `v6` image path before chunked DownloadImg).
    pub async fn cdn_download_image(
        &self,
        wxid: &str,
        aes_key: &str,
        file_no: &str,
    ) -> Result<Vec<u8>> {
        if aes_key.trim().is_empty() || file_no.trim().is_empty() {
            bail!("cdn_download_image requires non-empty FileAesKey and FileNo");
        }
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Tools/CdnDownloadImage"))
            .timeout(Duration::from_secs(45))
            .json(&json!({
                "Wxid": wxid,
                "FileAesKey": aes_key,
                "FileNo": file_no,
            }))
            .send()
            .await?
            .json()
            .await?;
        extract_base64_payload(
            &resp,
            &[
                "Image/Image",
                "Image",
                "data/buffer",
                "Data/buffer",
                "Buffer",
                "buffer",
                "Base64",
            ],
        )
    }

    /// Downloads a WeChat image via chunked `/Tools/DownloadImg` (matching `v6` `FileChunkHelper`
    /// 64 KiB section loop and `Data.data.buffer` response shape).
    pub async fn download_image(
        &self,
        wxid: &str,
        to_wxid: &str,
        msg_id: i64,
        total_len: u64,
    ) -> Result<Vec<u8>> {
        if msg_id == 0 {
            bail!("download_image requires non-zero MsgId");
        }
        const CHUNK: u64 = 65536;
        let target_len = if total_len > 0 { total_len } else { CHUNK };
        let mut out = Vec::with_capacity(target_len.min(16 * 1024 * 1024) as usize);
        let mut start_pos: u64 = 0;
        let mut actual_total = total_len;
        for _ in 0..2048 {
            let req_len = if actual_total > 0 {
                (actual_total.saturating_sub(start_pos)).clamp(1, CHUNK)
            } else {
                CHUNK
            };
            let resp: ApiResponse<Value> = self
                .http
                .post(self.url("/Tools/DownloadImg"))
                .timeout(Duration::from_secs(30))
                .json(&json!({
                    "Wxid": wxid,
                    "ToWxid": to_wxid,
                    "MsgId": msg_id,
                    "DataLen": actual_total.max(req_len),
                    "CompressType": 0,
                    "Section": { "StartPos": start_pos, "DataLen": req_len }
                }))
                .send()
                .await?
                .json()
                .await?;
            if actual_total == 0
                && let Some(t) = resp
                    .data
                    .as_ref()
                    .and_then(|d| d.get("TotalLen").or_else(|| d.get("totalLen")))
                    .and_then(Value::as_u64)
                && t > 0
            {
                actual_total = t;
            }
            let chunk = extract_base64_payload(
                &resp,
                &[
                    "data/buffer",
                    "data/Buffer",
                    "Data/buffer",
                    "Data/Buffer",
                    "buffer",
                    "Buffer",
                    "Image",
                ],
            )?;
            if chunk.is_empty() {
                break;
            }
            start_pos += chunk.len() as u64;
            out.extend_from_slice(&chunk);
            if actual_total > 0 && start_pos >= actual_total {
                break;
            }
            if actual_total == 0 && (chunk.len() as u64) < CHUNK {
                break;
            }
        }
        if out.is_empty() || (actual_total > 0 && start_pos < actual_total) {
            bail!("DownloadImg incomplete ({start_pos}/{actual_total})");
        }
        Ok(out)
    }

    /// Downloads WeChat CDN media via `/Tools/CdnDownloadRecordItem` (`data_type`: 2=image, 4=video, 8=file).
    pub async fn cdn_download_media(
        &self,
        wxid: &str,
        data_type: i32,
        cdn_key: &str,
        cdn_url: &str,
        data_len: u64,
        full_md5: &str,
    ) -> Result<Vec<u8>> {
        if cdn_key.trim().is_empty() || cdn_url.trim().is_empty() {
            bail!("cdn_download_media requires non-empty cdn_key and cdn_url");
        }
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Tools/CdnDownloadRecordItem"))
            .timeout(Duration::from_secs(60))
            .json(&json!({
                "Wxid": wxid,
                "DataType": data_type,
                "IsThumb": 0,
                "CdnDataKey": cdn_key,
                "CdnDataUrl": cdn_url,
                "DataSize": data_len,
                "FullMd5": full_md5,
                "Diagnostic": false
            }))
            .send()
            .await?
            .json()
            .await?;
        extract_base64_payload(
            &resp,
            &[
                "Image/Image",
                "Image",
                "FileData",
                "fileData",
                "data/buffer",
                "Data/buffer",
                "Buffer",
            ],
        )
    }

    pub async fn download_voice(
        &self,
        wxid: &str,
        from_wxid: &str,
        msg_id: i64,
        buf_id: &str,
        length: u64,
    ) -> Result<Vec<u8>> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Tools/DownloadVoice"))
            .json(&json!({
                "Wxid": wxid,
                "FromUserName": from_wxid,
                "MsgId": msg_id,
                "Bufid": buf_id,
                "Length": length
            }))
            .send()
            .await?
            .json()
            .await?;
        extract_base64_payload(&resp, &["data/buffer", "Data/buffer", "Buffer"])
    }

    pub async fn cdn_download_record_image(
        &self,
        wxid: &str,
        cdn_key: &str,
        cdn_url: &str,
        data_id: &str,
        data_len: u64,
        full_md5: &str,
    ) -> Result<Vec<u8>> {
        self.cdn_download_record_item(wxid, 2, cdn_key, cdn_url, data_id, data_len, full_md5)
            .await
    }

    /// Downloads any merged chat-record attachment (`DataType`: 2=image, 4=video, 8=file) via `/Tools/CdnDownloadRecordItem`.
    #[allow(clippy::too_many_arguments)]
    pub async fn cdn_download_record_item(
        &self,
        wxid: &str,
        data_type: i32,
        cdn_key: &str,
        cdn_url: &str,
        data_id: &str,
        data_len: u64,
        full_md5: &str,
    ) -> Result<Vec<u8>> {
        let timeout_secs = if data_type == 2 { 15 } else { 45 };
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Tools/CdnDownloadRecordItem"))
            .timeout(Duration::from_secs(timeout_secs))
            .json(&json!({
                "Wxid": wxid,
                "DataType": data_type,
                "IsThumb": 0,
                "CdnDataKey": cdn_key,
                "CdnDataUrl": cdn_url,
                "DataId": data_id,
                "DataSize": data_len,
                "FullMd5": full_md5,
                "Diagnostic": false
            }))
            .send()
            .await?
            .json()
            .await?;
        extract_base64_payload(
            &resp,
            &[
                "Image/Image",
                "Image",
                "data/buffer",
                "data/Buffer",
                "Data/buffer",
                "Data/Buffer",
                "FileData",
                "buffer",
                "Buffer",
                "Base64",
                "Data",
            ],
        )
    }

    /// Streams a merged chat-record attachment directly to disk (`Accept: application/octet-stream`,
    /// 600s total / 180s chunk idle timeout) to match `v6:WechatFileDownload.ts:streamCdnRecordItem`
    /// without buffering large (`>45 MiB`) JSON+base64 payloads in RAM.
    #[allow(clippy::too_many_arguments)]
    pub async fn cdn_download_record_item_to_file(
        &self,
        wxid: &str,
        data_type: i32,
        cdn_key: &str,
        cdn_url: &str,
        data_id: &str,
        data_len: u64,
        full_md5: &str,
        dest_path: &std::path::Path,
        max_bytes: u64,
    ) -> Result<u64> {
        use tokio::io::AsyncWriteExt;
        let mut resp = self
            .http
            .post(self.url("/Tools/CdnDownloadRecordItem"))
            .header(reqwest::header::ACCEPT, "application/octet-stream")
            .timeout(Duration::from_secs(600))
            .json(&json!({
                "Wxid": wxid,
                "DataType": data_type,
                "IsThumb": 0,
                "CdnDataKey": cdn_key,
                "CdnDataUrl": cdn_url,
                "DataId": data_id,
                "DataSize": data_len,
                "FullMd5": full_md5,
                "Diagnostic": false
            }))
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("CdnDownloadRecordItem HTTP {}", resp.status());
        }
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ct.contains("application/json") {
            let api_resp: ApiResponse<Value> = resp.json().await?;
            let bytes = extract_base64_payload(
                &api_resp,
                &[
                    "Image/Image",
                    "Image",
                    "data/buffer",
                    "data/Buffer",
                    "Data/buffer",
                    "Data/Buffer",
                    "FileData",
                    "buffer",
                    "Buffer",
                    "Base64",
                    "Data",
                ],
            )?;
            anyhow::ensure!(
                !bytes.is_empty() && (bytes.len() as u64) <= max_bytes,
                "invalid record item length"
            );
            tokio::fs::write(dest_path, &bytes).await?;
            return Ok(bytes.len() as u64);
        }
        let mut file = tokio::fs::File::create(dest_path).await?;
        let mut written: u64 = 0;
        while let Some(chunk) =
            tokio::time::timeout(Duration::from_secs(180), resp.chunk())
                .await
                .map_err(|_| anyhow::anyhow!("CdnDownloadRecordItem stream idle timeout"))??
        {
            written = written.saturating_add(chunk.len() as u64);
            if written > max_bytes {
                bail!("record item exceeds limit");
            }
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        anyhow::ensure!(written > 0, "empty record item stream");
        Ok(written)
    }

    /// Transcribes a WeChat voice message via WeChat's native `/Tools/VoiceToText` endpoint
    /// (mirrors `v6` `WechatVoiceTranscript.ts` with unquoted int64 `NewMsgID` & pending polling).
    pub async fn voice_to_text(
        &self,
        wxid: &str,
        talker: &str,
        new_msg_id: &str,
    ) -> Result<String> {
        let trimmed_id = new_msg_id.trim();
        let numeric_id: i64 = trimmed_id
            .parse()
            .ok()
            .filter(|&v| v > 0)
            .context("invalidVoiceLocator")?;
        let raw_body = format!(
            "{{\"Wxid\":{},\"Talker\":{},\"NewMsgID\":{numeric_id}}}",
            serde_json::to_string(wxid)?,
            serde_json::to_string(talker)?,
        );
        let grace_secs = [2u64, 4, 8];
        let mut grace_idx = 0usize;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        for attempt in 1..=12 {
            let resp: ApiResponse<Value> = self
                .http
                .post(self.url("/Tools/VoiceToText"))
                .timeout(Duration::from_secs(30))
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(raw_body.clone())
                .send()
                .await?
                .json()
                .await?;
            let wait_secs = if resp.code == -8
                && !resp.success
                && (resp.message.contains("未找到唯一的本地语音消息")
                    || resp.message.contains("微信响应缺少最终语音结果"))
            {
                if grace_idx >= grace_secs.len() {
                    bail!("voiceTranscriptionNotReady");
                }
                let s = grace_secs[grace_idx];
                grace_idx += 1;
                s
            } else {
                if resp.code != 0 || !resp.success {
                    bail!("VoiceToText rejected ({}): {}", resp.code, resp.message);
                }
                let data = resp.data.as_ref().context("VoiceToText missing Data")?;
                let status = data.get("Status").and_then(Value::as_str).unwrap_or("");
                if status == "done" {
                    let text = data
                        .get("Text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if !text.is_empty() {
                        return Ok(text.to_string());
                    }
                    bail!("VoiceToText returned empty text");
                }
                let retry = data
                    .get("RetryAfterSeconds")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if status != "pending" || retry == 0 {
                    bail!("invalidVoiceTranscriptionResponse");
                }
                retry.min(15)
            };
            if attempt == 12 || tokio::time::Instant::now() >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            tokio::time::sleep(Duration::from_secs(wait_secs).min(remaining)).await;
        }
        bail!("voiceTranscriptionTimeout")
    }

    /// Revokes a self-sent WeChat message (`/Msg/Revoke`).
    pub async fn revoke_msg(
        &self,
        wxid: &str,
        to_wxid: &str,
        new_msg_id: &str,
        client_msg_id: i64,
        create_time: i64,
    ) -> Result<()> {
        let new_msg_id_num = new_msg_id
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0)
            .context("Revoke requires positive numeric NewMsgId")?;
        let http_resp = self
            .http
            .post(self.url("/Msg/Revoke"))
            .timeout(Duration::from_secs(10))
            .json(&json!({
                "Wxid": wxid,
                "ToUserName": to_wxid,
                "ClientMsgId": client_msg_id,
                "NewMsgId": new_msg_id_num,
                "CreateTime": create_time
            }))
            .send()
            .await?;
        let status = http_resp.status();
        if !status.is_success() {
            if status.is_client_error() && status.as_u16() != 408 {
                bail!("Revoke HTTP {} error", status.as_u16());
            }
            bail!("Revoke unconfirmed: HTTP {}", status.as_u16());
        }
        let resp: ApiResponse<Value> = http_resp.json().await?;
        let base_ret = resp.data.as_ref().and_then(|d| {
            d.pointer("/BaseResponse/ret")
                .or_else(|| d.pointer("/BaseResponse/Ret"))
                .or_else(|| d.pointer("/baseResponse/ret"))
                .or_else(|| d.pointer("/baseResponse/Ret"))
                .or_else(|| d.pointer("/base_response/ret"))
                .or_else(|| d.pointer("/base_response/Ret"))
                .and_then(Value::as_i64)
        });
        match base_ret {
            Some(0) if resp.code == 0 && resp.success => Ok(()),
            Some(ret) if ret != 0 => bail!("Revoke rejected by BaseResponse.ret={ret}"),
            _ => bail!(
                "Revoke unconfirmed ({}): {}",
                resp.code,
                if resp.message.is_empty() {
                    "missing BaseResponse.ret"
                } else {
                    resp.message.as_str()
                }
            ),
        }
    }

    /// Downloads an allowlisted WeChat/WeCom avatar URL (rejecting arbitrary hosts/SSRF).
    pub async fn download_avatar_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let (bytes, _) = self
            .fetch_url_with_hops(url, Duration::from_secs(15), true, 10 * 1024 * 1024)
            .await?;
        Ok(bytes)
    }

    /// Downloads remote HTTP(S) media bytes (e.g. WeChat covers, avatars, CDN emojis) with SSRF guard.
    pub async fn download_url_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let (bytes, _) = self
            .fetch_url_with_hops(url, Duration::from_secs(15), false, 50 * 1024 * 1024)
            .await?;
        Ok(bytes)
    }

    /// Sends a raw AppMsg XML payload (`/Msg/SendApp`), used for quote/reply (`type=57`) and cards.
    pub async fn send_app_xml(
        &self,
        wxid: &str,
        to_wxid: &str,
        xml: &str,
        app_type: i32,
    ) -> Result<SendReceipt> {
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendApp"))
                    .timeout(self.send_timeout)
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Xml": xml,
                        "Type": app_type
                    })),
            )
            .await?;
        verify_send_receipt("SendApp", resp, to_wxid)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_quote_reply(
        &self,
        wxid: &str,
        to_wxid: &str,
        text: &str,
        refer_svrid: &str,
        refer_from_usr: &str,
        refer_display_name: &str,
        refer_content: &str,
    ) -> Result<SendReceipt> {
        self.send_quote_reply_typed(
            wxid,
            to_wxid,
            text,
            1,
            refer_svrid,
            refer_from_usr,
            refer_display_name,
            refer_content,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_quote_reply_typed(
        &self,
        wxid: &str,
        to_wxid: &str,
        text: &str,
        refer_type: i32,
        refer_svrid: &str,
        refer_from_usr: &str,
        refer_display_name: &str,
        refer_content: &str,
    ) -> Result<SendReceipt> {
        let esc = bridge_core::escape_html;
        let refer_type = if refer_type > 0 { refer_type } else { 1 };
        let xml_from_usr = to_wxid;
        let xml_chat_usr = refer_from_usr;
        let xml = format!(
            "<appmsg appid=\"\" sdkver=\"0\"><title>{}</title><type>57</type><refermsg><type>{}</type><svrid>{}</svrid><fromusr>{}</fromusr><chatusr>{}</chatusr><displayname>{}</displayname><content>{}</content></refermsg></appmsg>",
            esc(text),
            refer_type,
            esc(refer_svrid),
            esc(xml_from_usr),
            esc(xml_chat_usr),
            esc(refer_display_name),
            esc(refer_content),
        );
        self.send_app_xml(wxid, to_wxid, &xml, 49).await
    }

    /// Sends a video message (`/Msg/SendVideo`).
    pub async fn send_video(
        &self,
        wxid: &str,
        to_wxid: &str,
        video_bytes: &[u8],
        thumb_jpeg: &[u8],
        play_length_sec: u32,
    ) -> Result<SendReceipt> {
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendVideo"))
                    .timeout(Duration::from_secs(120))
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Base64": B64.encode(video_bytes),
                        "ImageBase64": B64.encode(thumb_jpeg),
                        "PlayLength": play_length_sec.max(1)
                    })),
            )
            .await?;
        verify_send_receipt("SendVideo", resp, to_wxid)
    }

    /// Sends an animated GIF/sticker emoji (`/Msg/SendEmoji`) by MD5/length (legacy signature).
    pub async fn send_emoji(
        &self,
        wxid: &str,
        to_wxid: &str,
        md5: &str,
        total_len: usize,
    ) -> Result<SendReceipt> {
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendEmoji"))
                    .timeout(self.send_timeout)
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Md5": md5,
                        "TotalLen": total_len
                    })),
            )
            .await?;
        verify_send_receipt("SendEmoji", resp, to_wxid)
    }

    /// Sends raw GIF/sticker bytes as a native WeChat emoji (`MsgType=47`) via `/Msg/SendEmoji`.
    pub async fn send_emoji_bytes(
        &self,
        wxid: &str,
        to_wxid: &str,
        gif_bytes: &[u8],
    ) -> Result<SendReceipt> {
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendEmoji"))
                    .timeout(Duration::from_secs(120))
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Base64": B64.encode(gif_bytes),
                        "TotalLen": gif_bytes.len()
                    })),
            )
            .await?;
        verify_send_receipt("SendEmoji", resp, to_wxid)
    }

    /// Sends a location message via `/Msg/SendTxt` with `Type: 48` and `<msg><location .../></msg>` XML
    /// (matching `v6:src/util/WechatLocation.ts:81-97`; avoids `/Msg/ShareLocation` type-42 bug).
    pub async fn share_location(
        &self,
        wxid: &str,
        to_wxid: &str,
        latitude: f64,
        longitude: f64,
        title: &str,
        address: &str,
    ) -> Result<SendReceipt> {
        let (gcj_lat, gcj_lon) = bridge_core::wgs84_to_gcj02(latitude, longitude);
        let esc = bridge_core::escape_html;
        let label = if address.trim().is_empty() {
            title.trim()
        } else {
            address.trim()
        };
        let poiname = if title.trim().is_empty() {
            "[位置]"
        } else {
            title.trim()
        };
        let xml = format!(
            "<msg><location x=\"{gcj_lat:.6}\" y=\"{gcj_lon:.6}\" scale=\"16\" label=\"{}\" maptype=\"0\" poiname=\"{}\" fromusername=\"{}\" /></msg>",
            esc(label),
            esc(poiname),
            esc(wxid),
        );
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendTxt"))
                    .timeout(self.send_timeout)
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Content": xml,
                        "Type": 48,
                        "At": ""
                    })),
            )
            .await?;
        verify_send_receipt("SendTxt location", resp, to_wxid)
    }

    /// Downloads a WeChat video message via chunked `/Tools/DownloadVideo`.
    pub async fn download_video(
        &self,
        wxid: &str,
        from_wxid: &str,
        msg_id: i64,
        total_len: u64,
    ) -> Result<Vec<u8>> {
        if msg_id == 0 {
            bail!("download_video requires non-zero MsgId");
        }
        const CHUNK: u64 = 65536;
        let mut out = Vec::with_capacity(total_len.min(32 * 1024 * 1024) as usize);
        let mut start_pos: u64 = 0;
        let mut actual_total = total_len;
        for _ in 0..4096 {
            let req_len = if actual_total > 0 {
                (actual_total.saturating_sub(start_pos)).clamp(1, CHUNK)
            } else {
                CHUNK
            };
            let resp: ApiResponse<Value> = self
                .http
                .post(self.url("/Tools/DownloadVideo"))
                .timeout(Duration::from_secs(60))
                .json(&json!({
                    "Wxid": wxid,
                    "ToWxid": from_wxid,
                    "MsgId": msg_id,
                    "DataLen": actual_total.max(req_len),
                    "CompressType": 0,
                    "Section": { "DataLen": req_len, "StartPos": start_pos }
                }))
                .send()
                .await?
                .json()
                .await?;
            if actual_total == 0
                && let Some(t) = resp
                    .data
                    .as_ref()
                    .and_then(|d| d.get("TotalLen").or_else(|| d.get("totalLen")))
                    .and_then(Value::as_u64)
                && t > 0
            {
                actual_total = t;
            }
            let chunk = extract_base64_payload(
                &resp,
                &[
                    "data/buffer",
                    "data/Buffer",
                    "Data/buffer",
                    "Data/Buffer",
                    "buffer",
                    "Buffer",
                    "Base64",
                    "Data",
                ],
            )?;
            if chunk.is_empty() {
                break;
            }
            start_pos += chunk.len() as u64;
            out.extend_from_slice(&chunk);
            if actual_total > 0 && start_pos >= actual_total {
                break;
            }
            if actual_total == 0 && (chunk.len() as u64) < CHUNK {
                break;
            }
        }
        if out.is_empty() || (actual_total > 0 && start_pos < actual_total) {
            bail!("DownloadVideo incomplete ({start_pos}/{actual_total})");
        }
        Ok(out)
    }

    /// Downloads a WeChat file via `v6` one-shot `/Tools/DownloadFileMessage` (with unquoted int64
    /// `NewMsgID` + binary/JSON auto-detection) and falls back to chunked `/Tools/DownloadFile`.
    #[allow(clippy::too_many_arguments)]
    pub async fn download_file_v6(
        &self,
        wxid: &str,
        talker: &str,
        msg_id: i64,
        new_msg_id: &str,
        xml: &str,
        attach_id: &str,
        total_len: u64,
    ) -> Result<Vec<u8>> {
        if !xml.trim().is_empty()
            && let Ok(new_msg_num) = new_msg_id.trim().parse::<u64>()
            && new_msg_num > 0
        {
            let body = format!(
                "{{\"Wxid\":{},\"Talker\":{},\"NewMsgID\":{new_msg_num},\"MsgID\":{msg_id},\"MsgType\":49,\"Xml\":{}}}",
                serde_json::to_string(wxid)?,
                serde_json::to_string(talker)?,
                serde_json::to_string(xml)?,
            );
            if let Ok(resp) = self
                .http
                .post(self.url("/Tools/DownloadFileMessage"))
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .header(reqwest::header::ACCEPT, "application/octet-stream")
                .timeout(Duration::from_secs(180))
                .body(body)
                .send()
                .await
                && resp.status().is_success()
            {
                let ct = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ct.contains("octet-stream") || (!ct.contains("json") && !ct.is_empty()) {
                    if let Ok(b) = resp.bytes().await
                        && !b.is_empty()
                    {
                        return Ok(b.to_vec());
                    }
                } else if let Ok(api) = resp.json::<ApiResponse<Value>>().await
                    && let Ok(b) = extract_base64_payload(
                        &api,
                        &[
                            "data/buffer",
                            "data/Buffer",
                            "Data/buffer",
                            "Data/Buffer",
                            "FileData",
                            "fileData",
                            "buffer",
                            "Buffer",
                            "Base64",
                            "Data",
                        ],
                    )
                    && !b.is_empty()
                {
                    return Ok(b);
                }
            }
        }
        let mut bytes = Vec::new();
        self.stream_attachment_with_meta(wxid, talker, new_msg_id, attach_id, total_len, &mut bytes)
            .await?;
        Ok(bytes)
    }

    /// Downloads a WeChat file attachment via chunked `/Tools/DownloadFile`.
    pub async fn download_file_message(
        &self,
        wxid: &str,
        attach_id: &str,
        total_len: u64,
    ) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.stream_attachment(wxid, attach_id, total_len, &mut bytes)
            .await?;
        Ok(bytes)
    }

    pub async fn stream_attachment<W: tokio::io::AsyncWrite + Unpin>(
        &self,
        wxid: &str,
        attach_id: &str,
        total_len: u64,
        writer: &mut W,
    ) -> Result<()> {
        self.stream_attachment_with_meta(wxid, "", "", attach_id, total_len, writer)
            .await
    }

    pub async fn stream_attachment_with_meta<W: tokio::io::AsyncWrite + Unpin>(
        &self,
        wxid: &str,
        user_name: &str,
        new_msg_id: &str,
        attach_id: &str,
        total_len: u64,
        writer: &mut W,
    ) -> Result<()> {
        self.stream_attachment_with_appid(wxid, "", user_name, new_msg_id, attach_id, total_len, writer)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn stream_attachment_with_appid<W: tokio::io::AsyncWrite + Unpin>(
        &self,
        wxid: &str,
        app_id: &str,
        user_name: &str,
        new_msg_id: &str,
        attach_id: &str,
        total_len: u64,
        writer: &mut W,
    ) -> Result<()> {
        use tokio::io::AsyncWriteExt;
        const LIMIT: u64 = 2 * 1024 * 1024 * 1024;
        if total_len > LIMIT {
            bail!("file exceeds 2 GiB");
        }
        const CHUNK: u64 = 65536;
        let new_msg_num = new_msg_id.trim().parse::<u64>().unwrap_or(0);

        let mut start_pos: u64 = 0;
        let mut actual_total = total_len;
        for _ in 0..=(LIMIT / CHUNK) {
            let req_len = if actual_total > 0 {
                (actual_total.saturating_sub(start_pos)).clamp(1, CHUNK)
            } else {
                CHUNK
            };
            let http_resp = self
                .http
                .post(self.url("/Tools/DownloadFile"))
                .timeout(Duration::from_secs(60))
                .json(&json!({
                    "Wxid": wxid,
                    "AppID": app_id,
                    "AttachId": attach_id,
                    "DataLen": actual_total.max(req_len),
                    "NewMsgId": new_msg_num,
                    "Type": 6,
                    "UserName": user_name,
                    "Section": { "DataLen": req_len, "StartPos": start_pos }
                }))
                .send()
                .await?;
            if !http_resp.status().is_success() {
                bail!("DownloadFile HTTP {}", http_resp.status());
            }
            let ct = http_resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            let chunk = if ct.contains("octet-stream") {
                if actual_total == 0
                    && let Some(cr) = http_resp
                        .headers()
                        .get(reqwest::header::CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                    && let Some(t) = cr.rsplit('/').next().and_then(|s| s.parse::<u64>().ok())
                    && t > 0
                {
                    actual_total = t;
                }
                http_resp.bytes().await?.to_vec()
            } else {
                let resp: ApiResponse<Value> = http_resp.json().await?;
                if actual_total == 0
                    && let Some(t) = resp
                        .data
                        .as_ref()
                        .and_then(|d| d.get("TotalLen").or_else(|| d.get("totalLen")))
                        .and_then(Value::as_u64)
                    && t > 0
                {
                    actual_total = t;
                }
                extract_base64_payload(
                    &resp,
                    &[
                        "data/buffer",
                        "data/Buffer",
                        "Data/buffer",
                        "Data/Buffer",
                        "FileData",
                        "fileData",
                        "buffer",
                        "Buffer",
                        "Base64",
                        "Data",
                    ],
                )?
            };
            if chunk.is_empty() {
                break;
            }
            start_pos += chunk.len() as u64;
            if start_pos > LIMIT
                || actual_total > LIMIT
                || (actual_total > 0 && start_pos > actual_total)
            {
                bail!("invalid attachment length");
            }
            writer.write_all(&chunk).await?;
            if actual_total > 0 && start_pos >= actual_total {
                break;
            }
            if actual_total == 0 && (chunk.len() as u64) < CHUNK {
                break;
            }
        }
        if start_pos == 0 || (actual_total > 0 && start_pos != actual_total) {
            bail!("DownloadFile incomplete ({start_pos}/{actual_total})");
        }
        writer.flush().await?;
        Ok(())
    }

    /// Downloads WeCom (`@openim`) encrypted media (`tpurl` + `tpauthkey`) from `wwfile.work.weixin.qq.com`
    async fn fetch_tp_media_raw(&self, tp_url: &str, tp_auth_key: &str) -> Result<Vec<u8>> {
        const MAX_TP_MEM_BYTES: usize = 50 * 1024 * 1024;
        let parsed = validate_tp_url(tp_url).await?;
        let mut req = self
            .no_redirect_http
            .get(parsed)
            .header(reqwest::header::USER_AGENT, "MicroMessenger Client")
            .timeout(Duration::from_secs(60));
        if !tp_auth_key.trim().is_empty() {
            req = req.header("authkey", tp_auth_key.trim());
        }
        let mut resp = req.send().await?;
        if resp.status().is_redirection() {
            bail!("tp_media redirects are forbidden (HTTP {})", resp.status());
        }
        if !resp.status().is_success() {
            bail!("tp_media HTTP {}", resp.status());
        }
        if let Some(len) = resp.content_length()
            && len > MAX_TP_MEM_BYTES as u64
        {
            bail!("tp_media exceeds 50 MiB memory limit ({len})");
        }
        let mut raw = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            if raw.len().saturating_add(chunk.len()) > MAX_TP_MEM_BYTES {
                bail!("tp_media exceeded 50 MiB memory limit");
            }
            raw.extend_from_slice(&chunk);
        }
        if raw.is_empty() {
            bail!("tp_media empty body");
        }
        Ok(raw)
    }

    /// with strict URL/DNS validation, zero redirects, and streaming byte cap (50 MiB in-memory),
    /// then decrypts using AES-128-ECB (files/images/videos) or AES-128-CBC (stickers, IV=key).
    pub async fn download_tp_media(
        &self,
        tp_url: &str,
        tp_auth_key: &str,
        aes_key: &str,
        use_cbc: bool,
    ) -> Result<Vec<u8>> {
        let raw = self.fetch_tp_media_raw(tp_url, tp_auth_key).await?;
        if aes_key.trim().is_empty() || crate::aes128::has_plain_image_magic(&raw) {
            return Ok(raw);
        }
        let key = crate::aes128::parse_aes128_key(aes_key)?;
        if use_cbc {
            crate::aes128::decrypt_aes128_cbc_pkcs7(&raw, &key, &key)
        } else {
            crate::aes128::decrypt_aes128_ecb_pkcs7(&raw, &key)
        }
    }

    /// Streams a WeCom (`@openim`) TP media file directly to disk with strict host/DNS validation,
    /// zero redirects, 1 GiB cap, optional parallel Range requests (`WECHAT_TP_DOWNLOAD_WORKERS`, default 4),
    /// and streaming AES-128-ECB/CBC decryption (`v6:src/util/WechatTpMedia.ts:430-549`).
    pub async fn download_tp_media_to_file(
        &self,
        tp_url: &str,
        tp_auth_key: &str,
        aes_key: &str,
        use_cbc: bool,
        dest: &std::path::Path,
    ) -> Result<u64> {
        const MAX_TP_FILE_BYTES: u64 = 1024 * 1024 * 1024;
        let parsed = validate_tp_url(tp_url).await?;
        let workers: usize = std::env::var("WECHAT_TP_DOWNLOAD_WORKERS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(4)
            .clamp(1, 8);
        let head = {
            let mut req = self
                .no_redirect_http
                .head(parsed.clone())
                .header(reqwest::header::USER_AGENT, "MicroMessenger Client")
                .timeout(Duration::from_secs(20));
            if !tp_auth_key.trim().is_empty() {
                req = req.header("authkey", tp_auth_key.trim());
            }
            req.send().await.ok()
        };
        if head.as_ref().is_some_and(|r| r.status().is_redirection()) {
            bail!("tp_media HEAD redirect forbidden");
        }
        let total_len = head
            .as_ref()
            .filter(|r| r.status().is_success())
            .and_then(|r| r.content_length())
            .unwrap_or(0);
        if total_len > MAX_TP_FILE_BYTES {
            bail!("tp_media exceeds 1 GiB limit ({total_len})");
        }
        let accepts_ranges = head
            .as_ref()
            .and_then(|r| r.headers().get(reqwest::header::ACCEPT_RANGES))
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));

        let raw_tmp = dest.with_extension("tp.raw");
        const CHUNK_SIZE: u64 = 4 * 1024 * 1024;
        if accepts_ranges && total_len > CHUNK_SIZE && workers > 1 {
            // Parallel ranged download into pre-sized file.
            let file = tokio::fs::File::create(&raw_tmp).await?;
            file.set_len(total_len).await?;
            drop(file);
            let mut ranges = Vec::new();
            let mut off = 0u64;
            while off < total_len {
                let end = (off + CHUNK_SIZE - 1).min(total_len - 1);
                ranges.push((off, end));
                off = end + 1;
            }
            let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(workers));
            let mut handles = Vec::with_capacity(ranges.len());
            for (start, end) in ranges {
                let permit = sem.clone().acquire_owned().await?;
                let http = self.no_redirect_http.clone();
                let url = parsed.clone();
                let auth = tp_auth_key.trim().to_string();
                let path = raw_tmp.clone();
                let expected_len = (end - start + 1) as usize;
                handles.push(tokio::spawn(async move {
                    let _permit = permit;
                    let mut req = http
                        .get(url)
                        .header(reqwest::header::USER_AGENT, "MicroMessenger Client")
                        .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
                        .timeout(Duration::from_secs(120));
                    if !auth.is_empty() {
                        req = req.header("authkey", &auth);
                    }
                    let mut resp = req.send().await?;
                    if resp.status().is_redirection() {
                        bail!("tp_media range redirect forbidden");
                    }
                    if resp.status().as_u16() != 206 {
                        bail!("tp_media range HTTP {}", resp.status());
                    }
                    let mut buf = Vec::with_capacity(expected_len.min(CHUNK_SIZE as usize));
                    while let Some(part) = resp.chunk().await? {
                        if buf.len().saturating_add(part.len()) > expected_len {
                            bail!("tp_media range chunk overflow");
                        }
                        buf.extend_from_slice(&part);
                    }
                    if buf.len() != expected_len {
                        bail!("tp_media range short read ({}/{})", buf.len(), expected_len);
                    }
                    use tokio::io::{AsyncSeekExt, AsyncWriteExt};
                    let mut f = tokio::fs::OpenOptions::new().write(true).open(&path).await?;
                    f.seek(std::io::SeekFrom::Start(start)).await?;
                    f.write_all(&buf).await?;
                    Ok::<(), anyhow::Error>(())
                }));
            }
            for h in handles {
                if let Err(e) = h.await? {
                    let _ = tokio::fs::remove_file(&raw_tmp).await;
                    return Err(e);
                }
            }
        } else {
            let mut req = self
                .no_redirect_http
                .get(parsed)
                .header(reqwest::header::USER_AGENT, "MicroMessenger Client")
                .timeout(Duration::from_secs(300));
            if !tp_auth_key.trim().is_empty() {
                req = req.header("authkey", tp_auth_key.trim());
            }
            let mut resp = req.send().await?;
            if resp.status().is_redirection() {
                bail!("tp_media redirect forbidden (HTTP {})", resp.status());
            }
            if !resp.status().is_success() {
                bail!("tp_media HTTP {}", resp.status());
            }
            if let Some(len) = resp.content_length()
                && len > MAX_TP_FILE_BYTES
            {
                bail!("tp_media exceeds 1 GiB limit ({len})");
            }
            use tokio::io::AsyncWriteExt;
            let mut f = tokio::fs::File::create(&raw_tmp).await?;
            let mut written = 0u64;
            while let Some(chunk) = resp.chunk().await? {
                written = written.saturating_add(chunk.len() as u64);
                if written > MAX_TP_FILE_BYTES {
                    drop(f);
                    let _ = tokio::fs::remove_file(&raw_tmp).await;
                    bail!("tp_media exceeded 1 GiB limit");
                }
                f.write_all(&chunk).await?;
            }
            f.flush().await?;
        }

        if aes_key.trim().is_empty() {
            tokio::fs::rename(&raw_tmp, dest).await?;
            return Ok(tokio::fs::metadata(dest).await?.len());
        }
        let key = crate::aes128::parse_aes128_key(aes_key)?;
        let src_path = raw_tmp.clone();
        let dst_path = dest.to_path_buf();
        let res = tokio::task::spawn_blocking(move || {
            crate::aes128::decrypt_aes128_file_streaming(&src_path, &dst_path, &key, use_cbc)
        })
        .await?;
        let _ = tokio::fs::remove_file(&raw_tmp).await;
        res
    }

    /// Streams `/Tools/DownloadFileMessage` directly to a destination file when supported,
    /// avoiding buffering large WeChat files in RAM or falling back to 64 KiB POST loops.
    pub async fn download_file_message_to_file(
        &self,
        wxid: &str,
        talker: &str,
        msg_id: i64,
        new_msg_id: &str,
        xml: &str,
        dest: &std::path::Path,
    ) -> Result<u64> {
        let new_msg_num: u64 = new_msg_id
            .trim()
            .parse()
            .ok()
            .filter(|&n| n > 0)
            .context("invalid new_msg_id for DownloadFileMessage")?;
        if xml.trim().is_empty() {
            bail!("empty xml for DownloadFileMessage");
        }
        let body = format!(
            "{{\"Wxid\":{},\"Talker\":{},\"NewMsgID\":{new_msg_num},\"MsgID\":{msg_id},\"MsgType\":49,\"Xml\":{}}}",
            serde_json::to_string(wxid)?,
            serde_json::to_string(talker)?,
            serde_json::to_string(xml)?,
        );
        let mut resp = self
            .http
            .post(self.url("/Tools/DownloadFileMessage"))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ACCEPT, "application/octet-stream")
            .timeout(Duration::from_secs(600))
            .body(body)
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("DownloadFileMessage HTTP {}", resp.status());
        }
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ct.contains("octet-stream") || (!ct.contains("json") && !ct.is_empty()) {
            use tokio::io::AsyncWriteExt;
            let mut f = tokio::fs::File::create(dest).await?;
            let mut written = 0u64;
            while let Some(chunk) = resp.chunk().await? {
                f.write_all(&chunk).await?;
                written += chunk.len() as u64;
            }
            f.flush().await?;
            if written == 0 {
                bail!("DownloadFileMessage empty stream");
            }
            return Ok(written);
        }
        let api: ApiResponse<Value> = resp.json().await?;
        let bytes = extract_base64_payload(
            &api,
            &[
                "data/buffer",
                "data/Buffer",
                "Data/buffer",
                "Data/Buffer",
                "FileData",
                "fileData",
                "buffer",
                "Buffer",
                "Base64",
                "Data",
            ],
        )?;
        if bytes.is_empty() {
            bail!("DownloadFileMessage empty payload");
        }
        tokio::fs::write(dest, &bytes).await?;
        Ok(bytes.len() as u64)
    }

    /// Full WeChat / WeCom sticker downloader supporting `tpurl`+`tpauthkey` (AES-128-ECB,
    /// Downloads a WeChat sticker/emoji with full WeCom `tpurl`+`tpauthkey` decryption
    /// (`v6:WechatTpMedia.ts:175-243`), `encrypturl`+`aeskey` (AES-128-CBC/ECB),
    /// plain `cdnurl`, `externurl`, `thumburl`, and `/Tools/EmojiDownload` fallback.
    #[allow(clippy::too_many_arguments)]
    pub async fn download_emoji_full(
        &self,
        wxid: &str,
        md5: &str,
        cdn_url: &str,
        encrypt_url: &str,
        aes_key: &str,
        tp_url: &str,
        tp_auth_key: &str,
    ) -> Result<Vec<u8>> {
        self.download_emoji_candidates(
            wxid,
            md5,
            cdn_url,
            encrypt_url,
            aes_key,
            tp_url,
            tp_auth_key,
            "",
            "",
        )
        .await
    }

    /// Strict `v6` (`emojiDownload.js:157-195`) priority order:
    /// `cdnurl` -> `tpurl` -> `encrypturl` -> `externurl` -> `thumburl` -> `/Tools/EmojiDownload`,
    /// validating plaintext image magic on every candidate so encrypted/HTML/wxam bodies never
    /// bypass `/Tools/EmojiDownload` or invert priority in favor of static thumbnails.
    #[allow(clippy::too_many_arguments)]
    pub async fn download_emoji_candidates(
        &self,
        wxid: &str,
        md5: &str,
        cdn_url: &str,
        encrypt_url: &str,
        aes_key: &str,
        tp_url: &str,
        tp_auth_key: &str,
        extern_url: &str,
        thumb_url: &str,
    ) -> Result<Vec<u8>> {
        let try_http_plain_or_aes = |raw: Vec<u8>| -> Option<Vec<u8>> {
            if raw.is_empty() {
                return None;
            }
            if crate::aes128::has_plain_image_magic(&raw) {
                return Some(raw);
            }
            if !aes_key.trim().is_empty()
                && let Ok(key) = crate::aes128::parse_aes128_key(aes_key)
            {
                if let Ok(dec) = crate::aes128::decrypt_aes128_cbc_pkcs7(&raw, &key, &key)
                    && crate::aes128::has_plain_image_magic(&dec)
                {
                    return Some(dec);
                }
                if let Ok(dec) = crate::aes128::decrypt_aes128_ecb_pkcs7(&raw, &key)
                    && crate::aes128::has_plain_image_magic(&dec)
                {
                    return Some(dec);
                }
            }
            None
        };
        let is_http = |u: &str| {
            let t = u.trim();
            t.starts_with("http://") || t.starts_with("https://")
        };
        if is_http(cdn_url)
            && let Ok(bytes) = self.download_url_bytes(cdn_url).await
            && !bytes.is_empty()
            && crate::aes128::has_plain_image_magic(&bytes)
        {
            return Ok(bytes);
        }
        if !tp_url.trim().is_empty()
            && let Ok(raw) = self.fetch_tp_media_raw(tp_url, tp_auth_key).await
            && let Some(valid) = try_http_plain_or_aes(raw)
        {
            return Ok(valid);
        }
        if !encrypt_url.trim().is_empty()
            && let Ok(raw) = self.download_url_bytes(encrypt_url).await
            && let Some(valid) = try_http_plain_or_aes(raw)
        {
            return Ok(valid);
        }
        if is_http(extern_url)
            && let Ok(raw) = self.download_url_bytes(extern_url).await
            && let Some(valid) = try_http_plain_or_aes(raw)
        {
            return Ok(valid);
        }
        if is_http(thumb_url)
            && let Ok(bytes) = self.download_url_bytes(thumb_url).await
            && !bytes.is_empty()
            && crate::aes128::has_plain_image_magic(&bytes)
        {
            return Ok(bytes);
        }
        // Pass empty `cdn_url` so `/Tools/EmojiDownload` runs directly without re-fetching
        // a previously rejected non-image `cdn_url`.
        self.download_emoji(wxid, md5, "").await
    }

    /// Downloads a WeChat sticker/emoji via `/Tools/EmojiDownload` or validated CDN URL fallback.
    pub async fn download_emoji(&self, wxid: &str, md5: &str, cdn_url: &str) -> Result<Vec<u8>> {
        if !cdn_url.trim().is_empty()
            && let Ok(bytes) = self.download_url_bytes(cdn_url).await
            && !bytes.is_empty()
            && crate::aes128::has_plain_image_magic(&bytes)
        {
            return Ok(bytes);
        }
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Tools/EmojiDownload"))
            .timeout(Duration::from_secs(30))
            .json(&json!({ "Wxid": wxid, "Md5": md5 }))
            .send()
            .await?
            .json()
            .await?;
        let bytes = extract_base64_payload(
            &resp,
            &[
                "data/buffer",
                "data/Buffer",
                "Data/buffer",
                "Data/Buffer",
                "EmojiBuffer",
                "buffer",
                "Buffer",
                "Base64",
                "Data",
            ],
        )?;
        if !crate::aes128::has_plain_image_magic(&bytes) {
            bail!("EmojiDownload returned non-image payload ({} bytes)", bytes.len());
        }
        Ok(bytes)
    }

    /// Modifies a friend's remark (`/Friend/SetRemarks`).
    pub async fn set_friend_remark(
        &self,
        wxid: &str,
        target_wxid: &str,
        remark: &str,
    ) -> Result<()> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Friend/SetRemarks"))
            .json(&json!({
                "Wxid": wxid,
                "ToWxid": target_wxid,
                "Remarks": remark
            }))
            .send()
            .await?
            .json()
            .await?;
        if !group_management::accepted(&resp) {
            bail!("SetRemarks failed ({}): {}", resp.code, resp.message);
        }
        Ok(())
    }

    /// Sends a friend verification request (`/Friend/SendRequest`), e.g. from a business card (`Opcode=2`).
    pub async fn send_friend_request(
        &self,
        wxid: &str,
        v1: &str,
        v2: &str,
        scene: i32,
        verify_content: &str,
    ) -> Result<()> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Friend/SendRequest"))
            .timeout(Duration::from_secs(15))
            .json(&json!({
                "Wxid": wxid,
                "V1": v1,
                "V2": v2,
                "Opcode": 2,
                "Scene": if scene > 0 { scene } else { 17 },
                "VerifyContent": verify_content
            }))
            .send()
            .await?
            .json()
            .await?;
        let base_ret = resp
            .data
            .as_ref()
            .and_then(|d| d.pointer("/BaseResponse/ret"))
            .and_then(Value::as_i64);
        if resp.code != 0 || !resp.success || base_ret.is_some_and(|r| r != 0) {
            let err_msg = resp
                .data
                .as_ref()
                .and_then(|d| d.pointer("/BaseResponse/errMsg/string"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(resp.message.as_str());
            bail!("SendRequest failed ({}): {}", resp.code, err_msg);
        }
        Ok(())
    }

    /// Accepts a friend verification request (`/Friend/PassVerify`).
    pub async fn pass_friend_verify(
        &self,
        wxid: &str,
        v1: &str,
        v2: &str,
        scene: i32,
    ) -> Result<()> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Friend/PassVerify"))
            .json(&json!({
                "Wxid": wxid,
                "V1": v1,
                "V2": v2,
                "Scene": scene
            }))
            .send()
            .await?
            .json()
            .await?;
        if !group_management::accepted(&resp) {
            bail!("PassVerify failed ({}): {}", resp.code, resp.message);
        }
        Ok(())
    }

    /// Fetches extended profile fields (sex, region, signature, description) for a single contact.
    pub async fn get_contact_profile(
        &self,
        wxid: &str,
        target_wxid: &str,
    ) -> Result<Option<ContactProfile>> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Friend/GetContractDetail"))
            .timeout(Duration::from_secs(12))
            .json(&json!({
                "Wxid": wxid,
                "ChatRoom": "",
                "Towxids": target_wxid,
            }))
            .send()
            .await?
            .json()
            .await?;
        if resp.code != 0 {
            return Ok(None);
        }
        let Some(data) = resp.data else {
            return Ok(None);
        };
        let contact_item = data
            .get("ContactList")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first());
        let openim_item = data
            .get("OpenIMContactList")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|v| {
                        json_string_field(v, "tpUserName")
                            .or_else(|| json_string_field(v, "UserName"))
                            .as_deref()
                            == Some(target_wxid)
                    })
                    .or_else(|| arr.first())
            });
        let Some(item) = contact_item.or(openim_item) else {
            return Ok(None);
        };
        let pick = |primary_keys: &[&str]| -> String {
            for &k in primary_keys {
                if let Some(v) = json_string_field(item, k).filter(|s| !s.trim().is_empty()) {
                    return v;
                }
            }
            if let Some(oim) = openim_item {
                for &k in primary_keys {
                    if let Some(v) = json_string_field(oim, k).filter(|s| !s.trim().is_empty()) {
                        return v;
                    }
                }
            }
            String::new()
        };
        let sex = item
            .get("Sex")
            .or_else(|| item.get("sex"))
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32;
        let region = ["Country", "Province", "City"]
            .into_iter()
            .filter_map(|k| json_string_field(item, k))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let signature = pick(&["Signature", "signature"]);
        let description = pick(&["Description", "description"]);
        let nickname = pick(&["NickName", "nickname"]);
        let remark = pick(&["Remark", "remark"]);
        let alias = pick(&["Alias", "alias"]);
        let avatar_url = pick(&[
            "BigHeadImgUrl",
            "SmallHeadImgUrl",
            "bigHeadimg",
            "smallHeadimg",
        ]);
        Ok(Some(ContactProfile {
            sex,
            region,
            signature,
            description,
            nickname,
            remark,
            alias,
            avatar_url,
        }))
    }

    /// Renames a WeChat group (`/Group/SetChatRoomName`) after checking admin permissions.
    pub async fn set_chatroom_name(&self, wxid: &str, chatroom_id: &str, name: &str) -> Result<()> {
        self.set_chatroom_name_with_fallback(wxid, chatroom_id, name, None)
            .await
    }

    pub async fn set_chatroom_name_with_fallback(
        &self,
        wxid: &str,
        chatroom_id: &str,
        name: &str,
        cached_owner: Option<&str>,
    ) -> Result<()> {
        self.require_admin_with_fallback(wxid, chatroom_id, cached_owner)
            .await?;
        self.set_chatroom_name_unchecked(wxid, chatroom_id, name).await
    }

    /// Renames a WeChat group directly (`/Group/SetChatRoomName`) without an extra live
    /// `GetChatRoomInfo` admin round-trip — used right after `create_chatroom` where WeChat's
    /// room metadata may briefly lag (`v6:WechatGroupManageService.ts:380-390`).
    pub async fn set_chatroom_name_unchecked(
        &self,
        wxid: &str,
        chatroom_id: &str,
        name: &str,
    ) -> Result<()> {
        let name = name.trim();
        anyhow::ensure!(
            !name.is_empty() && name.encode_utf16().count() <= 64,
            "群名必须为 1 至 64 字符"
        );
        let http_resp = self
            .http
            .post(self.url("/Group/SetChatRoomName"))
            .json(&json!({
                "Wxid": wxid,
                "QID": chatroom_id,
                "Content": name
            }))
            .send()
            .await?;
        if matches!(http_resp.status().as_u16(), 404 | 405) {
            bail!("endpointUnsupported: /Group/SetChatRoomName");
        }
        let resp: ApiResponse<Value> = http_resp.error_for_status()?.json().await?;
        if !group_management::accepted(&resp) {
            bail!("SetChatRoomName failed ({}): {}", resp.code, resp.message);
        }
        Ok(())
    }

    /// Sets private group remark visible only to self (`/Group/SetChatRoomRemarks`).
    pub async fn set_chatroom_remarks(
        &self,
        wxid: &str,
        chatroom_id: &str,
        remark: &str,
    ) -> Result<()> {
        anyhow::ensure!(group_management::valid_room(chatroom_id), "不支持的群聊");
        let remark = group_management::clearable(remark, 100)?;
        let http_resp = self
            .http
            .post(self.url("/Group/SetChatRoomRemarks"))
            .json(&json!({
                "Wxid": wxid,
                "QID": chatroom_id,
                "Content": remark
            }))
            .send()
            .await?;
        if matches!(http_resp.status().as_u16(), 404 | 405) {
            bail!("endpointUnsupported: /Group/SetChatRoomRemarks");
        }
        let resp: ApiResponse<Value> = http_resp.json().await?;
        if !group_management::accepted(&resp) {
            bail!(
                "SetChatRoomRemarks failed ({}): {}",
                resp.code,
                resp.message
            );
        }
        Ok(())
    }

    /// Sets own nickname inside a WeChat group (`/Group/SetNickname`).
    pub async fn set_chatroom_nickname(
        &self,
        wxid: &str,
        chatroom_id: &str,
        nickname: &str,
    ) -> Result<()> {
        anyhow::ensure!(group_management::valid_room(chatroom_id), "不支持的群聊");
        let nickname = group_management::clearable(nickname, 64)?;
        anyhow::ensure!(!nickname.contains(['\r', '\n']), "群昵称不支持换行");
        let http_resp = self
            .http
            .post(self.url("/Group/SetNickname"))
            .json(&json!({
                "Wxid": wxid,
                "QID": chatroom_id,
                "Content": nickname
            }))
            .send()
            .await?;
        if matches!(http_resp.status().as_u16(), 404 | 405) {
            bail!("endpointUnsupported: /Group/SetNickname");
        }
        let resp: ApiResponse<Value> = http_resp.json().await?;
        if !group_management::accepted(&resp) {
            bail!("SetNickname failed ({}): {}", resp.code, resp.message);
        }
        Ok(())
    }

    /// Opens a WeChat red packet via the real bundled route `/TenPay/AutoHongBao`
    /// (exact mirror of `v6` `RedPacketService.ts`: `{ Wxid, Xml, SendUserName }`,
    /// never retried, with `cgiCmdid === 3` `retText.buffer` pre-check decoding).
    pub async fn open_hong_bao(
        &self,
        wxid: &str,
        xml: &str,
        conversation: &str,
        send_id: &str,
        scene_id: &str,
    ) -> RedPacketOpenOutcome {
        if scene_id.trim() == "1005"
            || bridge_core::parse_red_packet_xml(xml).is_some_and(|p| p.is_wecom())
        {
            return RedPacketOpenOutcome::Unavailable {
                reason: "wecomGroup",
            };
        }
        let send_user_name = if conversation.ends_with("@chatroom") {
            conversation
        } else {
            ""
        };
        let resp = match self
            .http
            .post(self.url("/TenPay/AutoHongBao"))
            .timeout(Duration::from_secs(15))
            .json(&json!({
                "Wxid": wxid,
                "Xml": xml,
                "SendUserName": send_user_name,
            }))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => return RedPacketOpenOutcome::Unknown,
        };
        let status = resp.status().as_u16();
        if matches!(status, 404 | 405) {
            return RedPacketOpenOutcome::Unavailable {
                reason: "routeUnavailable",
            };
        }
        if status != 200 {
            return RedPacketOpenOutcome::Unknown;
        }
        let Ok(body) = resp.json::<Value>().await else {
            return RedPacketOpenOutcome::Unknown;
        };
        classify_red_packet_response(&body, send_id)
    }

    /// Submits transfer acceptance (`/TenPay/Collectmoney`, matching `v6` `TransferService`).
    /// Note: outer `Code == 0` is NOT proof of receipt; callers must leave state as
    /// `unknown` until WeChat delivers the native receipt (`pay_sub_type == 3`).
    pub async fn confirm_transfer(
        &self,
        wxid: &str,
        payer: &str,
        transfer_id: &str,
        transaction_id: &str,
        invalid_time: &str,
    ) -> TransferSubmitOutcome {
        let resp = match self
            .http
            .post(self.url("/TenPay/Collectmoney"))
            .timeout(Duration::from_secs(15))
            .json(&json!({
                "Wxid": wxid,
                "ToUserName": payer,
                "TransFerId": transfer_id,
                "TransactionId": transaction_id,
                "InvalidTime": invalid_time,
            }))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => return TransferSubmitOutcome::Unknown,
        };
        if matches!(resp.status().as_u16(), 404 | 405) {
            return TransferSubmitOutcome::Unavailable(
                "当前 wx2tg-server 服务端未提供 /TenPay/Collectmoney 接口".into(),
            );
        }
        let Ok(parsed) = resp.json::<ApiResponse<Value>>().await else {
            return TransferSubmitOutcome::Unknown;
        };
        if parsed.code != 0 || !parsed.success {
            let msg = if parsed.message.trim().is_empty() {
                "接收转账失败，请在微信客户端查看".to_string()
            } else {
                parsed.message.trim().to_string()
            };
            return TransferSubmitOutcome::Failed(msg);
        }
        // Check inner BaseResponse.ret if present
        if let Some(ret) = parsed.data.as_ref().and_then(|d| {
            d.pointer("/BaseResponse/ret")
                .or_else(|| d.pointer("/BaseResponse/Ret"))
                .and_then(Value::as_i64)
        }) && ret != 0
        {
            return TransferSubmitOutcome::Failed("接收转账被微信拒绝，请在微信客户端查看".into());
        }
        TransferSubmitOutcome::SubmittedPendingReceipt
    }

    /// Fetches Moments timeline (`/FriendCircle/GetList`).
    pub async fn get_moments_list(
        &self,
        wxid: &str,
        first_page_md5: &str,
        max_id: u64,
    ) -> Result<Value> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/FriendCircle/GetList"))
            .timeout(Duration::from_secs(20))
            .json(&json!({
                "Wxid": wxid,
                "Fristpagemd5": first_page_md5,
                "Maxid": max_id
            }))
            .send()
            .await?
            .json()
            .await?;
        if resp.code != 0 || !resp.success {
            bail!(
                "FriendCircle/GetList failed ({}): {}",
                resp.code,
                resp.message
            );
        }
        Ok(resp.data.unwrap_or_else(|| json!({})))
    }

    /// Likes or comments on a Moment (`/FriendCircle/Comment`).
    pub async fn comment_moment(
        &self,
        wxid: &str,
        moment_id: &str,
        content: &str,
        comment_type: i32,
    ) -> Result<()> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/FriendCircle/Comment"))
            .json(&json!({
                "Wxid": wxid,
                "Id": moment_id,
                "Content": content,
                "Type": comment_type
            }))
            .send()
            .await?
            .json()
            .await?;
        if resp.code != 0 || !resp.success {
            bail!(
                "FriendCircle/Comment failed ({}): {}",
                resp.code,
                resp.message
            );
        }
        Ok(())
    }

    /// Creates a new WeChat group (`/Group/CreateChatRoom`) and returns the new `@chatroom` wxid.
    pub async fn create_chatroom(&self, wxid: &str, member_wxids: &[String]) -> Result<String> {
        let to_wxids = group_management::members_csv(wxid, member_wxids, 2)?;
        let http_resp = self
            .http
            .post(self.url("/Group/CreateChatRoom"))
            .timeout(Duration::from_secs(20))
            .json(&json!({
                "Wxid": wxid,
                "ToWxids": to_wxids,
            }))
            .send()
            .await?;
        let status = http_resp.status();
        if matches!(status.as_u16(), 404 | 405) {
            bail!("endpointUnsupported: /Group/CreateChatRoom");
        }
        let resp: ApiResponse<Value> = http_resp.json().await?;
        if !group_management::accepted(&resp) {
            bail!("CreateChatRoom failed ({}): {}", resp.code, resp.message);
        }
        let data = resp.data.unwrap_or_default();
        let room_id = data
            .pointer("/ChatRoomName/string")
            .or_else(|| data.get("ChatRoomName"))
            .or_else(|| data.pointer("/chatRoomName/string"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if !group_management::valid_room(&room_id) {
            bail!("CreateChatRoom returned empty room ID");
        }
        Ok(room_id)
    }

    /// Quits a WeChat group (`/Group/Quit`, matching `wx2tg-puppet` `GroupApi.Quit`).
    pub async fn quit_chatroom(&self, wxid: &str, chatroom_id: &str) -> Result<()> {
        anyhow::ensure!(group_management::valid_room(chatroom_id), "不支持的群聊");
        let http_resp = self
            .http
            .post(self.url("/Group/Quit"))
            .timeout(Duration::from_secs(15))
            .json(&json!({
                "Wxid": wxid,
                "QID": chatroom_id,
            }))
            .send()
            .await?;
        if matches!(http_resp.status().as_u16(), 404 | 405) {
            bail!("endpointUnsupported: /Group/Quit");
        }
        let resp: ApiResponse<Value> = http_resp.json().await?;
        if !group_management::accepted(&resp) {
            bail!("Quit failed ({}): {}", resp.code, resp.message);
        }
        Ok(())
    }

    /// Deletes a WeChat friend (`/Friend/Delete`, matching `wx2tg-puppet` `FriendApi.Delete`).
    /// Explicitly blocks system accounts and self-wxid (matching `v6:WechatFriendRemarkService.ts`).
    pub async fn delete_friend(&self, wxid: &str, target_wxid: &str) -> Result<()> {
        let target = target_wxid.trim();
        if target.is_empty()
            || target == wxid.trim()
            || target.starts_with("gh_")
            || target.contains("@chatroom")
            || target.contains("@im.chatroom")
            || matches!(
                target,
                "filehelper"
                    | "weixin"
                    | "fmessage"
                    | "medianote"
                    | "floatbottle"
                    | "qmessage"
                    | "qqmail"
                    | "newsapp"
                    | "mphelper"
                    | "brandsessionholder"
            )
        {
            bail!("不支持的联系人 ID");
        }
        let http_resp = self
            .http
            .post(self.url("/Friend/Delete"))
            .timeout(Duration::from_secs(15))
            .json(&json!({
                "Wxid": wxid,
                "ToWxid": target,
            }))
            .send()
            .await?;
        if matches!(http_resp.status().as_u16(), 404 | 405) {
            bail!("endpointUnsupported: /Friend/Delete");
        }
        let resp: ApiResponse<Value> = http_resp.json().await?;
        if !group_management::accepted(&resp) {
            bail!("Delete failed ({}): {}", resp.code, resp.message);
        }
        Ok(())
    }

    /// Fetches own personal QR code (`/User/GetQRCode`).
    pub async fn get_user_qrcode(&self, wxid: &str, style: i32) -> Result<Vec<u8>> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/User/GetQRCode"))
            .json(&json!({ "Wxid": wxid, "Style": style }))
            .send()
            .await?
            .json()
            .await?;
        extract_base64_payload(
            &resp,
            &[
                "qrcode/buffer",
                "QrCode/buffer",
                "Qrcode/buffer",
                "qrcode/Buffer",
                "buffer",
                "Base64",
                "Data",
            ],
        )
    }

    /// Joins an existing WeChat native solitaire via `/Msg/SendSolitaire`.
    /// Sends `NewMsgID` as a raw unquoted int64 JSON number (matching `v6` `SolitaireService.ts`)
    /// and NEVER retries on unknown outcome so a lunch solitaire is never double-joined.
    pub async fn send_solitaire_join(
        &self,
        wxid: &str,
        to_wxid: &str,
        content: &str,
        new_msg_id: &str,
    ) -> SolitaireOutcome {
        let trimmed_id = new_msg_id.trim();
        let Ok(numeric_id) = trimmed_id.parse::<u64>() else {
            return SolitaireOutcome::Rejected {
                reason: "invalid solitaire NewMsgID".into(),
            };
        };
        if numeric_id == 0
            || wxid.trim().is_empty()
            || to_wxid.trim().is_empty()
            || content.trim().is_empty()
        {
            return SolitaireOutcome::Rejected {
                reason: "invalid solitaire parameters".into(),
            };
        }
        let body = format!(
            "{{\"Wxid\":{},\"ToWxid\":{},\"Content\":{},\"NewMsgID\":{numeric_id}}}",
            serde_json::to_string(wxid.trim()).unwrap_or_default(),
            serde_json::to_string(to_wxid.trim()).unwrap_or_default(),
            serde_json::to_string(content.replace("\r\n", "\n").trim()).unwrap_or_default(),
        );
        self.post_solitaire_raw(body).await
    }

    /// Creates a new WeChat native solitaire via `/Msg/SendSolitaire`.
    pub async fn send_solitaire_create(
        &self,
        wxid: &str,
        to_wxid: &str,
        title: &str,
        content: &str,
        tail: Option<&str>,
    ) -> SolitaireOutcome {
        if wxid.trim().is_empty()
            || to_wxid.trim().is_empty()
            || title.trim().is_empty()
            || content.trim().is_empty()
        {
            return SolitaireOutcome::Rejected {
                reason: "invalid solitaire create parameters".into(),
            };
        }
        let mut fields = vec![
            format!(
                "\"Wxid\":{}",
                serde_json::to_string(wxid.trim()).unwrap_or_default()
            ),
            format!(
                "\"ToWxid\":{}",
                serde_json::to_string(to_wxid.trim()).unwrap_or_default()
            ),
            format!(
                "\"Title\":{}",
                serde_json::to_string(title.replace("\r\n", "\n").trim()).unwrap_or_default()
            ),
            format!(
                "\"Content\":{}",
                serde_json::to_string(content.replace("\r\n", "\n").trim()).unwrap_or_default()
            ),
        ];
        if let Some(t) = tail.map(str::trim).filter(|s| !s.is_empty()) {
            fields.push(format!(
                "\"Tail\":{}",
                serde_json::to_string(t).unwrap_or_default()
            ));
        }
        self.post_solitaire_raw(format!("{{{}}}", fields.join(",")))
            .await
    }

    async fn post_solitaire_raw(&self, body: String) -> SolitaireOutcome {
        let resp = match self
            .http
            .post(self.url("/Msg/SendSolitaire"))
            .timeout(Duration::from_secs(20))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => return SolitaireOutcome::Unknown,
        };
        let status = resp.status().as_u16();
        if (400..500).contains(&status) && status != 408 {
            return SolitaireOutcome::Rejected {
                reason: format!("HTTP {status}"),
            };
        }
        let Ok(parsed) = resp.json::<ApiResponse<Value>>().await else {
            return SolitaireOutcome::Unknown;
        };
        if parsed.success && parsed.code == 0 {
            let new_msg_id = parsed
                .data
                .as_ref()
                .and_then(|d| d.get("SendResult"))
                .and_then(|sr| {
                    sr.get("newMsgId")
                        .or_else(|| sr.get("NewMsgId"))
                        .or_else(|| sr.get("NewMsgID"))
                        .or_else(|| sr.get("msgId"))
                        .or_else(|| sr.get("MsgId"))
                        .or_else(|| sr.get("MsgID"))
                })
                .and_then(|v| {
                    v.as_str()
                        .map(String::from)
                        .or_else(|| v.as_i64().filter(|&n| n > 0).map(|n| n.to_string()))
                        .or_else(|| v.as_u64().filter(|&n| n > 0).map(|n| n.to_string()))
                });
            let title = parsed
                .data
                .as_ref()
                .and_then(|d| d.get("Xml").and_then(Value::as_str))
                .and_then(solitaire_title_from_xml);
            return SolitaireOutcome::Joined { title, new_msg_id };
        }
        if parsed.code == -8 {
            return SolitaireOutcome::Rejected {
                reason: parsed.message.chars().take(300).collect(),
            };
        }
        SolitaireOutcome::Unknown
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SolitaireOutcome {
    Joined {
        title: Option<String>,
        new_msg_id: Option<String>,
    },
    Rejected {
        reason: String,
    },
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RedPacketOpenOutcome {
    Received { amount_fen: i64 },
    Unavailable { reason: &'static str },
    Unknown,
}

impl RedPacketOpenOutcome {
    pub fn button_text(&self) -> String {
        match self {
            Self::Received { amount_fen } if *amount_fen > 0 => {
                format!("已领取 ¥{:.2}", *amount_fen as f64 / 100.0)
            }
            Self::Received { .. } => "金额待核实".into(),
            Self::Unknown => "结果未知 · 请在微信核实".into(),
            Self::Unavailable { reason } => match *reason {
                "routeUnavailable" => "领取失败 · 接口不可用".into(),
                "empty" => "已领完".into(),
                "expired" => "已过期".into(),
                "alreadyReceived" => "已领取".into(),
                "wecomGroup" => "企微群红包暂不支持".into(),
                _ => "领取失败".into(),
            },
        }
    }

    pub fn result_text(&self) -> String {
        match self {
            Self::Received { amount_fen } => {
                format!("已确认领取 ¥{:.2}", *amount_fen as f64 / 100.0)
            }
            Self::Unknown => "领取结果未知，请到微信核实；不会重复请求。".into(),
            Self::Unavailable { reason } => match *reason {
                "routeUnavailable" => "当前协议未提供可用的红包领取路由，请在微信打开。".into(),
                "empty" => "手慢了，红包已派完。".into(),
                "expired" => "红包已过期。".into(),
                "alreadyReceived" => "该红包已领取，请在微信查看详情。".into(),
                "wecomGroup" => "企微群红包暂不支持代领，请在微信领取。".into(),
                _ => "微信未确认领取成功，红包可能已领完、过期或当前协议暂不支持该类型红包，请在微信查看。".into(),
            },
        }
    }
}

fn classify_terminal_rp_obj(obj: &Value) -> Option<RedPacketOpenOutcome> {
    if obj.get("hbStatus").and_then(Value::as_i64) == Some(4) {
        return Some(RedPacketOpenOutcome::Unavailable { reason: "empty" });
    }
    if obj.get("hbStatus").and_then(Value::as_i64) == Some(5) {
        return Some(RedPacketOpenOutcome::Unavailable { reason: "expired" });
    }
    if obj.get("receiveStatus").and_then(Value::as_i64) == Some(2) {
        return Some(RedPacketOpenOutcome::Unavailable {
            reason: "alreadyReceived",
        });
    }
    None
}

fn decode_ret_text_json(data: &Value) -> Option<Value> {
    let raw = data.pointer("/retText/buffer").and_then(Value::as_str)?;
    if raw.is_empty() || raw.len() > 24_576 {
        return None;
    }
    let bytes = B64.decode(raw).ok()?;
    let parsed: Value = serde_json::from_slice(&bytes).ok()?;
    parsed.is_object().then_some(parsed)
}

fn classify_red_packet_response(body: &Value, send_id: &str) -> RedPacketOpenOutcome {
    let Some(data) = body.get("Data").filter(|v| v.is_object()) else {
        return RedPacketOpenOutcome::Unknown;
    };
    let code = body.get("Code").and_then(Value::as_i64).unwrap_or(-1);
    let success = body
        .get("Success")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if code != 0 || !success {
        if data.get("cgiCmdid").and_then(Value::as_i64) == Some(3) {
            if let Some(ret) = decode_ret_text_json(data) {
                if let Some(term) = classify_terminal_rp_obj(&ret) {
                    return term;
                }
                if ret
                    .get("retcode")
                    .and_then(Value::as_i64)
                    .is_some_and(|r| r != 0)
                {
                    return RedPacketOpenOutcome::Unavailable {
                        reason: "wechatRejected",
                    };
                }
            }
            if data
                .get("errorType")
                .and_then(Value::as_i64)
                .is_some_and(|e| e != 0)
            {
                return RedPacketOpenOutcome::Unavailable {
                    reason: "wechatRejected",
                };
            }
        }
        return RedPacketOpenOutcome::Unknown;
    }
    if data
        .get("retcode")
        .and_then(Value::as_i64)
        .is_some_and(|r| r != 0)
    {
        return RedPacketOpenOutcome::Unavailable {
            reason: "wechatRejected",
        };
    }
    let resp_send_id = data.get("sendId").and_then(Value::as_str).unwrap_or("");
    let send_id_ok = send_id.trim().is_empty() || resp_send_id == send_id.trim();
    if data.get("retcode").and_then(Value::as_i64) == Some(0) && send_id_ok {
        let receive_id = data.get("receiveId").and_then(Value::as_str).unwrap_or("");
        let amount = data.get("amount").and_then(Value::as_i64).unwrap_or(0);
        if !receive_id.is_empty() && receive_id.len() <= 256 && amount > 0 {
            return RedPacketOpenOutcome::Received { amount_fen: amount };
        }
        if let Some(term) = classify_terminal_rp_obj(data) {
            return term;
        }
    }
    RedPacketOpenOutcome::Unknown
}

fn solitaire_title_from_xml(xml: &str) -> Option<String> {
    let start = xml.find("<title>")? + 7;
    let end = xml[start..].find("</title>")? + start;
    let raw = xml[start..end].trim();
    let stripped = raw
        .strip_prefix("<![CDATA[")
        .and_then(|s| s.strip_suffix("]]>"))
        .unwrap_or(raw);
    let decoded = decode_xml_entities(stripped).trim().to_string();
    (!decoded.is_empty()).then_some(decoded)
}

fn decode_xml_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';')
            && semi <= 12
        {
            let entity = &after[..semi];
            let replacement = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => entity[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = replacement {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

pub fn is_allowed_avatar_url(raw: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
    {
        return false;
    }
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    host == "wx.qlogo.cn"
        || host == "thirdwx.qlogo.cn"
        || host.ends_with(".qlogo.cn")
        || host == "qlogo.cn"
        || host.ends_with(".qpic.cn")
        || host == "qpic.cn"
}

fn is_disallowed_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_unspecified()
                || o[0] == 0
                || (o[0] == 100 && (64..=127).contains(&o[1]))
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_disallowed_ip(std::net::IpAddr::V4(mapped));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

async fn validate_remote_host_ips(host: &str, port: u16) -> Result<()> {
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host_unbracketed.parse::<std::net::IpAddr>() {
        if is_disallowed_ip(ip) {
            bail!("private IP rejected in media URL");
        }
        return Ok(());
    }
    let addrs = tokio::net::lookup_host((host_unbracketed, port))
        .await
        .with_context(|| format!("DNS lookup failed for {host_unbracketed}"))?;
    let mut saw_any = false;
    for addr in addrs {
        saw_any = true;
        if is_disallowed_ip(addr.ip()) {
            bail!("private/internal DNS IP rejected for {host_unbracketed}");
        }
    }
    if !saw_any {
        bail!("DNS lookup returned no addresses for {host_unbracketed}");
    }
    Ok(())
}

async fn validate_tp_url(raw: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(raw.trim()).context("invalid tp_url")?;
    if parsed.scheme() != "https" {
        bail!("tp_url must use https");
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.fragment().is_some()
    {
        bail!("tp_url contains disallowed authority/port/fragment");
    }
    let host = parsed
        .host_str()
        .map(str::to_ascii_lowercase)
        .context("tp_url missing host")?;
    if host != "wwfile.work.weixin.qq.com" {
        bail!("tp_url host not allowed: {host}");
    }
    validate_remote_host_ips(&host, 443).await?;
    Ok(parsed)
}

fn validate_remote_media_url(raw: &str) -> Result<()> {
    let parsed = reqwest::Url::parse(raw.trim()).context("invalid media URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("unsupported media URL scheme");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("credentials not allowed in media URL");
    }
    if let Some(port) = parsed.port()
        && !matches!(port, 80 | 443)
    {
        bail!("disallowed port in media URL");
    }
    let host = parsed
        .host_str()
        .map(str::to_ascii_lowercase)
        .context("missing media URL host")?;
    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
    {
        bail!("private media URL host rejected");
    }
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host_unbracketed.parse::<std::net::IpAddr>()
        && is_disallowed_ip(ip)
    {
        bail!("private IP rejected in media URL");
    }
    Ok(())
}

fn extract_base64_payload(resp: &ApiResponse<Value>, pointers: &[&str]) -> Result<Vec<u8>> {
    if resp.code != 0 || !resp.success {
        bail!("media download failed ({}): {}", resp.code, resp.message);
    }
    let data = resp.data.as_ref().context("media download missing Data")?;
    for ptr in pointers {
        let slash = format!("/{ptr}");
        if let Some(s) = data.pointer(&slash).and_then(Value::as_str)
            && !s.is_empty()
        {
            let clean = s.split(',').next_back().unwrap_or(s);
            return Ok(B64.decode(clean)?);
        }
    }
    if let Some(s) = data.as_str()
        && !s.is_empty()
    {
        let clean = s.split(',').next_back().unwrap_or(s);
        return Ok(B64.decode(clean)?);
    }
    bail!("media download response contained no recognizable base64 payload")
}

/// Extracts and percent-decodes the real WeChat login QR link from `wx2tg-server`'s `QrUrl`
/// (which wraps the link as `?url=...` or `?data=...`).
pub fn extract_qr_link(qr_url: &str) -> Option<String> {
    let query = qr_url.split_once('?')?.1;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && (k == "url" || k == "data")
            && !v.is_empty()
        {
            return Some(percent_decode_str(v));
        }
    }
    if qr_url.starts_with("http://weixin.qq.com/") || qr_url.starts_with("https://weixin.qq.com/") {
        return Some(qr_url.to_string());
    }
    None
}

fn percent_decode_str(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((h << 4) | l);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn json_string_field(obj: &Value, key: &str) -> Option<String> {
    let val = obj.get(key)?;
    let raw = val
        .as_str()
        .or_else(|| val.get("string").and_then(Value::as_str))
        .or_else(|| val.get("String").and_then(Value::as_str))?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn verify_send_receipt(
    op: &str,
    resp: ApiResponse<Value>,
    expected_to: &str,
) -> Result<SendReceipt> {
    if resp.code != 0 || !resp.success {
        bail!("{op} failed ({}): {}", resp.code, resp.message);
    }
    if let Some(ref data) = resp.data {
        let base_ret = data
            .pointer("/BaseResponse/Ret")
            .or_else(|| data.pointer("/BaseResponse/ret"))
            .or_else(|| data.pointer("/baseResponse/ret"))
            .and_then(Value::as_i64);
        if let Some(ret) = base_ret
            && ret != 0
        {
            bail!("{op} rejected by BaseResponse.Ret={ret}");
        }
        let first_row = data
            .get("List")
            .or_else(|| data.get("list"))
            .or_else(|| data.get("EmojiItem"))
            .or_else(|| data.get("emojiItem"))
            .and_then(Value::as_array)
            .and_then(|a| a.first());
        if let Some(row) = first_row {
            let row_ret = row
                .get("Ret")
                .or_else(|| row.get("ret"))
                .and_then(Value::as_i64);
            if let Some(ret) = row_ret
                && ret != 0
            {
                bail!("{op} rejected by item Ret={ret}");
            }
            if let Some(to) = json_string_field(row, "ToUserName")
                .or_else(|| json_string_field(row, "toUserName"))
                .or_else(|| json_string_field(row, "ToUsetName"))
                && !expected_to.is_empty()
                && to != expected_to
            {
                bail!("{op} receipt ToUserName mismatch ({to} != {expected_to})");
            }
        } else if let Some(to) = json_string_field(data, "ToUserName")
            .or_else(|| json_string_field(data, "toUserName"))
            .or_else(|| json_string_field(data, "ToUsetName"))
            && !expected_to.is_empty()
            && to != expected_to
        {
            bail!("{op} receipt ToUserName mismatch ({to} != {expected_to})");
        }
    }
    Ok(parse_receipt(resp.data))
}

fn parse_receipt(data: Option<Value>) -> SendReceipt {
    let Some(data) = data else {
        return SendReceipt::default();
    };
    let entry = data
        .get("List")
        .or_else(|| data.get("list"))
        .or_else(|| data.get("EmojiItem"))
        .or_else(|| data.get("emojiItem"))
        .unwrap_or(&data);
    let row = entry.as_array().and_then(|v| v.first()).unwrap_or(entry);
    match serde_json::from_value(row.clone()) {
        Ok(receipt) => receipt,
        Err(err) => {
            tracing::warn!(%err, "failed to deserialize WeChat send receipt");
            SendReceipt::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_qr_link_decodes_wrapped_weixin_url() {
        let wrapped = "https://api.qrserver.com/v1/create-qr-code/?size=200x200&data=https%3A%2F%2Fweixin.qq.com%2Fx%2Fabc123";
        assert_eq!(
            extract_qr_link(wrapped).as_deref(),
            Some("https://weixin.qq.com/x/abc123")
        );
    }

    #[test]
    fn classifies_v6_auto_hong_bao_received_and_precheck_empty() {
        let ok_body = json!({
            "Code": 0,
            "Success": true,
            "Data": {
                "retcode": 0,
                "sendId": "sid123",
                "receiveId": "rid456",
                "amount": 188
            }
        });
        assert_eq!(
            classify_red_packet_response(&ok_body, "sid123"),
            RedPacketOpenOutcome::Received { amount_fen: 188 }
        );

        let precheck_b64 = B64.encode(br#"{"hbStatus":4,"retcode":0}"#);
        let empty_body = json!({
            "Code": -1,
            "Success": false,
            "Data": {
                "cgiCmdid": 3,
                "retText": { "buffer": precheck_b64 }
            }
        });
        assert_eq!(
            classify_red_packet_response(&empty_body, "sid123"),
            RedPacketOpenOutcome::Unavailable { reason: "empty" }
        );
    }

    #[test]
    fn extracts_solitaire_title_from_xml() {
        let xml = "<appmsg><title><![CDATA[#接龙\n今日用餐\n\n1. 张三]]></title></appmsg>";
        assert_eq!(
            solitaire_title_from_xml(xml).as_deref(),
            Some("#接龙\n今日用餐\n\n1. 张三")
        );
    }

    #[test]
    fn parse_receipt_handles_emoji_img_and_voice_payloads() {
        let emoji = json!({
            "emojiItemCount": 1,
            "emojiItem": [{
                "ret": 0,
                "msgId": 1001,
                "newMsgId": 888999000111222u64
            }]
        });
        let r_emoji = parse_receipt(Some(emoji));
        assert_eq!(r_emoji.msg_id, 1001);
        assert_eq!(r_emoji.new_msg_id, "888999000111222");

        let img = json!({
            "Msgid": 2002,
            "Newmsgid": 777666555444333u64,
            "CreateTime": 1797055508
        });
        let r_img = parse_receipt(Some(img));
        assert_eq!(r_img.msg_id, 2002);
        assert_eq!(r_img.new_msg_id, "777666555444333");

        let voice = json!({
            "MsgId": 3003,
            "ClientMsgId": "1759149513",
            "CreateTime": 1797055577,
            "NewMsgId": 666555444333222u64
        });
        let r_voice = parse_receipt(Some(voice));
        assert_eq!(r_voice.msg_id, 3003);
        assert_eq!(r_voice.client_msg_id, Some(1759149513));
        assert_eq!(r_voice.new_msg_id, "666555444333222");
    }
}

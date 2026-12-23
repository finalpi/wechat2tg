use super::*;

impl WechatPadClient {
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

    /// Fetches the logged-in account's own nickname via `/User/GetContractProfile`,
    /// falling back to `/Friend/GetContractDetail` when needed.
    pub async fn get_self_nickname(&self, wxid: &str) -> Result<Option<String>> {
        if wxid.trim().is_empty() {
            return Ok(None);
        }
        if let Ok(http_resp) = self
            .http
            .post(self.url("/User/GetContractProfile"))
            .timeout(Duration::from_secs(5))
            .json(&json!({ "Wxid": wxid }))
            .send()
            .await
            && let Ok(resp) = http_resp.json::<ApiResponse<Value>>().await
            && resp.code == 0
            && let Some(data) = resp.data
        {
            let candidates = [
                data.pointer("/userInfo/nickName/string"),
                data.pointer("/userInfo/NickName/string"),
                data.pointer("/UserInfo/NickName/string"),
                data.pointer("/UserInfo/nickName/string"),
                data.pointer("/userInfo/nickName"),
                data.pointer("/NickName/string"),
                data.pointer("/nickName/string"),
                data.get("NickName"),
                data.get("nickName"),
            ];
            for cand in candidates.into_iter().flatten() {
                if let Some(s) = cand.as_str().map(str::trim)
                    && !s.is_empty()
                    && s != wxid
                {
                    return Ok(Some(s.to_string()));
                }
            }
        }
        if let Ok(Some(profile)) = self.get_contact_profile(wxid, wxid).await {
            let nick = profile.nickname.trim();
            if !nick.is_empty() && nick != wxid {
                return Ok(Some(nick.to_string()));
            }
        }
        Ok(None)
    }

    /// Fetches the logged-in account's own avatar URL via `/User/GetContractProfile`,
    /// falling back to `/Friend/GetContractDetail` when needed.
    pub async fn get_self_avatar_url(&self, wxid: &str) -> Result<Option<String>> {
        if wxid.trim().is_empty() {
            return Ok(None);
        }
        if let Ok(http_resp) = self
            .http
            .post(self.url("/User/GetContractProfile"))
            .timeout(Duration::from_secs(5))
            .json(&json!({ "Wxid": wxid }))
            .send()
            .await
            && let Ok(resp) = http_resp.json::<ApiResponse<Value>>().await
            && resp.code == 0
            && let Some(data) = resp.data
        {
            let candidates = [
                data.pointer("/userInfoExt/bigHeadImgUrl"),
                data.pointer("/userInfoExt/BigHeadImgUrl"),
                data.pointer("/UserInfoExt/BigHeadImgUrl"),
                data.pointer("/userInfoExt/smallHeadImgUrl"),
                data.pointer("/userInfoExt/SmallHeadImgUrl"),
                data.pointer("/UserInfoExt/SmallHeadImgUrl"),
                data.pointer("/userInfo/bigHeadImgUrl"),
                data.pointer("/userInfo/smallHeadImgUrl"),
                data.get("BigHeadImgUrl"),
                data.get("SmallHeadImgUrl"),
                data.get("bigHeadImgUrl"),
                data.get("smallHeadImgUrl"),
            ];
            for cand in candidates.into_iter().flatten() {
                if let Some(s) = cand.as_str().map(str::trim)
                    && (s.starts_with("http://") || s.starts_with("https://"))
                {
                    return Ok(Some(s.to_string()));
                }
            }
        }
        if let Ok(Some(profile)) = self.get_contact_profile(wxid, wxid).await {
            let url = profile.avatar_url.trim();
            if url.starts_with("http://") || url.starts_with("https://") {
                return Ok(Some(url.to_string()));
            }
        }
        Ok(None)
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

}


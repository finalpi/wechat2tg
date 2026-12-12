use super::*;

impl WechatPadClient {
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

}


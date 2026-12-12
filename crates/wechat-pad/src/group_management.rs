use super::*;
use anyhow::ensure;
use std::collections::HashSet;

pub(super) fn valid_room(id: &str) -> bool {
    id.len() <= 128
        && id.strip_suffix("@chatroom").is_some_and(|s| {
            !s.is_empty()
                && !s.contains('@')
                && !s
                    .chars()
                    .any(|c| c.is_whitespace() || "<>:\"'\\/,".contains(c))
        })
}

fn wx_text(value: &Value) -> &str {
    value
        .as_str()
        .or_else(|| {
            ["string", "String_", "buffer"]
                .iter()
                .find_map(|k| value[*k].as_str())
        })
        .unwrap_or("")
        .trim()
}

fn numeric(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

fn member_admin(payload: &Value, wxid: &str) -> Option<bool> {
    let members = payload
        .pointer("/NewChatroomData/ChatRoomMember")?
        .as_array()?;
    let own = members.iter().find(|member| {
        member
            .get("UserName")
            .or_else(|| member.get("userName"))
            .is_some_and(|v| wx_text(v) == wxid)
    })?;
    let flags = own
        .get("ChatroomMemberFlag")
        .or_else(|| own.get("chatroomMemberFlag"))
        .and_then(numeric)
        .unwrap_or_default();
    Some(flags & 2048 != 0)
}

fn parse_room(
    account: &str,
    room: &str,
    info: Value,
    detail: Value,
    members: Value,
) -> ChatRoomMeta {
    let contact = if let Some(all) = info.get("ContactList").and_then(Value::as_array) {
        all.iter()
            .find(|c| wx_text(&c["UserName"]) == room)
            .or_else(|| {
                all.first()
                    .filter(|c| all.len() == 1 && wx_text(&c["UserName"]).is_empty())
            })
            .unwrap_or(&Value::Null)
    } else {
        &info
    };
    let owner = wx_text(&contact["ChatRoomOwner"]);
    let own = !account.is_empty() && owner == account;
    let member_count = [&members, contact]
        .into_iter()
        .flat_map(|source| {
            let list = &source["NewChatroomData"];
            [
                numeric(&list["MemberCount"])
                    .and_then(|count| usize::try_from(count).ok())
                    .unwrap_or(0),
                list["ChatRoomMember"].as_array().map_or(0, Vec::len),
            ]
        })
        .max()
        .unwrap_or_default();
    ChatRoomMeta {
        name: wx_text(&contact["NickName"]).to_owned(),
        owner_wxid: owner.to_owned(),
        avatar_url: wx_text(
            contact
                .get("SmallHeadImgUrl")
                .unwrap_or(&contact["BigHeadImgUrl"]),
        )
        .to_owned(),
        is_admin: own
            || (!account.is_empty()
                && member_admin(&members, account)
                    .or_else(|| member_admin(contact, account))
                    .unwrap_or(false)),
        member_count,
        announcement: wx_text(&detail["Announcement"]).to_owned(),
        announcement_editor: wx_text(&detail["AnnouncementEditor"]).to_owned(),
        announcement_publish_time: numeric(&detail["AnnouncementPublishTime"]).unwrap_or_default(),
    }
}

pub(super) fn accepted(response: &ApiResponse<Value>) -> bool {
    if response.code != 0 || !response.success {
        return false;
    }
    let Some(d) = response.data.as_ref() else {
        return true;
    };
    [
        "/BaseResponse/ret",
        "/baseResponse/ret",
        "/OplogRet/Ret/0",
        "/Ret/0",
    ]
    .iter()
    .all(|k| {
        d.pointer(k)
            .is_none_or(|v| v.is_null() || numeric(v) == Some(0))
    })
}

pub(super) fn clearable(value: &str, limit: usize) -> Result<&str> {
    let value = value.trim();
    ensure!(
        value.encode_utf16().count() <= limit,
        "最多允许 {limit} 个字符"
    );
    Ok(if value == "-" || value.eq_ignore_ascii_case("clear") {
        ""
    } else {
        value
    })
}

pub(super) fn members_csv(account: &str, ids: &[String], minimum: usize) -> Result<String> {
    let mut out = vec![];
    let mut seen = HashSet::new();
    for v in ids {
        let v = v.trim();
        if v.is_empty() || v == account || !seen.insert(v) {
            continue;
        }
        ensure!(
            v.len() <= 128
                && !v.starts_with("gh_")
                && !v.contains("@chatroom")
                && !v.contains("@im.chatroom")
                && !matches!(
                    v,
                    "filehelper"
                        | "weixin"
                        | "fmessage"
                        | "medianote"
                        | "floatbottle"
                        | "qmessage"
                        | "qqmail"
                )
                && !v
                    .chars()
                    .any(|c| c.is_whitespace() || "<>:\"'\\/,".contains(c)),
            "不支持的联系人 ID"
        );
        out.push(v);
    }
    ensure!(
        (minimum..=40).contains(&out.len()),
        "需选择 {minimum} 至 40 位好友"
    );
    Ok(out.join(","))
}

impl WechatPadClient {
    async fn room_request(&self, account: &str, room: &str, path: &str) -> Option<Value> {
        let result = self
            .http
            .post(self.url(path))
            .timeout(Duration::from_secs(12))
            .json(&json!({"Wxid":account,"QID":room}))
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?
            .json::<ApiResponse<Value>>()
            .await
            .ok()?;
        if !accepted(&result) {
            return None;
        }
        result.data
    }

    pub async fn get_chatroom_meta(&self, account: &str, room: &str) -> Result<ChatRoomMeta> {
        ensure!(valid_room(room), "不支持该群类型");
        let (info, detail, members) = tokio::join!(
            self.room_request(account, room, "/Group/GetChatRoomInfo"),
            self.room_request(account, room, "/Group/GetChatRoomInfoDetail"),
            self.room_request(account, room, "/Group/GetChatRoomMemberDetail"),
        );
        ensure!(
            info.is_some() || detail.is_some() || members.is_some(),
            "无法获取微信群资料"
        );
        Ok(parse_room(
            account,
            room,
            info.unwrap_or_default(),
            detail.unwrap_or_default(),
            members.unwrap_or_default(),
        ))
    }

    #[allow(dead_code)]
    pub(super) async fn require_admin(&self, account: &str, room: &str) -> Result<()> {
        self.require_admin_with_fallback(account, room, None).await
    }

    /// Checks live group admin/owner status, falling back to `cached_owner` ONLY when WeChat's
    /// live `ChatRoomOwner` is empty (`v6:WechatGroupManageService.ts:221-224`).
    pub(super) async fn require_admin_with_fallback(
        &self,
        account: &str,
        room: &str,
        cached_owner: Option<&str>,
    ) -> Result<()> {
        let meta = self.get_chatroom_meta(account, room).await?;
        let allowed = meta.is_admin
            || (meta.owner_wxid.trim().is_empty()
                && cached_owner.map(str::trim) == Some(account));
        ensure!(allowed, "仅微信群主或管理员可以修改群名和群公告");
        Ok(())
    }

    pub async fn invite_chatroom_members(
        &self,
        account: &str,
        room: &str,
        ids: &[String],
        count: usize,
    ) -> Result<&'static str> {
        ensure!(valid_room(room), "不支持的群聊");
        let members = members_csv(account, ids, 1)?;
        let body = json!({"Wxid":account,"ChatRoomName":room,"ToWxids":members});
        for (path, mode) in [
            ("/Group/AddChatRoomMember", "added"),
            ("/Group/InviteChatRoomMember", "invited"),
        ] {
            if count >= 40 && mode == "added" {
                continue;
            }
            // Only fall back after an explicit rejection. A network timeout may have
            // occurred after WeChat accepted the original request.
            let http_resp = self
                .http
                .post(self.url(path))
                .timeout(Duration::from_secs(20))
                .json(&body)
                .send()
                .await?;
            if matches!(http_resp.status().as_u16(), 404 | 405) {
                if mode == "invited" {
                    bail!("endpointUnsupported: {path}");
                }
                continue;
            }
            let res = http_resp
                .error_for_status()?
                .json::<ApiResponse<Value>>()
                .await?;
            if accepted(&res) {
                return Ok(mode);
            }
            if mode == "invited" || matches!(res.code, 404 | 405) {
                bail!("微信未确认邀请成功，返回码 {}", res.code);
            }
        }
        bail!("微信未确认邀请成功")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_admin_precedence() {
        let stale = json!({"ContactList":[{"UserName":"xy@chatroom","NewChatroomData":{"ChatRoomMember":[{"UserName":{"string":"me"},"ChatroomMemberFlag":2048}]}}]});
        let live = json!({"NewChatroomData":{"ChatRoomMember":[{"userName":"me","chatroomMemberFlag":0}]}});
        assert!(parse_room("me", "xy@chatroom", stale.clone(), Value::Null, Value::Null).is_admin);
        assert!(!parse_room("me", "xy@chatroom", stale.clone(), Value::Null, live).is_admin);
        assert!(!parse_room("me", "another@chatroom", stale, Value::Null, Value::Null).is_admin);
        assert!(
            parse_room(
                "me",
                "xy@chatroom",
                json!({"ChatRoomOwner":{"string":"me"}}),
                Value::Null,
                Value::Null
            )
            .is_admin
        );
    }
    #[test]
    fn rejects_ambiguous_or_oversized_members() {
        assert_eq!(
            members_csv("me", &["me".into(), "a".into(), "a".into(), "b".into()], 2).unwrap(),
            "a,b"
        );
        assert!(members_csv("me", &["a,b".into()], 1).is_err());
        assert!(
            members_csv(
                "me",
                &(0..41).map(|i| format!("id{i}")).collect::<Vec<_>>(),
                1
            )
            .is_err()
        );
        assert_eq!(clearable("CLEAR", 64).unwrap(), "");
    }
    #[test]
    fn inner_errors_are_not_success() {
        for data in [
            json!({"BaseResponse":{"ret":-14}}),
            json!({"OplogRet":{"Ret":["1"]}}),
        ] {
            let response: ApiResponse<Value> =
                serde_json::from_value(json!({"Success":true,"Code":0,"Message":"","Data":data}))
                    .unwrap();
            assert!(!accepted(&response));
        }
    }
}

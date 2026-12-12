use super::*;
use quick_xml::{Reader, events::Event};

fn string_value(v: &Value) -> &str {
    v.as_str()
        .or_else(|| v.get("string").and_then(Value::as_str))
        .unwrap_or("")
        .trim()
}

fn valid_official_url(input: &str) -> bool {
    reqwest::Url::parse(input).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && match url.host_str() {
                Some("weixin.qq.com") => {
                    (url.path().starts_with("/r/") || url.path().starts_with("/q/"))
                        && !url.path()[3..].is_empty()
                }
                Some("u.wechat.com") => url.path().len() > 1,
                _ => false,
            }
    })
}

impl WechatPadClient {
    async fn friend_api(&self, path: &str, params: Value) -> Result<Value> {
        let response: ApiResponse<Value> = self
            .http
            .post(self.url(path))
            .timeout(Duration::from_secs(15))
            .json(&params)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let data = response.data.unwrap_or_default();
        if !response.success || response.code != 0 {
            bail!("微信请求失败，返回码 {}", response.code);
        }
        Ok(data)
    }

    pub async fn lookup_friend(
        &self,
        account: &str,
        input: &str,
        official: bool,
    ) -> Result<(String, String, String)> {
        let key = if official {
            if !valid_official_url(input) {
                bail!("请使用微信 /r/ 或 /q/ 公众号二维码链接");
            }
            let data=self.friend_api("/Tools/GetA8Key",json!({"Wxid":account,"OpCode":2,"Scene":4,"CodeType":19,"CodeVersion":1,"ReqUrl":input.trim_end_matches("@qr"),"NetType":"WIFI"})).await?;
            let full = string_value(&data["FullURL"]);
            if full.is_empty() {
                format!("{}@qr", input.trim_end_matches("@qr"))
            } else {
                full.to_string()
            }
        } else {
            input.to_owned()
        };
        let d=self.friend_api("/Friend/Search",json!({
            "Wxid":account, "ToUserName":key,"FromScene":if official {1}else{0},"SearchScene":if official {2}else{1}
        })).await?;
        let v1 = string_value(&d["UserName"]);
        let v2 = string_value(&d["AntispamTicket"]);
        let name = string_value(&d["NickName"]);
        let is_account = d["VerifyFlag"].as_i64().unwrap_or(0) & 8 != 0
            || d["CustomizedInfo"]["BrandFlag"].as_i64().unwrap_or(0) > 0
            || serde_json::from_str::<Value>(string_value(&d["CustomizedInfo"]["ExternalInfo"]))
                .is_ok_and(|v| !string_value(&v["Appid"]).is_empty());
        if official != is_account {
            bail!("目标类型不符，请核对公众号二维码或好友账号");
        }
        if v1.is_empty() || (!official && v2.is_empty()) {
            bail!("未找到可添加的用户");
        }
        Ok((v1.into(), v2.into(), name.into()))
    }

    pub async fn add_lookup_friend(&self, account: &str, v1: &str, v2: &str) -> Result<()> {
        let d=self.friend_api("/Friend/SendRequest",json!({
            "Wxid":account,"V1":v1,"V2":v2,"Opcode":2,"Scene":0,"VerifyContent":"你好，我想添加你为好友"
        })).await?;
        if d["BaseResponse"]["ret"].as_i64().unwrap_or(0) != 0 {
            bail!("微信未确认好友请求");
        }
        Ok(())
    }
    pub async fn follow_official(&self, account: &str, v1: &str, v2: &str) -> Result<()> {
        let d = self
            .friend_api(
                "/Friend/SendRequest",
                json!({
                    "Wxid":account,"V1":v1,"V2":v2,"Opcode":1,"Scene":30,"VerifyContent":""
                }),
            )
            .await?;
        let name = string_value(&d["Username"]);
        let name = if name.is_empty() {
            string_value(&d["UserName"])
        } else {
            name
        };
        if !name.starts_with("gh_")
            || name.len() < 6
            || d["BaseResponse"]["ret"].as_i64().unwrap_or(0) != 0
        {
            bail!("微信未确认关注成功，请先在微信中核对");
        }
        Ok(())
    }

    pub async fn moments_for_contact(
        &self,
        account: &str,
        target: &str,
        cursor: u64,
        md5: &str,
    ) -> Result<(Vec<Value>, u64, String)> {
        let (posts, next, next_md5, _tip) = self
            .moments_for_contact_with_tip(account, target, cursor, md5)
            .await?;
        Ok((posts, next, next_md5))
    }

    pub async fn moments_for_contact_with_tip(
        &self,
        account: &str,
        target: &str,
        cursor: u64,
        md5: &str,
    ) -> Result<(Vec<Value>, u64, String, String)> {
        let d = self
            .friend_api(
                "/FriendCircle/GetDetail",
                json!({"Wxid":account,"Towxid":target,"Maxid":cursor,"Fristpagemd5":md5}),
            )
            .await?;
        let ret = d["BaseResponse"]["ret"].as_i64().unwrap_or(0);
        if !matches!(ret, 0 | 2004 | 207) {
            bail!("朋友圈访问失败，微信返回 {ret}");
        }
        let tip = string_value(&d["RetTips"]);
        let tip = if tip.is_empty() {
            string_value(&d["retTips"]).to_string()
        } else {
            tip.to_string()
        };
        let mut posts = vec![];
        let mut next = 0;
        for row in d["ObjectList"].as_array().into_iter().flatten().take(50) {
            if let Some(post) = parse_post(row, target) {
                let id = post["id"].as_u64().unwrap_or(0);
                if cursor != 0 && id >= cursor {
                    continue;
                }
                if next == 0 || id < next {
                    next = id;
                }
                posts.push(post);
            }
        }
        Ok((
            posts,
            if ret == 207 { 0 } else { next },
            string_value(&d["FristPageMd5"]).into(),
            tip,
        ))
    }
}

fn parse_post(row: &Value, target: &str) -> Option<Value> {
    if string_value(&row["Username"]) != target || row["DeleteFlag"].as_i64().unwrap_or(0) != 0 {
        return None;
    }
    let xml = row["ObjectDesc"]["buffer"].as_str()?;
    if xml.len() > 131072 {
        return None;
    }
    let mut reader = Reader::from_str(xml);
    let mut path = Vec::<String>::new();
    let mut fields = std::collections::HashMap::new();
    let mut photos = Vec::new();
    let mut other_media = false;
    let mut content_title = String::new();
    let mut content_url = String::new();
    let mut media = Value::Null;
    loop {
        let event = reader.read_event().ok()?;
        let text = match event {
            Event::Start(el) => {
                path.push(std::str::from_utf8(el.name().as_ref()).ok()?.to_string());
                if path == ["TimelineObject", "ContentObject", "mediaList", "media"] {
                    media = json!({});
                }
                if path.len() > 64 {
                    return None;
                }
                continue;
            }
            Event::End(_) => {
                if path == ["TimelineObject", "ContentObject", "mediaList", "media"] {
                    if media["type"] == "2" {
                        if photos.len() < 9 {
                            photos.push(media.take());
                        }
                    } else if media.get("type").is_some() {
                        other_media = true;
                        media = Value::Null;
                    }
                }
                path.pop()?;
                continue;
            }
            Event::Text(t) => t.unescape().ok()?.into_owned(),
            Event::CData(t) => t.decode().ok()?.into_owned(),
            Event::Eof => break,
            Event::DocType(_) => return None,
            _ => continue,
        };
        if path.len() == 5
            && path[..4] == ["TimelineObject", "ContentObject", "mediaList", "media"]
            && matches!(path[4].as_str(), "type" | "url" | "thumb")
            && text.len() <= 768
        {
            media[&path[4]] = json!(text.trim());
        }
        if path.len() == 3
            && path[0] == "TimelineObject"
            && path[1] == "ContentObject"
        {
            match path[2].as_str() {
                "title" if content_title.is_empty() => content_title = text.trim().to_string(),
                "contentUrl" if content_url.is_empty() => content_url = text.trim().to_string(),
                _ => {}
            }
        }
        if path.len() == 2
            && path[0] == "TimelineObject"
            && matches!(
                path[1].as_str(),
                "username" | "id" | "createTime" | "contentDesc"
            )
        {
            fields.insert(path[1].clone(), text);
        }
    }
    let id = fields.get("id")?.trim().parse::<u64>().ok()?;
    let ts = fields.get("createTime")?.trim().parse::<u64>().ok()?;
    if id == 0
        || fields.get("username")?.trim() != target
        || !(1..=4102444800).contains(&ts)
        || row["Id"]
            .as_u64()
            .or_else(|| row["Id"].as_str()?.parse().ok())
            != Some(id)
    {
        return None;
    }
    let raw_desc = fields.get("contentDesc").map(String::as_str).unwrap_or("").trim();
    let combined_text = if !raw_desc.is_empty() {
        raw_desc.to_string()
    } else if !content_title.is_empty() && !content_url.is_empty() {
        format!("{content_title}\n{content_url}")
    } else if !content_title.is_empty() {
        content_title.clone()
    } else {
        content_url.clone()
    };
    let mut obj = json!({
        "id": id,
        "time": ts,
        "text": combined_text.chars().take(2600).collect::<String>(),
        "likes": row["LikeCount"],
        "comments": row["CommentCount"],
        "photos": photos
    });
    if other_media {
        obj["otherMedia"] = json!(true);
    }
    if !content_title.is_empty() {
        obj["title"] = json!(content_title);
    }
    Some(obj)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verifies_post_owner_and_exact_message_id() {
        let row = json!({"Username":"wxid_a","Id":"18446744073709551615","ObjectDesc":{"buffer":"<TimelineObject><username>wxid_a</username><id>18446744073709551615</id><createTime>100</createTime><contentDesc><![CDATA[hi]]></contentDesc></TimelineObject>"}});
        assert_eq!(
            parse_post(&row, "wxid_a").unwrap()["id"].as_u64(),
            Some(u64::MAX)
        );
        assert!(parse_post(&row, "wxid_b").is_none());
    }
    #[test]
    fn validates_qr_before_lookup() {
        assert!(valid_official_url("https://weixin.qq.com/r/abc"));
        assert!(!valid_official_url(
            "https://weixin.qq.com.example.com/r/abc"
        ));
        assert!(!valid_official_url("https://weixin.qq.com/"));
    }
}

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
            && match url.host_str().map(str::to_ascii_lowercase).as_deref() {
                Some("weixin.qq.com") => {
                    let path = url.path();
                    path.len() > 3
                        && (path[..3].eq_ignore_ascii_case("/r/")
                            || path[..3].eq_ignore_ascii_case("/q/"))
                }
                Some("u.wechat.com") => url.path().len() > 1,
                _ => false,
            }
    })
}

fn moments_photo_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 {
        return None;
    }
    let mut url = reqwest::Url::parse(trimmed).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let host_ok = if let Some(prefix) = host.strip_suffix(".qpic.cn") {
        prefix == "mmbiz"
            || (prefix.ends_with("mmsns")
                && prefix
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
    } else {
        false
    };
    if !host_ok {
        return None;
    }
    let rest = url.path().strip_prefix("/mmsns/")?;
    let (id, suffix) = rest.split_once('/')?;
    if id.is_empty()
        || id.len() > 512
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        || suffix.is_empty()
        || suffix.len() > 5
        || !suffix.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let _ = url.set_scheme("https");
    Some(url.to_string())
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
        let clean_md5 = if cursor > 0
            && !md5.trim().is_empty()
            && md5.trim().len() <= 64
            && md5.trim().bytes().all(|b| b.is_ascii_hexdigit())
        {
            md5.trim()
        } else {
            ""
        };
        let d = self
            .friend_api(
                "/FriendCircle/GetDetail",
                json!({"Wxid":account,"Towxid":target,"Maxid":cursor,"Fristpagemd5":clean_md5}),
            )
            .await?;
        let ret = d["BaseResponse"]["ret"].as_i64().unwrap_or(0);
        if !matches!(ret, 0 | 2004 | 207) {
            bail!("朋友圈访问失败，微信返回 {ret}");
        }
        let raw_tip = d
            .get("RetTips")
            .or_else(|| d.get("retTips"))
            .and_then(|v| v.as_array().and_then(|a| a.first()).or(Some(v)));
        let tip: String = raw_tip
            .map(string_value)
            .unwrap_or("")
            .chars()
            .filter(|c| *c >= ' ' || matches!(c, '\n' | '\r' | '\t'))
            .take(240)
            .collect();
        let mut posts = vec![];
        let mut seen_ids = std::collections::HashSet::new();
        let mut next = 0;
        for row in d["ObjectList"].as_array().into_iter().flatten().take(50) {
            if let Some(post) = parse_post(row, target) {
                let id = post["id"].as_u64().unwrap_or(0);
                if (cursor != 0 && id >= cursor) || !seen_ids.insert(id) {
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
    let mut fields: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut photos = Vec::new();
    let mut media_count = 0usize;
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
                    media_count += 1;
                    if media_count > 9 {
                        other_media = true;
                        media = Value::Null;
                    } else if media["type"] == "2" {
                        let valid_url = media["url"].as_str().and_then(moments_photo_url);
                        let valid_thumb = media["thumb"].as_str().and_then(moments_photo_url);
                        if valid_url.is_some() || valid_thumb.is_some() {
                            let mut entry = json!({ "type": "2" });
                            if let Some(u) = valid_url {
                                entry["url"] = json!(u);
                            }
                            if let Some(t) = valid_thumb {
                                entry["thumb"] = json!(t);
                            }
                            photos.push(entry);
                        } else {
                            other_media = true;
                        }
                        media = Value::Null;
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
        {
            let existing = media[&path[4]].as_str().unwrap_or("");
            if existing.len().saturating_add(text.len()) <= 768 {
                let combined = format!("{existing}{text}");
                media[&path[4]] = json!(combined.trim());
            }
        }
        if path.len() == 3
            && path[0] == "TimelineObject"
            && path[1] == "ContentObject"
        {
            match path[2].as_str() {
                "title" if content_title.len() < 512 => content_title.push_str(&text),
                "contentUrl" if content_url.len() < 1024 => content_url.push_str(&text),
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
            fields.entry(path[1].clone()).or_default().push_str(&text);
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
    let content_title = content_title.trim().to_string();
    let content_url = content_url.trim().to_string();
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
    let nick: String = string_value(&row["Nickname"])
        .chars()
        .filter(|c| *c >= ' ' || matches!(c, '\n' | '\r' | '\t'))
        .take(100)
        .collect();
    let name = if nick.is_empty() {
        target.to_string()
    } else {
        nick
    };
    let mut obj = json!({
        "id": id,
        "name": name,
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

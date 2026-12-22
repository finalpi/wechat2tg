use super::*;
use crate::ResolvedWechatH5;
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
                Some("weixin.qq.com" | "u.wechat.com") => {
                    let path = url.path();
                    path.len() > 3
                        && (path[..3].eq_ignore_ascii_case("/r/")
                            || path[..3].eq_ignore_ascii_case("/q/"))
                }
                _ => false,
            }
    })
}

pub fn moments_photo_url(raw: &str) -> Option<String> {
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

/// Validates a WeChat Moments video or video-thumbnail CDN URL (e.g.
/// `shzjwxsns.video.qq.com/.../snsvideodownload?...`, `vweixinthumb.tc.qq.com/...`).
pub fn moments_video_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 1500 {
        return None;
    }
    let url = reqwest::Url::parse(trimmed).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let valid_chars = host
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.');
    let host_ok = valid_chars
        && (host.ends_with(".video.qq.com")
            || host.ends_with(".tc.qq.com")
            || host.ends_with(".qpic.cn"));
    if !host_ok {
        return None;
    }
    let path = url.path();
    let path_ok = path.contains("snsvideodownload")
        || path.contains("stodownload")
        || path.starts_with("/mmsns/");
    if !path_ok {
        return None;
    }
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

    /// Resolves a WeChat H5 / Official Account OAuth / MP link using the active Pad session
    /// (`GetA8Key` -> `OauthAuthorize` -> `MpGetA8Key`), returning the signed redirect/full URL
    /// and any WeChat session headers/cookies. Gracefully falls back to `raw_url` when no
    /// ticket exchange applies so the caller can still open it in the MicroMessenger H5 sandbox.
    pub async fn resolve_wechat_h5_url(
        &self,
        account: &str,
        raw_url: &str,
    ) -> Result<ResolvedWechatH5> {
        let trimmed = raw_url.trim();
        let parsed = reqwest::Url::parse(trimmed)?;
        if !matches!(parsed.scheme(), "http" | "https") {
            bail!("仅支持 HTTP/HTTPS 网页链接");
        }

        let mut out = ResolvedWechatH5 {
            original_url: trimmed.to_string(),
            resolved_url: trimmed.to_string(),
            headers: Vec::new(),
            cookies: Vec::new(),
            used_wechat_auth: false,
        };
        if account.trim().is_empty() {
            return Ok(out);
        }

        let mut oauth_appid = String::new();
        let mut orig_state: Option<String> = None;
        for (k, v) in parsed.query_pairs() {
            if k.eq_ignore_ascii_case("appid") && oauth_appid.is_empty() {
                oauth_appid = v.trim().to_string();
            } else if k == "state" && orig_state.is_none() {
                orig_state = Some(v.into_owned());
            }
        }
        let is_oauth_authorize = |u: &str| {
            u.to_ascii_lowercase()
                .contains("open.weixin.qq.com/connect/oauth2/authorize")
        };

        let extract_a8_meta = |data: &Value, out: &mut ResolvedWechatH5| {
            if let Some(arr) = data
                .get("HttpHeader")
                .or_else(|| data.get("httpHeader"))
                .and_then(Value::as_array)
            {
                for row in arr {
                    let k = string_value(&row["Key"]);
                    let v = string_value(&row["Value"]);
                    if !k.is_empty() && !v.is_empty() {
                        if k.eq_ignore_ascii_case("cookie") {
                            out.cookies.push(v.to_string());
                        } else {
                            out.headers.push((k.to_string(), v.to_string()));
                        }
                    }
                }
            }
            let raw_cookie = string_value(&data["Cookie"]);
            if !raw_cookie.is_empty() {
                out.cookies.push(raw_cookie.to_string());
            }
        };

        // 1. Primary CGI 233 GetA8Key ticket / silent redirect resolution
        if let Ok(data) = self
            .friend_api(
                "/Tools/GetA8Key",
                json!({
                    "Wxid": account,
                    "OpCode": 2,
                    "Scene": 4,
                    "CodeType": 19,
                    "CodeVersion": 1,
                    "ReqUrl": trimmed,
                    "NetType": "WIFI",
                }),
            )
            .await
        {
            extract_a8_meta(&data, &mut out);
            let full = string_value(&data["FullURL"]);
            if !full.is_empty()
                && reqwest::Url::parse(full)
                    .is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
                && !is_oauth_authorize(full)
            {
                out.resolved_url = full.to_string();
                out.used_wechat_auth = full != trimmed || !out.cookies.is_empty() || !out.headers.is_empty();
            }
        }

        // 2. Explicit CGI 1254 OauthAuthorize (`snsapi_base`) when still on connect/oauth2/authorize
        if is_oauth_authorize(&out.resolved_url)
            && oauth_appid.starts_with("wx")
            && oauth_appid.len() >= 10
            && let Ok(data) = self
                .friend_api(
                    "/OfficialAccounts/OauthAuthorize",
                    json!({
                        "Wxid": account,
                        "Url": trimmed,
                        "Appid": oauth_appid,
                    }),
                )
                .await
        {
            let redir = [
                "RedirectUrl",
                "redirect_url",
                "RedirectURL",
                "FullURL",
                "full_url",
            ]
            .into_iter()
            .map(|k| string_value(&data[k]))
            .find(|s| !s.is_empty())
            .unwrap_or("");
            if !redir.is_empty()
                && !is_oauth_authorize(redir)
                && let Ok(mut u) = reqwest::Url::parse(redir)
                && matches!(u.scheme(), "http" | "https")
            {
                // Preserve merchant's original `state` query param if server wrapper substituted `123`.
                if let Some(ref wanted_state) = orig_state {
                    let pairs: Vec<(String, String)> = u
                        .query_pairs()
                        .map(|(k, v)| {
                            if k == "state" && v == "123" && wanted_state != "123" {
                                (k.into_owned(), wanted_state.clone())
                            } else {
                                (k.into_owned(), v.into_owned())
                            }
                        })
                        .collect();
                    if !pairs.is_empty() {
                        u.query_pairs_mut().clear().extend_pairs(pairs);
                    }
                }
                out.resolved_url = u.to_string();
                out.used_wechat_auth = true;
            }
        }

        // 3. MP article / homepage A8Key fallback (`mp.weixin.qq.com`)
        if !out.used_wechat_auth
            && parsed
                .host_str()
                .is_some_and(|h| h.eq_ignore_ascii_case("mp.weixin.qq.com"))
            && let Ok(data) = self
                .friend_api(
                    "/OfficialAccounts/MpGetA8Key",
                    json!({
                        "Wxid": account,
                        "Url": trimmed,
                    }),
                )
                .await
        {
            extract_a8_meta(&data, &mut out);
            let full = string_value(&data["FullURL"]);
            if !full.is_empty()
                && reqwest::Url::parse(full)
                    .is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
            {
                out.resolved_url = full.to_string();
                out.used_wechat_auth = true;
            }
        }

        Ok(out)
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
    parse_moment_row(row, Some(target))
}

/// Parses a WeChat Moments `ObjectList` entry into normalized JSON including
/// both `photos` (type=2) and `videos` (type=6 / Sight).
pub fn parse_moment_row(row: &Value, expected_target: Option<&str>) -> Option<Value> {
    if row["DeleteFlag"].as_i64().unwrap_or(0) != 0 {
        return None;
    }
    let row_username = string_value(&row["Username"]);
    if let Some(target) = expected_target
        && row_username != target
    {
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
    let mut videos = Vec::new();
    let mut media_count = 0usize;
    let mut other_media = false;
    let mut content_title = String::new();
    let mut content_url = String::new();
    let mut finder_nickname = String::new();
    let mut finder_desc = String::new();
    let mut finder_media = Value::Null;
    let mut media = Value::Null;
    loop {
        let event = reader.read_event().ok()?;
        let text = match event {
            Event::Start(el) => {
                path.push(std::str::from_utf8(el.name().as_ref()).ok()?.to_string());
                if path == ["TimelineObject", "ContentObject", "mediaList", "media"] {
                    media = json!({});
                } else if path
                    == [
                        "TimelineObject",
                        "ContentObject",
                        "finderFeed",
                        "mediaList",
                        "media",
                    ]
                {
                    finder_media = json!({});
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
                    } else if media["type"] == "2" || media["type"] == "0" {
                        let valid_url = media["url"].as_str().and_then(moments_photo_url);
                        let valid_thumb = media["thumb"].as_str().and_then(moments_photo_url);
                        if valid_url.is_some() || valid_thumb.is_some() {
                            let mut entry = json!({ "type": media["type"].as_str().unwrap_or("2") });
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
                    } else if media["type"] == "6" {
                        let valid_url = media["url"].as_str().and_then(moments_video_url);
                        let valid_thumb = media["thumb"]
                            .as_str()
                            .and_then(|u| moments_video_url(u).or_else(|| moments_photo_url(u)));
                        if valid_url.is_some() || valid_thumb.is_some() {
                            let mut entry = json!({ "type": "6" });
                            if let Some(u) = valid_url {
                                entry["url"] = json!(u);
                            }
                            if let Some(t) = valid_thumb {
                                entry["thumb"] = json!(t);
                            }
                            if let Some(dur) = media["videoDuration"]
                                .as_str()
                                .and_then(|s| s.trim().parse::<f64>().ok())
                                .filter(|d| d.is_finite() && *d > 0.0 && *d < 36000.0)
                            {
                                entry["duration"] = json!(dur);
                            }
                            videos.push(entry);
                        } else {
                            other_media = true;
                        }
                        media = Value::Null;
                    } else if media.get("type").is_some() {
                        other_media = true;
                        media = Value::Null;
                    }
                } else if path
                    == [
                        "TimelineObject",
                        "ContentObject",
                        "finderFeed",
                        "mediaList",
                        "media",
                    ]
                {
                    if photos.len() < 9
                        && let Some(thumb) = finder_media["thumbUrl"]
                            .as_str()
                            .and_then(|u| moments_video_url(u).or_else(|| moments_photo_url(u)))
                    {
                        photos.push(json!({ "type": "finder", "url": thumb, "thumb": thumb }));
                    }
                    finder_media = Value::Null;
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
            && matches!(path[4].as_str(), "type" | "url" | "thumb" | "videoDuration")
        {
            let existing = media[&path[4]].as_str().unwrap_or("");
            if existing.len().saturating_add(text.len()) <= 1500 {
                let combined = format!("{existing}{text}");
                media[&path[4]] = json!(combined.trim());
            }
        }
        if path.len() == 6
            && path[..5]
                == [
                    "TimelineObject",
                    "ContentObject",
                    "finderFeed",
                    "mediaList",
                    "media",
                ]
            && path[5] == "thumbUrl"
        {
            let existing = finder_media["thumbUrl"].as_str().unwrap_or("");
            if existing.len().saturating_add(text.len()) <= 1500 {
                let combined = format!("{existing}{text}");
                finder_media["thumbUrl"] = json!(combined.trim());
            }
        }
        if path.len() == 4
            && path[..3] == ["TimelineObject", "ContentObject", "finderFeed"]
        {
            match path[3].as_str() {
                "nickname" if finder_nickname.len() < 120 => finder_nickname.push_str(&text),
                "desc" if finder_desc.len() < 512 => finder_desc.push_str(&text),
                _ => {}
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
    let id = fields
        .get("id")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .or_else(|| {
            row["Id"]
                .as_u64()
                .or_else(|| row["Id"].as_str().and_then(|s| s.parse::<u64>().ok()))
        })?;
    let ts = fields
        .get("createTime")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .or_else(|| row["CreateTime"].as_u64())?;
    let xml_username = fields.get("username").map(|s| s.trim()).unwrap_or("");
    let author = if !xml_username.is_empty() {
        xml_username
    } else {
        row_username
    };
    if id == 0 || author.is_empty() || !(1..=4102444800).contains(&ts) {
        return None;
    }
    if let Some(target) = expected_target
        && (author != target
            || row["Id"]
                .as_u64()
                .or_else(|| row["Id"].as_str()?.parse().ok())
                != Some(id))
    {
        return None;
    }
    let content_title = content_title.trim().to_string();
    let content_url = content_url.trim().to_string();
    let finder_nickname = finder_nickname.trim().to_string();
    let finder_desc = finder_desc.trim().to_string();
    let is_upgrade_placeholder = content_title.contains("当前微信版本不支持展示该内容")
        || content_url.contains("common_page__upgrade");
    let raw_desc = fields.get("contentDesc").map(String::as_str).unwrap_or("").trim();
    let combined_text = if !raw_desc.is_empty() {
        raw_desc.to_string()
    } else if !videos.is_empty() {
        String::new()
    } else if !finder_nickname.is_empty() || !finder_desc.is_empty() {
        match (finder_nickname.is_empty(), finder_desc.is_empty()) {
            (false, false) => format!("[视频号 · {finder_nickname}] {finder_desc}"),
            (false, true) => format!("[视频号 · {finder_nickname}]"),
            (true, false) => format!("[视频号] {finder_desc}"),
            (true, true) => String::new(),
        }
    } else if !is_upgrade_placeholder && !content_title.is_empty() && !content_url.is_empty() {
        format!("{content_title}\n{content_url}")
    } else if !is_upgrade_placeholder && !content_title.is_empty() {
        content_title.clone()
    } else if !is_upgrade_placeholder {
        content_url.clone()
    } else {
        String::new()
    };
    let nick: String = string_value(&row["Nickname"])
        .chars()
        .filter(|c| *c >= ' ' || matches!(c, '\n' | '\r' | '\t'))
        .take(100)
        .collect();
    let name = if nick.is_empty() {
        author.to_string()
    } else {
        nick
    };
    let like_list: Vec<Value> = row["LikeUserList"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["DeleteFlag"].as_i64().unwrap_or(0) == 0)
        .filter_map(|item| {
            let username = string_value(&item["Username"]);
            let nickname = string_value(&item["Nickname"]);
            let display = if !nickname.is_empty() {
                nickname
            } else {
                username
            };
            if display.is_empty() {
                return None;
            }
            Some(json!({
                "username": username,
                "name": display.chars().take(100).collect::<String>(),
                "time": item["CreateTime"].as_u64().unwrap_or(0),
            }))
        })
        .take(50)
        .collect();
    let raw_comments: Vec<&Value> = row["CommentUserList"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["DeleteFlag"].as_i64().unwrap_or(0) == 0)
        .collect();
    let comment_author_by_id: std::collections::HashMap<u64, String> = raw_comments
        .iter()
        .filter_map(|item| {
            let cid = item["CommentId"].as_u64().filter(|n| *n > 0)?;
            let nickname = string_value(&item["Nickname"]);
            let username = string_value(&item["Username"]);
            let display = if !nickname.is_empty() {
                nickname
            } else {
                username
            };
            (!display.is_empty()).then(|| (cid, display.chars().take(100).collect()))
        })
        .collect();
    let comment_list: Vec<Value> = raw_comments
        .into_iter()
        .filter_map(|item| {
            let content = string_value(&item["Content"]);
            if content.is_empty() {
                return None;
            }
            let username = string_value(&item["Username"]);
            let nickname = string_value(&item["Nickname"]);
            let display = if !nickname.is_empty() {
                nickname
            } else {
                username
            };
            let reply_user = string_value(&item["ReferUsername"]);
            let reply_nick = string_value(&item["ReferNickname"]);
            let reply_id = item["ReplyCommentId"].as_u64().unwrap_or(0);
            let reply_name = if !reply_nick.is_empty() {
                reply_nick.to_string()
            } else if !reply_user.is_empty() {
                reply_user.to_string()
            } else if reply_id > 0 {
                comment_author_by_id
                    .get(&reply_id)
                    .cloned()
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let mut entry = json!({
                "id": item["CommentId"].as_u64().unwrap_or(0),
                "username": username,
                "name": display.chars().take(100).collect::<String>(),
                "content": content.chars().take(2000).collect::<String>(),
                "time": item["CreateTime"].as_u64().unwrap_or(0),
            });
            if !reply_name.is_empty() {
                entry["replyToName"] = json!(reply_name.chars().take(100).collect::<String>());
            }
            Some(entry)
        })
        .take(50)
        .collect();
    let likes_count = row["LikeCount"]
        .as_u64()
        .unwrap_or(0)
        .max(like_list.len() as u64);
    let comments_count = row["CommentCount"]
        .as_u64()
        .unwrap_or(0)
        .max(comment_list.len() as u64);
    let mut obj = json!({
        "id": id,
        "username": author,
        "name": name,
        "time": ts,
        "text": combined_text.chars().take(2600).collect::<String>(),
        "likes": likes_count,
        "comments": comments_count,
        "likeList": like_list,
        "commentList": comment_list,
        "photos": photos,
        "videos": videos
    });
    if other_media {
        obj["otherMedia"] = json!(true);
    }
    if !content_title.is_empty() && videos.is_empty() {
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
    #[test]
    fn parses_wechat_moments_sight_video_xml() {
        let row = json!({
            "Username": "wxid_demo",
            "Nickname": "Demo",
            "Id": 15079961958072062456u64,
            "LikeCount": 3,
            "CommentCount": 1,
            "ObjectDesc": {
                "buffer": "<TimelineObject><id>15079961958072062456</id><username>wxid_demo</username><createTime>1797671551</createTime><contentDesc>今晚还会下吗？</contentDesc><ContentObject><contentStyle>15</contentStyle><title>微信小视频</title><mediaList><media><type>6</type><url type=\"1\">http://shzjwxsns.video.qq.com/102/20202/snsvideodownload?filekey=abc&amp;hy=SH</url><thumb type=\"1\">http://vweixinthumb.tc.qq.com/150/20250/snsvideodownload?filekey=def&amp;hy=SH</thumb><videoDuration>13.334000</videoDuration></media></mediaList></ContentObject></TimelineObject>"
            }
        });
        let post = parse_moment_row(&row, Some("wxid_demo")).expect("video post should parse");
        assert_eq!(post["text"], "今晚还会下吗？");
        let videos = post["videos"].as_array().expect("videos array");
        assert_eq!(videos.len(), 1);
        assert_eq!(
            videos[0]["url"],
            "http://shzjwxsns.video.qq.com/102/20202/snsvideodownload?filekey=abc&hy=SH"
        );
        assert_eq!(
            videos[0]["thumb"],
            "http://vweixinthumb.tc.qq.com/150/20250/snsvideodownload?filekey=def&hy=SH"
        );
        assert!((videos[0]["duration"].as_f64().unwrap() - 13.334).abs() < 0.01);
        assert!(moments_video_url("http://127.0.0.1/snsvideodownload").is_none());
    }
    #[test]
    fn parses_finder_feed_article_cover_and_reply_comments() {
        let row = json!({
            "Username": "wxid_demo",
            "Nickname": "Demo",
            "Id": 15081235144791233061u64,
            "LikeCount": 1,
            "LikeUserList": [{"Username": "wxid_l1", "Nickname": "Alice", "CreateTime": 100, "DeleteFlag": 0}],
            "CommentCount": 2,
            "CommentUserList": [
                {"Username": "wxid_c1", "Nickname": "Bob", "Content": "Nice!", "CreateTime": 101, "CommentId": 10, "ReplyCommentId": 0, "DeleteFlag": 0},
                {"Username": "wxid_c2", "Nickname": "Carol", "Content": "Agree", "CreateTime": 102, "CommentId": 11, "ReplyCommentId": 10, "DeleteFlag": 0}
            ],
            "ObjectDesc": {
                "buffer": "<TimelineObject><id>15081235144791233061</id><username>wxid_demo</username><createTime>1797823327</createTime><contentDesc></contentDesc><ContentObject><contentStyle>3</contentStyle><title>当前微信版本不支持展示该内容，请升级至最新版本</title><contentUrl>https://support.weixin.qq.com/cgi-bin/mmsupport-bin/readtemplate?t=page/common_page__upgrade</contentUrl><mediaList></mediaList><finderFeed><mediaList><media><thumbUrl>https://wxapp.tc.qq.com/251/20350/stodownload?encfilekey=abc&amp;hy=SZ</thumbUrl></media></mediaList><nickname>Tester</nickname><desc>Hello Finder</desc></finderFeed></ContentObject></TimelineObject>"
            }
        });
        let post = parse_moment_row(&row, None).expect("finder post should parse");
        assert_eq!(post["text"], "[视频号 · Tester] Hello Finder");
        assert_eq!(post["photos"].as_array().unwrap().len(), 1);
        assert_eq!(post["likeList"][0]["name"], "Alice");
        assert_eq!(post["commentList"][1]["replyToName"], "Bob");
    }
}

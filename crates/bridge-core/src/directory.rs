use pinyin::ToPinyin;
use serde_json::{Value, json};

/// Computes the WeChat A–Z directory index letter for a display name,
/// converting Chinese leading characters to their Pinyin initial (`'A'..='Z'`)
/// and falling back to `'#'` for symbols, emojis, or digits.
pub fn contact_index_letter(name: &str) -> char {
    let Some(first) = name.trim().chars().next() else {
        return '#';
    };
    if first.is_ascii_alphabetic() {
        return first.to_ascii_uppercase();
    }
    if let Some(py) = first.to_pinyin()
        && let Some(ch) = py.plain().chars().next()
        && ch.is_ascii_alphabetic()
    {
        return ch.to_ascii_uppercase();
    }
    '#'
}

/// Matches a contact/room/member name against a search query by:
/// 1. Case-insensitive Unicode substring (`"张三"` matches `"张三丰"`),
/// 2. Full Pinyin substring (`"zhangsan"` matches `"张三丰"`),
/// 3. Pinyin initial acronym (`"zsf"` matches `"张三丰"`, `"yfa"` matches `"研发A组"`).
pub fn matches_directory_query(haystack: &str, query: &str) -> bool {
    let q = query.trim();
    if q.is_empty() {
        return true;
    }
    let q_lower = q.to_lowercase();
    if haystack.to_lowercase().contains(&q_lower) {
        return true;
    }
    if !q_lower.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    let mut full = String::with_capacity(haystack.len() * 2);
    let mut initials = String::with_capacity(haystack.chars().count());
    for ch in haystack.chars() {
        if ch.is_ascii_alphanumeric() {
            let lc = ch.to_ascii_lowercase();
            full.push(lc);
            initials.push(lc);
        } else if let Some(py) = ch.to_pinyin() {
            let plain = py.plain();
            full.push_str(plain);
            if let Some(first) = plain.chars().next() {
                initials.push(first.to_ascii_lowercase());
            }
        }
    }
    full.contains(&q_lower) || initials.contains(&q_lower)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedOfficialExt {
    /// Explicit `ServiceType` (`0` = subscription, `1` = service account); `None` when absent.
    pub service_type: Option<i32>,
    /// `Some(json)` when a valid menu is present, `Some("")` when explicitly empty (`[]`),
    /// `None` when `MMBizMenu` is absent or malformed (preserve existing cache).
    pub menu_json: Option<String>,
}

fn is_safe_public_menu_url(raw: &str) -> Result<bool, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 2048
        || trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(());
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return Ok(false);
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(());
    }
    // WeChat OAuth silent/explicit authorization links require in-client credentials.
    if lower.contains("open.weixin.qq.com/connect/oauth2/authorize") {
        return Ok(false);
    }
    Ok(true)
}

fn normalize_menu_buttons(list: &[Value], depth: usize) -> Option<Vec<Value>> {
    if depth > 1 || list.len() > 20 {
        return None;
    }
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let name = item.get("name").and_then(Value::as_str)?.trim();
        if name.is_empty() || name.len() > 256 {
            return None;
        }
        let btn_type = item
            .get("type")
            .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
            .unwrap_or(-1);
        let sub_list = item
            .get("sub_button_list")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty());

        if let Some(subs) = sub_list {
            if depth >= 1 {
                return None;
            }
            let children = normalize_menu_buttons(subs, depth + 1)?;
            if !children.is_empty() {
                out.push(json!({
                    "name": name,
                    "kind": "group",
                    "children": children,
                }));
            }
            continue;
        }

        match btn_type {
            2 => {
                let raw_url = item.get("value").and_then(Value::as_str).unwrap_or("").trim();
                match is_safe_public_menu_url(raw_url) {
                    Ok(true) => out.push(json!({
                        "name": name,
                        "kind": "url",
                        "url": raw_url,
                    })),
                    Ok(false) => out.push(json!({
                        "name": name,
                        "kind": "unsupported",
                        "reason": "wechat",
                    })),
                    Err(()) => out.push(json!({
                        "name": name,
                        "kind": "unsupported",
                        "reason": "unknown",
                    })),
                }
            }
            1 => out.push(json!({
                "name": name,
                "kind": "unsupported",
                "reason": "event",
            })),
            5 => out.push(json!({
                "name": name,
                "kind": "unsupported",
                "reason": "miniapp",
            })),
            0 => {}
            _ => out.push(json!({
                "name": name,
                "kind": "unsupported",
                "reason": "unknown",
            })),
        }
    }
    Some(out)
}

/// Parses `CustomizedInfo.ExternalInfo` JSON returned by `/Friend/GetContractDetail`
/// into normalized `ServiceType` and safe `official-menu:<wxid>` JSON.
pub fn parse_official_external_info(raw: &str) -> ParsedOfficialExt {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 * 1024 {
        return ParsedOfficialExt::default();
    }
    let Ok(doc) = serde_json::from_str::<Value>(trimmed) else {
        return ParsedOfficialExt::default();
    };
    let service_type = doc
        .get("ServiceType")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
        .filter(|&n| n == 0 || n == 1)
        .map(|n| n as i32);

    let menu_json = if let Some(btn_arr) = doc
        .pointer("/MMBizMenu/button_list")
        .and_then(Value::as_array)
    {
        if btn_arr.is_empty() {
            Some(String::new())
        } else if let Some(buttons) = normalize_menu_buttons(btn_arr, 0) {
            if buttons.is_empty() {
                Some(String::new())
            } else {
                serde_json::to_string(&json!({ "buttons": buttons })).ok()
            }
        } else {
            None
        }
    } else {
        None
    };

    ParsedOfficialExt {
        service_type,
        menu_json,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_pinyin_index_letters_and_fuzzy_matches() {
        assert_eq!(contact_index_letter("张三"), 'Z');
        assert_eq!(contact_index_letter("妈妈"), 'M');
        assert_eq!(contact_index_letter("阿宝"), 'A');
        assert_eq!(contact_index_letter("alice"), 'A');
        assert_eq!(contact_index_letter("123群"), '#');
        assert_eq!(contact_index_letter(""), '#');

        assert!(matches_directory_query("张三丰", "zs"));
        assert!(matches_directory_query("张三丰", "ZSF"));
        assert!(matches_directory_query("张三丰", "zhangsan"));
        assert!(matches_directory_query("产品研发A组", "cpyfa"));
        assert!(matches_directory_query("产品研发A组", "研发"));
        assert!(!matches_directory_query("张三丰", "lisi"));
    }

    #[test]
    fn normalizes_official_external_info_service_type_and_safe_menus() {
        let ext = r#"{
            "ServiceType": 1,
            "MMBizMenu": {
                "button_list": [
                    {
                        "type": 0,
                        "name": "服务",
                        "sub_button_list": [
                            {"type": 2, "name": "官网", "value": "https://apifox.com/docs"},
                            {"type": 2, "name": "授权登录", "value": "https://open.weixin.qq.com/connect/oauth2/authorize?appid=wx123"},
                            {"type": 5, "name": "小程序", "value": "gh_app"}
                        ]
                    },
                    {"type": 1, "name": "人工客服", "key": "CLICK_CS"}
                ]
            }
        }"#;
        let parsed = parse_official_external_info(ext);
        assert_eq!(parsed.service_type, Some(1));
        let menu: Value = serde_json::from_str(parsed.menu_json.as_deref().unwrap()).unwrap();
        assert_eq!(menu["buttons"][0]["kind"], "group");
        assert_eq!(menu["buttons"][0]["children"][0]["kind"], "url");
        assert_eq!(
            menu["buttons"][0]["children"][0]["url"],
            "https://apifox.com/docs"
        );
        assert_eq!(menu["buttons"][0]["children"][1]["kind"], "unsupported");
        assert_eq!(menu["buttons"][0]["children"][1]["reason"], "wechat");
        assert_eq!(menu["buttons"][0]["children"][2]["reason"], "miniapp");
        assert_eq!(menu["buttons"][1]["reason"], "event");
    }
}

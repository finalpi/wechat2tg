use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProxyInfo {
    #[serde(rename = "ProxyIp")]
    pub proxy_ip: String,
    #[serde(rename = "ProxyUser")]
    pub proxy_user: String,
    #[serde(rename = "ProxyPassword")]
    pub proxy_password: String,
}

impl ProxyInfo {
    pub fn is_configured(&self) -> bool {
        !self.proxy_ip.trim().is_empty()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ApiResponse<T = Value> {
    #[serde(rename = "Code", default)]
    pub code: i64,
    #[serde(rename = "Success", default)]
    pub success: bool,
    #[serde(rename = "Message", default)]
    pub message: String,
    #[serde(rename = "Data")]
    pub data: Option<T>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SkBuiltinString {
    #[serde(default, alias = "String")]
    pub string: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SkBuiltinBuffer {
    #[serde(default, rename = "iLen", alias = "ILen")]
    pub i_len: u32,
    #[serde(default, alias = "Buffer")]
    pub buffer: Option<String>,
}

/// Deserializes either a JSON integer (`u64`) or string into a lossless `String` ID.
fn de_string_or_u64<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StringOrNum {
        Str(String),
        U64(u64),
        I64(i64),
    }
    match Option::<StringOrNum>::deserialize(deserializer)? {
        Some(StringOrNum::Str(s)) => Ok(s),
        Some(StringOrNum::U64(n)) => Ok(n.to_string()),
        Some(StringOrNum::I64(n)) => Ok(n.to_string()),
        None => Ok("0".to_string()),
    }
}

/// Deserializes an integer field that may arrive as a JSON number, numeric string, or null.
fn de_i64_tolerant<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(de_opt_i64_tolerant(deserializer)?.unwrap_or(0))
}

/// Deserializes an optional integer field without failing on non-numeric strings (e.g.
/// `SendVoice`/`SendApp`/`SendVideo` returning `"ClientMsgId": "wxid_..._123"`).
fn de_opt_i64_tolerant<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    match Option::<Value>::deserialize(deserializer)? {
        Some(Value::Number(n)) => Ok(n.as_i64().or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))),
        Some(Value::String(s)) => Ok(s.trim().parse::<i64>().ok()),
        _ => Ok(None),
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RawAddMsg {
    #[serde(rename = "MsgId", default)]
    pub msg_id: i64,
    #[serde(rename = "NewMsgId", default, deserialize_with = "de_string_or_u64")]
    pub new_msg_id: String,
    #[serde(rename = "FromUserName", default)]
    pub from_user_name: SkBuiltinString,
    #[serde(rename = "ToUserName", default)]
    pub to_user_name: SkBuiltinString,
    #[serde(rename = "MsgType", default)]
    pub msg_type: i32,
    #[serde(rename = "Content", default)]
    pub content: SkBuiltinString,
    #[serde(rename = "Status", default)]
    pub status: i32,
    #[serde(rename = "ImgStatus", default)]
    pub img_status: i32,
    #[serde(rename = "ImgBuf", default)]
    pub img_buf: Option<SkBuiltinBuffer>,
    #[serde(rename = "CreateTime", default)]
    pub create_time: i64,
    #[serde(rename = "MsgSource", default)]
    pub msg_source: Option<String>,
    #[serde(rename = "PushContent", default)]
    pub push_content: Option<String>,
    #[serde(rename = "MsgSeq", default)]
    pub msg_seq: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SyncData {
    #[serde(rename = "AddMsgs", default)]
    pub add_msgs: Option<Vec<RawAddMsg>>,
    #[serde(rename = "ContinueFlag", default)]
    pub continue_flag: i32,
}

fn de_opt_u64_or_string<'de, D>(de: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = Option::<Value>::deserialize(de)?;
    Ok(match val {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    })
}

#[derive(Debug, Clone, Deserialize)]
pub struct QrLoginInfo {
    #[serde(rename = "Uuid", alias = "uuid", default)]
    pub uuid: String,
    #[serde(rename = "QrUrl", alias = "qrUrl", default)]
    pub qr_url: String,
    #[serde(rename = "QrBase64", alias = "qrBase64", default)]
    pub qr_base64: String,
    #[serde(
        rename = "ExpiredTime",
        alias = "expiredTime",
        default,
        deserialize_with = "de_opt_u64_or_string"
    )]
    pub expired_time: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ChatRoomMeta {
    pub is_admin: bool,
    pub name: String,
    pub owner_wxid: String,
    pub avatar_url: String,
    pub member_count: usize,
    pub announcement: String,
    pub announcement_editor: String,
    pub announcement_publish_time: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SendReceipt {
    #[serde(
        rename = "MsgId",
        alias = "Msgid",
        alias = "msgid",
        alias = "msgId",
        default,
        deserialize_with = "de_i64_tolerant"
    )]
    pub msg_id: i64,
    #[serde(
        rename = "NewMsgId",
        alias = "Newmsgid",
        alias = "newmsgid",
        alias = "newMsgId",
        default,
        deserialize_with = "de_string_or_u64"
    )]
    pub new_msg_id: String,
    #[serde(
        rename = "ClientMsgId",
        alias = "ClientMsgid",
        alias = "clientmsgid",
        alias = "clientMsgId",
        default,
        deserialize_with = "de_opt_i64_tolerant"
    )]
    pub client_msg_id: Option<i64>,
    #[serde(
        rename = "CreateTime",
        alias = "Createtime",
        alias = "createtime",
        alias = "createTime",
        default,
        deserialize_with = "de_i64_tolerant"
    )]
    pub create_time: i64,
}

impl SendReceipt {
    /// Returns the numeric WeChat `ClientMsgId` needed by `/Msg/Revoke`, falling back
    /// to `MsgId` and converting signed negative int32 values to unsigned u32 (`>>> 0`)
    /// to match `wx2tg-puppet` / `v6:wechat-receipt.ts`.
    pub fn effective_client_msg_id(&self) -> Option<i64> {
        let norm = |v: i64| -> Option<i64> {
            if v < 0 {
                Some(i64::from(v as i32 as u32))
            } else if v > 0 {
                Some(v)
            } else {
                None
            }
        };
        self.client_msg_id.and_then(norm).or_else(|| norm(self.msg_id))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResolvedWechatH5 {
    pub original_url: String,
    pub resolved_url: String,
    pub headers: Vec<(String, String)>,
    pub cookies: Vec<String>,
    pub used_wechat_auth: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_real_wx2tg_server_send_txt_receipt() {
        let raw = r#"{
            "Ret": 0,
            "ToUsetName": { "string": "48375430841@chatroom" },
            "MsgId": 0,
            "ClientMsgid": 1674210101,
            "Createtime": 1796970539,
            "servertime": 1796970539,
            "Type": 1,
            "NewMsgId": 3535346954918036152
        }"#;
        let receipt: SendReceipt = serde_json::from_str(raw).unwrap();
        assert_eq!(receipt.new_msg_id, "3535346954918036152");
        assert_eq!(receipt.client_msg_id, Some(1674210101));
        assert_eq!(receipt.create_time, 1796970539);
    }

    #[test]
    fn deserializes_upload_img_voice_app_and_emoji_receipts() {
        let img = r#"{
            "Msgid": 12345,
            "ClientImgId": { "string": "wxid_demo_1797055508" },
            "CreateTime": 1797055508,
            "Newmsgid": 8735807618269907471
        }"#;
        let img_receipt: SendReceipt = serde_json::from_str(img).unwrap();
        assert_eq!(img_receipt.msg_id, 12345);
        assert_eq!(img_receipt.new_msg_id, "8735807618269907471");
        assert_eq!(img_receipt.create_time, 1797055508);

        let voice = r#"{
            "MsgId": 67890,
            "ClientMsgId": "1759149513",
            "CreateTime": 1797055577,
            "NewMsgId": 4029679106843140999
        }"#;
        let voice_receipt: SendReceipt = serde_json::from_str(voice).unwrap();
        assert_eq!(voice_receipt.msg_id, 67890);
        assert_eq!(voice_receipt.client_msg_id, Some(1759149513));
        assert_eq!(voice_receipt.new_msg_id, "4029679106843140999");

        let app = r#"{
            "msgId": 54321,
            "clientMsgId": "wxid_demo_nonnumeric",
            "createTime": 1797055580,
            "newMsgId": 555666777888999
        }"#;
        let app_receipt: SendReceipt = serde_json::from_str(app).unwrap();
        assert_eq!(app_receipt.msg_id, 54321);
        assert_eq!(app_receipt.client_msg_id, None);
        assert_eq!(app_receipt.new_msg_id, "555666777888999");
        assert_eq!(app_receipt.create_time, 1797055580);

        let emoji_item = r#"{
            "ret": 0,
            "md5": "0123456789abcdef0123456789abcdef",
            "msgId": 99999,
            "newMsgId": 777888999000111
        }"#;
        let emoji_receipt: SendReceipt = serde_json::from_str(emoji_item).unwrap();
        assert_eq!(emoji_receipt.msg_id, 99999);
        assert_eq!(emoji_receipt.new_msg_id, "777888999000111");
    }
}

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

#[derive(Debug, Clone, Deserialize)]
pub struct QrLoginInfo {
    #[serde(rename = "Uuid", alias = "uuid", default)]
    pub uuid: String,
    #[serde(rename = "QrUrl", alias = "qrUrl", default)]
    pub qr_url: String,
    #[serde(rename = "QrBase64", alias = "qrBase64", default)]
    pub qr_base64: String,
    #[serde(rename = "ExpiredTime", alias = "expiredTime", default)]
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
    #[serde(rename = "MsgId", alias = "msgid", alias = "msgId", default)]
    pub msg_id: i64,
    #[serde(rename = "NewMsgId", alias = "newmsgid", alias = "newMsgId", default, deserialize_with = "de_string_or_u64")]
    pub new_msg_id: String,
    #[serde(rename = "ClientMsgId", alias = "ClientMsgid", alias = "clientmsgid", alias = "clientMsgId", default)]
    pub client_msg_id: Option<i64>,
    #[serde(rename = "CreateTime", alias = "Createtime", alias = "createtime", alias = "createTime", default)]
    pub create_time: i64,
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
}

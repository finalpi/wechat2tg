use crate::types::{ApiResponse, ProxyInfo, QrLoginInfo, SendReceipt, SyncData};
use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use bridge_core::{Contact, ContactKind, Room, RoomMember};
use chrono::Utc;
use reqwest::Client;
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Clone)]
pub struct WechatPadClient {
    base_url: String,
    http: Client,
    proxy: Option<ProxyInfo>,
}

impl WechatPadClient {
    pub fn new(base_url: impl Into<String>, proxy: Option<ProxyInfo>) -> Result<Self> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(90))
            .pool_idle_timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            http,
            proxy: proxy.filter(ProxyInfo::is_configured),
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    pub async fn get_qr(
        &self,
        device_type: &str,
        device_id: &str,
        device_name: &str,
    ) -> Result<QrLoginInfo> {
        let endpoint = match device_type.to_ascii_lowercase().as_str() {
            "mac" => "/Login/LoginGetQRMac",
            "win" => "/Login/LoginGetQRWin",
            "car" => "/Login/LoginGetQRCar",
            "pad" => "/Login/LoginGetQRPad",
            "ipadx" => "/Login/LoginGetQRx",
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
        if target_wxids.is_empty() {
            return Ok((Vec::new(), Vec::new()));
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
                .map(|v| v as i32);

            if user_name.ends_with("@chatroom") {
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
        Ok((contacts, rooms))
    }

    pub async fn get_chatroom_members(
        &self,
        wxid: &str,
        chatroom_id: &str,
    ) -> Result<Vec<RoomMember>> {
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

        Ok(arr
            .into_iter()
            .filter_map(|m| {
                let member_wxid = m.get("UserName")?.as_str()?.trim().to_string();
                if member_wxid.is_empty() {
                    return None;
                }
                Some(RoomMember {
                    chatroom_id: chatroom_id.to_string(),
                    wxid: member_wxid,
                    nickname: m
                        .get("NickName")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    display_name: m
                        .get("DisplayName")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                })
            })
            .collect())
    }

    pub async fn send_text(
        &self,
        wxid: &str,
        to_wxid: &str,
        content: &str,
        at_wxids: &str,
    ) -> Result<SendReceipt> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Msg/SendTxt"))
            .json(&json!({
                "Wxid": wxid,
                "ToWxid": to_wxid,
                "Content": content,
                "Type": 1,
                "At": at_wxids
            }))
            .send()
            .await?
            .json()
            .await?;
        if resp.code != 0 {
            bail!("SendTxt failed ({}): {}", resp.code, resp.message);
        }
        if let Some(first) = resp
            .data
            .as_ref()
            .and_then(|d| d.get("List"))
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            && let Ok(receipt) = serde_json::from_value::<SendReceipt>(first.clone())
        {
            return Ok(receipt);
        }
        Ok(SendReceipt::default())
    }

    pub async fn send_image(
        &self,
        wxid: &str,
        to_wxid: &str,
        image_bytes: &[u8],
    ) -> Result<SendReceipt> {
        let resp: ApiResponse<SendReceipt> = self
            .http
            .post(self.url("/Msg/UploadImg"))
            .timeout(Duration::from_secs(180))
            .json(&json!({
                "Wxid": wxid,
                "ToWxid": to_wxid,
                "Base64": B64.encode(image_bytes)
            }))
            .send()
            .await?
            .json()
            .await?;
        if resp.code != 0 {
            bail!("UploadImg failed ({}): {}", resp.code, resp.message);
        }
        Ok(resp.data.unwrap_or_default())
    }

    pub async fn send_voice(
        &self,
        wxid: &str,
        to_wxid: &str,
        silk_bytes: &[u8],
        duration_ms: u32,
        voice_type: i32,
    ) -> Result<SendReceipt> {
        let resp: ApiResponse<SendReceipt> = self
            .http
            .post(self.url("/Msg/SendVoice"))
            .json(&json!({
                "Wxid": wxid,
                "ToWxid": to_wxid,
                "Base64": B64.encode(silk_bytes),
                "VoiceTime": duration_ms,
                "Type": voice_type
            }))
            .send()
            .await?
            .json()
            .await?;
        if resp.code != 0 {
            bail!("SendVoice failed ({}): {}", resp.code, resp.message);
        }
        Ok(resp.data.unwrap_or_default())
    }

    pub async fn send_file(
        &self,
        wxid: &str,
        to_wxid: &str,
        file_name: &str,
        bytes: Vec<u8>,
    ) -> Result<SendReceipt> {
        let part = Part::bytes(bytes)
            .file_name(file_name.to_string())
            .mime_str("application/octet-stream")?;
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
        if upload_resp.code != 0 {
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
        let ext = file_name.rsplit('.').next().unwrap_or("");

        let escaped_title = bridge_core::escape_html(file_name);
        let xml = format!(
            "<appmsg appid='wxeb7ec651dd0aefa9' sdkver=''><title>{escaped_title}</title><des></des><action></action><type>6</type><content></content><url></url><lowurl></lowurl><appattach><totallen>{total_len}</totallen><attachid>{media_id}</attachid><fileext>{ext}</fileext></appattach><extinfo></extinfo></appmsg>"
        );
        let send_resp: ApiResponse<SendReceipt> = self
            .http
            .post(self.url("/Msg/SendApp"))
            .json(&json!({
                "Wxid": wxid,
                "ToWxid": to_wxid,
                "Type": 6,
                "Xml": xml
            }))
            .send()
            .await?
            .json()
            .await?;
        if send_resp.code != 0 {
            bail!("SendApp file failed ({}): {}", send_resp.code, send_resp.message);
        }
        Ok(send_resp.data.unwrap_or_default())
    }

    pub async fn download_image(
        &self,
        wxid: &str,
        to_wxid: &str,
        msg_id: i64,
        total_len: u64,
    ) -> Result<Vec<u8>> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Tools/DownloadImg"))
            .json(&json!({
                "Wxid": wxid,
                "ToWxid": to_wxid,
                "MsgId": msg_id,
                "DataLen": total_len,
                "CompressType": 0,
                "Section": { "StartPos": 0, "DataLen": total_len }
            }))
            .send()
            .await?
            .json()
            .await?;
        extract_base64_payload(&resp, &["Data/buffer", "Buffer", "Image"])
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
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Tools/CdnDownloadRecordItem"))
            .timeout(Duration::from_secs(6))
            .json(&json!({
                "Wxid": wxid,
                "DataType": 2,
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
        extract_base64_payload(&resp, &["Image/Image", "Image"])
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
        let new_msg_id_num = new_msg_id.parse::<u64>().unwrap_or(0);
        let resp: ApiResponse<Value> = self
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
            .await?
            .json()
            .await?;
        if resp.code != 0 || !resp.success {
            bail!("Revoke failed ({}): {}", resp.code, resp.message);
        }
        Ok(())
    }

    /// Downloads arbitrary HTTP(S) image bytes (e.g. WeChat contact/group avatar URL).
    pub async fn download_url_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let resp = self
            .http
            .get(url)
            .timeout(Duration::from_secs(15))
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("download_url_bytes HTTP {}", resp.status());
        }
        Ok(resp.bytes().await?.to_vec())
    }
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
}

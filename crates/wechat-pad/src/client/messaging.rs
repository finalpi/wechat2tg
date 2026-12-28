use super::*;

impl WechatPadClient {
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

    pub async fn send_text(
        &self,
        wxid: &str,
        to_wxid: &str,
        content: &str,
        at_wxids: &str,
    ) -> Result<SendReceipt> {
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendTxt"))
                    .timeout(self.send_timeout)
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Content": content,
                        "Type": 1,
                        "At": at_wxids
                    })),
            )
            .await?;
        verify_send_receipt("SendTxt", resp, to_wxid)
    }

    pub async fn send_image(
        &self,
        wxid: &str,
        to_wxid: &str,
        image_bytes: &[u8],
    ) -> Result<SendReceipt> {
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/UploadImg"))
                    .timeout(Duration::from_secs(180))
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Base64": B64.encode(image_bytes)
                    })),
            )
            .await?;
        verify_send_receipt("UploadImg", resp, to_wxid)
    }

    pub async fn send_voice(
        &self,
        wxid: &str,
        to_wxid: &str,
        silk_bytes: &[u8],
        duration_ms: u32,
        voice_type: i32,
    ) -> Result<SendReceipt> {
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendVoice"))
                    .timeout(self.send_timeout)
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Base64": B64.encode(silk_bytes),
                        "VoiceTime": duration_ms,
                        "Type": voice_type
                    })),
            )
            .await?;
        verify_send_receipt("SendVoice", resp, to_wxid)
    }

    pub async fn send_file(
        &self,
        wxid: &str,
        to_wxid: &str,
        file_name: &str,
        bytes: Vec<u8>,
    ) -> Result<SendReceipt> {
        const LARGE_FILE_THRESHOLD: usize = 25 * 1024 * 1024 - 16;
        let size = bytes.len() as u64;
        let is_large = bytes.len() >= LARGE_FILE_THRESHOLD;
        let part = Part::bytes(bytes)
            .file_name(file_name.to_string())
            .mime_str("application/octet-stream")?;
        if is_large {
            return self
                .send_large_file_part(wxid, to_wxid, file_name, part, size)
                .await;
        }
        self.send_file_part(wxid, to_wxid, file_name, part).await
    }

    pub async fn send_file_path(
        &self,
        wxid: &str,
        to_wxid: &str,
        file_name: &str,
        path: &std::path::Path,
    ) -> Result<SendReceipt> {
        self.send_file_path_with_progress(wxid, to_wxid, file_name, path, None)
            .await
    }

    pub async fn send_file_path_with_progress(
        &self,
        wxid: &str,
        to_wxid: &str,
        file_name: &str,
        path: &std::path::Path,
        progress: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
    ) -> Result<SendReceipt> {
        const LARGE_FILE_THRESHOLD: u64 = 25 * 1024 * 1024 - 16;
        let file = tokio::fs::File::open(path).await?;
        let size = file.metadata().await?.len();

        struct ProbeGuard(Option<tokio::task::JoinHandle<()>>);
        impl Drop for ProbeGuard {
            fn drop(&mut self) {
                if let Some(h) = self.0.take() {
                    h.abort();
                }
            }
        }

        let progress_end = progress.clone();
        let _probe_guard = if let Some(counter) = progress {
            let mut probe = file.try_clone().await?.into_std().await;
            Some(ProbeGuard(Some(tokio::spawn(async move {
                use std::io::Seek;
                let mut ticker = tokio::time::interval(Duration::from_millis(250));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    ticker.tick().await;
                    if let Ok(pos) = probe.stream_position() {
                        counter.store(pos.min(size), std::sync::atomic::Ordering::Relaxed);
                        if pos >= size {
                            break;
                        }
                    }
                }
            }))))
        } else {
            None
        };

        let part = Part::stream_with_length(reqwest::Body::from(file), size)
            .file_name(file_name.to_string())
            .mime_str("application/octet-stream")?;
        let res = if size >= LARGE_FILE_THRESHOLD {
            self.send_large_file_part(wxid, to_wxid, file_name, part, size)
                .await
        } else {
            self.send_file_part(wxid, to_wxid, file_name, part).await
        };
        if res.is_ok()
            && let Some(counter) = progress_end
        {
            counter.store(size, std::sync::atomic::Ordering::Relaxed);
        }
        res
    }

    /// Streams files >= 25 MiB - 16 via `/Msg/SendLargeFileBinary` (matching `v6:WechatLargeFile.ts`).
    pub(super) async fn send_large_file_part(
        &self,
        wxid: &str,
        to_wxid: &str,
        file_name: &str,
        part: Part,
        size_bytes: u64,
    ) -> Result<SendReceipt> {
        let form = Form::new()
            .text("wxid", wxid.to_string())
            .text("toWxid", to_wxid.to_string())
            .text("fileName", file_name.to_string())
            .part("file", part);
        // Scale timeout dynamically: 2.5s/MiB + 60s, clamped to [max(send_timeout, 180s), 3600s].
        let mib = size_bytes / (1024 * 1024);
        let min_secs = self.send_timeout.as_secs().clamp(180, 3600);
        let timeout_secs = (mib.saturating_mul(5) / 2 + 60).clamp(min_secs, 3600);
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendLargeFileBinary"))
                    .timeout(Duration::from_secs(timeout_secs))
                    .multipart(form),
            )
            .await?;
        verify_send_receipt("SendLargeFileBinary", resp, to_wxid)
    }
}

/// Uploaded WeChat CDN file credentials returned by `/Tools/UploadFileBinary`
/// without sending a standalone message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadedCdnFile {
    pub media_id: String,
    pub cdn_url: String,
    pub cdn_key: String,
    pub total_len: u64,
}

/// Parses `@cdn_<cdn_url>_<cdn_key>_<ver>` returned by WeChat `/Tools/UploadFileBinary`.
pub fn parse_cdn_media_id(media_id: &str) -> Option<(String, String)> {
    let rest = media_id.trim().strip_prefix("@cdn_")?;
    let mut parts = rest.split('_');
    let cdn_url = parts.next()?.trim();
    let cdn_key = parts.next()?.trim();
    if cdn_url.is_empty() || cdn_key.is_empty() {
        return None;
    }
    Some((cdn_url.to_string(), cdn_key.to_string()))
}

impl WechatPadClient {
    /// Uploads raw bytes via `/Tools/UploadFileBinary` and returns the CDN credentials
    /// (`cdn_url` + `cdn_key`) without sending a standalone message.
    pub async fn upload_file_cdn(
        &self,
        wxid: &str,
        file_name: &str,
        bytes: Vec<u8>,
    ) -> Result<UploadedCdnFile> {
        let len_hint = bytes.len() as u64;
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
        if upload_resp.code != 0 || !upload_resp.success {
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
            .context("UploadFileBinary missing mediaId")?
            .to_string();
        let total_len = data
            .get("totalLen")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
            .unwrap_or(len_hint);
        let (cdn_url, cdn_key) = parse_cdn_media_id(&media_id)
            .with_context(|| format!("UploadFileBinary returned non-CDN mediaId: {media_id}"))?;
        Ok(UploadedCdnFile {
            media_id,
            cdn_url,
            cdn_key,
            total_len,
        })
    }

    pub(super) async fn send_file_part(
        &self,
        wxid: &str,
        to_wxid: &str,
        file_name: &str,
        part: Part,
    ) -> Result<SendReceipt> {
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
        if upload_resp.code != 0 || !upload_resp.success {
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
        let ext = file_name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");

        let escaped_title = bridge_core::escape_html(file_name);
        let escaped_media_id = bridge_core::escape_html(media_id);
        let escaped_ext = bridge_core::escape_html(ext);
        let xml = format!(
            "<appmsg appid='wxeb7ec651dd0aefa9' sdkver=''><title>{escaped_title}</title><des></des><action></action><type>6</type><content></content><url></url><lowurl></lowurl><appattach><totallen>{total_len}</totallen><attachid>{escaped_media_id}</attachid><fileext>{escaped_ext}</fileext></appattach><extinfo></extinfo></appmsg>"
        );
        let send_resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendApp"))
                    .timeout(self.send_timeout)
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Type": 6,
                        "Xml": xml
                    })),
            )
            .await?;
        verify_send_receipt("SendApp file", send_resp, to_wxid)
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
        let new_msg_id_num = new_msg_id
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0)
            .context("Revoke requires positive numeric NewMsgId")?;
        let http_resp = self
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
            .await?;
        let status = http_resp.status();
        if !status.is_success() {
            if status.is_client_error() && status.as_u16() != 408 {
                bail!("Revoke HTTP {} error", status.as_u16());
            }
            bail!("Revoke unconfirmed: HTTP {}", status.as_u16());
        }
        let resp: ApiResponse<Value> = http_resp.json().await?;
        let base_ret = resp.data.as_ref().and_then(|d| {
            d.pointer("/BaseResponse/ret")
                .or_else(|| d.pointer("/BaseResponse/Ret"))
                .or_else(|| d.pointer("/baseResponse/ret"))
                .or_else(|| d.pointer("/baseResponse/Ret"))
                .or_else(|| d.pointer("/base_response/ret"))
                .or_else(|| d.pointer("/base_response/Ret"))
                .and_then(Value::as_i64)
        });
        match base_ret {
            Some(0) if resp.code == 0 && resp.success => Ok(()),
            Some(ret) if ret != 0 => bail!("Revoke rejected by BaseResponse.ret={ret}"),
            _ => bail!(
                "Revoke unconfirmed ({}): {}",
                resp.code,
                if resp.message.is_empty() {
                    "missing BaseResponse.ret"
                } else {
                    resp.message.as_str()
                }
            ),
        }
    }

    /// Sends a raw AppMsg XML payload (`/Msg/SendApp`), used for quote/reply (`type=57`) and cards.
    pub async fn send_app_xml(
        &self,
        wxid: &str,
        to_wxid: &str,
        xml: &str,
        app_type: i32,
    ) -> Result<SendReceipt> {
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendApp"))
                    .timeout(self.send_timeout)
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Xml": xml,
                        "Type": app_type
                    })),
            )
            .await?;
        verify_send_receipt("SendApp", resp, to_wxid)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_quote_reply(
        &self,
        wxid: &str,
        to_wxid: &str,
        text: &str,
        refer_svrid: &str,
        refer_from_usr: &str,
        refer_display_name: &str,
        refer_content: &str,
    ) -> Result<SendReceipt> {
        self.send_quote_reply_typed(
            wxid,
            to_wxid,
            text,
            1,
            refer_svrid,
            refer_from_usr,
            refer_display_name,
            refer_content,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_quote_reply_typed(
        &self,
        wxid: &str,
        to_wxid: &str,
        text: &str,
        refer_type: i32,
        refer_svrid: &str,
        refer_from_usr: &str,
        refer_display_name: &str,
        refer_content: &str,
    ) -> Result<SendReceipt> {
        let esc = bridge_core::escape_html;
        let refer_type = if refer_type > 0 { refer_type } else { 1 };
        let xml_from_usr = to_wxid;
        let xml_chat_usr = refer_from_usr;
        let xml = format!(
            "<appmsg appid=\"\" sdkver=\"0\"><title>{}</title><type>57</type><refermsg><type>{}</type><svrid>{}</svrid><fromusr>{}</fromusr><chatusr>{}</chatusr><displayname>{}</displayname><content>{}</content></refermsg></appmsg>",
            esc(text),
            refer_type,
            esc(refer_svrid),
            esc(xml_from_usr),
            esc(xml_chat_usr),
            esc(refer_display_name),
            esc(refer_content),
        );
        self.send_app_xml(wxid, to_wxid, &xml, 49).await
    }

    /// Sends a video message (`/Msg/SendVideo`).
    pub async fn send_video(
        &self,
        wxid: &str,
        to_wxid: &str,
        video_bytes: &[u8],
        thumb_jpeg: &[u8],
        play_length_sec: u32,
    ) -> Result<SendReceipt> {
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendVideo"))
                    .timeout(Duration::from_secs(120))
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Base64": B64.encode(video_bytes),
                        "ImageBase64": B64.encode(thumb_jpeg),
                        "PlayLength": play_length_sec.max(1)
                    })),
            )
            .await?;
        verify_send_receipt("SendVideo", resp, to_wxid)
    }

    /// Sends an animated GIF/sticker emoji (`/Msg/SendEmoji`) by MD5/length (legacy signature).
    pub async fn send_emoji(
        &self,
        wxid: &str,
        to_wxid: &str,
        md5: &str,
        total_len: usize,
    ) -> Result<SendReceipt> {
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendEmoji"))
                    .timeout(self.send_timeout)
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Md5": md5,
                        "TotalLen": total_len
                    })),
            )
            .await?;
        verify_send_receipt("SendEmoji", resp, to_wxid)
    }

    /// Sends raw GIF/sticker bytes as a native WeChat emoji (`MsgType=47`) via `/Msg/SendEmoji`.
    pub async fn send_emoji_bytes(
        &self,
        wxid: &str,
        to_wxid: &str,
        gif_bytes: &[u8],
    ) -> Result<SendReceipt> {
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendEmoji"))
                    .timeout(Duration::from_secs(120))
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Base64": B64.encode(gif_bytes),
                        "TotalLen": gif_bytes.len()
                    })),
            )
            .await?;
        verify_send_receipt("SendEmoji", resp, to_wxid)
    }

    /// Sends a location message via `/Msg/SendTxt` with `Type: 48` and `<msg><location .../></msg>` XML
    /// (matching `v6:src/util/WechatLocation.ts:81-97`; avoids `/Msg/ShareLocation` type-42 bug).
    pub async fn share_location(
        &self,
        wxid: &str,
        to_wxid: &str,
        latitude: f64,
        longitude: f64,
        title: &str,
        address: &str,
    ) -> Result<SendReceipt> {
        let (gcj_lat, gcj_lon) = bridge_core::wgs84_to_gcj02(latitude, longitude);
        let esc = bridge_core::escape_html;
        let name = title.trim();
        let street = address.trim();
        let named_title = (!name.is_empty() && name != "位置" && name != "[位置]").then_some(name);
        let poiname = named_title
            .or_else(|| (!street.is_empty()).then_some(street))
            .unwrap_or("位置");
        let coords_fallback = format!("{gcj_lat:.6}, {gcj_lon:.6}");
        let label = if !street.is_empty() {
            street
        } else if let Some(t) = named_title {
            t
        } else {
            coords_fallback.as_str()
        };
        let named_attr = if named_title.is_some() || !street.is_empty() {
            " isFromPoiList=\"true\""
        } else {
            ""
        };
        let xml = format!(
            "<msg><location x=\"{gcj_lat:.6}\" y=\"{gcj_lon:.6}\" scale=\"16\" label=\"{}\" maptype=\"0\" poiname=\"{}\" infourl=\"\" fromusername=\"{}\" poiid=\"\"{named_attr} /></msg>",
            esc(label),
            esc(poiname),
            esc(wxid),
        );
        let resp = self
            .submit_message(
                self.http
                    .post(self.url("/Msg/SendTxt"))
                    .timeout(self.send_timeout)
                    .json(&json!({
                        "Wxid": wxid,
                        "ToWxid": to_wxid,
                        "Content": xml,
                        "Type": 48,
                        "At": ""
                    })),
            )
            .await?;
        verify_send_receipt("SendTxt location", resp, to_wxid)
    }

    /// Joins an existing WeChat native solitaire via `/Msg/SendSolitaire`.
    /// Sends `NewMsgID` as a raw unquoted int64 JSON number (matching `v6` `SolitaireService.ts`)
    /// and NEVER retries on unknown outcome so a lunch solitaire is never double-joined.
    pub async fn send_solitaire_join(
        &self,
        wxid: &str,
        to_wxid: &str,
        content: &str,
        new_msg_id: &str,
    ) -> SolitaireOutcome {
        let trimmed_id = new_msg_id.trim();
        let Ok(numeric_id) = trimmed_id.parse::<u64>() else {
            return SolitaireOutcome::Rejected {
                reason: "invalid solitaire NewMsgID".into(),
            };
        };
        if numeric_id == 0
            || wxid.trim().is_empty()
            || to_wxid.trim().is_empty()
            || content.trim().is_empty()
        {
            return SolitaireOutcome::Rejected {
                reason: "invalid solitaire parameters".into(),
            };
        }
        let body = format!(
            "{{\"Wxid\":{},\"ToWxid\":{},\"Content\":{},\"NewMsgID\":{numeric_id}}}",
            serde_json::to_string(wxid.trim()).unwrap_or_default(),
            serde_json::to_string(to_wxid.trim()).unwrap_or_default(),
            serde_json::to_string(content.replace("\r\n", "\n").trim()).unwrap_or_default(),
        );
        self.post_solitaire_raw(body).await
    }

    /// Creates a new WeChat native solitaire via `/Msg/SendSolitaire`.
    pub async fn send_solitaire_create(
        &self,
        wxid: &str,
        to_wxid: &str,
        title: &str,
        content: &str,
        tail: Option<&str>,
    ) -> SolitaireOutcome {
        if wxid.trim().is_empty()
            || to_wxid.trim().is_empty()
            || title.trim().is_empty()
            || content.trim().is_empty()
        {
            return SolitaireOutcome::Rejected {
                reason: "invalid solitaire create parameters".into(),
            };
        }
        let mut fields = vec![
            format!(
                "\"Wxid\":{}",
                serde_json::to_string(wxid.trim()).unwrap_or_default()
            ),
            format!(
                "\"ToWxid\":{}",
                serde_json::to_string(to_wxid.trim()).unwrap_or_default()
            ),
            format!(
                "\"Title\":{}",
                serde_json::to_string(title.replace("\r\n", "\n").trim()).unwrap_or_default()
            ),
            format!(
                "\"Content\":{}",
                serde_json::to_string(content.replace("\r\n", "\n").trim()).unwrap_or_default()
            ),
        ];
        if let Some(t) = tail.map(str::trim).filter(|s| !s.is_empty()) {
            fields.push(format!(
                "\"Tail\":{}",
                serde_json::to_string(t).unwrap_or_default()
            ));
        }
        self.post_solitaire_raw(format!("{{{}}}", fields.join(",")))
            .await
    }

    pub(super) async fn post_solitaire_raw(&self, body: String) -> SolitaireOutcome {
        let resp = match self
            .http
            .post(self.url("/Msg/SendSolitaire"))
            .timeout(Duration::from_secs(20))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => return SolitaireOutcome::Unknown,
        };
        let status = resp.status().as_u16();
        if (400..500).contains(&status) && status != 408 {
            return SolitaireOutcome::Rejected {
                reason: format!("HTTP {status}"),
            };
        }
        let Ok(parsed) = resp.json::<ApiResponse<Value>>().await else {
            return SolitaireOutcome::Unknown;
        };
        if parsed.success && parsed.code == 0 {
            let new_msg_id = parsed
                .data
                .as_ref()
                .and_then(|d| d.get("SendResult"))
                .and_then(|sr| {
                    sr.get("newMsgId")
                        .or_else(|| sr.get("NewMsgId"))
                        .or_else(|| sr.get("NewMsgID"))
                        .or_else(|| sr.get("msgId"))
                        .or_else(|| sr.get("MsgId"))
                        .or_else(|| sr.get("MsgID"))
                })
                .and_then(|v| {
                    v.as_str()
                        .map(String::from)
                        .or_else(|| v.as_i64().filter(|&n| n > 0).map(|n| n.to_string()))
                        .or_else(|| v.as_u64().filter(|&n| n > 0).map(|n| n.to_string()))
                });
            let title = parsed
                .data
                .as_ref()
                .and_then(|d| d.get("Xml").and_then(Value::as_str))
                .and_then(solitaire_title_from_xml);
            return SolitaireOutcome::Joined { title, new_msg_id };
        }
        if parsed.code == -8 {
            return SolitaireOutcome::Rejected {
                reason: parsed.message.chars().take(300).collect(),
            };
        }
        SolitaireOutcome::Unknown
    }

}


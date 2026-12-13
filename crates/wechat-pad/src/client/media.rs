use super::*;

impl WechatPadClient {
    /// Downloads an HTTP(S) image/resource (such as WeChat `wx.qlogo.cn` avatar URLs) and returns `(bytes, content_type)`.
    pub async fn fetch_url_bytes(&self, url: &str) -> Result<(Vec<u8>, String)> {
        self.fetch_url_with_hops(url, Duration::from_secs(12), false, 50 * 1024 * 1024)
            .await
    }

    pub(super) async fn fetch_url_with_hops(
        &self,
        initial_url: &str,
        timeout: Duration,
        avatar_only: bool,
        max_bytes: usize,
    ) -> Result<(Vec<u8>, String)> {
        let mut current = initial_url.trim().to_string();
        for _hop in 0..=4 {
            if avatar_only {
                if !is_allowed_avatar_url(&current) {
                    bail!("avatar url host not allowed");
                }
            } else {
                validate_remote_media_url(&current)?;
            }
            let parsed = reqwest::Url::parse(&current).context("invalid remote URL")?;
            let host = parsed.host_str().context("missing remote URL host")?;
            let port = parsed.port_or_known_default().unwrap_or(443);
            validate_remote_host_ips(host, port).await?;

            let mut resp = self
                .no_redirect_http
                .get(parsed.clone())
                .timeout(timeout)
                .send()
                .await?;
            if resp.status().is_redirection() {
                let loc = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .context("redirect missing Location header")?;
                let next = parsed.join(loc).context("invalid redirect URL")?;
                current = next.to_string();
                continue;
            }
            if !resp.status().is_success() {
                bail!("HTTP {} fetching {}", resp.status(), current);
            }
            if let Some(len) = resp.content_length()
                && len > max_bytes as u64
            {
                bail!("remote resource exceeds max size ({len} > {max_bytes})");
            }
            let ct = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("image/jpeg")
                .to_string();
            let mut buf = Vec::new();
            while let Some(chunk) = resp.chunk().await? {
                if buf.len().saturating_add(chunk.len()) > max_bytes {
                    bail!("remote resource exceeded max size ({max_bytes})");
                }
                buf.extend_from_slice(&chunk);
            }
            return Ok((buf, ct));
        }
        bail!("too many redirects fetching remote resource")
    }

    /// Downloads an image via `/Tools/CdnDownloadImage` (primary `v6` image path before chunked DownloadImg).
    pub async fn cdn_download_image(
        &self,
        wxid: &str,
        aes_key: &str,
        file_no: &str,
    ) -> Result<Vec<u8>> {
        if aes_key.trim().is_empty() || file_no.trim().is_empty() {
            bail!("cdn_download_image requires non-empty FileAesKey and FileNo");
        }
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Tools/CdnDownloadImage"))
            .timeout(Duration::from_secs(45))
            .json(&json!({
                "Wxid": wxid,
                "FileAesKey": aes_key,
                "FileNo": file_no,
            }))
            .send()
            .await?
            .json()
            .await?;
        extract_base64_payload(
            &resp,
            &[
                "Image/Image",
                "Image",
                "data/buffer",
                "Data/buffer",
                "Buffer",
                "buffer",
                "Base64",
            ],
        )
    }

    /// Downloads a WeChat image via chunked `/Tools/DownloadImg` (matching `v6` `FileChunkHelper`
    /// 64 KiB section loop and `Data.data.buffer` response shape).
    pub async fn download_image(
        &self,
        wxid: &str,
        to_wxid: &str,
        msg_id: i64,
        total_len: u64,
    ) -> Result<Vec<u8>> {
        if msg_id == 0 {
            bail!("download_image requires non-zero MsgId");
        }
        const CHUNK: u64 = 65536;
        let target_len = if total_len > 0 { total_len } else { CHUNK };
        let mut out = Vec::with_capacity(target_len.min(16 * 1024 * 1024) as usize);
        let mut start_pos: u64 = 0;
        let mut actual_total = total_len;
        for _ in 0..2048 {
            let req_len = if actual_total > 0 {
                (actual_total.saturating_sub(start_pos)).clamp(1, CHUNK)
            } else {
                CHUNK
            };
            let resp: ApiResponse<Value> = self
                .http
                .post(self.url("/Tools/DownloadImg"))
                .timeout(Duration::from_secs(30))
                .json(&json!({
                    "Wxid": wxid,
                    "ToWxid": to_wxid,
                    "MsgId": msg_id,
                    "DataLen": actual_total.max(req_len),
                    "CompressType": 0,
                    "Section": { "StartPos": start_pos, "DataLen": req_len }
                }))
                .send()
                .await?
                .json()
                .await?;
            if actual_total == 0
                && let Some(t) = resp
                    .data
                    .as_ref()
                    .and_then(|d| d.get("TotalLen").or_else(|| d.get("totalLen")))
                    .and_then(Value::as_u64)
                && t > 0
            {
                actual_total = t;
            }
            let chunk = extract_base64_payload(
                &resp,
                &[
                    "data/buffer",
                    "data/Buffer",
                    "Data/buffer",
                    "Data/Buffer",
                    "buffer",
                    "Buffer",
                    "Image",
                ],
            )?;
            if chunk.is_empty() {
                break;
            }
            start_pos += chunk.len() as u64;
            out.extend_from_slice(&chunk);
            if actual_total > 0 && start_pos >= actual_total {
                break;
            }
            if actual_total == 0 && (chunk.len() as u64) < CHUNK {
                break;
            }
        }
        if out.is_empty() || (actual_total > 0 && start_pos < actual_total) {
            bail!("DownloadImg incomplete ({start_pos}/{actual_total})");
        }
        Ok(out)
    }

    /// Downloads WeChat CDN media via `/Tools/CdnDownloadRecordItem` (`data_type`: 2=image, 4=video, 8=file).
    pub async fn cdn_download_media(
        &self,
        wxid: &str,
        data_type: i32,
        cdn_key: &str,
        cdn_url: &str,
        data_len: u64,
        full_md5: &str,
    ) -> Result<Vec<u8>> {
        if cdn_key.trim().is_empty() || cdn_url.trim().is_empty() {
            bail!("cdn_download_media requires non-empty cdn_key and cdn_url");
        }
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Tools/CdnDownloadRecordItem"))
            .timeout(Duration::from_secs(60))
            .json(&json!({
                "Wxid": wxid,
                "DataType": data_type,
                "IsThumb": 0,
                "CdnDataKey": cdn_key,
                "CdnDataUrl": cdn_url,
                "DataSize": data_len,
                "FullMd5": full_md5,
                "Diagnostic": false
            }))
            .send()
            .await?
            .json()
            .await?;
        extract_base64_payload(
            &resp,
            &[
                "Image/Image",
                "Image",
                "FileData",
                "fileData",
                "data/buffer",
                "Data/buffer",
                "Buffer",
            ],
        )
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
        self.cdn_download_record_item(wxid, 2, cdn_key, cdn_url, data_id, data_len, full_md5)
            .await
    }

    /// Downloads any merged chat-record attachment (`DataType`: 2=image, 4=video, 8=file) via `/Tools/CdnDownloadRecordItem`.
    #[allow(clippy::too_many_arguments)]
    pub async fn cdn_download_record_item(
        &self,
        wxid: &str,
        data_type: i32,
        cdn_key: &str,
        cdn_url: &str,
        data_id: &str,
        data_len: u64,
        full_md5: &str,
    ) -> Result<Vec<u8>> {
        let timeout_secs = if data_type == 2 { 15 } else { 45 };
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Tools/CdnDownloadRecordItem"))
            .timeout(Duration::from_secs(timeout_secs))
            .json(&json!({
                "Wxid": wxid,
                "DataType": data_type,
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
        extract_base64_payload(
            &resp,
            &[
                "Image/Image",
                "Image",
                "data/buffer",
                "data/Buffer",
                "Data/buffer",
                "Data/Buffer",
                "FileData",
                "buffer",
                "Buffer",
                "Base64",
                "Data",
            ],
        )
    }

    /// Streams a merged chat-record attachment directly to disk (`Accept: application/octet-stream`,
    /// 600s total / 180s chunk idle timeout) to match `v6:WechatFileDownload.ts:streamCdnRecordItem`
    /// without buffering large (`>45 MiB`) JSON+base64 payloads in RAM.
    #[allow(clippy::too_many_arguments)]
    pub async fn cdn_download_record_item_to_file(
        &self,
        wxid: &str,
        data_type: i32,
        cdn_key: &str,
        cdn_url: &str,
        data_id: &str,
        data_len: u64,
        full_md5: &str,
        dest_path: &std::path::Path,
        max_bytes: u64,
    ) -> Result<u64> {
        self.cdn_download_record_item_to_file_with_progress(
            wxid, data_type, cdn_key, cdn_url, data_id, data_len, full_md5, dest_path, max_bytes,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn cdn_download_record_item_to_file_with_progress(
        &self,
        wxid: &str,
        data_type: i32,
        cdn_key: &str,
        cdn_url: &str,
        data_id: &str,
        data_len: u64,
        full_md5: &str,
        dest_path: &std::path::Path,
        max_bytes: u64,
        progress: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
    ) -> Result<u64> {
        use tokio::io::AsyncWriteExt;
        let mut resp = self
            .http
            .post(self.url("/Tools/CdnDownloadRecordItem"))
            .header(reqwest::header::ACCEPT, "application/octet-stream")
            .timeout(Duration::from_secs(600))
            .json(&json!({
                "Wxid": wxid,
                "DataType": data_type,
                "IsThumb": 0,
                "CdnDataKey": cdn_key,
                "CdnDataUrl": cdn_url,
                "DataId": data_id,
                "DataSize": data_len,
                "FullMd5": full_md5,
                "Diagnostic": false
            }))
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("CdnDownloadRecordItem HTTP {}", resp.status());
        }
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ct.contains("application/json") {
            let api_resp: ApiResponse<Value> = resp.json().await?;
            let bytes = extract_base64_payload(
                &api_resp,
                &[
                    "Image/Image",
                    "Image",
                    "data/buffer",
                    "data/Buffer",
                    "Data/buffer",
                    "Data/Buffer",
                    "FileData",
                    "buffer",
                    "Buffer",
                    "Base64",
                    "Data",
                ],
            )?;
            anyhow::ensure!(
                !bytes.is_empty() && (bytes.len() as u64) <= max_bytes,
                "invalid record item length"
            );
            tokio::fs::write(dest_path, &bytes).await?;
            if let Some(counter) = &progress {
                counter.store(bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
            }
            return Ok(bytes.len() as u64);
        }
        let mut file = tokio::fs::File::create(dest_path).await?;
        let mut written: u64 = 0;
        while let Some(chunk) =
            tokio::time::timeout(Duration::from_secs(180), resp.chunk())
                .await
                .map_err(|_| anyhow::anyhow!("CdnDownloadRecordItem stream idle timeout"))??
        {
            written = written.saturating_add(chunk.len() as u64);
            if written > max_bytes {
                bail!("record item exceeds limit");
            }
            file.write_all(&chunk).await?;
            if let Some(counter) = &progress {
                counter.store(written, std::sync::atomic::Ordering::Relaxed);
            }
        }
        file.flush().await?;
        anyhow::ensure!(written > 0, "empty record item stream");
        Ok(written)
    }

    /// Fetches WeChat Channels (`Finder`) feed detail including playable URLs, specs, and decode keys.
    pub async fn finder_get_comment_detail(
        &self,
        wxid: &str,
        object_id: &str,
        object_nonce_id: &str,
    ) -> Result<Value> {
        let resp = self
            .http
            .post(self.url("/Finder/GetCommentDetail"))
            .timeout(Duration::from_secs(30))
            .json(&json!({
                "Wxid": wxid,
                "ObjectId": object_id,
                "ObjectNonceId": object_nonce_id,
            }))
            .send()
            .await?
            .error_for_status()?;
        let detail: Value = resp.json().await?;
        if detail.get("Code").and_then(Value::as_i64).unwrap_or(0) != 0 {
            bail!(
                "Finder/GetCommentDetail rejected: {}",
                detail
                    .get("Message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
            );
        }
        Ok(detail)
    }

    /// Transcribes a WeChat voice message via WeChat's native `/Tools/VoiceToText` endpoint
    /// (mirrors `v6` `WechatVoiceTranscript.ts` with unquoted int64 `NewMsgID` & pending polling).
    pub async fn voice_to_text(
        &self,
        wxid: &str,
        talker: &str,
        new_msg_id: &str,
    ) -> Result<String> {
        let trimmed_id = new_msg_id.trim();
        let numeric_id: i64 = trimmed_id
            .parse()
            .ok()
            .filter(|&v| v > 0)
            .context("invalidVoiceLocator")?;
        let raw_body = format!(
            "{{\"Wxid\":{},\"Talker\":{},\"NewMsgID\":{numeric_id}}}",
            serde_json::to_string(wxid)?,
            serde_json::to_string(talker)?,
        );
        let grace_secs = [2u64, 4, 8];
        let mut grace_idx = 0usize;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        for attempt in 1..=12 {
            let resp: ApiResponse<Value> = self
                .http
                .post(self.url("/Tools/VoiceToText"))
                .timeout(Duration::from_secs(30))
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(raw_body.clone())
                .send()
                .await?
                .json()
                .await?;
            let wait_secs = if resp.code == -8
                && !resp.success
                && (resp.message.contains("未找到唯一的本地语音消息")
                    || resp.message.contains("微信响应缺少最终语音结果")
                    || resp.message.contains("微信未确认语音上传进度"))
            {
                if grace_idx >= grace_secs.len() {
                    bail!("voiceTranscriptionNotReady");
                }
                let s = grace_secs[grace_idx];
                grace_idx += 1;
                s
            } else {
                if resp.code != 0 || !resp.success {
                    bail!("VoiceToText rejected ({}): {}", resp.code, resp.message);
                }
                let data = resp.data.as_ref().context("VoiceToText missing Data")?;
                let status = data.get("Status").and_then(Value::as_str).unwrap_or("");
                if status == "done" {
                    let text = data
                        .get("Text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if !text.is_empty() {
                        return Ok(text.to_string());
                    }
                    bail!("VoiceToText returned empty text");
                }
                let retry = data
                    .get("RetryAfterSeconds")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if status != "pending" || retry == 0 {
                    bail!("invalidVoiceTranscriptionResponse");
                }
                retry.min(15)
            };
            if attempt == 12 || tokio::time::Instant::now() >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            tokio::time::sleep(Duration::from_secs(wait_secs).min(remaining)).await;
        }
        bail!("voiceTranscriptionTimeout")
    }

    /// Downloads an allowlisted WeChat/WeCom avatar URL (rejecting arbitrary hosts/SSRF).
    pub async fn download_avatar_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let (bytes, _) = self
            .fetch_url_with_hops(url, Duration::from_secs(15), true, 10 * 1024 * 1024)
            .await?;
        Ok(bytes)
    }

    /// Downloads remote HTTP(S) media bytes (e.g. WeChat covers, avatars, CDN emojis) with SSRF guard.
    pub async fn download_url_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let (bytes, _) = self
            .fetch_url_with_hops(url, Duration::from_secs(15), false, 50 * 1024 * 1024)
            .await?;
        Ok(bytes)
    }

    /// Downloads a WeChat video message via chunked `/Tools/DownloadVideo`.
    pub async fn download_video(
        &self,
        wxid: &str,
        from_wxid: &str,
        msg_id: i64,
        total_len: u64,
    ) -> Result<Vec<u8>> {
        if msg_id == 0 {
            bail!("download_video requires non-zero MsgId");
        }
        const CHUNK: u64 = 65536;
        let mut out = Vec::with_capacity(total_len.min(32 * 1024 * 1024) as usize);
        let mut start_pos: u64 = 0;
        let mut actual_total = total_len;
        for _ in 0..4096 {
            let req_len = if actual_total > 0 {
                (actual_total.saturating_sub(start_pos)).clamp(1, CHUNK)
            } else {
                CHUNK
            };
            let resp: ApiResponse<Value> = self
                .http
                .post(self.url("/Tools/DownloadVideo"))
                .timeout(Duration::from_secs(60))
                .json(&json!({
                    "Wxid": wxid,
                    "ToWxid": from_wxid,
                    "MsgId": msg_id,
                    "DataLen": actual_total.max(req_len),
                    "CompressType": 0,
                    "Section": { "DataLen": req_len, "StartPos": start_pos }
                }))
                .send()
                .await?
                .json()
                .await?;
            if actual_total == 0
                && let Some(t) = resp
                    .data
                    .as_ref()
                    .and_then(|d| d.get("TotalLen").or_else(|| d.get("totalLen")))
                    .and_then(Value::as_u64)
                && t > 0
            {
                actual_total = t;
            }
            let chunk = extract_base64_payload(
                &resp,
                &[
                    "data/buffer",
                    "data/Buffer",
                    "Data/buffer",
                    "Data/Buffer",
                    "buffer",
                    "Buffer",
                    "Base64",
                    "Data",
                ],
            )?;
            if chunk.is_empty() {
                break;
            }
            start_pos += chunk.len() as u64;
            out.extend_from_slice(&chunk);
            if actual_total > 0 && start_pos >= actual_total {
                break;
            }
            if actual_total == 0 && (chunk.len() as u64) < CHUNK {
                break;
            }
        }
        if out.is_empty() || (actual_total > 0 && start_pos < actual_total) {
            bail!("DownloadVideo incomplete ({start_pos}/{actual_total})");
        }
        Ok(out)
    }

    /// Downloads a WeChat file via `v6` one-shot `/Tools/DownloadFileMessage` (with unquoted int64
    /// `NewMsgID` + binary/JSON auto-detection) and falls back to chunked `/Tools/DownloadFile`.
    #[allow(clippy::too_many_arguments)]
    pub async fn download_file_v6(
        &self,
        wxid: &str,
        talker: &str,
        msg_id: i64,
        new_msg_id: &str,
        xml: &str,
        attach_id: &str,
        total_len: u64,
    ) -> Result<Vec<u8>> {
        if !xml.trim().is_empty()
            && let Ok(new_msg_num) = new_msg_id.trim().parse::<u64>()
            && new_msg_num > 0
        {
            let body = format!(
                "{{\"Wxid\":{},\"Talker\":{},\"NewMsgID\":{new_msg_num},\"MsgID\":{msg_id},\"MsgType\":49,\"Xml\":{}}}",
                serde_json::to_string(wxid)?,
                serde_json::to_string(talker)?,
                serde_json::to_string(xml)?,
            );
            if let Ok(resp) = self
                .http
                .post(self.url("/Tools/DownloadFileMessage"))
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .header(reqwest::header::ACCEPT, "application/octet-stream")
                .timeout(Duration::from_secs(180))
                .body(body)
                .send()
                .await
                && resp.status().is_success()
            {
                let ct = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ct.contains("octet-stream") || (!ct.contains("json") && !ct.is_empty()) {
                    if let Ok(b) = resp.bytes().await
                        && !b.is_empty()
                    {
                        return Ok(b.to_vec());
                    }
                } else if let Ok(api) = resp.json::<ApiResponse<Value>>().await
                    && let Ok(b) = extract_base64_payload(
                        &api,
                        &[
                            "data/buffer",
                            "data/Buffer",
                            "Data/buffer",
                            "Data/Buffer",
                            "FileData",
                            "fileData",
                            "buffer",
                            "Buffer",
                            "Base64",
                            "Data",
                        ],
                    )
                    && !b.is_empty()
                {
                    return Ok(b);
                }
            }
        }
        let mut bytes = Vec::new();
        self.stream_attachment_with_meta(wxid, talker, new_msg_id, attach_id, total_len, &mut bytes)
            .await?;
        Ok(bytes)
    }

    /// Downloads a WeChat file attachment via chunked `/Tools/DownloadFile`.
    pub async fn download_file_message(
        &self,
        wxid: &str,
        attach_id: &str,
        total_len: u64,
    ) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.stream_attachment(wxid, attach_id, total_len, &mut bytes)
            .await?;
        Ok(bytes)
    }

    pub async fn stream_attachment<W: tokio::io::AsyncWrite + Unpin>(
        &self,
        wxid: &str,
        attach_id: &str,
        total_len: u64,
        writer: &mut W,
    ) -> Result<()> {
        self.stream_attachment_with_meta(wxid, "", "", attach_id, total_len, writer)
            .await
    }

    pub async fn stream_attachment_with_meta<W: tokio::io::AsyncWrite + Unpin>(
        &self,
        wxid: &str,
        user_name: &str,
        new_msg_id: &str,
        attach_id: &str,
        total_len: u64,
        writer: &mut W,
    ) -> Result<()> {
        self.stream_attachment_with_appid(wxid, "", user_name, new_msg_id, attach_id, total_len, writer)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn stream_attachment_with_appid<W: tokio::io::AsyncWrite + Unpin>(
        &self,
        wxid: &str,
        app_id: &str,
        user_name: &str,
        new_msg_id: &str,
        attach_id: &str,
        total_len: u64,
        writer: &mut W,
    ) -> Result<()> {
        use tokio::io::AsyncWriteExt;
        const LIMIT: u64 = 2 * 1024 * 1024 * 1024;
        if total_len > LIMIT {
            bail!("file exceeds 2 GiB");
        }
        const CHUNK: u64 = 65536;
        let new_msg_num = new_msg_id.trim().parse::<u64>().unwrap_or(0);

        let mut start_pos: u64 = 0;
        let mut actual_total = total_len;
        for _ in 0..=(LIMIT / CHUNK) {
            let req_len = if actual_total > 0 {
                (actual_total.saturating_sub(start_pos)).clamp(1, CHUNK)
            } else {
                CHUNK
            };
            let http_resp = self
                .http
                .post(self.url("/Tools/DownloadFile"))
                .timeout(Duration::from_secs(60))
                .json(&json!({
                    "Wxid": wxid,
                    "AppID": app_id,
                    "AttachId": attach_id,
                    "DataLen": actual_total.max(req_len),
                    "NewMsgId": new_msg_num,
                    "Type": 6,
                    "UserName": user_name,
                    "Section": { "DataLen": req_len, "StartPos": start_pos }
                }))
                .send()
                .await?;
            if !http_resp.status().is_success() {
                bail!("DownloadFile HTTP {}", http_resp.status());
            }
            let ct = http_resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            let chunk = if ct.contains("octet-stream") {
                if actual_total == 0
                    && let Some(cr) = http_resp
                        .headers()
                        .get(reqwest::header::CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                    && let Some(t) = cr.rsplit('/').next().and_then(|s| s.parse::<u64>().ok())
                    && t > 0
                {
                    actual_total = t;
                }
                http_resp.bytes().await?.to_vec()
            } else {
                let resp: ApiResponse<Value> = http_resp.json().await?;
                if actual_total == 0
                    && let Some(t) = resp
                        .data
                        .as_ref()
                        .and_then(|d| d.get("TotalLen").or_else(|| d.get("totalLen")))
                        .and_then(Value::as_u64)
                    && t > 0
                {
                    actual_total = t;
                }
                extract_base64_payload(
                    &resp,
                    &[
                        "data/buffer",
                        "data/Buffer",
                        "Data/buffer",
                        "Data/Buffer",
                        "FileData",
                        "fileData",
                        "buffer",
                        "Buffer",
                        "Base64",
                        "Data",
                    ],
                )?
            };
            if chunk.is_empty() {
                break;
            }
            start_pos += chunk.len() as u64;
            if start_pos > LIMIT
                || actual_total > LIMIT
                || (actual_total > 0 && start_pos > actual_total)
            {
                bail!("invalid attachment length");
            }
            writer.write_all(&chunk).await?;
            if actual_total > 0 && start_pos >= actual_total {
                break;
            }
            if actual_total == 0 && (chunk.len() as u64) < CHUNK {
                break;
            }
        }
        if start_pos == 0 || (actual_total > 0 && start_pos != actual_total) {
            bail!("DownloadFile incomplete ({start_pos}/{actual_total})");
        }
        writer.flush().await?;
        Ok(())
    }

    /// Downloads WeCom (`@openim`) encrypted media (`tpurl` + `tpauthkey`) from `wwfile.work.weixin.qq.com`
    pub(super) async fn fetch_tp_media_raw(&self, tp_url: &str, tp_auth_key: &str) -> Result<Vec<u8>> {
        const MAX_TP_MEM_BYTES: usize = 50 * 1024 * 1024;
        let parsed = validate_tp_url(tp_url).await?;
        let mut req = self
            .no_redirect_http
            .get(parsed)
            .header(reqwest::header::USER_AGENT, "MicroMessenger Client")
            .timeout(Duration::from_secs(60));
        if !tp_auth_key.trim().is_empty() {
            req = req.header("authkey", tp_auth_key.trim());
        }
        let mut resp = req.send().await?;
        if resp.status().is_redirection() {
            bail!("tp_media redirects are forbidden (HTTP {})", resp.status());
        }
        if !resp.status().is_success() {
            bail!("tp_media HTTP {}", resp.status());
        }
        if let Some(len) = resp.content_length()
            && len > MAX_TP_MEM_BYTES as u64
        {
            bail!("tp_media exceeds 50 MiB memory limit ({len})");
        }
        let mut raw = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            if raw.len().saturating_add(chunk.len()) > MAX_TP_MEM_BYTES {
                bail!("tp_media exceeded 50 MiB memory limit");
            }
            raw.extend_from_slice(&chunk);
        }
        if raw.is_empty() {
            bail!("tp_media empty body");
        }
        Ok(raw)
    }

    /// with strict URL/DNS validation, zero redirects, and streaming byte cap (50 MiB in-memory),
    /// then decrypts using AES-128-ECB (files/images/videos) or AES-128-CBC (stickers, IV=key).
    pub async fn download_tp_media(
        &self,
        tp_url: &str,
        tp_auth_key: &str,
        aes_key: &str,
        use_cbc: bool,
    ) -> Result<Vec<u8>> {
        let raw = self.fetch_tp_media_raw(tp_url, tp_auth_key).await?;
        if aes_key.trim().is_empty() || crate::aes128::has_plain_image_magic(&raw) {
            return Ok(raw);
        }
        let key = crate::aes128::parse_aes128_key(aes_key)?;
        if use_cbc {
            crate::aes128::decrypt_aes128_cbc_pkcs7(&raw, &key, &key)
        } else {
            crate::aes128::decrypt_aes128_ecb_pkcs7(&raw, &key)
        }
    }

    /// Streams a WeCom (`@openim`) TP media file directly to disk with strict host/DNS validation,
    /// zero redirects, 1 GiB cap, optional parallel Range requests (`WECHAT_TP_DOWNLOAD_WORKERS`, default 4),
    /// and streaming AES-128-ECB/CBC decryption (`v6:src/util/WechatTpMedia.ts:430-549`).
    pub async fn download_tp_media_to_file(
        &self,
        tp_url: &str,
        tp_auth_key: &str,
        aes_key: &str,
        use_cbc: bool,
        dest: &std::path::Path,
    ) -> Result<u64> {
        self.download_tp_media_to_file_with_progress(
            tp_url,
            tp_auth_key,
            aes_key,
            use_cbc,
            dest,
            None,
        )
        .await
    }

    pub async fn download_tp_media_to_file_with_progress(
        &self,
        tp_url: &str,
        tp_auth_key: &str,
        aes_key: &str,
        use_cbc: bool,
        dest: &std::path::Path,
        progress: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
    ) -> Result<u64> {
        const MAX_TP_FILE_BYTES: u64 = 1024 * 1024 * 1024;
        let parsed = validate_tp_url(tp_url).await?;
        let workers: usize = std::env::var("WECHAT_TP_DOWNLOAD_WORKERS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(4)
            .clamp(1, 8);
        let head = {
            let mut req = self
                .no_redirect_http
                .head(parsed.clone())
                .header(reqwest::header::USER_AGENT, "MicroMessenger Client")
                .timeout(Duration::from_secs(20));
            if !tp_auth_key.trim().is_empty() {
                req = req.header("authkey", tp_auth_key.trim());
            }
            req.send().await.ok()
        };
        if head.as_ref().is_some_and(|r| r.status().is_redirection()) {
            bail!("tp_media HEAD redirect forbidden");
        }
        let total_len = head
            .as_ref()
            .filter(|r| r.status().is_success())
            .and_then(|r| r.content_length())
            .unwrap_or(0);
        if total_len > MAX_TP_FILE_BYTES {
            bail!("tp_media exceeds 1 GiB limit ({total_len})");
        }
        let accepts_ranges = head
            .as_ref()
            .and_then(|r| r.headers().get(reqwest::header::ACCEPT_RANGES))
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));

        let raw_tmp = dest.with_extension("tp.raw");
        const CHUNK_SIZE: u64 = 4 * 1024 * 1024;
        if accepts_ranges && total_len > CHUNK_SIZE && workers > 1 {
            // Parallel ranged download into pre-sized file.
            let file = tokio::fs::File::create(&raw_tmp).await?;
            file.set_len(total_len).await?;
            drop(file);
            let mut ranges = Vec::new();
            let mut off = 0u64;
            while off < total_len {
                let end = (off + CHUNK_SIZE - 1).min(total_len - 1);
                ranges.push((off, end));
                off = end + 1;
            }
            let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(workers));
            let mut handles = Vec::with_capacity(ranges.len());
            for (start, end) in ranges {
                let permit = sem.clone().acquire_owned().await?;
                let http = self.no_redirect_http.clone();
                let url = parsed.clone();
                let auth = tp_auth_key.trim().to_string();
                let path = raw_tmp.clone();
                let expected_len = (end - start + 1) as usize;
                let part_progress = progress.clone();
                handles.push(tokio::spawn(async move {
                    let _permit = permit;
                    let mut req = http
                        .get(url)
                        .header(reqwest::header::USER_AGENT, "MicroMessenger Client")
                        .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
                        .timeout(Duration::from_secs(120));
                    if !auth.is_empty() {
                        req = req.header("authkey", &auth);
                    }
                    let mut resp = req.send().await?;
                    if resp.status().is_redirection() {
                        bail!("tp_media range redirect forbidden");
                    }
                    if resp.status().as_u16() != 206 {
                        bail!("tp_media range HTTP {}", resp.status());
                    }
                    let mut buf = Vec::with_capacity(expected_len.min(CHUNK_SIZE as usize));
                    while let Some(part) = resp.chunk().await? {
                        if buf.len().saturating_add(part.len()) > expected_len {
                            bail!("tp_media range chunk overflow");
                        }
                        buf.extend_from_slice(&part);
                        if let Some(counter) = &part_progress {
                            counter.fetch_add(part.len() as u64, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                    if buf.len() != expected_len {
                        bail!("tp_media range short read ({}/{})", buf.len(), expected_len);
                    }
                    use tokio::io::{AsyncSeekExt, AsyncWriteExt};
                    let mut f = tokio::fs::OpenOptions::new().write(true).open(&path).await?;
                    f.seek(std::io::SeekFrom::Start(start)).await?;
                    f.write_all(&buf).await?;
                    Ok::<(), anyhow::Error>(())
                }));
            }
            for h in handles {
                if let Err(e) = h.await? {
                    let _ = tokio::fs::remove_file(&raw_tmp).await;
                    return Err(e);
                }
            }
        } else {
            let mut req = self
                .no_redirect_http
                .get(parsed)
                .header(reqwest::header::USER_AGENT, "MicroMessenger Client")
                .timeout(Duration::from_secs(300));
            if !tp_auth_key.trim().is_empty() {
                req = req.header("authkey", tp_auth_key.trim());
            }
            let mut resp = req.send().await?;
            if resp.status().is_redirection() {
                bail!("tp_media redirect forbidden (HTTP {})", resp.status());
            }
            if !resp.status().is_success() {
                bail!("tp_media HTTP {}", resp.status());
            }
            if let Some(len) = resp.content_length()
                && len > MAX_TP_FILE_BYTES
            {
                bail!("tp_media exceeds 1 GiB limit ({len})");
            }
            use tokio::io::AsyncWriteExt;
            let mut f = tokio::fs::File::create(&raw_tmp).await?;
            let mut written = 0u64;
            while let Some(chunk) = resp.chunk().await? {
                written = written.saturating_add(chunk.len() as u64);
                if written > MAX_TP_FILE_BYTES {
                    drop(f);
                    let _ = tokio::fs::remove_file(&raw_tmp).await;
                    bail!("tp_media exceeded 1 GiB limit");
                }
                f.write_all(&chunk).await?;
                if let Some(counter) = &progress {
                    counter.store(written, std::sync::atomic::Ordering::Relaxed);
                }
            }
            f.flush().await?;
        }

        if aes_key.trim().is_empty() {
            tokio::fs::rename(&raw_tmp, dest).await?;
            return Ok(tokio::fs::metadata(dest).await?.len());
        }
        let key = crate::aes128::parse_aes128_key(aes_key)?;
        let src_path = raw_tmp.clone();
        let dst_path = dest.to_path_buf();
        let res = tokio::task::spawn_blocking(move || {
            crate::aes128::decrypt_aes128_file_streaming(&src_path, &dst_path, &key, use_cbc)
        })
        .await?;
        let _ = tokio::fs::remove_file(&raw_tmp).await;
        res
    }

    /// Streams `/Tools/DownloadFileMessage` directly to a destination file when supported,
    /// avoiding buffering large WeChat files in RAM or falling back to 64 KiB POST loops.
    pub async fn download_file_message_to_file(
        &self,
        wxid: &str,
        talker: &str,
        msg_id: i64,
        new_msg_id: &str,
        xml: &str,
        dest: &std::path::Path,
    ) -> Result<u64> {
        self.download_file_message_to_file_with_progress(
            wxid, talker, msg_id, new_msg_id, xml, dest, None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn download_file_message_to_file_with_progress(
        &self,
        wxid: &str,
        talker: &str,
        msg_id: i64,
        new_msg_id: &str,
        xml: &str,
        dest: &std::path::Path,
        progress: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
    ) -> Result<u64> {
        let new_msg_num: u64 = new_msg_id
            .trim()
            .parse()
            .ok()
            .filter(|&n| n > 0)
            .context("invalid new_msg_id for DownloadFileMessage")?;
        if xml.trim().is_empty() {
            bail!("empty xml for DownloadFileMessage");
        }
        let body = format!(
            "{{\"Wxid\":{},\"Talker\":{},\"NewMsgID\":{new_msg_num},\"MsgID\":{msg_id},\"MsgType\":49,\"Xml\":{}}}",
            serde_json::to_string(wxid)?,
            serde_json::to_string(talker)?,
            serde_json::to_string(xml)?,
        );
        let mut resp = self
            .http
            .post(self.url("/Tools/DownloadFileMessage"))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ACCEPT, "application/octet-stream")
            .timeout(Duration::from_secs(600))
            .body(body)
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("DownloadFileMessage HTTP {}", resp.status());
        }
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ct.contains("octet-stream") || (!ct.contains("json") && !ct.is_empty()) {
            use tokio::io::AsyncWriteExt;
            let mut f = tokio::fs::File::create(dest).await?;
            let mut written = 0u64;
            while let Some(chunk) = resp.chunk().await? {
                f.write_all(&chunk).await?;
                written += chunk.len() as u64;
                if let Some(counter) = &progress {
                    counter.store(written, std::sync::atomic::Ordering::Relaxed);
                }
            }
            f.flush().await?;
            if written == 0 {
                bail!("DownloadFileMessage empty stream");
            }
            return Ok(written);
        }
        let api: ApiResponse<Value> = resp.json().await?;
        let bytes = extract_base64_payload(
            &api,
            &[
                "data/buffer",
                "data/Buffer",
                "Data/buffer",
                "Data/Buffer",
                "FileData",
                "fileData",
                "buffer",
                "Buffer",
                "Base64",
                "Data",
            ],
        )?;
        if bytes.is_empty() {
            bail!("DownloadFileMessage empty payload");
        }
        tokio::fs::write(dest, &bytes).await?;
        if let Some(counter) = &progress {
            counter.store(bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(bytes.len() as u64)
    }

    /// Full WeChat / WeCom sticker downloader supporting `tpurl`+`tpauthkey` (AES-128-ECB,
    /// Downloads a WeChat sticker/emoji with full WeCom `tpurl`+`tpauthkey` decryption
    /// (`v6:WechatTpMedia.ts:175-243`), `encrypturl`+`aeskey` (AES-128-CBC/ECB),
    /// plain `cdnurl`, `externurl`, `thumburl`, and `/Tools/EmojiDownload` fallback.
    #[allow(clippy::too_many_arguments)]
    pub async fn download_emoji_full(
        &self,
        wxid: &str,
        md5: &str,
        cdn_url: &str,
        encrypt_url: &str,
        aes_key: &str,
        tp_url: &str,
        tp_auth_key: &str,
    ) -> Result<Vec<u8>> {
        self.download_emoji_candidates(
            wxid,
            md5,
            cdn_url,
            encrypt_url,
            aes_key,
            tp_url,
            tp_auth_key,
            "",
            "",
        )
        .await
    }

    /// Strict `v6` (`emojiDownload.js:157-195`) priority order:
    /// `cdnurl` -> `tpurl` -> `encrypturl` -> `externurl` -> `thumburl` -> `/Tools/EmojiDownload`,
    /// validating plaintext image magic on every candidate so encrypted/HTML/wxam bodies never
    /// bypass `/Tools/EmojiDownload` or invert priority in favor of static thumbnails.
    #[allow(clippy::too_many_arguments)]
    pub async fn download_emoji_candidates(
        &self,
        wxid: &str,
        md5: &str,
        cdn_url: &str,
        encrypt_url: &str,
        aes_key: &str,
        tp_url: &str,
        tp_auth_key: &str,
        extern_url: &str,
        thumb_url: &str,
    ) -> Result<Vec<u8>> {
        let try_http_plain_or_aes = |raw: Vec<u8>| -> Option<Vec<u8>> {
            if raw.is_empty() {
                return None;
            }
            if crate::aes128::has_plain_image_magic(&raw) {
                return Some(raw);
            }
            if !aes_key.trim().is_empty()
                && let Ok(key) = crate::aes128::parse_aes128_key(aes_key)
            {
                if let Ok(dec) = crate::aes128::decrypt_aes128_cbc_pkcs7(&raw, &key, &key)
                    && crate::aes128::has_plain_image_magic(&dec)
                {
                    return Some(dec);
                }
                if let Ok(dec) = crate::aes128::decrypt_aes128_ecb_pkcs7(&raw, &key)
                    && crate::aes128::has_plain_image_magic(&dec)
                {
                    return Some(dec);
                }
            }
            None
        };
        let is_http = |u: &str| {
            let t = u.trim();
            t.starts_with("http://") || t.starts_with("https://")
        };
        if is_http(cdn_url)
            && let Ok(bytes) = self.download_url_bytes(cdn_url).await
            && !bytes.is_empty()
            && crate::aes128::has_plain_image_magic(&bytes)
        {
            return Ok(bytes);
        }
        if !tp_url.trim().is_empty()
            && let Ok(raw) = self.fetch_tp_media_raw(tp_url, tp_auth_key).await
            && let Some(valid) = try_http_plain_or_aes(raw)
        {
            return Ok(valid);
        }
        if !encrypt_url.trim().is_empty()
            && let Ok(raw) = self.download_url_bytes(encrypt_url).await
            && let Some(valid) = try_http_plain_or_aes(raw)
        {
            return Ok(valid);
        }
        if is_http(extern_url)
            && let Ok(raw) = self.download_url_bytes(extern_url).await
            && let Some(valid) = try_http_plain_or_aes(raw)
        {
            return Ok(valid);
        }
        if is_http(thumb_url)
            && let Ok(bytes) = self.download_url_bytes(thumb_url).await
            && !bytes.is_empty()
            && crate::aes128::has_plain_image_magic(&bytes)
        {
            return Ok(bytes);
        }
        // Pass empty `cdn_url` so `/Tools/EmojiDownload` runs directly without re-fetching
        // a previously rejected non-image `cdn_url`.
        self.download_emoji(wxid, md5, "").await
    }

    /// Downloads a WeChat sticker/emoji via `/Tools/EmojiDownload` or validated CDN URL fallback.
    pub async fn download_emoji(&self, wxid: &str, md5: &str, cdn_url: &str) -> Result<Vec<u8>> {
        if !cdn_url.trim().is_empty()
            && let Ok(bytes) = self.download_url_bytes(cdn_url).await
            && !bytes.is_empty()
            && crate::aes128::has_plain_image_magic(&bytes)
        {
            return Ok(bytes);
        }
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Tools/EmojiDownload"))
            .timeout(Duration::from_secs(30))
            .json(&json!({ "Wxid": wxid, "Md5": md5 }))
            .send()
            .await?
            .json()
            .await?;
        let bytes = extract_base64_payload(
            &resp,
            &[
                "data/buffer",
                "data/Buffer",
                "Data/buffer",
                "Data/Buffer",
                "EmojiBuffer",
                "buffer",
                "Buffer",
                "Base64",
                "Data",
            ],
        )?;
        if !crate::aes128::has_plain_image_magic(&bytes) {
            bail!("EmojiDownload returned non-image payload ({} bytes)", bytes.len());
        }
        Ok(bytes)
    }

}


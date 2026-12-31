use super::*;

impl Bridge {
    pub async fn restore_or_prompt_login(self: &Arc<Self>) -> Result<()> {
        if self.store.get_kv("wx-signed-out").await?.as_deref() == Some("1") {
            self.store.clear_session().await?;
            return Ok(());
        }
        let candidate = match self.store.get_session().await? {
            Some(s) => Some(s),
            None => {
                let discovered = match self.cfg.wx_wxid.clone() {
                    Some(w) => Some(w),
                    None => self.store.discover_legacy_v6_wxid().await.ok().flatten(),
                };
                discovered.map(|wxid| AccountSession {
                    wxid,
                    nickname: String::new(),
                    device_type: self.cfg.wx_device_type.clone(),
                    device_id: self.cfg.wx_device_id.clone().unwrap_or_default(),
                    device_name: self.cfg.wx_device_name.clone().unwrap_or_default(),
                    updated_at: Utc::now().timestamp(),
                })
            }
        };

        if let Some(mut session) = candidate {
            debug!(wxid = %session.wxid, "found persisted/configured WeChat session, verifying via HeartBeat/AutoAuth");
            // Never call /Msg/Sync here so offline messages are not dropped before handlers start.
            let alive = match self.wx.heartbeat_alive(&session.wxid).await {
                Ok(true) => true,
                Ok(false) => {
                    warn!("heartbeat rejected, trying TwiceAutoAuth");
                    if let Ok(reauth) = self.wx.twice_auto_auth(&session.wxid).await
                        && self.verify_reauth_live(&session.wxid, &reauth).await
                    {
                        true
                    } else {
                        warn!("TwiceAutoAuth failed, trying LoginAwaken (phone confirm)");
                        let _ = self.wx.awaken_login(&session.wxid).await;
                        false
                    }
                }
                Err(err) => {
                    warn!(%err, "failed to reach wx2tg-server during startup session check");
                    false
                }
            };

            if alive {
                // Capture exact server-cached Deviceid_str & DeviceName so future logins never change device fingerprint.
                if let Ok(Some((dev_id, dev_name))) = self.wx.get_cache_info(&session.wxid).await {
                    if !dev_id.is_empty() {
                        session.device_id = dev_id;
                    }
                    if !dev_name.is_empty() {
                        session.device_name = dev_name;
                    }
                }
                if session.nickname.trim().is_empty()
                    && let Ok(Some(nick)) = self.wx.get_self_nickname(&session.wxid).await
                {
                    session.nickname = nick;
                }
                session.updated_at = Utc::now().timestamp();
                let previous = self
                    .store
                    .get_kv("account-owner")
                    .await?
                    .unwrap_or_else(|| session.wxid.clone());
                anyhow::ensure!(
                    previous == session.wxid,
                    "Account identity changed, refusing to send messages"
                );
                self.store.set_kv("account-owner", &session.wxid).await?;
                self.store.save_session(&session).await?;
                *self.active_wxid.write().await = Some(session.wxid.clone());
                self.wechat_connected_at
                    .store(session.updated_at, std::sync::atomic::Ordering::Relaxed);
                crate::notify::wechat_online(true);
                if let Some(ref wui) = self.webui_state {
                    wui.publish_event(WebUiEvent::StatusChanged {
                        wechat_logged_in: true,
                    });
                }
                let _ = self.wx.enable_auto_heartbeat(&session.wxid).await;
                info!(
                    wxid = %session.wxid,
                    device_type = %session.device_type,
                    device_name = %session.device_name,
                    "WeChat session restored with preserved device identity"
                );
                self.notify_startup_online_once().await;
                // Always sync WeChat contacts/rooms/members (`sync_wechat` only gates TG group metadata updates, `v6` parity).
                self.spawn_background_directory_sync(session.wxid);
                return Ok(());
            }
        }
        let owner = self.owner_id();
        if self.is_telegram_ready() && owner != 0 {
            let en = self.is_en().await;
            let _ = self
                .tg
                .send_message(
                    owner,
                    if en {
                        "WeChat is not logged in yet (or needs phone wake-up confirmation). Send /login to scan a QR code."
                    } else {
                        "微信尚未登录（或需要在手机端确认唤醒登录），如需扫码请发送 /login。"
                    },
                    &SendOptions::default(),
                )
                .await;
        }
        Ok(())
    }

    /// Sends the `🟢 服务已重新上线` notice to the Telegram owner once both WeChat and
    /// Telegram are online after startup (regardless of which side connected first).
    pub(crate) async fn notify_startup_online_once(&self) {
        let owner = self.owner_id();
        if !self.is_telegram_ready() || owner == 0 || self.active_wxid().await.is_none() {
            return;
        }
        if self
            .startup_online_notified
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        let en = self
            .runtime_cfg
            .read()
            .await
            .language
            .starts_with("en");
        let online_html = if en {
            "Service reconnected, WeChat &amp; Telegram online"
        } else {
            "服务已重新上线，微信与 Telegram 已恢复连接"
        };
        let compat = self.compatible_display(owner).await || !self.cfg.rich_messages_enabled;
        if let Err(err) = self
            .tg
            .deliver_rich_card_ref(
                owner,
                online_html,
                None,
                None,
                None,
                &SendOptions::default(),
                compat,
            )
            .await
        {
            warn!(%err, owner, "failed to send startup online notification to Telegram");
        }
    }

    /// Resolves the stable `(DeviceID, DeviceName)` pair strictly matching `wx2tg-puppet`:
    /// 1. Explicit `WX_DEVICE_ID` / `WX_DEVICE_NAME` env override (for seamless migration from v6).
    /// 2. Persisted `account_session` fingerprint when `device_type` matches.
    /// 3. Empty strings `("", "")` on fresh first login so `wx2tg-server` generates a protocol-native
    ///    device fingerprint (NEVER a fabricated random ID).
    pub(super) async fn resolve_stable_device_identity(&self) -> (String, String) {
        let dt = self.effective_device_type().await;
        self.resolve_stable_device_identity_for(&dt).await
    }

    /// Initiates QR login flow reusing the exact persisted DeviceID/DeviceName and sends QR PNG.
    pub async fn start_qr_login(self: &Arc<Self>, notify_chat_id: i64) -> Result<()> {
        // Single-flight QR login dedup (`v6` parity): avoid parallel polling loops and duplicate QRs.
        {
            let mut inter = self.interactions.lock().await;
            if let Some((chat, _, started)) = inter.active_qr_chat {
                if started.elapsed() < Duration::from_secs(360) && chat == notify_chat_id {
                    drop(inter);
                    let en = self.runtime_cfg.read().await.language.starts_with("en");
                    let _ = self
                        .tg
                        .send_message(
                            notify_chat_id,
                            if en {
                                "A login QR code is already active above. Please scan it or wait for it to expire."
                            } else {
                                "上方已有等待扫描的登录二维码，请直接扫码或稍后重试。"
                            },
                            &SendOptions::default(),
                        )
                        .await;
                    return Ok(());
                }
                inter.active_qr_chat = None;
            }
            inter.active_qr_chat = Some((notify_chat_id, 0, std::time::Instant::now()));
        }
        let (device_id, device_name) = self.resolve_stable_device_identity().await;
        let device_type = self.effective_device_type().await;
        let qr = match self
            .wx
            .get_qr(&device_type, &device_id, &device_name)
            .await
        {
            Ok(q) => q,
            Err(err) => {
                self.interactions.lock().await.active_qr_chat = None;
                return Err(err);
            }
        };

        let png = match if let Some(inner_link) = extract_qr_link(&qr.qr_url) {
            render_qr_png(&inner_link)
        } else if !qr.qr_base64.is_empty() {
            let clean = qr.qr_base64.split(',').next_back().unwrap_or(&qr.qr_base64);
            B64.decode(clean).map_err(Into::into)
        } else if !qr.qr_url.is_empty() {
            render_qr_png(&qr.qr_url)
        } else {
            Err(anyhow::anyhow!("wx2tg-server returned empty QR code"))
        } {
            Ok(p) => p,
            Err(err) => {
                self.interactions.lock().await.active_qr_chat = None;
                return Err(err);
            }
        };

        let en_qr = self.runtime_cfg.read().await.language.starts_with("en");
        let qr_caption = if en_qr {
            "Please scan the QR code to log in, the first login may take some time, please be patient"
        } else {
            "请扫描二维码登录,第一次登录加载时间较长，请耐心等待"
        };
        let qr_msg = match self
            .tg
            .send_photo(
                notify_chat_id,
                "wechat-login-qr.png",
                png,
                Some(qr_caption),
                &SendOptions::default(),
            )
            .await
        {
            Ok(m) => m,
            Err(err) => {
                self.interactions.lock().await.active_qr_chat = None;
                return Err(err.into());
            }
        };
        let qr_msg_id = qr_msg.message_id;
        let cancel_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let mut inter = self.interactions.lock().await;
            if let Some(prev) = inter.qr_poll_cancel.replace(Arc::clone(&cancel_flag)) {
                prev.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            inter.active_qr_chat = Some((notify_chat_id, qr_msg_id, std::time::Instant::now()));
        }

        let bridge = Arc::clone(self);
        let uuid = qr.uuid;
        let qr_caption_owned = qr_caption.to_string();
        tokio::spawn(async move {
            bridge
                .poll_qr_login_loop(
                    notify_chat_id,
                    qr_msg_id,
                    uuid,
                    device_id,
                    device_name,
                    qr_caption_owned,
                    Arc::clone(&cancel_flag),
                )
                .await;
            let mut inter = bridge.interactions.lock().await;
            if inter
                .active_qr_chat
                .is_some_and(|(c, m, _)| c == notify_chat_id && m == qr_msg_id)
            {
                inter.active_qr_chat = None;
            }
            if inter
                .qr_poll_cancel
                .as_ref()
                .is_some_and(|f| Arc::ptr_eq(f, &cancel_flag))
            {
                inter.qr_poll_cancel = None;
            }
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn poll_qr_login_loop(
        self: &Arc<Self>,
        notify_chat_id: i64,
        qr_msg_id: i64,
        mut uuid: String,
        device_id: String,
        device_name: String,
        qr_caption_owned: String,
        cancel_flag: Arc<std::sync::atomic::AtomicBool>,
    ) {
        let bridge = self;
        let mut refreshes = 0u8;
        let mut qr_issued_at = std::time::Instant::now();
        for _ in 0..360 {
            if cancel_flag.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
            if cancel_flag.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            let mut need_refresh = qr_issued_at.elapsed() >= Duration::from_secs(240);
            if !need_refresh {
                let Ok(resp) = bridge.wx.check_qr(&uuid).await else {
                    continue;
                };
                if !resp.success || resp.code != 0 {
                    if resp.message.contains("验证码") || resp.message.contains("风控") {
                        let _ = bridge.tg.delete_message(notify_chat_id, qr_msg_id).await;
                        let en = bridge.runtime_cfg.read().await.language.starts_with("en");
                        let fail_msg = if en {
                            "Login failed. You can try the following solutions:\n1. Try logging in with the ipadX protocol\n2. Set the WX_PROXY_HOST environment variable to proxy login from a common location\n3. After logging in from a common location, migrate the Redis login data to the server (risky)"
                        } else {
                            "登录失败，可以尝试以下方案登录：\n1.使用 ipadX 协议尝试登录\n2.配置使用微信代理环境变量 WX_PROXY_HOST 代理到常用地登录\n3.在常用地登录后，迁移 Redis 登录的数据到服务器（存在风险）"
                        };
                        let _ = bridge
                            .tg
                            .send_message(notify_chat_id, fail_msg, &SendOptions::default())
                            .await;
                        return;
                    }
                    if resp.message.contains("未找到登录信息")
                        || resp.message.contains("登录上下文不存在")
                        || resp.message.contains("数据不存在")
                        || resp.message.contains("重新获取二维码")
                        || resp.message.contains("过期")
                        || resp.message.contains("失效")
                        || resp.message.contains("超时")
                    {
                        need_refresh = true;
                    }
                } else if let Some(data) = resp.data {
                    let status = data.get("status").and_then(|v| v.as_i64()).unwrap_or(0);
                    let login_completed = status == 2 || resp.message.contains("登录成功");
                    if login_completed
                        && let Some(wxid) = data
                            .pointer("/acctSectResp/userName")
                            .or_else(|| data.pointer("/acctSectResp/UserName"))
                            .or_else(|| data.get("userName"))
                            .or_else(|| data.get("UserName"))
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                    {
                        let nickname = data
                            .pointer("/acctSectResp/nickName")
                            .or_else(|| data.pointer("/acctSectResp/NickName"))
                            .or_else(|| data.get("nickName"))
                            .or_else(|| data.get("NickName"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let device_type = bridge.effective_device_type().await;
                        if let Err(err) = bridge
                            .finalize_wechat_login(
                                wxid,
                                nickname,
                                &device_type,
                                &device_id,
                                &device_name,
                            )
                            .await
                        {
                            let _ = bridge.tg.delete_message(notify_chat_id, qr_msg_id).await;
                            let _ = bridge
                                .tg
                                .send_message(
                                    notify_chat_id,
                                    &err.to_string(),
                                    &SendOptions::default(),
                                )
                                .await;
                            return;
                        }
                        {
                            let mut st = bridge.webui_qr_auth.lock().await;
                            st.state = "logged_in".into();
                            st.qr_data_url = None;
                            st.expires_at = None;
                            st.message = None;
                        }
                        bridge.publish_wechat_auth_event();
                        let _ = bridge.tg.delete_message(notify_chat_id, qr_msg_id).await;
                        bridge.send_wechat_login_ready_card(notify_chat_id).await;
                        return;
                    } else if status == 4 {
                        let _ = bridge.tg.delete_message(notify_chat_id, qr_msg_id).await;
                        let en = bridge.is_en().await;
                        let _ = bridge
                            .tg
                            .send_message(
                                notify_chat_id,
                                if en {
                                    "QR code login cancelled. Send /login to log in again."
                                } else {
                                    "已取消扫码登录，如需重新登录请发送 /login。"
                                },
                                &SendOptions::default(),
                            )
                            .await;
                        return;
                    } else if status == 3 {
                        need_refresh = true;
                    }
                }
            }
            if need_refresh {
                let device_type = bridge.effective_device_type().await;
                if refreshes < 3
                    && let Ok(next_qr) = bridge
                        .wx
                        .get_qr(&device_type, &device_id, &device_name)
                        .await
                {
                    let next_png = if let Some(inner_link) = extract_qr_link(&next_qr.qr_url) {
                        render_qr_png(&inner_link).ok()
                    } else if !next_qr.qr_base64.is_empty() {
                        let clean = next_qr
                            .qr_base64
                            .split(',')
                            .next_back()
                            .unwrap_or(&next_qr.qr_base64);
                        B64.decode(clean).ok()
                    } else if !next_qr.qr_url.is_empty() {
                        render_qr_png(&next_qr.qr_url).ok()
                    } else {
                        None
                    };
                    if let Some(bytes) = next_png
                        && bridge
                            .tg
                            .edit_message_media_photo(
                                notify_chat_id,
                                qr_msg_id,
                                "wechat-login-qr.png",
                                bytes,
                                Some(&qr_caption_owned),
                                &SendOptions::default(),
                            )
                            .await
                            .is_ok()
                    {
                        refreshes += 1;
                        uuid = next_qr.uuid;
                        qr_issued_at = std::time::Instant::now();
                        continue;
                    }
                }
                let _ = bridge.tg.delete_message(notify_chat_id, qr_msg_id).await;
                let en = bridge.is_en().await;
                let _ = bridge
                    .tg
                    .send_message(
                        notify_chat_id,
                        if en {
                            "QR code expired or cancelled. Please send /login again."
                        } else {
                            "二维码已过期或已取消，请重新发送 /login。"
                        },
                        &SendOptions::default(),
                    )
                    .await;
                return;
            }
        }
        let _ = bridge.tg.delete_message(notify_chat_id, qr_msg_id).await;
        let en = bridge.is_en().await;
        let _ = bridge
            .tg
            .send_message(
                notify_chat_id,
                if en {
                    "QR code expired. Please send /login to get a new login QR code."
                } else {
                    "二维码已过期，请重新发送 /login 获取新的登录二维码。"
                },
                &SendOptions::default(),
            )
            .await;
    }

    pub(super) fn build_tg_numpad_card(digits: &str, en: bool) -> (String, InlineKeyboardMarkup) {
        let mut padded = digits.to_string();
        while padded.len() < 6 {
            padded.push('_');
        }
        let title = if en {
            "Please enter the verification code you received"
        } else {
            "请输入你收到的验证码"
        };
        let html = format!("<b>{}</b>\n\n<code>{}</code>", escape_html(title), escape_html(&padded));
        let kb = InlineKeyboardMarkup {
            rows: vec![
                vec![
                    InlineButton::callback("1", "num-1"),
                    InlineButton::callback("2", "num-2"),
                    InlineButton::callback("3", "num-3"),
                ],
                vec![
                    InlineButton::callback("4", "num-4"),
                    InlineButton::callback("5", "num-5"),
                    InlineButton::callback("6", "num-6"),
                ],
                vec![
                    InlineButton::callback("7", "num-7"),
                    InlineButton::callback("8", "num-8"),
                    InlineButton::callback("9", "num-9"),
                ],
                vec![
                    InlineButton::callback(if en { "⌫ Delete" } else { "⌫ 删除" }, "num-100")
                        .with_style("danger"),
                    InlineButton::callback("0", "num-0"),
                    InlineButton::callback(if en { "✅ Submit" } else { "✅ 提交" }, "num-#")
                        .with_style("primary"),
                ],
                vec![prompt_cancel_button(en)],
            ],
        };
        (html, kb)
    }

    /// Starts the exact `v6` interactive Telegram User MTProto login flow (phone -> 4×3 numpad -> 2FA -> optional WeChat QR chain).
    pub(crate) async fn start_interactive_tg_login(self: &Arc<Self>, chat_id: i64, chain_wx: bool) {
        let en = self.runtime_cfg.read().await.language.starts_with("en");
        let Some(user) = self.user_mtproto.as_ref() else {
            if chain_wx {
                if let Err(e) = self.start_qr_login(chat_id).await {
                    let msg_text = if en {
                        format!("Failed to fetch login QR code: {}", escape_html(&e.to_string()))
                    } else {
                        format!("获取登录二维码失败：{}", escape_html(&e.to_string()))
                    };
                    let _ = self
                        .tg
                        .send_message(chat_id, &msg_text, &SendOptions::default())
                        .await;
                }
            } else {
                let _ = self
                    .tg
                    .send_message(
                        chat_id,
                        if en {
                            "TG_API_ID / TG_API_HASH is not configured; cannot enable Telegram User MTProto."
                        } else {
                            "未配置 TG_API_ID / TG_API_HASH，无法启用 Telegram User MTProto。"
                        },
                        &SendOptions::default(),
                    )
                    .await;
            }
            return;
        };
        if user.is_authorized().await {
            if chain_wx {
                let ok_text = if en {
                    "✅ Telegram account connected! Preparing your WeChat QR code…"
                } else {
                    "✅ Telegram 账号登录成功！正在为你准备微信登录二维码…"
                };
                let _ = self
                    .tg
                    .send_message(chat_id, ok_text, &SendOptions::default())
                    .await;
                if let Err(e) = self.start_qr_login(chat_id).await {
                    let msg_text = if en {
                        format!("Failed to fetch login QR code: {}", escape_html(&e.to_string()))
                    } else {
                        format!("获取登录二维码失败：{}", escape_html(&e.to_string()))
                    };
                    let _ = self
                        .tg
                        .send_message(chat_id, &msg_text, &SendOptions::default())
                        .await;
                }
            } else {
                let _ = self
                    .tg
                    .send_message(
                        chat_id,
                        if en { "Already logged in." } else { "已登录。" },
                        &SendOptions::default(),
                    )
                    .await;
            }
            return;
        }
        let prompt_text = if en {
            "Please log in to the Telegram client first, please enter your Telegram account phone number (need to include country code, for example: +8613355558888)"
        } else {
            "请先登录 Telegram 客户端，请输入你的 Telegram 账户的手机号码（需要带国家区号，例如：+8613355558888）"
        };
        let sent_id = self
            .tg
            .send_message(
                chat_id,
                prompt_text,
                &SendOptions {
                    reply_markup: Some(prompt_cancel_markup(en)),
                    ..Default::default()
                },
            )
            .await
            .ok()
            .map(|m| m.message_id);
        self.interactions.lock().await.tg_auth_state = Some(TgAuthInteractiveState::AwaitingPhone {
            prompt_msg_id: sent_id,
            chain_wx,
            created: std::time::Instant::now(),
        });
        if let Some(pid) = sent_id {
            self.spawn_tg_auth_timeout(chat_id, pid);
        }
    }

    pub(super) fn spawn_tg_auth_timeout(self: &Arc<Self>, chat_id: i64, prompt_msg_id: i64) {
        let service = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(300)).await;
            let should_delete = {
                let mut inter = service.interactions.lock().await;
                let matches_prompt = match inter.tg_auth_state.as_ref() {
                    Some(TgAuthInteractiveState::AwaitingPhone {
                        prompt_msg_id: Some(pid),
                        created,
                        ..
                    })
                    | Some(TgAuthInteractiveState::AwaitingPassword {
                        prompt_msg_id: Some(pid),
                        created,
                        ..
                    }) if *pid == prompt_msg_id && created.elapsed() >= Duration::from_secs(295) => true,
                    Some(TgAuthInteractiveState::AwaitingCode {
                        prompt_msg_id: pid,
                        created,
                        ..
                    }) if *pid == prompt_msg_id && created.elapsed() >= Duration::from_secs(295) => true,
                    _ => false,
                };
                if matches_prompt {
                    inter.tg_auth_state = None;
                }
                matches_prompt
            };
            if should_delete {
                let _ = service.tg.delete_message(chat_id, prompt_msg_id).await;
            }
        });
    }

    pub(super) async fn handle_tg_auth_text(self: &Arc<Self>, msg: &TgMessage) -> bool {
        if msg.chat.kind != "private" || msg.chat.id != self.owner_id() {
            return false;
        }
        let Some(raw_text) = msg.text.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let state = {
            let mut inter = self.interactions.lock().await;
            let expired = inter.tg_auth_state.as_ref().is_some_and(|s| {
                let created = match s {
                    TgAuthInteractiveState::AwaitingPhone { created, .. }
                    | TgAuthInteractiveState::AwaitingCode { created, .. }
                    | TgAuthInteractiveState::AwaitingPassword { created, .. } => *created,
                };
                created.elapsed() > Duration::from_secs(300)
            });
            if expired {
                inter.tg_auth_state = None;
                return false;
            }
            if matches!(inter.tg_auth_state, Some(TgAuthInteractiveState::AwaitingCode { .. })) {
                return false;
            }
            inter.tg_auth_state.take()
        };
        let Some(state) = state else {
            return false;
        };
        let Some(user) = self.user_mtproto.as_ref() else {
            return true;
        };
        let en = self.runtime_cfg.read().await.language.starts_with("en");
        // Always delete the user's phone/password message from chat history matching `v6`.
        let _ = self.tg.delete_message(msg.chat.id, msg.message_id).await;
        match state {
            TgAuthInteractiveState::AwaitingPhone {
                prompt_msg_id,
                chain_wx,
                ..
            } => {
                if let Some(pid) = prompt_msg_id {
                    let _ = self.tg.delete_message(msg.chat.id, pid).await;
                }
                match user.request_login_code(raw_text).await {
                    Ok(UserAuthStep::CodeSent { .. }) => {
                        let (html, kb) = Self::build_tg_numpad_card("", en);
                        let compat = self.compatible_display(msg.chat.id).await
                            || !self.cfg.rich_messages_enabled;
                        if let Ok(mid) = self
                            .tg
                            .deliver_rich_card(
                                msg.chat.id,
                                &html,
                                None,
                                None,
                                None,
                                &SendOptions {
                                    reply_markup: Some(kb),
                                    ..Default::default()
                                },
                                compat,
                            )
                            .await
                        {
                            self.interactions.lock().await.tg_auth_state =
                                Some(TgAuthInteractiveState::AwaitingCode {
                                    prompt_msg_id: mid,
                                    digits: String::new(),
                                    chain_wx,
                                    created: std::time::Instant::now(),
                                });
                            self.spawn_tg_auth_timeout(msg.chat.id, mid);
                        }
                    }
                    Ok(UserAuthStep::SignedIn { .. }) => {
                        self.finish_interactive_tg_login(msg.chat.id, chain_wx).await;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        let sent_id = self
                            .tg
                            .send_message(
                                msg.chat.id,
                                &if en {
                                    format!(
                                        "Failed to send verification code: {}. Please re-enter your phone number (with country code).",
                                        escape_html(&e.to_string())
                                    )
                                } else {
                                    format!(
                                        "发送验证码失败：{}，请重新输入手机号（带国家区号）。",
                                        escape_html(&e.to_string())
                                    )
                                },
                                &SendOptions {
                                    reply_markup: Some(prompt_cancel_markup(en)),
                                    ..Default::default()
                                },
                            )
                            .await
                            .ok()
                            .map(|m| m.message_id);
                        self.interactions.lock().await.tg_auth_state =
                            Some(TgAuthInteractiveState::AwaitingPhone {
                                prompt_msg_id: sent_id,
                                chain_wx,
                                created: std::time::Instant::now(),
                            });
                        if let Some(pid) = sent_id {
                            self.spawn_tg_auth_timeout(msg.chat.id, pid);
                        }
                    }
                }
            }
            TgAuthInteractiveState::AwaitingPassword {
                prompt_msg_id,
                chain_wx,
                ..
            } => {
                if let Some(pid) = prompt_msg_id {
                    let _ = self.tg.delete_message(msg.chat.id, pid).await;
                }
                match user.submit_2fa_password(raw_text).await {
                    Ok(UserAuthStep::SignedIn { .. }) => {
                        self.finish_interactive_tg_login(msg.chat.id, chain_wx).await;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        let sent_id = self
                            .tg
                            .send_message(
                                msg.chat.id,
                                &if en {
                                    format!(
                                        "Two-step verification failed: {}. Please re-enter your password:",
                                        escape_html(&e.to_string())
                                    )
                                } else {
                                    format!(
                                        "两步验证失败：{}，请重新输入你的二步验证密码：",
                                        escape_html(&e.to_string())
                                    )
                                },
                                &SendOptions {
                                    reply_markup: Some(prompt_cancel_markup(en)),
                                    ..Default::default()
                                },
                            )
                            .await
                            .ok()
                            .map(|m| m.message_id);
                        self.interactions.lock().await.tg_auth_state =
                            Some(TgAuthInteractiveState::AwaitingPassword {
                                prompt_msg_id: sent_id,
                                chain_wx,
                                created: std::time::Instant::now(),
                            });
                        if let Some(pid) = sent_id {
                            self.spawn_tg_auth_timeout(msg.chat.id, pid);
                        }
                    }
                }
            }
            TgAuthInteractiveState::AwaitingCode { .. } => {}
        }
        true
    }

    pub(super) async fn handle_tg_auth_numpad(self: &Arc<Self>, cb: &TgCallbackQuery, key: &str) {
        let Some(m) = cb.message.as_ref() else {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        };
        let en = self.runtime_cfg.read().await.language.starts_with("en");
        let card_ref = m.card_ref(Some(cb.from.id));
        let compat = self.compatible_display(m.chat.id).await || !self.cfg.rich_messages_enabled;
        let state = {
            let mut inter = self.interactions.lock().await;
            match inter.tg_auth_state.as_mut() {
                Some(TgAuthInteractiveState::AwaitingCode {
                    prompt_msg_id,
                    digits,
                    chain_wx,
                    created,
                }) if created.elapsed() <= Duration::from_secs(300) => {
                    if key == "#" {
                        let code = digits.clone();
                        let pid = *prompt_msg_id;
                        let chain = *chain_wx;
                        if code.is_empty() {
                            drop(inter);
                            let _ = self
                                .tg
                                .answer_callback_query(
                                    &cb.id,
                                    Some(if en {
                                        "Please enter the verification code first"
                                    } else {
                                        "请先输入验证码"
                                    }),
                                    false,
                                )
                                .await;
                            return;
                        }
                        Some((pid, code, chain, true))
                    } else {
                        if key == "100" {
                            digits.pop();
                        } else if key.len() == 1
                            && key.bytes().all(|b| b.is_ascii_digit())
                            && digits.len() < 6
                        {
                            digits.push_str(key);
                        }
                        Some((*prompt_msg_id, digits.clone(), *chain_wx, false))
                    }
                }
                _ => {
                    inter.tg_auth_state = None;
                    None
                }
            }
        };
        let Some((pid, code, chain_wx, submit)) = state else {
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Verification code entry expired. Please send /login again."
                    } else {
                        "验证码输入已过期，请重新发送 /login。"
                    }),
                    true,
                )
                .await;
            return;
        };
        if !submit {
            let (html, kb) = Self::build_tg_numpad_card(&code, en);
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    None,
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    compat,
                )
                .await;
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        let Some(user) = self.user_mtproto.as_ref() else {
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en { "User MTProto is not enabled" } else { "未启用 User MTProto" }),
                    true,
                )
                .await;
            return;
        };
        let _ = self
            .tg
            .answer_callback_query(
                &cb.id,
                Some(if en { "Verifying…" } else { "正在验证…" }),
                false,
            )
            .await;
        match user.submit_code(&code).await {
            Ok(UserAuthStep::SignedIn { .. }) => {
                self.interactions.lock().await.tg_auth_state = None;
                let _ = self.tg.delete_message(m.chat.id, pid).await;
                self.finish_interactive_tg_login(m.chat.id, chain_wx).await;
            }
            Ok(UserAuthStep::PasswordRequired { hint }) => {
                let _ = self.tg.delete_message(m.chat.id, pid).await;
                let base = if en {
                    "Please enter your two-step verification password:"
                } else {
                    "请输入你的二步验证密码:"
                };
                let prompt = if let Some(h) = hint.filter(|s| !s.trim().is_empty()) {
                    if en {
                        format!("{base} (Hint: {})", escape_html(h.trim()))
                    } else {
                        format!("{base}（提示：{}）", escape_html(h.trim()))
                    }
                } else {
                    base.to_string()
                };
                let sent_id = self
                    .tg
                    .send_message(
                        m.chat.id,
                        &prompt,
                        &SendOptions {
                            reply_markup: Some(prompt_cancel_markup(en)),
                            ..Default::default()
                        },
                    )
                    .await
                    .ok()
                    .map(|x| x.message_id);
                self.interactions.lock().await.tg_auth_state =
                    Some(TgAuthInteractiveState::AwaitingPassword {
                        prompt_msg_id: sent_id,
                        chain_wx,
                        created: std::time::Instant::now(),
                    });
                if let Some(new_pid) = sent_id {
                    self.spawn_tg_auth_timeout(m.chat.id, new_pid);
                }
            }
            Ok(_) => {}
            Err(e) => {
                if let Some(TgAuthInteractiveState::AwaitingCode { digits, .. }) =
                    self.interactions.lock().await.tg_auth_state.as_mut()
                {
                    digits.clear();
                }
                let (html, kb) = Self::build_tg_numpad_card("", en);
                let err_html = format!("{html}\n\n<i>❌ {}</i>", escape_html(&e.to_string()));
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        m.chat.id,
                        &err_html,
                        None,
                        None,
                        Some(&card_ref),
                        &SendOptions {
                            reply_markup: Some(kb),
                            ..Default::default()
                        },
                        compat,
                    )
                    .await;
            }
        }
    }

    pub(super) async fn finish_interactive_tg_login(self: &Arc<Self>, chat_id: i64, chain_wx: bool) {
        if let Some(u) = &self.user_mtproto
            && self.cfg.auto_organize_folder
        {
            let um = u.clone();
            let bid = self.bot_id;
            let buname = self.bot_username.clone();
            tokio::spawn(async move {
                let _ = um.ensure_primary_folder(bid, buname.as_deref()).await;
            });
        }
        let en = self.runtime_cfg.read().await.language.starts_with("en");
        if chain_wx && self.active_wxid().await.is_none() {
            let ok_text = if en {
                "✅ Telegram account connected! Preparing your WeChat QR code…"
            } else {
                "✅ Telegram 账号登录成功！正在为你准备微信登录二维码…"
            };
            let _ = self
                .tg
                .send_message(chat_id, ok_text, &SendOptions::default())
                .await;
            if let Err(e) = self.start_qr_login(chat_id).await {
                let msg_text = if en {
                    format!("Failed to fetch login QR code: {}", escape_html(&e.to_string()))
                } else {
                    format!("获取登录二维码失败：{}", escape_html(&e.to_string()))
                };
                let _ = self
                    .tg
                    .send_message(chat_id, &msg_text, &SendOptions::default())
                    .await;
            }
        } else {
            let ok_text = if en {
                "✅ Telegram account connected!"
            } else {
                "✅ Telegram 账号登录成功！"
            };
            let _ = self
                .tg
                .send_message(chat_id, ok_text, &SendOptions::default())
                .await;
        }
    }

    pub(crate) async fn run_directory_sync_now(&self, wxid: &str) {
        sync_directory_task_with_webui(&self.wx, &self.store, wxid, self.webui_state.as_ref())
            .await;
    }

    pub fn spawn_background_directory_sync(self: &Arc<Self>, wxid: String) {
        let bridge = Arc::clone(self);
        tokio::spawn(async move {
            sync_directory_task_with_webui(
                &bridge.wx,
                &bridge.store,
                &wxid,
                bridge.webui_state.as_ref(),
            )
            .await;
            // Startup WeChat session restore runs before User MTProto connects (~5s later).
            // Wait briefly for User MTProto readiness so startup title/avatar sync and raw-wxid
            // self-healing actually execute instead of silently skipping on `!is_authorized()`.
            if let Some(ref user_mtp) = bridge.user_mtproto {
                for _ in 0..40 {
                    if user_mtp.is_authorized().await {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
            bridge.sync_bound_group_titles_after_directory_sync().await;
        });
    }

    pub(crate) async fn sync_bound_group_titles_after_directory_sync(&self) {
        // Sync Telegram bound group titles/avatars after directory sync (`v6` `syncWechat` parity),
        // and always self-heal placeholder raw-wxid titles (e.g. `12345@chatroom`) even when `sync_wechat` is off.
        let sync_wechat = self.runtime_cfg.read().await.sync_wechat;
        if !self.cfg.auto_sync_group_meta {
            return;
        }
        let Ok(bindings) = self.store.list_bindings().await else {
            return;
        };
        for b in bindings {
            if !b.enabled || b.tg_chat_id >= 0 {
                continue;
            }
            let has_raw_title = b.title.trim().is_empty()
                || b.title == b.wxid
                || is_likely_raw_wxid(&b.title);
            if !sync_wechat && !has_raw_title {
                continue;
            }
            let (new_title, avatar_url) = if has_raw_title {
                self.resolve_fresh_conversation_meta(&b.wxid, b.is_room)
                    .await
            } else {
                self.conversation_meta(&b.wxid, b.is_room).await
            };
            if !new_title.trim().is_empty()
                && new_title != b.wxid
                && !is_likely_raw_wxid(&new_title)
            {
                let _ = self
                    .sync_telegram_binding_metadata(&b, &new_title, &avatar_url, false)
                    .await;
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
    }

    pub async fn periodic_directory_sync(&self) {
        if let Some(wxid) = self.active_wxid().await {
            sync_directory_task_with_webui(&self.wx, &self.store, &wxid, self.webui_state.as_ref())
                .await;
            // Opportunistically heal any placeholder raw-wxid group titles (zero overhead when none exist).
            if self.cfg.auto_sync_group_meta
                && let Ok(bindings) = self.store.list_bindings().await
            {
                for b in bindings {
                    if !b.enabled || b.tg_chat_id >= 0 {
                        continue;
                    }
                    let has_raw_title = b.title.trim().is_empty()
                        || b.title == b.wxid
                        || is_likely_raw_wxid(&b.title);
                    if !has_raw_title {
                        continue;
                    }
                    let (new_title, avatar_url) = self
                        .resolve_fresh_conversation_meta(&b.wxid, b.is_room)
                        .await;
                    if !new_title.trim().is_empty()
                        && new_title != b.wxid
                        && !is_likely_raw_wxid(&new_title)
                    {
                        let _ = self
                            .sync_telegram_binding_metadata(&b, &new_title, &avatar_url, false)
                            .await;
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                }
            }
        }
    }

    /// Confirms `TwiceAutoAuth` truly restored a live WeChat session by checking BOTH outer
    /// envelope (`Code == 0 && Success == true`), inner `Data.BaseResponse.ret == 0`, AND a
    /// follow-up `HeartBeat` probe (`v6:wx2tg-puppet:recoverLogin` / `inspectSession` parity).
    pub(super) async fn verify_reauth_live(
        &self,
        wxid: &str,
        reauth: &wechat_pad::ApiResponse<serde_json::Value>,
    ) -> bool {
        if reauth.code != 0 || !reauth.success {
            return false;
        }
        if let Some(ret) = reauth
            .data
            .as_ref()
            .and_then(|d| d.get("BaseResponse").or_else(|| d.get("baseResponse")))
            .and_then(|b| b.get("ret").or_else(|| b.get("Ret")))
            .and_then(|v| v.as_i64())
            && ret != 0
        {
            return false;
        }
        self.wx.heartbeat_alive(wxid).await.unwrap_or(false)
    }

    pub(super) async fn handle_wechat_session_loss(self: &Arc<Self>, wxid: &str, reason: &str) {
        let Ok(_recovery_guard) = self.recovery_lock.try_lock() else {
            return;
        };
        let now_ts = Utc::now().timestamp();
        if self
            .recovery_backoff_until
            .load(std::sync::atomic::Ordering::Relaxed)
            > now_ts
        {
            return;
        }
        self.recovery_backoff_until
            .store(now_ts + 60, std::sync::atomic::Ordering::Relaxed);
        warn!(%wxid, %reason, "WeChat session loss detected, attempting TwiceAutoAuth recovery");
        let confirmed_expired = match self.wx.twice_auto_auth(wxid).await {
            Ok(result) if self.verify_reauth_live(wxid, &result).await => {
                self.hb_failures
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.sync_failures
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.offline_alerted
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                crate::notify::wechat_online(true);
                info!(%wxid, "WeChat session recovered via TwiceAutoAuth");
                return;
            }
            Ok(result) => {
                // Only treat as confirmed expired from explicit upstream auth error codes/messages,
                // never from our own internal `reason` string (`v6` parity).
                matches!(result.code, -13 | -100)
                    || result.message.contains("退出")
                    || result.message.contains("下线")
                    || result.message.contains("重新登录")
                    || result.message.contains("未登录")
            }
            Err(_) => false,
        };
        if confirmed_expired {
            let mut active = self.active_wxid.write().await;
            if active.as_deref() == Some(wxid) {
                *active = None;
            }
        }
        crate::notify::wechat_online(false);
        if let Some(ref wui) = self.webui_state {
            wui.publish_event(WebUiEvent::StatusChanged {
                wechat_logged_in: false,
            });
        }
        let owner = self.owner_id();
        if !self
            .offline_alerted
            .swap(true, std::sync::atomic::Ordering::Relaxed)
            && self.is_telegram_ready()
            && owner != 0
        {
            let en = self.is_en().await;
            let alert_text = if en {
                format!(
                    "⚠️ <b>WeChat connection lost</b>\nReason: <code>{}</code>\n\nSend /relogin to try automatic recovery, or /login to scan a new QR code.",
                    escape_html(reason)
                )
            } else {
                format!(
                    "⚠️ <b>微信连接已断开</b>\n原因：<code>{}</code>\n\n请发送 /relogin 尝试自动恢复，或发送 /login 重新扫码登录。",
                    escape_html(reason)
                )
            };
            let _ = self
                .tg
                .send_message(owner, &alert_text, &SendOptions::default())
                .await;
            if confirmed_expired {
                let _ = self.start_qr_login(owner).await;
            }
        }
    }

    pub async fn wechat_heartbeat_tick(self: &Arc<Self>) {
        let Some(wxid) = self.active_wxid().await else {
            // Automatic background recovery for temporary boot wx2tg-server outages and
            // phone-confirmed `LoginAwaken` sessions (`v6` parity).
            if self
                .store
                .get_kv("wx-signed-out")
                .await
                .ok()
                .flatten()
                .as_deref()
                == Some("1")
            {
                return;
            }
            let now_ts = Utc::now().timestamp();
            if self
                .recovery_backoff_until
                .load(std::sync::atomic::Ordering::Relaxed)
                > now_ts
            {
                return;
            }
            let Ok(_guard) = self.recovery_lock.try_lock() else {
                return;
            };
            let candidate = match self.store.get_session().await.ok().flatten() {
                Some(s) => Some(s),
                None => {
                    let discovered = match self.cfg.wx_wxid.clone() {
                        Some(w) => Some(w),
                        None => self.store.discover_legacy_v6_wxid().await.ok().flatten(),
                    };
                    discovered.map(|wxid| AccountSession {
                        wxid,
                        nickname: String::new(),
                        device_type: self.cfg.wx_device_type.clone(),
                        device_id: self.cfg.wx_device_id.clone().unwrap_or_default(),
                        device_name: self.cfg.wx_device_name.clone().unwrap_or_default(),
                        updated_at: now_ts,
                    })
                }
            };
            let Some(mut session) = candidate else {
                return;
            };
            self.recovery_backoff_until
                .store(now_ts + 60, std::sync::atomic::Ordering::Relaxed);
            let alive = match self.wx.heartbeat_alive(&session.wxid).await {
                Ok(true) => true,
                Ok(false) => match self.wx.twice_auto_auth(&session.wxid).await {
                    Ok(r) => self.verify_reauth_live(&session.wxid, &r).await,
                    Err(_) => false,
                },
                Err(_) => false,
            };
            if alive {
                if let Ok(Some(owner)) = self.store.get_kv("account-owner").await
                    && !owner.is_empty()
                    && owner != session.wxid
                {
                    return;
                }
                if let Ok(Some((dev_id, dev_name))) = self.wx.get_cache_info(&session.wxid).await {
                    if !dev_id.is_empty() {
                        session.device_id = dev_id;
                    }
                    if !dev_name.is_empty() {
                        session.device_name = dev_name;
                    }
                }
                if session.nickname.trim().is_empty()
                    && let Ok(Some(nick)) = self.wx.get_self_nickname(&session.wxid).await
                {
                    session.nickname = nick;
                }
                session.updated_at = now_ts;
                let _ = self.store.set_kv("account-owner", &session.wxid).await;
                let _ = self.store.save_session(&session).await;
                *self.active_wxid.write().await = Some(session.wxid.clone());
                self.wechat_connected_at
                    .store(now_ts, std::sync::atomic::Ordering::Relaxed);
                self.hb_failures
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.sync_failures
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.offline_alerted
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                crate::notify::wechat_online(true);
                if let Some(ref wui) = self.webui_state {
                    wui.publish_event(WebUiEvent::StatusChanged {
                        wechat_logged_in: true,
                    });
                }
                let _ = self.wx.enable_auto_heartbeat(&session.wxid).await;
                info!(wxid = %session.wxid, "WeChat session auto-recovered in background watchdog");
                let owner = self.owner_id();
                if self.is_telegram_ready() && owner != 0 {
                    let en = self.runtime_cfg.read().await.language.starts_with("en");
                    let _ = self
                        .tg
                        .send_message(
                            owner,
                            if en {
                                "🟢 <b>WeChat reconnected automatically</b>"
                            } else {
                                "🟢 <b>微信会话已自动恢复上线</b>"
                            },
                            &SendOptions::default(),
                        )
                        .await;
                }
                self.spawn_background_directory_sync(session.wxid);
            }
            return;
        };
        match self.wx.heartbeat_alive(&wxid).await {
            Ok(true) => {
                self.hb_failures
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.offline_alerted
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                crate::notify::wechat_online(true);
            }
            Ok(false) => {
                let n = self
                    .hb_failures
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1;
                if n >= 3 {
                    let reason = if self.is_en().await {
                        "Heartbeat check failed; session expired"
                    } else {
                        "心跳检测失败，会话已失效"
                    };
                    self.handle_wechat_session_loss(&wxid, reason).await;
                }
            }
            Err(err) => {
                let n = self
                    .hb_failures
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1;
                warn!(%err, failures = n, "WeChat heartbeat HTTP check failed");
                if n >= 5 {
                    let reason = if self.is_en().await {
                        "Consecutive heartbeat requests timed out or server unreachable"
                    } else {
                        "连续心跳请求超时或服务端不可达"
                    };
                    self.handle_wechat_session_loss(&wxid, reason).await;
                }
            }
        }
    }

    pub(crate) async fn send_wechat_login_ready_card(&self, notify_chat_id: i64) {
        let (en, rt_mode) = {
            let cfg = self.runtime_cfg.read().await;
            (cfg.language.starts_with("en"), cfg.forum_topics_mode.clone())
        };
        let mode = self.cfg.forum_mode(&rt_mode);
        let mode_label = match (mode.as_str(), en) {
            ("off", true) => "Groups",
            ("off", false) => "独立群模式",
            ("official_only", true) => "Official Topics",
            ("official_only", false) => "仅公众号话题",
            ("categorized", true) => "3 Forums",
            ("categorized", false) => "分类 3 群",
            (_, true) => "1 Forum",
            (_, false) => "单一总群",
        };
        let ready_html = if en {
            format!(
                "<b>WeChat Connected!</b>\nChat layout: <b>{}</b>",
                escape_html(mode_label)
            )
        } else {
            format!(
                "<b>微信客户端登录成功！</b>\n当前收纳模式：<b>{}</b>",
                escape_html(mode_label)
            )
        };
        let ready_kb = InlineKeyboardMarkup::single_row(vec![
            InlineButton::callback(
                if en { "Settings" } else { "设置" },
                "ob:open:settings",
            ),
            InlineButton::callback(
                if en { "Topic Mode" } else { "话题模式" },
                "ob:open:forum",
            ),
            InlineButton::callback(
                if en { "Blacklist" } else { "黑名单" },
                "ob:open:blacklist",
            ),
        ]);
        let compat = self.is_compat_mode(notify_chat_id).await;
        if self
            .tg
            .deliver_rich_card_ref(
                notify_chat_id,
                &ready_html,
                None,
                None,
                None,
                &SendOptions {
                    reply_markup: Some(ready_kb),
                    ..Default::default()
                },
                compat,
            )
            .await
            .is_err()
        {
            let _ = self
                .tg
                .send_message(
                    notify_chat_id,
                    if en {
                        "WeChat client login successful!"
                    } else {
                        "微信客户端登录成功！"
                    },
                    &SendOptions::default(),
                )
                .await;
        }
    }

}

#[cfg(test)]
pub(super) async fn sync_directory_task(
    wx: &WechatPadClient,
    store: &Arc<dyn BridgeStore>,
    wxid: &str,
) {
    sync_directory_task_with_webui(wx, store, wxid, None).await;
}

pub(super) async fn sync_directory_task_with_webui(
    wx: &WechatPadClient,
    store: &Arc<dyn BridgeStore>,
    wxid: &str,
    webui: Option<&Arc<WebUiState>>,
) {
    let mut wx_seq = 0i64;
    let mut room_seq = 0i64;
    let mut authoritative_contacts: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let mut fetched_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut completed_full_contact_list = false;
    for page in 0..500 {
        let Ok(resp) = wx.get_contact_list(wxid, wx_seq, room_seq).await else {
            break;
        };
        if resp.code != 0 || !resp.success {
            break;
        }
        let Some(data) = resp.data else { break };
        let ids: Vec<String> = data
            .get("ContactUsernameList")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        if ids.is_empty() {
            if !authoritative_contacts.is_empty() {
                completed_full_contact_list = true;
            }
            break;
        }
        for id in &ids {
            fetched_ids.insert(id.clone());
            if !id.ends_with("@chatroom") && !id.ends_with("@im.chatroom") {
                authoritative_contacts.insert(id.clone());
            }
        }
        let mut page_updated = false;
        for chunk in ids.chunks(20) {
            if let Ok((contacts, rooms, official_exts)) =
                wx.get_contact_details_with_ext(wxid, chunk).await
            {
                if !contacts.is_empty() && store.upsert_contacts_batch(&contacts).await.is_ok() {
                    page_updated = true;
                }
                if !rooms.is_empty() && store.upsert_rooms_batch(&rooms).await.is_ok() {
                    page_updated = true;
                }
                for (official_wxid, ext) in official_exts {
                    if let Some(st) = ext.service_type {
                        let _ = store
                            .set_app_setting(
                                &format!("official-service-type:{official_wxid}"),
                                &st.to_string(),
                            )
                            .await;
                    }
                    if let Some(menu) = ext.menu_json {
                        let _ = store
                            .set_app_setting(&format!("official-menu:{official_wxid}"), &menu)
                            .await;
                    }
                }
            }
        }
        if page_updated && let Some(wui) = webui {
            wui.publish_event(WebUiEvent::Contacts);
        }
        let next_wx = data
            .get("CurrentWxcontactSeq")
            .and_then(|v| v.as_i64())
            .unwrap_or(wx_seq);
        let next_room = data
            .get("CurrentChatRoomContactSeq")
            .and_then(|v| v.as_i64())
            .unwrap_or(room_seq);
        let cont = data
            .get("CountinueFlag")
            .or_else(|| data.get("ContinueFlag"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        debug!(
            page,
            count = ids.len(),
            next_wx,
            next_room,
            cont,
            "contact sync batch done"
        );
        if cont == 0 || (next_wx == wx_seq && next_room == room_seq) {
            completed_full_contact_list = !authoritative_contacts.is_empty();
            break;
        }
        wx_seq = next_wx;
        room_seq = next_room;
    }
    // Merge bound contacts/rooms AND active inbox conversations (e.g. unsaved WeChat groups
    // in standalone WebUI mode or @openim enterprise chats) that do not appear in GetContactList.
    let mut extra_ids = Vec::new();
    let mut extra_seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Ok(bindings) = store.list_bindings().await {
        for b in &bindings {
            let id = b.wxid.trim();
            if id.is_empty() || id == "app" {
                continue;
            }
            if !b.is_room && !id.ends_with("@chatroom") && !id.ends_with("@im.chatroom") {
                authoritative_contacts.insert(id.to_string());
            }
            if !fetched_ids.contains(id) && extra_seen.insert(id.to_string()) {
                extra_ids.push(id.to_string());
            }
        }
    }
    if let Ok(convs) = store.list_inbox_conversations(None, 5000).await {
        for c in &convs {
            let id = c.wxid.trim();
            if id.is_empty() || id == "app" || id == "filehelper" {
                continue;
            }
            let is_room = id.ends_with("@chatroom") || id.ends_with("@im.chatroom");
            let is_special_dm = id.ends_with("@openim") || id.starts_with("gh_");
            if !is_room && !is_special_dm {
                continue;
            }
            if is_special_dm {
                authoritative_contacts.insert(id.to_string());
            }
            if !fetched_ids.contains(id) && extra_seen.insert(id.to_string()) {
                extra_ids.push(id.to_string());
            }
        }
    }
    let mut extra_updated = false;
    for chunk in extra_ids.chunks(20) {
        if let Ok((contacts, rooms, official_exts)) =
            wx.get_contact_details_with_ext(wxid, chunk).await
        {
            if !contacts.is_empty() && store.upsert_contacts_batch(&contacts).await.is_ok() {
                extra_updated = true;
            }
            if !rooms.is_empty() && store.upsert_rooms_batch(&rooms).await.is_ok() {
                extra_updated = true;
            }
            for (official_wxid, ext) in official_exts {
                if let Some(st) = ext.service_type {
                    let _ = store
                        .set_app_setting(
                            &format!("official-service-type:{official_wxid}"),
                            &st.to_string(),
                        )
                        .await;
                }
                if let Some(menu) = ext.menu_json {
                    let _ = store
                        .set_app_setting(&format!("official-menu:{official_wxid}"), &menu)
                        .await;
                }
            }
        }
    }
    if extra_updated && let Some(wui) = webui {
        wui.publish_event(WebUiEvent::Contacts);
    }
    // Prune non-friend / stale contact rows (e.g. non-friend group members previously seeded
    // into `contacts`) once we have a complete authoritative `GetContactList` snapshot.
    if completed_full_contact_list
        && !authoritative_contacts.is_empty()
        && let Ok(stored) = store.list_contacts(None, 50_000).await
    {
        let mut pruned = 0usize;
        for c in stored {
            if !authoritative_contacts.contains(&c.wxid)
                && store.delete_contact(&c.wxid).await.unwrap_or(false)
            {
                pruned += 1;
            }
        }
        if pruned > 0 {
            info!(
                pruned,
                kept = authoritative_contacts.len(),
                "pruned non-friend/stale entries from contacts table during directory sync"
            );
        }
    }
    // Sync members for all known rooms (both bound and unbound) into `room_members` ONLY.
    // Never insert non-friend group members into `contacts`, otherwise `/user`, `/contacts`,
    // `/creategroup`, `/invite`, and the WebUI address book are polluted with group strangers.
    let mut room_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Ok(bindings) = store.list_bindings().await {
        for b in bindings {
            if b.is_room && (b.wxid.ends_with("@chatroom") || b.wxid.ends_with("@im.chatroom")) {
                room_ids.insert(b.wxid);
            }
        }
    }
    if let Ok(rooms) = store.list_rooms(None, 2000).await {
        for r in rooms {
            if r.chatroom_id.ends_with("@chatroom") || r.chatroom_id.ends_with("@im.chatroom") {
                room_ids.insert(r.chatroom_id);
            }
        }
    }
    let mut synced_members = false;
    for rid in room_ids {
        if let Ok((members, _avatars)) = wx.get_chatroom_members_with_avatars(wxid, &rid).await
            && !members.is_empty()
            && store.upsert_room_members(&members).await.is_ok()
        {
            synced_members = true;
        }
    }
    if synced_members && let Some(wui) = webui {
        wui.publish_event(WebUiEvent::Contacts);
    }
    debug!(%wxid, "contact/room/member directory sync finished");
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn directory_sync_prunes_non_friend_group_members_and_never_seeds_them_into_contacts() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16384];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let body_json = if first_line.contains("/Friend/GetContractList") {
                        serde_json::json!({
                            "Code": 0,
                            "Success": true,
                            "Message": "ok",
                            "Data": {
                                "ContactUsernameList": ["wxid_friend1", "1001@chatroom"],
                                "CurrentWxcontactSeq": 1,
                                "CurrentChatRoomContactSeq": 1,
                                "CountinueFlag": 0
                            }
                        })
                    } else if first_line.contains("/Friend/GetContractDetail") {
                        let req_body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                        let mut list = Vec::new();
                        if req_body.contains("wxid_friend1") {
                            list.push(serde_json::json!({
                                "UserName": { "string": "wxid_friend1" },
                                "NickName": { "string": "真实好友" },
                                "Remark": { "string": "" },
                                "VerifyFlag": 0
                            }));
                        }
                        if req_body.contains("1001@chatroom") {
                            list.push(serde_json::json!({
                                "UserName": { "string": "1001@chatroom" },
                                "NickName": { "string": "测试群" },
                                "Remark": { "string": "" },
                                "VerifyFlag": 0
                            }));
                        }
                        if req_body.contains("259849@openim") {
                            list.push(serde_json::json!({
                                "UserName": { "string": "259849@openim" },
                                "NickName": { "string": "企微绑定好友" },
                                "Remark": { "string": "" },
                                "VerifyFlag": 0
                            }));
                        }
                        serde_json::json!({
                            "Code": 0,
                            "Success": true,
                            "Message": "ok",
                            "Data": { "ContactList": list }
                        })
                    } else if first_line.contains("/Group/GetChatRoomMemberDetail") {
                        serde_json::json!({
                            "Code": 0,
                            "Success": true,
                            "Message": "ok",
                            "Data": {
                                "NewChatroomData": {
                                    "ChatRoomMember": [
                                        {
                                            "UserName": "wxid_friend1",
                                            "NickName": "真实好友",
                                            "DisplayName": ""
                                        },
                                        {
                                            "UserName": "wxid_stranger_member",
                                            "NickName": "群里陌生人",
                                            "DisplayName": "陌生群友"
                                        }
                                    ]
                                }
                            }
                        })
                    } else {
                        serde_json::json!({ "Code": 0, "Success": true, "Data": {} })
                    };
                    let body = body_json.to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });

        let store: Arc<dyn BridgeStore> = bridge_storage::connect("sqlite::memory:").await.unwrap();
        // Pre-populate a previously polluted non-friend group member and a bound @openim DM contact.
        store
            .upsert_contact(&Contact {
                wxid: "wxid_old_stranger".into(),
                nickname: "旧群陌生人".into(),
                remark: String::new(),
                alias: String::new(),
                avatar_url: String::new(),
                verify_flag: Some(0),
                kind: ContactKind::Personal,
                updated_at: 1,
            })
            .await
            .unwrap();
        store
            .upsert_binding(&Binding {
                wxid: "259849@openim".into(),
                tg_chat_id: -1001,
                tg_topic_id: None,
                title: "企微绑定好友".into(),
                is_room: false,
                enabled: true,
                forward_others: false,
                avatar_hash: String::new(),
                updated_at: 1,
            })
            .await
            .unwrap();

        let wx = WechatPadClient::new(format!("http://{addr}"), None).unwrap();
        sync_directory_task(&wx, &store, "wxid_self").await;
        server.abort();

        let contacts = store.list_contacts(None, 100).await.unwrap();
        let contact_ids: std::collections::HashSet<String> =
            contacts.into_iter().map(|c| c.wxid).collect();
        assert!(contact_ids.contains("wxid_friend1"));
        assert!(contact_ids.contains("259849@openim"));
        assert!(
            !contact_ids.contains("wxid_stranger_member"),
            "non-friend group members must never be seeded into contacts"
        );
        assert!(
            !contact_ids.contains("wxid_old_stranger"),
            "previously polluted non-friend group members must be pruned on full sync"
        );

        let members = store.list_room_members("1001@chatroom").await.unwrap();
        assert!(
            members.iter().any(|m| m.wxid == "wxid_stranger_member"),
            "group members must still be persisted in room_members"
        );
    }
}


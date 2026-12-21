use super::*;
use bridge_webui::{WechatAuthPort, WechatAuthStatus};

pub(crate) const SUPPORTED_DEVICE_TYPES: &[&str] = &["ipad", "mac", "win", "car", "pad", "ipadX"];

pub(crate) fn normalize_device_type(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    SUPPORTED_DEVICE_TYPES
        .iter()
        .copied()
        .find(|cand| cand.eq_ignore_ascii_case(trimmed))
}

#[derive(Debug, Clone)]
pub(crate) struct WebuiQrAuthState {
    pub(crate) state: String,
    pub(crate) uuid: Option<String>,
    pub(crate) device_type: String,
    pub(crate) qr_data_url: Option<String>,
    pub(crate) expires_at: Option<i64>,
    pub(crate) message: Option<String>,
    pub(crate) cancel_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl Default for WebuiQrAuthState {
    fn default() -> Self {
        Self {
            state: "idle".into(),
            uuid: None,
            device_type: "ipad".into(),
            qr_data_url: None,
            expires_at: None,
            message: None,
            cancel_flag: None,
        }
    }
}

pub(crate) fn render_qr_bytes(qr: &wechat_pad::QrLoginInfo) -> Result<Vec<u8>> {
    if let Some(inner_link) = extract_qr_link(&qr.qr_url) {
        render_qr_png(&inner_link)
    } else if !qr.qr_base64.is_empty() {
        let clean = qr.qr_base64.split(',').next_back().unwrap_or(&qr.qr_base64);
        B64.decode(clean).map_err(Into::into)
    } else if !qr.qr_url.is_empty() {
        render_qr_png(&qr.qr_url)
    } else {
        anyhow::bail!("wx2tg-server returned empty QR code")
    }
}

impl Bridge {
    pub(crate) async fn effective_device_type(&self) -> String {
        self.effective_device_type.read().await.clone()
    }

    pub(crate) async fn persist_device_type(&self, device_type: &str) {
        *self.effective_device_type.write().await = device_type.to_string();
        let _ = self.store.set_kv("v6-device-type", device_type).await;
        if let Ok(mut env) = bridge_webui::v6_environment(self.store.as_ref()).await {
            env.insert("DEVICE_TYPE".into(), device_type.to_string());
            if let Ok(raw) = serde_json::to_string(&env) {
                let _ = self.store.set_app_setting("v6-env", &raw).await;
            }
        }
    }

    pub(crate) async fn resolve_stable_device_identity_for(
        &self,
        device_type: &str,
    ) -> (String, String) {
        if (self.cfg.wx_device_id.is_some() || self.cfg.wx_device_name.is_some())
            && self.cfg.wx_device_type.eq_ignore_ascii_case(device_type)
        {
            return (
                self.cfg.wx_device_id.clone().unwrap_or_default(),
                self.cfg.wx_device_name.clone().unwrap_or_default(),
            );
        }
        if let Ok(Some(saved)) = self.store.get_session().await
            && saved.device_type.eq_ignore_ascii_case(device_type)
            && (!saved.device_id.is_empty() || !saved.device_name.is_empty())
        {
            return (saved.device_id, saved.device_name);
        }
        let kv_type = self
            .store
            .get_kv("v6-device-type")
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        if !kv_type.trim().is_empty() && !kv_type.trim().eq_ignore_ascii_case(device_type) {
            return (String::new(), String::new());
        }
        let kv_id = self
            .store
            .get_kv("v6-device-id")
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let kv_name = self
            .store
            .get_kv("v6-device-name")
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        (kv_id, kv_name)
    }

    pub(crate) fn publish_wechat_auth_event(&self) {
        if let Some(ref wui) = self.webui_state {
            wui.publish_event(WebUiEvent::WechatAuth);
        }
    }

    pub(crate) async fn build_wechat_auth_status(&self) -> WechatAuthStatus {
        let active_wxid = self.active_wxid().await;
        let session = self.store.get_session().await.ok().flatten();
        let has_saved_session = session.is_some()
            || self.cfg.wx_wxid.is_some()
            || self
                .store
                .discover_legacy_v6_wxid()
                .await
                .ok()
                .flatten()
                .is_some();
        let online = active_wxid.is_some();
        let effective_dt = self.effective_device_type().await;
        let qr = self.webui_qr_auth.lock().await.clone();

        let (state, qr_data_url, expires_at, message) = if online {
            ("logged_in".to_string(), None, None, None)
        } else {
            (
                qr.state.clone(),
                qr.qr_data_url.clone(),
                qr.expires_at,
                qr.message.clone(),
            )
        };
        let wxid = active_wxid.or_else(|| session.as_ref().map(|s| s.wxid.clone()));
        let nickname = session
            .as_ref()
            .map(|s| s.nickname.trim().to_string())
            .filter(|s| !s.is_empty());
        let device_type = if !online && !qr.device_type.is_empty() && qr.state != "idle" {
            qr.device_type
        } else if let Some(s) = session.as_ref().filter(|s| !s.device_type.trim().is_empty()) {
            s.device_type.clone()
        } else {
            effective_dt
        };
        let device_name = session
            .as_ref()
            .map(|s| s.device_name.trim().to_string())
            .filter(|s| !s.is_empty());

        WechatAuthStatus {
            online,
            wxid,
            nickname,
            device_type,
            device_name,
            supported_device_types: SUPPORTED_DEVICE_TYPES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            has_saved_session,
            state,
            qr_data_url,
            expires_at,
            message,
        }
    }

    pub(crate) async fn start_webui_qr_login(
        self: &Arc<Self>,
        requested_device_type: Option<String>,
        force: bool,
    ) -> Result<WechatAuthStatus> {
        if self.active_wxid().await.is_some() && !force {
            return Ok(self.build_wechat_auth_status().await);
        }

        let en = self.is_en().await;
        let target_dt = match requested_device_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => normalize_device_type(raw)
                .ok_or_else(|| {
                    if en {
                        anyhow::anyhow!("Unsupported login protocol: {raw}")
                    } else {
                        anyhow::anyhow!("不支持的登录协议: {raw}")
                    }
                })?
                .to_string(),
            None => self.effective_device_type().await,
        };

        // Single-flight dedup: reuse active unexpired QR when same protocol and !force.
        if !force {
            let guard = self.webui_qr_auth.lock().await;
            let now = Utc::now().timestamp();
            if matches!(guard.state.as_str(), "qr_ready" | "scanned")
                && guard.device_type.eq_ignore_ascii_case(&target_dt)
                && guard.expires_at.is_some_and(|exp| exp > now + 10)
                && guard.qr_data_url.is_some()
            {
                drop(guard);
                return Ok(self.build_wechat_auth_status().await);
            }
        }

        self.persist_device_type(&target_dt).await;
        self.cancel_all_qr_logins().await;

        let (device_id, device_name) = self.resolve_stable_device_identity_for(&target_dt).await;
        let qr = self.wx.get_qr(&target_dt, &device_id, &device_name).await?;
        let png = render_qr_bytes(&qr)?;
        let data_url = format!("data:image/png;base64,{}", B64.encode(&png));
        let expires_at = Utc::now().timestamp() + 240;
        let cancel_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let uuid = qr.uuid.clone();

        {
            let mut st = self.webui_qr_auth.lock().await;
            *st = WebuiQrAuthState {
                state: "qr_ready".into(),
                uuid: Some(uuid.clone()),
                device_type: target_dt.clone(),
                qr_data_url: Some(data_url),
                expires_at: Some(expires_at),
                message: Some(
                    if en {
                        "Please scan the QR code with WeChat on your phone to log in"
                    } else {
                        "请使用手机微信扫描二维码登录"
                    }
                    .into(),
                ),
                cancel_flag: Some(Arc::clone(&cancel_flag)),
            };
        }
        self.publish_wechat_auth_event();

        let bridge = Arc::clone(self);
        tokio::spawn(async move {
            bridge
                .poll_webui_qr_login_loop(
                    uuid,
                    target_dt,
                    device_id,
                    device_name,
                    Arc::clone(&cancel_flag),
                )
                .await;
        });

        Ok(self.build_wechat_auth_status().await)
    }

    pub(crate) async fn cancel_all_qr_logins(&self) {
        self.cancel_active_qr_login().await;
        let en = self.is_en().await;
        let mut st = self.webui_qr_auth.lock().await;
        if let Some(flag) = st.cancel_flag.take() {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        if matches!(st.state.as_str(), "qr_ready" | "scanned") {
            st.state = "cancelled".into();
            st.qr_data_url = None;
            st.expires_at = None;
            st.message = Some(
                if en {
                    "QR login cancelled"
                } else {
                    "已取消扫码登录"
                }
                .into(),
            );
        }
        drop(st);
        self.publish_wechat_auth_event();
    }

    async fn poll_webui_qr_login_loop(
        self: &Arc<Self>,
        mut uuid: String,
        device_type: String,
        device_id: String,
        device_name: String,
        cancel_flag: Arc<std::sync::atomic::AtomicBool>,
    ) {
        let mut refreshes = 0u8;
        let mut qr_issued_at = std::time::Instant::now();
        let mut scanned_notified = false;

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
                let Ok(resp) = self.wx.check_qr(&uuid).await else {
                    continue;
                };
                if !resp.success || resp.code != 0 {
                    if resp.message.contains("验证码") || resp.message.contains("风控") {
                        let en = self.is_en().await;
                        let mut st = self.webui_qr_auth.lock().await;
                        if st
                            .cancel_flag
                            .as_ref()
                            .is_some_and(|f| Arc::ptr_eq(f, &cancel_flag))
                        {
                            st.state = "error".into();
                            st.qr_data_url = None;
                            st.expires_at = None;
                            st.cancel_flag = None;
                            st.message = Some(
                                if en {
                                    "WeChat risk control triggered. Try switching to the ipadX protocol or configuring a local WeChat proxy, then scan again."
                                } else {
                                    "触发微信风控校验，请尝试切换 ipadX 协议或配置常用地微信代理后重新扫码。"
                                }
                                .into(),
                            );
                        }
                        drop(st);
                        self.publish_wechat_auth_event();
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
                        match self
                            .finalize_wechat_login(
                                wxid,
                                nickname,
                                &device_type,
                                &device_id,
                                &device_name,
                            )
                            .await
                        {
                            Ok(()) => {
                                let en = self.is_en().await;
                                let mut st = self.webui_qr_auth.lock().await;
                                if st
                                    .cancel_flag
                                    .as_ref()
                                    .is_some_and(|f| Arc::ptr_eq(f, &cancel_flag))
                                {
                                    st.state = "logged_in".into();
                                    st.qr_data_url = None;
                                    st.expires_at = None;
                                    st.cancel_flag = None;
                                    st.message = Some(
                                        if en {
                                            "WeChat logged in successfully, syncing contacts..."
                                        } else {
                                            "微信登录成功，正在同步联系人…"
                                        }
                                        .into(),
                                    );
                                }
                                drop(st);
                                self.publish_wechat_auth_event();
                                return;
                            }
                            Err(err) => {
                                let mut st = self.webui_qr_auth.lock().await;
                                if st
                                    .cancel_flag
                                    .as_ref()
                                    .is_some_and(|f| Arc::ptr_eq(f, &cancel_flag))
                                {
                                    st.state = "error".into();
                                    st.qr_data_url = None;
                                    st.expires_at = None;
                                    st.cancel_flag = None;
                                    st.message = Some(err.to_string());
                                }
                                drop(st);
                                self.publish_wechat_auth_event();
                                return;
                            }
                        }
                    } else if status == 1 && !scanned_notified {
                        scanned_notified = true;
                        let en = self.is_en().await;
                        let scan_nick = data
                            .get("nickName")
                            .or_else(|| data.get("NickName"))
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        let msg = match scan_nick {
                            Some(n) if en => {
                                format!("QR scanned ({n}). Please confirm login in WeChat on your phone.")
                            }
                            Some(n) => format!("已扫码（{n}），请在手机微信上点击确认登录"),
                            None if en => {
                                "QR scanned. Please confirm login in WeChat on your phone."
                                    .to_string()
                            }
                            None => "已扫码，请在手机微信上点击确认登录".to_string(),
                        };
                        let mut st = self.webui_qr_auth.lock().await;
                        if st
                            .cancel_flag
                            .as_ref()
                            .is_some_and(|f| Arc::ptr_eq(f, &cancel_flag))
                        {
                            st.state = "scanned".into();
                            st.message = Some(msg);
                        }
                        drop(st);
                        self.publish_wechat_auth_event();
                    } else if status == 4 {
                        let en = self.is_en().await;
                        let mut st = self.webui_qr_auth.lock().await;
                        if st
                            .cancel_flag
                            .as_ref()
                            .is_some_and(|f| Arc::ptr_eq(f, &cancel_flag))
                        {
                            st.state = "cancelled".into();
                            st.qr_data_url = None;
                            st.expires_at = None;
                            st.cancel_flag = None;
                            st.message = Some(
                                if en {
                                    "Login cancelled on phone. Click Refresh to scan again."
                                } else {
                                    "已在手机端取消登录，可点击刷新重新扫码"
                                }
                                .into(),
                            );
                        }
                        drop(st);
                        self.publish_wechat_auth_event();
                        return;
                    } else if status == 3 {
                        need_refresh = true;
                    }
                }
            }
            if need_refresh {
                if refreshes < 3
                    && let Ok(next_qr) = self
                        .wx
                        .get_qr(&device_type, &device_id, &device_name)
                        .await
                    && let Ok(next_png) = render_qr_bytes(&next_qr)
                {
                    refreshes += 1;
                    scanned_notified = false;
                    uuid = next_qr.uuid;
                    qr_issued_at = std::time::Instant::now();
                    let next_data_url = format!("data:image/png;base64,{}", B64.encode(&next_png));
                    let next_exp = Utc::now().timestamp() + 240;
                    let en = self.is_en().await;
                    let mut st = self.webui_qr_auth.lock().await;
                    if st
                        .cancel_flag
                        .as_ref()
                        .is_some_and(|f| Arc::ptr_eq(f, &cancel_flag))
                    {
                        st.state = "qr_ready".into();
                        st.uuid = Some(uuid.clone());
                        st.qr_data_url = Some(next_data_url);
                        st.expires_at = Some(next_exp);
                        st.message = Some(
                            if en {
                                "QR code refreshed automatically. Please scan with WeChat on your phone."
                            } else {
                                "二维码已自动刷新，请使用手机微信扫码"
                            }
                            .into(),
                        );
                    }
                    drop(st);
                    self.publish_wechat_auth_event();
                    continue;
                }
                let en = self.is_en().await;
                let mut st = self.webui_qr_auth.lock().await;
                if st
                    .cancel_flag
                    .as_ref()
                    .is_some_and(|f| Arc::ptr_eq(f, &cancel_flag))
                {
                    st.state = "expired".into();
                    st.qr_data_url = None;
                    st.expires_at = None;
                    st.cancel_flag = None;
                    st.message = Some(
                        if en {
                            "QR code expired. Click Refresh to get a new login QR code."
                        } else {
                            "二维码已过期，请点击刷新获取新的登录二维码"
                        }
                        .into(),
                    );
                }
                drop(st);
                self.publish_wechat_auth_event();
                return;
            }
        }
        let en = self.is_en().await;
        let mut st = self.webui_qr_auth.lock().await;
        if st
            .cancel_flag
            .as_ref()
            .is_some_and(|f| Arc::ptr_eq(f, &cancel_flag))
        {
            st.state = "expired".into();
            st.qr_data_url = None;
            st.expires_at = None;
            st.cancel_flag = None;
            st.message = Some(
                if en {
                    "QR code timed out. Click Refresh to try again."
                } else {
                    "二维码已超时，请点击刷新重试"
                }
                .into(),
            );
        }
        drop(st);
        self.publish_wechat_auth_event();
    }

    /// Finalizes a confirmed WeChat login (shared by WebUI QR login & Telegram `/login`).
    pub(crate) async fn finalize_wechat_login(
        self: &Arc<Self>,
        wxid: &str,
        mut nickname: String,
        device_type: &str,
        fallback_device_id: &str,
        fallback_device_name: &str,
    ) -> Result<()> {
        if self.cfg.wx_wxid.as_deref().is_some_and(|expected| expected != wxid)
            || self
                .store
                .get_kv("account-owner")
                .await
                .ok()
                .flatten()
                .is_some_and(|old| !old.is_empty() && old != wxid)
            || self
                .store
                .get_kv("v6-wxid")
                .await
                .ok()
                .flatten()
                .is_some_and(|old| !old.is_empty() && old != wxid)
        {
            let en = self.is_en().await;
            anyhow::bail!(if en {
                "Scanned account differs from the existing session; takeover aborted. Please use the original WeChat account."
            } else {
                "扫码账号和原有会话不同，已停止接管。请使用原微信账号。"
            });
        }

        let (cached_id, cached_name) = self
            .wx
            .get_cache_info(wxid)
            .await
            .ok()
            .flatten()
            .unwrap_or((fallback_device_id.to_string(), fallback_device_name.to_string()));
        if nickname.trim().is_empty()
            && let Ok(Some(nick)) = self.wx.get_self_nickname(wxid).await
        {
            nickname = nick;
        }
        let session = AccountSession {
            wxid: wxid.to_string(),
            nickname,
            device_type: device_type.to_string(),
            device_id: cached_id,
            device_name: cached_name,
            updated_at: Utc::now().timestamp(),
        };
        self.store.set_kv("account-owner", wxid).await?;
        self.store.save_session(&session).await?;
        self.store.set_kv("wx-signed-out", "0").await?;
        *self.interactions.lock().await = InteractionStore::default();
        *self.active_wxid.write().await = Some(wxid.to_string());
        self.wechat_connected_at
            .store(Utc::now().timestamp(), std::sync::atomic::Ordering::Relaxed);
        self.offline_alerted
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.hb_failures
            .store(0, std::sync::atomic::Ordering::Relaxed);
        self.sync_failures
            .store(0, std::sync::atomic::Ordering::Relaxed);
        crate::notify::wechat_online(true);
        if let Some(ref wui) = self.webui_state {
            wui.publish_event(WebUiEvent::StatusChanged {
                wechat_logged_in: true,
            });
        }
        let _ = self.wx.enable_auto_heartbeat(wxid).await;
        {
            let mut cfg = self.runtime_cfg.write().await;
            if !cfg.onboarding_completed {
                cfg.onboarding_completed = true;
                let snapshot = cfg.clone();
                drop(cfg);
                let _ = self.store.save_v6_bot_config(&snapshot).await;
            }
        }
        self.spawn_background_directory_sync(wxid.to_string());
        Ok(())
    }

    pub(crate) async fn relogin_from_webui(self: &Arc<Self>) -> Result<WechatAuthStatus> {
        let candidate_wxid = match self.active_wxid().await {
            Some(w) => Some(w),
            None => match self.store.get_session().await.ok().flatten() {
                Some(s) => Some(s.wxid),
                None => match self.cfg.wx_wxid.clone() {
                    Some(w) => Some(w),
                    None => self.store.discover_legacy_v6_wxid().await.ok().flatten(),
                },
            },
        };
        let en = self.is_en().await;
        let Some(wxid) = candidate_wxid else {
            anyhow::bail!(if en {
                "No saved WeChat session found to restore. Please scan a QR code to log in."
            } else {
                "未找到可恢复的历史微信会话，请直接扫码登录"
            });
        };

        let _ = self.store.set_kv("wx-signed-out", "0").await;
        let device_type = self.effective_device_type().await;
        let (dev_id, dev_name) = self.resolve_stable_device_identity_for(&device_type).await;

        let alive = match self.wx.heartbeat_alive(&wxid).await {
            Ok(true) => true,
            Ok(false) => match self.wx.twice_auto_auth(&wxid).await {
                Ok(reauth) => self.verify_reauth_live(&wxid, &reauth).await,
                Err(_) => false,
            },
            Err(err) => {
                if en {
                    anyhow::bail!("Failed to connect to wx2tg-server: {err}");
                }
                anyhow::bail!("连接 wx2tg-server 失败: {err}");
            }
        };

        if alive {
            self.finalize_wechat_login(&wxid, String::new(), &device_type, &dev_id, &dev_name)
                .await?;
            let mut st = self.webui_qr_auth.lock().await;
            st.state = "logged_in".into();
            st.qr_data_url = None;
            st.expires_at = None;
            st.message = Some(
                if en {
                    "WeChat session restored and online"
                } else {
                    "微信会话已恢复上线"
                }
                .into(),
            );
            drop(st);
            self.publish_wechat_auth_event();
            return Ok(self.build_wechat_auth_status().await);
        }

        // Try mobile awaken login (push confirmation on phone without rescanning).
        let awaken = self.wx.awaken_login(&wxid).await;
        let awaken_ok = awaken.as_ref().is_ok_and(|r| r.code == 0 && r.success);
        let msg = if awaken_ok {
            if en {
                "Wake-up login notification sent to your phone. Please confirm in WeChat (auto-detecting online status within ~90s)."
            } else {
                "已发送手机唤醒登录通知，请在手机微信上点击确认登录（约 90 秒内自动检测上线）"
            }
            .to_string()
        } else if en {
            "Automatic session restore failed. Please scan a QR code to log in.".to_string()
        } else {
            "自动恢复会话失败，请直接使用二维码扫码登录".to_string()
        };
        {
            let mut st = self.webui_qr_auth.lock().await;
            st.state = if awaken_ok { "scanned".into() } else { "error".into() };
            st.qr_data_url = None;
            st.expires_at = None;
            st.message = Some(msg);
        }
        self.publish_wechat_auth_event();

        if awaken_ok {
            let bridge = Arc::clone(self);
            tokio::spawn(async move {
                for _ in 0..45 {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    if bridge.active_wxid().await.is_some() {
                        return;
                    }
                    if bridge.wx.heartbeat_alive(&wxid).await.unwrap_or(false) {
                        let _ = bridge
                            .finalize_wechat_login(
                                &wxid,
                                String::new(),
                                &device_type,
                                &dev_id,
                                &dev_name,
                            )
                            .await;
                        let bg_en = bridge.is_en().await;
                        let mut st = bridge.webui_qr_auth.lock().await;
                        st.state = "logged_in".into();
                        st.message = Some(
                            if bg_en {
                                "Phone wake-up login confirmed; WeChat is now online"
                            } else {
                                "手机确认唤醒成功，微信已上线"
                            }
                            .into(),
                        );
                        drop(st);
                        bridge.publish_wechat_auth_event();
                        return;
                    }
                }
            });
        }

        Ok(self.build_wechat_auth_status().await)
    }

    pub(crate) async fn logout_from_webui(&self) -> Result<WechatAuthStatus> {
        self.cancel_all_qr_logins().await;
        let target = match self.active_wxid().await {
            Some(w) => Some(w),
            None => self.store.get_session().await.ok().flatten().map(|s| s.wxid),
        };
        if let Some(w) = target {
            let _ = self.wx.logout(&w).await;
        }
        *self.active_wxid.write().await = None;
        let _ = self.store.set_kv("wx-signed-out", "1").await;
        let _ = self.store.clear_session().await;
        crate::notify::wechat_online(false);
        let en = self.is_en().await;
        {
            let mut st = self.webui_qr_auth.lock().await;
            *st = WebuiQrAuthState {
                state: "idle".into(),
                device_type: self.effective_device_type().await,
                message: Some(
                    if en {
                        "Logged out of WeChat"
                    } else {
                        "已退出微信登录"
                    }
                    .into(),
                ),
                ..Default::default()
            };
        }
        if let Some(ref wui) = self.webui_state {
            wui.publish_event(WebUiEvent::StatusChanged {
                wechat_logged_in: false,
            });
            wui.publish_event(WebUiEvent::WechatAuth);
        }
        Ok(self.build_wechat_auth_status().await)
    }
}

/// Thin adapter connecting `Arc<RwLock<Arc<Bridge>>>` to `bridge_webui::WechatAuthPort`,
/// so background Telegram upgrades seamlessly swap the underlying `Bridge` instance.
pub(crate) struct SharedWechatAuthPort {
    pub(crate) bridge: Arc<RwLock<Arc<Bridge>>>,
}

#[async_trait::async_trait]
impl WechatAuthPort for SharedWechatAuthPort {
    async fn auth_status(&self) -> WechatAuthStatus {
        let b = Arc::clone(&*self.bridge.read().await);
        b.build_wechat_auth_status().await
    }

    async fn start_qr_login(
        &self,
        device_type: Option<String>,
        force: bool,
    ) -> Result<WechatAuthStatus> {
        let b = Arc::clone(&*self.bridge.read().await);
        b.start_webui_qr_login(device_type, force).await
    }

    async fn cancel_qr_login(&self) -> Result<WechatAuthStatus> {
        let b = Arc::clone(&*self.bridge.read().await);
        b.cancel_all_qr_logins().await;
        Ok(b.build_wechat_auth_status().await)
    }

    async fn relogin(&self) -> Result<WechatAuthStatus> {
        let b = Arc::clone(&*self.bridge.read().await);
        b.relogin_from_webui().await
    }

    async fn logout(&self) -> Result<WechatAuthStatus> {
        let b = Arc::clone(&*self.bridge.read().await);
        b.logout_from_webui().await
    }
}

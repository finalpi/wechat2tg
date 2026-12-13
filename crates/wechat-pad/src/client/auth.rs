use super::*;

impl WechatPadClient {
    pub async fn get_qr(
        &self,
        device_type: &str,
        device_id: &str,
        device_name: &str,
    ) -> Result<QrLoginInfo> {
        let lower = device_type.to_ascii_lowercase();
        let endpoint = match lower.as_str() {
            "mac" => "/Login/LoginGetQRMac",
            "win" => "/Login/LoginGetQRWin",
            "winunified" => "/Login/LoginGetQRWinUnified",
            "winuwp" => "/Login/LoginGetQRWinUwp",
            "car" => "/Login/LoginGetQRCar",
            "pad" => "/Login/LoginGetQRPad",
            "padx" => "/Login/LoginGetQRPadx",
            "ipadx" => {
                if self.server_version().await.is_some_and(|v| v != "857") {
                    "/Login/LoginGetQRNotCodePush"
                } else {
                    "/Login/LoginGetQRx"
                }
            }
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
        // wx2tg-server LoginGetQR* endpoints return Code=1 with Success=true (and some versions return Code=0).
        if !resp.success || !matches!(resp.code, 0 | 1) {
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

    /// Verifies BOTH outer `Code == 0 && Success == true` AND inner `Data.BaseResponse.ret == 0`
    /// (matching `v6:wx2tg-puppet/dist/index.js:702-732`).
    pub async fn heartbeat_alive(&self, wxid: &str) -> Result<bool> {
        let resp = self.heartbeat(wxid).await?;
        if resp.code != 0 || !resp.success {
            return Ok(false);
        }
        if let Some(base_ret) = resp.data.as_ref().and_then(|d| {
            d.pointer("/BaseResponse/ret")
                .or_else(|| d.pointer("/BaseResponse/Ret"))
                .or_else(|| d.pointer("/baseResponse/ret"))
                .and_then(Value::as_i64)
        }) {
            return Ok(base_ret == 0);
        }
        Ok(true)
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

    /// Logs out the WeChat session (`/Login/LogOut`).
    pub async fn logout(&self, wxid: &str) -> Result<()> {
        let resp: ApiResponse<Value> = self
            .http
            .post(self.url("/Login/LogOut"))
            .query(&[("wxid", wxid)])
            .timeout(Duration::from_secs(15))
            .send()
            .await?
            .json()
            .await?;
        if resp.code != 0 || !resp.success {
            bail!("LogOut failed ({}): {}", resp.code, resp.message);
        }
        Ok(())
    }

}


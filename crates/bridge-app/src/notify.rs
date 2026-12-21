//! Optional v6 MQTT alerts. Notification content never includes chat bodies,
//! contacts, API errors, or credentials. Broker failures must not pause delivery.
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use reqwest::Url;
use rumqttc::tokio_rustls::rustls::{ClientConfig, RootCertStore};
use rumqttc::{AsyncClient, Event, Incoming, MqttOptions, QoS, Transport};
use std::{
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};
use tracing::{info, warn};

struct Alerts {
    tx: AsyncClient,
    topic: String,
    threshold: u32,
    telegram_failures: AtomicU32,
    wechat_failures: AtomicU32,
    offline: AtomicBool,
}

static ALERTS: OnceLock<Option<Alerts>> = OnceLock::new();

fn options(uri: &str, client_id: &str) -> Result<MqttOptions> {
    let url = Url::parse(uri)?;
    let tls = match url.scheme() {
        "mqtt" => false,
        "mqtts" => true,
        _ => anyhow::bail!("unsupported broker scheme"),
    };
    let host = url
        .host_str()
        .context("missing broker host")?
        .trim_matches(['[', ']']);
    ensure!(
        !host.is_empty() && !client_id.is_empty(),
        "empty host or client id"
    );
    let mut opts = MqttOptions::new(
        client_id,
        host,
        url.port().unwrap_or(if tls { 8883 } else { 1883 }),
    );
    if !url.username().is_empty() {
        opts.set_credentials(
            url.username().to_string(),
            url.password().unwrap_or_default().to_string(),
        );
    }
    if tls {
        let certs = rustls_native_certs::load_native_certs();
        let mut roots = RootCertStore::empty();
        let (valid, _) = roots.add_parsable_certificates(certs.certs);
        ensure!(valid > 0, "no trusted certificates for MQTT");
        let config = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        opts.set_transport(Transport::tls_with_config(config.into()));
    }
    Ok(opts)
}

fn value(
    saved: &std::collections::BTreeMap<String, String>,
    key: &str,
    default: &str,
) -> String {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .or_else(|| {
            saved
                .get(key)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        })
        .unwrap_or_else(|| default.to_owned())
}

pub(crate) fn init(saved: &std::collections::BTreeMap<String, String>) {
    ALERTS.get_or_init(|| {
        if !matches!(
            value(saved, "MQTT_ENABLED", "false")
                .to_lowercase()
                .as_str(),
            "true" | "1" | "yes" | "on"
        ) {
            return None;
        }
        let topic = value(saved, "MQTT_TOPIC", "wechat2tg/notify");
        if topic.contains(['#', '+', '\0']) || topic.len() > 65535 {
            warn!("invalid MQTT_TOPIC, alerts disabled");
            return None;
        }
        let Ok(mut opts) = options(
            &value(saved, "MQTT_BROKER_URL", ""),
            &value(saved, "MQTT_CLIENT_ID", "wechat2tg"),
        ) else {
            warn!("invalid MQTT broker or certificate store; configure mqtt:// or mqtts:// host and separate credentials");
            return None;
        };
        let username = value(saved, "MQTT_USERNAME", "");
        if !username.is_empty() {
            opts.set_credentials(username, value(saved, "MQTT_PASSWORD", ""));
        }
        let threshold = value(saved, "MQTT_NOTIFY_FAIL_COUNT", "3")
            .parse()
            .unwrap_or(3_u32)
            .clamp(1, 1000);
        Some(Alerts::start(opts, topic, threshold))
    });
}

impl Alerts {
    fn start(opts: MqttOptions, topic: String, threshold: u32) -> Self {
        let (tx, mut events) = AsyncClient::new(opts, 32);
        tokio::spawn(async move {
            let mut warned = false;
            loop {
                match events.poll().await {
                    Ok(Event::Incoming(Incoming::ConnAck(_))) => {
                        warned = false;
                        info!("MQTT alerts connected");
                    }
                    Ok(_) => (),
                    Err(_) => {
                        if !warned {
                            warn!("MQTT broker unavailable; retrying in 5s");
                        }
                        warned = true;
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                }
            }
        });
        Self {
            tx,
            topic,
            threshold,
            telegram_failures: AtomicU32::new(0),
            wechat_failures: AtomicU32::new(0),
            offline: AtomicBool::new(false),
        }
    }

    fn publish(&self, title: &str, content: &str, level: &str) {
        let safe_level = match level {
            "info" | "warn" | "error" => level,
            _ => "error",
        };
        let body = serde_json::json!({
            "action":"notify","title":title,"content":content,
            "level":safe_level,"timestamp":Utc::now().timestamp_millis(),
        });
        if self
            .tx
            .try_publish(&self.topic, QoS::AtLeastOnce, false, body.to_string())
            .is_err()
        {
            warn!("MQTT alert queue unavailable or full");
        }
    }

    fn delivery(&self, counter: &AtomicU32, ok: bool, title: &str) {
        if ok {
            counter.store(0, Ordering::Relaxed);
        } else if counter.fetch_add(1, Ordering::Relaxed) == self.threshold - 1 {
            let body = if bridge_core::is_default_language_en() {
                format!(
                    "{} consecutive delivery failures. Please check the connection and message status. If the outcome is uncertain, verify with the recipient before resending.",
                    self.threshold
                )
            } else {
                format!(
                    "连续 {} 次发送失败，请检查连接和消息状态。结果不确定时，请先核对收件方再补发。",
                    self.threshold
                )
            };
            self.publish(title, &body, "error");
        }
    }

    fn delivery_failure(&self, counter: &AtomicU32, attempts: u32, title: &str) {
        let prev = counter.fetch_add(1, Ordering::Relaxed);
        let en = bridge_core::is_default_language_en();
        if attempts == self.threshold {
            let body = if en {
                format!(
                    "A single message has failed {} times in a row. Please check the connection and message status. If the outcome is uncertain, verify with the recipient before resending.",
                    self.threshold
                )
            } else {
                format!(
                    "单条消息已连续 {} 次发送失败，请检查连接和消息状态。结果不确定时，请先核对收件方再补发。",
                    self.threshold
                )
            };
            self.publish(title, &body, "error");
        } else if prev == self.threshold - 1 {
            let body = if en {
                format!(
                    "{} consecutive delivery failures. Please check the connection and message status. If the outcome is uncertain, verify with the recipient before resending.",
                    self.threshold
                )
            } else {
                format!(
                    "连续 {} 次发送失败，请检查连接和消息状态。结果不确定时，请先核对收件方再补发。",
                    self.threshold
                )
            };
            self.publish(title, &body, "error");
        }
    }

    fn online(&self, online: bool) {
        if !self.offline.swap(!online, Ordering::Relaxed) && !online {
            let en = bridge_core::is_default_language_en();
            self.publish(
                bridge_core::i18n_text(en, "微信已离线", "WeChat Offline"),
                bridge_core::i18n_text(
                    en,
                    "请检查微信登录状态，必要时在机器人私聊中重新登录。",
                    "Please check your WeChat login status and log in again in the bot DM if needed.",
                ),
                "error",
            );
        }
    }
}

pub(crate) fn telegram_delivery(ok: bool) {
    if let Some(Some(alerts)) = ALERTS.get() {
        alerts.delivery(
            &alerts.telegram_failures,
            ok,
            bridge_core::i18n_text(
                bridge_core::is_default_language_en(),
                "Telegram 转发尚未完成",
                "Telegram Forwarding Incomplete",
            ),
        );
    }
}
pub(crate) fn telegram_delivery_failure(attempts: u32) {
    if let Some(Some(alerts)) = ALERTS.get() {
        alerts.delivery_failure(
            &alerts.telegram_failures,
            attempts,
            bridge_core::i18n_text(
                bridge_core::is_default_language_en(),
                "Telegram 转发尚未完成",
                "Telegram Forwarding Incomplete",
            ),
        );
    }
}
pub(crate) fn wechat_delivery(ok: bool) {
    if let Some(Some(alerts)) = ALERTS.get() {
        alerts.delivery(
            &alerts.wechat_failures,
            ok,
            bridge_core::i18n_text(
                bridge_core::is_default_language_en(),
                "微信发送尚未完成",
                "WeChat Delivery Incomplete",
            ),
        );
    }
}
pub(crate) fn wechat_online(online: bool) {
    if let Some(Some(alerts)) = ALERTS.get() {
        alerts.online(online);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        time::timeout,
    };

    async fn frame(peer: &mut TcpStream) -> (u8, Vec<u8>) {
        let opcode = peer.read_u8().await.unwrap();
        let mut size = 0;
        for shift in [0, 7, 14, 21] {
            let byte = peer.read_u8().await.unwrap();
            size += usize::from(byte & 127) << shift;
            if byte & 128 == 0 {
                break;
            }
        }
        let mut payload = vec![0; size];
        peer.read_exact(&mut payload).await.unwrap();
        (opcode, payload)
    }

    #[tokio::test]
    async fn alerts_qos1_deduplicate_offline_and_reset_threshold() {
        assert!(options("https://localhost", "test").is_err());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let uri = format!("mqtt://{}", listener.local_addr().unwrap());
        let a = Alerts::start(options(&uri, "test").unwrap(), "local/test".into(), 2);
        a.online(false);
        a.online(false);
        for ok in [false, true, false, false, false] {
            a.delivery(&a.wechat_failures, ok, "threshold");
        }
        a.online(true);
        a.online(false);
        timeout(Duration::from_secs(4), async {
            let (mut peer, _) = listener.accept().await.unwrap();
            assert_eq!(frame(&mut peer).await.0, 0x10);
            peer.write_all(&[0x20, 2, 0, 0]).await.unwrap();
            for title in ["微信已离线", "threshold", "微信已离线"] {
                let (opcode, data) = frame(&mut peer).await;
                assert_eq!(opcode, 0x32);
                let offset = 2 + u16::from_be_bytes([data[0], data[1]]) as usize;
                assert_eq!(&data[2..offset], b"local/test");
                let body: serde_json::Value = serde_json::from_slice(&data[offset + 2..]).unwrap();
                assert_eq!(body["title"], title);
                assert_eq!(body["action"], "notify");
                assert_eq!(body["level"], "error");
                assert!(body["timestamp"].as_i64().unwrap() > 0);
                peer.write_all(&[0x40, 2, data[offset], data[offset + 1]])
                    .await
                    .unwrap();
            }
        })
        .await
        .unwrap();
    }
}

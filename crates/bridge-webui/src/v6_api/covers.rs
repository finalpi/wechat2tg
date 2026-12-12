//! v6 article cover compatibility. The client supplies a message and index,
//! never a URL. Revalidate each redirect before contacting the next host.
use super::*;
use reqwest::Url;

fn normalize(raw: &str) -> Option<Url> {
    if raw.len() > 4096 || raw.chars().any(char::is_control) {
        return None;
    }
    let mut url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || !matches!(url.host_str(), Some("mmbiz.qpic.cn" | "mmbiz.qlogo.cn"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    url.set_scheme("https").ok()?;
    url.set_fragment(None);
    Some(url)
}

fn url(article: &Value) -> Option<Url> {
    [
        "coverUrl",
        "cover_url",
        "cover",
        "coverurl",
        "thumburl",
        "thumb_url",
        "picurl",
    ]
    .iter()
    .find_map(|k| normalize(article.get(k)?.as_str()?))
}
fn article_urls(source: Option<&str>) -> Vec<Option<Url>> {
    extract_source_xml(source)
        .map(|xml| {
            let articles = bridge_core::parse_official_articles_xml(&xml);
            if !articles.is_empty() {
                articles
                    .into_iter()
                    .take(20)
                    .map(|a| normalize(&a.cover_url))
                    .collect()
            } else {
                bridge_core::parse_app_msg(&xml)
                    .and_then(|app| normalize(&app.thumb_url))
                    .map(|u| vec![Some(u)])
                    .unwrap_or_default()
            }
        })
        .unwrap_or_default()
}
pub(super) fn enrich(details: &mut Option<Value>, source: Option<&str>, id: i64, revoked: bool) {
    if revoked {
        *details = Some(json!({}));
        return;
    }
    let Some(obj) = details.as_mut() else { return };
    let fallback = article_urls(source);
    let annotate = |i: usize, a: &mut Value| {
        let has_cover = url(a).is_some() || fallback.get(i).is_some_and(Option::is_some);
        if let Some(item) = a.as_object_mut() {
            for key in [
                "coverUrl",
                "cover_url",
                "cover",
                "coverurl",
                "thumburl",
                "thumb_url",
                "picurl",
                "coverPath",
            ] {
                item.remove(key);
            }
            if has_cover {
                item.insert(
                    "coverPath".into(),
                    json!(format!("/api/media/article/{id}/{i}")),
                );
            }
        }
    };
    if let Some(articles) = obj.get_mut("articles").and_then(Value::as_array_mut) {
        for (i, a) in articles.iter_mut().take(20).enumerate() {
            annotate(i, a);
        }
    }
    // Always strip raw remote cover URLs on the top-level object as well and attach
    // `/api/media/article/{id}/0` for single-article / ordinary link shares (`v6:articles.ts`).
    annotate(0, obj);
}

async fn fetch(mut url: Url) -> Option<Vec<u8>> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    const MAX: usize = 3 * 1024 * 1024;
    for _ in 0..4 {
        let mut resp = client.get(url.clone()).send().await.ok()?;
        if resp.status().is_redirection() {
            let next = resp.headers().get(header::LOCATION)?.to_str().ok()?;
            url = normalize(url.join(next).ok()?.as_str())?;
            continue;
        }
        if resp.status() != StatusCode::OK
            || resp.content_length().is_some_and(|len| len > MAX as u64)
        {
            return None;
        }
        let mut data = Vec::new();
        while let Some(chunk) = resp.chunk().await.ok()? {
            if chunk.len() > MAX - data.len() {
                return None;
            }
            data.extend_from_slice(&chunk);
        }
        return tokio::task::spawn_blocking(move || {
            bridge_media::prepare_record_preview_jpeg(&data).ok()
        })
        .await
        .ok()?;
    }
    None
}
pub(super) async fn article(
    State(s): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath((id, index)): AxumPath<(i64, usize)>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(r) = check_auth(&s, &headers, auth.token.as_deref()) {
        return r;
    }
    let missing = || error(StatusCode::NOT_FOUND, "coverUnavailable");
    if index >= 20 || id <= 0 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let Ok(Some(msg)) = s.store.get_inbox_message(id).await else {
        return missing();
    };
    if msg.hidden != 0 || msg.revoke_status.as_deref() == Some("revoked") {
        return missing();
    }
    let target = msg
        .details
        .as_deref()
        .and_then(|d| serde_json::from_str::<Value>(d).ok())
        .and_then(|d| {
            url(d["articles"]
                .get(index)
                .or_else(|| (index == 0).then_some(&d))?)
        })
        .or_else(|| {
            article_urls(msg.source.as_deref())
                .get(index)
                .cloned()
                .flatten()
        });
    let Some(target) = target else {
        return missing();
    };
    let Ok(Some(bytes)) =
        tokio::time::timeout(std::time::Duration::from_secs(8), fetch(target)).await
    else {
        return missing();
    };
    (
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response()
}
#[test]
fn only_article_hosts_and_https() {
    assert_eq!(
        normalize("http://mmbiz.qpic.cn/a#v").unwrap().as_str(),
        "https://mmbiz.qpic.cn/a"
    );
    assert!(normalize("https://example.invalid/a").is_none());
    assert!(normalize("https://mmbiz.qpic.cn:9090/path").is_none());
}

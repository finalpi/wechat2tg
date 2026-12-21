use super::*;
use bridge_core::OfficialArticleItem;
use sha2::{Digest, Sha256};

const CHROME_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const TELEGRAPH_ACCOUNT_KV_KEY: &str = "telegraph-account-token";
const MAX_ARTICLE_HTML_BYTES: usize = 4 * 1024 * 1024;
const MAX_TELEGRAPH_CONTENT_BYTES: usize = 52 * 1024;
const MAX_TELEGRAPH_NODES: usize = 180;

#[derive(Debug, Clone)]
pub(crate) struct PublishedTelegraphPage {
    pub url: String,
    pub title: String,
    pub author: String,
}

impl PublishedTelegraphPage {
    fn from_cache_json(raw: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(raw).ok()?;
        let url = v.get("url")?.as_str()?.trim();
        if !url.starts_with("https://telegra.ph/") {
            return None;
        }
        Some(Self {
            url: url.to_string(),
            title: v
                .get("title")
                .and_then(|s| s.as_str())
                .unwrap_or_default()
                .to_string(),
            author: v
                .get("author")
                .and_then(|s| s.as_str())
                .unwrap_or_default()
                .to_string(),
        })
    }

    fn to_cache_json(&self) -> String {
        serde_json::json!({
            "url": self.url,
            "title": self.title,
            "author": self.author,
        })
        .to_string()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedWechatArticle {
    pub title: String,
    pub author: String,
    pub cover: String,
    pub nodes: Vec<serde_json::Value>,
    pub truncated: bool,
}

/// Returns `true` only for valid public WeChat Official Account article URLs (`mp.weixin.qq.com`).
pub(crate) fn is_wechat_article_url(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return false;
    }
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    if host != "mp.weixin.qq.com" {
        return false;
    }
    let path = url.path();
    path.starts_with("/s") || path.starts_with("/mp/appmsg/show")
}

fn is_allowed_wechat_article_redirect(url: &reqwest::Url) -> bool {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return false;
    }
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    host == "mp.weixin.qq.com" || host == "weixin.qq.com" || host.ends_with(".weixin.qq.com")
}

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest.find(';').filter(|&i| i <= 12) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..semi];
        let decoded = match entity {
            "amp" => Some("&".to_string()),
            "lt" => Some("<".to_string()),
            "gt" => Some(">".to_string()),
            "quot" => Some("\"".to_string()),
            "apos" | "#39" | "#x27" => Some("'".to_string()),
            "nbsp" | "#160" => Some(" ".to_string()),
            "mdash" => Some("—".to_string()),
            "ndash" => Some("–".to_string()),
            "hellip" => Some("…".to_string()),
            "ldquo" => Some("“".to_string()),
            "rdquo" => Some("”".to_string()),
            "lsquo" => Some("‘".to_string()),
            "rsquo" => Some("’".to_string()),
            s if s.starts_with("#x") || s.starts_with("#X") => u32::from_str_radix(&s[2..], 16)
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string()),
            s if s.starts_with('#') => s[1..]
                .parse::<u32>()
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string()),
            _ => None,
        };
        if let Some(ch) = decoded {
            out.push_str(&ch);
            rest = &rest[semi + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

fn extract_js_var(html: &str, patterns: &[&str]) -> Option<String> {
    for pat in patterns {
        if let Some(pos) = html.find(pat) {
            let after = &html[pos + pat.len()..];
            let trimmed = after.trim_start();
            let quote = trimmed.chars().next()?;
            if quote != '"' && quote != '\'' {
                continue;
            }
            let inner = &trimmed[1..];
            let mut buf = String::new();
            let mut escaped = false;
            for c in inner.chars() {
                if escaped {
                    match c {
                        'n' => buf.push('\n'),
                        'r' => {}
                        't' => buf.push(' '),
                        '\\' => buf.push('\\'),
                        '"' => buf.push('"'),
                        '\'' => buf.push('\''),
                        other => buf.push(other),
                    }
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == quote {
                    break;
                } else {
                    buf.push(c);
                }
            }
            let cleaned = decode_html_entities(&buf).trim().to_string();
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

fn extract_meta_content(html: &str, key_needle: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let needle = key_needle.to_ascii_lowercase();
    let mut from = 0usize;
    while let Some(rel) = lower[from..].find("<meta") {
        let start = from + rel;
        let Some(end_rel) = lower[start..].find('>') else {
            break;
        };
        let tag = &html[start..=start + end_rel];
        let tag_lower = &lower[start..=start + end_rel];
        if tag_lower.contains(&needle)
            && let Some(val) = extract_tag_attr(tag, "content")
        {
            let cleaned = decode_html_entities(&val).trim().to_string();
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
        from = start + end_rel + 1;
    }
    None
}

fn extract_tag_attr(tag: &str, attr_name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = attr_name.to_ascii_lowercase();
    let bytes = tag.as_bytes();
    let mut search = 0usize;
    while let Some(rel) = lower[search..].find(&needle) {
        let pos = search + rel;
        let prev_ok =
            pos == 0 || (!bytes[pos - 1].is_ascii_alphanumeric() && bytes[pos - 1] != b'_' && bytes[pos - 1] != b'-');
        let after = &tag[pos + needle.len()..];
        let trimmed = after.trim_start();
        if prev_ok && let Some(after_eq) = trimmed.strip_prefix('=') {
            let after_eq = after_eq.trim_start();
            let quote = after_eq.chars().next()?;
            if quote == '"' || quote == '\'' {
                let inner = &after_eq[1..];
                if let Some(end) = inner.find(quote) {
                    return Some(inner[..end].to_string());
                }
            } else {
                let end = after_eq
                    .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
                    .unwrap_or(after_eq.len());
                return Some(after_eq[..end].to_string());
            }
        }
        search = pos + needle.len();
    }
    None
}

fn extract_js_content_inner(html: &str) -> Option<&str> {
    let lower = html.to_ascii_lowercase();
    let marker = lower
        .find("id=\"js_content\"")
        .or_else(|| lower.find("id='js_content'"))?;
    let open_start = lower[..marker].rfind('<')?;
    let open_end = open_start + lower[open_start..].find('>')? + 1;
    let open_tag_name = lower[open_start + 1..]
        .split(|c: char| c.is_whitespace() || c == '>' || c == '/')
        .next()
        .unwrap_or("div");

    let mut depth: usize = 1;
    let mut cursor = open_end;
    while let Some(rel) = lower[cursor..].find('<') {
        let lt = cursor + rel;
        let rest = &lower[lt..];
        let Some(gt_rel) = rest.find('>') else {
            break;
        };
        let tag_slice = &rest[1..gt_rel].trim();
        let is_close = tag_slice.starts_with('/');
        let name = tag_slice
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        if name == open_tag_name {
            if is_close {
                depth -= 1;
                if depth == 0 {
                    return Some(&html[open_end..lt]);
                }
            } else if !tag_slice.ends_with('/') {
                depth += 1;
            }
        }
        cursor = lt + gt_rel + 1;
    }
    // Fallback if closing tag was omitted or malformed.
    Some(&html[open_end..])
}

fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for ch in s.chars() {
        if ch == '\n' {
            if out.ends_with(' ') {
                out.pop();
            }
            if !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            }
            prev_space = false;
        } else if ch.is_whitespace() || ch == '\u{00a0}' {
            if !prev_space && !out.is_empty() && !out.ends_with('\n') {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out.trim().to_string()
}

pub(crate) fn extract_wechat_article_content(html: &str) -> Result<ParsedWechatArticle> {
    let en = bridge_core::is_default_language_en();
    if html.contains("环境异常") && !html.contains("js_content") {
        bail!(bridge_core::i18n_text(
            en,
            "微信触发安全验证，暂无法直接抓取",
            "WeChat triggered security verification; unable to fetch directly",
        ));
    }
    if html.contains("该内容已被发布者删除")
        || html.contains("此内容因违规无法查看")
        || html.contains("此内容已被发布者删除")
    {
        bail!(bridge_core::i18n_text(
            en,
            "文章已被删除或无法公开访问",
            "Article has been deleted or is not publicly accessible",
        ));
    }

    let title = extract_js_var(html, &["var msg_title =", "msg_title ="])
        .or_else(|| extract_meta_content(html, "property=\"og:title\""))
        .unwrap_or_default();
    let author = extract_js_var(
        html,
        &[
            "var nickname = htmlDecode(",
            "var nickname =",
            "nickname = htmlDecode(",
        ],
    )
    .or_else(|| extract_meta_content(html, "name=\"author\""))
    .unwrap_or_default();
    let cover = extract_js_var(html, &["var msg_cdn_url =", "msg_cdn_url ="])
        .or_else(|| extract_meta_content(html, "property=\"og:image\""))
        .unwrap_or_default();

    let Some(content_html) = extract_js_content_inner(html) else {
        bail!(bridge_core::i18n_text(
            en,
            "未找到文章正文内容",
            "Article body content not found",
        ));
    };

    let mut nodes: Vec<serde_json::Value> = Vec::new();
    let mut seen_imgs = std::collections::HashSet::new();
    let mut cur_text = String::new();
    let mut cur_tag: &'static str = "p";
    let mut skip_tag: Option<String> = None;
    let mut total_bytes: usize = 0;
    let mut truncated = false;

    let push_node = |nodes: &mut Vec<serde_json::Value>,
                     total_bytes: &mut usize,
                     truncated: &mut bool,
                     node: serde_json::Value| {
        if *truncated {
            return;
        }
        let approx = node.to_string().len() + 2;
        if nodes.len() >= MAX_TELEGRAPH_NODES || *total_bytes + approx > MAX_TELEGRAPH_CONTENT_BYTES
        {
            *truncated = true;
            return;
        }
        *total_bytes += approx;
        nodes.push(node);
    };

    let flush_text = |cur_text: &mut String,
                      cur_tag: &mut &'static str,
                      nodes: &mut Vec<serde_json::Value>,
                      total_bytes: &mut usize,
                      truncated: &mut bool| {
        if cur_text.is_empty() {
            *cur_tag = "p";
            return;
        }
        let decoded = decode_html_entities(cur_text);
        cur_text.clear();
        let cleaned = collapse_whitespace(&decoded);
        if !cleaned.is_empty() {
            push_node(
                nodes,
                total_bytes,
                truncated,
                serde_json::json!({
                    "tag": *cur_tag,
                    "children": [cleaned]
                }),
            );
        }
        *cur_tag = "p";
    };

    let mut cursor = 0usize;
    while cursor < content_html.len() && !truncated {
        let Some(rel_lt) = content_html[cursor..].find('<') else {
            if skip_tag.is_none() {
                cur_text.push_str(&content_html[cursor..]);
            }
            break;
        };
        let lt = cursor + rel_lt;
        if skip_tag.is_none() && lt > cursor {
            cur_text.push_str(&content_html[cursor..lt]);
        }
        let rest = &content_html[lt..];
        if rest.starts_with("<!--") {
            cursor = rest
                .find("-->")
                .map(|i| lt + i + 3)
                .unwrap_or(content_html.len());
            continue;
        }
        let Some(gt_rel) = rest.find('>') else {
            break;
        };
        let raw_tag = &rest[..=gt_rel];
        cursor = lt + gt_rel + 1;

        let inner = raw_tag[1..raw_tag.len() - 1].trim();
        if inner.is_empty() || inner.starts_with('!') || inner.starts_with('?') {
            continue;
        }
        let is_close = inner.starts_with('/');
        let tag_name = inner
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();

        if let Some(ref skipping) = skip_tag {
            if is_close && &tag_name == skipping {
                skip_tag = None;
            }
            continue;
        }

        if !is_close && matches!(tag_name.as_str(), "script" | "style" | "noscript" | "iframe" | "svg")
        {
            if !inner.ends_with('/') {
                skip_tag = Some(tag_name);
            }
            continue;
        }

        if !is_close && tag_name == "img" {
            let raw_src = extract_tag_attr(raw_tag, "data-src")
                .filter(|s| !s.trim().is_empty())
                .or_else(|| extract_tag_attr(raw_tag, "src"))
                .map(|s| decode_html_entities(s.trim()))
                .unwrap_or_default();
            let normalized = if let Some(no_scheme) = raw_src.strip_prefix("//") {
                format!("https://{no_scheme}")
            } else if let Some(rest_http) = raw_src.strip_prefix("http://") {
                format!("https://{rest_http}")
            } else {
                raw_src
            };
            if normalized.starts_with("https://")
                && !normalized.contains("res.wx.qq.com")
                && !normalized.starts_with("data:")
                && seen_imgs.insert(normalized.clone())
            {
                flush_text(
                    &mut cur_text,
                    &mut cur_tag,
                    &mut nodes,
                    &mut total_bytes,
                    &mut truncated,
                );
                push_node(
                    &mut nodes,
                    &mut total_bytes,
                    &mut truncated,
                    serde_json::json!({
                        "tag": "figure",
                        "children": [{
                            "tag": "img",
                            "attrs": { "src": normalized }
                        }]
                    }),
                );
            }
            continue;
        }

        if tag_name == "br" {
            cur_text.push('\n');
            continue;
        }

        if matches!(
            tag_name.as_str(),
            "p" | "section" | "div" | "h1" | "h2" | "h3" | "h4" | "blockquote" | "li" | "hr"
        ) {
            flush_text(
                &mut cur_text,
                &mut cur_tag,
                &mut nodes,
                &mut total_bytes,
                &mut truncated,
            );
            if !is_close {
                cur_tag = match tag_name.as_str() {
                    "h1" | "h2" => "h3",
                    "h3" | "h4" => "h4",
                    "blockquote" => "blockquote",
                    _ => "p",
                };
            }
        }
    }
    flush_text(
        &mut cur_text,
        &mut cur_tag,
        &mut nodes,
        &mut total_bytes,
        &mut truncated,
    );

    if nodes.is_empty() {
        bail!(bridge_core::i18n_text(
            en,
            "未能提取出文章正文或图片",
            "Could not extract article text or images",
        ));
    }

    Ok(ParsedWechatArticle {
        title,
        author,
        cover,
        nodes,
        truncated,
    })
}

fn cache_key_for_url(url: &str) -> String {
    let digest = Sha256::digest(url.trim().as_bytes());
    let hex: String = digest.iter().take(12).map(|b| format!("{b:02x}")).collect();
    format!("telegraph-article-v1:{hex}")
}

impl Bridge {
    fn build_telegraph_http(&self) -> Result<reqwest::Client> {
        let mut builder = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(CHROME_UA);
        if let Some(proxy_url) = self
            .cfg
            .tg_proxy
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            builder = builder.proxy(reqwest::Proxy::all(proxy_url)?);
        }
        Ok(builder.build()?)
    }

    async fn fetch_wechat_article_html(&self, raw_url: &str) -> Result<String> {
        let en = bridge_core::is_default_language_en();
        ensure!(
            is_wechat_article_url(raw_url),
            bridge_core::i18n_text(
                en,
                "仅支持微信公众号文章链接",
                "Only WeChat Official Account article links are supported",
            )
        );
        let mut current = reqwest::Url::parse(raw_url.trim())?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;

        let mut resp_opt = None;
        for _ in 0..=4 {
            let r = client
                .get(current.clone())
                .header(reqwest::header::USER_AGENT, CHROME_UA)
                .header(
                    reqwest::header::ACCEPT,
                    "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
                )
                .header(reqwest::header::ACCEPT_LANGUAGE, "zh-CN,zh;q=0.9")
                .send()
                .await?;
            if r.status().is_redirection() {
                let loc = r
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .context(bridge_core::i18n_text(
                        en,
                        "重定向地址无效",
                        "Invalid redirect location",
                    ))?;
                current = current.join(loc)?;
                ensure!(
                    is_allowed_wechat_article_redirect(&current),
                    bridge_core::i18n_text(
                        en,
                        "重定向目标域名受限",
                        "Redirect target domain is restricted",
                    )
                );
                continue;
            }
            resp_opt = Some(r);
            break;
        }
        let mut resp = resp_opt.context(bridge_core::i18n_text(
            en,
            "文章页面重定向过多",
            "Too many redirects while fetching article",
        ))?;
        ensure!(
            resp.status().is_success(),
            "{} (HTTP {})",
            bridge_core::i18n_text(en, "抓取文章失败", "Failed to fetch article"),
            resp.status()
        );
        if let Some(len) = resp.content_length() {
            ensure!(
                len <= MAX_ARTICLE_HTML_BYTES as u64,
                bridge_core::i18n_text(en, "文章页面过大", "Article page is too large")
            );
        }
        let mut raw = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            ensure!(
                raw.len().saturating_add(chunk.len()) <= MAX_ARTICLE_HTML_BYTES,
                bridge_core::i18n_text(en, "文章页面过大", "Article page is too large")
            );
            raw.extend_from_slice(&chunk);
        }
        Ok(String::from_utf8_lossy(&raw).into_owned())
    }

    async fn ensure_telegraph_token(&self, client: &reqwest::Client) -> Result<String> {
        if let Ok(Some(saved)) = self.store.get_kv(TELEGRAPH_ACCOUNT_KV_KEY).await {
            let trimmed = saved.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_string());
            }
        }
        self.create_telegraph_token(client).await
    }

    async fn create_telegraph_token(&self, client: &reqwest::Client) -> Result<String> {
        let resp: serde_json::Value = client
            .post("https://api.telegra.ph/createAccount")
            .json(&serde_json::json!({
                "short_name": "wechat2tg",
                "author_name": "WeChat2TG"
            }))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let en = bridge_core::is_default_language_en();
        ensure!(
            resp.get("ok").and_then(|v| v.as_bool()) == Some(true),
            bridge_core::i18n_text(
                en,
                "Telegraph createAccount 失败",
                "Telegraph createAccount failed",
            )
        );
        let token = resp
            .pointer("/result/access_token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .context(bridge_core::i18n_text(
                en,
                "Telegraph 未返回 access_token",
                "Telegraph did not return an access_token",
            ))?
            .to_string();
        let _ = self.store.set_kv(TELEGRAPH_ACCOUNT_KV_KEY, &token).await;
        Ok(token)
    }

    async fn call_telegraph_create_page(
        &self,
        client: &reqwest::Client,
        token: &str,
        title: &str,
        author: &str,
        source_url: &str,
        content: &[serde_json::Value],
    ) -> Result<String> {
        let resp: serde_json::Value = client
            .post("https://api.telegra.ph/createPage")
            .json(&serde_json::json!({
                "access_token": token,
                "title": title,
                "author_name": author,
                "author_url": source_url,
                "content": content,
                "return_content": false
            }))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if resp.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            let err = resp
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            bail!("Telegraph createPage failed: {err}");
        }
        resp.pointer("/result/url")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| s.starts_with("https://telegra.ph/"))
            .map(String::from)
            .context(bridge_core::i18n_text(
                bridge_core::is_default_language_en(),
                "Telegraph 未返回有效链接",
                "Telegraph did not return a valid URL",
            ))
    }

    /// Resolves a cached or freshly published Telegraph Instant View page for a WeChat article.
    pub(crate) async fn resolve_article_telegraph_preview(
        &self,
        article: &OfficialArticleItem,
        fallback_author: &str,
    ) -> Result<PublishedTelegraphPage> {
        let en = bridge_core::is_default_language_en();
        let source_url = article.url.trim();
        ensure!(
            is_wechat_article_url(source_url),
            bridge_core::i18n_text(
                en,
                "仅支持微信公众号文章链接",
                "Only WeChat Official Account article links are supported",
            )
        );

        let kv_key = cache_key_for_url(source_url);
        if let Ok(Some(cached)) = self.store.get_kv(&kv_key).await
            && let Some(page) = PublishedTelegraphPage::from_cache_json(&cached)
        {
            return Ok(page);
        }

        let html = self.fetch_wechat_article_html(source_url).await?;
        let parsed = extract_wechat_article_content(&html)?;

        let title_raw = if !parsed.title.is_empty() {
            parsed.title
        } else if !article.title.trim().is_empty() {
            article.title.trim().to_string()
        } else {
            bridge_core::i18n_text(en, "微信公众号文章", "WeChat Article").to_string()
        };
        let author_raw = if !parsed.author.is_empty() {
            parsed.author
        } else if !fallback_author.trim().is_empty() {
            fallback_author.trim().to_string()
        } else {
            bridge_core::i18n_text(en, "微信公众号", "WeChat Official Account").to_string()
        };
        let title: String = title_raw.chars().take(250).collect();
        let author: String = author_raw.chars().take(120).collect();

        let mut content: Vec<serde_json::Value> = Vec::with_capacity(parsed.nodes.len() + 4);
        let cover = if !parsed.cover.is_empty() {
            parsed.cover
        } else {
            article.cover_url.trim().to_string()
        };
        let cover_https = if let Some(r) = cover.strip_prefix("//") {
            format!("https://{r}")
        } else if let Some(r) = cover.strip_prefix("http://") {
            format!("https://{r}")
        } else {
            cover
        };
        if cover_https.starts_with("https://") {
            let already_first_img = parsed.nodes.first().is_some_and(|n| {
                n.pointer("/children/0/attrs/src").and_then(|v| v.as_str())
                    == Some(cover_https.as_str())
            });
            if !already_first_img {
                content.push(serde_json::json!({
                    "tag": "figure",
                    "children": [{
                        "tag": "img",
                        "attrs": { "src": cover_https }
                    }]
                }));
            }
        }
        content.extend(parsed.nodes);
        if parsed.truncated {
            content.push(serde_json::json!({
                "tag": "p",
                "children": [bridge_core::i18n_text(
                    en,
                    "（文章篇幅较长，已截断显示，请点击下方链接阅读完整微信原文）",
                    "(Article is too long and has been truncated; click the link below to read the full original post on WeChat)",
                )]
            }));
        }
        content.push(serde_json::json!({ "tag": "hr" }));
        let source_prefix = if en {
            format!("Source: {author} · ")
        } else {
            format!("来源：{author} · ")
        };
        content.push(serde_json::json!({
            "tag": "p",
            "children": [
                source_prefix,
                {
                    "tag": "a",
                    "attrs": { "href": source_url },
                    "children": [bridge_core::i18n_text(en, "查看微信原文", "View Original on WeChat")]
                }
            ]
        }));

        let client = self.build_telegraph_http()?;
        let token = self.ensure_telegraph_token(&client).await?;
        let page_url = match self
            .call_telegraph_create_page(&client, &token, &title, &author, source_url, &content)
            .await
        {
            Ok(u) => u,
            Err(err) if err.to_string().contains("ACCESS_TOKEN_INVALID") => {
                let fresh = self.create_telegraph_token(&client).await?;
                self.call_telegraph_create_page(
                    &client,
                    &fresh,
                    &title,
                    &author,
                    source_url,
                    &content,
                )
                .await?
            }
            Err(err) => return Err(err),
        };

        let page = PublishedTelegraphPage {
            url: page_url,
            title,
            author,
        };
        let _ = self.store.set_kv(&kv_key, &page.to_cache_json()).await;
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_wechat_article_urls_strictly() {
        assert!(is_wechat_article_url("https://mp.weixin.qq.com/s/abc123"));
        assert!(is_wechat_article_url(
            "http://mp.weixin.qq.com/s?__biz=MzA=&mid=1&idx=1&sn=abc"
        ));
        assert!(!is_wechat_article_url("https://example.com/s/abc"));
        assert!(!is_wechat_article_url("https://mp.weixin.qq.com:8443/s/abc"));
        assert!(!is_wechat_article_url("https://user@mp.weixin.qq.com/s/abc"));
        assert!(!is_wechat_article_url("https://mp.weixin.qq.com/cgi-bin/home"));
    }

    #[test]
    fn extracts_js_content_paragraphs_headings_and_data_src_images() {
        let html = r#"
        <html>
          <head>
            <meta property="og:title" content="测试标题 &amp; 副标题">
            <script>
              var msg_title = '甄子丹给生化危机颁奖！';
              var nickname = htmlDecode("火星研究社");
              var msg_cdn_url = "http://mmbiz.qpic.cn/cover.jpg";
            </script>
          </head>
          <body>
            <div id="js_content" class="rich_media_content">
              <h2>第一部分</h2>
              <p>今年的 TGA 游戏大奖在&nbsp;洛杉矶举行。</p>
              <script>window.evil = 1;</script>
              <img data-src="http://mmbiz.qpic.cn/p1.jpg" src="https://res.wx.qq.com/placeholder.png" />
              <img src="https://res.wx.qq.com/icon.svg" />
              <blockquote>这是一段引用 &ldquo;测试&rdquo;</blockquote>
            </div>
          </body>
        </html>
        "#;
        let parsed = extract_wechat_article_content(html).expect("should parse");
        assert_eq!(parsed.title, "甄子丹给生化危机颁奖！");
        assert_eq!(parsed.author, "火星研究社");
        assert_eq!(parsed.cover, "http://mmbiz.qpic.cn/cover.jpg");
        assert!(!parsed.truncated);
        assert_eq!(parsed.nodes.len(), 4);
        assert_eq!(parsed.nodes[0]["tag"], "h3");
        assert_eq!(parsed.nodes[0]["children"][0], "第一部分");
        assert_eq!(parsed.nodes[1]["tag"], "p");
        assert_eq!(parsed.nodes[1]["children"][0], "今年的 TGA 游戏大奖在 洛杉矶举行。");
        assert_eq!(parsed.nodes[2]["tag"], "figure");
        assert_eq!(
            parsed.nodes[2]["children"][0]["attrs"]["src"],
            "https://mmbiz.qpic.cn/p1.jpg"
        );
        assert_eq!(parsed.nodes[3]["tag"], "blockquote");
        assert_eq!(parsed.nodes[3]["children"][0], "这是一段引用 “测试”");
    }

    #[test]
    fn rejects_wechat_verification_and_deleted_pages() {
        let verify_html = "<html><body><div>环境异常，当前环境存在异常，完成验证后即可继续访问</div></body></html>";
        assert!(extract_wechat_article_content(verify_html).is_err());

        let deleted_html = "<html><body>该内容已被发布者删除</body></html>";
        assert!(extract_wechat_article_content(deleted_html).is_err());
    }
}

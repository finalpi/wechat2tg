use crate::html::escape_html;
use crate::model::{ChatRecord, NestedChatRecord, RecordAttachmentRef, RecordEntry};
use chrono::{DateTime, FixedOffset};
use quick_xml::Reader;
use quick_xml::events::Event;

/// Splits a WeChat group message body (`<sender>:\n<content>`).
/// Safe for `@openim` senders (`259849858500000302@openim:\nhello`) and bodies lacking `:\n`.
pub fn split_group_sender<'a>(from_room: &'a str, content: &'a str) -> (&'a str, &'a str) {
    if !from_room.ends_with("@chatroom") && !from_room.ends_with("@im.chatroom") {
        return (from_room, content);
    }
    match content.find(":\n") {
        Some(idx) if idx > 0 => (&content[..idx], &content[idx + 2..]),
        _ => (from_room, content),
    }
}

#[derive(Debug, Clone, Default)]
pub struct ParsedQuote {
    pub title: String,
    pub refer_type: i32,
    pub refer_svrid: String,
    pub refer_fromusr: String,
    pub refer_chatusr: String,
    pub refer_displayname: String,
    pub refer_content: String,
}

pub fn parse_quote(xml: &str) -> Option<ParsedQuote> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut app_type = 0i32;
    let mut out = ParsedQuote::default();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                stack.push(String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase());
            }
            Ok(Event::End(_)) => {
                stack.pop();
            }
            Ok(Event::Text(t)) => {
                let val = t.unescape().unwrap_or_default().into_owned();
                assign_quote_field(&stack, &val, &mut app_type, &mut out);
            }
            Ok(Event::CData(c)) => {
                let val = String::from_utf8_lossy(c.as_ref()).into_owned();
                assign_quote_field(&stack, &val, &mut app_type, &mut out);
            }
            Ok(Event::Eof) => break,
            Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }

    if app_type == 57 { Some(out) } else { None }
}

fn assign_quote_field(stack: &[String], val: &str, app_type: &mut i32, out: &mut ParsedQuote) {
    let path = stack.join("/");
    match path.as_str() {
        p if p.ends_with("appmsg/type") => {
            if let Ok(t) = val.trim().parse::<i32>() {
                *app_type = t;
            }
        }
        p if p.ends_with("appmsg/title") => out.title.push_str(val),
        p if p.ends_with("refermsg/type") => {
            if let Ok(t) = val.trim().parse::<i32>() {
                out.refer_type = t;
            }
        }
        p if p.ends_with("refermsg/svrid") => out.refer_svrid.push_str(val.trim()),
        p if p.ends_with("refermsg/fromusr") => out.refer_fromusr.push_str(val.trim()),
        p if p.ends_with("refermsg/chatusr") => out.refer_chatusr.push_str(val.trim()),
        p if p.ends_with("refermsg/displayname") => out.refer_displayname.push_str(val),
        p if p.ends_with("refermsg/content") => out.refer_content.push_str(val),
        _ => {}
    }
}

#[derive(Debug, Clone, Default)]
pub struct ParsedAppMsg {
    pub app_type: i32,
    pub title: String,
    pub des: String,
    pub url: String,
    pub thumb_url: String,
    pub attach_id: String,
    pub file_ext: String,
    pub total_len: u64,
    pub aes_key: String,
    pub cdn_attach_url: String,
    pub tp_url: String,
    pub tp_auth_key: String,
    pub md5: String,
    pub record_item: String,
    pub app_id: String,
    pub overwrite_new_msg_id: String,
}

pub fn parse_app_msg(xml: &str) -> Option<ParsedAppMsg> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut out = ParsedAppMsg::default();
    let mut saw_appmsg = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                if name == "appmsg" {
                    saw_appmsg = true;
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref().eq_ignore_ascii_case(b"appid") {
                            let val = attr.unescape_value().unwrap_or_default().trim().to_string();
                            if !val.is_empty() && out.app_id.is_empty() {
                                out.app_id = val;
                            }
                        }
                    }
                }
                stack.push(name);
            }
            Ok(Event::End(_)) => {
                stack.pop();
            }
            Ok(Event::Text(t)) => {
                let val = t.unescape().unwrap_or_default().into_owned();
                assign_app_field(&stack, &val, &mut out);
            }
            Ok(Event::CData(c)) => {
                let val = String::from_utf8_lossy(c.as_ref()).into_owned();
                assign_app_field(&stack, &val, &mut out);
            }
            Ok(Event::Eof) => break,
            Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }

    saw_appmsg.then_some(out)
}

fn assign_app_field(stack: &[String], val: &str, out: &mut ParsedAppMsg) {
    let path = stack.join("/");
    match path.as_str() {
        p if p.ends_with("appmsg/type") => {
            if let Ok(t) = val.trim().parse::<i32>() {
                out.app_type = t;
            }
        }
        p if p.ends_with("appmsg/title") => out.title.push_str(val),
        p if p.ends_with("appmsg/des") => out.des.push_str(val),
        p if p.ends_with("appmsg/url") => out.url.push_str(val.trim()),
        p if p.ends_with("appmsg/thumburl") => out.thumb_url.push_str(val.trim()),
        p if p.ends_with("appattach/attachid") => out.attach_id.push_str(val.trim()),
        p if p.ends_with("appattach/fileext") => out.file_ext.push_str(val.trim()),
        p if p.ends_with("appattach/totallen") => {
            if let Ok(n) = val.trim().parse::<u64>() {
                out.total_len = n;
            }
        }
        p if p.ends_with("appattach/aeskey") => out.aes_key.push_str(val.trim()),
        p if p.ends_with("appattach/cdnattachurl") => out.cdn_attach_url.push_str(val.trim()),
        p if p.ends_with("appattach/tpurl") => out.tp_url.push_str(val.trim()),
        p if p.ends_with("appattach/tpauthkey") => out.tp_auth_key.push_str(val.trim()),
        p if p.ends_with("appattach/filemd5")
            || p.ends_with("appattach/md5")
            || p.ends_with("appmsg/md5") =>
        {
            if out.md5.is_empty() {
                out.md5.push_str(val.trim());
            }
        }
        p if p.ends_with("appmsg/recorditem") => out.record_item.push_str(val),
        p if p.ends_with("appmsg/overwrite_newmsgid") && out.overwrite_new_msg_id.is_empty() => {
            out.overwrite_new_msg_id.push_str(val.trim());
        }
        _ => {}
    }
}

#[derive(Debug, Clone, Default)]
pub struct ParsedRevoke {
    pub new_msg_id: String,
    pub replace_msg: String,
    pub session: String,
}

pub fn parse_revoke(xml: &str) -> Option<ParsedRevoke> {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut out = ParsedRevoke::default();
    let mut saw = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                if name == "revokemsg" {
                    saw = true;
                }
                stack.push(name);
            }
            Ok(Event::End(_)) => {
                stack.pop();
            }
            Ok(Event::Text(t)) => {
                let val = t.unescape().unwrap_or_default().into_owned();
                assign_revoke_field(&stack, &val, &mut out);
            }
            Ok(Event::CData(c)) => {
                let val = String::from_utf8_lossy(c.as_ref()).into_owned();
                assign_revoke_field(&stack, &val, &mut out);
            }
            Ok(Event::Eof) => break,
            Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }

    saw.then_some(out)
}

fn assign_revoke_field(stack: &[String], val: &str, out: &mut ParsedRevoke) {
    match stack.last().map(String::as_str) {
        Some("newmsgid") => out.new_msg_id.push_str(val.trim()),
        Some("replacemsg") => out.replace_msg.push_str(val),
        Some("session") => out.session.push_str(val.trim()),
        _ => {}
    }
}

#[derive(Default)]
struct RawRecordItem {
    data_type: i32,
    data_id: String,
    source_name: String,
    hash_username: String,
    source_time: String,
    src_create_time: String,
    nested: String,
    data_desc: String,
    data_title: String,
    link: String,
    cdn_url: String,
    cdn_key: String,
    data_size: u64,
    data_fmt: String,
    full_md5: String,
    emoji_cdn_url: String,
    emoji_encrypt_url: String,
    emoji_tp_url: String,
    emoji_auth_key: String,
    emoji_aes_key: String,
    emoji_md5: String,
    emoji_extern_url: String,
    emoji_thumb_url: String,
}

/// Parses a WeChat `<recordinfo>` XML payload into a clean `ChatRecord` (flattening nested
/// `datatype=17` inner items so legacy callers/tests see inner attachments).
pub fn parse_chat_record(record_xml: &str) -> ChatRecord {
    let mut items = Vec::new();
    let mut title = String::new();
    collect_record(record_xml, &mut items, &mut title, 0, true);
    render_items(items, title)
}

/// Parses a WeChat `<recordinfo>` XML payload WITHOUT flattening nested `datatype=17` records
/// into the parent list, keeping nested records behind interactive expand buttons (`v6` parity).
pub fn parse_chat_record_top_level(record_xml: &str) -> ChatRecord {
    let mut items = Vec::new();
    let mut title = String::new();
    collect_record(record_xml, &mut items, &mut title, 0, false);
    render_items(items, title)
}

fn collect_record(
    record_xml: &str,
    items: &mut Vec<RawRecordItem>,
    title: &mut String,
    depth: usize,
    flatten_nested: bool,
) {
    if depth > 6 || items.len() >= 1000 {
        return;
    }
    let mut reader = Reader::from_str(record_xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut parents = Vec::new();
    let mut current: Option<RawRecordItem> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                if current.is_some()
                    && matches!(name.as_str(), "recordxml" | "recorditem" | "recordinfo")
                {
                    if let Ok(span) = reader.read_to_end(e.name()) {
                        let raw = record_xml[span.start as usize..span.end as usize].trim();
                        let child = if let Some(text) = raw
                            .strip_prefix("<![CDATA[")
                            .and_then(|x| x.strip_suffix("]]>"))
                        {
                            text.to_owned()
                        } else if !raw.contains('<') {
                            quick_xml::escape::unescape(raw)
                                .unwrap_or_default()
                                .into_owned()
                        } else {
                            raw.to_owned()
                        };
                        if let Some(item) = current.as_mut()
                            && !child.is_empty()
                        {
                            item.nested.push_str(&child);
                        }
                    }
                    buf.clear();
                    continue;
                }
                if name == "dataitem" {
                    let mut item = RawRecordItem::default();
                    for attr in e.attributes().flatten() {
                        let key = String::from_utf8_lossy(attr.key.as_ref()).to_ascii_lowercase();
                        let val = attr.unescape_value().unwrap_or_default();
                        match key.as_str() {
                            "datatype" => item.data_type = val.trim().parse().unwrap_or(0),
                            "dataid" => item.data_id = val.into_owned(),
                            _ => {}
                        }
                    }
                    if let Some(parent) = current.take() {
                        parents.push(parent);
                    }
                    current = Some(item);
                }
                stack.push(name);
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                if name == "dataitem"
                    && let Some(item) = current.take()
                {
                    let nested = if item.data_type == 17 {
                        Some(item.nested.clone())
                    } else {
                        None
                    };
                    items.push(item);
                    if flatten_nested
                        && let Some(inner) = nested.filter(|s| s.contains("<dataitem"))
                    {
                        collect_record(&inner, items, &mut String::new(), depth + 1, true);
                    }
                    current = parents.pop();
                    if items.len() >= 1000 {
                        break;
                    }
                }
                stack.pop();
            }
            Ok(Event::Text(t)) => {
                let val = t.unescape().unwrap_or_default().into_owned();
                assign_record_field(&stack, &val, title, current.as_mut());
            }
            Ok(Event::CData(c)) => {
                let val = String::from_utf8_lossy(c.as_ref()).into_owned();
                assign_record_field(&stack, &val, title, current.as_mut());
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
}

fn render_items(items: Vec<RawRecordItem>, title: String) -> ChatRecord {
    let en = crate::is_default_language_en();
    let mut entries = Vec::with_capacity(items.len());
    let mut attachments = Vec::new();
    let mut nested_records = Vec::new();

    for (idx, item) in items.into_iter().enumerate() {
        let id = (idx + 1).to_string();
        let (day, time, unix_ts) = parse_record_time_with_unix(&item.source_time, &item.src_create_time);
        let sender_name = item.source_name.trim().to_string();
        let sender_key = if !item.hash_username.is_empty() {
            item.hash_username.clone()
        } else {
            sender_name.clone()
        };

        let mut image_id = None;
        let mut is_image_only = false;
        let body_html = match item.data_type {
            1 => escape_html(&item.data_desc),
            2 => {
                if !item.cdn_url.is_empty() && !item.cdn_key.is_empty() {
                    let ext = normalize_image_ext(&item.data_fmt);
                    attachments.push(RecordAttachmentRef {
                        id: id.clone(),
                        kind: "image".into(),
                        title: crate::i18n_text(en, "图片", "Image").into(),
                        file_name: format!(
                            "{}.{ext}",
                            if item.data_id.is_empty() {
                                format!("image-{id}")
                            } else {
                                item.data_id.clone()
                            }
                        ),
                        data_id: if item.data_id.is_empty() {
                            id.clone()
                        } else {
                            item.data_id.clone()
                        },
                        cdn_url: item.cdn_url.clone(),
                        cdn_key: item.cdn_key.clone(),
                        data_len: item.data_size,
                        full_md5: item.full_md5.clone(),
                        tp_url: String::new(),
                        auth_key: String::new(),
                        encrypt_url: String::new(),
                        extern_url: String::new(),
                        thumb_url: String::new(),
                    });
                }
                image_id = Some(id.clone());
                is_image_only = true;
                crate::i18n_text(en, "[图片]", "[Image]").to_string()
            }
            4 => {
                if !item.cdn_url.is_empty() && !item.cdn_key.is_empty() {
                    attachments.push(RecordAttachmentRef {
                        id: id.clone(),
                        kind: "video".into(),
                        title: if item.data_title.is_empty() {
                            crate::i18n_text(en, "视频", "Video").into()
                        } else {
                            item.data_title.clone()
                        },
                        file_name: if item.data_title.trim().is_empty() {
                            format!("video-{id}.mp4")
                        } else if item.data_title.trim().to_ascii_lowercase().ends_with(".mp4") {
                            item.data_title.trim().to_string()
                        } else {
                            format!("{}.mp4", item.data_title.trim())
                        },
                        data_id: item.data_id.clone(),
                        cdn_url: item.cdn_url.clone(),
                        cdn_key: item.cdn_key.clone(),
                        data_len: item.data_size,
                        full_md5: item.full_md5.clone(),
                        tp_url: String::new(),
                        auth_key: String::new(),
                        encrypt_url: String::new(),
                        extern_url: String::new(),
                        thumb_url: String::new(),
                    });
                }
                if item.data_title.is_empty() {
                    crate::i18n_text(en, "[视频]", "[Video]").to_string()
                } else {
                    format!(
                        "{} {}",
                        crate::i18n_text(en, "[视频]", "[Video]"),
                        escape_html(&item.data_title)
                    )
                }
            }
            5 => {
                let link_title = escape_html(&item.data_title);
                let lower_link = item.link.to_ascii_lowercase();
                if lower_link.starts_with("http://") || lower_link.starts_with("https://") {
                    format!("<a href=\"{}\">{link_title}</a>", escape_html(&item.link))
                } else {
                    link_title
                }
            }
            8 => {
                if !item.cdn_url.is_empty() && !item.cdn_key.is_empty() {
                    attachments.push(RecordAttachmentRef {
                        id: id.clone(),
                        kind: "file".into(),
                        title: if item.data_title.is_empty() {
                            crate::i18n_text(en, "文件", "File").into()
                        } else {
                            item.data_title.clone()
                        },
                        file_name: if item.data_title.is_empty() {
                            format!("file-{id}")
                        } else {
                            item.data_title.clone()
                        },
                        data_id: item.data_id.clone(),
                        cdn_url: item.cdn_url.clone(),
                        cdn_key: item.cdn_key.clone(),
                        data_len: item.data_size,
                        full_md5: item.full_md5.clone(),
                        tp_url: String::new(),
                        auth_key: String::new(),
                        encrypt_url: String::new(),
                        extern_url: String::new(),
                        thumb_url: String::new(),
                    });
                }
                if item.data_title.is_empty() {
                    crate::i18n_text(en, "[文件]", "[File]").to_string()
                } else {
                    format!(
                        "{} {}",
                        crate::i18n_text(en, "[文件]", "[File]"),
                        escape_html(&item.data_title)
                    )
                }
            }
            17 => {
                if !item.nested.trim().is_empty() {
                    nested_records.push(NestedChatRecord {
                        id: id.clone(),
                        title: if item.data_title.is_empty() {
                            crate::i18n_text(en, "聊天记录", "Chat History").into()
                        } else {
                            item.data_title.clone()
                        },
                        raw_xml: item.nested.clone(),
                    });
                }
                if item.data_title.is_empty() {
                    crate::i18n_text(en, "[聊天记录]", "[Chat History]").to_string()
                } else {
                    escape_html(&item.data_title)
                }
            }
            19 => {
                if item.data_title.is_empty() {
                    crate::i18n_text(en, "[小程序]", "[Mini Program]").to_string()
                } else {
                    format!(
                        "{} {}",
                        crate::i18n_text(en, "[小程序]", "[Mini Program]"),
                        escape_html(&item.data_title)
                    )
                }
            }
            37 => {
                let cdn = if !item.emoji_cdn_url.is_empty() {
                    item.emoji_cdn_url.clone()
                } else {
                    item.cdn_url.clone()
                };
                let key = if !item.emoji_aes_key.is_empty() {
                    item.emoji_aes_key.clone()
                } else {
                    item.cdn_key.clone()
                };
                if !cdn.is_empty()
                    || !item.emoji_tp_url.is_empty()
                    || !item.emoji_encrypt_url.is_empty()
                    || !item.emoji_extern_url.is_empty()
                    || !item.emoji_thumb_url.is_empty()
                {
                    let md5 = if !item.emoji_md5.is_empty() {
                        item.emoji_md5.clone()
                    } else {
                        item.full_md5.clone()
                    };
                    attachments.push(RecordAttachmentRef {
                        id: id.clone(),
                        kind: "emoji".into(),
                        title: crate::i18n_text(en, "表情", "Sticker").into(),
                        file_name: format!("emoji-{id}.gif"),
                        data_id: if item.data_id.is_empty() {
                            id.clone()
                        } else {
                            item.data_id.clone()
                        },
                        cdn_url: cdn,
                        cdn_key: key,
                        data_len: item.data_size,
                        full_md5: md5,
                        tp_url: item.emoji_tp_url.clone(),
                        auth_key: item.emoji_auth_key.clone(),
                        encrypt_url: item.emoji_encrypt_url.clone(),
                        extern_url: item.emoji_extern_url.clone(),
                        thumb_url: item.emoji_thumb_url.clone(),
                    });
                    image_id = Some(id.clone());
                    is_image_only = true;
                }
                if !item.data_desc.trim().is_empty() {
                    escape_html(item.data_desc.trim())
                } else {
                    crate::i18n_text(en, "[动画表情]", "[Sticker]").to_string()
                }
            }
            _ => crate::i18n_text(en, "[未知类型]", "[Unsupported Message]").to_string(),
        };

        entries.push(RecordEntry {
            index: idx + 1,
            sender_key,
            sender_name,
            day,
            time,
            unix_ts,
            body_html,
            image_id,
            is_image_only,
        });
    }

    ChatRecord {
        title: if title.trim().is_empty() {
            None
        } else {
            Some(title.trim().to_string())
        },
        entries,
        attachments,
        nested_records,
    }
}

fn assign_record_field(
    stack: &[String],
    val: &str,
    title: &mut String,
    current: Option<&mut RawRecordItem>,
) {
    let path = stack.join("/");
    if let Some(item) = current {
        match stack.last().map(String::as_str) {
            Some("sourcename") => item.source_name.push_str(val),
            Some("hashusername") => item.hash_username.push_str(val.trim()),
            Some("sourcetime") => item.source_time.push_str(val.trim()),
            Some("time") if path.ends_with("dataitemsource/time") && item.source_time.is_empty() => {
                item.source_time.push_str(val.trim());
            }
            Some("srcmsgcreatetime") => item.src_create_time.push_str(val.trim()),
            Some("recordxml" | "recorditem" | "recordinfo") => item.nested.push_str(val),
            Some("datadesc") => item.data_desc.push_str(val),
            Some("datatitle") => item.data_title.push_str(val),
            Some("link") => item.link.push_str(val.trim()),
            Some("cdndataurl") => item.cdn_url.push_str(val.trim()),
            Some("cdndatakey") => item.cdn_key.push_str(val.trim()),
            Some("datasize") | Some("fullsize") if item.data_size == 0 => {
                if let Ok(n) = val.trim().parse::<u64>() {
                    item.data_size = n;
                }
            }
            Some("datafmt") => item.data_fmt.push_str(val.trim()),
            Some("fullmd5") => item.full_md5.push_str(val.trim()),
            Some("cdnurl" | "cdnurlstring") if item.emoji_cdn_url.is_empty() => {
                item.emoji_cdn_url.push_str(val.trim());
            }
            Some("externurl" | "externurlstring") if item.emoji_extern_url.is_empty() => {
                item.emoji_extern_url.push_str(val.trim());
            }
            Some("thumburl" | "thumburlstring") if item.emoji_thumb_url.is_empty() => {
                item.emoji_thumb_url.push_str(val.trim());
            }
            Some("encrypturl" | "encrypturlstring") if item.emoji_encrypt_url.is_empty() => {
                item.emoji_encrypt_url.push_str(val.trim());
            }
            Some("tpurl" | "tpurlstring") if item.emoji_tp_url.is_empty() => {
                item.emoji_tp_url.push_str(val.trim());
            }
            Some("authkey" | "tpauthkey") if item.emoji_auth_key.is_empty() => {
                item.emoji_auth_key.push_str(val.trim());
            }
            Some("aeskey") if item.emoji_aes_key.is_empty() => {
                item.emoji_aes_key.push_str(val.trim());
            }
            Some("md5") if item.emoji_md5.is_empty() => item.emoji_md5.push_str(val.trim()),
            _ => {}
        }
    } else if path.ends_with("recordinfo/title") {
        title.push_str(val);
    }
}

fn normalize_image_ext(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "png" => "png",
        "gif" => "gif",
        "webp" => "webp",
        "jpeg" => "jpeg",
        _ => "jpg",
    }
}

/// Resolves the configured `TZ` environment variable to a fixed UTC offset (default `+08:00`
/// for `Asia/Shanghai`, matching `v6:src/util/RecordTime.ts:4`).
pub fn configured_tz_offset() -> FixedOffset {
    let raw = std::env::var("TZ").unwrap_or_default();
    let tz = raw.trim();
    if tz.is_empty()
        || tz.eq_ignore_ascii_case("Asia/Shanghai")
        || tz.eq_ignore_ascii_case("Asia/Hong_Kong")
        || tz.eq_ignore_ascii_case("Asia/Taipei")
        || tz.eq_ignore_ascii_case("Asia/Singapore")
        || tz.eq_ignore_ascii_case("PRC")
        || tz.eq_ignore_ascii_case("CST-8")
    {
        return FixedOffset::east_opt(8 * 3600).unwrap();
    }
    if tz.eq_ignore_ascii_case("UTC")
        || tz.eq_ignore_ascii_case("GMT")
        || tz.eq_ignore_ascii_case("Etc/UTC")
    {
        return FixedOffset::east_opt(0).unwrap();
    }
    if tz.eq_ignore_ascii_case("Asia/Tokyo") || tz.eq_ignore_ascii_case("Asia/Seoul") {
        return FixedOffset::east_opt(9 * 3600).unwrap();
    }
    let named_hours: Option<i32> = match tz.to_ascii_lowercase().as_str() {
        "asia/bangkok" | "asia/ho_chi_minh" | "asia/jakarta" => Some(7 * 3600),
        "asia/kolkata" | "asia/calcutta" => Some(5 * 3600 + 1800),
        "asia/dubai" => Some(4 * 3600),
        "europe/moscow" => Some(3 * 3600),
        "europe/berlin" | "europe/paris" | "europe/amsterdam" | "europe/zurich" => Some(3600),
        "europe/london" => Some(0),
        "australia/sydney" | "australia/melbourne" => Some(10 * 3600),
        "pacific/auckland" => Some(12 * 3600),
        "america/new_york" | "america/toronto" | "us/eastern" => Some(-5 * 3600),
        "america/chicago" | "us/central" => Some(-6 * 3600),
        "america/denver" | "us/mountain" => Some(-7 * 3600),
        "america/los_angeles" | "america/vancouver" | "us/pacific" => Some(-8 * 3600),
        _ => None,
    };
    if let Some(secs) = named_hours
        && let Some(off) = FixedOffset::east_opt(secs)
    {
        return off;
    }
    if let Some(rest) = tz
        .strip_prefix("UTC")
        .or_else(|| tz.strip_prefix("GMT"))
        .or_else(|| tz.strip_prefix("Etc/GMT"))
        && !rest.is_empty()
    {
        let invert = tz.starts_with("Etc/GMT");
        let (sign, digits) = if let Some(d) = rest.strip_prefix('+') {
            (if invert { -1 } else { 1 }, d)
        } else if let Some(d) = rest.strip_prefix('-') {
            (if invert { 1 } else { -1 }, d)
        } else {
            (1, rest)
        };
        let mut parts = digits.split(':');
        if let Ok(h) = parts.next().unwrap_or("").parse::<i32>() {
            let m = parts
                .next()
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(0);
            if let Some(off) = FixedOffset::east_opt(sign * (h * 3600 + m * 60)) {
                return off;
            }
        }
    }
    *chrono::Local::now().offset()
}

/// Formats a Unix timestamp (seconds or milliseconds) as an RFC-3339 / ISO-8601
/// timestamp in the configured container timezone (e.g. `2026-12-13T11:37:35+08:00`).
pub fn format_local_time_iso(ts: i64) -> Option<String> {
    if ts <= 0 {
        return None;
    }
    let secs = if ts > 100_000_000_000 { ts / 1000 } else { ts };
    let dt = DateTime::from_timestamp(secs, 0)?;
    Some(
        dt.with_timezone(&configured_tz_offset())
            .format("%Y-%m-%dT%H:%M:%S%:z")
            .to_string(),
    )
}

/// Parses WeChat wall-clock strings (`2026-11-13 09:10:11`) or Unix timestamps (s/ms) into (day, HH:mm).
pub fn parse_record_time(source_time: &str, unix_candidate: &str) -> (String, String) {
    let (d, t, _) = parse_record_time_with_unix(source_time, unix_candidate);
    (d, t)
}

/// Parses WeChat wall-clock strings or Unix timestamps (s/ms) into (day, HH:mm, unix_ts).
pub fn parse_record_time_with_unix(
    source_time: &str,
    unix_candidate: &str,
) -> (String, String, Option<i64>) {
    let offset = configured_tz_offset();
    // Extract explicit unix timestamp candidate first if available.
    let mut parsed_unix: Option<i64> = None;
    for raw in [unix_candidate.trim(), source_time.trim()] {
        if (raw.len() == 10 || raw.len() == 13)
            && raw.chars().all(|c| c.is_ascii_digit())
            && let Ok(num) = raw.parse::<i64>()
        {
            let secs = if raw.len() == 13 { num / 1000 } else { num };
            if secs > 0 {
                parsed_unix = Some(secs);
                break;
            }
        }
    }
    for raw in [source_time.trim(), unix_candidate.trim()] {
        if raw.is_empty() {
            continue;
        }
        // Unix seconds (10 digits) or milliseconds (13 digits)
        if (raw.len() == 10 || raw.len() == 13)
            && raw.chars().all(|c| c.is_ascii_digit())
            && let Ok(num) = raw.parse::<i64>()
        {
            let secs = if raw.len() == 13 { num / 1000 } else { num };
            if let Some(dt) = DateTime::from_timestamp(secs, 0) {
                let local = dt.with_timezone(&offset);
                return (
                    local.format("%Y/%m/%d").to_string(),
                    local.format("%H:%M").to_string(),
                    Some(secs),
                );
            }
        }
        // Wall-clock format: YYYY-MM-DD HH:MM[:SS] or YYYY/MM/DD HH:MM
        let cleaned = raw.replace("&#x20;", " ").replace("&#32;", " ");
        let mut parts = cleaned.split_whitespace();
        if let Some(date_part) = parts.next() {
            let nums: Vec<&str> = date_part
                .split(['-', '/', '年', '月', '日'])
                .filter(|s| !s.is_empty())
                .collect();
            if nums.len() == 3
                && let (Ok(y), Ok(m), Ok(d)) = (
                    nums[0].parse::<u32>(),
                    nums[1].parse::<u32>(),
                    nums[2].parse::<u32>(),
                )
                && (1..=12).contains(&m)
                && (1..=31).contains(&d)
            {
                let day = format!("{y:04}/{m:02}/{d:02}");
                let time = parts
                    .next()
                    .and_then(|t| {
                        let hm: Vec<&str> = t.split(':').collect();
                        if hm.len() >= 2 {
                            let h: u32 = hm[0].parse().ok()?;
                            let min: u32 = hm[1].parse().ok()?;
                            let sec: u32 = hm.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
                            if h < 24 && min < 60 && sec < 60 {
                                return Some(format!("{h:02}:{min:02}"));
                            }
                        }
                        None
                    })
                    .unwrap_or_default();
                // Match `v6:RecordTime.ts`: unzoned WeChat wall-clock strings are NOT UTC instants;
                // only populate `parsed_unix` from an actual epoch/zoned timestamp so `<tg-time>`
                // never shifts wall-clock chat-record times across client timezones.
                return (day, time, parsed_unix);
            }
        }
    }
    (String::new(), String::new(), parsed_unix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_group_sender_handles_openim_and_plain() {
        assert_eq!(
            split_group_sender("12345@chatroom", "259849858500000302@openim:\n你好世界"),
            ("259849858500000302@openim", "你好世界")
        );
        assert_eq!(
            split_group_sender("wxid_alice", "hello:\nworld"),
            ("wxid_alice", "hello:\nworld")
        );
    }

    #[test]
    fn parse_chat_record_extracts_title_items_and_times() {
        let xml = r#"<recordinfo>
          <title>群聊的聊天记录</title>
          <datalist count="2">
            <dataitem datatype="1" dataid="1">
              <sourcename>张三</sourcename>
              <sourcetime>2026-12-03 09:10:11</sourcetime>
              <datadesc>hello &lt;world&gt;</datadesc>
            </dataitem>
            <dataitem datatype="2" dataid="2">
              <sourcename>李四</sourcename>
              <sourcetime>2026-12-03 09:11:00</sourcetime>
              <cdndataurl>cdn-1</cdndataurl>
              <cdndatakey>key-1</cdndatakey>
              <datasize>1024</datasize>
              <datafmt>jpg</datafmt>
            </dataitem>
          </datalist>
        </recordinfo>"#;
        let rec = parse_chat_record(xml);
        assert_eq!(rec.title.as_deref(), Some("群聊的聊天记录"));
        assert_eq!(rec.entries.len(), 2);
        assert_eq!(rec.entries[0].body_html, "hello &lt;world&gt;");
        assert_eq!(rec.entries[0].time, "09:10");
        assert_eq!(rec.entries[0].unix_ts, None);
        assert_eq!(
            parse_record_time_with_unix("2026-12-03 09:10:11", "1796260211").2,
            Some(1796260211)
        );
        assert_eq!(rec.attachments.len(), 1);
        assert_eq!(rec.attachments[0].file_name, "2.jpg");
    }

    #[test]
    fn direct_unescaped_recordxml_stays_nested_in_top_level_and_flattens_when_requested() {
        let xml = r#"<recordinfo>
        <title>外层记录</title>
        <datalist>
            <dataitem datatype="17" dataid="outer-1">
                <sourcename>Alice</sourcename>
                <datatitle>群聊的聊天记录</datatitle>
                <recordxml>
                    <recordinfo>
                        <title>内层记录</title>
                        <datalist>
                            <dataitem datatype="1" dataid="inner-1">
                                <sourcename>Bob</sourcename>
                                <datadesc>里面的消息</datadesc>
                            </dataitem>
                        </datalist>
                    </recordinfo>
                </recordxml>
            </dataitem>
        </datalist>
    </recordinfo>"#;
        let top = parse_chat_record_top_level(xml);
        assert_eq!(top.entries.len(), 1, "inner dataitem must not leak into top-level entries");
        assert_eq!(top.nested_records.len(), 1, "level-1 direct <recordxml> must populate nested_records");
        assert!(top.nested_records[0].raw_xml.contains("里面的消息"));

        let flat = parse_chat_record(xml);
        assert_eq!(flat.entries.len(), 2, "parse_chat_record must still flatten nested entries");
        assert_eq!(flat.entries[1].body_html, "里面的消息");
    }

    #[test]
    fn nested_records_keep_inner_attachments() {
        let r = parse_chat_record(
            r#"<recordinfo><dataitem datatype="17"><recordxml><![CDATA[<recordinfo><dataitem datatype="8"><datatitle>a.pdf</datatitle><cdndataurl>url</cdndataurl><cdndatakey>key</cdndatakey></dataitem></recordinfo>]]></recordxml></dataitem></recordinfo>"#,
        );
        assert_eq!(r.entries.len(), 2);
        assert_eq!(r.attachments.len(), 1);
    }
}

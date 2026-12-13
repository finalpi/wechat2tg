use crate::types::RawAddMsg;
use bridge_core::{
    CanonicalMessage, MessageContent, parse_app_msg, parse_channels_xml,
    parse_chat_record_top_level, parse_friend_card_xml, parse_friend_request_xml, parse_location_xml, parse_mini_program_xml,
    parse_official_articles_xml, parse_pat_xml, parse_quote, parse_red_packet_xml, parse_revoke,
    parse_solitaire, parse_sticker_xml, parse_transfer_xml, split_group_sender,
};
use quick_xml::Reader;
use quick_xml::events::Event;

/// Safely extracts the sender display name from a private `@openim` PushContent (`"KK : hello"` -> `"KK"`).
pub fn extract_openim_push_nick(push_content: Option<&str>) -> Option<String> {
    let text = push_content?.trim();
    let idx = text.find(':')?;
    if idx == 0 {
        return None;
    }
    let name = text[..idx].trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

/// Normalizes a raw `wx2tg-server` `AddMsg` into a strongly-typed `CanonicalMessage`.
/// Never panics on missing `PushContent` or `@openim` senders in `@chatroom` groups.
pub fn normalize_add_msg(self_wxid: &str, raw: &RawAddMsg) -> CanonicalMessage {
    let raw_from = raw.from_user_name.string.trim();
    let raw_to = raw.to_user_name.string.trim();
    let is_from_room = raw_from.ends_with("@chatroom") || raw_from.ends_with("@im.chatroom");
    let is_to_room = raw_to.ends_with("@chatroom") || raw_to.ends_with("@im.chatroom");
    let is_room = is_from_room || is_to_room;
    let is_self = !self_wxid.is_empty() && raw_from == self_wxid;

    let (sender_id, body_str) = if is_from_room {
        split_group_sender(raw_from, &raw.content.string)
    } else {
        (raw_from, raw.content.string.as_str())
    };

    let mut conversation_id = if is_from_room {
        raw_from.to_string()
    } else if is_to_room || is_self {
        raw_to.to_string()
    } else {
        raw_from.to_string()
    };

    let thumb_b64 = raw
        .img_buf
        .as_ref()
        .and_then(|b| b.buffer.clone())
        .unwrap_or_default();

    let mut new_msg_id = raw.new_msg_id.clone();
    let mut is_self = is_self;
    let mut sender_id_owned = sender_id.to_string();
    let mut raw_content_owned = body_str.to_string();
    let mut content = parse_content(raw.msg_type, body_str, &thumb_b64);

    // Self-sent / WeCom `<sysmsg type="paymsg"><PayMsgType>14</PayMsgType>` carries
    // URL-encoded `<appmsgcontent>`, `<fromusername>`, target `<tousername>`, and `<msgsvrid>`
    // (`v6:WechatClient.ts:619-629, 783, 794`).
    if matches!(raw.msg_type, 10000 | 10002)
        && let Some((from_override, target_override, svrid_override, decoded_xml)) =
            bridge_core::parse_paymsg_red_packet_detail(body_str)
    {
        if let Some(target) = target_override {
            conversation_id = target;
        }
        if let Some(from) = from_override {
            if from == self_wxid {
                is_self = true;
            }
            sender_id_owned = from;
        } else {
            is_self = true;
        }
        if let Some(svrid) = svrid_override {
            new_msg_id = svrid;
        }
        if let Some(rp) = parse_red_packet_xml(&decoded_xml) {
            raw_content_owned = decoded_xml.clone();
            content = MessageContent::RedPacket {
                is_wecom: rp.is_wecom(),
                send_id: rp.send_id,
                native_url: rp.native_url,
                wishing: rp.wishing,
                title: rp.title,
                scene_id: rp.scene_id,
                cover_url: rp.cover_url,
                xml: decoded_xml,
            };
        }
    }

    let is_room = is_room
        || conversation_id.ends_with("@chatroom")
        || conversation_id.ends_with("@im.chatroom");

    CanonicalMessage {
        new_msg_id,
        msg_id: raw.msg_id,
        conversation_id,
        sender_id: sender_id_owned,
        is_room,
        is_self,
        create_time: raw.create_time,
        push_content: raw.push_content.clone(),
        msg_source: raw.msg_source.clone(),
        raw_content: raw_content_owned,
        content,
    }
}

fn parse_content(msg_type: i32, body: &str, thumb_b64: &str) -> MessageContent {
    match msg_type {
        1 => MessageContent::Text {
            text: body.to_string(),
        },
        3 => {
            let img = parse_img_attrs(body);
            MessageContent::Image {
                xml: body.to_string(),
                aes_key: img.aes_key,
                cdn_url: img.mid_url,
                thumb_url: img.thumb_url,
                length: img.length,
                hd_url: img.hd_url,
                hd_length: img.hd_length,
                tp_url: img.tp_hd_url,
                tp_mid_url: img.tp_url,
                tp_thumb_url: img.tp_thumb_url,
                tp_thumb_aes_key: img.tp_thumb_aes_key,
                tp_auth_key: img.tp_auth_key,
            }
        }
        34 => {
            let (duration_ms, buf_id, length) = parse_voice_attrs(body);
            MessageContent::Voice {
                xml: body.to_string(),
                duration_ms,
                buf_id,
                length,
            }
        }
        37 => {
            if let Some(req) = parse_friend_request_xml(body) {
                MessageContent::FriendRequest {
                    from_username: req.from_username,
                    from_nickname: req.from_nickname,
                    content: req.content,
                    encrypt_username: req.encrypt_username,
                    ticket: req.ticket,
                    scene: req.scene,
                }
            } else {
                MessageContent::Unsupported {
                    msg_type,
                    label: "[好友请求]".into(),
                }
            }
        }
        42 | 66 => {
            if let Some(card) = parse_friend_card_xml(body) {
                let avatar_url = if !card.big_head_img_url.trim().is_empty() {
                    card.big_head_img_url
                } else {
                    card.small_head_img_url
                };
                MessageContent::FriendCard {
                    username: card.username,
                    nickname: card.nickname,
                    alias: card.alias,
                    province: card.province,
                    city: card.city,
                    avatar_url,
                    antispam_ticket: card.antispam_ticket,
                    scene: if card.scene > 0 { card.scene } else { 17 },
                }
            } else {
                MessageContent::Unsupported {
                    msg_type,
                    label: "[名片]".into(),
                }
            }
        }
        43 | 62 => {
            let (duration_sec, length, aes_key, cdn_url, width, height, tp_url, tp_auth_key) =
                parse_video_attrs(body);
            MessageContent::Video {
                xml: body.to_string(),
                duration_sec,
                length,
                aes_key,
                cdn_url,
                width,
                height,
                thumb_b64: thumb_b64.to_string(),
                tp_url,
                tp_auth_key,
            }
        }
        47 => {
            if let Some(st) = parse_sticker_xml(body) {
                MessageContent::Sticker {
                    md5: st.md5,
                    cdn_url: st.cdn_url,
                    encrypt_url: st.encrypt_url,
                    aes_key: st.aes_key,
                    width: st.width,
                    height: st.height,
                    xml: body.to_string(),
                    tp_url: st.tp_url,
                    tp_auth_key: st.auth_key,
                    extern_url: st.extern_url,
                    thumb_url: st.thumb_url,
                }
            } else {
                MessageContent::Unsupported {
                    msg_type,
                    label: "[动画表情]".into(),
                }
            }
        }
        48 => {
            if let Some(loc) = parse_location_xml(body) {
                MessageContent::Location {
                    latitude: loc.latitude,
                    longitude: loc.longitude,
                    wgs84_lat: loc.wgs84_lat,
                    wgs84_lon: loc.wgs84_lon,
                    poi_name: loc.poi_name,
                    label: loc.label,
                }
            } else {
                MessageContent::Unsupported {
                    msg_type,
                    label: "[位置]".into(),
                }
            }
        }
        49 => parse_app_content(body),
        50 => {
            // Only forward `<voipmsg type="VoIPBubbleMsg">` call status bubbles; silently drop
            // signaling packets (matching `v6:src/util/WechatCallStatus.ts:5-15`).
            if let Some(text) = bridge_core::parse_voip_bubble_msg(body) {
                MessageContent::CallStatus { text }
            } else {
                MessageContent::Unsupported {
                    msg_type: 50,
                    label: String::new(),
                }
            }
        }
        56 => MessageContent::Unsupported {
            msg_type: 56,
            label: String::new(),
        },
        10000 | 10002 => {
            if let Some(rev) = parse_revoke(body) {
                MessageContent::Revoke {
                    target_msg_id: rev.new_msg_id,
                    replace_text: rev.replace_msg,
                }
            } else if let Some(pat) = parse_pat_xml(body) {
                MessageContent::Pat { text: pat }
            } else if body.contains("type=\"ilinkvoip\"") || body.contains("type='ilinkvoip'") {
                // Silent VoIP signaling (`<cancel>`, `<dismissapns>`) must not emit noise (`v6`).
                if body.contains("<cancel") || body.contains("<dismissapns") {
                    MessageContent::Unsupported {
                        msg_type,
                        label: String::new(),
                    }
                } else {
                    MessageContent::CallStatus {
                        text: String::new(),
                    }
                }
            } else if msg_type == 10002
                || body.contains("<sysmsg")
                || body.contains("pullfunctionmsg")
                || body.contains("MMKANYIKAN")
                || body.contains("<newcount>")
                || body.contains("<version>")
            {
                // Drop internal WeChat protocol sysmsgs (functionmsg, red-dot, extinfo, etc.)
                MessageContent::Unsupported {
                    msg_type,
                    label: String::new(),
                }
            } else {
                let plain = strip_xml_tags(body);
                if plain.is_empty() {
                    MessageContent::Unsupported {
                        msg_type,
                        label: String::new(),
                    }
                } else if plain.contains("收到红包") && plain.contains("手机上查看") {
                    MessageContent::RedPacket {
                        is_wecom: false,
                        send_id: String::new(),
                        native_url: String::new(),
                        wishing: String::new(),
                        title: "收到红包，请在微信客户端查看。".into(),
                        scene_id: String::new(),
                        cover_url: None,
                        xml: String::new(),
                    }
                } else if plain.contains("你已添加了")
                    || plain.contains("你们已经是好友")
                    || plain.contains("现在可以开始聊天")
                    || plain.contains("以上是打招呼的内容")
                    || plain.contains("通过了你的朋友验证请求")
                    || plain.contains("我通过了你的朋友验证请求")
                    || plain.contains("You have added ")
                    || plain.contains("accepted your friend request")
                    || plain.contains("can start chatting")
                {
                    // Preserve new-friend notices for `send_new_friend_card` routing (`v6:WechatClient.ts`).
                    MessageContent::Pat { text: plain }
                } else {
                    // Drop generic MsgType=10000 room/system notices (join/leave/rename/etc.) matching `v6`.
                    MessageContent::Unsupported {
                        msg_type,
                        label: String::new(),
                    }
                }
            }
        }
        other => MessageContent::Unsupported {
            msg_type: other,
            label: format!("[暂不支持的消息类型: {other}]"),
        },
    }
}

fn parse_app_content(body: &str) -> MessageContent {
    if let Some(q) = parse_quote(body) {
        let sender_id = if !q.refer_chatusr.is_empty() {
            q.refer_chatusr
        } else {
            q.refer_fromusr
        };
        let refer_content = summarize_quoted_content(q.refer_type, &q.refer_content);
        return MessageContent::Quote {
            text: q.title,
            refer_msg_id: q.refer_svrid,
            refer_sender_id: sender_id,
            refer_sender_name: q.refer_displayname,
            refer_content,
            refer_type: q.refer_type,
        };
    }

    if let Some(app) = parse_app_msg(body) {
        return match app.app_type {
            // Intermediate WeChat file-upload-in-progress notification (followed by type=6).
            74 => MessageContent::Unsupported {
                msg_type: 49,
                label: String::new(),
            },
            3 | 4 => MessageContent::Link {
                title: if app.title.is_empty() {
                    if app.app_type == 3 {
                        "[音乐]".into()
                    } else {
                        "[视频链接]".into()
                    }
                } else {
                    app.title
                },
                description: app.des,
                url: app.url,
                cover_url: app.thumb_url,
            },
            6 => MessageContent::File {
                title: app.title,
                attach_id: app.attach_id,
                file_ext: app.file_ext,
                total_len: app.total_len,
                aes_key: app.aes_key,
                cdn_url: app.cdn_attach_url,
                xml: body.to_string(),
                tp_url: app.tp_url,
                tp_auth_key: app.tp_auth_key,
            },
            8 => MessageContent::Sticker {
                md5: app.md5,
                cdn_url: if app.cdn_attach_url.starts_with("http://")
                    || app.cdn_attach_url.starts_with("https://")
                {
                    app.cdn_attach_url
                } else {
                    String::new()
                },
                encrypt_url: String::new(),
                aes_key: app.aes_key,
                width: 0,
                height: 0,
                xml: body.to_string(),
                tp_url: app.tp_url,
                tp_auth_key: app.tp_auth_key,
                extern_url: String::new(),
                thumb_url: app.thumb_url,
            },
            17 => MessageContent::Unsupported {
                msg_type: 49,
                label: "[实时位置共享]".into(),
            },
            19 | 24 => {
                if !app.record_item.trim().is_empty() {
                    let record = parse_chat_record_top_level(&app.record_item);
                    MessageContent::ChatRecord {
                        record,
                        raw_xml: body.to_string(),
                    }
                } else {
                    MessageContent::Link {
                        title: if app.title.is_empty() {
                            "[笔记]".into()
                        } else {
                            app.title
                        },
                        description: app.des,
                        url: app.url,
                        cover_url: app.thumb_url,
                    }
                }
            }
            5 => {
                if app.title.trim() == "邀请你加入群聊" {
                    return MessageContent::Link {
                        title: app.title,
                        description: app.des,
                        url: app.url,
                        cover_url: app.thumb_url,
                    };
                }
                let articles = parse_official_articles_xml(body);
                if articles.len() > 1
                    || (articles.len() == 1 && !articles[0].cover_url.trim().is_empty())
                {
                    MessageContent::OfficialArticles { articles }
                } else if !app.thumb_url.trim().is_empty()
                    && (!app.title.trim().is_empty() || !app.url.trim().is_empty())
                {
                    // Single link (`app_type=5`) with `<thumburl>` renders as a rich article card (`v6:articles.ts:55-57`).
                    MessageContent::OfficialArticles {
                        articles: vec![bridge_core::OfficialArticleItem {
                            title: app.title,
                            digest: app.des,
                            url: app.url,
                            cover_url: app.thumb_url,
                        }],
                    }
                } else {
                    MessageContent::Link {
                        title: app.title,
                        description: app.des,
                        url: app.url,
                        cover_url: app.thumb_url,
                    }
                }
            }
            33 | 36 => {
                let mp = parse_mini_program_xml(body);
                MessageContent::MiniApp {
                    app_name: mp.app_name,
                    title: if mp.title.is_empty() { app.title } else { mp.title },
                    description: mp.description,
                    web_url: mp.web_url,
                }
            }
            51 | 63 | 88 => {
                if let Some(ch) = parse_channels_xml(body) {
                    MessageContent::Channels {
                        nickname: ch.nickname,
                        description: ch.description,
                        cover_url: ch.cover_url,
                        object_id: ch.object_id,
                        duration_sec: ch.duration_sec,
                        is_live: ch.is_live,
                    }
                } else {
                    MessageContent::Unsupported {
                        msg_type: 49,
                        label: if app.title.is_empty() {
                            if app.app_type == 51 {
                                "[视频号]".into()
                            } else {
                                "[视频号直播]".into()
                            }
                        } else {
                            app.title
                        },
                    }
                }
            }
            53 => {
                let raw_title = app.title.trim();
                if !raw_title.is_empty() {
                    let (title, items) = if let Some(sol) = parse_solitaire(raw_title) {
                        (sol.title, sol.items)
                    } else {
                        let mut lines = raw_title
                            .lines()
                            .map(str::trim)
                            .filter(|l| !l.is_empty());
                        let head = lines.next().unwrap_or(raw_title).to_string();
                        let rest: Vec<String> = lines.map(ToString::to_string).collect();
                        (head, rest)
                    };
                    MessageContent::Solitaire {
                        title,
                        items,
                        raw_text: app.title,
                        raw_xml: body.to_string(),
                    }
                } else {
                    MessageContent::Unsupported {
                        msg_type: 49,
                        label: "[群接龙]".into(),
                    }
                }
            }
            92 | 97 => MessageContent::Link {
                title: if app.title.is_empty() {
                    "[卡片消息]".into()
                } else {
                    app.title
                },
                description: app.des,
                url: app.url,
                cover_url: app.thumb_url,
            },
            2000 => {
                if let Some(tr) = parse_transfer_xml(body) {
                    MessageContent::Transfer {
                        transfer_id: tr.transfer_id,
                        transaction_id: tr.transaction_id,
                        fee_desc: tr.fee_desc,
                        pay_memo: tr.pay_memo,
                        pay_sub_type: tr.pay_sub_type,
                        invalid_time: tr.invalid_time,
                        payer_username: tr.payer_username,
                        receiver_username: tr.receiver_username,
                    }
                } else {
                    MessageContent::Transfer {
                        transfer_id: String::new(),
                        transaction_id: String::new(),
                        fee_desc: String::new(),
                        pay_memo: String::new(),
                        pay_sub_type: 0,
                        invalid_time: String::new(),
                        payer_username: String::new(),
                        receiver_username: String::new(),
                    }
                }
            }
            2001 | 2003 => {
                if let Some(rp) = parse_red_packet_xml(body) {
                    MessageContent::RedPacket {
                        is_wecom: rp.is_wecom(),
                        send_id: rp.send_id,
                        native_url: rp.native_url,
                        wishing: rp.wishing,
                        title: rp.title,
                        scene_id: rp.scene_id,
                        cover_url: rp.cover_url,
                        xml: body.to_string(),
                    }
                } else {
                    MessageContent::Unsupported {
                        msg_type: 49,
                        label: "[红包]".into(),
                    }
                }
            }
            _ => {
                // Channels `<finderFeed`/`<finderLive` fallback for any app_type (`v6:WechatClient.ts:1103`).
                if (body.contains("<finderFeed") || body.contains("<finderLive"))
                    && let Some(ch) = parse_channels_xml(body)
                {
                    return MessageContent::Channels {
                        nickname: ch.nickname,
                        description: ch.description,
                        duration_sec: ch.duration_sec,
                        cover_url: ch.cover_url,
                        object_id: ch.object_id,
                        is_live: ch.is_live,
                    };
                }
                // Self-sent group red packets sometimes have PayMsgType=14 / unusual app_type
                if let Some(rp) = parse_red_packet_xml(body) {
                    return MessageContent::RedPacket {
                        is_wecom: rp.is_wecom(),
                        send_id: rp.send_id,
                        native_url: rp.native_url,
                        wishing: rp.wishing,
                        title: rp.title,
                        scene_id: rp.scene_id,
                        cover_url: rp.cover_url,
                        xml: body.to_string(),
                    };
                }
                MessageContent::Unsupported {
                    msg_type: 49,
                    label: if app.title.is_empty() {
                        format!("[应用消息 type={}]", app.app_type)
                    } else {
                        app.title
                    },
                }
            }
        };
    }

    MessageContent::Unsupported {
        msg_type: 49,
        label: "[应用消息]".into(),
    }
}

fn summarize_quoted_content(refer_type: i32, refer_content: &str) -> String {
    match refer_type {
        1 => refer_content.to_string(),
        3 => "[图片]".into(),
        34 => "[语音]".into(),
        42 | 66 => "[名片]".into(),
        43 | 62 => "[视频]".into(),
        47 => "[表情]".into(),
        48 => {
            if let Some(loc) = parse_location_xml(refer_content) {
                let name = if !loc.poi_name.is_empty() {
                    loc.poi_name
                } else {
                    loc.label
                };
                if name.is_empty() {
                    "[位置]".into()
                } else {
                    format!("[位置] {name}")
                }
            } else {
                "[位置]".into()
            }
        }
        49 => {
            if let Some(nested_q) = parse_quote(refer_content)
                && !nested_q.title.trim().is_empty()
            {
                return nested_q.title;
            }
            if let Some(app) = parse_app_msg(refer_content) {
                let title = app.title.trim();
                return match app.app_type {
                    6 => {
                        if title.is_empty() {
                            "[文件]".into()
                        } else {
                            format!("[文件] {title}")
                        }
                    }
                    19 | 24 => {
                        if title.is_empty() {
                            "[聊天记录]".into()
                        } else {
                            format!("[聊天记录] {title}")
                        }
                    }
                    33 | 36 => {
                        if title.is_empty() {
                            "[小程序]".into()
                        } else {
                            format!("[小程序] {title}")
                        }
                    }
                    2000 => "[转账]".into(),
                    2001 | 2003 => "[红包]".into(),
                    _ if !title.is_empty() => title.to_string(),
                    _ => "[引用消息]".into(),
                };
            }
            let trimmed = refer_content.trim();
            if trimmed.starts_with('<') {
                let plain = strip_xml_tags(trimmed);
                if plain.is_empty() {
                    "[引用消息]".into()
                } else {
                    plain.chars().take(120).collect()
                }
            } else if trimmed.is_empty() {
                "[引用消息]".into()
            } else {
                trimmed.to_string()
            }
        }
        _ => "[其他消息]".into(),
    }
}

fn strip_xml_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_string()
}

#[derive(Default)]
struct ParsedImgAttrs {
    aes_key: String,
    mid_url: String,
    thumb_url: String,
    hd_url: String,
    length: u64,
    hd_length: u64,
    tp_hd_url: String,
    tp_url: String,
    tp_thumb_url: String,
    tp_thumb_aes_key: String,
    tp_auth_key: String,
}

fn parse_img_attrs(xml: &str) -> ParsedImgAttrs {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut out = ParsedImgAttrs::default();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.name().as_ref().eq_ignore_ascii_case(b"img") {
                    for attr in e.attributes().flatten() {
                        let k = String::from_utf8_lossy(attr.key.as_ref()).to_ascii_lowercase();
                        let v = attr.unescape_value().unwrap_or_default();
                        match k.as_str() {
                            "aeskey" => out.aes_key = v.into_owned(),
                            "cdnmidimgurl" => out.mid_url = v.into_owned(),
                            "cdnthumburl" => out.thumb_url = v.into_owned(),
                            "cdnbigimgurl" => out.hd_url = v.into_owned(),
                            "length" => {
                                out.length = v.trim().parse().unwrap_or(0);
                            }
                            "hdlength" => {
                                out.hd_length = v.trim().parse().unwrap_or(0);
                            }
                            "tphdurl" => out.tp_hd_url = v.into_owned(),
                            "tpurl" => out.tp_url = v.into_owned(),
                            "tpthumburl" => out.tp_thumb_url = v.into_owned(),
                            "tpthumbaeskey" => out.tp_thumb_aes_key = v.into_owned(),
                            "tpauthkey" | "authkey" if out.tp_auth_key.is_empty() => {
                                out.tp_auth_key = v.into_owned();
                            }
                            _ => {}
                        }
                    }
                    break;
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

fn parse_voice_attrs(xml: &str) -> (u32, String, u64) {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let (mut dur, mut buf_id, mut len) = (0u32, String::new(), 0u64);
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.name().as_ref().eq_ignore_ascii_case(b"voicemsg") {
                    for attr in e.attributes().flatten() {
                        let k = String::from_utf8_lossy(attr.key.as_ref()).to_ascii_lowercase();
                        let v = attr.unescape_value().unwrap_or_default();
                        match k.as_str() {
                            "voicelength" => dur = v.parse().unwrap_or(0),
                            "bufid" => buf_id = v.into_owned(),
                            "length" => len = v.parse().unwrap_or(0),
                            _ => {}
                        }
                    }
                    break;
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    (dur, buf_id, len)
}

#[allow(clippy::type_complexity)]
fn parse_video_attrs(xml: &str) -> (u32, u64, String, String, u32, u32, String, String) {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let (
        mut dur,
        mut len,
        mut aes_key,
        mut cdn_url,
        mut width,
        mut height,
        mut tp_url,
        mut tp_auth,
    ) = (
        0u32,
        0u64,
        String::new(),
        String::new(),
        0u32,
        0u32,
        String::new(),
        String::new(),
    );
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.name().as_ref().eq_ignore_ascii_case(b"videomsg") {
                    for attr in e.attributes().flatten() {
                        let k = String::from_utf8_lossy(attr.key.as_ref()).to_ascii_lowercase();
                        let v = attr.unescape_value().unwrap_or_default();
                        match k.as_str() {
                            "playlength" => dur = v.trim().parse().unwrap_or(0),
                            "duration" if dur == 0 => dur = v.trim().parse().unwrap_or(0),
                            "length" => len = v.trim().parse().unwrap_or(0),
                            "aeskey" => aes_key = v.into_owned(),
                            "cdnvideourl" => cdn_url = v.into_owned(),
                            "cdnthumbwidth" => width = v.trim().parse().unwrap_or(0),
                            "width" if width == 0 => width = v.trim().parse().unwrap_or(0),
                            "cdnthumbheight" => height = v.trim().parse().unwrap_or(0),
                            "height" if height == 0 => height = v.trim().parse().unwrap_or(0),
                            "tpvideourl" => tp_url = v.into_owned(),
                            "tpurl" if tp_url.is_empty() => tp_url = v.into_owned(),
                            "tpauthkey" | "authkey" if tp_auth.is_empty() => {
                                tp_auth = v.into_owned();
                            }
                            _ => {}
                        }
                    }
                    break;
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    (dur, len, aes_key, cdn_url, width, height, tp_url, tp_auth)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::SkBuiltinString;

    #[test]
    fn group_openim_without_push_content_normalizes_cleanly() {
        let raw = RawAddMsg {
            msg_id: 2,
            new_msg_id: "2322497200000000348".into(),
            from_user_name: SkBuiltinString {
                string: "123456789@chatroom".into(),
            },
            to_user_name: SkBuiltinString {
                string: "wxid_self".into(),
            },
            msg_type: 1,
            content: SkBuiltinString {
                string: "259849858500000302@openim:\n你好群友".into(),
            },
            status: 3,
            img_status: 1,
            img_buf: None,
            create_time: 1700000100,
            msg_source: None,
            push_content: None,
            msg_seq: 1,
        };
        let msg = normalize_add_msg("wxid_self", &raw);
        assert!(msg.is_room);
        assert_eq!(msg.conversation_id, "123456789@chatroom");
        assert_eq!(msg.sender_id, "259849858500000302@openim");
        match msg.content {
            MessageContent::Text { text } => assert_eq!(text, "你好群友"),
            other => panic!("unexpected content: {other:?}"),
        }
    }

    #[test]
    fn extract_openim_push_nick_handles_both_spacing_and_none() {
        assert_eq!(extract_openim_push_nick(Some("KK : 你好")).as_deref(), Some("KK"));
        assert_eq!(extract_openim_push_nick(Some("KK: 你好")).as_deref(), Some("KK"));
        assert_eq!(extract_openim_push_nick(Some("无冒号推送")), None);
        assert_eq!(extract_openim_push_nick(None), None);
    }

    #[test]
    fn nested_quote_type_49_extracts_title_instead_of_raw_xml() {
        let xml = r#"<msg><appmsg><title>收到文件了</title><type>57</type><refermsg><type>49</type><svrid>123</svrid><displayname>张三</displayname><content>&lt;msg&gt;&lt;appmsg&gt;&lt;title&gt;report.pdf&lt;/title&gt;&lt;type&gt;6&lt;/type&gt;&lt;/appmsg&gt;&lt;/msg&gt;</content></refermsg></appmsg></msg>"#;
        match parse_app_content(xml) {
            MessageContent::Quote {
                text,
                refer_content,
                ..
            } => {
                assert_eq!(text, "收到文件了");
                assert_eq!(refer_content, "[文件] report.pdf");
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn app_type_74_upload_notice_is_silently_dropped() {
        let xml = r#"<msg><appmsg><title>bsp.war</title><type>74</type></appmsg></msg>"#;
        match parse_app_content(xml) {
            MessageContent::Unsupported { label, .. } => assert!(label.is_empty()),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn app_type_53_native_solitaire_without_hash_prefix_parses_as_solitaire() {
        let xml = "<msg><appmsg><title>📢 通知：请于9:30前完成用餐接龙！\n\n1. 综合部-刘敏\n2. 研发部-廖方俊</title><type>53</type></appmsg></msg>";
        match parse_app_content(xml) {
            MessageContent::Solitaire {
                title,
                items,
                raw_text,
                ..
            } => {
                assert_eq!(title, "📢 通知：请于9:30前完成用餐接龙！");
                assert_eq!(items.len(), 2);
                assert!(raw_text.contains("1. 综合部-刘敏"));
            }
            other => panic!("expected Solitaire, got: {other:?}"),
        }
    }
}

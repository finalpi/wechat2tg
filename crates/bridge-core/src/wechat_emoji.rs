use crate::html::escape_html;
use std::collections::HashMap;
use std::sync::OnceLock;

const CUSTOM_EMOJI_BUDGET: usize = 100;

#[derive(Debug, Clone, Copy)]
pub struct WechatCustomEmoji {
    pub id: &'static str,
    pub emoji: &'static str,
    pub canonical_alias: &'static str,
}

/// Complete 107-entry `WeChatPack` custom emoji table matching `v6` (`WechatCustomEmojiData.ts`),
/// including Simplified, Traditional, and English WeChat aliases.
const ENTRIES: &[(&[&str], &str, &str)] = &[
    (&["[调皮]", "[調皮]", "[Wink]"], "5461104672674683631", "😜"),
    (&["[发怒]", "[發怒]", "[Pout]"], "5461085779113550008", "😡"),
    (&["[666]", "[Awesome]"], "5460899399007738620", "🤘"),
    (
        &["[尴尬]", "[尷尬]", "[Awkward]"],
        "5460733226723055838",
        "😓",
    ),
    (
        &["[右哼哼]", "[Bah！R]", "[Bah!R]"],
        "5458396137448807499",
        "😙",
    ),
    (&["[勾引]", "[Beckon]"], "5460907817143639097", "👆"),
    (&["[啤酒]", "[Beer]"], "5460633282834078957", "🍺"),
    (&["[福]", "[Blessing]"], "5458842977256349782", "✴️"),
    (&["[囧]", "[Tension]"], "5461037572400618514", "😳"),
    (&["[炸弹]", "[炸彈]", "[Bomb]"], "5460795087137020284", "💣"),
    (&["[翻白眼]", "[Boring]"], "5461104445041416825", "😒"),
    (
        &["[裂开]", "[裂開]", "[Broken]"],
        "5461137327311036241",
        "➗",
    ),
    (&["[心碎]", "[BrokenHeart]"], "5460679466617412286", "💔"),
    (&["[再见]", "[再見]", "[Bye]"], "5460877559099039848", "👋"),
    (&["[蛋糕]", "[Cake]"], "5458765607715479315", "🎂"),
    (
        &["[偷笑]", "[偸笑]", "[Chuckle]"],
        "5460981218134727307",
        "😀",
    ),
    (&["[鼓掌]", "[Clap]"], "5461175324886702516", "👏"),
    (&["[菜刀]", "[Cleaver]"], "5460720917346787439", "🔪"),
    (&["[咖啡]", "[Coffee]"], "5461164677662776213", "☕️"),
    (
        &["[悠闲]", "[悠閒]", "[Loafer]"],
        "5460891406073602048",
        "🪖",
    ),
    (
        &["[皱眉]", "[皺眉]", "[Concerned]"],
        "5458403181195173438",
        "🙂",
    ),
    (&["[得意]", "[Chill]"], "5460717782020660500", "😎"),
    (&["[大哭]", "[Cry]"], "5460937594151902291", "😢"),
    (&["[晕]", "[暈]", "[Dizzy]"], "5460892320901635956", "😵"),
    (&["[旺柴]", "[Doge]"], "5460958283009367104", "🐶"),
    (&["[色]", "[Drool]"], "5460848838652730744", "😍"),
    (&["[困]", "[睏]", "[Drowsy]"], "5460997989982018233", "😣"),
    (&["[无语]", "[無語]", "[Duh]"], "5460928256892999837", "😦"),
    (&["[Emm]", "[emm]"], "5458909424695385409", "🤨"),
    (
        &["[捂脸]", "[捂臉]", "[Facepalm]"],
        "5460784783510478167",
        "🤦‍♂️",
    ),
    (
        &["[烟花]", "[煙花]", "[Fireworks]"],
        "5460882365167442273",
        "🎆",
    ),
    (&["[拳头]", "[拳頭]", "[Fist]"], "5461024283771804478", "👊"),
    (
        &["[脸红]", "[臉紅]", "[Flushed]"],
        "5460745291286191183",
        "😳",
    ),
    (
        &["[难过]", "[難過]", "[Frown]"],
        "5458458161071529226",
        "🙁",
    ),
    (&["[礼物]", "[禮物]", "[Gift]"], "5460852455015192929", "🎁"),
    (&["[加油]", "[GoForIt]"], "5460692617807273286", "⏩"),
    (&["[撇嘴]", "[Grimace]"], "5458587289263282763", "😬"),
    (&["[呲牙]", "[齜牙]", "[Grin]"], "5460647426161384342", "😁"),
    (&["[敲打]", "[Hammer]"], "5461003436000549708", "🔨"),
    (
        &["[笑脸]", "[笑臉]", "[Happy]"],
        "5460888309402180076",
        "😄",
    ),
    (
        &["[爱心]", "[愛心]", "[Heart]"],
        "5458536776152915607",
        "🧡",
    ),
    (&["[嘿哈]", "[Hey]"], "5460692712296552678", "👋"),
    (&["[拥抱]", "[擁抱]", "[Hug]"], "5458884501000167292", "🤗"),
    (&["[苦涩]", "[苦澀]", "[Hurt]"], "5461164523043953639", "🤕"),
    (&["[愉快]", "[Joyful]"], "5460773144149105846", "😊"),
    (&["[加油加油]"], "5461176407218461558", "😷"),
    (&["[亲亲]", "[親親]", "[Kiss]"], "5460885526263372258", "😘"),
    (&["[憨笑]", "[Laugh]"], "5461075814789422543", "😄"),
    (&["[失望]", "[Let Down]"], "5460758468245855760", "😞"),
    (
        &["[让我看看]", "[讓我看看]", "[LetMeSee]"],
        "5460769952988406018",
        "👀",
    ),
    (&["[嘴唇]", "[Lip]"], "5460839960955330377", "👄"),
    (
        &["[破涕为笑]", "[破涕為笑]", "[破涕爲笑]", "[Lol]"],
        "5461076158386805851",
        "😂",
    ),
    (&["[月亮]", "[Moon]"], "5460982051358383085", "🌃"),
    (
        &["[打脸]", "[打臉]", "[MyBad]"],
        "5460682077957528731",
        "😯",
    ),
    (&["[好的]", "[NoProb]"], "5460847730551168318", "👌"),
    (
        &["[抠鼻]", "[摳鼻]", "[DigNose]"],
        "5460792007645469635",
        "🤔",
    ),
    (&["[OK]", "[ok]"], "5460683014260399767", "👌"),
    (&["[天啊]", "[OMG]"], "5458885922634340755", "😲"),
    (&["[吃瓜]", "[Onlooker]"], "5458715455382363325", "👀"),
    (
        &["[红包]", "[紅包]", "[Packet]"],
        "5461015393189501988",
        "💸",
    ),
    (
        &["[惊恐]", "[驚恐]", "[Panic]"],
        "5461162925316121115",
        "🥵",
    ),
    (
        &["[庆祝]", "[慶祝]", "[Party]"],
        "5460865825248385943",
        "🎉",
    ),
    (
        &["[胜利]", "[勝利]", "[Victory]"],
        "5461001254157163459",
        "✌️",
    ),
    (&["[猪头]", "[豬頭]", "[Pig]"], "5460674016303913590", "🐷"),
    (
        &["[鄙视]", "[鄙視]", "[Lookdown]"],
        "5461054370017712628",
        "😤",
    ),
    (&["[便便]", "[Poop]"], "5458904902094823227", "💩"),
    (&["[吐]", "[Puke]"], "5461124859020975030", "🤮"),
    (
        &["[社会社会]", "[社會社會]", "[Respect]"],
        "5460769935808535689",
        "😎",
    ),
    (&["[玫瑰]", "[Rose]"], "5460792587466054500", "🌹"),
    (&["[抱拳]", "[Salute]"], "5461030301020986175", "👐"),
    (
        &["[咒骂]", "[咒罵]", "[Scold]"],
        "5460646794801192153",
        "🤬",
    ),
    (
        &["[发呆]", "[發呆]", "[Scowl]"],
        "5460700129705074818",
        "😲",
    ),
    (&["[抓狂]", "[Scream]"], "5461177377881070129", "😱"),
    (&["[握手]", "[Shake]"], "5460898363920620830", "🤝"),
    (&["[嘘]", "[噓]", "[Shhh]"], "5458506187395833205", "🤫"),
    (
        &["[疑问]", "[疑問]", "[Doubt]"],
        "5460780999644289849",
        "❓",
    ),
    (&["[委屈]", "[Wronged]"], "5460641924308278255", "☹️"),
    (&["[害羞]", "[Shy]"], "5460967843606567518", "🙈"),
    (&["[生病]", "[Sick]"], "5458811589635351983", "😷"),
    (
        &["[叹气]", "[嘆氣]", "[歎氣]", "[Sigh]"],
        "5458613428434246376",
        "😮‍💨",
    ),
    (
        &["[闭嘴]", "[閉嘴]", "[Shutup]"],
        "5458641959901993612",
        "🤐",
    ),
    (
        &["[骷髅]", "[骷髏]", "[Skull]"],
        "5460626337871961306",
        "💀",
    ),
    (&["[睡]", "[Sleep]"], "5460990039997553840", "😴"),
    (&["[白眼]", "[Slight]"], "5461069750295600055", "🙄"),
    (&["[阴险]", "[陰險]", "[Sly]"], "5460988317715668714", "😈"),
    (
        &["[机智]", "[機智]", "[Smart]"],
        "5461068238467111316",
        "🧠",
    ),
    (&["[微笑]", "[Smile]"], "5461028200781979412", "🙂"),
    (&["[奸笑]", "[Smirk]"], "5461015706722115391", "😏"),
    (&["[傲慢]", "[Smug]"], "5461065493983011417", "😕"),
    (&["[流泪]", "[流淚]", "[Sob]"], "5461139676658146553", "😭"),
    (&["[擦汗]", "[Relief]"], "5460654663181278358", "🙊"),
    (&["[太阳]", "[太陽]", "[Sun]"], "5460969179341397641", "☀️"),
    (
        &["[惊讶]", "[驚訝]", "[Surprised]"],
        "5460674149447900379",
        "😮",
    ),
    (&["[汗]", "[Sweats]"], "5461076656603011326", "😰"),
    (&["[快哭了]", "[Puling]"], "5461001632114286580", "☹️"),
    (
        &["[恐惧]", "[恐懼]", "[Terror]"],
        "5460748976368131722",
        "😱",
    ),
    (&["[弱]", "[Weak]"], "5461117196799318929", "👎"),
    (&["[强]", "[強]", "[Strong]"], "5460840862898462130", "👍"),
    (&["[衰]", "[BadLuck]"], "5460836250103585642", "🥶"),
    (
        &["[发抖]", "[發抖]", "[Tremble]"],
        "5460753030817259359",
        "🐧",
    ),
    (
        &["[坏笑]", "[壞笑]", "[Trick]"],
        "5458378236025119047",
        "😁",
    ),
    (
        &["[转圈]", "[轉圈]", "[Twirl]"],
        "5460672594669739564",
        "🐧",
    ),
    (&["[跳跳]", "[Waddle]"], "5460856994795626200", "💃"),
    (
        &["[可怜]", "[可憐]", "[Whimper]"],
        "5460904394054704058",
        "🥺",
    ),
    (&["[凋谢]", "[凋謝]", "[Wilt]"], "5458808175136349174", "🥀"),
    (&["[合十]", "[Worship]"], "5461130300744538968", "🤲"),
    (&["[哇]", "[Wow]"], "5460844333232037004", "😲"),
    (&["[耶]", "[Yeah!]"], "5460643711014672960", "✌️"),
];

/// Unmapped aliases (like `[發]` / `[爆竹]`) are kept verbatim in Telegram rendering matching
/// `v6:WechatCustomEmojiData.ts:4`. Keep `[發]` unicode reference accurate (`🀅`, U+1F005).
#[allow(dead_code)]
const UNICODE_ONLY_ENTRIES: &[(&[&str], &str)] = &[
    (&["[發]", "[发]", "[发财]", "[發財]", "[Rich]"], "🀅"),
    (&["[爆竹]", "[Firecracker]"], "🧨"),
];

fn emoji_map() -> &'static HashMap<&'static str, WechatCustomEmoji> {
    static MAP: OnceLock<HashMap<&'static str, WechatCustomEmoji>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut m = HashMap::with_capacity(300);
        for &(aliases, id, emoji) in ENTRIES {
            let canonical_alias = aliases.first().copied().unwrap_or("");
            for &alias in aliases {
                m.insert(
                    alias,
                    WechatCustomEmoji {
                        id,
                        emoji,
                        canonical_alias,
                    },
                );
            }
        }
        m
    })
}

fn emoji_by_id() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut m = HashMap::with_capacity(ENTRIES.len());
        for &(aliases, id, _) in ENTRIES {
            if let Some(&canonical) = aliases.first() {
                m.insert(id, canonical);
            }
        }
        m
    })
}

fn percent_encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~' | b'!');
        if keep {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn format_webp_emoji_link(canonical_alias: &str, display_alias: &str) -> String {
    let name = canonical_alias
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(canonical_alias);
    let encoded = percent_encode_uri_component(name);
    format!(
        "<a href=\"https://raw.githubusercontent.com/finalpi/wechat-emoji/main/{encoded}.webp\">{}</a>",
        escape_html(display_alias)
    )
}

/// Returns whether `TELEGRAM_EMOJI_FALLBACK` requests `.webp` links (`true` unless set to `"text"`).
pub fn emoji_fallback_links_enabled() -> bool {
    !std::env::var("TELEGRAM_EMOJI_FALLBACK")
        .ok()
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("text"))
}

#[allow(dead_code)]
fn unicode_fallback_map() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut m = HashMap::with_capacity(16);
        for &(aliases, emoji) in UNICODE_ONLY_ENTRIES {
            for &alias in aliases {
                m.insert(alias, emoji);
            }
        }
        m
    })
}

/// Converts WeChat bracket emoji aliases (e.g. `[得意][微笑]`) in Telegram HTML text nodes into
/// `<tg-emoji emoji-id="...">😎</tg-emoji>` (when `use_custom_emoji = true`), or `.webp` image
/// links when `emoji_picture = true` & `TELEGRAM_EMOJI_FALLBACK != "text"` (matching `v6:WechatCustomEmoji.ts`
/// and `EmojiUtils.ts:447-466`), preserving raw `[alias]` when disabled.
pub fn render_wechat_custom_emoji_html(html: &str, use_custom_emoji: bool) -> String {
    render_wechat_emoji_html_bounded(html, use_custom_emoji, true, None)
}

pub fn render_wechat_emoji_html(
    html: &str,
    use_custom_emoji: bool,
    emoji_picture: bool,
) -> String {
    render_wechat_emoji_html_bounded(html, use_custom_emoji, emoji_picture, None)
}

pub fn render_wechat_emoji_html_bounded(
    html: &str,
    use_custom_emoji: bool,
    _emoji_picture: bool,
    max_length: Option<usize>,
) -> String {
    let fallback_links = emoji_fallback_links_enabled();
    render_wechat_emoji_html_with_fallback(html, use_custom_emoji, fallback_links, max_length)
}

/// Renders WeChat emoji aliases as `<tg-emoji>` when `use_custom_emoji = true`, or falls back
/// to `.webp` links when `fallback_links = true` (independent of `emojiPicture`, matching
/// `v6:TelegramPresentation.ts:15-17` when `WECHAT_CUSTOM_EMOJI_ENABLED=true` & `TELEGRAM_EMOJI_FALLBACK != "text"`).
pub fn render_wechat_emoji_html_with_fallback(
    html: &str,
    use_custom_emoji: bool,
    fallback_links: bool,
    max_length: Option<usize>,
) -> String {
    let has_tg_emoji = html.contains("<tg-emoji");
    if !use_custom_emoji {
        if !html.contains('[') && !has_tg_emoji {
            return html.to_string();
        }
        // Match `v6:TelegramPresentation.ts:17-21`: convert `<tg-emoji>` (and aliases when
        // `fallback_links = true`) via `render_wechat_emoji_fallback_html` so `fallback=text`
        // renders canonical `[alias]` instead of misleading Unicode glyphs, falling back to
        // `strip_telegram_custom_emoji` only if expanding exceeds `max_length`.
        let rendered = render_wechat_emoji_fallback_html(html, fallback_links);
        if let Some(max_len) = max_length
            && crate::html::visible_utf16_len(&rendered) > max_len
        {
            let stripped = if has_tg_emoji {
                strip_telegram_custom_emoji(html)
            } else {
                html.to_string()
            };
            if crate::html::visible_utf16_len(&stripped) <= max_len {
                return stripped;
            }
        }
        return rendered;
    }
    if !html.contains('[') {
        return html.to_string();
    }
    let map = emoji_map();
    let mut out = String::with_capacity(html.len() + 64);
    let mut protected_depth: usize = 0;
    let existing_custom = html.matches("<tg-emoji").count();
    let mut remaining = CUSTOM_EMOJI_BUDGET.saturating_sub(existing_custom);
    let mut i = 0usize;
    let bytes = html.as_bytes();

    while i < bytes.len() {
        if bytes[i] == b'<'
            && let Some(rel_end) = html[i..].find('>')
        {
            let tag = &html[i..=i + rel_end];
            out.push_str(tag);
            let inner = tag[1..tag.len() - 1].trim();
            let is_close = inner.starts_with('/');
            let name_raw = inner
                .trim_start_matches('/')
                .split_whitespace()
                .next()
                .unwrap_or("");
            let name = name_raw.trim_end_matches('/').to_ascii_lowercase();
            let is_protected =
                matches!(name.as_str(), "a" | "code" | "pre" | "tg-emoji" | "tg-time");
            if is_protected {
                if is_close {
                    protected_depth = protected_depth.saturating_sub(1);
                } else if !inner.ends_with('/') {
                    protected_depth += 1;
                }
            }
            i += rel_end + 1;
            continue;
        }
        if protected_depth == 0
            && bytes[i] == b'['
            && let Some(rel_close) = html[i + 1..].find([']', '[', '<', '\r', '\n'])
            && html.as_bytes()[i + 1 + rel_close] == b']'
        {
            let alias = &html[i..=i + 1 + rel_close];
            if let Some(entry) = map.get(alias) {
                let fallback = escape_html(entry.emoji);
                if remaining > 0 {
                    remaining -= 1;
                    out.push_str("<tg-emoji emoji-id=\"");
                    out.push_str(entry.id);
                    out.push_str("\">");
                    out.push_str(&fallback);
                    out.push_str("</tg-emoji>");
                } else {
                    out.push_str(&fallback);
                }
                i += rel_close + 2;
                continue;
            }
        }
        let ch = html[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    if let Some(max_len) = max_length
        && crate::html::visible_utf16_len(&out) > max_len
        && crate::html::visible_utf16_len(html) <= max_len
    {
        return html.to_string();
    }
    out
}

/// Compatibility fallback renderer matching `v6:WechatCustomEmoji.ts:renderWechatEmojiFallbackHtml`.
/// Downgrades both `<tg-emoji>` spans and literal `[alias]` tokens to GitHub `.webp` links
/// (up to 100 links) when `links = true`, or to original `[alias]` text when `links = false`.
pub fn render_wechat_emoji_fallback_html(html: &str, links: bool) -> String {
    if !html.contains('[') && !html.contains("<tg-emoji") {
        return html.to_string();
    }
    let map = emoji_map();
    let by_id = emoji_by_id();
    let existing_links = html.matches("<a ").count() + html.matches("<a>").count();
    let mut remaining = CUSTOM_EMOJI_BUDGET.saturating_sub(existing_links);
    let mut out = String::with_capacity(html.len() + 64);
    let mut protected_depth: usize = 0;
    let mut i = 0usize;
    let bytes = html.as_bytes();

    while i < bytes.len() {
        if bytes[i] == b'<'
            && let Some(rel_end) = html[i..].find('>')
        {
            let tag = &html[i..=i + rel_end];
            let lower = tag.to_ascii_lowercase();
            if lower.starts_with("<tg-emoji") {
                let after_open = i + rel_end + 1;
                if let Some(close_rel) = html[after_open..].to_ascii_lowercase().find("</tg-emoji>")
                {
                    let fallback = &html[after_open..after_open + close_rel];
                    let id = tag
                        .split("emoji-id")
                        .nth(1)
                        .and_then(|s| s.split(['"', '\'']).nth(1))
                        .unwrap_or("");
                    if let Some(&canonical) = by_id.get(id)
                        && protected_depth == 0
                    {
                        if links && remaining > 0 {
                            remaining -= 1;
                            out.push_str(&format_webp_emoji_link(canonical, canonical));
                        } else {
                            out.push_str(&escape_html(canonical));
                        }
                    } else {
                        out.push_str(fallback);
                    }
                    i = after_open + close_rel + "</tg-emoji>".len();
                    continue;
                }
            }
            out.push_str(tag);
            let inner = tag[1..tag.len() - 1].trim();
            let is_close = inner.starts_with('/');
            let name = inner
                .trim_start_matches('/')
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches('/')
                .to_ascii_lowercase();
            if matches!(name.as_str(), "a" | "code" | "pre" | "tg-emoji" | "tg-time") {
                if is_close {
                    protected_depth = protected_depth.saturating_sub(1);
                } else if !inner.ends_with('/') {
                    protected_depth += 1;
                }
            }
            i += rel_end + 1;
            continue;
        }
        if protected_depth == 0
            && bytes[i] == b'['
            && let Some(rel_close) = html[i + 1..].find([']', '[', '<', '\r', '\n'])
            && html.as_bytes()[i + 1 + rel_close] == b']'
        {
            let alias = &html[i..=i + 1 + rel_close];
            if let Some(entry) = map.get(alias) {
                if links && remaining > 0 {
                    remaining -= 1;
                    out.push_str(&format_webp_emoji_link(entry.canonical_alias, alias));
                } else {
                    out.push_str(&escape_html(alias));
                }
                i += rel_close + 2;
                continue;
            }
        }
        let ch = html[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Strips `<tg-emoji emoji-id="...">...</tg-emoji>` wrappers while keeping the inner Unicode fallback
/// emoji, used when Telegram rejects custom emoji entities for non-Premium bots/chats.
pub fn strip_telegram_custom_emoji(html: &str) -> String {
    if !html.contains("<tg-emoji") {
        return html.to_string();
    }
    let mut out = String::with_capacity(html.len());
    let mut i = 0usize;
    while i < html.len() {
        if html[i..].starts_with("<tg-emoji")
            && let Some(end) = html[i..].find('>')
        {
            i += end + 1;
            continue;
        }
        if html[i..].starts_with("</tg-emoji>") {
            i += "</tg-emoji>".len();
            continue;
        }
        let ch = html[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_wechat_custom_emojis_and_respects_protected_tags() {
        let input = "<b>我</b>\n[得意][撇嘴][微笑][發][爆竹][紅包] <code>[大哭]</code>";
        let rendered = render_wechat_custom_emoji_html(input, true);
        assert!(rendered.contains(r#"<tg-emoji emoji-id="5460717782020660500">😎</tg-emoji>"#));
        assert!(rendered.contains(r#"<tg-emoji emoji-id="5458587289263282763">😬</tg-emoji>"#));
        assert!(rendered.contains(r#"<tg-emoji emoji-id="5461028200781979412">🙂</tg-emoji>"#));
        assert!(rendered.contains(r#"<tg-emoji emoji-id="5461015393189501988">💸</tg-emoji>"#));
        assert!(rendered.contains("[發][爆竹]"));
        assert!(rendered.contains("<code>[大哭]</code>"));

        let stripped = strip_telegram_custom_emoji(&rendered);
        assert_eq!(stripped, "<b>我</b>\n😎😬🙂[發][爆竹]💸 <code>[大哭]</code>");
    }
}

/// Telegram offsets count UTF-16 units. Only a known custom document id can
/// turn an emoji back into a WeChat alias; ordinary glyphs stay untouched.
pub fn restore_wechat_aliases(text: &str, mut spans: Vec<(usize, usize, String)>) -> String {
    let mut offsets = vec![None; text.encode_utf16().count() + 1];
    let mut n = 0;
    for (byte, ch) in text.char_indices() {
        offsets[n] = Some(byte);
        n += ch.len_utf16();
    }
    offsets[n] = Some(text.len());
    spans.sort_by_key(|s| s.0);
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    for (start, len, id) in spans {
        let Some(end) = start.checked_add(len) else {
            continue;
        };
        let (Some(&Some(a)), Some(&Some(b))) = (offsets.get(start), offsets.get(end)) else {
            continue;
        };
        if a < cursor || b <= a {
            continue;
        }
        let Some((aliases, _, emoji)) = ENTRIES.iter().find(|(_, known, _)| *known == id) else {
            continue;
        };
        let glyph = &text[a..b];
        let without_style = |s: &str| s.replace(['\u{fe0e}', '\u{fe0f}'], "");
        if without_style(glyph) != without_style(emoji) && !single_emoji(glyph) {
            continue;
        }
        output.push_str(&text[cursor..a]);
        output.push_str(aliases[0]);
        cursor = b;
    }
    output.push_str(&text[cursor..]);
    if output.starts_with("\\/") {
        output.remove(0);
    }
    output
}

pub fn may_have_pack_emoji(text: &str) -> bool {
    static FALLBACKS: OnceLock<std::collections::HashSet<char>> = OnceLock::new();
    let chars = FALLBACKS.get_or_init(|| {
        ENTRIES
            .iter()
            .filter_map(|(_, _, e)| e.chars().next())
            .collect()
    });
    text.chars().any(|ch| chars.contains(&ch))
}

fn single_emoji(s: &str) -> bool {
    s.split('\u{200d}').all(|segment| {
        let mut chars = segment.chars();
        matches!(
            chars.next(),
            Some('\u{1f000}'..='\u{1faff}' | '\u{2600}'..='\u{27bf}')
        ) && chars.all(|c| matches!(c, '\u{fe0e}' | '\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}'))
    })
}

#[test]
fn reverse_mapping_uses_ids_and_utf16_not_plain_emoji() {
    let smile = "5461028200781979412".to_owned();
    assert_eq!(
        restore_wechat_aliases("🙂🙂", vec![(2, 2, smile.clone())]),
        "🙂[微笑]"
    );
    assert_eq!(
        restore_wechat_aliases("🙂abc", vec![(1, 2, smile.clone()), (2, 3, smile.clone())]),
        "🙂abc"
    );
    assert_eq!(
        restore_wechat_aliases("\\/🙂🙂", vec![(2, 2, smile.clone()), (2, 2, smile)]),
        "/[微笑]🙂"
    );
    assert_eq!(restore_wechat_aliases("🙂", vec![]), "🙂");
}

#[test]
fn fallback_links_preserve_existing_tg_emoji_as_webp_links() {
    let custom = render_wechat_emoji_html_with_fallback("hi [微笑]", true, true, None);
    assert!(custom.contains("<tg-emoji"));
    let downgraded = render_wechat_emoji_html_with_fallback(&custom, false, true, None);
    assert!(
        downgraded.contains("<a href=\"") && !downgraded.contains("<tg-emoji"),
        "expected .webp link fallback for existing <tg-emoji>, got: {downgraded}"
    );
    let text_only = render_wechat_emoji_html_with_fallback(&custom, false, false, None);
    assert!(
        text_only.contains("[微笑]") && !text_only.contains("<tg-emoji") && !text_only.contains("<a href=\""),
        "expected canonical [微笑] text fallback, got: {text_only}"
    );
}

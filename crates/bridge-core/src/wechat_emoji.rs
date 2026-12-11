use crate::html::escape_html;
use std::collections::HashMap;
use std::sync::OnceLock;

const CUSTOM_EMOJI_BUDGET: usize = 100;

#[derive(Debug, Clone, Copy)]
pub struct WechatCustomEmoji {
    pub id: &'static str,
    pub emoji: &'static str,
}

/// Complete 107-entry `WeChatPack` custom emoji table matching `v6` (`WechatCustomEmojiData.ts`).
const ENTRIES: &[(&[&str], &str, &str)] = &[
    (&["[调皮]", "[Wink]"], "5461104672674683631", "😜"),
    (&["[发怒]", "[Pout]"], "5461085779113550008", "😡"),
    (&["[666]", "[Awesome]"], "5460899399007738620", "🤘"),
    (&["[尴尬]", "[Awkward]"], "5460733226723055838", "😓"),
    (&["[右哼哼]", "[Bah！R]"], "5458396137448807499", "😙"),
    (&["[勾引]", "[Beckon]"], "5460907817143639097", "👆"),
    (&["[啤酒]", "[Beer]"], "5460633282834078957", "🍺"),
    (&["[福]", "[Blessing]"], "5458842977256349782", "✴️"),
    (&["[囧]", "[Tension]"], "5461037572400618514", "😳"),
    (&["[炸弹]", "[Bomb]"], "5460795087137020284", "💣"),
    (&["[翻白眼]", "[Boring]"], "5461104445041416825", "😒"),
    (&["[裂开]", "[Broken]"], "5461137327311036241", "➗"),
    (&["[心碎]", "[BrokenHeart]"], "5460679466617412286", "💔"),
    (&["[再见]", "[Bye]"], "5460877559099039848", "👋"),
    (&["[蛋糕]", "[Cake]"], "5458765607715479315", "🎂"),
    (&["[偷笑]", "[Chuckle]"], "5460981218134727307", "😀"),
    (&["[鼓掌]", "[Clap]"], "5461175324886702516", "👏"),
    (&["[菜刀]", "[Cleaver]"], "5460720917346787439", "🔪"),
    (&["[咖啡]", "[Coffee]"], "5461164677662776213", "☕️"),
    (&["[悠闲]", "[Loafer]"], "5460891406073602048", "🪖"),
    (&["[皱眉]", "[Concerned]"], "5458403181195173438", "🙂"),
    (&["[得意]", "[Chill]"], "5460717782020660500", "😎"),
    (&["[大哭]", "[Cry]"], "5460937594151902291", "😢"),
    (&["[晕]", "[Dizzy]"], "5460892320901635956", "😵"),
    (&["[旺柴]", "[Doge]"], "5460958283009367104", "🐶"),
    (&["[色]", "[Drool]"], "5460848838652730744", "😍"),
    (&["[困]", "[Drowsy]"], "5460997989982018233", "😣"),
    (&["[无语]", "[Duh]"], "5460928256892999837", "😦"),
    (&["[Emm]"], "5458909424695385409", "🤨"),
    (&["[捂脸]", "[Facepalm]"], "5460784783510478167", "🤦‍♂️"),
    (&["[烟花]", "[Fireworks]"], "5460882365167442273", "🎆"),
    (&["[拳头]", "[Fist]"], "5461024283771804478", "👊"),
    (&["[脸红]", "[Flushed]"], "5460745291286191183", "😳"),
    (&["[难过]", "[Frown]"], "5458458161071529226", "🙁"),
    (&["[礼物]", "[Gift]"], "5460852455015192929", "🎁"),
    (&["[加油]", "[GoForIt]"], "5460692617807273286", "⏩"),
    (&["[撇嘴]", "[Grimace]"], "5458587289263282763", "😬"),
    (&["[呲牙]", "[Grin]"], "5460647426161384342", "😁"),
    (&["[敲打]", "[Hammer]"], "5461003436000549708", "🔨"),
    (&["[笑脸]", "[Happy]"], "5460888309402180076", "😄"),
    (&["[爱心]", "[Heart]"], "5458536776152915607", "🧡"),
    (&["[嘿哈]", "[Hey]"], "5460692712296552678", "👋"),
    (&["[拥抱]", "[Hug]"], "5458884501000167292", "🤗"),
    (&["[苦涩]", "[Hurt]"], "5461164523043953639", "🤕"),
    (&["[愉快]", "[Joyful]"], "5460773144149105846", "😊"),
    (&["[加油加油]"], "5461176407218461558", "😷"),
    (&["[亲亲]", "[Kiss]"], "5460885526263372258", "😘"),
    (&["[憨笑]", "[Laugh]"], "5461075814789422543", "😄"),
    (&["[失望]", "[Let Down]"], "5460758468245855760", "😞"),
    (&["[让我看看]", "[LetMeSee]"], "5460769952988406018", "👀"),
    (&["[嘴唇]", "[Lip]"], "5460839960955330377", "👄"),
    (&["[破涕为笑]", "[Lol]"], "5461076158386805851", "😂"),
    (&["[月亮]", "[Moon]"], "5460982051358383085", "🌃"),
    (&["[打脸]", "[MyBad]"], "5460682077957528731", "😯"),
    (&["[好的]", "[NoProb]"], "5460847730551168318", "👌"),
    (&["[抠鼻]", "[DigNose]"], "5460792007645469635", "🤔"),
    (&["[OK]"], "5460683014260399767", "👌"),
    (&["[天啊]", "[OMG]"], "5458885922634340755", "😲"),
    (&["[吃瓜]", "[Onlooker]"], "5458715455382363325", "👀"),
    (&["[红包]", "[Packet]"], "5461015393189501988", "💸"),
    (&["[惊恐]", "[Panic]"], "5461162925316121115", "🥵"),
    (&["[庆祝]", "[Party]"], "5460865825248385943", "🎉"),
    (&["[胜利]", "[Victory]"], "5461001254157163459", "✌️"),
    (&["[猪头]", "[Pig]"], "5460674016303913590", "🐷"),
    (&["[鄙视]", "[Lookdown]"], "5461054370017712628", "😤"),
    (&["[便便]", "[Poop]"], "5458904902094823227", "💩"),
    (&["[吐]", "[Puke]"], "5461124859020975030", "🤮"),
    (&["[社会社会]", "[Respect]"], "5460769935808535689", "😎"),
    (&["[玫瑰]", "[Rose]"], "5460792587466054500", "🌹"),
    (&["[抱拳]", "[Salute]"], "5461030301020986175", "👐"),
    (&["[咒骂]", "[Scold]"], "5460646794801192153", "🤬"),
    (&["[发呆]", "[Scowl]"], "5460700129705074818", "😲"),
    (&["[抓狂]", "[Scream]"], "5461177377881070129", "😱"),
    (&["[握手]", "[Shake]"], "5460898363920620830", "🤝"),
    (&["[嘘]", "[Shhh]"], "5458506187395833205", "🤫"),
    (&["[疑问]", "[Doubt]"], "5460780999644289849", "❓"),
    (&["[委屈]", "[Wronged]"], "5460641924308278255", "☹️"),
    (&["[害羞]", "[Shy]"], "5460967843606567518", "🙈"),
    (&["[生病]", "[Sick]"], "5458811589635351983", "😷"),
    (&["[叹气]", "[Sigh]"], "5458613428434246376", "😮‍💨"),
    (&["[闭嘴]", "[Shutup]"], "5458641959901993612", "🤐"),
    (&["[骷髅]", "[Skull]"], "5460626337871961306", "💀"),
    (&["[睡]", "[Sleep]"], "5460990039997553840", "😴"),
    (&["[白眼]", "[Slight]"], "5461069750295600055", "🙄"),
    (&["[阴险]", "[Sly]"], "5460988317715668714", "😈"),
    (&["[机智]", "[Smart]"], "5461068238467111316", "🧠"),
    (&["[微笑]", "[Smile]"], "5461028200781979412", "🙂"),
    (&["[奸笑]", "[Smirk]"], "5461015706722115391", "😏"),
    (&["[傲慢]", "[Smug]"], "5461065493983011417", "😕"),
    (&["[流泪]", "[Sob]"], "5461139676658146553", "😭"),
    (&["[擦汗]", "[Relief]"], "5460654663181278358", "🙊"),
    (&["[太阳]", "[Sun]"], "5460969179341397641", "☀️"),
    (&["[惊讶]", "[Surprised]"], "5460674149447900379", "😮"),
    (&["[汗]", "[Sweats]"], "5461076656603011326", "😰"),
    (&["[快哭了]", "[Puling]"], "5461001632114286580", "☹️"),
    (&["[恐惧]", "[Terror]"], "5460748976368131722", "😱"),
    (&["[弱]", "[Weak]"], "5461117196799318929", "👎"),
    (&["[强]", "[Strong]"], "5460840862898462130", "👍"),
    (&["[衰]", "[BadLuck]"], "5460836250103585642", "🥶"),
    (&["[发抖]", "[Tremble]"], "5460753030817259359", "🐧"),
    (&["[坏笑]", "[Trick]"], "5458378236025119047", "😁"),
    (&["[转圈]", "[Twirl]"], "5460672594669739564", "🐧"),
    (&["[跳跳]", "[Waddle]"], "5460856994795626200", "💃"),
    (&["[可怜]", "[Whimper]"], "5460904394054704058", "🥺"),
    (&["[凋谢]", "[Wilt]"], "5458808175136349174", "🥀"),
    (&["[合十]", "[Worship]"], "5461130300744538968", "🤲"),
    (&["[哇]", "[Wow]"], "5460844333232037004", "😲"),
    (&["[耶]", "[Yeah!]"], "5460643711014672960", "✌️"),
];

fn emoji_map() -> &'static HashMap<&'static str, WechatCustomEmoji> {
    static MAP: OnceLock<HashMap<&'static str, WechatCustomEmoji>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut m = HashMap::with_capacity(220);
        for &(aliases, id, emoji) in ENTRIES {
            for &alias in aliases {
                m.insert(alias, WechatCustomEmoji { id, emoji });
            }
        }
        m
    })
}

/// Converts WeChat bracket emoji aliases (e.g. `[得意][微笑]`) in Telegram HTML text nodes into
/// `<tg-emoji emoji-id="...">😎</tg-emoji>` (when `use_custom_emoji = true`) or Unicode fallbacks
/// (`😎🙂`), skipping HTML tags and protected elements (`<a>`, `<code>`, `<pre>`, `<tg-emoji>`).
pub fn render_wechat_custom_emoji_html(html: &str, use_custom_emoji: bool) -> String {
    if !html.contains('[') {
        return html.to_string();
    }
    let map = emoji_map();
    let mut out = String::with_capacity(html.len() + 64);
    let mut protected_depth: usize = 0;
    let mut remaining = CUSTOM_EMOJI_BUDGET;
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
            let name_raw = inner.trim_start_matches('/').split_whitespace().next().unwrap_or("");
            let name = name_raw.trim_end_matches('/').to_ascii_lowercase();
            let is_protected = matches!(name.as_str(), "a" | "code" | "pre" | "tg-emoji" | "tg-time");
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
                if use_custom_emoji && remaining > 0 {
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
        let input = "<b>我</b>\n[得意][撇嘴][微笑] <code>[大哭]</code>";
        let rendered = render_wechat_custom_emoji_html(input, true);
        assert!(rendered.contains(r#"<tg-emoji emoji-id="5460717782020660500">😎</tg-emoji>"#));
        assert!(rendered.contains(r#"<tg-emoji emoji-id="5458587289263282763">😬</tg-emoji>"#));
        assert!(rendered.contains(r#"<tg-emoji emoji-id="5461028200781979412">🙂</tg-emoji>"#));
        assert!(rendered.contains("<code>[大哭]</code>"));

        let stripped = strip_telegram_custom_emoji(&rendered);
        assert_eq!(stripped, "<b>我</b>\n😎😬🙂 <code>[大哭]</code>");
    }
}

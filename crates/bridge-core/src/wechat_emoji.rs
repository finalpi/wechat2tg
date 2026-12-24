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

/// Complete 110-entry HD `wechat_emoji_hd_by_wx2tg_leat_bot` custom emoji table
/// (100x100 lossless transparent WebP, no white halo), including Simplified,
/// Traditional, and English WeChat aliases — now covering `[發]` and `[爆竹]`.
const ENTRIES: &[(&[&str], &str, &str)] = &[
    (&["[微笑]", "[Smile]"], "6145346439565288409", "🙂"),
    (&["[撇嘴]", "[Grimace]"], "6143007155562750163", "😬"),
    (&["[色]", "[Drool]"], "6145693198044898632", "😍"),
    (&["[发呆]", "[發呆]", "[Scowl]"], "6143311685923905904", "😲"),
    (&["[得意]", "[Chill]"], "6143233740857418555", "😎"),
    (&["[流泪]", "[流淚]", "[Sob]"], "6145690672604128416", "😭"),
    (&["[害羞]", "[Shy]"], "6143047584089907143", "🙈"),
    (&["[闭嘴]", "[閉嘴]", "[Shutup]"], "6145349587776315257", "🤐"),
    (&["[睡]", "[Sleep]"], "6143391658214961488", "😴"),
    (&["[大哭]", "[Cry]"], "6143304049472055175", "😢"),
    (&["[尴尬]", "[尷尬]", "[Awkward]"], "6143173933437822823", "😓"),
    (&["[发怒]", "[發怒]", "[Pout]"], "6145161871935677042", "😡"),
    (&["[调皮]", "[調皮]", "[Wink]"], "6145244077609723118", "😜"),
    (&["[呲牙]", "[齜牙]", "[Grin]"], "6143016565836097191", "😁"),
    (&["[惊讶]", "[驚訝]", "[Surprised]"], "6143457512948507678", "😮"),
    (&["[难过]", "[難過]", "[Frown]"], "6145543011628491470", "🙁"),
    (&["[囧]", "[Tension]"], "6143005201352630897", "😳"),
    (&["[抓狂]", "[Scream]"], "6145228809000984728", "😱"),
    (&["[吐]", "[Puke]"], "6145368734740520947", "🤮"),
    (&["[偷笑]", "[偸笑]", "[Chuckle]"], "6145174847031881303", "😀"),
    (&["[愉快]", "[Joyful]"], "6143175569820363296", "😊"),
    (&["[白眼]", "[Slight]"], "6145723155441788428", "🙄"),
    (&["[傲慢]", "[Smug]"], "6145547087552454955", "😕"),
    (&["[困]", "[睏]", "[Drowsy]"], "6145720582756376711", "😣"),
    (&["[惊恐]", "[驚恐]", "[Panic]"], "6142927359365358192", "🥵"),
    (&["[憨笑]", "[Laugh]"], "6143243580627494113", "😄"),
    (&["[悠闲]", "[悠閒]", "[Loafer]"], "6143221251092522652", "🪖"),
    (&["[咒骂]", "[咒罵]", "[Scold]"], "6142964476472731266", "🤬"),
    (&["[疑问]", "[疑問]", "[Doubt]"], "6142974818753979783", "❓"),
    (&["[嘘]", "[噓]", "[Shhh]"], "6145403317817188463", "🤫"),
    (&["[晕]", "[暈]", "[Dizzy]"], "6143468486589947669", "😵"),
    (&["[衰]", "[BadLuck]"], "6145634511611769639", "🥶"),
    (&["[骷髅]", "[骷髏]", "[Skull]"], "6143114491090445571", "💀"),
    (&["[敲打]", "[Hammer]"], "6143449923741294903", "🔨"),
    (&["[再见]", "[再見]", "[Bye]"], "6145687614587412106", "👋"),
    (&["[擦汗]", "[Relief]"], "6143001782558665444", "🙊"),
    (&["[抠鼻]", "[摳鼻]", "[DigNose]"], "6143126018782668024", "🤔"),
    (&["[鼓掌]", "[Clap]"], "6143325446999123432", "👏"),
    (&["[坏笑]", "[壞笑]", "[Trick]"], "6145618633117671030", "😁"),
    (&["[右哼哼]", "[Bah！R]", "[Bah!R]"], "6145496084815815181", "😙"),
    (&["[鄙视]", "[鄙視]", "[Lookdown]"], "6145384656184287916", "😤"),
    (&["[委屈]", "[Wronged]"], "6143202645294196141", "☹️"),
    (&["[快哭了]", "[Puling]"], "6145163997944487947", "☹️"),
    (&["[阴险]", "[陰險]", "[Sly]"], "6143110956332360737", "😈"),
    (&["[亲亲]", "[親親]", "[Kiss]"], "6145604060293637311", "😘"),
    (&["[可怜]", "[可憐]", "[Whimper]"], "6143058115349717752", "🥺"),
    (&["[笑脸]", "[笑臉]", "[Happy]"], "6145218823202021621", "😄"),
    (&["[生病]", "[Sick]"], "6142914345614450657", "😷"),
    (&["[脸红]", "[臉紅]", "[Flushed]"], "6143280959727871367", "😳"),
    (&["[破涕为笑]", "[破涕為笑]", "[破涕爲笑]", "[Lol]"], "6143114164672931066", "😂"),
    (&["[恐惧]", "[恐懼]", "[Terror]"], "6143380143407638557", "😱"),
    (&["[失望]", "[Let Down]"], "6142966138625074889", "😞"),
    (&["[无语]", "[無語]", "[Duh]"], "6145379613892682554", "😦"),
    (&["[嘿哈]", "[Hey]"], "6145422898573091763", "👋"),
    (&["[捂脸]", "[捂臉]", "[Facepalm]"], "6145651901934346943", "🤦‍♂️"),
    (&["[奸笑]", "[Smirk]"], "6145499799962536737", "😏"),
    (&["[机智]", "[機智]", "[Smart]"], "6145497416255684658", "🧠"),
    (&["[皱眉]", "[皺眉]", "[Concerned]"], "6145560092713426955", "🙂"),
    (&["[耶]", "[Yeah!]"], "6145358027387053634", "✌️"),
    (&["[吃瓜]", "[Onlooker]"], "6142933479693755245", "👀"),
    (&["[加油]", "[GoForIt]"], "6145332725734712384", "⏩"),
    (&["[加油加油]"], "6145475159735148310", "😷"),
    (&["[汗]", "[Sweats]"], "6145376315357798414", "😰"),
    (&["[天啊]", "[OMG]"], "6145179262258257834", "😲"),
    (&["[Emm]", "[emm]"], "6145571521621401181", "🤨"),
    (&["[社会社会]", "[社會社會]", "[Respect]"], "6145420051009774331", "😎"),
    (&["[旺柴]", "[Doge]"], "6145342148892959905", "🐶"),
    (&["[好的]", "[NoProb]"], "6143464797213042511", "👌"),
    (&["[打脸]", "[打臉]", "[MyBad]"], "6143432215591134102", "😯"),
    (&["[哇]", "[Wow]"], "6145594392322253235", "😲"),
    (&["[翻白眼]", "[Boring]"], "6143056599226263043", "😒"),
    (&["[666]", "[Awesome]"], "6145288788219273608", "🤘"),
    (&["[让我看看]", "[讓我看看]", "[LetMeSee]"], "6145338257652589448", "👀"),
    (&["[叹气]", "[嘆氣]", "[歎氣]", "[Sigh]"], "6145247943080288155", "😮‍💨"),
    (&["[苦涩]", "[苦澀]", "[Hurt]"], "6145191004698845378", "🤕"),
    (&["[裂开]", "[裂開]", "[Broken]"], "6145408561972258004", "➗"),
    (&["[嘴唇]", "[Lip]"], "6145548771179635525", "👄"),
    (&["[爱心]", "[愛心]", "[Heart]"], "6145665890642829887", "🧡"),
    (&["[心碎]", "[BrokenHeart]"], "6143328758418907859", "💔"),
    (&["[拥抱]", "[擁抱]", "[Hug]"], "6143455855091130539", "🤗"),
    (&["[强]", "[強]", "[Strong]"], "6145626973944161106", "👍"),
    (&["[弱]", "[Weak]"], "6145672809835143920", "👎"),
    (&["[握手]", "[Shake]"], "6143349593305259680", "🤝"),
    (&["[胜利]", "[勝利]", "[Victory]"], "6143390786336596093", "✌️"),
    (&["[抱拳]", "[Salute]"], "6143208104197631382", "👐"),
    (&["[勾引]", "[Beckon]"], "6143378150542812061", "👆"),
    (&["[拳头]", "[拳頭]", "[Fist]"], "6145599876995490015", "👊"),
    (&["[OK]", "[ok]"], "6143311179117765753", "👌"),
    (&["[合十]", "[Worship]"], "6143183863402211751", "🤲"),
    (&["[啤酒]", "[Beer]"], "6145282573401596836", "🍺"),
    (&["[咖啡]", "[Coffee]"], "6143246698773750845", "☕️"),
    (&["[蛋糕]", "[Cake]"], "6145433000336170847", "🎂"),
    (&["[玫瑰]", "[Rose]"], "6145574188796093339", "🌹"),
    (&["[凋谢]", "[凋謝]", "[Wilt]"], "6142933114621535072", "🥀"),
    (&["[菜刀]", "[Cleaver]"], "6143174659287294383", "🔪"),
    (&["[炸弹]", "[炸彈]", "[Bomb]"], "6145543810492408620", "💣"),
    (&["[便便]", "[Poop]"], "6143311952211879990", "💩"),
    (&["[月亮]", "[Moon]"], "6145720389482848583", "🌃"),
    (&["[太阳]", "[太陽]", "[Sun]"], "6145473626431825703", "☀️"),
    (&["[庆祝]", "[慶祝]", "[Party]"], "6145507651162742799", "🎉"),
    (&["[礼物]", "[禮物]", "[Gift]"], "6143319008843146229", "🎁"),
    (&["[红包]", "[紅包]", "[Packet]"], "6143041511006154775", "💸"),
    (&["[發]", "[发]", "[发财]", "[發財]", "[Rich]"], "6143300660742858538", "🀄"),
    (&["[福]", "[Blessing]"], "6145300221422215631", "✴️"),
    (&["[烟花]", "[煙花]", "[Fireworks]"], "6143307850518112012", "🎆"),
    (&["[爆竹]", "[Firecracker]"], "6143057685852988668", "🧨"),
    (&["[猪头]", "[豬頭]", "[Pig]"], "6145453156617692661", "🐷"),
    (&["[跳跳]", "[Waddle]"], "6145238081835379095", "💃"),
    (&["[发抖]", "[發抖]", "[Tremble]"], "6145720419547619861", "🐧"),
    (&["[转圈]", "[轉圈]", "[Twirl]"], "6145678848559161288", "🐧"),
];

/// Legacy `WeChatPack` IDs kept solely for reverse-lookup (Telegram -> WeChat & fallback link downgrade).
const LEGACY_ENTRIES: &[(&str, &str, &str)] = &[
    ("5461104672674683631", "[调皮]", "😜"),
    ("5461085779113550008", "[发怒]", "😡"),
    ("5460899399007738620", "[666]", "🤘"),
    ("5460733226723055838", "[尴尬]", "😓"),
    ("5458396137448807499", "[右哼哼]", "😙"),
    ("5460907817143639097", "[勾引]", "👆"),
    ("5460633282834078957", "[啤酒]", "🍺"),
    ("5458842977256349782", "[福]", "✴️"),
    ("5461037572400618514", "[囧]", "😳"),
    ("5460795087137020284", "[炸弹]", "💣"),
    ("5461104445041416825", "[翻白眼]", "😒"),
    ("5461137327311036241", "[裂开]", "➗"),
    ("5460679466617412286", "[心碎]", "💔"),
    ("5460877559099039848", "[再见]", "👋"),
    ("5458765607715479315", "[蛋糕]", "🎂"),
    ("5460981218134727307", "[偷笑]", "😀"),
    ("5461175324886702516", "[鼓掌]", "👏"),
    ("5460720917346787439", "[菜刀]", "🔪"),
    ("5461164677662776213", "[咖啡]", "☕️"),
    ("5460891406073602048", "[悠闲]", "🪖"),
    ("5458403181195173438", "[皱眉]", "🙂"),
    ("5460717782020660500", "[得意]", "😎"),
    ("5460937594151902291", "[大哭]", "😢"),
    ("5460892320901635956", "[晕]", "😵"),
    ("5460958283009367104", "[旺柴]", "🐶"),
    ("5460848838652730744", "[色]", "😍"),
    ("5460997989982018233", "[困]", "😣"),
    ("5460928256892999837", "[无语]", "😦"),
    ("5458909424695385409", "[Emm]", "🤨"),
    ("5460784783510478167", "[捂脸]", "🤦‍♂️"),
    ("5460882365167442273", "[烟花]", "🎆"),
    ("5461024283771804478", "[拳头]", "👊"),
    ("5460745291286191183", "[脸红]", "😳"),
    ("5458458161071529226", "[难过]", "🙁"),
    ("5460852455015192929", "[礼物]", "🎁"),
    ("5460692617807273286", "[加油]", "⏩"),
    ("5458587289263282763", "[撇嘴]", "😬"),
    ("5460647426161384342", "[呲牙]", "😁"),
    ("5461003436000549708", "[敲打]", "🔨"),
    ("5460888309402180076", "[笑脸]", "😄"),
    ("5458536776152915607", "[爱心]", "🧡"),
    ("5460692712296552678", "[嘿哈]", "👋"),
    ("5458884501000167292", "[拥抱]", "🤗"),
    ("5461164523043953639", "[苦涩]", "🤕"),
    ("5460773144149105846", "[愉快]", "😊"),
    ("5461176407218461558", "[加油加油]", "😷"),
    ("5460885526263372258", "[亲亲]", "😘"),
    ("5461075814789422543", "[憨笑]", "😄"),
    ("5460758468245855760", "[失望]", "😞"),
    ("5460769952988406018", "[让我看看]", "👀"),
    ("5460839960955330377", "[嘴唇]", "👄"),
    ("5461076158386805851", "[破涕为笑]", "😂"),
    ("5460982051358383085", "[月亮]", "🌃"),
    ("5460682077957528731", "[打脸]", "😯"),
    ("5460847730551168318", "[好的]", "👌"),
    ("5460792007645469635", "[抠鼻]", "🤔"),
    ("5460683014260399767", "[OK]", "👌"),
    ("5458885922634340755", "[天啊]", "😲"),
    ("5458715455382363325", "[吃瓜]", "👀"),
    ("5461015393189501988", "[红包]", "💸"),
    ("5461162925316121115", "[惊恐]", "🥵"),
    ("5460865825248385943", "[庆祝]", "🎉"),
    ("5461001254157163459", "[胜利]", "✌️"),
    ("5460674016303913590", "[猪头]", "🐷"),
    ("5461054370017712628", "[鄙视]", "😤"),
    ("5458904902094823227", "[便便]", "💩"),
    ("5461124859020975030", "[吐]", "🤮"),
    ("5460769935808535689", "[社会社会]", "😎"),
    ("5460792587466054500", "[玫瑰]", "🌹"),
    ("5461030301020986175", "[抱拳]", "👐"),
    ("5460646794801192153", "[咒骂]", "🤬"),
    ("5460700129705074818", "[发呆]", "😲"),
    ("5461177377881070129", "[抓狂]", "😱"),
    ("5460898363920620830", "[握手]", "🤝"),
    ("5458506187395833205", "[嘘]", "🤫"),
    ("5460780999644289849", "[疑问]", "❓"),
    ("5460641924308278255", "[委屈]", "☹️"),
    ("5460967843606567518", "[害羞]", "🙈"),
    ("5458811589635351983", "[生病]", "😷"),
    ("5458613428434246376", "[叹气]", "😮‍💨"),
    ("5458641959901993612", "[闭嘴]", "🤐"),
    ("5460626337871961306", "[骷髅]", "💀"),
    ("5460990039997553840", "[睡]", "😴"),
    ("5461069750295600055", "[白眼]", "🙄"),
    ("5460988317715668714", "[阴险]", "😈"),
    ("5461068238467111316", "[机智]", "🧠"),
    ("5461028200781979412", "[微笑]", "🙂"),
    ("5461015706722115391", "[奸笑]", "😏"),
    ("5461065493983011417", "[傲慢]", "😕"),
    ("5461139676658146553", "[流泪]", "😭"),
    ("5460654663181278358", "[擦汗]", "🙊"),
    ("5460969179341397641", "[太阳]", "☀️"),
    ("5460674149447900379", "[惊讶]", "😮"),
    ("5461076656603011326", "[汗]", "😰"),
    ("5461001632114286580", "[快哭了]", "☹️"),
    ("5460748976368131722", "[恐惧]", "😱"),
    ("5461117196799318929", "[弱]", "👎"),
    ("5460840862898462130", "[强]", "👍"),
    ("5460836250103585642", "[衰]", "🥶"),
    ("5460753030817259359", "[发抖]", "🐧"),
    ("5458378236025119047", "[坏笑]", "😁"),
    ("5460672594669739564", "[转圈]", "🐧"),
    ("5460856994795626200", "[跳跳]", "💃"),
    ("5460904394054704058", "[可怜]", "🥺"),
    ("5458808175136349174", "[凋谢]", "🥀"),
    ("5461130300744538968", "[合十]", "🤲"),
    ("5460844333232037004", "[哇]", "😲"),
    ("5460643711014672960", "[耶]", "✌️"),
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
        let mut m = HashMap::with_capacity(ENTRIES.len() + LEGACY_ENTRIES.len());
        for &(id, canonical, _) in LEGACY_ENTRIES {
            m.insert(id, canonical);
        }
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
        let Some((canonical, emoji)) = ENTRIES
            .iter()
            .find(|(_, known, _)| *known == id)
            .map(|(aliases, _, emoji)| (aliases[0], *emoji))
            .or_else(|| {
                LEGACY_ENTRIES
                    .iter()
                    .find(|(known, _, _)| *known == id)
                    .map(|(_, canonical, emoji)| (*canonical, *emoji))
            })
        else {
            continue;
        };
        let glyph = &text[a..b];
        let without_style = |s: &str| s.replace(['\u{fe0e}', '\u{fe0f}'], "");
        if without_style(glyph) != without_style(emoji) && !single_emoji(glyph) {
            continue;
        }
        output.push_str(&text[cursor..a]);
        output.push_str(canonical);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_wechat_custom_emojis_and_respects_protected_tags() {
        let input = "<b>我</b>\n[得意][撇嘴][微笑][發][爆竹][紅包] <code>[大哭]</code>";
        let rendered = render_wechat_custom_emoji_html(input, true);
        assert!(rendered.contains(r#"<tg-emoji emoji-id="6143233740857418555">😎</tg-emoji>"#));
        assert!(rendered.contains(r#"<tg-emoji emoji-id="6143007155562750163">😬</tg-emoji>"#));
        assert!(rendered.contains(r#"<tg-emoji emoji-id="6145346439565288409">🙂</tg-emoji>"#));
        assert!(rendered.contains(r#"<tg-emoji emoji-id="6143300660742858538">🀄</tg-emoji>"#));
        assert!(rendered.contains(r#"<tg-emoji emoji-id="6143057685852988668">🧨</tg-emoji>"#));
        assert!(rendered.contains(r#"<tg-emoji emoji-id="6143041511006154775">💸</tg-emoji>"#));
        assert!(rendered.contains("<code>[大哭]</code>"));

        let stripped = strip_telegram_custom_emoji(&rendered);
        assert_eq!(stripped, "<b>我</b>\n😎😬🙂🀄🧨💸 <code>[大哭]</code>");
    }

    #[test]
    fn reverse_mapping_uses_ids_and_utf16_not_plain_emoji() {
        let smile = "6145346439565288409".to_owned();
        let legacy_smile = "5461028200781979412".to_owned();
        assert_eq!(
            restore_wechat_aliases("🙂🙂", vec![(2, 2, legacy_smile)]),
            "🙂[微笑]"
        );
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
}

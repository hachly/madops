// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::borrow::Cow;
use std::sync::LazyLock;

use fancy_regex::Regex as Lookaround;
use regex::{Regex, RegexSet};

fn match_text(text: &str) -> Cow<'_, str> {
    if text.is_ascii() {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.encode_utf16()
            .map(|unit| match char::from_u32(unit.into()) {
                Some(c) if c.is_ascii() => c,
                Some('\u{2028}' | '\u{2029}') => '\n',
                Some(c) if crate::shared::js::is_space(c) => '\x0b',
                _ => '!',
            })
            .collect(),
    )
}

static BOT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i) daum[ /]| deusu/|24x7|;\s\w+;$|@[a-z][\w-]+\.|\(\)|\.com\b|\b\w+/1\.0;|\bbw/|\bdlc\b|\bort/|\bperl\b|\btime/|\||^[<\(;]|^[\w \.\-\(?:\):%]+(?:/v?\d+(?:\.\d+)?(?:\.\d{1,10})*?)?(?:,|$)|^[\w\-]+/[\w]+$|^[^ ]{50,}$|^\d+\b|^\w*search\b|^\w+/[\w\(\)]*$|^\w+/\d\.\d\s\([\w@]+\)$|^active|^ad muncher|^amaya|^apache/|^avsdevicesdk/|^azure|^biglotron|^blackbox exporter|^bot|^clamav[ /]|^claude-code/|^client/|^cobweb/|^custom|^ddg[_-]android|^discourse|^dispatch/\d|^downcast/|^duckduckgo|^email|^exodusmovement|^facebook|^getright/|^gozilla/|^hobbit|^hotzonu|^hwcdn/|^igetter/|^jeode/|^jetty/|^jigsaw|^microsoft bits|^movabletype|^mozilla/\d\.\d\s[\w\.-]+$|^mozilla/\d\.\d\s\((?:compatible;)?(?:\s?[\w\d.\-]+/\d+\.\d+)?\)$|^navermailapp|^netsurf|^offline|^openai/|^owler|^php|^postman|^ps_daily/|^python|^rank|^read|^reed|^remove\.bg/|^rest|^rss|^snapchat|^sora |^space bison|^stape/|^svn|^swcd |^taringa|^thumbor/|^track|^w3c|^webbandit/|^webcopier|^wget|^whatsapp|^wordpress|^xenu link sleuth|^yahoo|^yandex|^zdm/\d|^zoom marketplace/|abuse|advisor|agent\b|analyzer|archive|ask jeeves/teoma|attracta|audit|bluecoat drtr|browsex|burpcollaborator|capture|catch|check\b|checker|chrome-lighthouse|chromeframe|classifier|cloudflare|collapsify\b|convertify|cookiehubverify/|crawl|cursor/|cypress/|dareboost|datanyze|dejaclick|detect|discovery|dmbrowser|download|exaleadcloudview|feed|firephp|foregenix|functionize|grab|hardenize\b|headless|hotjar|httrack|hubspot marketing grader|ibisbrowser|infrawatch|insight|inspect|iplabel|library|linkcheck|linktiger|mail\.ru/|manager|manus-user/|marketgoo/|measure|monitor\b|neustar wpm|node\b|nutch|offbyone|openvas|optimize|pageburst|pagespeed|parser|phantomjs|pingdom|playwright|powermarks|preview|productfinder|prospectingstudio|proxy|ptst[ /]\d|radar|readable/|retriever|rexx;|rigor|rss\b|scrape|securityheaders|selenium|server|silktide|sindup/|sogou|sparkler/|speedcurve|spider|splash|statuscake|supercleaner|synapse|synthetic|testlocally|tools|torrent|transcoder|url|validator|virtuoso|wappalyzer|watchtowr|webglance|webkit2png|whatcms/|xtate/").expect("bot pattern")
});
static CONTEXT_BOT: LazyLock<Lookaround> = LazyLock::new(|| {
    Lookaround::new(r"(?i)(?:^|[^g])news(?!sapphire)|(?<! channel/)(?<!google/)google(?!(?:wv|app|/google| pixel))|(?<! cu)bots?(?:\b|_)|(?<!cam)scan|(?<!lib)http|java(?!;)").expect("bot pattern")
});
static MAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u)safelinks|barracuda|mimecast|proofpoint|urldefense|trendmicro|symantec|messagelabs|forcepoint|fireeye|appriver|sophos")
        .expect("mail scanner pattern")
});

pub fn is_bot(agent: &str) -> bool {
    let text = match_text(agent);
    !text.is_empty() && (BOT.is_match(&text) || CONTEXT_BOT.is_match(text.as_ref()).unwrap_or(false))
}

pub fn is_mail_scanner(agent: &str) -> bool {
    MAIL.is_match(agent) || is_bot(agent)
}

const BROWSERS: &[(&str, &str)] = &[
    ("googlebot", "Googlebot"),
    ("opera|opr/|opios", "Opera"),
    ("SamsungBrowser", "Samsung Internet for Android"),
    ("Whale", "NAVER Whale Browser"),
    ("MZBrowser", "MZ Browser"),
    ("focus", "Focus"),
    ("swing", "Swing"),
    ("coast", "Opera Coast"),
    (r"opt/\d+(?:[^\r\n]?_?\d+)+", "Opera Touch"),
    ("yabrowser", "Yandex Browser"),
    ("ucbrowser", "UC Browser"),
    ("Maxthon|mxios", "Maxthon"),
    ("epiphany", "Epiphany"),
    ("puffin", "Puffin"),
    ("sleipnir", "Sleipnir"),
    ("k-meleon", "K-Meleon"),
    ("micromessenger", "WeChat"),
    ("qqbrowserlite", "QQ Browser Lite"),
    ("qqbrowser", "QQ Browser"),
    ("msie|trident", "Internet Explorer"),
    (r"\sedg/|edg([ea]|ios)", "Microsoft Edge"),
    ("vivaldi", "Vivaldi"),
    ("seamonkey", "SeaMonkey"),
    ("sailfish", "Sailfish"),
    ("silk", "Amazon Silk"),
    ("phantom", "PhantomJS"),
    ("slimerjs", "SlimerJS"),
    (r"blackberry|\bbb\d+|rim\stablet", "BlackBerry"),
    ("(web|hpw)[o0]s", "WebOS Browser"),
    ("bada", "Bada"),
    ("tizen", "Tizen"),
    ("qupzilla", "QupZilla"),
    ("firefox|iceweasel|fxios", "Firefox"),
    ("electron", "Electron"),
    ("MiuiBrowser", "Miui"),
    ("chromium", "Chromium"),
    ("chrome|crios|crmo", "Chrome"),
    ("GSA", "Google Search"),
    ("android", "Android Browser"),
    ("playstation 4", "PlayStation 4"),
    ("safari|applewebkit", "Safari"),
];

const SYSTEMS: &[(&str, &str)] = &[
    ("(?-i:Roku/DVP)", "Roku"),
    ("windows phone", "Windows Phone"),
    ("windows ", "Windows"),
    (r"(?-i:Macintosh[^\r\n]* FxiOS[^\r\n]*/)", "iOS"),
    ("macintosh", "macOS"),
    ("ipod|iphone|ipad", "iOS"),
    ("android", "Android"),
    (r"(web|hpw)[o0]s|blackberry|\bbb\d+|rim\stablet|bada|tizen", "Other"),
    ("linux", "Linux"),
    ("(?-i:CrOS)", "Chrome OS"),
    ("(?-i:PlayStation 4)", "PlayStation 4"),
];

fn patterns(entries: &[(&str, &str)]) -> RegexSet {
    regex::RegexSetBuilder::new(entries.iter().map(|(pattern, _)| pattern)).case_insensitive(true).build().expect("user agent patterns")
}

static BROWSER: LazyLock<RegexSet> = LazyLock::new(|| patterns(BROWSERS));
static SYSTEM: LazyLock<RegexSet> = LazyLock::new(|| patterns(SYSTEMS));
static LIKE_ANDROID: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)like android").unwrap());
static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)android[\s/-](\d+)").unwrap());

fn matched(text: &str, patterns: &RegexSet, names: &[(&str, &'static str)]) -> Option<&'static str> {
    patterns.matches(text).into_iter().find_map(|i| {
        let (pattern, name) = names[i];
        (pattern != "android" || !LIKE_ANDROID.is_match(text)).then_some(name)
    })
}

fn fallback_browser(text: &str) -> &str {
    let first = text.split(['\n', '\r', '\u{2028}', '\u{2029}']).next().unwrap_or_default();
    let end = if text.contains('(') {
        first.match_indices('(').rfind(|(i, _)| first[..*i].ends_with([' ', '\t'])).map(|(i, _)| i - 1)
    } else {
        first.rfind(' ')
    };
    end.and_then(|end| first[..end].rsplit_once('/')).map_or("", |(name, _)| name)
}

fn platform(text: &str, browser: &str, system: Option<&str>) -> Option<&'static str> {
    static TABLET: LazyLock<Lookaround> =
        LazyLock::new(|| Lookaround::new(r"(?i)nexus\s*(?:7|8|9|10)|ipad|(?-i:Macintosh[^\r\n]* FxiOS[^\r\n]*/)|kftt build|silk|tablet(?! pc)").unwrap());
    static MOBILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)nexus\s*[0-6]|galaxy nexus|[^-]mobi").unwrap());
    let lower = text.to_ascii_lowercase();
    if lower.contains("googlebot") {
        return Some("bot");
    }
    if lower.contains("huawei") {
        return Some("mobile");
    }
    if TABLET.is_match(text).unwrap_or(false) {
        return Some("tablet");
    }
    let apple = (lower.contains("ipod") || lower.contains("iphone")) && !lower.contains("like ipod") && !lower.contains("like iphone");
    if apple || MOBILE.is_match(text) || browser.eq_ignore_ascii_case("BlackBerry") || browser.eq_ignore_ascii_case("Bada") || browser == "windows phone" {
        return Some("mobile");
    }
    match system? {
        "Android" => {
            let tablet = VERSION.captures(text).is_some_and(|version| crate::shared::js::number(&version[1]) >= 3.0);
            Some(if tablet { "tablet" } else { "mobile" })
        }
        "macOS" | "Windows" | "Linux" => Some("desktop"),
        "PlayStation 4" | "Roku" => Some("tv"),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    pub browser: Option<String>,
    pub platform: Option<&'static str>,
}

pub fn parse_agent(agent: &str) -> Parsed {
    if agent.is_empty() {
        return Parsed { browser: None, platform: None };
    }
    let text = match_text(agent);
    let browser = match matched(&text, &BROWSER, BROWSERS) {
        Some(name) => name,
        None => fallback_browser(agent),
    };
    let system = matched(&text, &SYSTEM, SYSTEMS);
    Parsed { browser: Some(browser.to_owned()), platform: platform(&text, browser, system) }
}

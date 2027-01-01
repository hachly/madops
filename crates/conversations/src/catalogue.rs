// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::seams::declared::conversations::TELNYX_STOP;
use regex::Regex;
use serde_json::Value;

pub fn carrier_block_code(code: Option<&str>) -> Option<String> {
    if code == Some(TELNYX_STOP) {
        return Some("40300".to_owned());
    }
    if code == Some("21610") {
        code.map(str::to_owned)
    } else {
        None
    }
}

pub const FAILED_FEE_EXEMPT: [&str; 24] = [
    "12400", "20500", "20504", "30103", "30500", "63010", "63012", "30036", "30002", "30454",
    "63038", "90010", "30044", "30450", "21408", "63013", "63018", "63021", "63024", "63032",
    "63049", "30008", "30610", "30640",
];

pub const PRECHECK_BILLED: [&str; 3] = ["21211", "21610", "21614"];

pub const FAILED_TEXT: &str = "sms.failed";

pub fn carrier_blocked(code: &str) -> String {
    format!(
        "They opted out by replying STOP (error {code}). Texting START opts them back in."
    )
}

const CARRIER_ERRORS: [(&str, &str); 7] = [
    (
        "30003",
        "Their phone is off or out of coverage. Try again later.",
    ),
    (
        "30004",
        "They or their carrier blocked texts from this number. Reach them another way.",
    ),
    (
        "30005",
        "The number doesn't exist or is out of service. Check the number.",
    ),
    (
        "30006",
        "The number can't receive texts. Call them instead.",
    ),
    (
        "30007",
        "The carrier filtered it as likely spam. Name your business in the text and avoid link shorteners.",
    ),
    (
        "30008",
        "The carrier couldn't deliver it. Try again later.",
    ),
    (
        "30034",
        "The US carriers haven't registered your number for texting yet. Contact support if this goes on.",
    ),
];

pub fn carrier_error(code: Option<&str>, reason: Option<&str>) -> Option<String> {
    let code = code.filter(|c| !c.is_empty())?;
    let known = CARRIER_ERRORS
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, m)| *m)?;
    let said = reason
        .filter(|r| !r.is_empty())
        .map_or_else(String::new, |r| format!(" ({r})"));
    Some(format!("{known}{said} (error {code})"))
}

pub const WHATSAPP_MARKETING_OFF: &str = "131050";

pub fn opt_out_reported(channel: &str, code: Option<&str>) -> bool {
    carrier_block_code(code).is_some()
        || (channel == "whatsapp" && code == Some(WHATSAPP_MARKETING_OFF))
}

pub fn delivery_error(channel: &str, code: Option<&str>, reason: Option<&str>) -> Option<String> {
    if channel == "whatsapp" {
        let code = code.map(|c| Value::String(c.to_owned()));
        return madops_base::shared::whatsapp_error(code.as_ref(), reason);
    }
    carrier_error(code, reason)
}

pub fn mms_as_link(to: &str) -> bool {
    to.starts_with('+') && !to.starts_with("+1")
}

pub const SENT_AS_LINK: &str = "Sent as a link to the file: this carrier doesn't take MMS.";

pub const COMMENT_GONE: &str = "100";

static POST_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^[0-9]{1,30}_[0-9]{1,30}$").expect("pattern"));

pub fn post_address(channel: &str, post_id: &str) -> Option<String> {
    if channel == "facebook" && POST_ID.is_match(post_id) {
        Some(format!("https://www.facebook.com/{post_id}"))
    } else {
        None
    }
}

pub const COMMENTS_IN_THREAD: [&str; 2] = ["facebook", "instagram"];

pub struct Reacts {
    pub only: &'static [&'static str],
    pub take_back: bool,
}

const TELEGRAM_REACTIONS: [&str; 73] = [
    "❤️", "👍", "🔥", "🤣", "😱", "😢", "🙏", "👎", "🥰", "👏", "😁", "🤔", "🤯", "🤬", "🎉", "🤩", "🤮", "💩", "👌", "🕊", "🤡", "🥱", "🥴", "😍", "🐳", "❤️‍🔥", "🌚", "🌭", "💯", "⚡", "🍌", "🏆", "💔", "🤨", "😐",
    "🍓", "🍾", "💋", "🖕", "😈", "😴", "😭", "🤓", "👻", "👨‍💻", "👀", "🎃", "🙈", "😇", "😨", "🤝", "✍️", "🤗", "🫡", "🎅", "🎄", "☃️", "💅", "🤪", "🗿", "🆒", "💘", "🙉", "🦄", "😘", "💊", "🙊", "😎", "👾", "🤷‍♂️", "🤷",
    "🤷‍♀️", "😡",
];

pub fn reacts(channel: &str) -> Option<Reacts> {
    match channel {
        "instagram" => Some(Reacts { only: &[], take_back: true }),
        "facebook" => Some(Reacts { only: &[], take_back: true }),
        "whatsapp" => Some(Reacts { only: &[], take_back: true }),
        "telegram" => Some(Reacts { only: &TELEGRAM_REACTIONS, take_back: true }),
        _ => None,
    }
}

pub const ABILITIES: [&str; 7] = [
    "text",
    "media",
    "templates",
    "buttons",
    "comments",
    "typing",
    "calls",
];

#[derive(Clone, Debug)]
pub struct ChannelRules {
    pub channel: String,
    pub name: String,
    pub tier: &'static str,
    pub abilities: Vec<String>,
    pub reply_window_hours: Option<f64>,
    pub human_reply_hours: Option<f64>,
    pub private_reply_hours: Option<f64>,
    pub person_writes_first: bool,
    pub unavailable_in: Vec<String>,
    pub rules: String,
    pub write_first: Option<String>,
    pub where_unavailable: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn built(
    channel: &str,
    name: &str,
    abilities: &[&str],
    reply: Option<f64>,
    human: Option<f64>,
    private: Option<f64>,
    first: bool,
    unavailable: &[&str],
    rules: &str,
    write_first: Option<&str>,
    where_unavailable: Option<&str>,
) -> ChannelRules {
    ChannelRules {
        channel: channel.to_owned(),
        name: name.to_owned(),
        tier: "built-in",
        abilities: abilities.iter().map(|a| (*a).to_owned()).collect(),
        reply_window_hours: reply,
        human_reply_hours: human,
        private_reply_hours: private,
        person_writes_first: first,
        unavailable_in: unavailable.iter().map(|a| (*a).to_owned()).collect(),
        rules: rules.to_owned(),
        write_first: write_first.map(str::to_owned),
        where_unavailable: where_unavailable.map(str::to_owned),
    }
}

pub static BUILT_IN: LazyLock<Vec<ChannelRules>> = LazyLock::new(|| {
    vec![
        built(
            "sms",
            "SMS",
            &["text", "media", "calls"],
            None,
            None,
            None,
            false,
            &[],
            "Texts go from a connected number to any mobile number with consent. Pictures go as MMS where the carrier takes them. Replies of STOP and the like opt the person out.",
            None,
            None,
        ),
        built(
            "email",
            "Email",
            &["text", "media"],
            None,
            None,
            None,
            false,
            &[],
            "Email goes from a verified sender address. Marketing email can carry an unsubscribe link; bounces and complaints stop later sends to the address.",
            None,
            None,
        ),
        built(
            "whatsapp",
            "WhatsApp",
            &["text", "media", "templates", "buttons", "calls"],
            Some(24.0),
            None,
            None,
            false,
            &[],
            "Free-form replies go within 24 hours of the person's last message. After that, or to start a conversation, only a template WhatsApp approved can go. Meta charges each delivered template by its category (marketing, utility, authentication) and the person's country, a utility one inside the 24 hours too; free-form replies are free for a number's first 1,000 a month. A number can stay on the WhatsApp Business app while connected here.",
            None,
            None,
        ),
        built(
            "facebook",
            "Messenger",
            &["text", "media", "buttons", "comments"],
            Some(24.0),
            Some(168.0),
            Some(168.0),
            true,
            &[],
            "The person must write first: a page cannot start a conversation. Replies go within 24 hours of the person's last direct message; after that only a person on the team replying in the app may answer, for up to 7 days; an automatic reply, such as an AI agent's or a workflow's, is refused. A comment on the page's posts opens no reply window: it can be answered on the post at any time, or once in private within 7 days of it.",
            Some(
                "A reply on Messenger can go from here only after the person writes to your page, and they have not written since the page was connected. Reply from the Messenger app, or wait for their next message.",
            ),
            None,
        ),
        built(
            "instagram",
            "Instagram",
            &["text", "media", "comments"],
            Some(24.0),
            Some(168.0),
            Some(168.0),
            true,
            &[],
            "The person must write first: the business cannot start a conversation. Replies go within 24 hours of the person's last direct message; after that only a person on the team replying in the app may answer, for up to 7 days; an automatic reply, such as an AI agent's or a workflow's, is refused. A comment on the account's posts opens no reply window: it can be answered on the post at any time, or once in private within 7 days of it. Only a professional account connects.",
            Some(
                "A reply on Instagram can go from here only after the person writes to you, and they have not written since this account was connected. Reply from the Instagram app, or wait for their next message.",
            ),
            None,
        ),
        built(
            "telegram",
            "Telegram",
            &["text", "media"],
            None,
            None,
            None,
            true,
            &[],
            "The person must write first: they start a chat with the bot, and only then can it reply, with no time limit. A person who blocks the bot gets nothing more from it.",
            Some(
                "There is no conversation with this person on Telegram yet. The person must start a chat with the Telegram bot first: a bot cannot write first.",
            ),
            None,
        ),
        built(
            "tiktok",
            "TikTok",
            &["text", "media", "comments"],
            Some(48.0),
            None,
            None,
            true,
            &["GB", "EEA", "CH"],
            "The person must write first, and replies must go within TikTok's 48-hour window after their last message. Only business accounts linked to TikTok for Business connect. TikTok does not offer its messaging to accounts registered in the UK, the EEA or Switzerland.",
            Some(
                "There is no conversation with this person on TikTok yet. TikTok needs the person to write first: the business cannot start a conversation.",
            ),
            Some(
                "TikTok does not offer its messaging to accounts registered in the UK, the EEA or Switzerland.",
            ),
        ),
        built(
            "live-chat",
            "live chat",
            &["text", "media", "typing"],
            None,
            None,
            None,
            true,
            &[],
            "A visitor starts the chat from the widget on a page. Replies reach only that visitor, on the device they chatted from; internal comments never do.",
            Some(
                "There is no conversation with this person on live chat yet. The visitor must start the chat from the widget first.",
            ),
            None,
        ),
    ]
});

pub fn rules_of(channel: &str) -> Option<&'static ChannelRules> {
    let channel = if channel == "mms" || channel == "call" {
        "sms"
    } else {
        channel
    };
    BUILT_IN.iter().find(|c| c.channel == channel)
}

pub fn app_channel(channel: &str, name: &str, abilities: &[String]) -> ChannelRules {
    let mut carried: Vec<String> = Vec::new();
    for a in abilities {
        let a = if a == "messages" { "text" } else { a.as_str() };
        if ABILITIES.contains(&a) && !carried.iter().any(|c| c == a) {
            carried.push(a.to_owned());
        }
    }
    ChannelRules {
        channel: channel.to_owned(),
        name: name.to_owned(),
        tier: "app",
        abilities: if carried.is_empty() {
            vec!["text".to_owned()]
        } else {
            carried
        },
        reply_window_hours: None,
        human_reply_hours: None,
        private_reply_hours: None,
        person_writes_first: false,
        unavailable_in: Vec::new(),
        rules: format!(
            "{name} is added by an App: the App's server sends and receives its messages, and its own rules apply."
        ),
        write_first: None,
        where_unavailable: None,
    }
}

static MX_ONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^521\d{10}$").expect("pattern"));
static BR_NINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^55\d{2}9[6-9]\d{7}$").expect("pattern"));
static BR_EIGHT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^55\d{2}[6-9]\d{7}$").expect("pattern"));
static MX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^52\d{10}$").expect("pattern"));

fn digits(id: &str) -> &str {
    id.strip_prefix('+').unwrap_or(id)
}

pub fn whatsapp_numbers(id: &str) -> Vec<String> {
    let d = digits(id);
    if MX_ONE.is_match(d) {
        return vec![format!("+52{}", &d[3..])];
    }
    if BR_NINE.is_match(d) {
        return vec![format!("+{d}"), format!("+{}{}", &d[..4], &d[5..])];
    }
    if BR_EIGHT.is_match(d) {
        return vec![format!("+{}9{}", &d[..4], &d[4..]), format!("+{d}")];
    }
    vec![format!("+{d}")]
}

pub fn whatsapp_forms(number: &str) -> Vec<String> {
    let d = digits(number);
    let mut all = vec![format!("+{d}")];
    all.extend(whatsapp_numbers(number));
    if MX.is_match(d) {
        all.push(format!("+521{}", &d[2..]));
    }
    crate::util::unique(all)
}

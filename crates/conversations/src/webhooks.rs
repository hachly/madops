// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use madops_base::json::{js_number, stringify};
use madops_base::kit::{Algorithm, Encoding, signature_matches, twilio_signature_matches};
use madops_base::seams::declared::conversations::{MediaSource, sign_app_webhook, telnyx_text_event};
use madops_base::shared::delivery::UNREAD_FILE;
use madops_base::shared::js::{slice, trim};
use madops_base::shared::whatsapp::{WHATSAPP_ERRORS, template_rejection};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use madops_base::digest::sha256_hex;

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("webhook pattern")
}

fn same(a: &str, b: &str) -> bool {
    Sha256::digest(a.as_bytes()) == Sha256::digest(b.as_bytes()) && a.encode_utf16().count() == b.encode_utf16().count()
}

pub struct NamedEvent {
    pub provider: String,
    pub reference: String,
    pub payload: String,
    pub body: Map<String, Value>,
    pub signature: String,
    pub timestamp: Option<f64>,
}

const SIGNATURE_HEADERS: [(&str, &str); 4] = [
    ("x-twilio-signature", "twilio"),
    ("x-hub-signature-256", "meta"),
    ("x-telegram-bot-api-secret-token", "telegram"),
    ("tiktok-signature", "tiktok"),
];

fn record(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

fn field<'a>(map: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a Value> {
    map.and_then(|m| m.get(key))
}

pub fn text(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()).map(js_number),
        _ => None,
    }
}

fn list(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}

fn js_num(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::String(s)) => z::string_to_number(s),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

fn signed_parts(signature: &str) -> BTreeMap<String, Option<String>> {
    let mut parts = BTreeMap::new();
    for part in signature.split(',') {
        let mut pieces = part.splitn(3, '=');
        let key = pieces.next().unwrap_or("").to_owned();
        let value = pieces.next().map(str::to_owned);
        parts.insert(key, value);
    }
    parts
}

fn whole_number(text: Option<&str>) -> Option<f64> {
    let n = text.map_or(f64::NAN, z::string_to_number);
    (n.is_finite() && n.trunc() == n).then_some(n)
}

pub fn provider_of_body(body: &Map<String, Value>) -> Option<&'static str> {
    if body.get("carrier").and_then(Value::as_str) == Some("telnyx") {
        return Some("telnyx");
    }
    if body.contains_key("MessageSid") || body.contains_key("AccountSid") {
        return Some("twilio");
    }
    if body.contains_key("object") && body.get("entry").is_some_and(Value::is_array) {
        return Some("meta");
    }
    if body.contains_key("user_openid") {
        return Some("tiktok");
    }
    if body.contains_key("bot") || body.contains_key("update_id") {
        return Some("telegram");
    }
    None
}

pub fn ref_of(provider: &str, body: &Map<String, Value>, connection: Option<&str>) -> Option<String> {
    match provider {
        "telnyx" => text(body.get("number")),
        "twilio" => text(if body.contains_key("MessageStatus") { body.get("From") } else { body.get("To") }),
        "meta" => {
            let mut ids = HashSet::new();
            for entry in list(body.get("entry")) {
                let id = text(field(entry.as_object(), "id"))?;
                if ids.insert(id) && ids.len() > 1 {
                    return None;
                }
            }
            ids.into_iter().next()
        }
        "telegram" => text(body.get("bot")).or_else(|| connection.map(str::to_owned)),
        "tiktok" => text(body.get("user_openid")),
        _ => None,
    }
}

fn parse_body(payload: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str::<Value>(payload) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

pub fn named_event(input: &Value, body: Option<&str>, headers: &BTreeMap<String, String>) -> Option<NamedEvent> {
    let given = |key: &str| input.get(key).and_then(Value::as_str);
    let (provider, payload, signature, reference) = match (given("provider"), given("payload")) {
        (Some(provider), Some(payload)) => {
            let signature = match given("signature") {
                Some(s) => Some(s.to_owned()),
                None if provider == "telegram" => headers.get("x-telegram-bot-api-secret-token").cloned(),
                None => None,
            };
            (Some(provider.to_owned()), Some(payload.to_owned()), signature, given("connection").map(str::to_owned))
        }
        _ => {
            let found = SIGNATURE_HEADERS.iter().find(|(header, _)| headers.contains_key(*header));
            (found.map(|(_, p)| (*p).to_owned()), body.map(str::to_owned), found.and_then(|(h, _)| headers.get(*h).cloned()), None)
        }
    };
    let (Some(provider), Some(payload), Some(signature)) = (provider, payload, signature) else { return None };
    if signature.is_empty() {
        return None;
    }
    let body = parse_body(&payload)?;
    if provider_of_body(&body) != Some(provider.as_str()) {
        return None;
    }
    let named = ref_of(&provider, &body, reference.as_deref())?;
    if reference.as_ref().is_some_and(|r| *r != named) {
        return None;
    }
    let mut event = NamedEvent { provider, reference: named, payload, body, signature, timestamp: None };
    if event.provider == "tiktok" {
        let parts = signed_parts(&event.signature);
        let t = whole_number(parts.get("t").and_then(|v| v.as_deref()))?;
        event.timestamp = Some(t);
        event.signature = parts.get("s").cloned().flatten().unwrap_or_default();
    }
    Some(event)
}

fn verify_madops(secret: &str, body: &str, signature: &str, now_seconds: i64) -> bool {
    let parts = signed_parts(signature);
    let Some(t) = whole_number(parts.get("t").and_then(|v| v.as_deref())) else { return false };
    if (now_seconds as f64 - t).abs() > 300.0 {
        return false;
    }
    same(&sign_app_webhook(secret, body, t as i64), signature)
}

pub fn event_verifies(event: &NamedEvent, secrets: &[String], urls: &[String], now_seconds: i64) -> bool {
    match event.provider.as_str() {
        "twilio" => {
            (event.body.contains_key("NumMedia") || event.body.contains_key("MessageStatus")) && twilio_signature_matches(&Value::Object(event.body.clone()), &event.signature, secrets, urls)
        }
        "telnyx" => {
            if telnyx_text_event().parse(&Value::Object(event.body.clone())).is_err() {
                return false;
            }
            secrets.iter().any(|secret| verify_madops(secret, &event.payload, &event.signature, now_seconds))
        }
        "meta" => event.signature.strip_prefix("sha256=").is_some_and(|given| signature_matches(&event.payload, given, secrets, Algorithm::Sha256, Encoding::Hex)),
        "tiktok" => event.timestamp.is_some_and(|t| {
            (now_seconds as f64 - t).abs() <= 300.0 && signature_matches(&format!("{}.{}", js_number(t), event.payload), &event.signature, secrets, Algorithm::Sha256, Encoding::Hex)
        }),
        "telegram" => secrets.iter().any(|secret| !secret.is_empty() && same(secret, &event.signature)),
        _ => false,
    }
}

fn utf16_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn stable(value: &Value) -> String {
    match value {
        Value::Array(items) => format!("[{}]", items.iter().map(stable).collect::<Vec<_>>().join(",")),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| utf16_cmp(a, b));
            let parts: Vec<String> = keys.iter().map(|k| format!("{}:{}", stringify(&Value::String((*k).clone())), stable(&map[*k]))).collect();
            format!("{{{}}}", parts.join(","))
        }
        other => stringify(other),
    }
}

pub fn event_id_of(provider: &str, reference: &str, body: &Map<String, Value>) -> String {
    if provider == "telnyx" {
        let id = match body.get("eventId") {
            None => "undefined".to_owned(),
            Some(Value::String(s)) => s.clone(),
            Some(other) => stringify(other),
        };
        return format!("telnyx:{}", sha256_hex(&format!("{reference}\u{0}{id}")));
    }
    format!("{provider}:{}", sha256_hex(&format!("{reference}\u{0}{}", stable(&Value::Object(body.clone())))))
}

#[derive(Clone, Debug, Default)]
pub struct Media {
    pub file_name: String,
    pub content_type: String,
    pub content_base64: String,
    pub flagged: bool,
    pub source: Option<MediaSource>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Share {
    pub kind: &'static str,
    pub title: Option<String>,
    pub url: Option<String>,
    pub media_id: Option<String>,
}

impl Share {
    pub fn value(&self) -> Value {
        let mut out = json!({ "kind": self.kind, "title": self.title, "url": self.url });
        if let Some(id) = &self.media_id {
            out["mediaId"] = json!(id);
        }
        out
    }
}

#[derive(Clone, Debug, Default)]
pub struct Inbound {
    pub from: String,
    pub name: Option<String>,
    pub body: String,
    pub external_id: String,
    pub at: Option<String>,
    pub media: Vec<Media>,
    pub post_id: Option<String>,
    pub comment: bool,
    pub user_id: Option<String>,
    pub opt_out: Option<String>,
    pub last_name: Option<String>,
    pub username: Option<String>,
    pub reply_to: Option<(String, Option<String>)>,
    pub share: Option<Share>,
    pub changed_to: Option<String>,
    pub own_phone: Option<String>,
}

fn from_ad(message: &Map<String, Value>) -> Option<Share> {
    let referral = record(message.get("referral"));
    let whatsapp = field(referral, "source_type").and_then(Value::as_str) == Some("ad");
    let ad_ref = text(field(referral, if whatsapp { "source_id" } else { "ad_id" }))?;
    let title = clip(text(field(referral, "headline")).or_else(|| text(field(record(field(referral, "ads_context_data")), "ad_title"))));
    Some(Share { kind: "ad", title, url: https(field(referral, "source_url")), media_id: Some(ad_ref) })
}

fn came_from(message: &Map<String, Value>) -> Option<Share> {
    let referral = record(message.get("referral"));
    let asked = field(record(field(record(message.get("context")), "referred_product")), "product_retailer_id");
    let product = field(record(field(referral, "product")), "id").or(asked);
    let named = |kind: &'static str, title: Option<&Value>| clip(text(title)).map(|title| Share { kind, title: Some(title), url: None, media_id: None });
    from_ad(message).or_else(|| named("product", product)).or_else(|| named("referral", field(referral, "ref")))
}

#[derive(Clone, Debug)]
pub enum ChannelEvent {
    Message(Inbound),
    Edit { by: Option<String>, external_id: String, body: String, at: Option<String>, media: Option<Vec<Media>>, share: Option<Option<Share>> },
    Unsent { by: Option<String>, external_id: String, at: Option<String> },
    Opened { by: String, share: Share },
    Echo { to: String, body: String, external_id: String, at: Option<String>, media: Vec<Media>, share: Option<Share>, reply_to: Option<String> },
    Reaction { by: String, on: String, emoji: Option<String>, own: bool },
    Status { to: Option<String>, provider_id: String, status: &'static str, reason: Option<String>, error_code: Option<String>, reference: Option<String>, at: Option<String> },
    Read { by: String, until: String },
    Account { status: Option<&'static str>, reason: Option<String>, quality: Option<Value>, standing: Option<Value> },
    Template { name: String, language: String, outcome: &'static str, reason: Option<String>, category: Option<&'static str> },
    History { party: String, outbound: bool, body: String, external_id: String, at: Option<String> },
    Contact { phone: String, name: Option<String> },
    Marketing { phone: Option<String>, user_id: Option<String>, on: bool, said: Option<String>, at: Option<String> },
}

impl ChannelEvent {
    pub fn kind(&self) -> &'static str {
        match self {
            ChannelEvent::Message(m) if m.comment => "comment",
            ChannelEvent::Message(_) => "message",
            ChannelEvent::Edit { .. } => "edit",
            ChannelEvent::Unsent { .. } => "unsent",
            ChannelEvent::Echo { .. } => "echo",
            ChannelEvent::Opened { .. } => "opened",
            ChannelEvent::Reaction { .. } => "reaction",
            ChannelEvent::Status { .. } => "status",
            ChannelEvent::Read { .. } => "read",
            ChannelEvent::Account { .. } => "account",
            ChannelEvent::Template { .. } => "template",
            ChannelEvent::History { .. } => "history",
            ChannelEvent::Contact { .. } => "contact",
            ChannelEvent::Marketing { .. } => "marketing",
        }
    }
}

fn account(status: Option<&'static str>, reason: Option<String>, quality: Option<Value>, standing: Option<Value>) -> ChannelEvent {
    ChannelEvent::Account { status, reason, quality, standing }
}

fn meta_channel(object: Option<&str>) -> Option<&'static str> {
    match object {
        Some("whatsapp_business_account") => Some("whatsapp"),
        Some("page") => Some("facebook"),
        Some("instagram") => Some("instagram"),
        _ => None,
    }
}

fn iso(seconds: Option<&Value>) -> Option<String> {
    let n = js_num(seconds);
    if !n.is_finite() || n <= 0.0 {
        return None;
    }
    let ms = if n > 1e12 { n } else { n * 1000.0 };
    Some(madops_base::json::iso_ms(ms.trunc() as i64))
}

fn delivery_state(status: &str) -> Option<&'static str> {
    match status {
        "sent" => Some("sent"),
        "delivered" => Some("delivered"),
        "read" => Some("read"),
        "failed" => Some("failed"),
        "undelivered" => Some("undelivered"),
        _ => None,
    }
}

fn lower_text(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).map(str::to_lowercase).unwrap_or_default()
}

fn rating(value: Option<&Value>) -> Option<&'static str> {
    match lower_text(value).as_str() {
        "high" | "green" => Some("high"),
        "medium" | "yellow" => Some("medium"),
        "low" | "red" => Some("low"),
        _ => None,
    }
}

fn category(value: Option<&Value>) -> Option<&'static str> {
    match lower_text(value).as_str() {
        "utility" => Some("utility"),
        "marketing" => Some("marketing"),
        "authentication" => Some("authentication"),
        _ => None,
    }
}

pub fn verification_of(value: Option<&Value>) -> Option<&'static str> {
    match lower_text(value).as_str() {
        "verified" => Some("verified"),
        "pending" | "pending_need_more_info" | "pending_submission" => Some("pending"),
        "not_verified" | "unverified" => Some("not-verified"),
        "rejected" => Some("rejected"),
        "expired" => Some("expired"),
        "revoked" => Some("revoked"),
        "ineligible" => Some("ineligible"),
        "failed" => Some("failed"),
        _ => None,
    }
}

static TIER: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^TIER_([0-9]+)(K)?$"));

fn messaging_limit(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        Some(Value::String(s)) => TIER.captures(s).map(|c| z::string_to_number(&c[1]) * if c.get(2).is_some() { 1000.0 } else { 1.0 }),
        _ => None,
    }
}

fn media_type(kind: &str) -> Option<&'static str> {
    match kind {
        "image" => Some("image/jpeg"),
        "video" => Some("video/mp4"),
        "audio" => Some("audio/mpeg"),
        "file" | "document" => Some("application/octet-stream"),
        "sticker" => Some("image/webp"),
        _ => None,
    }
}

static EXTENSION: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)/([a-z0-9.+-]{1,10})"));

pub fn extension_of(content_type: &str) -> String {
    EXTENSION.captures(content_type).map_or_else(|| "bin".to_owned(), |c| c[1].strip_prefix("x-").unwrap_or(&c[1]).to_owned())
}

fn cannot_show(label: &str, what: Option<&str>) -> String {
    let said = what.filter(|w| !w.is_empty()).map(|w| format!(" ({w})")).unwrap_or_default();
    format!("{label} sent something that can't be shown here yet{said}; open {label} to see it.")
}

pub fn clip(value: Option<String>) -> Option<String> {
    let t = trim(value.as_deref().unwrap_or("")).to_owned();
    if t.is_empty() { None } else { Some(slice(&t, 0, Some(1000))) }
}

fn https(value: Option<&Value>) -> Option<String> {
    let t = text(value)?;
    madops_base::front::start::whatwg_url(&t).filter(|u| u.protocol == "https:").map(|u| u.href)
}

fn coordinate(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::String(_)) | Some(Value::Number(_)) => js_num(value),
        _ => f64::NAN,
    }
}

fn map_link(latitude: Option<&Value>, longitude: Option<&Value>) -> Option<String> {
    let lat = coordinate(latitude);
    let long = coordinate(longitude);
    if !lat.is_finite() || !long.is_finite() || lat.abs() > 90.0 || long.abs() > 180.0 {
        return None;
    }
    Some(format!("https://www.google.com/maps?q={},{}", js_number(lat), js_number(long)))
}

fn new_file(file_name: String, content_type: String, source: MediaSource) -> Media {
    Media { file_name, content_type, content_base64: String::new(), flagged: false, source: Some(source) }
}

fn telegram_events(update: &Map<String, Value>) -> Vec<ChannelEvent> {
    let membership = record(update.get("my_chat_member"));
    if let Some(membership) = membership.filter(|m| text(update.get("bot")).is_some() && !m.contains_key("chat")) {
        let status = field(record(membership.get("new_chat_member")), "status").and_then(Value::as_str);
        if status == Some("kicked") || status == Some("left") {
            return vec![account(Some("revoked"), Some(text(update.get("reason")).unwrap_or_else(|| "The bot was removed.".to_owned())), None, None)];
        }
    }
    if let Some(told) = record(update.get("account")).filter(|_| text(update.get("bot")).is_some()) {
        let status = ["healthy", "failing", "revoked"].into_iter().find(|status| told.get("status").and_then(Value::as_str) == Some(status));
        return status.map(|status| account(Some(status), text(told.get("reason")), None, None)).into_iter().collect();
    }
    let edited = record(update.get("edited_message"));
    let Some(message) = edited.or_else(|| record(update.get("message"))) else { return Vec::new() };
    let chat = record(message.get("chat"));
    let sender = record(message.get("from"));
    let from = text(field(sender, "id"));
    let id = text(message.get("message_id"));
    let (Some(from), Some(id)) = (from, id) else { return Vec::new() };
    if field(chat, "type").and_then(Value::as_str) != Some("private") || text(field(chat, "id")).as_deref() != Some(from.as_str()) {
        return Vec::new();
    }
    let external_id = format!("{from}:{id}");
    let mut media = Vec::new();
    let photo = match message.get("photo") {
        Some(Value::Array(items)) => items.last(),
        _ => None,
    };
    let kinds: [(&str, Option<&Value>, &str); 6] = [
        ("photo", photo, "image/jpeg"),
        ("voice", message.get("voice"), "audio/ogg"),
        ("video", message.get("video"), "video/mp4"),
        ("video_note", message.get("video_note"), "video/mp4"),
        ("document", message.get("document"), "application/octet-stream"),
        ("audio", message.get("audio"), "audio/mpeg"),
    ];
    for (kind, item, fallback) in kinds {
        let file = record(item);
        let Some(file_id) = text(field(file, "file_id")) else { continue };
        let content_type = text(field(file, "mime_type")).unwrap_or_else(|| fallback.to_owned());
        let file_name = text(field(file, "file_name")).unwrap_or_else(|| format!("{kind}-{id}.{}", extension_of(&content_type)));
        media.push(new_file(
            file_name.clone(),
            content_type.clone(),
            MediaSource { id: Some(file_id), url: None, file_name: Some(file_name), content_type: Some(content_type) },
        ));
        break;
    }
    let location = record(message.get("location"));
    let sticker = record(message.get("sticker"));
    let contact = record(message.get("contact"));
    let phone = text(field(contact, "phone_number")).map(|p| wa_number(&p));
    let share = location.map(|l| Share { kind: "location", title: None, url: map_link(l.get("latitude"), l.get("longitude")), media_id: None });
    let body = text(message.get("text")).or_else(|| text(message.get("caption"))).unwrap_or_else(|| {
        if let Some(sticker) = sticker {
            ["Sticker".to_owned()].into_iter().chain(text(sticker.get("emoji"))).collect::<Vec<_>>().join(" ")
        } else if location.is_some() {
            let venue = record(message.get("venue"));
            place_words(text(field(venue, "title")), text(field(venue, "address")))
        } else if contact.is_some() {
            let card = [text(field(contact, "first_name")), text(field(contact, "last_name")), phone.clone()];
            format!("Shared contact: {}", card.into_iter().flatten().collect::<Vec<_>>().join(" "))
        } else if !media.is_empty() {
            String::new()
        } else {
            cannot_show("Telegram", None)
        }
    });
    if edited.is_some() {
        return vec![ChannelEvent::Edit { by: Some(from), external_id, body, at: iso(message.get("edit_date")), media: Some(media), share: Some(share) }];
    }
    let name = text(field(sender, "first_name"));
    let last_name = text(field(sender, "last_name")).map(|l| slice(&l, 0, Some(200))).filter(|l| !l.is_empty());
    let replied = record(message.get("reply_to_message"));
    let reply_id = text(field(replied, "message_id"));
    let quote = clip(text(field(record(message.get("quote")), "text")).or_else(|| text(field(replied, "text"))).or_else(|| text(field(replied, "caption"))));
    vec![ChannelEvent::Message(Inbound {
        name: name.map(|n| slice(&n, 0, Some(200))),
        last_name,
        username: username_in(sender),
        reply_to: reply_id.map(|r| (format!("{from}:{r}"), quote)),
        own_phone: phone.filter(|_| text(field(contact, "user_id")).as_ref() == Some(&from)),
        from,
        external_id,
        body,
        media,
        share,
        at: iso(message.get("date")),
        ..Inbound::default()
    })]
}

fn whatsapp_unshown(kind: &str) -> Option<&'static str> {
    match kind {
        "edit" => Some("an edited message"),
        "poll" => Some("a poll"),
        "event" => Some("an event"),
        "unknown" => Some(""),
        _ => None,
    }
}

struct Content {
    body: String,
    media: Vec<Media>,
    share: Option<Share>,
}

fn plain(body: String) -> Content {
    Content { body, media: Vec::new(), share: None }
}

fn place_words(name: Option<String>, address: Option<String>) -> String {
    let place: Vec<String> = [name, address].into_iter().flatten().collect();
    if place.is_empty() { "Location".to_owned() } else { format!("Location: {}", place.join(", ")) }
}

fn whatsapp_content(m: &Map<String, Value>, id: &str) -> Content {
    let kind = text(m.get("type")).unwrap_or_else(|| "text".to_owned());
    let said = text(field(record(m.get("text")), "body"));
    let unshown = || cannot_show("WhatsApp", None);
    match kind.as_str() {
        "text" => plain(said.unwrap_or_default()),
        "image" | "video" | "audio" | "document" | "sticker" => {
            let file = record(m.get(kind.as_str()));
            let media_id = text(field(file, "id"));
            let content_type = match text(field(file, "mime_type")) {
                Some(t) => trim(t.split(';').next().unwrap_or("")).to_owned(),
                None => media_type(&kind).unwrap_or("application/octet-stream").to_owned(),
            };
            let base = if kind == "audio" && field(file, "voice") == Some(&Value::Bool(true)) { "voice-message".to_owned() } else { kind.clone() };
            let file_name = text(field(file, "filename")).unwrap_or_else(|| format!("{base}-{}.{}", media_id.clone().unwrap_or_else(|| id.to_owned()), extension_of(&content_type)));
            let media: Vec<Media> = media_id
                .map(|mid| new_file(file_name.clone(), content_type.clone(), MediaSource { id: Some(mid), url: None, file_name: Some(file_name.clone()), content_type: Some(content_type.clone()) }))
                .into_iter()
                .collect();
            let body = text(field(file, "caption")).unwrap_or_else(|| if media.is_empty() { unshown() } else { String::new() });
            Content { body, media, share: None }
        }
        "location" => {
            let l = record(m.get("location"));
            Content {
                body: place_words(text(field(l, "name")), text(field(l, "address"))),
                media: Vec::new(),
                share: Some(Share { kind: "location", title: None, url: map_link(field(l, "latitude"), field(l, "longitude")).or_else(|| https(field(l, "url"))), media_id: None }),
            }
        }
        "contacts" => {
            let cards: Vec<String> = list(m.get("contacts"))
                .iter()
                .map(|c| {
                    let c = c.as_object();
                    let name = text(field(record(field(c, "name")), "formatted_name")).unwrap_or_default();
                    let phones = list(field(c, "phones")).iter().filter_map(|p| text(field(p.as_object(), "phone")));
                    std::iter::once(name).chain(phones).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
                })
                .collect();
            plain(format!("Shared contact: {}", cards.join("; ")))
        }
        "interactive" => {
            let i = record(m.get("interactive"));
            let reply = record(field(i, "button_reply")).or_else(|| record(field(i, "list_reply")));
            plain(text(field(reply, "title")).or_else(|| text(field(record(field(i, "nfm_reply")), "body"))).unwrap_or_else(unshown))
        }
        "button" => {
            let button = record(m.get("button"));
            plain(text(field(button, "text")).or_else(|| text(field(button, "payload"))).unwrap_or_else(unshown))
        }
        "order" => {
            let order = record(m.get("order"));
            let items: Vec<String> = list(field(order, "product_items"))
                .iter()
                .filter_map(|item| {
                    let item = item.as_object();
                    let product = text(field(item, "product_retailer_id"))?;
                    let price = text(field(item, "item_price"));
                    let currency = text(field(item, "currency"));
                    let priced = match price {
                        None => String::new(),
                        Some(p) => format!(" at {p}{}", currency.map(|c| format!(" {c}")).unwrap_or_default()),
                    };
                    Some(format!("{} × {product}{priced}", text(field(item, "quantity")).unwrap_or_else(|| "1".to_owned())))
                })
                .collect();
            let first = format!("Order: {}", if items.is_empty() { "no items named".to_owned() } else { items.join(", ") });
            plain(std::iter::once(first).chain(text(field(order, "text"))).collect::<Vec<_>>().join("\n"))
        }
        "system" => plain(text(field(record(m.get("system")), "body")).unwrap_or_else(|| cannot_show("WhatsApp", Some("a notice from WhatsApp")))),
        "unsupported" => {
            let what = text(field(record(m.get("unsupported")), "type"));
            let shown = what.map(|k| whatsapp_unshown(&k).map_or(k.clone(), str::to_owned));
            plain(cannot_show("WhatsApp", shown.as_deref()))
        }
        _ => plain(said.unwrap_or_else(unshown)),
    }
}

static WA_ID: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[1-9][0-9]{6,14}$"));

fn changed_number(m: &Map<String, Value>) -> Option<String> {
    let system = record(m.get("system"));
    if text(m.get("type")).as_deref() != Some("system") || text(field(system, "type")).as_deref() != Some("user_changed_number") {
        return None;
    }
    let id = text(field(system, "wa_id")).or_else(|| text(field(system, "new_wa_id")))?;
    WA_ID.is_match(&id).then(|| format!("+{id}"))
}

fn whatsapp_reaction(m: &Map<String, Value>) -> Option<(String, Option<String>)> {
    if text(m.get("type")).as_deref() != Some("reaction") {
        return None;
    }
    let reaction = record(m.get("reaction"));
    let on = text(field(reaction, "message_id"))?;
    Some((on, text(field(reaction, "emoji"))))
}

fn stops_replies(value: &Map<String, Value>) -> bool {
    let mut kinds = records_of(value.get("restriction_info")).filter_map(|r| text(field(r, "restriction_type"))).peekable();
    kinds.peek().is_none() || kinds.any(|kind| kind == "RESTRICTED_CUSTOMER_INITIATED_MESSAGING")
}

fn restricted_until(value: &Map<String, Value>) -> Option<String> {
    records_of(value.get("restriction_info"))
        .filter(|r| text(field(*r, "restriction_type")).is_none_or(|kind| kind == "RESTRICTED_CUSTOMER_INITIATED_MESSAGING"))
        .map(|r| iso(field(r, "expiration")))
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .max()
}

fn account_update(value: &Map<String, Value>) -> Option<(&'static str, &'static str)> {
    let event = text(value.get("event")).unwrap_or_default().to_uppercase();
    match event.as_str() {
        "PARTNER_REMOVED" | "PARTNER_APP_UNINSTALLED" | "ACCOUNT_DELETED" => Some(("revoked", "The business removed our access to its WhatsApp account in WhatsApp Manager.")),
        "DISABLED_UPDATE" => {
            let state = text(field(record(value.get("ban_info")), "waba_ban_state")).unwrap_or_default();
            if state == "REINSTATE" {
                return Some(("healthy", ""));
            }
            if state == "SCHEDULE_FOR_DISABLE" {
                return Some(("healthy", "WhatsApp scheduled this business account to be disabled; see WhatsApp Manager."));
            }
            Some(("failing", "WhatsApp disabled this business account; see WhatsApp Manager."))
        }
        "ACCOUNT_RESTRICTION" if !stops_replies(value) => None,
        "ACCOUNT_RESTRICTION" => Some(("failing", "WhatsApp restricted this business account for a policy violation; see WhatsApp Manager.")),
        _ => None,
    }
}

fn shared_kind(kind: &str) -> Option<&'static str> {
    match kind {
        "share" | "ig_post" | "post" => Some("post"),
        "ig_reel" | "reel" => Some("reel"),
        "story_mention" => Some("story-mention"),
        "story" | "ig_story" => Some("story"),
        _ => None,
    }
}

fn shared_file(kind: &str) -> &'static str {
    match kind {
        "reel" => "video",
        "link" | "location" => "file",
        _ => "image",
    }
}

fn shared_once(first: Option<Share>, next: Share) -> Share {
    match first {
        None => next,
        Some(first) if first.kind == next.kind => Share {
            kind: first.kind,
            title: first.title.or(next.title),
            url: first.url.or(next.url),
            media_id: first.media_id.or(next.media_id),
        },
        Some(first) => first,
    }
}

fn is_meta_page(url: &str) -> bool {
    let host = madops_base::front::start::whatwg_url(url).map(|u| u.hostname).unwrap_or_default();
    ["instagram.com", "www.instagram.com", "facebook.com", "www.facebook.com", "m.facebook.com", "web.facebook.com", "fb.watch"].contains(&host.as_str())
}

fn meta_content(message: &Map<String, Value>, label: &str) -> Content {
    let mut words: Vec<String> = Vec::new();
    if let Some(said) = text(message.get("text")) {
        words.push(said);
    }
    let mut media: Vec<Media> = Vec::new();
    let mut fetched: HashSet<String> = HashSet::new();
    let mut share: Option<Share> = None;
    let mut unshown = message.get("is_unsupported") == Some(&Value::Bool(true));
    let mut file = |media: &mut Vec<Media>, url: String, kind: &str| {
        if !fetched.insert(url.clone()) {
            return;
        }
        let content_type = media_type(kind).unwrap_or("application/octet-stream");
        media.push(Media {
            file_name: format!("{kind}-{}.{}", media.len() + 1, extension_of(content_type)),
            content_type: content_type.to_owned(),
            content_base64: String::new(),
            flagged: false,
            source: Some(MediaSource { id: None, url: Some(url), file_name: None, content_type: None }),
        });
    };
    for a in list(message.get("attachments")) {
        let Some(a) = a.as_object() else { continue };
        let kind = text(a.get("type")).unwrap_or_default();
        let empty = Map::new();
        let payload = record(a.get("payload")).unwrap_or(&empty);
        let url = https(payload.get("url"));
        if let Some(shared) = shared_kind(&kind) {
            let media_id = text(payload.get("reel_video_id")).or_else(|| text(payload.get("ig_post_media_id"))).or_else(|| text(payload.get("post_id"))).or_else(|| text(payload.get("id")));
            let (page, url) = if url.as_deref().is_some_and(is_meta_page) { (url, None) } else { (None, url) };
            share = Some(shared_once(share.take(), Share { kind: shared, title: clip(text(payload.get("title"))), url: page, media_id }));
            if let Some(url) = url {
                file(&mut media, url, shared_file(shared));
            }
            continue;
        }
        match kind.as_str() {
            "image" | "video" | "audio" | "file" | "sticker" => match url {
                Some(url) => file(&mut media, url, if kind == "sticker" { "image" } else { kind.as_str() }),
                None => unshown = true,
            },
            "fallback" => {
                if share.is_none() {
                    share = Some(Share { kind: "link", title: clip(text(payload.get("title")).or_else(|| text(a.get("title")))), url, media_id: None });
                }
            }
            "location" => {
                let at = record(payload.get("coordinates"));
                if share.is_none() {
                    share = Some(Share {
                        kind: "location",
                        title: clip(text(a.get("title")).or_else(|| text(payload.get("title")))),
                        url: map_link(field(at, "lat"), field(at, "long")),
                        media_id: None,
                    });
                }
            }
            "template" => {
                let products = list(field(record(payload.get("product")), "elements"));
                for product in products.iter().map(Value::as_object) {
                    let title: Vec<String> = [text(field(product, "title")), text(field(product, "subtitle"))].into_iter().flatten().collect();
                    share = Some(shared_once(share.take(), Share { kind: "product", title: clip(Some(title.join(", "))), url: None, media_id: None }));
                    if let Some(url) = https(field(product, "image_url")) {
                        file(&mut media, url, "image");
                    }
                }
                let mut parts: Vec<String> = text(payload.get("text")).into_iter().collect();
                for e in list(payload.get("elements")).iter().chain(list(field(record(payload.get("generic")), "elements"))) {
                    let e = e.as_object();
                    parts.extend(text(field(e, "title")));
                    parts.extend(text(field(e, "subtitle")));
                    parts.extend(list(field(e, "buttons")).iter().filter_map(|b| text(b.get("title"))).map(|b| format!("[{b}]")));
                    if let Some(url) = https(field(e, "image_url")) {
                        file(&mut media, url, "image");
                    }
                }
                if parts.is_empty() {
                    unshown |= products.is_empty();
                } else {
                    words.push(parts.join("\n"));
                }
            }
            "ephemeral" => words.push(format!("{label} doesn't hand disappearing photos and videos to other apps; open {label} to see it.")),
            _ => match url {
                Some(url) => file(&mut media, url, "file"),
                None => unshown = true,
            },
        }
    }
    if let Some(story) = record(field(record(message.get("reply_to")), "story")) {
        if share.is_none() {
            share = Some(Share { kind: "story-reply", title: None, url: None, media_id: None });
        }
        if let Some(url) = https(story.get("url")) {
            file(&mut media, url, "image");
        }
    }
    if unshown || (words.is_empty() && media.is_empty() && share.is_none()) {
        words.push(cannot_show(label, None));
    }
    Content { body: words.join("\n"), media, share }
}

fn reaction_emoji(name: &str) -> Option<&'static str> {
    match name {
        "love" => Some("\u{2764}\u{fe0f}"),
        "like" => Some("\u{1f44d}"),
        "dislike" => Some("\u{1f44e}"),
        "smile" | "laugh" => Some("\u{1f606}"),
        "wow" => Some("\u{1f62e}"),
        "sad" => Some("\u{1f622}"),
        "angry" => Some("\u{1f620}"),
        _ => None,
    }
}

fn network_label(channel: Option<&str>) -> &'static str {
    match channel {
        Some("facebook") => "Messenger",
        Some("instagram") => "Instagram",
        Some("whatsapp") => "WhatsApp",
        _ => "The network",
    }
}

const HISTORY_FILE: &str = "(A file sent on the WhatsApp Business app; open it there.)";

fn digits_of(value: Option<String>) -> Option<String> {
    let d: String = value.unwrap_or_default().chars().filter(char::is_ascii_digit).collect();
    if d.is_empty() { None } else { Some(d) }
}

fn wa_number(id: &str) -> String {
    if WA_ID.is_match(id) { format!("+{id}") } else { id.to_owned() }
}

static THREAD_ID: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[0-9]{7,15}$"));
static BOOK_PHONE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\+?[0-9]{7,15}$"));

fn username_in(person: Option<&Map<String, Value>>) -> Option<String> {
    text(field(person, "username")).map(|u| format!("@{u}"))
}

fn records_of(value: Option<&Value>) -> impl Iterator<Item = Option<&Map<String, Value>>> {
    list(value).iter().map(Value::as_object)
}

fn whatsapp_error(code: i64) -> Option<String> {
    WHATSAPP_ERRORS.iter().find(|(c, _)| *c == code).map(|(_, said)| (*said).to_owned())
}

#[allow(clippy::too_many_lines)]
fn meta_events(body: &Map<String, Value>) -> Vec<ChannelEvent> {
    let channel = meta_channel(body.get("object").and_then(Value::as_str));
    let mut out = Vec::new();
    for entry in list(body.get("entry")) {
        let Some(entry) = entry.as_object() else { continue };
        let own = text(entry.get("id"));
        for change in list(entry.get("changes")) {
            let change = change.as_object();
            let value = record(field(change, "value"));
            let (Some(change), Some(value)) = (change, value) else { continue };
            let kind = change.get("field").and_then(Value::as_str).unwrap_or("");
            if kind == "messages" {
                let contacts: Vec<Option<&Map<String, Value>>> = records_of(value.get("contacts")).collect();
                for m in records_of(value.get("messages")) {
                    let from = text(field(m, "from"));
                    let user_id = text(field(m, "from_user_id"));
                    let id = text(field(m, "id"));
                    let (Some(m), Some(id)) = (m, id) else { continue };
                    if from.is_none() && user_id.is_none() {
                        continue;
                    }
                    let sender = from.as_deref().map_or_else(|| user_id.clone().unwrap_or_default(), wa_number);
                    if let Some((on, emoji)) = whatsapp_reaction(m) {
                        out.push(ChannelEvent::Reaction { by: sender, on, emoji, own: false });
                        continue;
                    }
                    let content = whatsapp_content(m, &id);
                    let profile = contacts
                        .iter()
                        .find(|c| {
                            from.as_ref().is_some_and(|f| field(**c, "wa_id") == Some(&Value::String(f.clone())))
                                || user_id.as_ref().is_some_and(|u| field(**c, "user_id") == Some(&Value::String(u.clone())))
                        })
                        .and_then(|c| record(field(*c, "profile")));
                    out.push(ChannelEvent::Message(Inbound {
                        from: sender,
                        name: text(field(profile, "name")),
                        username: username_in(profile),
                        body: content.body,
                        external_id: id,
                        at: iso(m.get("timestamp")),
                        media: content.media,
                        user_id: user_id.clone(),
                        reply_to: text(field(record(m.get("context")), "id")).map(|id| (id, None)),
                        share: came_from(m).or(content.share),
                        changed_to: changed_number(m),
                        ..Inbound::default()
                    }));
                }
                for s in records_of(value.get("statuses")) {
                    let id = text(field(s, "id"));
                    let state = field(s, "status").and_then(Value::as_str).and_then(delivery_state);
                    let (Some(s), Some(id), Some(state)) = (s, id, state) else { continue };
                    let error = record(list(s.get("errors")).first());
                    let details = text(field(record(field(error, "error_data")), "details"));
                    out.push(ChannelEvent::Status {
                        to: None,
                        provider_id: id,
                        status: state,
                        reason: details.or_else(|| text(field(error, "title"))).or_else(|| text(field(error, "message"))),
                        error_code: text(field(error, "code")),
                        reference: text(s.get("biz_opaque_callback_data")),
                        at: iso(s.get("timestamp")),
                    });
                }
            } else if kind == "user_preferences" {
                for p in records_of(value.get("user_preferences")) {
                    let on = match text(field(p, "value")).as_deref() {
                        Some("stop") => false,
                        Some("resume") => true,
                        _ => continue,
                    };
                    if text(field(p, "category")).as_deref() == Some("marketing_messages") {
                        out.push(ChannelEvent::Marketing {
                            phone: text(field(p, "wa_id")),
                            user_id: text(field(p, "user_id")),
                            on,
                            said: text(field(p, "detail")),
                            at: iso(field(p, "timestamp")),
                        });
                    }
                }
            } else if kind == "smb_message_echoes" {
                for m in records_of(value.get("message_echoes")) {
                    let to = text(field(m, "to"));
                    let id = text(field(m, "id"));
                    let (Some(m), Some(to), Some(id)) = (m, to, id) else { continue };
                    if let Some((on, emoji)) = whatsapp_reaction(m) {
                        out.push(ChannelEvent::Reaction { by: wa_number(&to), on, emoji, own: true });
                        continue;
                    }
                    let content = whatsapp_content(m, &id);
                    out.push(ChannelEvent::Echo { to: wa_number(&to), body: content.body, external_id: id, at: iso(m.get("timestamp")), media: content.media, share: content.share, reply_to: text(field(record(m.get("context")), "id")) });
                }
            } else if kind == "history" {
                let mine = digits_of(text(field(record(value.get("metadata")), "display_phone_number")));
                for chunk in records_of(value.get("history")) {
                    for thread in records_of(field(chunk, "threads")) {
                        let context = record(field(thread, "context"));
                        let Some(person) = [text(field(thread, "id")), text(field(context, "wa_id"))].into_iter().flatten().find(|id| THREAD_ID.is_match(id)) else { continue };
                        for m in records_of(field(thread, "messages")) {
                            let id = text(field(m, "id"));
                            let (Some(m), Some(id)) = (m, id) else { continue };
                            let sender = digits_of(text(m.get("from")));
                            let outbound = match &mine {
                                Some(own) => sender.as_ref() == Some(own),
                                None => sender.as_ref().is_some_and(|s| *s != person),
                            };
                            let kind = text(m.get("type")).unwrap_or_else(|| "text".to_owned());
                            if whatsapp_reaction(m).is_some() {
                                continue;
                            }
                            let content = if kind == "media_placeholder" { plain(HISTORY_FILE.to_owned()) } else { whatsapp_content(m, &id) };
                            let said = if !content.body.is_empty() {
                                content.body
                            } else if !content.media.is_empty() {
                                HISTORY_FILE.to_owned()
                            } else {
                                String::new()
                            };
                            if said.is_empty() {
                                continue;
                            }
                            out.push(ChannelEvent::History { party: wa_number(&person), outbound, body: said, external_id: id, at: iso(m.get("timestamp")) });
                        }
                    }
                }
            } else if kind == "smb_app_state_sync" {
                for item in records_of(value.get("state_sync")) {
                    let contact = record(field(item, "contact"));
                    let phone = text(field(contact, "phone_number"));
                    let (Some(item), Some(phone)) = (item, phone) else { continue };
                    if item.get("type").and_then(Value::as_str) != Some("contact") || item.get("action").and_then(Value::as_str) != Some("add") || !BOOK_PHONE.is_match(&phone) {
                        continue;
                    }
                    out.push(ChannelEvent::Contact { phone: wa_number(&phone), name: text(field(contact, "full_name")).or_else(|| text(field(contact, "first_name"))) });
                }
            } else if kind == "feed" || kind == "comments" {
                if kind == "feed" && value.get("item").and_then(Value::as_str) != Some("comment") {
                    continue;
                }
                let verb = if kind == "feed" { text(value.get("verb")).unwrap_or_else(|| "add".to_owned()) } else { "add".to_owned() };
                let changed = text(value.get("comment_id")).or_else(|| text(value.get("id")));
                let author = text(field(record(value.get("from")), "id"));
                let by = if author == own { None } else { author.clone() };
                let content = comment_content(value, if channel == Some("facebook") { "Facebook" } else { network_label(channel) });
                if let Some(changed) = changed.clone().filter(|_| verb == "edited" || verb == "edit") {
                    let when = value.get("created_time").filter(|v| !v.is_null()).or_else(|| entry.get("time"));
                    let media = (!content.media.is_empty()).then_some(content.media);
                    out.push(ChannelEvent::Edit { by, external_id: changed, body: content.body, at: iso(when), media, share: None });
                    continue;
                }
                if let Some(changed) = changed.filter(|_| verb == "remove") {
                    out.push(ChannelEvent::Unsent { by, external_id: changed, at: iso(entry.get("time")) });
                    continue;
                }
                if verb != "add" {
                    continue;
                }
                let id = text(value.get("comment_id")).or_else(|| text(value.get("id")));
                let from = record(value.get("from"));
                let from_id = text(field(from, "id"));
                let (Some(id), Some(from_id)) = (id, from_id) else { continue };
                if Some(&from_id) == own.as_ref() {
                    continue;
                }
                let post = text(value.get("post_id")).or_else(|| text(field(record(value.get("media")), "id"))).unwrap_or_else(|| id.clone());
                let answers = text(value.get("parent_id")).filter(|parent| *parent != post);
                out.push(ChannelEvent::Message(Inbound {
                    from: from_id,
                    name: text(field(from, "name")),
                    username: username_in(from),
                    body: content.body,
                    media: content.media,
                    reply_to: answers.map(|parent| (parent, None)),
                    external_id: id,
                    at: iso(entry.get("time")),
                    post_id: Some(post),
                    comment: true,
                    ..Inbound::default()
                }));
            } else if kind == "deauthorize" {
                out.push(account(Some("revoked"), Some(text(value.get("reason")).unwrap_or_else(|| "The provider withdrew our access.".to_owned())), None, None));
            } else if kind == "phone_number_quality_update" || kind == "account_update" {
                let event = text(value.get("event")).unwrap_or_default().to_uppercase();
                let given = [value.get("rating"), value.get("quality_rating"), value.get("current_quality")].into_iter().flatten().find(|v| !v.is_null());
                let r = rating(given).or(match event.as_str() {
                    "FLAGGED" => Some("low"),
                    "UNFLAGGED" => Some("high"),
                    _ => None,
                });
                let limit = [value.get("messagingLimit"), value.get("messaging_limit"), value.get("current_limit")].into_iter().flatten().find(|v| !v.is_null());
                if let Some(r) = r {
                    out.push(account(None, None, Some(json!({ "rating": r, "messagingLimit": messaging_limit(limit) })), None));
                }
                if kind == "account_update" {
                    if let Some((status, reason)) = account_update(value) {
                        let warning = status == "healthy" && !reason.is_empty();
                        let standing = (!warning).then(|| json!({ "restrictedUntil": restricted_until(value) }));
                        out.push(account(Some(status), Some(reason.to_owned()).filter(|reason| !reason.is_empty()), None, standing));
                    }
                    let said = value.get("business_verification_status").filter(|v| !v.is_null()).or_else(|| field(record(value.get("business_verification")), "status"));
                    if let Some(verification) = verification_of(said) {
                        out.push(account(None, None, None, Some(json!({ "businessVerification": verification }))));
                    }
                }
            } else if kind == "phone_number_name_update" {
                let decision = text(value.get("decision")).unwrap_or_default().to_uppercase();
                let name_status = match decision.as_str() {
                    "APPROVED" => Some("approved"),
                    "REJECTED" | "DECLINED" => Some("declined"),
                    "DEFERRED" | "PENDING" | "PENDING_REVIEW" => Some("pending-review"),
                    "AVAILABLE_WITHOUT_REVIEW" => Some("available-without-review"),
                    "EXPIRED" => Some("expired"),
                    "NONE" => Some("none"),
                    _ => None,
                };
                if let Some(name_status) = name_status {
                    let rejection = if name_status == "declined" { Some(text(value.get("rejection_reason")).unwrap_or_else(|| "WhatsApp gave no reason.".to_owned())) } else { None };
                    out.push(account(None, None, None, Some(json!({ "nameStatus": name_status, "nameRejection": rejection }))));
                }
            } else if kind == "message_template_status_update" {
                let name = text(value.get("message_template_name"));
                let event = value.get("event").and_then(Value::as_str).unwrap_or("undefined").to_lowercase();
                let outcome = match event.as_str() {
                    "approved" | "reinstated" => Some("approved"),
                    "rejected" => Some("rejected"),
                    "paused" | "disabled" => Some("paused"),
                    _ => None,
                };
                let info = record(value.get("rejection_info")).or_else(|| record(value.get("other_info")));
                let reason = template_rejection(
                    text(value.get("reason")).as_deref(),
                    text(field(info, "reason")).or_else(|| text(field(info, "description"))).as_deref(),
                    text(field(info, "recommendation")).as_deref(),
                );
                let said = reason.or_else(|| if outcome == Some("paused") { whatsapp_error(if event == "disabled" { 132016 } else { 132015 }) } else { None });
                if let (Some(name), Some(outcome)) = (name, outcome) {
                    out.push(ChannelEvent::Template { name, language: text(value.get("message_template_language")).unwrap_or_else(|| "en".to_owned()), outcome, reason: said, category: None });
                }
            } else if kind == "template_category_update" {
                let name = text(value.get("message_template_name"));
                if let (Some(name), Some(next)) = (name, category(value.get("new_category"))) {
                    out.push(ChannelEvent::Template {
                        name,
                        language: text(value.get("message_template_language")).unwrap_or_else(|| "en".to_owned()),
                        outcome: "category-changed",
                        reason: None,
                        category: Some(next),
                    });
                }
            }
        }
        let entry_id = text(entry.get("id"));
        for e in list(entry.get("messaging")).iter().chain(list(entry.get("standby"))) {
            let Some(e) = e.as_object() else { continue };
            let message = record(e.get("message"));
            let sender = text(field(record(e.get("sender")), "id"));
            let label = network_label(channel);
            if let Some(message) = message.filter(|m| m.get("is_echo") == Some(&Value::Bool(true))) {
                let to = text(field(record(e.get("recipient")), "id"));
                let mid = text(message.get("mid"));
                if let Some(mid) = mid.clone().filter(|_| message.get("is_deleted") == Some(&Value::Bool(true))) {
                    out.push(ChannelEvent::Unsent { by: None, external_id: mid, at: iso(e.get("timestamp")) });
                } else if let (Some(to), Some(mid)) = (to, mid) {
                    let content = meta_content(message, label);
                    out.push(ChannelEvent::Echo { to, external_id: mid, at: iso(e.get("timestamp")), body: content.body, media: content.media, share: content.share, reply_to: text(field(record(message.get("reply_to")), "mid")) });
                }
                continue;
            }
            if let (Some(message), Some(sender)) = (message, sender.clone()) {
                if let Some(mid) = text(message.get("mid")) {
                    if message.get("is_deleted") == Some(&Value::Bool(true)) {
                        out.push(ChannelEvent::Unsent { by: Some(sender), external_id: mid, at: iso(e.get("timestamp")) });
                        continue;
                    }
                    let content = meta_content(message, label);
                    let came = came_from(message);
                    let link = content.share.as_ref().filter(|_| came.is_some()).and_then(|s| s.url.clone());
                    out.push(ChannelEvent::Message(Inbound {
                        from: sender,
                        body: Some(content.body).filter(|b| !b.is_empty()).into_iter().chain(link).collect::<Vec<_>>().join("\n"),
                        external_id: mid,
                        at: iso(e.get("timestamp")),
                        media: content.media,
                        post_id: text(field(record(field(record(message.get("reply_to")), "story")), "id")),
                        reply_to: text(field(record(message.get("reply_to")), "mid")).map(|id| (id, None)),
                        share: came.or(content.share),
                        ..Inbound::default()
                    }));
                    continue;
                }
            }
            let edit = record(e.get("message_edit"));
            if let Some(edited) = text(field(edit, "mid")) {
                let by = if sender == entry_id { None } else { sender.clone() };
                out.push(ChannelEvent::Edit { by, external_id: edited, body: text(field(edit, "text")).unwrap_or_default(), at: iso(e.get("timestamp")), media: None, share: None });
                continue;
            }
            let reaction = record(e.get("reaction"));
            if let (Some(reaction), Some(sender), Some(on)) = (reaction, sender.clone(), text(field(reaction, "mid"))) {
                let own = Some(&sender) == entry_id.as_ref();
                let by = if own { text(field(record(e.get("recipient")), "id")) } else { Some(sender) };
                if let Some(by) = by {
                    let emoji = if reaction.get("action").and_then(Value::as_str) == Some("unreact") {
                        None
                    } else {
                        Some(
                            text(reaction.get("emoji"))
                                .or_else(|| reaction_emoji(&text(reaction.get("reaction")).unwrap_or_default()).map(str::to_owned))
                                .unwrap_or_else(|| "\u{1f44d}".to_owned()),
                        )
                    };
                    out.push(ChannelEvent::Reaction { by, on, emoji, own });
                }
                continue;
            }
            if let (Some(postback), Some(sender)) = (record(e.get("postback")), sender.clone()) {
                let id = text(postback.get("mid")).unwrap_or_else(|| format!("postback:{sender}:{}", text(e.get("timestamp")).unwrap_or_default()));
                out.push(ChannelEvent::Message(Inbound {
                    from: sender,
                    body: text(postback.get("title")).or_else(|| text(postback.get("payload"))).unwrap_or_default(),
                    external_id: id,
                    at: iso(e.get("timestamp")),
                    share: came_from(postback),
                    ..Inbound::default()
                }));
                continue;
            }
            if let (Some(share), Some(by)) = (came_from(e).filter(|s| s.kind == "referral"), sender.clone()) {
                out.push(ChannelEvent::Opened { by, share });
                continue;
            }
            let receipt = record(e.get("delivery")).or_else(|| record(e.get("read")));
            let mids = list(field(receipt, "mids"));
            let read = record(e.get("read"));
            let until = match read {
                Some(read) if mids.is_empty() => {
                    let mark = read.get("watermark").filter(|v| !v.is_null()).or_else(|| if text(read.get("mid")).is_some() { e.get("timestamp") } else { None });
                    iso(mark)
                }
                _ => None,
            };
            if let (Some(until), Some(sender)) = (until, sender) {
                out.push(ChannelEvent::Read { by: sender, until });
                continue;
            }
            let said = text(e.get("status")).unwrap_or_else(|| if e.get("read").is_some_and(madops_base::js::truthy) { "read".to_owned() } else { "delivered".to_owned() });
            let state = delivery_state(&said);
            for mid in mids {
                if let (Some(id), Some(state)) = (text(Some(mid)), state) {
                    out.push(ChannelEvent::Status { to: None, provider_id: id, status: state, reason: text(e.get("reason")), error_code: None, reference: None, at: None });
                }
            }
        }
    }
    out
}

fn comment_content(value: &Map<String, Value>, label: &str) -> Content {
    let named = |kind: &str, url: Option<&Value>| https(url).map(|url| json!({ "type": kind, "payload": { "url": url } }));
    let photos = value.get("photo").into_iter().chain(list(value.get("photos"))).filter_map(|url| named("image", Some(url)));
    let attached: Vec<Value> = photos.chain(named("video", value.get("video"))).collect();
    let message = json!({ "text": text(value.get("message")).or_else(|| text(value.get("text"))), "attachments": attached });
    meta_content(message.as_object().unwrap_or(value), label)
}

static DATA_NAME: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s)^data:([^,]*),"));
static FILE_END: LazyLock<Regex> = LazyLock::new(|| pattern(r"\.[A-Za-z0-9]{1,8}$"));
static DATA_BASE64: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s)^data:[^,]*;base64,(.*)$"));

fn decode_uri_component(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = raw.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn pathname_of(href: &str) -> String {
    let rest = match href.find("://") {
        Some(at) => {
            let after = &href[at + 3..];
            after.find(['/', '?', '#']).map_or("", |p| &after[p..])
        }
        None => href.split_once(':').map_or("", |(_, r)| r),
    };
    rest.split(['?', '#']).next().unwrap_or("").to_owned()
}

fn media_name(url: &str) -> Option<String> {
    let raw: Option<String> = if let Some(data) = DATA_NAME.captures(url) {
        data[1]
            .split(';')
            .find(|part| trim(part).to_lowercase().starts_with("name="))
            .map(|part| slice(trim(part), "name=".len() as i64, None))
    } else {
        let parsed = madops_base::front::start::whatwg_url(url)?;
        let path = pathname_of(&parsed.href);
        let last = path.rsplit('/').next().unwrap_or("").to_owned();
        if FILE_END.is_match(&last) { Some(last) } else { None }
    };
    let raw = raw.filter(|r| !r.is_empty())?;
    let name = decode_uri_component(&raw).unwrap_or(raw);
    let tail = name.rsplit(['\\', '/']).next().unwrap_or("").chars().filter(|c| !c.is_control()).collect::<String>();
    let name = slice(trim(&tail), 0, Some(255));
    if name.is_empty() || name == "." || name == ".." { None } else { Some(name) }
}

fn with_missed(said: String, missed: bool) -> String {
    if missed { [said.as_str(), UNREAD_FILE].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n") } else { said }
}

pub fn channel_events(provider: &str, body: &Map<String, Value>) -> Vec<ChannelEvent> {
    match provider {
        "telnyx" => {
            let Ok(Value::Object(event)) = telnyx_text_event().parse(&Value::Object(body.clone())) else { return Vec::new() };
            let get = |key: &str| event.get(key).and_then(Value::as_str).map(str::to_owned);
            if event.get("kind").and_then(Value::as_str) == Some("status") {
                let status = event.get("status").and_then(Value::as_str).and_then(delivery_state).unwrap_or("sent");
                return vec![ChannelEvent::Status {
                    to: get("to"),
                    provider_id: get("providerId").unwrap_or_default(),
                    status,
                    reference: get("ref"),
                    reason: get("reason"),
                    error_code: get("errorCode"),
                    at: None,
                }];
            }
            let said = get("text").unwrap_or_default();
            let missed = event.get("missedMedia") == Some(&Value::Bool(true));
            let message = with_missed(said, missed);
            let media = list(event.get("media"))
                .iter()
                .map(|m| Media {
                    file_name: m.get("fileName").and_then(Value::as_str).unwrap_or("").to_owned(),
                    content_type: m.get("contentType").and_then(Value::as_str).unwrap_or("").to_owned(),
                    content_base64: m.get("contentBase64").and_then(Value::as_str).unwrap_or("").to_owned(),
                    flagged: false,
                    source: None,
                })
                .collect();
            vec![ChannelEvent::Message(Inbound { from: get("from").unwrap_or_default(), body: message, external_id: get("providerId").unwrap_or_default(), at: get("at"), media, ..Inbound::default() })]
        }
        "meta" => meta_events(body),
        "twilio" => {
            let Some(sid) = text(body.get("MessageSid")) else { return Vec::new() };
            if body.contains_key("MessageStatus") {
                let state = body.get("MessageStatus").and_then(Value::as_str).and_then(delivery_state);
                let reference = text(body.get("Reference"));
                let to = reference.as_ref().and_then(|_| text(body.get("To")));
                return state
                    .map(|status| ChannelEvent::Status { to, provider_id: sid, status, reason: None, error_code: text(body.get("ErrorCode")), reference, at: None })
                    .into_iter()
                    .collect();
            }
            let Some(from) = text(body.get("From")) else { return Vec::new() };
            let count = z::string_to_number(&text(body.get("NumMedia")).unwrap_or_else(|| "0".to_owned()));
            let upto = if count.is_finite() && count.trunc() == count { count.min(10.0) } else { 0.0 };
            let mut media = Vec::new();
            let mut missed = false;
            let mut i = 0.0;
            while i < upto {
                let n = js_number(i);
                i += 1.0;
                let url = text(body.get(&format!("MediaUrl{n}"))).unwrap_or_default();
                let Some(data) = DATA_BASE64.captures(&url).map(|c| c[1].to_owned()) else {
                    missed = true;
                    continue;
                };
                media.push(Media {
                    file_name: media_name(&url).unwrap_or_else(|| format!("media-{}", js_number(i))),
                    content_type: text(body.get(&format!("MediaContentType{n}"))).unwrap_or_else(|| "application/octet-stream".to_owned()),
                    content_base64: data,
                    flagged: body.get(&format!("MediaFlagged{n}")).and_then(Value::as_str) == Some("true"),
                    source: None,
                });
            }
            let opt_out = body.get("OptOutType").and_then(Value::as_str).filter(|o| *o == "STOP" || *o == "START").map(str::to_owned);
            vec![ChannelEvent::Message(Inbound { from, body: with_missed(text(body.get("Body")).unwrap_or_default(), missed), external_id: sid, media, opt_out, ..Inbound::default() })]
        }
        "telegram" => telegram_events(body),
        "tiktok" => {
            let empty = Map::new();
            let content = record(body.get("content")).unwrap_or(&empty);
            let event = body.get("event").and_then(Value::as_str).unwrap_or("undefined");
            if event == "message.receive" || event == "comment.create" {
                let (Some(from), Some(id)) = (text(content.get("from")), text(content.get("message_id"))) else { return Vec::new() };
                let comment = event == "comment.create";
                return vec![ChannelEvent::Message(Inbound {
                    from,
                    body: text(content.get("text")).unwrap_or_default(),
                    at: iso(body.get("create_time")),
                    post_id: if comment { Some(text(content.get("video_id")).unwrap_or_else(|| id.clone())) } else { None },
                    external_id: id,
                    comment,
                    ..Inbound::default()
                })];
            }
            if event == "message.status" {
                let id = text(content.get("message_id"));
                let state = content.get("status").and_then(Value::as_str).and_then(delivery_state);
                return match (id, state) {
                    (Some(id), Some(status)) => vec![ChannelEvent::Status { to: None, provider_id: id, status, reason: text(content.get("reason")), error_code: None, reference: None, at: None }],
                    _ => Vec::new(),
                };
            }
            if event == "authorization.removed" {
                return vec![account(Some("revoked"), Some(text(content.get("reason")).unwrap_or_else(|| "The account removed our access.".to_owned())), None, None)];
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

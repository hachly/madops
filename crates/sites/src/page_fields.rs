// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::js::encode_uri_component;
use madops_base::record::country::phone_country;
use madops_base::record::{db_of, place_of, record_tool};
use madops_base::record::merge::{BUSINESS_HOURS_FIELDS, MergeSpot, fill_merge_fields, merge_fields_in, no_value_words, whole_sentences};
use madops_base::record::merge_fields::{custom_value_field, custom_values_for, sender_merge_field};
use madops_base::shared::wall_clock::{Clock, add_days, clock_of, date_of, day_in_words, weekday_of};
use madops_base::shared::{MergeFieldUse, MergeGrammar, merge_field_uses, replace_merge_fields};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::business_name::escaped;
use crate::seo_site::business_now;
use crate::store::MODULE;

const FROM: [&str; 7] = ["business.", "sub_account.", "custom_values.", "contact.", "record.", "user.", "owner."];
const NOTHING: &str = "{{business.nothing}}";
const VOID: [&str; 14] = ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];
const RAW: [&str; 6] = ["script", "style", "textarea", "template", "noscript", "code"];
const INLINE: [&str; 15] = ["a", "b", "strong", "i", "em", "u", "s", "span", "font", "small", "sub", "sup", "mark", "time", "address"];
const SHOWS: [&str; 13] = ["img", "iframe", "input", "select", "video", "audio", "form", "canvas", "object", "embed", "picture", "button", "textarea"];
const DATA: &str = "<script type=\"application/ld+json\">";
const DEEPEST: usize = 200;
const FEW_WORDS: usize = 3;

static PIECE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)<!--.*?-->|<![^>]*>|<(/?)([a-z][a-z0-9:-]*)((?:[^>"']|"[^"]*"|'[^']*')*)>"#).expect("a fixed pattern"));
static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)([\w:@.-]+)(\s*=\s*)(?:"([^"]*)"|'([^']*)')"#).expect("a fixed pattern"));
static BETWEEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+[·•|]\s+").expect("a fixed pattern"));
static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([A-Za-z][A-Za-z0-9+.-]*):").expect("a fixed pattern"));
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?i:https?://|mailto:|tel:|sms:)").expect("a fixed pattern"));
static DOMAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\w-]+(\.[\w-]+)+(/|$)").expect("a fixed pattern"));
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").expect("a fixed pattern"));
static LINKED: LazyLock<Regex> = LazyLock::new(|| Regex::new("\u{e000}([^\u{e001}]*)\u{e001}([^\u{e002}]*)\u{e002}").expect("a fixed pattern"));

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Said {
    words: String,
    link: String,
}

#[derive(Clone, Debug, Default)]
pub struct PageFields {
    name: String,
    said: HashMap<String, Said>,
}

type HourWords = [&'static str; 8];
const HOURS_IN_ENGLISH: HourWords = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday", "closed"];
const HOURS_IN: [(&str, HourWords); 9] = [
    ("es", ["lunes", "martes", "miércoles", "jueves", "viernes", "sábado", "domingo", "cerrado"]),
    ("fr", ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche", "fermé"]),
    ("de", ["Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag", "Sonntag", "geschlossen"]),
    ("it", ["lunedì", "martedì", "mercoledì", "giovedì", "venerdì", "sabato", "domenica", "chiuso"]),
    ("pt", ["segunda-feira", "terça-feira", "quarta-feira", "quinta-feira", "sexta-feira", "sábado", "domingo", "fechado"]),
    ("nl", ["maandag", "dinsdag", "woensdag", "donderdag", "vrijdag", "zaterdag", "zondag", "gesloten"]),
    ("uk", ["понеділок", "вівторок", "середа", "четвер", "пʼятниця", "субота", "неділя", "зачинено"]),
    ("ru", ["понедельник", "вторник", "среда", "четверг", "пятница", "суббота", "воскресенье", "закрыто"]),
    ("ar", ["الاثنين", "الثلاثاء", "الأربعاء", "الخميس", "الجمعة", "السبت", "الأحد", "مغلق"]),
];
const DATES_AHEAD: i64 = 30;
const NEXT_DAY: &str = "; ";

fn time_words(time: &str, twelve: bool) -> String {
    let Some((hour, minute)) = time.split_once(':').filter(|_| twelve) else { return time.to_owned() };
    let hour: u32 = hour.parse().unwrap_or(0);
    let minute = if minute == "00" { String::new() } else { format!(":{minute}") };
    format!("{}{minute} {}", if hour % 12 == 0 { 12 } else { hour % 12 }, if hour % 24 < 12 { "am" } else { "pm" })
}

fn hours_words(hours: &Value, language: &str) -> String {
    let words = HOURS_IN.iter().find(|(code, _)| language.starts_with(code)).map_or(HOURS_IN_ENGLISH, |(_, words)| *words);
    let times = |windows: &Value| {
        let time = |window: &Value, key: &str| time_words(window[key].as_str().unwrap_or(""), hours["twelve"] == true);
        let open: Vec<String> = windows.as_array().into_iter().flatten().map(|window| format!("{}–{}", time(window, "opens"), time(window, "closes"))).collect();
        if open.is_empty() { words[7].to_owned() } else { open.join(", ") }
    };
    let mut days: Vec<(usize, usize, String)> = Vec::new();
    for (at, day) in ["mon", "tue", "wed", "thu", "fri", "sat", "sun"].into_iter().enumerate() {
        let open = times(hours["weekly"].as_array().into_iter().flatten().find(|one| one["day"] == day).map_or(&Value::Null, |one| &one["windows"]));
        match days.last_mut() {
            Some(last) if last.2 == open => last.1 = at,
            _ => days.push((at, at, open)),
        }
    }
    let week = days.into_iter().map(|(from, to, open)| if from == to { format!("{} {open}", words[from]) } else { format!("{}–{} {open}", words[from], words[to]) });
    let dates = hours["dates"].as_array().into_iter().flatten().filter_map(|one| {
        let date = one["date"].as_str()?;
        let day = if words == HOURS_IN_ENGLISH { day_in_words(date) } else { format!("{} {}/{}", words[(weekday_of(date)? as usize + 6) % 7], date.get(8..10)?, date.get(5..7)?) };
        Some(format!("{day} {}{}", times(&one["windows"]), one["name"].as_str().map(|name| format!(" ({name})")).unwrap_or_default()))
    });
    week.chain(dates).collect::<Vec<_>>().join(NEXT_DAY)
}

async fn hours_now(ctx: &Ctx) -> Result<Value, Error> {
    let Ok(mut now) = ctx.tools().call("settings.business-hours.get", json!({})).await?.into_result() else { return Ok(Value::Null) };
    if !now["hours"].is_object() {
        return Ok(Value::Null);
    }
    let today = date_of(ctx.now(), now["hours"]["timeZone"].as_str().unwrap_or("UTC"));
    let last = add_days(&today, DATES_AHEAD);
    let dates: Vec<Value> = now["dates"].as_array_mut().into_iter().flatten().map(Value::take).filter(|one| one["date"].as_str().is_some_and(|date| date >= today.as_str() && date < last.as_str())).collect();
    let country = phone_country(db_of(ctx)?, &place_of(&ctx.tenant)?).await?;
    Ok(json!({ "weekly": now["hours"]["weekly"], "dates": dates, "twelve": clock_of(Some(&country)) == Some(Clock::H12) }))
}

pub fn language_of(html: &str) -> &str {
    html.split_once("<html lang=\"").and_then(|(_, rest)| rest.split_once('"')).map_or("en", |(language, _)| language)
}

fn key(field: &str) -> String {
    field.trim().to_lowercase()
}

fn hours(field: &str) -> bool {
    BUSINESS_HOURS_FIELDS.contains(&key(field).as_str())
}

fn ours(field: &str) -> bool {
    let field = key(field);
    hours(&field) || FROM.iter().any(|from| field.starts_with(from))
}

pub fn fields_of(text: &str) -> Vec<String> {
    if !text.contains("{{") { Vec::new() } else { merge_fields_in(text).into_iter().filter(|field| ours(field)).collect() }
}

fn filled_here(field: &str) -> bool {
    custom_value_field(field) && sender_merge_field(field).is_none_or(|name| name.starts_with("business."))
}

pub const VALUES: &str = "sites.fields.values";

async fn values(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let used: Vec<String> = input["fields"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let business = if input["profile"] == true { business_now(&ctx).await? } else { None };
    Ok(json!({ "fields": page_fields(&ctx, "", &used, input["language"].as_str().unwrap_or("en")).await?.said, "business": business }))
}

pub fn tool() -> Tool {
    record_tool(Tool {
        name: VALUES,
        title: "The business's details for a page as it is shown",
        description: "The platform's own read for a page a visitor opens: what each merge field the page uses says now, as words and as a link holds it, and, with profile, the business for search engines (its name, address and hours).",
        input: z::object([("fields", z::array(z::string().max(300)).max(500)), ("language", z::string().max(30)), ("profile", z::boolean().default(json!(false)))]),
        output: z::object([("fields", z::record(z::string(), z::object([("words", z::string()), ("link", z::string())]))), ("business", z::unknown())]),
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        platform_calls: vec!["custom-values.list", "phone-numbers.list", "clients.get", "settings.business-hours.get"],
        examples: vec![json!({ "fields": ["business.phone", "business.hours"], "language": "en" })],
        handler: handler(values),
        ..Tool::default()
    })
}

pub async fn page_fields(ctx: &Ctx, name: &str, used: &[String], language: &str) -> Result<PageFields, Error> {
    let (opening, used): (Vec<String>, Vec<String>) = used.iter().filter(|field| filled_here(field)).cloned().partition(|field| hours(field));
    let value = custom_values_for(ctx, &used).await?;
    let in_link = MergeSpot { in_link: true, ..MergeSpot::default() };
    let mut said: HashMap<String, Said> = used.iter().filter_map(|field| Some((key(field), Said { words: value(field, None)?.trim().to_owned(), link: value(field, Some(&in_link)).unwrap_or_default() }))).collect();
    if !opening.is_empty() {
        let now = hours_now(ctx).await?;
        if now.is_object() {
            let words = hours_words(&now, language);
            said.extend(opening.iter().map(|field| (key(field), Said { link: words.clone(), words: words.clone() })));
        }
    }
    Ok(PageFields { name: name.to_owned(), said })
}

#[derive(Debug)]
enum Node {
    Text(String),
    Raw(String),
    Tag(Tag),
}

#[derive(Debug, Default)]
struct Tag {
    name: String,
    open: String,
    children: Vec<Node>,
    close: String,
}

fn parsed(html: &str) -> Vec<Node> {
    fn close(stack: &mut Vec<Tag>, with: &str) {
        if let Some(mut tag) = stack.pop() {
            tag.close = with.to_owned();
            put(stack, Node::Tag(tag));
        }
    }
    fn put(stack: &mut [Tag], node: Node) {
        if let Some(top) = stack.last_mut() {
            top.children.push(node);
        }
    }
    let mut stack = vec![Tag::default()];
    let mut at = 0;
    while let Some(found) = PIECE.captures_at(html, at) {
        let Some(all) = found.get(0) else { break };
        if all.start() > at {
            put(&mut stack, Node::Text(html[at..all.start()].to_owned()));
        }
        at = all.end();
        let name = found.get(2).map_or(String::new(), |name| name.as_str().to_ascii_lowercase());
        let open = all.as_str().to_owned();
        if name.is_empty() {
            put(&mut stack, Node::Raw(open));
        } else if open.starts_with("</") {
            match stack.iter().rposition(|tag| tag.name == name).filter(|at| *at > 0) {
                None => put(&mut stack, Node::Raw(open)),
                Some(own) => {
                    while stack.len() > own + 1 {
                        close(&mut stack, "");
                    }
                    close(&mut stack, &open);
                }
            }
        } else if RAW.contains(&name.as_str()) {
            let end = html[at..].to_ascii_lowercase().find(&format!("</{name}")).and_then(|end| Some(at + end + html[at + end..].find('>')? + 1)).unwrap_or(html.len());
            put(&mut stack, Node::Raw(html[all.start()..end].to_owned()));
            at = end;
        } else if VOID.contains(&name.as_str()) || open.ends_with("/>") {
            put(&mut stack, Node::Tag(Tag { name, open, ..Tag::default() }));
        } else if stack.len() > DEEPEST {
            put(&mut stack, Node::Raw(open));
        } else {
            stack.push(Tag { name, open, ..Tag::default() });
        }
    }
    if at < html.len() {
        put(&mut stack, Node::Text(html[at..].to_owned()));
    }
    while stack.len() > 1 {
        close(&mut stack, "");
    }
    stack.pop().map(|root| root.children).unwrap_or_default()
}

fn written(nodes: &[Node], out: &mut String) {
    for node in nodes {
        match node {
            Node::Text(text) | Node::Raw(text) => out.push_str(text),
            Node::Tag(tag) => {
                out.push_str(&tag.open);
                written(&tag.children, out);
                out.push_str(&tag.close);
            }
        }
    }
}

fn html_of(nodes: &[Node]) -> String {
    let mut out = String::new();
    written(nodes, &mut out);
    out
}

fn read(nodes: &[Node]) -> String {
    let words = nodes.iter().map(|node| match node {
        Node::Text(text) => text.replace("&nbsp;", " "),
        Node::Raw(raw) => if raw.starts_with("<!--ps-") { "shown".to_owned() } else { String::new() },
        Node::Tag(tag) if SHOWS.contains(&tag.name.as_str()) => "shown".to_owned(),
        Node::Tag(tag) if tag.name == "svg" || tag.open.contains("aria-hidden=\"true\"") => String::new(),
        Node::Tag(tag) => read(&tag.children),
    });
    words.collect::<Vec<_>>().join(" ").trim().to_owned()
}

const SAID_BESIDE: [&str; 5] = ["content", "alt", "title", "placeholder", "aria-label"];

pub fn text_of(html: &str) -> String {
    fn gather(nodes: &[Node], text: &mut String, beside: &mut String) {
        for node in nodes {
            match node {
                Node::Text(words) => text.push_str(words),
                Node::Raw(raw) => text.push_str(if raw.starts_with("<!--") { "" } else { "\n" }),
                Node::Tag(tag) => {
                    for found in ATTRIBUTE.captures_iter(&tag.open) {
                        let value = found.get(3).or(found.get(4)).map_or("", |value| value.as_str());
                        if SAID_BESIDE.contains(&&found[1]) || (&found[1] == "href" && ["tel:", "sms:", "mailto:"].iter().any(|scheme| value.starts_with(scheme))) {
                            beside.push_str(value);
                            beside.push('\n');
                        }
                    }
                    let end = if INLINE.contains(&tag.name.as_str()) { "" } else { "\n" };
                    text.push_str(end);
                    if tag.name != "pre" {
                        gather(&tag.children, text, beside);
                    }
                    text.push_str(end);
                }
            }
        }
    }
    let (mut text, mut beside) = (String::new(), String::new());
    gather(&parsed(html), &mut text, &mut beside);
    unescaped(&(text + "\n" + &beside))
}

fn one(node: &Node) -> String {
    read(std::slice::from_ref(node))
}

fn has_link(node: &Node) -> bool {
    matches!(node, Node::Tag(tag) if tag.name == "a" || tag.children.iter().any(has_link))
}

fn inline(node: &Node) -> bool {
    match node {
        Node::Text(_) => true,
        Node::Raw(raw) => raw.starts_with("<!--") && !raw.starts_with("<!--ps-"),
        Node::Tag(tag) => INLINE.contains(&tag.name.as_str()) && tag.children.iter().all(inline),
    }
}

fn only_a_value(nodes: &[Node]) -> bool {
    let words = read(nodes);
    !words.contains(NOTHING) && !words.is_empty() && replace_merge_fields(&words, |_| String::new(), MergeGrammar::default()).trim().is_empty()
}

enum Slot {
    Kept(Node),
    Gone { only_a_value: bool, open: String },
}

impl Slot {
    fn shown(&self) -> Option<&Node> {
        match self {
            Slot::Kept(node) if !one(node).is_empty() => Some(node),
            _ => None,
        }
    }
}

fn heading(node: &Node) -> Option<u32> {
    let Node::Tag(tag) = node else { return None };
    if tag.name == "dt" || tag.name == "summary" {
        return Some(9);
    }
    let level = tag.name.strip_prefix('h').and_then(|level| level.parse().ok()).filter(|level| (2..=6).contains(level));
    level.or_else(|| {
        let mut shown = tag.children.iter().filter(|child| !one(child).is_empty());
        let only = shown.next()?;
        if shown.next().is_some() { None } else { heading(only) }
    })
}

fn first_upper(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|first| first.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

fn unescaped(text: &str) -> String {
    text.replace("&quot;", "\"").replace("&#x27;", "'").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn safe(url: &str) -> Option<String> {
    let url: String = url.trim().chars().filter(|c| !c.is_control()).collect();
    let Some(scheme) = SCHEME.captures(&url).map(|found| found[1].to_lowercase()) else {
        return (!url.is_empty()).then(|| if DOMAIN.is_match(&url) { format!("https://{url}") } else { url });
    };
    let goes = match scheme.as_str() {
        "http" | "https" | "mailto" => url.len() > scheme.len() + 1,
        "tel" | "sms" => url.chars().any(|c| c.is_ascii_digit()),
        _ => false,
    };
    goes.then_some(url)
}

impl PageFields {
    pub fn read(name: &str, answer: &Value) -> Self {
        Self { name: name.to_owned(), said: serde_json::from_value(answer["fields"].clone()).unwrap_or_default() }
    }

    fn of(&self, field: &str) -> Option<&Said> {
        self.said.get(&key(field)).filter(|said| !said.words.is_empty())
    }

    fn words(&self, field: &str, spot: &MergeSpot) -> Option<String> {
        if !ours(field) {
            return Some(format!("{{{{{field}}}}}"));
        }
        self.of(field).map(|said| if spot.is_raw() { said.link.clone() } else { said.words.clone() })
    }

    fn has_hole(&self, text: &str) -> bool {
        merge_field_uses(text, MergeGrammar::default()).iter().any(|found| ours(&found.field) && self.of(&found.field).is_none() && found.fallback.as_deref().is_none_or(|words| words.trim().is_empty()))
    }

    fn whole(&self, text: &str, value: &dyn Fn(&str, &MergeSpot) -> Option<String>, html: bool) -> String {
        let kept = |text: &str| whole_sentences(text, value, MergeGrammar::default(), html).text;
        let parts: Vec<&str> = BETWEEN.split(text).collect();
        let balanced = |part: &&str| part.matches("</").count() * 2 == part.matches('<').count();
        let left = if parts.len() > 1 && self.has_hole(text) && parts.iter().all(balanced) {
            let between = BETWEEN.find(text).map_or(" ", |found| found.as_str());
            parts.into_iter().map(kept).filter(|part| !TAG.replace_all(part, "").trim().is_empty()).collect::<Vec<_>>().join(between)
        } else {
            kept(text)
        };
        fill_merge_fields(&left, value, MergeSpot::default())
    }

    fn plain(&self, text: &str) -> String {
        if fields_of(text).is_empty() { text.to_owned() } else { self.whole(text, &|field, spot| self.words(field, spot), false).trim().to_owned() }
    }

    fn title(&self, text: &str) -> String {
        let title = self.plain(text);
        if title.is_empty() { self.name.clone() } else { title }
    }

    fn url(&self, url: &str) -> Option<String> {
        if self.has_hole(url) {
            return None;
        }
        let dials = url.trim_start().starts_with("tel:") || url.trim_start().starts_with("sms:");
        let value = |field: &str, spot: &MergeSpot| {
            let said = self.of(field)?;
            Some(match sender_merge_field(field) {
                Some("business.phone") if spot.in_query => encode_uri_component(&said.link),
                Some("business.phone") if spot.in_link => said.link.clone(),
                Some("business.phone") => format!("tel:{}", said.link),
                Some("business.email") if !spot.in_link && !url.contains(':') => format!("mailto:{}", said.words),
                _ if spot.in_link && !dials => encode_uri_component(&said.link),
                _ => said.words.clone(),
            })
        };
        safe(&fill_merge_fields(url, &value, MergeSpot::default()))
    }

    fn component(&self, value: &mut Value) {
        match value {
            Value::String(text) if !fields_of(text).is_empty() => *text = if ADDRESS.is_match(text) { self.url(text).unwrap_or_default() } else { self.plain(text) },
            Value::Array(all) => all.iter_mut().for_each(|value| self.component(value)),
            Value::Object(all) => all.values_mut().for_each(|value| self.component(value)),
            _ => {}
        }
    }

    fn opened(&self, open: &str, editing: bool) -> Option<String> {
        if fields_of(open).is_empty() {
            return Some(open.to_owned());
        }
        let mut gone = false;
        let filled = ATTRIBUTE.replace_all(open, |found: &Captures<'_>| {
            let name = found[1].to_ascii_lowercase();
            let raw = found.get(3).or_else(|| found.get(4)).map_or("", |value| value.as_str());
            if fields_of(raw).is_empty() || name.starts_with("on") || name == "style" {
                return found[0].to_owned();
            }
            let value = unescaped(raw);
            let said = match name.as_str() {
                "href" | "src" | "action" | "poster" => self.url(&value).unwrap_or_else(|| {
                    gone = true;
                    String::new()
                }),
                "data-props" => serde_json::from_str(&value).map_or(value, |mut props: Value| {
                    self.component(&mut props);
                    props.to_string()
                }),
                "content" => self.title(&value),
                _ => self.plain(&value),
            };
            format!("{}{}\"{}\"", &found[1], &found[2], escaped(&said))
        });
        (!gone || editing).then(|| filled.into_owned())
    }

    fn data(&self, raw: String) -> Option<Node> {
        let json = raw.strip_prefix(DATA).and_then(|rest| rest.strip_suffix("</script>")).filter(|json| !fields_of(json).is_empty());
        let Some(mut data) = json.and_then(|json| serde_json::from_str::<Value>(json).ok()) else { return Some(Node::Raw(raw)) };
        self.component(&mut data);
        if let Some(asked) = data.get_mut("mainEntity").and_then(Value::as_array_mut) {
            asked.retain(|one| !["/name", "/acceptedAnswer/text"].iter().any(|at| one.pointer(at).is_some_and(|text| text == "")));
            if asked.is_empty() {
                return None;
            }
        }
        Some(Node::Raw(format!("{DATA}{}</script>", data.to_string().replace('<', "\\u003c"))))
    }

    fn attributes(&self, nodes: Vec<Node>, editing: bool) -> Vec<Node> {
        let filled = nodes.into_iter().filter_map(|node| {
            let tag = match node {
                Node::Tag(tag) => tag,
                Node::Raw(raw) if !editing => return self.data(raw),
                other => return Some(other),
            };
            match self.opened(&tag.open, editing) {
                Some(open) => Some(Node::Tag(Tag { open, children: self.attributes(tag.children, editing), ..tag })),
                None if tag.name == "a" => {
                    let children = if self.has_hole(&html_of(&tag.children)) { tag.children } else { vec![Node::Text(NOTHING.to_owned())] };
                    Some(Node::Tag(Tag { name: tag.name, children, ..Tag::default() }))
                }
                None => None,
            }
        });
        filled.collect()
    }

    fn run(&self, html: &str, linked: bool) -> String {
        let alone = fields_of(html).len() == 1 && html.trim().starts_with("{{") && html.trim().ends_with("}}");
        let value = |field: &str, spot: &MergeSpot| {
            let Some(said) = self.of(field).filter(|_| ours(field)) else { return self.words(field, spot) };
            let words = escaped(if spot.is_raw() { &said.link } else { &said.words });
            Some(match sender_merge_field(field) {
                None if alone && hours(field) => words.split(NEXT_DAY).map(first_upper).collect::<Vec<_>>().join("<br>"),
                Some(name @ ("business.phone" | "business.email" | "business.booking_link")) if !linked && !spot.is_raw() => {
                    let scheme = match name { "business.phone" => "tel:", "business.email" => "mailto:", _ => "" };
                    format!("\u{e000}{scheme}{}\u{e001}{words}\u{e002}", escaped(&said.link))
                }
                _ => words,
            })
        };
        let filled = self.whole(html, &value, true);
        let link = |found: &Captures<'_>| {
            let before = &filled[..found.get(0).map_or(0, |all| all.start())];
            if before.matches("<a ").count() > before.matches("</a>").count() { found[2].to_owned() } else { format!("<a href=\"{}\" style=\"color:inherit\">{}</a>", &found[1], &found[2]) }
        };
        LINKED.replace_all(&filled, link).into_owned()
    }

    fn filled(&self, nodes: Vec<Node>, linked: bool) -> (Vec<Node>, bool) {
        let speaks = nodes.iter().any(|node| matches!(node, Node::Text(text) if !text.trim().is_empty()));
        let table = nodes.iter().filter(|node| matches!(node, Node::Tag(tag) if tag.name == "td" || tag.name == "th")).count() > 2;
        let mut out: Vec<Slot> = Vec::new();
        let mut any = false;
        let mut nodes = nodes.into_iter().peekable();
        while let Some(node) = nodes.next() {
            if speaks && inline(&node) {
                let mut run = vec![node];
                while let Some(next) = nodes.next_if(inline) {
                    run.push(next);
                }
                let html = html_of(&run);
                if fields_of(&html).is_empty() {
                    out.extend(run.into_iter().map(Slot::Kept));
                    continue;
                }
                any |= self.has_hole(&html);
                let filled = parsed(&self.run(&html, linked));
                if read(&filled).is_empty() {
                    out.push(Slot::Gone { only_a_value: only_a_value(&run), open: String::new() });
                    nodes.next_if(|next| matches!(next, Node::Tag(tag) if tag.name == "br"));
                } else {
                    out.extend(filled.into_iter().map(Slot::Kept));
                }
                continue;
            }
            let Node::Tag(tag) = node else {
                out.push(Slot::Kept(node));
                continue;
            };
            let linked = linked || ["a", "button", "label", "option", "title"].contains(&tag.name.as_str()) || tag.open.contains(" data-island=");
            let only_a_value = only_a_value(&tag.children);
            let (children, gone) = self.filled(tag.children, linked);
            any |= gone;
            let mut tag = Tag { children, ..tag };
            if gone && read(&tag.children).is_empty() {
                if tag.name == "h1" || tag.name == "title" {
                    tag.children = vec![Node::Text(escaped(&self.name))];
                } else if !table {
                    out.push(Slot::Gone { only_a_value, open: tag.open });
                    continue;
                }
            }
            out.push(Slot::Kept(Node::Tag(tag)));
        }
        for at in (0..out.len()).rev() {
            let Slot::Gone { only_a_value, open } = &out[at] else { continue };
            let next = out[at..].iter().find_map(Slot::shown);
            let Some((before, node)) = out[..at].iter().enumerate().rev().find_map(|(before, slot)| Some((before, slot.shown()?))) else { continue };
            let announces = match (heading(node), next) {
                (Some(_), _) if matches!(node, Node::Tag(tag) if tag.open == *open) => false,
                (Some(_), None) => true,
                (Some(level), Some(next)) => heading(next).is_some_and(|next| next <= level),
                (None, None) => *only_a_value && !has_link(node) && !matches!(node, Node::Tag(tag) if tag.name == "h1") && one(node).split_whitespace().count() <= FEW_WORDS,
                (None, Some(_)) => false,
            };
            if announces {
                out[before] = Slot::Gone { only_a_value: false, open: String::new() };
            }
        }
        (out.into_iter().filter_map(|slot| if let Slot::Kept(node) = slot { Some(node) } else { None }).collect(), any)
    }

    pub fn in_page(&self, html: &str) -> String {
        if fields_of(html).is_empty() { html.to_owned() } else { html_of(&self.filled(self.attributes(parsed(html), false), false).0) }
    }

    pub fn in_editor(&self, html: &str) -> String {
        fn words(fields: &PageFields, nodes: &mut [Node]) {
            for node in nodes {
                match node {
                    Node::Text(text) => *text = fields.shown(text, false),
                    Node::Tag(tag) => words(fields, &mut tag.children),
                    Node::Raw(_) => {}
                }
            }
        }
        if fields_of(html).is_empty() {
            return html.to_owned();
        }
        let mut nodes = self.attributes(parsed(html), true);
        words(self, &mut nodes);
        html_of(&nodes)
    }

    fn shown(&self, text: &str, raw: bool) -> String {
        let instead = |found: &MergeFieldUse| found.fallback.clone().filter(|words| !words.trim().is_empty() && ours(&found.field) && self.of(&found.field).is_none()).unwrap_or_else(|| found.whole.clone());
        let text = &replace_merge_fields(text, instead, MergeGrammar::default());
        let value = |field: &str, spot: &MergeSpot| {
            let words = self.words(field, spot).unwrap_or_else(|| no_value_words(field));
            Some(if raw { words } else { escaped(&words) })
        };
        fill_merge_fields(text, &value, MergeSpot::default())
    }

    pub fn in_field(&self, text: &str) -> String {
        if fields_of(text).is_empty() { text.to_owned() } else { self.shown(text, true) }
    }

    pub fn kept(&self, before: &str, typed: &str) -> String {
        if typed == self.in_field(before) {
            return before.to_owned();
        }
        let mut out = typed.to_owned();
        for found in merge_field_uses(before, MergeGrammar::default()).into_iter().rev().filter(|found| ours(&found.field)) {
            let words = self.in_field(&found.whole);
            let stands = |text: &str| {
                let alone = |at: usize| !text[..at].chars().next_back().is_some_and(char::is_alphanumeric) && !text[at + words.len()..].chars().next().is_some_and(char::is_alphanumeric);
                text.match_indices(&words).map(|(at, _)| at).filter(|at| alone(*at)).collect::<Vec<_>>()
            };
            let nth = stands(&self.in_field(&before[..found.index])).len();
            let at = stands(&out);
            if let Some(at) = at.get(nth).or(at.last()).filter(|_| !words.is_empty()) {
                out.replace_range(*at..*at + words.len(), &found.whole);
            }
        }
        out
    }

    pub fn in_meta(&self, meta: &mut Value) {
        let fill = |value: &mut Value| {
            if let Some(text) = value.as_str() {
                *value = Value::String(self.title(text));
            }
        };
        fill(&mut meta["name"]);
        if let Some(text) = meta["description"].as_str() {
            meta["description"] = Value::String(self.plain(text));
        }
        meta["pages"].as_array_mut().into_iter().flatten().for_each(|page| fill(&mut page["title"]));
    }
}

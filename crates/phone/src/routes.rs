// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::kit::fix_page;
use madops_base::shared::text_segments::text_country_of;
use regex::Regex;
use serde_json::{Value, json};

use crate::common::settings_right;
use crate::numbers::{numbers_of, on_own_carrier, text_stop};
use crate::prices::offered;
use crate::store::{Obj, Where, by_key, list};
use crate::texting_countries::{TextingCountry, texting_country};

pub const SENDER_NAME: &str = "sender-name";
pub const SENDER_NAME_KEY: &str = "sender-name";
pub const REGISTRATION: &str = "sender-name-registration";

pub static SENDER_NAME_FORM: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9]*[A-Za-z][A-Za-z0-9]*$").expect("sender name form"));

pub const GENERIC_NAMES: [&str; 14] = ["SMS", "TEXT", "INFO", "VERIFY", "NOTIFY", "ALERT", "ALERTS", "OTP", "BANK", "HELP", "SUPPORT", "ASSISTANCE", "NOREPLY", "UNKNOWN"];

pub fn sender_ref(id: &str) -> String {
    format!("sender-name:{id}")
}

pub async fn sender_name_of(db: &Db, where_: &Where, lock: bool) -> Result<Option<Obj>, Error> {
    let found = by_key(db, where_, SENDER_NAME, SENDER_NAME_KEY, lock).await?;
    Ok(found.filter(|f| f.str("status") == Some("active")))
}

pub async fn registrations_of(db: &Db, where_: &Where, name: &str) -> Result<HashMap<String, Obj>, Error> {
    let mut out = HashMap::new();
    for r in list(db, where_, REGISTRATION, false).await?.into_iter().filter(|r| r.str("name") == Some(name)) {
        out.insert(r.str("country").unwrap_or("").to_owned(), r);
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    Own,
    Abroad,
    Name,
}

fn shown_as_is(rules: &TextingCountry, how: How) -> bool {
    match how {
        How::Own => true,
        How::Abroad => rules.from_abroad == "kept",
        How::Name => rules.sender_name == "free" || rules.sender_name == "registered",
    }
}

pub fn sender_name_blocked(country: Option<&str>, registration: Option<&Obj>) -> Option<&'static str> {
    if country == Some("US") || country == Some("CA") {
        return Some("north-america");
    }
    let Some(rules) = texting_country(country) else { return Some("unlisted") };
    if rules.sender_name == "none" {
        return Some("none");
    }
    if rules.sender_name != "registered" {
        return None;
    }
    let Some(registration) = registration else { return Some("unregistered") };
    match registration.str("status") {
        Some("approved") => None,
        Some("pending") => Some("pending"),
        Some("rejected") => Some("rejected"),
        _ => Some(""),
    }
}

pub fn number_reaches(from: &str, country: Option<&str>) -> bool {
    match texting_country(country) {
        None => true,
        Some(rules) => Some(from) == country || rules.from_abroad != "none",
    }
}

const NAMES: [(&str, &str); 29] = [
    ("AT", "Austria"),
    ("BE", "Belgium"),
    ("BG", "Bulgaria"),
    ("CY", "Cyprus"),
    ("CZ", "the Czech Republic"),
    ("DE", "Germany"),
    ("DK", "Denmark"),
    ("EE", "Estonia"),
    ("ES", "Spain"),
    ("FI", "Finland"),
    ("FR", "France"),
    ("GB", "the UK"),
    ("GE", "Georgia"),
    ("GR", "Greece"),
    ("HR", "Croatia"),
    ("HU", "Hungary"),
    ("IE", "Ireland"),
    ("IT", "Italy"),
    ("LT", "Lithuania"),
    ("LU", "Luxembourg"),
    ("LV", "Latvia"),
    ("MT", "Malta"),
    ("NL", "the Netherlands"),
    ("PL", "Poland"),
    ("PT", "Portugal"),
    ("RO", "Romania"),
    ("SE", "Sweden"),
    ("SI", "Slovenia"),
    ("SK", "Slovakia"),
];

pub fn country_name(country: &str) -> String {
    NAMES.iter().find(|(c, _)| *c == country).map(|(_, n)| (*n).to_owned()).unwrap_or_else(|| country.to_owned())
}

#[derive(Clone, Debug)]
pub enum Sender {
    Number(Obj),
    SenderName(Obj),
}

impl Sender {
    pub fn obj(&self) -> &Obj {
        match self {
            Sender::Number(obj) | Sender::SenderName(obj) => obj,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Sender::Number(_) => "number",
            Sender::SenderName(_) => "sender-name",
        }
    }
}

pub fn own_carrier_sender(sender: &Sender) -> bool {
    matches!(sender, Sender::Number(obj) if on_own_carrier(&obj.data))
}

#[derive(Clone, Debug)]
pub struct Route {
    pub how: &'static str,
    pub channel_account_id: String,
    pub name: String,
    pub number: String,
    pub replies: bool,
    pub shown_as_is: bool,
    pub sender: Sender,
}

fn has_sms(n: &Obj) -> bool {
    n.data.get("abilities").and_then(Value::as_array).is_some_and(|a| a.iter().any(|x| x.as_str() == Some("sms")))
}

pub async fn texting_numbers(db: &Db, where_: &Where) -> Result<Vec<Obj>, Error> {
    Ok(numbers_of(db, where_, None).await?.into_iter().filter(|n| n.str("status") == Some("active") && has_sms(n)).collect())
}

fn in_order(numbers: &[Obj], me: Option<&str>) -> Vec<Obj> {
    let mine_of = |n: &Obj| me.is_some_and(|me| n.data.get("userIds").and_then(Value::as_array).is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(me))));
    let is_default = |n: &Obj| n.data.get("default").and_then(Value::as_bool) == Some(true);
    let mine: Vec<&Obj> = numbers.iter().filter(|n| mine_of(n)).collect();
    let rest: Vec<&Obj> = numbers.iter().filter(|n| !mine.iter().any(|m| std::ptr::eq(*m, *n))).collect();
    mine.into_iter().chain(rest.iter().copied().filter(|n| is_default(n))).chain(rest.iter().copied().filter(|n| !is_default(n))).cloned().collect()
}

fn replies_reach(rules: Option<&TextingCountry>, own: bool) -> bool {
    match rules {
        None => true,
        Some(rules) => {
            if own {
                rules.two_way
            } else {
                rules.two_way && rules.from_abroad == "kept"
            }
        }
    }
}

fn number_route(n: &Obj, own: bool, rules: Option<&TextingCountry>) -> Route {
    Route {
        how: if own { "own-number" } else { "number-abroad" },
        channel_account_id: n.id.clone(),
        name: n.str("name").unwrap_or("").to_owned(),
        number: n.str("number").unwrap_or("").to_owned(),
        replies: replies_reach(rules, own),
        shown_as_is: rules.is_none_or(|rules| shown_as_is(rules, if own { How::Own } else { How::Abroad })),
        sender: Sender::Number(n.clone()),
    }
}

pub fn takes_replies(sender: &Sender, to: &str) -> bool {
    let Sender::Number(obj) = sender else { return false };
    let country = text_country_of(to);
    replies_reach(texting_country(country.as_deref()), obj.str("country") == country.as_deref())
}

pub async fn route_to(db: &Db, where_: &Where, to: Option<&str>, me: Option<&str>, replies: bool) -> Result<Option<Route>, Error> {
    let routes: Vec<Route> = routes_to(db, where_, to, me).await?.into_iter().filter(|r| !replies || r.replies).collect();
    if let Some(to) = to {
        for route in &routes {
            if send_stop(db, where_, &route.sender, to).await?.is_none() {
                return Ok(Some(route.clone()));
            }
        }
    }
    Ok(routes.into_iter().next())
}

async fn routes_to(db: &Db, where_: &Where, to: Option<&str>, me: Option<&str>) -> Result<Vec<Route>, Error> {
    let numbers = texting_numbers(db, where_).await?;
    let country = to.and_then(text_country_of);
    let country = country.as_deref();
    let rules = texting_country(country);
    let (Some(rules), Some(_)) = (rules, to) else {
        return Ok(in_order(&numbers, me).iter().map(|n| number_route(n, true, None)).collect());
    };
    let own: Vec<Route> = if rules.own_numbers {
        let here: Vec<Obj> = numbers.iter().filter(|n| n.str("country") == country).cloned().collect();
        in_order(&here, me).iter().map(|n| number_route(n, true, Some(rules))).collect()
    } else {
        Vec::new()
    };
    let named = sender_name_of(db, where_, false).await?;
    let registration = match &named {
        None => None,
        Some(named) => registrations_of(db, where_, named.str("name").unwrap_or("")).await?.remove(country.unwrap_or("")),
    };
    let mut name: Vec<Route> = Vec::new();
    if let Some(named) = &named
        && sender_name_blocked(country, registration.as_ref()).is_none()
    {
        let shown = named.str("name").unwrap_or("").to_owned();
        name.push(Route {
            how: "sender-name",
            channel_account_id: named.id.clone(),
            name: shown.clone(),
            number: shown,
            replies: false,
            shown_as_is: shown_as_is(rules, How::Name),
            sender: Sender::SenderName(named.clone()),
        });
    }
    let away: Vec<Obj> = numbers.iter().filter(|n| n.str("country") != country && number_reaches(n.str("country").unwrap_or(""), country)).cloned().collect();
    let abroad: Vec<Route> = in_order(&away, me).iter().map(|n| number_route(n, false, Some(rules))).collect();
    Ok(own.into_iter().chain(name).chain(abroad).collect())
}

fn fix(label: String, tool: Option<&str>, input: Value, url: String) -> Value {
    json!({ "label": label, "tool": tool, "input": input, "url": url })
}

pub fn fix_for(where_: &Where, country: &str, named: Option<&Obj>) -> Value {
    let rules = texting_country(Some(country));
    let sub = where_.sub_account_id.as_deref();
    let page = fix_page(sub, "settings/texting-countries");
    if let Some(rules) = rules
        && (rules.sender_name == "free" || rules.sender_name == "replaced")
        && named.is_none()
    {
        return fix("Set up a sender name".into(), Some("sender-names.set"), json!({}), page);
    }
    if let Some(rules) = rules
        && rules.sender_name == "registered"
    {
        return match named {
            None => fix("Set up a sender name".into(), Some("sender-names.set"), json!({}), page),
            Some(named) => fix(format!("Register {} in {}", named.str("name").unwrap_or(""), country_name(country)), Some("sender-names.registrations.request"), json!({ "country": country }), page),
        };
    }
    if let Some(rules) = rules
        && rules.own_numbers
        && (offered(country, Some("mobile")) || offered(country, Some("local")))
    {
        return fix(format!("Buy a number in {}", country_name(country)), None, Value::Null, fix_page(sub, "settings/phone-numbers"));
    }
    fix("See where you can text".into(), None, Value::Null, page)
}

fn stop(reason: String, kind: &str, title: String, about: Value, fix: Value) -> Value {
    json!({ "reason": reason, "attention": { "kind": kind, "title": title, "detail": reason, "about": about, "fix": fix, "right": settings_right() } })
}

pub async fn text_stop_abroad(db: &Db, where_: &Where, sender: &Sender, to: &str) -> Result<Option<Value>, Error> {
    let country = text_country_of(to);
    let country = country.as_deref();
    let sub = where_.sub_account_id.as_deref();
    let number = match sender {
        Sender::SenderName(obj) => {
            let name = obj.str("name").unwrap_or("").to_owned();
            let about = json!({ "kind": "sender-name", "id": obj.id });
            let registration = match country {
                None => None,
                Some(country) => registrations_of(db, where_, &name).await?.remove(country),
            };
            let Some(blocked) = sender_name_blocked(country, registration.as_ref()) else { return Ok(None) };
            let place = match country {
                None => "there".to_owned(),
                Some(country) => format!("in {}", country_name(country)),
            };
            let reason = match blocked {
                "north-america" => format!("Not sent: {name} is a sender name, which carriers in the US and Canada do not take. Text from a US or Canadian number."),
                "none" => format!("Not sent: carriers {place} do not take sender names such as {name}. Text from a number instead."),
                "unlisted" => format!("Not sent: sender names such as {name} are not set up for texts to phones {place} here. Text from a number instead."),
                "pending" => format!("Not sent: {name} is waiting for its registration {place}, which carriers there ask before they deliver texts from a sender name. Send it again once it is registered."),
                "rejected" => {
                    let why = registration.as_ref().and_then(|r| r.str("reason")).filter(|r| !r.is_empty()).map(|r| format!(" ({r})")).unwrap_or_default();
                    format!("Not sent: the registration of {name} {place} was refused{why}. Ask for it again with what was missing.")
                }
                _ => format!("Not sent: carriers {place} deliver texts from a sender name only once it is registered there. Register {name} {place} first."),
            };
            let pending = blocked == "pending";
            let fix_of = if matches!(blocked, "north-america" | "none" | "unlisted") || country.is_none() {
                fix_for(where_, country.unwrap_or(""), Some(obj))
            } else {
                fix(
                    if pending { format!("See {name}'s registrations") } else { format!("Register {name} {place}") },
                    if pending { None } else { Some("sender-names.registrations.request") },
                    if pending { Value::Null } else { json!({ "country": country }) },
                    fix_page(sub, "settings/texting-countries"),
                )
            };
            return Ok(Some(stop(
                reason,
                if pending { "sender-name-pending" } else { "sender-name-cannot-text" },
                if pending { format!("{name} is waiting for its registration {place}") } else { format!("{name} cannot text {place}") },
                about,
                fix_of,
            )));
        }
        Sender::Number(obj) => obj,
    };
    let rules = texting_country(country);
    let name = number.str("name").unwrap_or("").to_owned();
    let own_provider = number.str("source") == Some("own-provider");
    let about = json!({ "kind": "phone-number", "id": number.id });
    if let (Some(country), Some(rules)) = (country, rules)
        && !own_provider
        && number.str("country") == Some(country)
        && !rules.own_numbers
    {
        let reason = format!("Not sent: carriers in {} do not take business texts from a number of the country as it is, such as {name}. Text from a sender name registered there.", country_name(country));
        let named = sender_name_of(db, where_, false).await?;
        return Ok(Some(stop(reason, "no-texting-route", format!("{name} cannot text {}", country_name(country)), about, fix_for(where_, country, named.as_ref()))));
    }
    let Some(country) = country else { return Ok(None) };
    if own_provider || number_reaches(number.str("country").unwrap_or(""), Some(country)) {
        return Ok(None);
    }
    let named = sender_name_of(db, where_, false).await?;
    let tail = if country == "GE" { "Only a sender name reaches Georgian phones.".to_owned() } else { format!("Text from a sender name or a number in {}.", country_name(country)) };
    let reason = format!("Not sent: carriers in {} do not deliver texts from numbers of other countries, such as {name}. {tail}", country_name(country));
    Ok(Some(stop(reason, "no-texting-route", format!("{name} cannot text {}", country_name(country)), about, fix_for(where_, country, named.as_ref()))))
}

pub async fn send_stop(db: &Db, where_: &Where, sender: &Sender, to: &str) -> Result<Option<Value>, Error> {
    if let Sender::Number(obj) = sender
        && let Some(stopped) = text_stop(db, where_, obj, to).await?
    {
        return Ok(Some(stopped));
    }
    text_stop_abroad(db, where_, sender, to).await
}

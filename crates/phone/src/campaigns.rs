// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::json::JsonObject;
use madops_base::shared::js::{len16, trim};
use madops_base::shared::wall_clock::{Clock, clock_of};
use regex::{Captures, Regex};
use serde_json::{Value, json};

pub const CAMPAIGN_STATUSES: [&str; 6] = ["draft", "pending", "approved", "rejected", "suspended", "expired"];

pub const CAMPAIGN_USE_CASES: [&str; 19] = [
    "appointment-reminders",
    "customer-care",
    "marketing",
    "notifications",
    "delivery-notifications",
    "two-factor",
    "security-alerts",
    "fraud-alerts",
    "higher-education",
    "polling-voting",
    "public-service-announcements",
    "mixed",
    "low-volume-mixed",
    "charity",
    "emergency",
    "k12-education",
    "proxy",
    "social",
    "agents-franchises",
];

pub const CAMPAIGN_VETTING_ITEM: &str = "a2p.campaign";

fn brand_kind(brand_type: &str) -> &'static str {
    match brand_type {
        "sole-proprietor" => "sole-proprietor",
        "low-volume" => "low-volume",
        _ => "standard",
    }
}

fn use_case_month(use_case: &str) -> Option<&'static str> {
    Some(match use_case {
        "low-volume-mixed" => "low-volume",
        "charity" => "charity",
        "emergency" => "emergency",
        "agents-franchises" => "agents-franchises",
        other if CAMPAIGN_USE_CASES.contains(&other) => "standard",
        _ => return None,
    })
}

pub fn campaign_month_tier(brand_type: &str, use_case: &str) -> &'static str {
    if brand_kind(brand_type) == "sole-proprietor" {
        return "sole-proprietor";
    }
    use_case_month(use_case).unwrap_or("standard")
}

pub fn campaign_month_item(brand_type: &str, use_case: &str) -> String {
    format!("a2p.campaign.month.{}", campaign_month_tier(brand_type, use_case))
}

pub fn campaign_status(d: &JsonObject) -> String {
    match d.get("standing").and_then(Value::as_str) {
        Some(standing) => standing.to_owned(),
        None => d.get("status").and_then(Value::as_str).unwrap_or("").to_owned(),
    }
}

pub fn numbers_allowed(brand_type: &str) -> Option<i64> {
    if brand_kind(brand_type) == "sole-proprietor" { Some(1) } else { None }
}

pub fn stored_status(status: &str) -> JsonObject {
    let mut out = JsonObject::new();
    if status == "suspended" || status == "expired" {
        out.insert("status".into(), json!("rejected"));
        out.insert("standing".into(), json!(status));
    } else {
        out.insert("status".into(), json!(status));
        out.insert("standing".into(), Value::Null);
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UseCaseRule {
    pub kind: &'static str,
    pub month: &'static str,
    pub review: Option<&'static str>,
}

pub fn use_case_rule(use_case: &str) -> Option<UseCaseRule> {
    let month = use_case_month(use_case)?;
    let (kind, review) = match use_case {
        "charity" => ("special", Some("non-profit")),
        "emergency" | "k12-education" | "proxy" | "social" => ("special", Some("post-approval")),
        "agents-franchises" => ("special", None),
        _ => ("standard", None),
    };
    Some(UseCaseRule { kind, month, review })
}

pub const UNOFFERED: [(&str, &str); 2] = [
    ("political", "Political campaigns need the brand vetted by Campaign Verify first, which is not set up here."),
    ("sweepstakes", "The carriers publish no price for sweepstakes campaigns, so none is filed here."),
];

pub const UNOFFERED_USE_CASES: [&str; 2] = ["political", "sweepstakes"];

pub fn use_case_refusal(use_case: &str, listed: Option<&[String]>, brand_type: &str) -> Option<&'static str> {
    if use_case == "mixed" && brand_kind(brand_type) == "low-volume" {
        return Some("A low-volume brand files texts of several kinds as low-volume mixed, at its lower month: choose that.");
    }
    let listed = listed?;
    if listed.iter().any(|l| l == use_case) { None } else { Some("The carriers don't offer it to this business.") }
}

#[derive(Clone, Copy, Debug)]
pub struct Limit {
    pub min: usize,
    pub max: usize,
}

pub const DESCRIPTION_LIMIT: Limit = Limit { min: 40, max: 4096 };
pub const OPT_IN_LIMIT: Limit = Limit { min: 40, max: 2048 };
pub const SAMPLES_LIMIT: Limit = Limit { min: 2, max: 5 };
pub const SAMPLE_LIMIT: Limit = Limit { min: 20, max: 1024 };
pub const OPT_OUT_REPLY_LIMIT: Limit = Limit { min: 20, max: 320 };
pub const HELP_REPLY_LIMIT: Limit = Limit { min: 20, max: 320 };
pub const OPT_IN_MESSAGE_LIMIT: Limit = Limit { min: 20, max: 320 };
pub const OPT_IN_KEYWORDS_MAX: usize = 255;

fn credentials_in(href: &str) -> bool {
    let rest = href.split_once("://").map_or(href, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    authority.contains('@')
}

pub fn is_public_link(value: &str) -> bool {
    let Some(url) = madops_base::front::start::whatwg_url(value) else { return false };
    let host = url.hostname.to_lowercase();
    if url.protocol != "https:" || credentials_in(&url.href) || !host.contains('.') {
        return false;
    }
    if host == "localhost" || [".localhost", ".local", ".internal", ".lan", ".home", ".test", ".invalid"].iter().any(|end| host.ends_with(end)) {
        return false;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() == 4 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
        let number = |p: &str| p.parse::<f64>().unwrap_or(f64::INFINITY);
        let (a, b) = (number(parts[0]), number(parts[1]));
        return !(a == 10.0
            || a == 127.0
            || a == 0.0
            || (a == 169.0 && b == 254.0)
            || (a == 172.0 && (16.0..=31.0).contains(&b))
            || (a == 192.0 && b == 168.0)
            || (a == 100.0 && (64.0..=127.0).contains(&b)));
    }
    !host.starts_with('[')
}

fn link_words(field: &str) -> &'static str {
    if field == "privacyPolicyUrl" { "a link to the business's privacy policy" } else { "a link to the business's terms and conditions" }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub field: String,
    pub message: String,
}

fn problem(field: &str, message: String) -> Option<Problem> {
    Some(Problem { field: field.into(), message })
}

fn text_field<'a>(fields: &'a JsonObject, key: &str) -> &'a str {
    fields.get(key).and_then(Value::as_str).unwrap_or("")
}

fn texts(fields: &JsonObject, key: &str) -> Vec<String> {
    fields.get(key).and_then(Value::as_array).map(|items| items.iter().map(|i| i.as_str().unwrap_or("").to_owned()).collect()).unwrap_or_default()
}

pub fn campaign_problem(fields: &JsonObject) -> Option<Problem> {
    for field in ["privacyPolicyUrl", "termsUrl"] {
        let link = fields.get(field).and_then(Value::as_str);
        let Some(link) = link.filter(|l| !trim(l).is_empty()) else {
            return problem(field, format!("The carriers refuse a registration without {}: give the page's full https address.", link_words(field)));
        };
        if !is_public_link(trim(link)) {
            return problem(field, format!("The carriers open {} from the internet: give the full https address of a public page, not {link}.", link_words(field)));
        }
    }
    let keywords = texts(fields, "optInKeywords");
    if !keywords.is_empty() {
        if keywords.iter().any(|k| k.is_empty() || !k.bytes().all(|b| b.is_ascii_alphanumeric())) {
            return problem("optInKeywords", "Each opt-in keyword is one word of letters and digits, such as JOIN.".into());
        }
        if len16(&keywords.join(",")) > OPT_IN_KEYWORDS_MAX {
            return problem("optInKeywords", format!("The carriers take opt-in keywords of {OPT_IN_KEYWORDS_MAX} characters in all."));
        }
        let reply = len16(trim(text_field(fields, "optInMessage")));
        let Limit { min, max } = OPT_IN_MESSAGE_LIMIT;
        if reply < min || reply > max {
            return problem("optInMessage", format!("The carriers need the reply to someone who texts an opt-in keyword, of {min} to {max} characters; this one has {reply}."));
        }
    }
    let between = |field: &str, what: &str, limit: Limit| {
        let length = len16(trim(text_field(fields, field)));
        if length < limit.min || length > limit.max {
            problem(field, format!("The carriers need {what} of {} to {} characters; this one has {length}.", limit.min, limit.max))
        } else {
            None
        }
    };
    let samples = texts(fields, "samples");
    if samples.len() < SAMPLES_LIMIT.min || samples.len() > SAMPLES_LIMIT.max {
        return problem("samples", format!("The carriers need {} to {} sample messages; there are {}.", SAMPLES_LIMIT.min, SAMPLES_LIMIT.max, samples.len()));
    }
    if let Some(short) = samples.iter().position(|m| len16(trim(m)) < SAMPLE_LIMIT.min || len16(trim(m)) > SAMPLE_LIMIT.max) {
        return problem(&format!("samples.{short}"), format!("Each sample message must be {} to {} characters, as a real message would be.", SAMPLE_LIMIT.min, SAMPLE_LIMIT.max));
    }
    between("description", "a description", DESCRIPTION_LIMIT)
        .or_else(|| between("optIn", "how people opt in, described", OPT_IN_LIMIT))
        .or_else(|| between("optOutReply", "an opt-out reply", OPT_OUT_REPLY_LIMIT))
        .or_else(|| between("helpReply", "a help reply", HELP_REPLY_LIMIT))
}

pub const BUSINESS_NAME: &str = "{business_name}";

fn fill(text: &str, name: &str) -> String {
    text.split(BUSINESS_NAME).collect::<Vec<_>>().join(name)
}

static TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(\d{1,2}):(\d{2}) (AM|PM)\b").expect("a pattern"));

fn on_clock(text: &str, country: Option<&str>) -> String {
    if clock_of(country) != Some(Clock::H24) {
        return text.to_owned();
    }
    let said = |found: &Captures| {
        let hour = found[1].parse::<u8>().unwrap_or(0) % 12 + if &found[3] == "PM" { 12 } else { 0 };
        format!("{hour}:{}", &found[2])
    };
    TIME.replace_all(text, said).into_owned()
}

pub fn with_business(text: &JsonObject, name: &str, country: Option<&str>) -> JsonObject {
    let mut out = text.clone();
    for key in ["description", "optIn", "optOutReply", "helpReply"] {
        out.insert(key.into(), json!(fill(text_field(text, key), name)));
    }
    out.insert("samples".into(), json!(texts(text, "samples").iter().map(|s| fill(&on_clock(s, country), name)).collect::<Vec<_>>()));
    out
}

pub const OPT_OUT_REPLY: &str = "{business_name}: you will no longer receive texts from us. Reply START to opt back in.";
pub const HELP_REPLY: &str = "{business_name}: for help, reply with your question and we will answer. Reply STOP to opt out.";

pub fn starting_wording(use_case: &str, name: &str, country: Option<&str>) -> Value {
    let Some(starter) = starter(use_case) else { return Value::Null };
    let filled = with_business(&starter, name, country);
    json!({
        "description": filled.get("description"),
        "samples": filled.get("samples"),
        "optIn": null,
        "optOutReply": filled.get("optOutReply"),
        "helpReply": filled.get("helpReply"),
    })
}

pub const OPT_IN_WAYS: [(&str, &str); 5] = [
    ("website-form", "Customers give their mobile number on a form on our website and tick an unticked box agreeing to receive our texts."),
    ("booking", "Customers give their mobile number when they book online and tick an unticked box agreeing to receive our texts."),
    ("in-person", "Customers give us their mobile number in person or on a call and tell us they agree to receive our texts."),
    ("paper", "Customers write their mobile number on a paper form and sign that they agree to receive our texts."),
    ("texts-first", "Customers text our number first, and we answer them in the same conversation."),
];

fn ready_wording(use_case: &str) -> Option<(&'static str, [&'static str; 2])> {
    Some(match use_case {
        "notifications" => (
            "Updates about the work customers asked us to do and about their account with us.",
            [
                "{business_name}: hi {first_name}, our team is on the way and should be with you by 10:00 AM. Reply STOP to opt out.",
                "{business_name}: hi {first_name}, the work is finished. Reply with any questions. Reply STOP to opt out.",
            ],
        ),
        "delivery-notifications" => (
            "Updates on orders customers placed with us: sent, on the way and delivered.",
            [
                "{business_name}: your order is on its way and should arrive tomorrow. Reply STOP to opt out.",
                "{business_name}: your order was delivered today. Reply with any questions. Reply STOP to opt out.",
            ],
        ),
        "two-factor" => (
            "One-time codes customers ask for to sign in to their account with us.",
            [
                "{business_name}: your sign-in code is 123456. It works for 10 minutes. Reply STOP to opt out.",
                "{business_name}: use 654321 to confirm your mobile number. Never share this code. Reply STOP to opt out.",
            ],
        ),
        "security-alerts" => (
            "Alerts about changes to a customer's account with us, such as a new sign-in or password.",
            [
                "{business_name}: your password was changed today. If this was not you, call us. Reply STOP to opt out.",
                "{business_name}: new sign-in to your account. If this was not you, call us. Reply STOP to opt out.",
            ],
        ),
        "fraud-alerts" => (
            "Warnings to customers about payments or activity on their account that look wrong.",
            [
                "{business_name}: did you make a payment of $120.00 today? Reply YES or NO. Reply STOP to opt out.",
                "{business_name}: we stopped a payment on your account that looked wrong. Call us to check it. Reply STOP to opt out.",
            ],
        ),
        "higher-education" => (
            "Messages from our college or university to its students and staff about classes, deadlines and events.",
            [
                "{business_name}: registration for spring classes opens on Monday at 9:00 AM. Reply STOP to opt out.",
                "{business_name}: your library book is due on Friday. Reply with any questions. Reply STOP to opt out.",
            ],
        ),
        "k12-education" => (
            "Messages from our school to parents and staff about classes, closures and events.",
            [
                "{business_name}: school opens two hours late tomorrow because of snow. Reply STOP to opt out.",
                "{business_name}: the parents' meeting is on Thursday at 6:00 PM in the main hall. Reply STOP to opt out.",
            ],
        ),
        "polling-voting" => (
            "Short surveys and polls we run with our customers and members.",
            [
                "{business_name}: how did we do, {first_name}? Reply with a number from 1 to 5. Reply STOP to opt out.",
                "{business_name}: which evening suits you for the next meeting? Reply A for Tuesday or B for Thursday. Reply STOP to opt out.",
            ],
        ),
        "public-service-announcements" => (
            "Announcements to the public about local services, safety and events.",
            [
                "{business_name}: the library is closed on Monday for repairs. Reply STOP to opt out.",
                "{business_name}: free flu shots this Saturday from 9:00 AM at the community center. Reply STOP to opt out.",
            ],
        ),
        "mixed" | "low-volume-mixed" => (
            "Appointment reminders, updates on work customers asked us to do, and answers to their questions.",
            [
                "{business_name}: hi {first_name}, this is a reminder of your appointment tomorrow at 10:00 AM. Reply C to confirm. Reply STOP to opt out.",
                "{business_name}: hi {first_name}, your estimate is ready. Reply with any questions. Reply STOP to opt out.",
            ],
        ),
        "charity" => (
            "News and requests for donations from our charity to its supporters.",
            [
                "{business_name}: thank you for your donation, {first_name}. Your receipt is in your email. Reply STOP to opt out.",
                "{business_name}: our food drive is on Saturday from 10:00 AM. Reply YES if you can help. Reply STOP to opt out.",
            ],
        ),
        "emergency" => (
            "Urgent warnings about danger to people, such as severe weather or an evacuation.",
            [
                "{business_name}: severe storm warning until 6:00 PM. Stay indoors and away from windows. Reply STOP to opt out.",
                "{business_name}: the evacuation is over and the building is open again. Reply STOP to opt out.",
            ],
        ),
        "proxy" => (
            "Messages between two people who reach each other through us without seeing each other's number.",
            [
                "{business_name}: your driver is outside. Reply here to message them. Reply STOP to opt out.",
                "{business_name}: {first_name} wrote: I can be there at 10:00 AM. Reply here to answer. Reply STOP to opt out.",
            ],
        ),
        "social" => (
            "Messages between members of our community, and notices about their own activity in it.",
            [
                "{business_name}: {first_name} sent you a message. Open the app to read it. Reply STOP to opt out.",
                "{business_name}: your post has 3 new replies. Reply STOP to opt out.",
            ],
        ),
        "agents-franchises" => (
            "Messages from our local agents or branches to their own customers about appointments and requests.",
            [
                "{business_name}: hi {first_name}, your local agent will call you tomorrow at 10:00 AM. Reply STOP to opt out.",
                "{business_name}: hi {first_name}, your branch has your request and will reply today. Reply STOP to opt out.",
            ],
        ),
        _ => return None,
    })
}

pub fn starter(use_case: &str) -> Option<JsonObject> {
    let (description, samples, opt_in, opt_out_reply, help_reply) = match use_case {
        "appointment-reminders" => (
            "Reminders and confirmations of appointments customers booked with us.",
            [
                "{business_name}: hi {first_name}, this is a reminder of your appointment tomorrow at 10:00 AM. Reply C to confirm. Reply STOP to opt out.",
                "Hi {first_name}, your appointment on Friday at 2:30 PM is confirmed. Reply STOP to opt out.",
            ],
            "Customers give their mobile number when they book online or by phone and tick a box agreeing to appointment texts.",
            "You will no longer receive texts from us. Reply START to opt back in.",
            "For help, call us or reply with your question. Reply STOP to opt out.",
        ),
        "customer-care" => (
            "Answers to questions customers send us and updates on their requests.",
            [
                "Thanks for your message, {first_name}. Your request is with the {business_name} team and we will reply today. Reply STOP to opt out.",
                "Hi {first_name}, your order is ready to collect from tomorrow at 9:00 AM. Reply with any questions. Reply STOP to opt out.",
            ],
            "Customers text us first, or give their number on our contact form and agree to receive replies by text.",
            "You will no longer receive texts from us. Reply START to opt back in.",
            "For help, reply with your question. Reply STOP to opt out.",
        ),
        "marketing" => (
            "Offers and news for customers who asked to receive them.",
            [
                "{business_name}: {first_name}, our spring offer is here: 20% off this week. Reply STOP to opt out.",
                "New this month at our studio: evening classes from Tuesday. Book on our website. Reply STOP to opt out.",
            ],
            "Customers tick an unticked box on our website form agreeing to receive marketing texts.",
            "You will no longer receive marketing texts from us. Reply START to opt back in.",
            "For help, reply with your question. Reply STOP to opt out.",
        ),
        other => {
            let (description, samples) = ready_wording(other)?;
            (description, samples, "", OPT_OUT_REPLY, HELP_REPLY)
        }
    };
    let Value::Object(out) = json!({
        "useCase": use_case,
        "description": description,
        "samples": samples,
        "optIn": opt_in,
        "optOutReply": opt_out_reply,
        "helpReply": help_reply,
    }) else {
        return None;
    };
    Some(out)
}

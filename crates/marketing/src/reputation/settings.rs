// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::Place;
use madops_base::record::schemas::ID;
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::objects::{ObjectKind, Remove, Row, field, number, row_of, str_list};

pub static SETTINGS: ObjectKind = ObjectKind {
    json_arrays: &["ai_agents"],
    ..ObjectKind::new(
        "reputation-settings",
        "reputation_settings",
        &[
            "notify_user_ids", "request_channel", "request_message", "request_subject", "cooldown_days", "ai_mode", "ai_wait", "ai_wait_unit", "ai_instructions", "ai_agents", "spam_check", "balancing", "primary_source_id",
            "custom_link", "request_channels", "platforms", "reviews_summary_on", "reviews_summary", "reviews_summary_at", "reviews_summary_count",
        ],
        Remove::Values(
            r#"{"notify_user_ids":[],"request_channel":"sms","request_message":null,"request_subject":null,"cooldown_days":30,"ai_mode":"off","ai_wait":0,"ai_wait_unit":"minutes","ai_instructions":null,"ai_agents":[],"spam_check":false,"balancing":true,"primary_source_id":null,"custom_link":null,"request_channels":{},"platforms":[],"reviews_summary_on":false}"#,
        ),
    )
};

pub const CHANNELS: [&str; 3] = ["sms", "email", "whatsapp"];
pub const MAX_AI_AGENTS: usize = 10;

pub fn request_channel() -> Schema {
    z::enumeration(&CHANNELS)
}

pub fn ai_mode() -> Schema {
    z::enumeration(&["auto", "suggest", "off"])
}

pub fn ai_tone() -> Schema {
    z::enumeration(&["friendly", "professional", "warm", "enthusiastic", "apologetic", "concise"])
}

fn tone_words(tone: &str) -> &'static str {
    match tone {
        "friendly" => "friendly and relaxed",
        "professional" => "professional and courteous",
        "warm" => "warm and personal",
        "enthusiastic" => "upbeat and enthusiastic",
        "apologetic" => "warmly apologetic about their experience",
        _ => "brief: two sentences at most",
    }
}

pub fn ai_agent() -> Schema {
    z::object([
        ("name", z::string().trim().min(1).max(60)),
        ("ratings", z::array(z::number().int().min(1).max(5)).min(1).max(5)),
        ("sites", z::array(z::string().trim().min(1).max(63)).max(20)),
        ("tone", ai_tone()),
        ("instructions", z::string().trim().max(500).nullable()),
        ("mode", ai_mode()),
    ])
}

pub fn wait_unit() -> Schema {
    z::enumeration(&["minutes", "hours", "days"])
}

pub fn repeat_unit() -> Schema {
    z::enumeration(&["hours", "days"])
}

pub fn request_template() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string().trim().min(1).max(100)),
        ("subject", z::string().trim().max(200).nullable()),
        ("body", z::string().trim().min(1).max(1_600)),
        ("live", z::boolean()),
    ])
}

fn channel_fields() -> Vec<(&'static str, Schema)> {
    vec![
        ("enabled", z::boolean()),
        ("delay", z::object([("value", z::number().int().min(0).max(10_000)), ("unit", wait_unit())])),
        ("repeat", z::object([("every", z::number().int().min(0).max(1_000)), ("unit", repeat_unit())])),
        ("maxRetries", z::number().int().min(0).max(10)),
        ("sender", z::string().trim().min(1).max(320).nullable()),
        ("senderName", z::string().trim().min(1).max(100).nullable()),
        ("templates", z::array(request_template()).max(20)),
        ("fallbackTemplateId", ID.clone().nullable()),
        ("variables", z::record(z::string(), z::string())),
        ("testimonialTemplateId", ID.clone().nullable()),
        ("testimonialVariables", z::record(z::string(), z::string())),
    ]
}

pub fn channel_settings() -> Schema {
    z::object(channel_fields())
}

fn channel_default() -> Map<String, Value> {
    let Value::Object(o) = json!({
        "enabled": true,
        "delay": { "value": 0, "unit": "minutes" },
        "repeat": { "every": 0, "unit": "days" },
        "maxRetries": 3,
        "sender": null,
        "senderName": null,
        "templates": [],
        "fallbackTemplateId": null,
        "variables": {},
        "testimonialTemplateId": null,
        "testimonialVariables": {},
    }) else {
        unreachable!()
    };
    o
}

pub fn kept_agents(agents: &[Value]) -> Vec<Value> {
    agents
        .iter()
        .map(|a| {
            let mut out = a.clone();
            let mut ratings: Vec<i64> = Vec::new();
            for r in a["ratings"].as_array().into_iter().flatten().filter_map(Value::as_i64) {
                if !ratings.contains(&r) {
                    ratings.push(r);
                }
            }
            ratings.sort_unstable();
            let mut sites: Vec<String> = Vec::new();
            for s in str_list(&a["sites"]) {
                if !sites.contains(&s) {
                    sites.push(s);
                }
            }
            out["ratings"] = json!(ratings);
            out["sites"] = json!(sites);
            if a["instructions"].as_str() == Some("") {
                out["instructions"] = Value::Null;
            }
            out
        })
        .collect()
}

fn agents_of(stored: &Value) -> Vec<Value> {
    let Some(items) = stored.as_array() else { return Vec::new() };
    let schema = ai_agent();
    items.iter().filter_map(|item| schema.parse(item).ok()).take(MAX_AI_AGENTS).collect()
}

pub fn agent_for(settings: &Settings, rating: f64, site: &str) -> Option<Value> {
    settings
        .ai_agents
        .iter()
        .find(|a| a["ratings"].as_array().is_some_and(|r| r.iter().any(|x| x.as_f64() == Some(rating))) && (a["sites"].as_array().is_none_or(Vec::is_empty) || str_list(&a["sites"]).iter().any(|s| s == site)))
        .cloned()
}

pub fn ai_instructions_for(settings: &Settings, agent: Option<&Value>) -> Option<String> {
    let Some(agent) = agent else { return settings.ai_instructions.clone() };
    let joined = [format!("Write in a {} tone.", tone_words(agent["tone"].as_str().unwrap_or_default())), agent["instructions"].as_str().unwrap_or_default().to_owned()].join(" ");
    Some(madops_base::z::js_trim(&joined).to_owned())
}

fn channel_of(stored: &Value) -> Value {
    let mut out = channel_default();
    for (key, schema) in channel_fields() {
        if let Ok(parsed) = schema.parse(stored.get(key).unwrap_or(&Value::Null))
            && stored.get(key).is_some()
        {
            out.insert(key.into(), parsed);
        }
    }
    Value::Object(out)
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub channel: String,
    pub message: Option<String>,
    pub subject: Option<String>,
    pub cooldown_days: f64,
    pub notify_user_ids: Vec<String>,
    pub ai_mode: String,
    pub ai_wait: Value,
    pub ai_instructions: Option<String>,
    pub ai_agents: Vec<Value>,
    pub spam_check: bool,
    pub balancing: bool,
    pub primary_source_id: Option<String>,
    pub custom_link: Option<String>,
    pub channels: Map<String, Value>,
    pub platforms: Vec<String>,
    pub reviews_summary: Value,
}

impl Settings {
    pub fn channel(&self, name: &str) -> Value {
        self.channels.get(name).cloned().unwrap_or_else(|| Value::Object(channel_default()))
    }
}

pub async fn load_settings_row(db: &Db, place: &Place, lock: bool) -> Result<Option<Row>, Error> {
    let sql = format!("SELECT * FROM reputation_settings WHERE sub_account_id = $1 AND account_id = $2 {}", if lock { "FOR UPDATE" } else { "" });
    Ok(db.query(&sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]).await?.first().map(row_of))
}

fn opt_string(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_owned)
}

pub fn settings_from(row: Option<&Row>) -> Settings {
    let get = |key: &str| row.and_then(|r| r.get(key));
    let empty = Value::Object(Map::new());
    let channels = match get("request_channels") {
        Some(v @ Value::Object(_)) => v.clone(),
        _ => empty,
    };
    let pick = |schema: Schema, key: &str, fallback: &str| get(key).and_then(|v| schema.parse(v).ok()).and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_else(|| fallback.to_owned());
    let count = get("reviews_summary_count");
    Settings {
        channel: pick(request_channel(), "request_channel", "sms"),
        message: opt_string(get("request_message")),
        subject: opt_string(get("request_subject")),
        cooldown_days: match row {
            None => 30.0,
            Some(r) => number(field(r, "cooldown_days")),
        },
        notify_user_ids: get("notify_user_ids").map(str_list).unwrap_or_default(),
        ai_mode: pick(ai_mode(), "ai_mode", "off"),
        ai_wait: json!({ "value": crate::objects::js_number_value(row.map_or(0.0, |r| number(field(r, "ai_wait")))), "unit": pick(wait_unit(), "ai_wait_unit", "minutes") }),
        ai_instructions: opt_string(get("ai_instructions")),
        ai_agents: agents_of(get("ai_agents").unwrap_or(&Value::Null)),
        spam_check: get("spam_check").and_then(Value::as_bool) == Some(true),
        balancing: row.is_none() || get("balancing").and_then(Value::as_bool) != Some(false),
        primary_source_id: opt_string(get("primary_source_id")),
        custom_link: opt_string(get("custom_link")),
        channels: CHANNELS.iter().map(|c| ((*c).to_owned(), channel_of(channels.get(*c).unwrap_or(&Value::Null)))).collect(),
        platforms: get("platforms").map(str_list).unwrap_or_default(),
        reviews_summary: json!({
            "on": get("reviews_summary_on").and_then(Value::as_bool) == Some(true),
            "text": get("reviews_summary").filter(|v| v.is_string()).cloned().unwrap_or(Value::Null),
            "at": get("reviews_summary_at").filter(|v| v.is_string()).cloned().unwrap_or(Value::Null),
            "count": match count {
                None | Some(Value::Null) => Value::Null,
                Some(c) => crate::objects::js_number_value(number(c)),
            },
        }),
    }
}

pub async fn settings_of(db: &Db, place: &Place) -> Result<Settings, Error> {
    Ok(settings_from(load_settings_row(db, place, false).await?.as_ref()))
}

pub async fn notify_new_reviews(db: &Db, place: &Place) -> Result<Vec<String>, Error> {
    Ok(settings_of(db, place).await?.notify_user_ids)
}

pub fn wait_ms(wait: &Value) -> i64 {
    let unit = match wait["unit"].as_str() {
        Some("days") => 86_400_000.0,
        Some("hours") => 3_600_000.0,
        _ => 60_000.0,
    };
    (wait["value"].as_f64().unwrap_or(0.0) * unit) as i64
}

pub fn live_template(channel: &Value) -> Option<Value> {
    channel["templates"].as_array().and_then(|t| t.iter().find(|t| t["live"].as_bool() == Some(true))).cloned()
}

pub fn settings_json(s: &Settings) -> Value {
    json!({
        "channel": s.channel,
        "message": s.message,
        "subject": s.subject,
        "cooldownDays": crate::objects::js_number_value(s.cooldown_days),
        "notifyUserIds": s.notify_user_ids,
        "aiMode": s.ai_mode,
        "aiWait": s.ai_wait,
        "aiInstructions": s.ai_instructions,
        "aiAgents": s.ai_agents,
        "spamCheck": s.spam_check,
        "balancing": s.balancing,
        "primarySourceId": s.primary_source_id,
        "customLink": s.custom_link,
        "channels": s.channels,
        "platforms": s.platforms,
        "reviewsSummary": s.reviews_summary,
    })
}

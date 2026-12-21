// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::record::{Place, RecordUndoTarget, Restored, derived_id, one, rows, text};
use madops_base::seams::engine::{ListenerTrigger, TriggerListener, drop_trigger_listeners, set_trigger_listener};
use madops_base::tool::RoleAction;
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

pub const SCORE_LIMIT: i64 = 1_000_000;

pub fn bounded_score(score: f64) -> i64 {
    let truncated = score.trunc();
    (-(SCORE_LIMIT as f64)).max((SCORE_LIMIT as f64).min(truncated)) as i64
}

pub const APPLY_TOOL: &str = "contacts.engagement-score.apply";
pub const RULES_SET_TOOL: &str = "contacts.engagement-score.rules.set";
pub const SCORE_RULES_KIND: &str = "contact-score-rules";
pub const SCORE_KIND: &str = "contact-score";
const LISTENER_KEY: &str = "contacts.engagement-score:";

pub const SCORE_EVENTS: [&str; 7] = ["email-opened", "email-clicked", "form-submitted", "appointment-booked", "page-visited", "payment-received", "message-received"];

pub const OPTION_NAMES: [&str; 5] = ["formId", "calendarId", "templateId", "path", "channel"];

pub const MESSAGE_CHANNELS: [&str; 8] = ["sms", "email", "whatsapp", "facebook", "instagram", "telegram", "tiktok", "live-chat"];

pub struct ScoreTrigger {
    pub trigger: &'static str,
    pub types: &'static [&'static str],
    pub options: &'static [&'static str],
}

pub fn score_trigger(event: &str) -> ScoreTrigger {
    match event {
        "email-opened" => ScoreTrigger { trigger: "email.opened", types: &["email.opened"], options: &[] },
        "email-clicked" => ScoreTrigger { trigger: "email.clicked", types: &["email.clicked"], options: &["templateId"] },
        "form-submitted" => ScoreTrigger { trigger: "form.submitted", types: &["sites.form.submitted"], options: &["formId"] },
        "appointment-booked" => ScoreTrigger { trigger: "appointment.booked", types: &["calendars.booking.created"], options: &["calendarId"] },
        "page-visited" => ScoreTrigger { trigger: "page.viewed", types: &["sites.page.viewed"], options: &["path"] },
        "payment-received" => ScoreTrigger { trigger: "payment.received", types: &["payments.payment.succeeded"], options: &[] },
        _ => ScoreTrigger { trigger: "message.received", types: &["conversations.message.received"], options: &["channel"] },
    }
}

pub fn score_cap() -> Schema {
    z::object([
        ("points", z::number().int().min(1).max(SCORE_LIMIT).describe("The most points this rule adds to (or takes from) one Contact.")),
        ("days", z::number().int().min(1).max(3650).nullable().default(Value::Null).describe("Counted over the last this many days; null counts every event the rule ever counted.")),
    ])
}

pub fn score_rule_input() -> Schema {
    z::object([
        ("id", z::uuid().optional().describe("An existing rule kept (its counted events and cap go on); leave it out for a new rule.")),
        ("event", z::enumeration(&SCORE_EVENTS).describe("What the Contact does.")),
        (
            "points",
            z::number()
                .int()
                .min(-1000)
                .max(1000)
                .refine(|p| p.as_f64() != Some(0.0), "A rule adds or takes away at least 1 point.")
                .describe("Points added each time (negative takes them away)."),
        ),
        ("formId", z::uuid().optional().describe("form-submitted only: just this form.")),
        ("calendarId", z::uuid().optional().describe("appointment-booked only: just this Calendar.")),
        ("templateId", z::uuid().optional().describe("email-clicked only: just emails of this template.")),
        ("path", z::string().trim().min(1).max(500).optional().describe("page-visited only: just this page's path, such as /pricing.")),
        ("channel", z::enumeration(&MESSAGE_CHANNELS).optional().describe("message-received only: just messages on this Channel.")),
        ("cap", score_cap().nullable().optional().describe("An optional cap per Contact; none by default.")),
    ])
}

pub fn score_rule() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("event", z::enumeration(&SCORE_EVENTS)),
        ("points", z::number().int()),
        ("formId", z::uuid().optional()),
        ("calendarId", z::uuid().optional()),
        ("templateId", z::uuid().optional()),
        ("path", z::string().optional()),
        ("channel", z::enumeration(&MESSAGE_CHANNELS).optional()),
        ("cap", z::object([("points", z::number().int()), ("days", z::number().int().nullable())]).nullable()),
    ])
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScoreRules {
    pub id: String,
    pub rules: Vec<Value>,
    pub version: i64,
}

pub fn score_rules_id(place: &Place) -> String {
    derived_id(&["contact-score-rules", &place.account_id, &place.sub_account_id])
}

pub fn rule_options(rule: &Value) -> JsonObject {
    let mut out = Map::new();
    let event = rule.get("event").and_then(Value::as_str).unwrap_or("");
    for name in score_trigger(event).options {
        if let Some(value) = rule.get(*name) {
            out.insert((*name).to_owned(), value.clone());
        }
    }
    out
}

pub fn foreign_option(rule: &Value) -> Option<&'static str> {
    let event = rule.get("event").and_then(Value::as_str).unwrap_or("");
    let allowed = score_trigger(event).options;
    OPTION_NAMES.into_iter().find(|name| rule.get(*name).is_some() && !allowed.contains(name))
}

pub fn parsed(value: &Value) -> Vec<Value> {
    let Some(items) = value.as_array() else { return Vec::new() };
    let schema = score_rule();
    items.iter().filter_map(|r| schema.parse(r).ok()).collect()
}

pub async fn load_score_rules(db: &Db, place: &Place, lock: bool) -> Result<ScoreRules, Error> {
    if lock {
        db.query(
            "INSERT INTO contact_score_rules (sub_account_id, account_id, id) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
            &[text(&place.sub_account_id), text(&place.account_id), text(score_rules_id(place))],
        )
        .await?;
    }
    let row = one(
        db,
        &format!("SELECT id, rules, version FROM contact_score_rules WHERE sub_account_id = $1 AND account_id = $2 {}", if lock { "FOR UPDATE" } else { "" }),
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    Ok(match row {
        Some(row) => ScoreRules { id: row.string("id"), rules: parsed(&row.value("rules")), version: row.i64("version").unwrap_or(0) },
        None => ScoreRules { id: score_rules_id(place), rules: Vec::new(), version: 0 },
    })
}

pub async fn write_score_rules(db: &Db, place: &Place, rules: &[Value]) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE contact_score_rules SET rules = $3, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 RETURNING version",
        &[text(&place.sub_account_id), text(&place.account_id), Param::json(&Value::Array(rules.to_vec()))],
    )
    .await?;
    keep_listening(db, rules).await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(0))
}

async fn keep_listening(db: &Db, rules: &[Value]) -> Result<(), Error> {
    drop_trigger_listeners(db, &format!("{LISTENER_KEY}%")).await?;
    for rule in rules {
        let id = rule.get("id").and_then(Value::as_str).unwrap_or("");
        let trigger = score_trigger(rule.get("event").and_then(Value::as_str).unwrap_or(""));
        let mut data = Map::new();
        data.insert("ruleId".into(), Value::String(id.to_owned()));
        set_trigger_listener(
            db,
            &TriggerListener {
                key: format!("{LISTENER_KEY}{id}"),
                tool: APPLY_TOOL.to_owned(),
                types: trigger.types.iter().map(|t| (*t).to_owned()).collect(),
                triggers: vec![ListenerTrigger { kind: trigger.trigger.to_owned(), options: rule_options(rule) }],
                data: Some(data),
                seen_as: None,
            },
        )
        .await?;
    }
    Ok(())
}

pub fn score_rules_out(s: &ScoreRules) -> Value {
    json!({ "rules": s.rules })
}

pub fn log_score_rules(ctx: &Ctx, before: &ScoreRules, after: &ScoreRules) {
    ctx.activity.change(ChangeLine::new(
        SCORE_RULES_KIND,
        &before.id,
        score_rules_out(before).as_object().cloned(),
        score_rules_out(after).as_object().cloned(),
        Some(before.version),
        after.version,
    ));
}

pub struct ScoreRulesUndo;

#[async_trait]
impl RecordUndoTarget for ScoreRulesUndo {
    fn right(&self) -> Option<(String, RoleAction)> {
        Some(("contacts".to_owned(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, db: &Db, place: &Place, _record_id: &str) -> Result<Option<i64>, Error> {
        Ok(Some(load_score_rules(db, place, true).await?.version))
    }

    async fn restore(&self, db: &Db, place: &Place, _record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let rules = parsed(state.get("rules").unwrap_or(&Value::Null));
        Ok(Restored { version: write_score_rules(db, place, &rules).await?, ..Restored::default() })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Score {
    pub score: i64,
    pub version: i64,
}

pub async fn lock_scores(db: &Db, place: &Place, contact_ids: &[String]) -> Result<BTreeMap<String, Score>, Error> {
    let ids: Vec<String> = contact_ids.iter().cloned().collect::<BTreeSet<_>>().into_iter().collect();
    let mut out = BTreeMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    db.query(
        "INSERT INTO contact_scores (sub_account_id, account_id, contact_id) SELECT $1, $2, id FROM unnest($3::uuid[]) AS t(id) ORDER BY id ON CONFLICT DO NOTHING",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
    )
    .await?;
    let found = rows(
        db,
        "SELECT contact_id, score, version FROM contact_scores WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = ANY ($3::uuid[]) ORDER BY contact_id FOR UPDATE",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
    )
    .await?;
    for row in found {
        out.insert(row.string("contact_id"), Score { score: row.i64("score").unwrap_or(0), version: row.i64("version").unwrap_or(0) });
    }
    Ok(out)
}

pub async fn read_score(db: &Db, place: &Place, contact_id: &str) -> Result<i64, Error> {
    let row = one(
        db,
        "SELECT score FROM contact_scores WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("score")).unwrap_or(0))
}

pub async fn lock_score(db: &Db, place: &Place, contact_id: &str) -> Result<Score, Error> {
    Ok(lock_scores(db, place, &[contact_id.to_owned()]).await?.get(contact_id).copied().unwrap_or(Score { score: 0, version: 0 }))
}

pub async fn write_score(db: &Db, place: &Place, contact_id: &str, score: i64) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE contact_scores SET score = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 RETURNING version",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(bounded_score(score as f64).to_string())],
    )
    .await?;
    let Some(row) = row else { return Err(Error::other(format!("the score of {contact_id} was not locked first"))) };
    Ok(row.i64("version").unwrap_or(0))
}

pub fn score_snapshot(score: i64) -> JsonObject {
    let mut out = Map::new();
    out.insert("engagementScore".into(), Value::from(score));
    out
}

pub fn score_in(snapshot: &Value) -> Option<f64> {
    snapshot.get("engagementScore").and_then(Value::as_f64).filter(|v| v.is_finite())
}

pub fn score_logged_as(snapshot: Value, hidden: &BTreeSet<String>) -> Value {
    if !hidden.contains("engagementScore") {
        return snapshot;
    }
    match snapshot {
        Value::Object(map) => Value::Object(map.into_iter().filter(|(key, _)| key != "engagementScore").collect()),
        Value::Array(items) => Value::Object(items.into_iter().enumerate().map(|(i, v)| (i.to_string(), v)).collect::<Map<String, Value>>()),
        other => other,
    }
}

pub fn log_score(ctx: &Ctx, contact_id: &str, before: Score, after: Score) {
    ctx.activity.change(ChangeLine::new(SCORE_KIND, contact_id, Some(score_snapshot(before.score)), Some(score_snapshot(after.score)), Some(before.version), after.version));
}

pub struct TakenBack {
    pub from: Score,
    pub to: Score,
}

pub async fn take_back(db: &Db, place: &Place, contact_id: &str, before: &Value, after: &Value) -> Result<Option<TakenBack>, Error> {
    let (Some(was), Some(left)) = (score_in(before), score_in(after)) else { return Ok(None) };
    if was == left {
        return Ok(None);
    }
    let from = lock_score(db, place, contact_id).await?;
    let score = bounded_score(from.score as f64 + was - left);
    let version = write_score(db, place, contact_id, score).await?;
    Ok(Some(TakenBack { from, to: Score { score, version } }))
}

pub async fn count_event(db: &Db, place: &Place, rule: &Value, event_id: &str, contact_id: &str, at_ms: i64) -> Result<Option<i64>, Error> {
    let mut points = rule.get("points").and_then(Value::as_i64).unwrap_or(0);
    let rule_id = rule.get("id").and_then(Value::as_str).unwrap_or("");
    let at = iso_ms(at_ms);
    if let Some(cap) = rule.get("cap").filter(|c| c.is_object()) {
        let days = cap.get("days").and_then(Value::as_i64);
        let found = rows(
            db,
            "SELECT sum(abs(points)) AS used FROM contact_score_events
        WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND rule_id = $4
          AND ($5::integer IS NULL OR counted_at > $6::timestamptz - make_interval(days => $5::integer))",
            &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(rule_id), days.map_or(Param::Null, |d| text(d.to_string())), text(&at)],
        )
        .await?;
        let used = found.first().and_then(|r| r.str("used")).and_then(|u| u.parse::<i64>().ok()).unwrap_or(0);
        let room = (cap.get("points").and_then(Value::as_i64).unwrap_or(0) - used).max(0);
        points = points.signum() * points.abs().min(room);
    }
    let counted = rows(
        db,
        "INSERT INTO contact_score_events (sub_account_id, account_id, event_id, rule_id, contact_id, points, counted_at) VALUES ($1, $2, $3, $4, $5, $6, $7)
     ON CONFLICT DO NOTHING RETURNING event_id",
        &[text(&place.sub_account_id), text(&place.account_id), text(event_id), text(rule_id), text(contact_id), text(points.to_string()), text(&at)],
    )
    .await?;
    Ok(if counted.is_empty() { None } else { Some(points) })
}

pub async fn move_score_events(db: &Db, place: &Place, merged_id: &str, kept_id: &str) -> Result<(), Error> {
    db.query(
        "UPDATE contact_score_events SET contact_id = $4, merged_from = merged_from || contact_id WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(merged_id), text(kept_id)],
    )
    .await?;
    Ok(())
}

pub async fn move_score_events_back(db: &Db, place: &Place, kept_id: &str, merged_id: &str) -> Result<(), Error> {
    db.query(
        "UPDATE contact_score_events SET contact_id = $4, merged_from = merged_from[1:cardinality(merged_from) - 1]
      WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND cardinality(merged_from) > 0 AND merged_from[cardinality(merged_from)] = $4",
        &[text(&place.sub_account_id), text(&place.account_id), text(kept_id), text(merged_id)],
    )
    .await?;
    Ok(())
}

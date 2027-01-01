// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::json::same_value;
use madops_base::kit::uuidv7;
use madops_base::record::{
    EXAMPLE_ID, Place, Put, RECORD_ID, RecordUndoTarget, Restored, configuration, db_of, find_records, forbidden, hold_records, invalid, lock_records, place_of, record_tool, refuse_new_hidden_calendars,
};
use madops_base::seams::engine::{LISTENER_EVENT, due_event, take_due};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::contact::{fields_for, visible_contact};
use crate::score::{
    APPLY_TOOL, RULES_SET_TOOL, SCORE_LIMIT, ScoreRules, Score, bounded_score, count_event, foreign_option, load_score_rules, lock_score, log_score, log_score_rules, rule_options, score_rule,
    score_rule_input, score_rules_out, score_snapshot, score_trigger, take_back, write_score, write_score_rules,
};
use crate::store::{KIND, hidden_own, load_rows};

const MAX_RULES: i64 = 50;

fn rules_schema() -> z::Schema {
    z::object([("rules", z::array(score_rule()))])
}

async fn refuse_hidden_score(ctx: &Ctx, db: &Db, place: &Place, doing: &str) -> Result<(), Error> {
    if hidden_own(&fields_for(ctx, db, place).await?.1).contains("engagementScore") {
        return Err(forbidden(format!("Your Role hides Contacts' engagement score, so it cannot {doing}."), None).into());
    }
    Ok(())
}

pub struct ScoreUndo;

#[async_trait]
impl RecordUndoTarget for ScoreUndo {
    fn judges_itself(&self) -> bool {
        true
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let ids = [record_id.to_owned()];
        lock_records(db, place, &ids).await?;
        let found = find_records(db, place, &ids, false).await?;
        if !found.get(record_id).is_some_and(|r| r.kind == KIND && r.deleted_at.is_none()) {
            return Ok(None);
        }
        if !load_rows(db, place, &ids, false).await?.get(record_id).is_some_and(|r| r.erased_at.is_none()) {
            return Ok(None);
        }
        Ok(Some(lock_score(db, place, record_id).await?.version))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if let Some(back) = take_back(db, place, record_id, state, was.unwrap_or(&Value::Null)).await? {
            return Ok(Restored { version: back.to.version, also_changed: None, put: Some(Put { before: Some(score_snapshot(back.from.score)), after: Some(score_snapshot(back.to.score)) }) });
        }
        let now = lock_score(db, place, record_id).await?;
        Ok(Restored { version: now.version, also_changed: None, put: Some(Put { before: Some(score_snapshot(now.score)), after: Some(score_snapshot(now.score)) }) })
    }

    async fn may_undo(&self, ctx: &Ctx, place: &Place, _record_id: &str) -> Result<(), Error> {
        refuse_hidden_score(ctx, db_of(ctx)?, place, "take a change of it back").await
    }
}

async fn rules_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(score_rules_out(&load_score_rules(db_of(&ctx)?, &place_of(&ctx.tenant)?, false).await?))
}

fn without_id(rule: &Value) -> Value {
    Value::Object(rule.as_object().map(|m| m.iter().filter(|(k, _)| *k != "id").map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default())
}

async fn rules_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = load_score_rules(db, &place, true).await?;
    refuse_new_hidden_calendars(&ctx, &place, &json!(before.rules), &input["rules"]).await?;
    let known: Vec<String> = before.rules.iter().filter_map(|r| r.get("id").and_then(Value::as_str)).map(str::to_owned).collect();
    let mut seen: Vec<String> = Vec::new();
    let mut given: Vec<(Option<String>, Map<String, Value>)> = Vec::new();
    for (i, rule) in input["rules"].as_array().into_iter().flatten().enumerate() {
        let id = rule.get("id").and_then(Value::as_str).map(str::to_owned);
        if let Some(id) = &id {
            if !known.contains(id) {
                return Err(invalid(format!("rules.{i}.id"), format!("There is no rule {id}; leave the id out for a new rule.")).into());
            }
            if seen.contains(id) {
                return Err(invalid(format!("rules.{i}.id"), format!("The rule {id} is named twice.")).into());
            }
            seen.push(id.clone());
        }
        if let Some(foreign) = foreign_option(rule) {
            let event = rule.get("event").and_then(Value::as_str).unwrap_or("");
            return Err(invalid(format!("rules.{i}.{foreign}"), format!("A rule on {event} takes no {foreign}.")).into());
        }
        let mut rest: Map<String, Value> = rule.as_object().map(|m| m.iter().filter(|(k, _)| *k != "id" && *k != "cap").map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
        rest.insert("cap".into(), rule.get("cap").cloned().unwrap_or(Value::Null));
        given.push((id, rest));
    }
    let mut free: Vec<Value> = before.rules.iter().filter(|r| !r.get("id").and_then(Value::as_str).is_some_and(|id| seen.iter().any(|s| s == id))).cloned().collect();
    let mut next: Vec<Value> = Vec::new();
    for (id, mut rule) in given {
        let id = match id {
            Some(id) => id,
            None => {
                let same = free.iter().position(|kept| same_value(&without_id(kept), &Value::Object(rule.clone())));
                let matched = same.map(|at| free.remove(at));
                matched.and_then(|m| m.get("id").and_then(Value::as_str).map(str::to_owned)).unwrap_or_else(uuidv7)
            }
        };
        rule.insert("id".into(), Value::String(id));
        next.push(Value::Object(rule));
    }
    if same_value(&Value::Array(next.clone()), &Value::Array(before.rules.clone())) {
        return Ok(kept(&ctx, score_rules_out(&before)));
    }
    let version = write_score_rules(db, &place, &next).await?;
    log_score_rules(&ctx, &before, &ScoreRules { id: before.id.clone(), rules: next.clone(), version });
    Ok(json!({ "rules": next }))
}

async fn modify(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let action = input["action"].as_str().unwrap_or("");
    let points = input["points"].as_i64().unwrap_or(0);
    if action != "set" && points < 0 {
        return Err(invalid("points", format!("Give the points to {action} as 0 or more.")).into());
    }
    refuse_hidden_score(&ctx, db, &place, "change it").await?;
    let id = input["id"].as_str().unwrap_or("").to_owned();
    hold_records(db, &place, std::slice::from_ref(&id)).await?;
    let record = visible_contact(&ctx, &place, &id, false, false).await?.record;
    let before = lock_score(db, &place, &record.id).await?;
    let target = if action == "set" { points } else { before.score + if action == "add" { points } else { -points } };
    let score = bounded_score(target as f64);
    let out = json!({ "id": record.id, "engagementScore": score, "previousScore": before.score });
    if score == before.score {
        return Ok(kept(&ctx, out));
    }
    let version = write_score(db, &place, &record.id, score).await?;
    log_score(&ctx, &record.id, before, Score { score, version });
    Ok(out)
}

fn none_out(contact_id: Option<&str>) -> Value {
    json!({ "contactId": contact_id, "counted": false, "points": 0, "engagementScore": null })
}

async fn apply(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = if input.get("recordKind").and_then(Value::as_str) == Some(KIND) { input.get("recordId").and_then(Value::as_str).map(str::to_owned) } else { None };
    if let Some(id) = &contact_id {
        hold_records(db, &place, std::slice::from_ref(id)).await?;
    }
    let record = match &contact_id {
        None => None,
        Some(id) => find_records(db, &place, std::slice::from_ref(id), false).await?.get(id).cloned(),
    };
    let row = match (&contact_id, &record) {
        (Some(id), Some(r)) if r.kind == KIND => load_rows(db, &place, std::slice::from_ref(id), false).await?.remove(id),
        _ => None,
    };
    if !take_due(db, input["eventId"].as_str().unwrap_or("")).await? || input.get("type").and_then(Value::as_str) != Some(LISTENER_EVENT) {
        return Ok(kept(&ctx, none_out(contact_id.as_deref())));
    }
    let (Some(contact_id), Some(record), Some(row)) = (contact_id.clone(), record, row) else { return Ok(kept(&ctx, none_out(contact_id.as_deref()))) };
    if record.deleted_at.is_some() || row.erased_at.is_some() {
        return Ok(kept(&ctx, none_out(Some(&contact_id))));
    }
    let data = &input["data"];
    let rule_id = data.get("ruleId").and_then(Value::as_str);
    let source = data.get("facts").filter(|f| f.is_object() || f.is_array()).and_then(|f| f.get("eventId")).cloned();
    let event_id = source.filter(|s| z::uuid().parse(s).is_ok()).and_then(|s| s.as_str().map(str::to_owned));
    let rules = load_score_rules(db, &place, false).await?.rules;
    let rule = rules.iter().find(|r| rule_id.is_some() && r.get("id").and_then(Value::as_str) == rule_id);
    let options = data.get("options").filter(|o| o.is_object() || o.is_array()).cloned().unwrap_or_else(|| json!({}));
    let same = rule.is_some_and(|rule| {
        data.get("trigger").and_then(Value::as_str) == Some(score_trigger(rule.get("event").and_then(Value::as_str).unwrap_or("")).trigger) && same_value(&options, &Value::Object(rule_options(rule)))
    });
    let (Some(rule), true, Some(event_id)) = (rule, same, event_id) else { return Ok(kept(&ctx, none_out(Some(&contact_id)))) };
    let before = lock_score(db, &place, &contact_id).await?;
    let points = count_event(db, &place, rule, &event_id, &contact_id, ctx.now()).await?;
    let Some(points) = points.filter(|p| *p != 0) else {
        return Ok(kept(&ctx, json!({ "contactId": contact_id, "counted": points == Some(0), "points": 0, "engagementScore": before.score })));
    };
    let score = bounded_score((before.score + points) as f64);
    if score == before.score {
        return Ok(kept(&ctx, json!({ "contactId": contact_id, "counted": true, "points": 0, "engagementScore": before.score })));
    }
    let version = write_score(db, &place, &contact_id, score).await?;
    log_score(&ctx, &contact_id, before, Score { score, version });
    Ok(json!({ "contactId": contact_id, "counted": true, "points": score - before.score, "engagementScore": score }))
}

pub fn score_tools() -> Vec<Tool> {
    let rules_get = record_tool(Tool {
        name: "contacts.engagement-score.rules.get",
        title: "Read the engagement score rules",
        description: "The Sub-account's engagement score rules, in order: what a Contact does (opens or clicks an email, sends a form, books an appointment, views a page, pays, sends a message), the points each time, any narrower choice (a form, a Calendar, an email template, a page's path, a Channel) and any cap per Contact.",
        input: z::object([]),
        output: rules_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(rules_get),
        ..Tool::default()
    });

    let example_rules = json!([
        { "event": "email-opened", "points": 1, "cap": { "points": 10, "days": 30 } },
        { "event": "form-submitted", "points": 10 },
        { "event": "appointment-booked", "points": 20 },
        { "event": "page-visited", "points": 2, "path": "/pricing", "cap": { "points": 20, "days": 7 } },
    ]);
    let rules_set = record_tool(Tool {
        name: RULES_SET_TOOL,
        title: "Set the engagement score rules",
        description: "Replaces the Sub-account's engagement score rules with these, in order. Each rule gives (or, with negative points, takes away) points every time a Contact does its event, narrowed by formId, calendarId, templateId, path or channel where its event takes one, and capped per Contact when it has a cap. Keep a rule's id to keep what it counted (its cap goes on); a rule given without an id that is the same as a kept one is that rule, so the same rules sent again change nothing; a rule left out stops counting. Rules count events from now on; scores already given stay. Each event counts once per rule, however often it is handed on.",
        input: z::object([("rules", z::array(score_rule_input()).max(MAX_RULES))]),
        output: rules_schema(),
        tables: vec!["contact_score_rules"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::ManageSettings },
        copy: configuration(),
        examples: vec![json!({ "rules": example_rules }), json!({ "rules": [] })],
        handler: handler(rules_set),
        ..Tool::default()
    });

    let modify = record_tool(Tool {
        name: "contacts.engagement-score.modify",
        title: "Change a Contact's engagement score",
        description: "Adds points to a Contact's engagement score, subtracts them, or sets it to a number (from -1000000 to 1000000). A change shows in the Activity log and can be undone; workflows triggered by a change of the score start on it.",
        input: z::object([
            ("id", RECORD_ID.clone()),
            ("action", z::enumeration(&["add", "subtract", "set"])),
            ("points", z::number().int().min(-SCORE_LIMIT).max(SCORE_LIMIT).describe("The points to add or subtract (0 or more), or the score to set.")),
        ]),
        output: z::object([("id", RECORD_ID.clone()), ("engagementScore", z::number().int()), ("previousScore", z::number().int())]),
        tables: vec!["contact_scores"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        examples: vec![
            json!({ "id": EXAMPLE_ID, "action": "add", "points": 10 }),
            json!({ "id": EXAMPLE_ID, "action": "subtract", "points": 5 }),
            json!({ "id": EXAMPLE_ID, "action": "set", "points": 0 }),
        ],
        handler: handler(modify),
        ..Tool::default()
    });

    let apply = record_tool(Tool {
        name: APPLY_TOOL,
        title: "Count an event toward an engagement score",
        description: "For the platform's trigger path only: a scoring rule took an event of a Contact's (handed on by Workflows' trigger tool, which reads the event once for workflows and rules alike), so its points go to the Contact's score within the rule's cap, once per event and rule however often the event is handed on. A rule removed since, or a Contact gone, in the trash or erased, counts nothing.",
        input: due_event(),
        output: z::object([("contactId", RECORD_ID.clone().nullable()), ("counted", z::boolean()), ("points", z::number().int()), ("engagementScore", z::number().int().nullable())]),
        tables: vec!["contact_scores", "contact_score_events"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::System],
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": LISTENER_EVENT,
            "recordKind": KIND,
            "recordId": EXAMPLE_ID,
            "data": { "ruleId": EXAMPLE_ID, "trigger": "email.opened", "options": {}, "facts": { "eventId": EXAMPLE_ID } },
            "activityId": null,
            "occurredAt": "2026-11-23T10:00:00.000Z",
        })],
        handler: handler(apply),
        ..Tool::default()
    });

    vec![rules_get, rules_set, modify, apply]
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::front::start::url_pathname;
use madops_base::json::{js_number, same_value};
use madops_base::kit::WORK_REFERENCE;
use madops_base::params;
use madops_base::record::fields::{LoadFields, load_fields};
use madops_base::record::kinds::{record_names, resolve_kind, standard_values};
use madops_base::record::search::says;
use madops_base::record::{Place, find_records};
use madops_base::seams::engine::RECORDS_CHANGED;
use madops_base::tenant::{CHAT_WORK, is_the_team};
use serde_json::{Map, Value, json};

use crate::catalogue::{CAMPAIGN_APPROVED, CAMPAIGN_REJECTED, EventRef, Fact, Fires, Read, Source, TRIGGER_CATALOGUE, trigger_spec};
use crate::definition::{steps_of, triggers_of};
use crate::js::{Obj, is_object};
use crate::sight::{Need, is_withheld};

#[derive(Clone, Debug, PartialEq)]
pub struct ListenedEvent {
    pub event_id: String,
    pub type_: String,
    pub record_kind: Option<String>,
    pub record_id: Option<String>,
    pub data: Obj,
    pub activity_id: Option<String>,
    pub occurred_at: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Firing {
    pub kind: String,
    pub record_kind: Option<String>,
    pub record_id: Option<String>,
    pub facts: Obj,
    pub values: Option<BTreeMap<String, Vec<String>>>,
    pub withheld: Option<Vec<String>>,
    pub needs: Option<Vec<(String, Need)>>,
}

pub static LISTENS: LazyLock<BTreeMap<&'static str, Vec<&'static str>>> =
    LazyLock::new(|| TRIGGER_CATALOGUE.iter().filter(|spec| !spec.from.is_empty()).map(|spec| (spec.kind, spec.from.iter().map(Source::event).collect())).collect());

pub static FIRES: LazyLock<HashMap<&'static str, Vec<(&'static str, Fires)>>> = LazyLock::new(|| {
    let mut out: HashMap<&'static str, Vec<(&'static str, Fires)>> = HashMap::new();
    for spec in TRIGGER_CATALOGUE.iter() {
        for source in &spec.from {
            if let Source::Fires(fires) = source {
                out.entry(fires.event).or_default().push((spec.kind, fires.clone()));
            }
        }
    }
    out
});

pub const GOAL_EVENTS: [(&str, &str); 6] = [
    ("booking", "appointment.booked"),
    ("click", "email.clicked"),
    ("reply", "message.received"),
    ("purchase", "order.placed"),
    ("purchase", "invoice.paid"),
    ("purchase", "offer.granted"),
];
pub const PAID_WAITS: [&str; 2] = ["deposit-paid", "invoice-paid"];
pub const WAIT_EVENTS: [(&str, &str); 9] = [
    ("reply", "message.received"),
    ("email-open", "email.opened"),
    ("task-completed", "task.completed"),
    ("appointment-booked", "appointment.booked"),
    ("user-reply", "message.user-replied"),
    ("link-click", "trigger-link.clicked"),
    ("visits-ended", "visits.ended"),
    (PAID_WAITS[0], "payment.received"),
    (PAID_WAITS[1], "invoice.paid"),
];

const STOPS: [(&str, &[&str], &str); 4] = [
    ("endOnReply", &["message.received"], "replied"),
    ("endOnBooking", &["appointment.booked"], "booked an appointment"),
    ("endOnPayment", &["payment.received"], "paid"),
    ("endOnTeam", &["message.user-replied", "call.ended"], "heard from your team"),
];

fn stops_asked(definition: &Value) -> impl Iterator<Item = &'static (&'static str, &'static [&'static str], &'static str)> {
    STOPS.iter().filter(move |(tick, _, _)| definition.get("settings").and_then(|s| s.get(tick)).is_some_and(madops_base::js::truthy))
}

pub fn stop_reason(definition: &Value, firing: &Firing) -> Option<&'static str> {
    let fact = |name: &str| firing.facts.get(name).and_then(Value::as_str);
    let by_person = firing.kind != "call.ended" || (fact("callType") == Some("human") && (fact("direction") == Some("outbound") || fact("outcome") == Some("answered")));
    stops_asked(definition).find(|(_, kinds, _)| by_person && kinds.contains(&firing.kind.as_str())).map(|(_, _, reason)| *reason)
}

pub fn is_stop(kind: &str) -> bool {
    STOPS.iter().any(|(_, kinds, _)| kinds.contains(&kind))
}

pub fn heard_types(definition: &Value) -> Vec<String> {
    let mut out = listened_types(&triggers_of(definition));
    for type_ in waited_types(&steps_of(definition)) {
        add(&mut out, &type_);
    }
    for kind in stops_asked(definition).flat_map(|(_, kinds, _)| kinds.iter()) {
        for type_ in LISTENS.get(kind).into_iter().flatten() {
            add(&mut out, type_);
        }
    }
    out.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    out
}

pub fn goal_events(name: &str) -> impl Iterator<Item = &'static str> {
    GOAL_EVENTS.iter().filter(move |(k, _)| *k == name).map(|(_, v)| *v)
}

pub fn wait_event(name: &str) -> Option<&'static str> {
    WAIT_EVENTS.iter().find(|(k, _)| *k == name).map(|(_, v)| *v)
}

pub const PRIVATE_REPLY: &str = "conversations.message.received-privately";

pub const PAYMENT_SETTLED: &str = "payments.payment.settled";

pub const CALL_OUTCOMES: [&str; 2] = ["phone.call.answered", "calls.ended"];

pub const APPOINTMENT_CHANGES: [&str; 3] = ["calendars.booking.rescheduled", "calendars.booking.cancelled", "calendars.booking.status-changed"];

fn own_type(kind: &str) -> Option<&'static str> {
    match kind {
        "appointment.booked" => Some("calendars.booking.created"),
        "email.clicked" => Some("email.clicked"),
        "email.opened" => Some("email.opened"),
        "message.received" => Some("conversations.message.received"),
        "task.completed" => Some("tasks.completed"),
        _ => None,
    }
}

fn add(out: &mut Vec<String>, type_: &str) {
    if !out.iter().any(|t| t == type_) {
        out.push(type_.to_owned());
    }
}

fn add_event(out: &mut Vec<String>, event: &str) {
    match own_type(event) {
        Some(own) => add(out, own),
        None => {
            for type_ in LISTENS.get(event).cloned().unwrap_or_default() {
                add(out, type_);
            }
        }
    }
}

fn waited_types(steps: &[Value]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    add(&mut out, "contacts.erased");
    for step in steps {
        if madops_base::js::truthy(step.get("disabled").unwrap_or(&Value::Null)) {
            continue;
        }
        let kind = step.get("kind").and_then(Value::as_str).unwrap_or("");
        match kind {
            "goal" => {
                let condition = step.get("condition");
                if condition.and_then(|c| c.get("tag")).is_some() {
                    add(&mut out, RECORDS_CHANGED);
                }
                for event in condition.and_then(|c| c.get("event")).and_then(Value::as_str).into_iter().flat_map(goal_events) {
                    add_event(&mut out, event);
                }
            }
            "ab-test" => {
                for event in step.get("goal").and_then(|g| g.get("event")).and_then(Value::as_str).into_iter().flat_map(goal_events) {
                    add_event(&mut out, event);
                }
            }
            "approval" if step.get("about").and_then(Value::as_str) == Some("post") => {
                add(&mut out, CAMPAIGN_APPROVED);
                add(&mut out, CAMPAIGN_REJECTED);
            }
            "charge" => add(&mut out, PAYMENT_SETTLED),
            "call" => {
                for type_ in CALL_OUTCOMES {
                    add(&mut out, type_);
                }
            }
            "ai-call" => add(&mut out, "calls.ended"),
            "interactive" => add(&mut out, own_type("message.received").unwrap_or("conversations.message.received")),
            "wait" => {
                let until = step.get("until").filter(|u| !u.is_null());
                if until.and_then(|u| u.get("field")).is_some() {
                    add(&mut out, RECORDS_CHANGED);
                }
                if until.and_then(|u| u.get("appointment")).is_some() {
                    for type_ in APPOINTMENT_CHANGES {
                        add(&mut out, type_);
                    }
                }
                let event = step.get("event").and_then(|e| e.get("kind")).and_then(Value::as_str).and_then(wait_event);
                if let Some(event) = event {
                    add_event(&mut out, event);
                }
                if step.get("conditions").is_some() {
                    add(&mut out, RECORDS_CHANGED);
                }
            }
            _ => {}
        }
    }
    out
}

fn listened_types(triggers: &[Value]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for trigger in triggers {
        let kind = trigger.get("kind").and_then(Value::as_str).unwrap_or("");
        for type_ in LISTENS.get(kind).cloned().unwrap_or_default() {
            add(&mut out, type_);
        }
    }
    out
}

pub fn about_of(kind: &str, facts: &Obj) -> Option<(String, Value)> {
    if kind == "sentry.issue" {
        let (id, change) = (str_of(facts.get("issueId"))?, str_of(facts.get("change"))?);
        return Some((format!("{id}:{change}"), json!({ "issueId": id, "change": change })));
    }
    let fact = match kind.split('.').next()? {
        "appointment" => "bookingId",
        "invoice" => "invoiceId",
        "estimate" => "estimateId",
        "payment" => "paymentId",
        "order" => "orderId",
        "subscription" => "subscriptionId",
        "document" => "documentId",
        "affiliate" if facts.contains_key("commissionId") => "commissionId",
        "affiliate" => "affiliateId",
        _ => return None,
    };
    let id = str_of(facts.get(fact))?;
    Some(match str_of(facts.get("occurrenceDate")) {
        Some(day) => (format!("{id}:{day}"), json!({ fact: id, "occurrenceDate": day })),
        None => (id.clone(), json!({ fact: id })),
    })
}

fn str_of(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn or_null(value: Option<&Value>) -> Value {
    value.cloned().unwrap_or(Value::Null)
}

fn nullish_or(value: Option<&Value>, other: Value) -> Value {
    match value {
        Some(v) if !v.is_null() => v.clone(),
        _ => other,
    }
}

fn opt_value(value: Option<&String>) -> Value {
    value.map_or(Value::Null, |v| Value::String(v.clone()))
}

fn terms_of(data: &Obj) -> Value {
    if let Some(Value::Bool(accepted)) = data.get("termsAccepted") {
        return Value::Bool(*accepted);
    }
    let Some(Value::Object(answers)) = data.get("answers") else { return Value::Null };
    let Some(ticked) = answers.get("terms") else { return Value::Null };
    match ticked {
        Value::Array(list) => Value::Bool(!list.is_empty()),
        Value::Bool(true) => Value::Bool(true),
        Value::String(text) => Value::Bool(["true", "yes", "on", "1", "accepted"].contains(&madops_base::z::js_trim(text).to_lowercase().as_str())),
        _ => Value::Bool(false),
    }
}

fn path_of(data: &Obj) -> Value {
    let path = match str_of(data.get("path")) {
        Some(path) => path,
        None => {
            let Some(path) = data.get("url").and_then(Value::as_str).and_then(url_pathname) else { return Value::Null };
            path
        }
    };
    if path.chars().count() > 1 {
        let trimmed = path.trim_end_matches('/');
        Value::String(if trimmed.is_empty() { "/".to_owned() } else { trimmed.to_owned() })
    } else {
        Value::String(path)
    }
}

async fn actor_of(db: &Db, event: &ListenedEvent) -> Result<Option<Obj>, Error> {
    let Some(activity_id) = &event.activity_id else { return Ok(None) };
    let rows = db.query("SELECT principal_kind, principal_id, on_behalf_of FROM activity_log WHERE account_id = tenancy.account_id() AND id = $1", params![activity_id]).await?;
    let Some(row) = rows.first() else { return Ok(None) };
    let mut out = Map::new();
    out.insert("kind".into(), row.value("principal_kind"));
    out.insert("id".into(), row.value("principal_id"));
    if let Some(on) = row.str("on_behalf_of").filter(|s| !s.is_empty()) {
        out.insert("onBehalfOf".into(), Value::String(on.to_owned()));
    }
    Ok(Some(out))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cause {
    pub kind: String,
    pub id: String,
}

impl Cause {
    pub fn workflow_id(&self) -> &str {
        self.id.split('/').next().unwrap_or("")
    }

    fn of(kind: Option<&str>, id: Option<&str>) -> Option<Cause> {
        let kind = kind.filter(|k| ["workflow", "workflow-ai-step"].contains(k))?;
        Some(Cause { kind: kind.to_owned(), id: id?.to_owned() })
    }
}

pub async fn cause_of(db: &Db, activity_id: Option<&str>, by: Option<&Value>) -> Result<Option<Cause>, Error> {
    let reported = || Cause::of(by.and_then(|b| b.get("kind")).and_then(Value::as_str), by.and_then(|b| b.get("id")).and_then(Value::as_str));
    let Some(activity_id) = activity_id else { return Ok(reported()) };
    let row = db
        .query_opt(
            "SELECT e.principal_kind, e.principal_id,
                    (SELECT l.record_id::text FROM activity_log_lines l WHERE l.account_id = e.account_id AND l.entry_id = e.id AND l.record_kind = $2 AND l.after ->> 'kind' = 'workflow' LIMIT 1) AS work
               FROM activity_log e WHERE e.account_id = tenancy.account_id() AND e.id = $1",
            params![activity_id, WORK_REFERENCE],
        )
        .await?;
    let Some(row) = row else { return Ok(reported()) };
    Ok(Cause::of(row.str("principal_kind").as_deref(), row.str("principal_id").as_deref()).or_else(|| Cause::of(Some("workflow"), row.str("work").as_deref())).or_else(reported))
}

pub async fn chat_behind(db: &Db, activity_id: Option<&str>) -> Result<Option<String>, Error> {
    let Some(activity_id) = activity_id else { return Ok(None) };
    let sql = "SELECT record_id::text AS id FROM activity_log_lines WHERE account_id = tenancy.account_id() AND entry_id = $1 AND record_kind = $2 AND after ->> 'kind' = $3 LIMIT 1";
    Ok(db.query_opt(sql, params![activity_id, WORK_REFERENCE, CHAT_WORK]).await?.and_then(|row| row.str("id")))
}

struct Change {
    before: Option<Obj>,
    after: Option<Obj>,
    lines: usize,
}

async fn change_of(db: &Db, event: &ListenedEvent) -> Result<Change, Error> {
    let (Some(activity_id), Some(record_id)) = (&event.activity_id, &event.record_id) else { return Ok(Change { before: None, after: None, lines: 0 }) };
    let version = match event.data.get("version") {
        Some(Value::Number(n)) => Param::from(js_number(n.as_f64().unwrap_or(0.0))),
        _ => Param::from(None::<String>),
    };
    let rows = db
        .query(
            "SELECT before, after FROM activity_log_lines
      WHERE account_id = tenancy.account_id() AND entry_id = $1 AND record_id = $2 AND record_kind = $3
        AND ($4::bigint IS NULL OR version_after = $4) ORDER BY line",
            &[Param::from(activity_id), Param::from(record_id), Param::from(event.record_kind.clone()), version],
        )
        .await?;
    let mut before: Option<Obj> = None;
    let mut after: Option<Obj> = None;
    for row in &rows {
        if let Value::Object(b) = row.value("before") {
            let mut merged = before.unwrap_or_default();
            merged.extend(b);
            before = Some(merged);
        }
        if let Value::Object(a) = row.value("after") {
            let mut merged = after.unwrap_or_default();
            merged.extend(a);
            after = Some(merged);
        }
    }
    Ok(Change { before, after, lines: rows.len() })
}

fn flat(state: Option<&Obj>, keys: &HashMap<String, String>, within: &mut HashMap<String, String>, track: bool) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = Vec::new();
    let Some(state) = state else { return out };
    let set = |out: &mut Vec<(String, Value)>, name: String, value: Value| {
        if let Some(slot) = out.iter_mut().find(|(k, _)| *k == name) {
            slot.1 = value;
        } else {
            out.push((name, value));
        }
    };
    for (key, value) in state {
        if ["sharedState", "tagIds", "followerIds", "version", "updatedAt"].contains(&key.as_str()) {
            continue;
        }
        match value {
            Value::Object(inner) if !inner.contains_key("$secret") => {
                for (name, v) in inner {
                    let name = if key == "fields" { keys.get(name).cloned().unwrap_or_else(|| name.clone()) } else { name.clone() };
                    set(&mut out, name.clone(), v.clone());
                    if key != "fields" && track {
                        within.insert(name, key.clone());
                    }
                }
            }
            _ => set(&mut out, key.clone(), value.clone()),
        }
    }
    out
}

async fn place_here(db: &Db) -> Result<Option<Place>, Error> {
    let rows = db.query("SELECT tenancy.sub_account_id()::text AS sub, tenancy.account_id()::text AS account", &[]).await?;
    let Some(row) = rows.first() else { return Ok(None) };
    match (row.str("sub").filter(|s| !s.is_empty()), row.str("account").filter(|s| !s.is_empty())) {
        (Some(sub), Some(account)) => Ok(Some(Place::new(sub, account))),
        _ => Ok(None),
    }
}

#[derive(Default)]
struct Shape {
    kind: String,
    keys: HashMap<String, String>,
    former: HashMap<String, Obj>,
}

async fn record_shape(db: &Db, line_kind: &str, record_id: &str, with_fields: bool) -> Result<Shape, Error> {
    let Some(place) = place_here(db).await? else { return Ok(Shape { kind: line_kind.to_owned(), ..Shape::default() }) };
    let found = find_records(db, &place, &[record_id.to_owned()], false).await?;
    let kind = found.get(record_id).map(|r| r.kind.clone()).unwrap_or_else(|| line_kind.to_owned());
    if !with_fields {
        return Ok(Shape { kind, ..Shape::default() });
    }
    let defs = load_fields(db, &place, Some(&kind), LoadFields { deleted: true, ..LoadFields::default() }).await?;
    let former = defs.iter().filter(|d| !d.former_options.is_empty()).map(|d| (d.key.clone(), d.former_options.clone())).collect();
    Ok(Shape { kind, keys: defs.into_iter().map(|d| (d.id, d.key)).collect(), former })
}

async fn contacts_among(db: &Db, ids: &[String]) -> Result<Vec<String>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let Some(place) = place_here(db).await? else { return Ok(Vec::new()) };
    let found = find_records(db, &place, ids, false).await?;
    Ok(ids.iter().enumerate().filter(|(i, id)| ids.iter().position(|x| x == *id) == Some(*i) && found.get(id.as_str()).is_some_and(|r| r.kind == "contact")).map(|(_, id)| id.clone()).collect())
}

async fn on_each(db: &Db, kind: &str, ids: &[String], facts: &Obj) -> Result<Vec<Firing>, Error> {
    let Some(place) = place_here(db).await? else { return Ok(Vec::new()) };
    let found = find_records(db, &place, ids, false).await?;
    Ok(ids.iter().filter_map(|id| Some(firing(kind, Some(found.get(id.as_str())?.kind.clone()), Some(id.clone()), facts.clone()))).collect())
}

async fn tag_facts(db: &Db, ids: &[String], kind: &str) -> Result<Vec<Obj>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = db
        .query(
            "SELECT t.name, ARRAY(SELECT n FROM unnest(t.former_names) n WHERE public.tag_called(t.sub_account_id, t.account_id, n) = t.id) AS former
               FROM tags t WHERE t.account_id = tenancy.account_id() AND t.sub_account_id = tenancy.sub_account_id() AND t.id = ANY ($1::uuid[])",
            &[Param::array(ids)],
        )
        .await?;
    Ok(rows.iter().map(|r| with_former(obj(json!({ "tag": r.string("name"), "kind": kind })), "tag", r.value("former"))).collect())
}

fn merged(parts: &[&Obj]) -> Obj {
    let mut out = Map::new();
    for part in parts {
        for (k, v) in part.iter() {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

fn obj(value: Value) -> Obj {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn firing(kind: &str, record_kind: Option<String>, record_id: Option<String>, facts: Obj) -> Firing {
    Firing { kind: kind.to_owned(), record_kind, record_id, facts, ..Firing::default() }
}

fn strings_in(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

fn js_strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(list)) => list.iter().map(|v| madops_base::z::value_string(v)).collect(),
        _ => Vec::new(),
    }
}

pub async fn firings_of(db: &Db, event: &ListenedEvent) -> Result<Vec<Firing>, Error> {
    let data = &event.data;
    let actor = actor_of(db, event).await?;
    if actor.as_ref().and_then(|a| a.get("kind")).and_then(Value::as_str) == Some("import") {
        return Ok(Vec::new());
    }
    if data.get("history") == Some(&Value::Bool(true)) {
        return Ok(Vec::new());
    }
    let told: Obj = data.iter().filter(|(k, _)| *k != "notify" && *k != "attention").map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut base = told.clone();
    if let Some(actor) = &actor {
        base.insert("actor".into(), Value::Object(actor.clone()));
    }
    base.insert("eventId".into(), Value::String(event.event_id.clone()));
    base.insert("at".into(), Value::String(event.occurred_at.clone()));
    let contact_id = str_of(data.get("contactId")).or_else(|| if event.record_kind.as_deref() == Some("contact") { event.record_id.clone() } else { None });
    let on_record = |kind: &str, extra: Obj| -> Vec<Firing> {
        match (&event.record_id, &event.record_kind) {
            (Some(id), Some(record_kind)) if !id.is_empty() && !record_kind.is_empty() => vec![firing(kind, Some(record_kind.clone()), Some(id.clone()), merged(&[&base, &extra]))],
            _ => Vec::new(),
        }
    };
    let on_contact = |kind: &str, extra: Obj| -> Vec<Firing> {
        match &contact_id {
            Some(id) => vec![firing(kind, Some("contact".into()), Some(id.clone()), merged(&[&base, &extra]))],
            None => Vec::new(),
        }
    };
    let mut own = Map::new();
    if let Some(actor) = &actor {
        own.insert("actor".into(), Value::Object(actor.clone()));
    }
    own.insert("eventId".into(), Value::String(event.event_id.clone()));
    own.insert("at".into(), Value::String(event.occurred_at.clone()));
    let on_contact_with = |kind: &str, facts: Obj| -> Vec<Firing> {
        match &contact_id {
            Some(id) => {
                let mut all = own.clone();
                all.insert("contactId".into(), Value::String(id.clone()));
                for (k, v) in facts {
                    all.insert(k, v);
                }
                vec![firing(kind, Some("contact".into()), Some(id.clone()), all)]
            }
            None => Vec::new(),
        }
    };
    let catalogued = || -> Vec<Firing> {
        let mut out = Vec::new();
        for (kind, fires) in FIRES.get(event.type_.as_str()).cloned().unwrap_or_default() {
            if let Some(when) = &fires.when {
                if !when(data) {
                    continue;
                }
            }
            if let Some(only) = &fires.only {
                out.extend(on_contact_with(kind, facts_of(only, event)));
                continue;
            }
            let extra = facts_of(fires.plus.as_deref().unwrap_or(&[]), event);
            if fires.on == "record" {
                out.extend(on_record(kind, extra));
            } else if fires.on == "contact" || (fires.on == "contact-or-none" && contact_id.is_some()) {
                out.extend(on_contact(kind, extra));
            } else {
                out.push(firing(kind, None, None, merged(&[&base, &extra])));
            }
        }
        out
    };

    let type_ = event.type_.as_str();
    let record_id_value = opt_value(event.record_id.as_ref());
    match type_ {
        t if t == RECORDS_CHANGED => change_firings(db, event, actor.as_ref()).await,
        "contacts.created" if data.get("notice") == Some(&Value::Bool(true)) => Ok(Vec::new()),
        "contacts.created" => {
            let who = match &event.record_id {
                None => Map::new(),
                Some(id) => contact_facts(db, id).await?,
            };
            let mut out = on_record("contact.created", who.clone());
            let mut extra = Map::new();
            extra.insert("kind".into(), Value::String("contact".into()));
            extra.extend(who);
            out.extend(on_record("record.created", extra));
            Ok(out)
        }
        "tasks.created" => {
            let ids = strings_in(data.get("recordIds"));
            let contacts = contacts_among(db, &ids).await?;
            let mut facts = own.clone();
            facts.insert("taskId".into(), nullish_or(data.get("taskId"), record_id_value.clone()));
            facts.insert("projectId".into(), nullish_or(data.get("projectId"), Value::Null));
            facts.insert("parentId".into(), nullish_or(data.get("parentId"), Value::Null));
            let mut out = on_record("record.created", obj(json!({ "kind": opt_value(event.record_kind.as_ref()) })));
            for id in contacts {
                let mut f = facts.clone();
                f.insert("contactId".into(), Value::String(id.clone()));
                out.push(firing("task.added", Some("contact".into()), Some(id), f));
            }
            Ok(out)
        }
        "contacts.dnd.changed" => {
            let channels = js_strings(data.get("channels"));
            let on = data.get("on") == Some(&Value::Bool(true));
            Ok(channels.into_iter().flat_map(|channel| on_record("dnd.changed", obj(json!({ "channel": channel, "on": on })))).collect())
        }
        "tasks.completed" => {
            let ids = js_strings(data.get("recordIds"));
            let task_id = str_of(data.get("taskId")).or_else(|| event.record_id.clone());
            let place = if task_id.is_none() || ids.is_empty() { None } else { place_here(db).await? };
            let title = match (&place, &task_id) {
                (Some(place), Some(task_id)) => standard_values(db, place, "task", std::slice::from_ref(task_id), &["title".to_owned()], false).await?.get(task_id.as_str()).and_then(|v| v.get("title").cloned()),
                _ => None,
            };
            let mut told = Map::new();
            if let Some(Value::String(title)) = &title {
                if !title.is_empty() {
                    told.insert("title".into(), Value::String(title.clone()));
                }
            }
            told.insert("taskId".into(), opt_value(task_id.as_ref()));
            on_each(db, "task.completed", &ids, &merged(&[&base, &told])).await
        }
        "conversations.message.sent" | "conversations.call.replied" => {
            let by = match data.get("by") {
                Some(Value::Object(by)) => Some(by.clone()),
                _ => actor.clone(),
            };
            let Some(by) = by else { return Ok(Vec::new()) };
            if !by.get("kind").and_then(Value::as_str).is_some_and(is_the_team) || matches!(data.get("status").and_then(Value::as_str), Some("scheduled" | "blocked")) {
                return Ok(Vec::new());
            }
            Ok(on_contact("message.user-replied", obj(json!({ "actor": by }))))
        }
        PRIVATE_REPLY => Ok(on_contact("message.received", Map::new())),
        "payments.payment.settled" => Ok(on_contact("payment.settled", Map::new())),
        "phone.call.answered" => Ok(on_contact("call.answered", Map::new())),
        "email.clicked" | "email.opened" => {
            let mut facts = obj(json!({
                "emailId": nullish_or(data.get("emailId"), Value::Null),
                "messageId": nullish_or(data.get("messageId"), Value::Null),
                "templateId": nullish_or(data.get("templateId"), Value::Null),
            }));
            facts.extend(picked(data, &["human", "url", "link"]));
            Ok(on_contact_with(type_, facts))
        }
        "email-events.recorded" => {
            let kind = data.get("type").and_then(Value::as_str);
            if data.get("test") == Some(&Value::Bool(true)) || (kind != Some("bounced") && kind != Some("complained")) {
                return Ok(Vec::new());
            }
            let bounced = kind == Some("bounced");
            let bounce = data.get("bounce");
            Ok(on_contact_with(
                "email.event",
                obj(json!({
                    "event": or_null(data.get("type")),
                    "emailId": nullish_or(data.get("emailId"), Value::Null),
                    "messageId": nullish_or(data.get("messageId"), Value::Null),
                    "bounce": if bounced { nullish_or(bounce, Value::Null) } else { Value::Null },
                    "permanent": if bounced { Value::Bool(bounce.and_then(Value::as_str) != Some("temporary")) } else { Value::Null },
                })),
            ))
        }
        "payments.invoice.sent" | "payments.invoice.partly-paid" | "payments.invoice.overdue" | "payments.invoice.voided" | "payments.invoice.closed" | "payments.invoice.viewed" => {
            let product_ids = strings_in(data.get("productIds"));
            let mut facts = obj(json!({
                "invoiceId": nullish_or(data.get("invoiceId"), record_id_value.clone()),
                "opportunityId": nullish_or(data.get("opportunityId"), Value::Null),
                "change": &type_["payments.invoice.".len()..],
                "number": nullish_or(data.get("number"), Value::Null),
                "amount": nullish_or(data.get("amount"), Value::Null),
                "amountDue": nullish_or(data.get("amountDue"), Value::Null),
                "currency": nullish_or(data.get("currency"), Value::Null),
                "productIds": product_ids,
                "productId": product_ids,
            }));
            if type_ == "payments.invoice.partly-paid" {
                facts.insert("amountPaid".into(), nullish_or(data.get("amountPaid"), Value::Null));
            }
            if type_ == "payments.invoice.overdue" {
                facts.insert("amountOverdue".into(), nullish_or(data.get("amountOverdue"), Value::Null));
                facts.insert("partId".into(), nullish_or(data.get("partId"), Value::Null));
                facts.insert("partOverdue".into(), nullish_or(data.get("partOverdue"), Value::Null));
                facts.insert("dueOn".into(), nullish_or(data.get("dueOn"), Value::Null));
            }
            Ok(on_contact_with("invoice.changed", facts))
        }
        "payments.estimate.sent" | "payments.estimate.viewed" | "payments.estimate.accepted" | "payments.estimate.declined" | "payments.estimate.withdrawn" => {
            let product_ids = strings_in(data.get("productIds"));
            let facts = obj(json!({
                "estimateId": nullish_or(data.get("estimateId"), record_id_value.clone()),
                "opportunityId": nullish_or(data.get("opportunityId"), Value::Null),
                "change": &type_["payments.estimate.".len()..],
                "amount": nullish_or(data.get("amount"), Value::Null),
                "currency": nullish_or(data.get("currency"), Value::Null),
                "productIds": product_ids,
                "productId": product_ids,
            }));
            Ok(on_contact_with("estimate.changed", facts))
        }
        "memberships.comment.created" => {
            let author = data.get("author").filter(|a| is_object(Some(a)));
            let member = match author {
                Some(author) if author.get("kind").and_then(Value::as_str) == Some("member") => str_of(author.get("id")),
                _ => None,
            };
            let group_id = str_of(data.get("communityId"));
            let (Some(member), Some(group_id)) = (member, group_id) else { return Ok(Vec::new()) };
            let mut facts = own.clone();
            facts.insert("contactId".into(), Value::String(member.clone()));
            facts.insert("groupId".into(), Value::String(group_id));
            facts.insert("postId".into(), nullish_or(data.get("postId"), Value::Null));
            facts.insert("commentId".into(), nullish_or(data.get("commentId"), record_id_value.clone()));
            Ok(vec![firing("group.comment-created", Some("contact".into()), Some(member), facts)])
        }
        "memberships.level.reached" => {
            let group_ids = js_strings(data.get("groupIds"));
            Ok(group_ids.into_iter().flat_map(|group_id| on_contact("leaderboard.level", obj(json!({ "groupId": group_id })))).collect())
        }
        "affiliates.commission.saved" => {
            let affiliate = str_of(data.get("affiliateContactId"));
            let level_one = data.get("level").and_then(Value::as_f64) == Some(1.0);
            if data.get("made") != Some(&Value::Bool(true)) || data.get("saleKind").and_then(Value::as_str) != Some("sale") || !level_one {
                return Ok(Vec::new());
            }
            let Some(affiliate) = affiliate else { return Ok(Vec::new()) };
            let mut facts = own.clone();
            facts.insert("contactId".into(), Value::String(affiliate.clone()));
            for (name, key) in [
                ("commissionId", "commissionId"),
                ("affiliateId", "affiliateId"),
                ("programId", "programId"),
                ("customerContactId", "customerContactId"),
                ("paymentId", "paymentId"),
                ("amount", "saleMicros"),
                ("commission", "commissionMicros"),
                ("currency", "currency"),
            ] {
                facts.insert(name.into(), nullish_or(data.get(key), Value::Null));
            }
            Ok(vec![firing("affiliate.sale", Some("contact".into()), Some(affiliate), facts)])
        }
        "affiliates.affiliate.enrolled" => {
            let facts = obj(json!({ "affiliateId": nullish_or(data.get("affiliateId"), Value::Null), "programId": nullish_or(data.get("programId"), Value::Null) }));
            let mut out = on_contact_with("affiliate.enrolled", facts.clone());
            if data.get("first") == Some(&Value::Bool(true)) {
                out.extend(on_contact_with("affiliate.created", facts));
            }
            Ok(out)
        }
        "sites.form.submitted" => {
            let mut out = on_contact("form.submitted", obj(json!({ "termsAccepted": terms_of(data) })));
            let form_kind = data.get("kind").and_then(Value::as_str);
            if form_kind == Some("survey") {
                out.extend(on_contact("survey.answered", obj(json!({ "surveyId": nullish_or(data.get("formId"), Value::Null) }))));
            }
            if form_kind == Some("quiz") {
                out.extend(on_contact("quiz.scored", obj(json!({ "quizId": nullish_or(data.get("formId"), Value::Null) }))));
            }
            Ok(out)
        }
        "sites.page.viewed" => Ok(on_contact("page.viewed", obj(json!({ "path": path_of(data) })))),
        "sites.tracking.event" => Ok(on_contact_with(
            "website.event",
            obj(json!({
                "event": nullish_or(data.get("name"), Value::Null),
                "url": nullish_or(data.get("url"), Value::Null),
                "path": path_of(data),
                "host": nullish_or(data.get("host"), Value::Null),
                "properties": match data.get("properties") { Some(p @ Value::Object(_)) => p.clone(), _ => json!({}) },
                "trackedEventId": nullish_or(data.get("trackedEventId"), Value::Null),
                "verified": data.get("verified") == Some(&Value::Bool(true)),
            })),
        )),
        t if t == CAMPAIGN_APPROVED || t == CAMPAIGN_REJECTED => {
            let mut decided = base.clone();
            decided.insert("postId".into(), nullish_or(data.get("campaignId"), Value::Null));
            decided.insert("decision".into(), Value::String(if t == CAMPAIGN_APPROVED { "approved" } else { "rejected" }.into()));
            let mut out = vec![firing("campaign.decided", None, None, decided)];
            out.extend(catalogued());
            Ok(out)
        }
        _ => {
            let mut out = catalogued();
            for made in out.iter_mut().filter(|f| f.kind == "record.created") {
                name_made(db, made).await?;
            }
            Ok(out)
        }
    }
}

pub async fn name_and_fields(db: &Db, id: &str, kind: &str) -> Result<Option<(String, Vec<String>)>, Error> {
    let Some(place) = place_here(db).await? else { return Ok(None) };
    let Some(name) = record_names(db, &place.sub_account_id, &[id.to_owned()], None).await?.shift_remove(id) else { return Ok(None) };
    let spec = resolve_kind(db, &place, kind).await?;
    let own = match &spec.name_field_id {
        Some(field_id) => load_fields(db, &place, Some(kind), LoadFields::default()).await?.into_iter().find(|d| &d.id == field_id).map(|d| vec![d.key]),
        None => spec.name_parts.as_ref().and_then(|parts| parts.first().cloned()),
    };
    Ok(Some((name, own.unwrap_or_else(|| vec!["name".to_owned()]))))
}

async fn name_made(db: &Db, made: &mut Firing) -> Result<(), Error> {
    let (Some(id), Some(kind)) = (&made.record_id, &made.record_kind) else { return Ok(()) };
    let Some((name, fields)) = name_and_fields(db, id, kind).await? else { return Ok(()) };
    made.facts.insert("name".into(), Value::String(name));
    made.values = Some(BTreeMap::from([("name".to_owned(), fields)]));
    Ok(())
}

pub fn facts_of(facts: &[Fact], event: &ListenedEvent) -> Obj {
    let mut out = Map::new();
    for entry in facts {
        match entry {
            Fact::Key(key) => {
                out.insert((*key).to_owned(), value_of(&Read::Key(key), event));
            }
            Fact::Map(pairs) => {
                for (name, read) in pairs {
                    out.insert((*name).to_owned(), value_of(read, event));
                }
            }
        }
    }
    out
}

pub fn value_of(read: &Read, event: &ListenedEvent) -> Value {
    let keys: Vec<&str> = match read {
        Read::Fn(f) => return f(&event.data, &EventRef { record_id: event.record_id.as_deref(), record_kind: event.record_kind.as_deref() }),
        Read::Key(key) => vec![key],
        Read::Keys(keys) => keys.clone(),
    };
    for key in keys {
        if let Some(value) = event.data.get(key) {
            if !value.is_null() {
                return value.clone();
            }
        }
    }
    Value::Null
}

fn picked(data: &Obj, keys: &[&str]) -> Obj {
    keys.iter().filter_map(|key| data.get(*key).map(|v| ((*key).to_owned(), v.clone()))).collect()
}

async fn contact_facts(db: &Db, contact_id: &str) -> Result<Obj, Error> {
    let rows = db.query("SELECT tenancy.sub_account_id()::text AS sub, tenancy.account_id()::text AS account", &[]).await?;
    let Some(row) = rows.first() else { return Ok(Map::new()) };
    let (Some(sub), Some(account)) = (row.str("sub").filter(|s| !s.is_empty()), row.str("account").filter(|s| !s.is_empty())) else { return Ok(Map::new()) };
    let place = Place::new(sub, account);
    let fields: Vec<String> = ["email", "phone", "firstName", "lastName"].iter().map(|s| (*s).to_owned()).collect();
    let values = standard_values(db, &place, "contact", &[contact_id.to_owned()], &fields, false).await?;
    let Some(found) = values.get(contact_id) else { return Ok(Map::new()) };
    let name = [found.get("firstName"), found.get("lastName")].into_iter().flatten().filter_map(Value::as_str).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
    Ok(obj(json!({
        "email": nullish_or(found.get("email"), Value::Null),
        "phone": nullish_or(found.get("phone"), Value::Null),
        "firstName": nullish_or(found.get("firstName"), Value::Null),
        "lastName": nullish_or(found.get("lastName"), Value::Null),
        "name": if name.is_empty() { Value::Null } else { Value::String(name) },
    })))
}

async fn change_firings(db: &Db, event: &ListenedEvent, actor: Option<&Obj>) -> Result<Vec<Firing>, Error> {
    let (Some(record_id), Some(record_kind)) = (&event.record_id, &event.record_kind) else { return Ok(Vec::new()) };
    let Change { before, after, lines } = change_of(db, event).await?;
    let Some(after) = after else { return Ok(Vec::new()) };
    if lines == 0 {
        return Ok(Vec::new());
    }
    let mut base = Map::new();
    if let Some(actor) = actor {
        base.insert("actor".into(), Value::Object(actor.clone()));
    }
    base.insert("eventId".into(), Value::String(event.event_id.clone()));
    base.insert("at".into(), Value::String(event.occurred_at.clone()));
    if record_kind == "note" {
        let body = str_of(after.get("body")).unwrap_or_default();
        let ids = js_strings(after.get("recordIds"));
        let mut facts = base.clone();
        facts.insert("body".into(), Value::String(body.clone()));
        facts.insert("noteId".into(), Value::String(record_id.clone()));
        let Some(before) = before else { return on_each(db, "note.added", &ids, &facts).await };
        let live = |state: &Obj| state.get("deletedAt").is_none_or(Value::is_null);
        if !live(&before) || !live(&after) || str_of(before.get("body")).unwrap_or_default() == body {
            return Ok(Vec::new());
        }
        return on_each(db, "note.changed", &ids, &facts).await;
    }
    if record_kind == "link" {
        return link_firings(db, before.as_ref(), &after, &base).await;
    }
    let record = record_shape(db, record_kind, record_id, before.is_some() && matches!(after.get("fields"), Some(Value::Object(_)))).await?;
    let mut out: Vec<Firing> = Vec::new();
    let on = |out: &mut Vec<Firing>, kind: &str, facts: Obj, values: Option<BTreeMap<String, Vec<String>>>| {
        out.push(Firing { kind: kind.to_owned(), record_kind: Some(record.kind.clone()), record_id: Some(record_id.clone()), facts: merged(&[&base, &facts]), values, ..Firing::default() });
    };
    let tags_before: Vec<String> = match before.as_ref().and_then(|b| b.get("tagIds")) {
        Some(Value::Array(list)) => list.iter().map(madops_base::z::value_string).collect(),
        _ => Vec::new(),
    };
    let tags_after: Option<Vec<String>> = match after.get("tagIds") {
        Some(Value::Array(list)) => Some(list.iter().map(madops_base::z::value_string).collect()),
        _ => None,
    };
    if let Some(tags_after) = &tags_after {
        let added: Vec<String> = tags_after.iter().filter(|id| !tags_before.contains(id)).cloned().collect();
        for facts in tag_facts(db, &added, &record.kind).await? {
            on(&mut out, "tag.added", facts, None);
        }
        let removed: Vec<String> = tags_before.iter().filter(|id| !tags_after.contains(id)).cloned().collect();
        for facts in tag_facts(db, &removed, &record.kind).await? {
            on(&mut out, "tag.removed", facts, None);
        }
    }
    if let Some(before) = &before {
        let mut within: HashMap<String, String> = HashMap::new();
        let was = flat(Some(before), &record.keys, &mut within, true);
        let mut now = flat(Some(&after), &record.keys, &mut within, true);
        if let (Some(Value::Object(had)), Some(Value::Object(has))) = (before.get("fields"), after.get("fields")) {
            now.extend(had.keys().filter(|id| !has.contains_key(*id)).map(|id| (record.keys.get(id).unwrap_or(id).clone(), Value::Null)));
        }
        for (field, to) in &now {
            let from = was.iter().find(|(k, _)| k == field).map(|(_, v)| v);
            let holds: Vec<String> = match within.get(field) {
                None => vec![field.clone()],
                Some(part) => vec![field.clone(), part.clone()],
            };
            let same = same_value(from.unwrap_or(&Value::Null), to);
            if !same {
                let values = BTreeMap::from([("from".to_owned(), holds.clone()), ("to".to_owned(), holds)]);
                let facts = obj(json!({ "field": field, "from": from.cloned().unwrap_or(Value::Null), "to": to, "kind": record.kind }));
                let former: Vec<&String> = record.former.get(field).into_iter().flatten().filter(|(_, now)| equal(Some(to), now)).map(|(old, _)| old).collect();
                on(&mut out, "record.field-changed", with_former(facts, "to", json!(former)), Some(values));
            }
        }
        if record.kind == "contact" {
            if let Some(Value::Number(score)) = after.get("engagementScore") {
                let score = score.as_f64().unwrap_or(0.0);
                let was = before.get("engagementScore").and_then(Value::as_f64).unwrap_or(0.0);
                if was != score {
                    on(
                        &mut out,
                        "engagement-score.changed",
                        obj(json!({ "from": crate::js::num_value(was), "to": crate::js::num_value(score), "change": crate::js::num_value(score - was) })),
                        None,
                    );
                }
            }
        }
    }
    Ok(out)
}

fn js_number_of(value: &Value) -> f64 {
    madops_base::z::string_to_number(&madops_base::z::value_string(value))
}

fn to_number(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::String(_) => js_number_of(value),
        Value::Array(list) if list.is_empty() => 0.0,
        Value::Array(list) if list.len() == 1 => to_number(&list[0]),
        _ => f64::NAN,
    }
}

fn crosses(direction: &Value, threshold: Option<&Value>, from: Option<&Value>, to: Option<&Value>) -> bool {
    let Some(threshold) = threshold else { return false };
    let line = to_number(threshold);
    let (Some(Value::Number(from)), Some(Value::Number(to))) = (from, to) else { return false };
    if threshold.is_null() || threshold == &Value::String(String::new()) || !line.is_finite() {
        return false;
    }
    let (from, to) = (from.as_f64().unwrap_or(0.0), to.as_f64().unwrap_or(0.0));
    match direction.as_str() {
        Some("above") => from < line && to >= line,
        Some("below") => from >= line && to < line,
        _ => false,
    }
}

async fn link_firings(db: &Db, before: Option<&Obj>, after: &Obj, base: &Obj) -> Result<Vec<Firing>, Error> {
    let live = |state: Option<&Obj>| state.is_some_and(|s| s.get("deletedAt").is_none_or(Value::is_null));
    let kind = if !live(before) && live(Some(after)) {
        Some("record.linked")
    } else if live(before) && !live(Some(after)) {
        Some("record.unlinked")
    } else {
        None
    };
    let from_id = str_of(after.get("fromId"));
    let to_id = str_of(after.get("toId"));
    let (Some(kind), Some(from_id), Some(to_id)) = (kind, from_id, to_id) else { return Ok(Vec::new()) };
    let rows = db
        .query("SELECT id, kind FROM records WHERE account_id = tenancy.account_id() AND sub_account_id = tenancy.sub_account_id() AND id = ANY ($1::uuid[])", &[Param::array(&[from_id.clone(), to_id.clone()])])
        .await?;
    let kind_of = |id: &str| rows.iter().rev().find(|r| r.string("id") == id).map(|r| r.string("kind"));
    let (Some(from_kind), Some(to_kind)) = (kind_of(&from_id), kind_of(&to_id)) else { return Ok(Vec::new()) };
    let mut facts = base.clone();
    facts.insert("fromId".into(), Value::String(from_id.clone()));
    facts.insert("toId".into(), Value::String(to_id.clone()));
    facts.insert("fromKind".into(), Value::String(from_kind.clone()));
    facts.insert("toKind".into(), Value::String(to_kind.clone()));
    facts.insert("labelId".into(), str_of(after.get("labelId")).map_or(Value::Null, Value::String));
    let mut from_facts = facts.clone();
    from_facts.insert("side".into(), Value::String("from".into()));
    let mut to_facts = facts;
    to_facts.insert("side".into(), Value::String("to".into()));
    Ok(vec![firing(kind, Some(from_kind), Some(from_id), from_facts), firing(kind, Some(to_kind), Some(to_id), to_facts)])
}

const NOT_FACTS: [&str; 14] = ["offsetMinutes", "offsetDays", "at", "yearly", "mapping", "keep", "mayAddContacts", "requireSignature", "secretHeader", "onceBy", "every", "days", "smartListId", "includeUnverified"];

fn lower(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(madops_base::z::js_trim(text).to_lowercase()),
        other => other.clone(),
    }
}

fn equal(fact: Option<&Value>, want: &Value) -> bool {
    if let Some(Value::Array(list)) = fact {
        return list.iter().any(|f| equal(Some(f), want));
    }
    if let Value::Array(list) = want {
        return list.iter().any(|w| equal(fact, w));
    }
    if matches!(fact, Some(Value::Number(_))) || matches!(want, Value::Number(_)) {
        let a = fact.map_or(f64::NAN, to_number);
        return a == to_number(want);
    }
    match fact {
        None => false,
        Some(Value::Object(_)) => false,
        Some(_) if want.is_object() => false,
        Some(fact) => lower(fact) == lower(want),
    }
}

const FORMERLY: &str = "formerly";

fn with_former(mut facts: Obj, name: &str, former: Value) -> Obj {
    if former.as_array().is_some_and(|names| !names.is_empty()) {
        facts.insert(FORMERLY.into(), json!({ name: former }));
    }
    facts
}

pub fn fact_is(facts: &Obj, name: &str, want: &Value) -> bool {
    equal(facts.get(name), want) || equal(facts.get(FORMERLY).and_then(|former| former.get(name)), want)
}

fn matches(body: Option<&Value>, want: &Value) -> bool {
    let Value::Object(match_) = want else { return true };
    let phrase = match match_.get("phrase") {
        Some(Value::String(p)) => madops_base::z::js_trim(p).to_lowercase(),
        _ => String::new(),
    };
    if phrase.is_empty() {
        return true;
    }
    let text = match body {
        Some(Value::String(b)) => madops_base::z::js_trim(b).to_lowercase(),
        _ => String::new(),
    };
    match match_.get("type").and_then(Value::as_str) {
        Some("exact" | "is") => text == phrase,
        Some("starts" | "starts-with" | "startsWith") => text.starts_with(&phrase),
        Some("not-contains") => !says(&text, &phrase),
        _ => says(&text, &phrase),
    }
}

fn withheld(firing: &Firing, name: &str) -> bool {
    is_withheld(firing.withheld.as_deref().unwrap_or(&[]), name)
}

pub fn options_hold(options: &Obj, firing: &Firing) -> bool {
    let facts = &firing.facts;
    let unverified = match firing.kind.as_str() {
        "website.event" => facts.get("verified") != Some(&Value::Bool(true)),
        "page.viewed" | "cart.added" | "product.viewed" => facts.get("verified") == Some(&Value::Bool(false)),
        _ => false,
    };
    if unverified && options.get("includeUnverified") != Some(&Value::Bool(true)) {
        return false;
    }
    let offered = |name: &str| trigger_spec(&firing.kind).is_none_or(|spec| spec.options.iter().any(|option| option.name == name));
    for (name, want) in options {
        if !offered(name) || want.is_null() || want == &Value::String(String::new()) || NOT_FACTS.contains(&name.as_str()) {
            continue;
        }
        if withheld(firing, name) {
            return false;
        }
        let number_of = |key: &str| facts.get(key).and_then(Value::as_f64);
        match name.as_str() {
            "productId" if firing.kind.starts_with("coupon.") => {
                let products = facts.get("productIds");
                if withheld(firing, "productIds") || !matches!(products, Some(Value::Array(_))) {
                    return false;
                }
                let empty = products.and_then(Value::as_array).is_some_and(Vec::is_empty);
                if (firing.kind != "coupon.expired" || !empty) && !equal(products, want) {
                    return false;
                }
            }
            "match" => {
                if !matches(facts.get("body"), want) {
                    return false;
                }
            }
            "kind" => {
                let kind = match facts.get("kind") {
                    Some(v) if !v.is_null() => Some(v.clone()),
                    _ => firing.record_kind.clone().map(Value::String),
                };
                let kind = kind.unwrap_or(Value::Null);
                if !equal(Some(&kind), want) {
                    return false;
                }
            }
            "minScore" => match number_of("score") {
                Some(score) if !(score < to_number(want)) => {}
                _ => return false,
            },
            "crosses" if firing.kind == "engagement-score.changed" => {
                if withheld(firing, "from") || withheld(firing, "to") {
                    return false;
                }
                if !crosses(want, options.get("threshold"), facts.get("from"), facts.get("to")) {
                    return false;
                }
            }
            "threshold" if firing.kind == "engagement-score.changed" => {}
            "minRating" | "maxRating" => {
                let Some(rating) = number_of("rating") else { return false };
                let out = if name == "minRating" { rating < to_number(want) } else { rating > to_number(want) };
                if out {
                    return false;
                }
            }
            "verifiedOnly" => {
                if want == &Value::Bool(true) && facts.get("verified") != Some(&Value::Bool(true)) {
                    return false;
                }
            }
            "minSeconds" => {
                let seconds = match facts.get("seconds") {
                    Some(v) if !v.is_null() => to_number(v),
                    _ => 0.0,
                };
                if seconds < to_number(want) {
                    return false;
                }
            }
            "enrol" => {
                if let Some(side) = facts.get("side") {
                    if side != want {
                        return false;
                    }
                }
            }
            "termsRequired" => {
                if want == &Value::Bool(true) && facts.get("termsAccepted") != Some(&Value::Bool(true)) {
                    return false;
                }
            }
            "url" if firing.kind == "website.event" => {
                let part = match want {
                    Value::String(text) => {
                        let head = text.split(['?', '#']).next().unwrap_or("");
                        madops_base::z::js_trim(head).to_lowercase()
                    }
                    _ => String::new(),
                };
                let url = match facts.get("url") {
                    Some(Value::String(url)) => url.to_lowercase(),
                    _ => String::new(),
                };
                if !part.is_empty() && !url.contains(&part) {
                    return false;
                }
            }
            "path" => {
                if facts.contains_key("path") {
                    let wanted = match want {
                        Value::String(text) => {
                            let mut data = Map::new();
                            data.insert("path".into(), Value::String(text.clone()));
                            path_of(&data)
                        }
                        other => other.clone(),
                    };
                    if !equal(facts.get("path"), &wanted) {
                        return false;
                    }
                }
            }
            "firstOnly" => {
                if want == &Value::Bool(true) && facts.get("first") != Some(&Value::Bool(true)) {
                    return false;
                }
            }
            "permanentOnly" => {
                if want == &Value::Bool(true) && facts.get("permanent") != Some(&Value::Bool(true)) {
                    return false;
                }
            }
            "formId" if firing.kind == "lead-form.submitted" => {
                if !equal(facts.get("formId"), want) && !equal(facts.get("formRef"), want) {
                    return false;
                }
            }
            "courseId" if firing.kind == "offer.granted" => {
                let Some(Value::Array(courses)) = facts.get("courseIds") else { return false };
                if !courses.iter().any(|c| equal(Some(c), want)) {
                    return false;
                }
            }
            _ => {
                if !fact_is(facts, name, want) {
                    return false;
                }
            }
        }
    }
    true
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::LazyLock;

use madops_base::context::{BusinessEventInput, CallResult, Ctx, NestedCallOptions, OutsideAgain, OutsideOptions, kept};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::js::{date_parse, date_read, js_keys, truthy};
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::{not_a_guess, uuidv7};
use madops_base::record::country::{phone_country, place_country};
use madops_base::record::{LoadFields, acting_user, db_of, invalid, load_fields, not_found, place_of, place_zone, rows};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::shared::js::{iso_string, number as js_number, slice, to_lower, trim as js_trim};
use madops_base::shared::person_name::person_named;
use madops_base::shared::phone::normalise_phone;
use madops_base::shared::wall_clock::{date_of, is_full_time_zone_name, time_zone_named};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::history::{IMPORT_FINISHED, IMPORT_KIND};
use super::out::{import_out, import_schema};
use super::tools::why_refused;
use crate::sources::http::written;
use crate::sources::port::{ImportSources, SOURCE_FIELD_TYPES, RECORDINGS, SOURCE_KINDS, SOURCES, SourceError, lacks, source_keys, source_title};
use crate::sources::sources_of;
use crate::store::{NewObject, PlatformObject, create, find_here, list, save};
use crate::util::{EXAMPLE_ID, defaults, id, instant, platform_of, platform_tool};
use crate::util::text_of as input_text;

pub const EXAMPLE_SOURCE_KEY: &str = concat!("pat-na1-", "00000000-0000-0000-0000-000000000000");

pub const CONNECTION_KIND: &str = "import-connection";
const KEY_PURPOSE: &str = "platform.import-source-key";
pub const RESUME_TOOL: &str = "imports.resume";
const RESUME_DUE: &str = "platform.import.resume-due";
const STARTED: &str = "platform.import.started";
const MAX_PROBLEMS: usize = 200;
const MAX_NOTES: usize = 20;
const MAX_FAILURES: i64 = 5;
const BULK_CHUNK: usize = 10_000;

pub const RUN_CALLS: [&str; 32] = [
    "conversations.imported.add",
    "conversations.imported.recording.add",
    "contacts.list",
    "contacts.get",
    "contacts.dnd.set",
    "contacts.create",
    "contacts.update",
    "records.owner.set",
    "records.tags.add",
    "consent.withdraw",
    "companies.get",
    "companies.create",
    "companies.update",
    "companies.list",
    "companies.contacts.link",
    "companies.settings.get",
    "records.link-labels.list",
    "records.links.add",
    "records.links.remove",
    "opportunities.get",
    "opportunities.create",
    "opportunities.update",
    "opportunities.move",
    "opportunities.status.set",
    "calendars.history.add",
    "records.notes.get",
    "records.notes.create",
    "records.notes.update",
    "tasks.statuses.get",
    "tasks.get",
    "tasks.create",
    "tasks.update",
];
const READ_ANSWERS: &str = "contacts.import.answers";
const SETUP_READS: [&str; 8] = [READ_ANSWERS, "opportunities.lost-reasons.list", "users.list", "custom-fields.list", "pipelines.list", "calendars.list", "custom-values.list", "records.link-labels.list"];
const START_CALLS: [&str; 6] = ["opportunities.lost-reasons.update", "custom-fields.create", "pipelines.create", "calendars.create", "custom-values.create", "records.link-labels.create"];
pub const REMOVE_CALLS: [&str; 8] = ["conversations.imported.remove", "calendars.history.remove", "records.notes.delete", "pipelines.delete", "records.bulk.start", "calendars.delete", "custom-fields.delete", "custom-values.delete"];

const LEAVABLE: [(&str, &str); 23] = [
    ("fields", "Custom fields"),
    ("firstName", "First name"),
    ("lastName", "Last name"),
    ("phone", "Phone"),
    ("email", "Email"),
    ("address", "Address"),
    ("city", "City"),
    ("dateOfBirth", "Date of birth"),
    ("timeZone", "Time zone"),
    ("domain", "Domain"),
    ("value", "Value"),
    ("expectedCloseDate", "Expected close date"),
    ("closedOn", "Close date"),
    ("lostReason", "Lost reason"),
    ("probability", "Win probability"),
    ("dueAt", "Due date"),
    ("at", "Date"),
    ("description", "Description"),
    ("ownerId", "Owner"),
    ("assigneeIds", "Assignee"),
    ("companyName", "Company name"),
    ("source", "Source"),
    ("tags", "Tags"),
];
const MAX_LEFT_OUT: usize = 200;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Plan {
    users: Map<String, Value>,
    fields: Map<String, Value>,
    pipelines: Map<String, Value>,
    calendars: Map<String, Value>,
    #[serde(default)]
    lost_reasons: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LeftOut {
    kind: String,
    name: String,
    count: i64,
    why: String,
}

fn several(count: i64, kind: &str) -> String {
    match (count, kind.strip_suffix('y')) {
        (1, _) => format!("1 {kind}"),
        (_, Some(stem)) => format!("{count} {stem}ies"),
        (_, None) => format!("{count} {kind}s"),
    }
}

impl LeftOut {
    pub fn said(&self) -> String {
        let Self { kind, name, count, why } = self;
        format!("{name} was left out of {}{} {why}", several(*count, kind), if *count == 1 { ":" } else { ", of the first because:" })
    }
}

pub fn kept_said(kept: &Map<String, Value>) -> Option<String> {
    let each: Vec<String> = kept.iter().filter_map(|(kind, n)| Some(several(n.as_i64()?, kind))).collect();
    (!each.is_empty()).then(|| format!("What was changed or removed here since an import brought it stays as it is here: {}.", each.join(", ")))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiImport {
    connection_id: String,
    source_name: String,
    business: Value,
    plan: Plan,
    kinds: Vec<String>,
    phase: i64,
    cursor: Option<String>,
    counts: Map<String, Value>,
    problems: Vec<Value>,
    notes: Vec<String>,
    #[serde(default)]
    left_out: Vec<LeftOut>,
    #[serde(default)]
    kept_here: Map<String, Value>,
    waiting: Option<Value>,
    failures: i64,
}

impl ApiImport {
    fn business_id(&self) -> String {
        js_text(self.business.get("id"))
    }
}

fn js_text(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".to_owned(), z::value_string)
}

fn present(value: &Value, key: &str) -> Option<Value> {
    value.get(key).filter(|v| !v.is_null()).cloned()
}

fn list_of(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}

fn lower(value: Option<&Value>) -> String {
    to_lower(js_trim(value.and_then(Value::as_str).unwrap_or_default()))
}

fn js_round(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let floor = x.floor();
    if x - floor >= 0.5 { floor + 1.0 } else { floor }
}

fn js_iso(ms: f64) -> Result<String, Error> {
    if ms.is_nan() || ms.abs() > 8.64e15 {
        return Err(Error::other("Invalid time value"));
    }
    iso_string(ms.trunc() as i64).ok_or_else(|| Error::other("Invalid time value"))
}

fn defined(values: Vec<(&str, Option<Value>)>) -> Map<String, Value> {
    values.into_iter().filter_map(|(key, value)| value.filter(|v| !v.is_null()).map(|v| (key.to_owned(), v))).collect()
}

fn company_contact(label: &Value) -> bool {
    let (Some(from), Some(to)) = (label.get("fromKind").and_then(Value::as_str), label.get("toKind").and_then(Value::as_str)) else { return false };
    (from == "company" && to == "contact") || (from == "contact" && to == "company")
}

fn secret_id_of(object: &PlatformObject) -> Option<String> {
    object.text("secretId").filter(|s| !s.is_empty()).map(str::to_owned)
}

fn stopped_key(import_id: &str) -> String {
    format!("imports:stopped:{import_id}")
}

fn import_event(ctx: &Ctx, kind: &str, import_id: &str, data: Map<String, Value>) {
    ctx.activity.event(BusinessEventInput { record_kind: Some(IMPORT_KIND.to_owned()), record_id: Some(import_id.to_owned()), ..BusinessEventInput::new(kind, data) });
}

fn business() -> z::Schema {
    z::object([("id", z::string()), ("name", z::string())])
}

fn connection() -> z::Schema {
    z::object([
        ("id", id()),
        ("source", z::enumeration(SOURCES.as_slice())),
        ("title", z::string()),
        ("business", business()),
        ("lastFour", z::string()),
        ("status", z::enumeration(&["connected", "refused", "disconnected"])),
        ("problem", z::string().nullable()),
        ("connectedBy", id().nullable()),
        ("connectedAt", instant()),
    ])
}

fn field(d: &Value, key: &str) -> Value {
    d.get(key).cloned().unwrap_or(Value::Null)
}

fn connection_out(c: &PlatformObject) -> Value {
    let d = &c.data;
    let mut out = Map::new();
    out.insert("id".into(), json!(c.id));
    out.insert("source".into(), field(d, "source"));
    out.insert("title".into(), json!(source_title(c.text("source").unwrap_or_default())));
    out.insert("business".into(), field(d, "business"));
    out.insert("lastFour".into(), field(d, "lastFour"));
    out.insert("status".into(), field(d, "status"));
    out.insert("problem".into(), field(d, "problem"));
    out.insert("connectedBy".into(), field(d, "connectedBy"));
    out.insert("connectedAt".into(), field(d, "connectedAt"));
    Value::Object(out)
}

fn credential_of(c: &Value, token: &str) -> Value {
    let mut out = Map::new();
    out.insert("token".into(), json!(token));
    if let Some(business_id) = c.get("business").and_then(|b| b.get("id")) {
        out.insert("businessId".into(), business_id.clone());
    }
    Value::Object(out)
}

enum Asked {
    Ok(Value),
    Unavailable { reason: String, retry_after_ms: i64 },
    Failed { reason: String, refused: bool },
    Lacks(String),
}

fn missing(method: &str) -> SourceError {
    SourceError::Other(Error::other(format!("Cannot read properties of undefined (reading '{method}')")))
}

async fn ask<F, Fut>(ctx: &Ctx, work: F) -> Result<Asked, Error>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<Value, SourceError>> + Send + 'static,
{
    let answer = ctx
        .services
        .outside(
            Box::new(move |_| {
                Box::pin(async move {
                    Ok(match work().await {
                        Ok(value) => json!({ "ok": true, "value": value }),
                        Err(SourceError::Unavailable { message, retry_after_ms }) => json!({ "ok": false, "unavailable": true, "reason": message, "retryAfterMs": retry_after_ms }),
                        Err(SourceError::Refusal(message)) => json!({ "ok": false, "unavailable": false, "reason": message, "refused": true }),
                        Err(SourceError::Lacks(permission)) => json!({ "ok": false, "lacks": permission }),
                        Err(SourceError::Other(error)) => json!({ "ok": false, "unavailable": false, "reason": error.to_string(), "refused": false }),
                    })
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::Reads) }),
        )
        .await?;
    let reason = answer.get("reason").and_then(Value::as_str).unwrap_or_default().to_owned();
    Ok(if answer.get("ok") == Some(&Value::Bool(true)) {
        Asked::Ok(answer.get("value").cloned().unwrap_or(Value::Null))
    } else if let Some(permission) = answer.get("lacks").and_then(Value::as_str) {
        Asked::Lacks(permission.to_owned())
    } else if answer.get("unavailable") == Some(&Value::Bool(true)) {
        Asked::Unavailable { reason, retry_after_ms: answer.get("retryAfterMs").and_then(Value::as_i64).unwrap_or(60_000) }
    } else {
        Asked::Failed { reason, refused: answer.get("refused") == Some(&Value::Bool(true)) }
    })
}

async fn connected(ctx: &Ctx, id: &str) -> Result<(PlatformObject, String), Error> {
    let Some(conn) = find_here(ctx, CONNECTION_KIND, id, false, false).await? else { return Err(not_found().into()) };
    let token = match secret_id_of(&conn) {
        Some(secret_id) => secrets::get(db_of(ctx)?, &secret_id, KEY_PURPOSE).await?,
        None => None,
    };
    let Some(token) = token else {
        return Err(invalid("connectionId", format!("{} is disconnected here: connect it again first.", source_title(conn.text("source").unwrap_or_default()))).into());
    };
    Ok((conn, token))
}

async fn setup_of(ctx: &Ctx, conn: &PlatformObject, token: &str) -> Result<Value, Error> {
    let name = conn.text("source").unwrap_or_default();
    let source = sources_of(&platform_of(ctx)?).get(name).cloned();
    let credential = credential_of(&conn.data, token);
    let asked = ask(ctx, move || async move {
        match source {
            Some(source) => source.setup(&credential).await,
            None => Err(missing("setup")),
        }
    })
    .await?;
    match asked {
        Asked::Ok(setup) => Ok(setup),
        Asked::Unavailable { reason, .. } | Asked::Failed { reason, .. } => Err(invalid("connectionId", format!("{} could not be read: {reason}", source_title(name))).into()),
        Asked::Lacks(permission) => Err(invalid("connectionId", format!("{} could not be read: {}. Add it there and try again.", source_title(name), lacks(&permission))).into()),
    }
}

fn unread(kind: &str, permission: &str, title: &str) -> String {
    let what = match kind {
        "company" => "Companies",
        "opportunity" => "Opportunities",
        "appointment" => "Appointments",
        "note" => "Notes",
        "task" => "Tasks",
        "message" => "Messages",
        "call" => "Calls",
        RECORDINGS => "Recordings",
        _ => "Contacts",
    };
    format!("{what} can't be read: {}. Add it in {title}, then run the import again to bring them.", lacks(permission))
}

struct Ours {
    users: Vec<(String, String)>,
    fields: Vec<Value>,
    pipelines: Vec<Value>,
    calendars: Vec<Value>,
    custom_values: Vec<Value>,
}

fn nested(key: &str) -> NestedCallOptions {
    NestedCallOptions { key: Some(key.to_owned()), ..NestedCallOptions::default() }
}

fn data_of(data: Value) -> Value {
    if data.is_null() { json!({}) } else { data }
}

async fn read(ctx: &Ctx, name: &str, input: Value, key: &str) -> Result<Value, Error> {
    match ctx.tools().call_with(name, input, nested(key)).await? {
        CallResult::Ok { data, .. } => Ok(data_of(data)),
        CallResult::Err(error) => Err(ToolError { message: format!("{name}: {}", error.message), ..error }.into()),
    }
}

fn note_on(notes: &mut Vec<String>, text: String) {
    if !notes.contains(&text) && notes.len() < MAX_NOTES {
        notes.push(text);
    }
}

async fn setup_made(ctx: &Ctx, notes: &mut Vec<String>, name: &str, input: Value, key: &str, what: &str) -> Result<Value, Error> {
    match ctx.tools().call_with(name, input, nested(key)).await? {
        CallResult::Ok { data, .. } => Ok(data_of(data)),
        CallResult::Err(error) => {
            note_on(notes, format!("{what} could not be made here, so it was left out: {}", error.message));
            Ok(json!({}))
        }
    }
}

async fn read_ours(ctx: &Ctx) -> Result<Ours, Error> {
    let mut users = Vec::new();
    let mut cursor: Option<String> = None;
    for page in 0..50 {
        let mut input = Map::new();
        input.insert("limit".into(), json!(200));
        if let Some(cursor) = &cursor {
            input.insert("cursor".into(), json!(cursor));
        }
        let listed = read(ctx, "users.list", Value::Object(input), &format!("users-{page}")).await?;
        for u in list_of(listed.get("users")) {
            if u.get("status").and_then(Value::as_str) == Some("active") {
                users.push((js_text(u.get("id")), to_lower(u.get("email").and_then(Value::as_str).unwrap_or_default())));
            }
        }
        cursor = listed.get("cursor").and_then(Value::as_str).map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    let mut fields = Vec::new();
    for kind in ["contact", "company", "opportunity"] {
        let listed = read(ctx, "custom-fields.list", json!({ "kind": kind }), &format!("fields-{kind}")).await?;
        fields.extend(list_of(listed.get("fields")).iter().cloned());
    }
    let pipelines = list_of(read(ctx, "pipelines.list", json!({}), "pipelines").await?.get("pipelines")).to_vec();
    let calendars = list_of(read(ctx, "calendars.list", json!({}), "calendars").await?.get("calendars")).to_vec();
    let custom_values = list_of(read(ctx, "custom-values.list", json!({}), "custom-values").await?.get("customValues")).to_vec();
    Ok(Ours { users, fields, pipelines, calendars, custom_values })
}

fn action() -> z::Schema {
    z::enumeration(&["match", "create", "skip"])
}

fn proposal() -> z::Schema {
    z::object([
        ("connection", connection()),
        ("kinds", z::array(z::object([("kind", z::enumeration(&SOURCE_KINDS)), ("total", z::number().int().nullable())]))),
        ("users", z::array(z::object([("sourceId", z::string()), ("name", z::string()), ("email", z::string().nullable()), ("userId", id().nullable())]))),
        (
            "fields",
            z::array(z::object([
                ("sourceId", z::string()),
                ("object", z::enumeration(&["contact", "company", "opportunity"])),
                ("name", z::string()),
                ("type", z::enumeration(&SOURCE_FIELD_TYPES)),
                ("options", z::array(z::string())),
                ("action", action()),
                ("key", z::string().nullable()),
            ])),
        ),
        (
            "pipelines",
            z::array(z::object([
                ("sourceId", z::string()),
                ("name", z::string()),
                ("stages", z::array(z::object([("sourceId", z::string()), ("name", z::string()), ("stageId", id().nullable())]))),
                ("action", action()),
                ("pipelineId", id().nullable()),
            ])),
        ),
        ("calendars", z::array(z::object([("sourceId", z::string()), ("name", z::string()), ("action", action()), ("calendarId", id().nullable())]))),
        ("customValues", z::array(z::object([("sourceId", z::string()), ("name", z::string()), ("value", z::string()), ("action", action()), ("customValueId", id().nullable())]))),
        ("notes", z::array(z::string()).describe("What the key may not read, with the permission it lacks, and the fields that seem to say who may not be contacted and stop nothing here.")),
    ])
}

fn slug_of(text: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for c in text.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            in_run = false;
        } else if !in_run {
            out.push('-');
            in_run = true;
        }
    }
    let out = out.strip_prefix('-').unwrap_or(&out);
    out.strip_suffix('-').unwrap_or(out).to_owned()
}

fn matched(found: bool) -> Value {
    json!(if found { "match" } else { "create" })
}

fn propose(conn: &PlatformObject, setup: &Value, ours: &Ours) -> Value {
    let mut user_by_email: HashMap<&str, &str> = HashMap::new();
    for (id, email) in &ours.users {
        user_by_email.insert(email.as_str(), id.as_str());
    }
    let pipelines: Vec<Value> = list_of(setup.get("pipelines"))
        .iter()
        .map(|p| {
            let here = ours.pipelines.iter().find(|o| lower(o.get("name")) == lower(p.get("name")));
            let stages: Vec<Map<String, Value>> = list_of(p.get("stages"))
                .iter()
                .map(|s| {
                    let stage_id = here
                        .and_then(|h| list_of(h.get("stages")).iter().find(|hs| lower(hs.get("name")) == lower(s.get("name"))))
                        .and_then(|hs| present(hs, "id"))
                        .unwrap_or(Value::Null);
                    let mut stage = Map::new();
                    stage.insert("sourceId".into(), field(s, "id"));
                    stage.insert("name".into(), field(s, "name"));
                    stage.insert("stageId".into(), stage_id);
                    stage
                })
                .collect();
            let matching = here.is_some() && stages.iter().all(|s| !s["stageId"].is_null());
            let stages: Vec<Value> = stages
                .into_iter()
                .map(|mut s| {
                    if !matching {
                        s.insert("stageId".into(), Value::Null);
                    }
                    Value::Object(s)
                })
                .collect();
            let mut out = Map::new();
            out.insert("sourceId".into(), field(p, "id"));
            out.insert("name".into(), field(p, "name"));
            out.insert("stages".into(), Value::Array(stages));
            out.insert("action".into(), matched(matching));
            out.insert("pipelineId".into(), if matching { here.map_or(Value::Null, |h| field(h, "id")) } else { Value::Null });
            Value::Object(out)
        })
        .collect();
    let totals = setup.get("totals");
    let kinds: Vec<Value> = list_of(setup.get("kinds"))
        .iter()
        .map(|kind| json!({ "kind": kind, "total": totals.and_then(|t| t.get(z::value_string(kind))).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null) }))
        .collect();
    let users: Vec<Value> = list_of(setup.get("users"))
        .iter()
        .map(|u| {
            let user_id = u.get("email").and_then(Value::as_str).and_then(|email| user_by_email.get(to_lower(email).as_str()).map(|id| json!(id))).unwrap_or(Value::Null);
            json!({ "sourceId": field(u, "id"), "name": field(u, "name"), "email": field(u, "email"), "userId": user_id })
        })
        .collect();
    let fields: Vec<Value> = list_of(setup.get("fields"))
        .iter()
        .filter(|f| present(f, "type").is_some())
        .map(|f| {
            let name = lower(f.get("name"));
            let slug = slug_of(&name);
            let here = ours.fields.iter().find(|o| o.get("kind") == f.get("object") && (lower(o.get("name")) == name || o.get("key").and_then(Value::as_str) == Some(slug.as_str())));
            json!({
                "sourceId": field(f, "id"),
                "object": field(f, "object"),
                "name": field(f, "name"),
                "type": field(f, "type"),
                "options": field(f, "options"),
                "action": matched(here.is_some()),
                "key": here.and_then(|h| present(h, "key")).unwrap_or(Value::Null),
            })
        })
        .collect();
    let calendars: Vec<Value> = list_of(setup.get("calendars"))
        .iter()
        .map(|c| {
            let here = ours.calendars.iter().find(|o| lower(o.get("name")) == lower(c.get("name")));
            json!({ "sourceId": field(c, "id"), "name": field(c, "name"), "action": matched(here.is_some()), "calendarId": here.and_then(|h| present(h, "id")).unwrap_or(Value::Null) })
        })
        .collect();
    let custom_values: Vec<Value> = list_of(setup.get("customValues"))
        .iter()
        .map(|v| {
            let here = ours.custom_values.iter().find(|o| lower(o.get("name")) == lower(v.get("name")));
            json!({
                "sourceId": field(v, "id"),
                "name": field(v, "name"),
                "value": field(v, "value"),
                "action": matched(here.is_some()),
                "customValueId": here.and_then(|h| present(h, "id")).unwrap_or(Value::Null),
            })
        })
        .collect();
    json!({
        "connection": connection_out(conn),
        "kinds": kinds,
        "users": users,
        "fields": fields,
        "pipelines": pipelines,
        "calendars": calendars,
        "customValues": custom_values,
        "notes": list_of(setup.get("unread")).iter().map(|u| unread(&js_text(u.get("kind")), &js_text(u.get("permission")), source_title(conn.text("source").unwrap_or_default()))).collect::<Vec<_>>(),
    })
}

#[derive(Clone, Debug, Default)]
struct Link {
    target_id: String,
    merged: Vec<String>,
    made_by: Option<String>,
    shared: bool,
    parted: bool,
}

impl Link {
    fn brought(&self) -> &str {
        self.merged.first().unwrap_or(&self.target_id)
    }
}

const LINKS_OF: &str = "SELECT l.kind, l.source_id, coalesce(kept.id::text, l.target_id) AS target_id, array_to_string(kept.way, ',') AS merged, CASE WHEN kept.id IS NULL THEN l.made_by::text END AS made_by,
         kept.id IS NOT NULL OR l.made_by IS NULL AND EXISTS (SELECT 1 FROM platform_import_links o
          WHERE o.sub_account_id = l.sub_account_id AND o.account_id = l.account_id AND o.kind = l.kind AND o.target_id = l.target_id
            AND (o.source, o.business_id, o.source_id) <> (l.source, l.business_id, l.source_id)) AS shared,
         l.made_by IS NULL AND EXISTS (SELECT 1 FROM activity_log_lines stays
           JOIN activity_log undo ON undo.account_id = stays.account_id AND undo.undo_of = stays.entry_id
          WHERE stays.sub_account_id = l.sub_account_id AND stays.account_id = l.account_id AND stays.record_kind = 'contact' AND stays.before ? 'attached'
            AND stays.before ->> 'deletedAt' IS NULL AND stays.after ->> 'deletedAt' IS NULL AND stays.record_id = CASE WHEN l.kind = 'contact' THEN l.target_id::uuid END) AS parted
       FROM platform_import_links l
       JOIN unnest($4::text[], $5::text[]) AS w(kind, source_id) ON w.kind = l.kind AND w.source_id = l.source_id
       LEFT JOIN LATERAL (WITH RECURSIVE went (id, way) AS (
           SELECT CASE WHEN l.kind IN ('contact', 'company') THEN l.target_id::uuid END, '{}'::uuid[]
           UNION
           SELECT stays.record_id, went.way || went.id FROM went
             JOIN records r ON r.sub_account_id = l.sub_account_id AND r.account_id = l.account_id AND r.id = went.id AND r.deleted_at IS NOT NULL
             JOIN LATERAL (SELECT x.entry_id, x.before FROM activity_log_lines x
                WHERE x.sub_account_id = l.sub_account_id AND x.account_id = l.account_id AND x.record_kind = l.kind AND x.record_id = went.id ORDER BY x.version_after DESC LIMIT 1) gone ON gone.before ? 'attached'
             JOIN activity_log_lines stays ON stays.account_id = l.account_id AND stays.entry_id = gone.entry_id AND stays.sub_account_id = l.sub_account_id
              AND stays.record_kind = l.kind AND stays.record_id <> went.id AND stays.before ? 'attached' AND stays.after ->> 'deletedAt' IS NULL
            WHERE cardinality(went.way) < 20)
         SELECT id, way FROM went WHERE cardinality(way) > 0 ORDER BY cardinality(way) DESC LIMIT 1) kept ON true
      WHERE l.sub_account_id = $1 AND l.account_id = tenancy.account_id() AND l.source = $2 AND l.business_id = $3";

fn ids_in(list: Option<String>) -> Vec<String> {
    list.iter().flat_map(|list| list.split(',')).filter(|id| !id.is_empty()).map(str::to_owned).collect()
}

const MERGED_INTO: &str = "WITH RECURSIVE went (id, step) AS (
         SELECT $3::uuid, 0
         UNION
         SELECT gone.record_id, went.step + 1 FROM went
           JOIN activity_log_lines stays ON stays.sub_account_id = $1 AND stays.account_id = tenancy.account_id() AND stays.record_kind = $2 AND stays.record_id = went.id AND stays.before ? 'attached'
           JOIN activity_log_lines gone ON gone.account_id = stays.account_id AND gone.entry_id = stays.entry_id AND gone.sub_account_id = $1
            AND gone.record_kind = $2 AND gone.record_id <> went.id AND gone.before ? 'attached'
           JOIN records r ON r.sub_account_id = $1 AND r.account_id = gone.account_id AND r.id = gone.record_id AND r.deleted_at IS NOT NULL
          WHERE went.step < 20 AND NOT EXISTS (SELECT 1 FROM activity_log_lines later WHERE later.sub_account_id = $1 AND later.account_id = gone.account_id
             AND later.record_kind = $2 AND later.record_id = gone.record_id AND later.version_after > gone.version_after))
       SELECT DISTINCT id::text AS id FROM went";

async fn merged_into(ctx: &Ctx, kind: &str, id: &str) -> Result<Vec<String>, Error> {
    Ok(rows(db_of(ctx)?, MERGED_INTO, &[Param::from(ctx.tenant.sub_account_id.clone()), Param::from(kind), Param::from(id)]).await?.iter().map(|r| r.string("id")).collect())
}

async fn links_of(ctx: &Ctx, api: &ApiImport, wanted: &[(String, String)]) -> Result<HashMap<String, Link>, Error> {
    let mut out = HashMap::new();
    if wanted.is_empty() {
        return Ok(out);
    }
    let kinds: Vec<&str> = wanted.iter().map(|(kind, _)| kind.as_str()).collect();
    let ids: Vec<&str> = wanted.iter().map(|(_, id)| id.as_str()).collect();
    let found = rows(
        db_of(ctx)?,
        LINKS_OF,
        &[Param::from(ctx.tenant.sub_account_id.clone()), Param::from(api.source_name.as_str()), Param::from(api.business_id()), Param::array(&kinds), Param::array(&ids)],
    )
    .await?;
    for r in &found {
        out.insert(format!("{}:{}", r.string("kind"), r.string("source_id")), Link { target_id: r.string("target_id"), merged: ids_in(r.str("merged")), made_by: r.str("made_by"), shared: r.bool("shared").unwrap_or(false), parted: r.bool("parted").unwrap_or(false) });
    }
    Ok(out)
}

fn written_from(item: &Value) -> Vec<String> {
    let theirs = field(item, if item["direction"] == "inbound" { "from" } else { "to" });
    theirs.as_array().unwrap_or(&vec![theirs.clone()]).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

const HOLDERS: &str = "SELECT v.value, v.contact_id::text AS id FROM contact_values v JOIN records r ON r.sub_account_id = v.sub_account_id AND r.account_id = v.account_id AND r.id = v.contact_id AND r.deleted_at IS NULL
      WHERE v.sub_account_id = $1 AND v.account_id = tenancy.account_id() AND v.kind IN ('email', 'phone') AND v.value = ANY ($2::text[])";

async fn holders_of(ctx: &Ctx, items: &[Value]) -> Result<Vec<(String, String)>, Error> {
    let raw: Vec<String> = items.iter().flat_map(written_from).collect();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let country = phone_country(db_of(ctx)?, &place_of(&ctx.tenant)?).await?;
    let kept: Vec<String> = raw.iter().map(|address| normalise_phone(address, Some(&country)).unwrap_or_else(|| to_lower(address))).collect();
    let found = rows(db_of(ctx)?, HOLDERS, &[Param::from(ctx.tenant.sub_account_id.clone()), Param::array(&kept)]).await?;
    Ok(raw.iter().zip(&kept).flat_map(|(address, kept)| found.iter().filter(move |r| r.string("value") == *kept).map(move |r| (address.clone(), r.string("id")))).collect())
}

const KEEP_LINK: &str = "INSERT INTO platform_import_links (sub_account_id, account_id, source, business_id, kind, source_id, target_id, made_by, last_import)
     VALUES ($1, tenancy.account_id(), $2, $3, $4, $5, $6, $7, $8)
     ON CONFLICT (sub_account_id, account_id, source, business_id, kind, source_id) DO UPDATE
       SET target_id = EXCLUDED.target_id, last_import = EXCLUDED.last_import,
           made_by = coalesce(EXCLUDED.made_by, CASE WHEN platform_import_links.target_id = EXCLUDED.target_id THEN platform_import_links.made_by END)";

async fn keep_link(ctx: &Ctx, api: &ApiImport, import_id: &str, kind: &str, source_id: &str, target_id: &str, made: bool) -> Result<(), Error> {
    db_of(ctx)?
        .query(
            KEEP_LINK,
            &[
                Param::from(ctx.tenant.sub_account_id.clone()),
                Param::from(api.source_name.as_str()),
                Param::from(api.business_id()),
                Param::from(kind),
                Param::from(slice(source_id, 0, Some(300))),
                Param::from(target_id),
                if made { Param::from(import_id) } else { Param::Null },
                Param::from(import_id),
            ],
        )
        .await?;
    Ok(())
}

enum Fail {
    Refused(ToolError),
    Skip(&'static str),
    Other(Error),
}

impl From<Error> for Fail {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

impl Fail {
    fn message(&self) -> String {
        match self {
            Self::Refused(error) => why_refused(error),
            Self::Skip(message) => (*message).to_owned(),
            Self::Other(error) => error.to_string(),
        }
    }
}

struct Run<'a> {
    ctx: &'a Ctx,
    import_id: String,
    api: ApiImport,
    title: &'static str,
    links: HashMap<String, Link>,
    holders: Vec<(String, String)>,
    label: Option<Option<Value>>,
    done_status: Option<Option<String>>,
    field_keys: Option<HashMap<String, String>>,
    country: Option<Option<String>>,
    zone: Option<String>,
}

impl Run<'_> {
    fn note(&mut self, text: String) {
        note_on(&mut self.api.notes, text);
    }

    fn left_out(&mut self, kind: &str, name: String, why: &str) {
        let all = &mut self.api.left_out;
        if let Some(same) = all.iter_mut().find(|l| l.kind == kind && l.name == name) {
            same.count += 1;
        } else if all.len() < MAX_LEFT_OUT {
            all.push(LeftOut { kind: kind.to_owned(), name, count: 1, why: slice(why, 0, Some(500)) });
        }
    }

    fn keeps(&mut self, what: &str, here: &Here) {
        if here.keeps && here.shared {
            self.note(format!("Some of the {} here are several there: each keeps what it has, and gets from the others only what it lacks.", if what == "Company" { "Companies" } else { "Contacts" }));
        } else if here.keeps {
            let n = self.api.kept_here.get(what).and_then(Value::as_i64).unwrap_or(0);
            self.api.kept_here.insert(what.into(), json!(n + 1));
        }
    }

    fn linked(&self, kind: &str, source_id: Option<&Value>) -> Option<Link> {
        if matches!(source_id, Some(Value::Null)) {
            return None;
        }
        self.links.get(&format!("{kind}:{}", js_text(source_id))).cloned()
    }

    fn field_name(&self, key: &str) -> String {
        let named = self.api.plan.fields.values().find(|f| f.get("key").and_then(Value::as_str) == Some(key));
        named.and_then(|f| f.get("name")).and_then(Value::as_str).unwrap_or(key).to_owned()
    }

    fn owner(&self, source_user_id: Option<&Value>) -> Option<String> {
        if matches!(source_user_id, Some(Value::Null)) {
            return None;
        }
        self.api.plan.users.get(&js_text(source_user_id)).and_then(Value::as_str).map(str::to_owned)
    }

    async fn keep(&self, kind: &str, source_id: &str, target_id: &str, made: bool) -> Result<(), Error> {
        let brought = self.links.get(&format!("{kind}:{source_id}")).filter(|link| link.target_id == target_id).and_then(|link| link.merged.first());
        let target_id = brought.map_or(target_id, String::as_str);
        keep_link(self.ctx, &self.api, &self.import_id, kind, source_id, target_id, made).await
    }
}

async fn call(ctx: &Ctx, name: &str, input: Value, key: &str) -> Result<Value, Fail> {
    match ctx.tools().call_with(name, input, nested(key)).await? {
        CallResult::Ok { data, .. } => Ok(data_of(data)),
        CallResult::Err(error) => Err(Fail::Refused(error)),
    }
}

async fn lenient(run: &mut Run<'_>, name: &str, mut input: Map<String, Value>, key: &str, what: &str) -> Result<Value, Fail> {
    let mut tries = 0;
    loop {
        let key = if tries == 0 { key.to_owned() } else { format!("{key}-again-{tries}") };
        let error = match call(run.ctx, name, Value::Object(input.clone()), &key).await {
            Err(Fail::Refused(error)) if error.code == ErrorCode::InvalidInput => error,
            other => return other,
        };
        let mut dropped = false;
        for f in error.fields.iter().flatten() {
            let mut path = f.path.split('.');
            let first = path.next().unwrap_or_default();
            let Some((_, label)) = LEAVABLE.iter().find(|(leavable, _)| *leavable == first) else { continue };
            let label = match (first, input.get_mut(first), path.next()) {
                ("fields", Some(Value::Object(fields)), Some(field)) => fields.remove(field).map(|_| run.field_name(field)),
                _ => input.remove(first).map(|_| (*label).to_owned()),
            };
            if let Some(label) = label {
                run.left_out(what, label, &f.message);
                dropped = true;
            }
        }
        if !dropped {
            return Err(Fail::Refused(error));
        }
        tries += 1;
    }
}

fn id_of(data: &Value) -> Result<String, Fail> {
    data.get("id").and_then(Value::as_str).map(str::to_owned).ok_or(Fail::Skip("The module answered no id for it."))
}

const ERASED: &str = "It was erased here, so it was not brought again.";
const ERASURES: &str = "SELECT 1 AS erased FROM contact_erasures WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND contact_id = $2::uuid";

async fn erased(run: &Run<'_>, link: &Link) -> Result<bool, Error> {
    Ok(!rows(db_of(run.ctx)?, ERASURES, &[Param::from(run.ctx.tenant.sub_account_id.clone()), Param::from(link.brought())]).await?.is_empty())
}

const GONE: Fail = Fail::Skip("It was deleted or merged here, so it was not made again.");

const LAST_WRITERS: &str = "SELECT name, bool_and(imported) AS imported FROM (SELECT DISTINCT ON (l.record_id, v.name) v.name, e.principal_kind = 'import' AS imported
       FROM activity_log_lines l
       JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
      CROSS JOIN LATERAL (SELECT coalesce(l.before, '{}') AS before, coalesce(l.after, '{}') AS after) s
      CROSS JOIN LATERAL (
        SELECT k AS name, s.before -> k AS was, s.after -> k AS now FROM jsonb_object_keys(s.before || s.after) k
        UNION ALL
        SELECT 'fields.' || k, s.before -> 'fields' -> k, s.after -> 'fields' -> k FROM jsonb_object_keys(coalesce(nullif(s.before -> 'fields', 'null'), '{}') || coalesce(nullif(s.after -> 'fields', 'null'), '{}')) k
        UNION ALL
        SELECT 'made', NULL, 'true' WHERE l.before IS NULL) v
      WHERE l.sub_account_id = $1 AND l.account_id = tenancy.account_id() AND l.record_kind = $2 AND l.record_id = ANY ($3::uuid[])
        AND v.was IS DISTINCT FROM v.now AND NOT (l.before IS NULL AND v.now IN ('null'::jsonb, '\"\"'::jsonb, '[]'::jsonb, '{}'::jsonb))
      ORDER BY l.record_id, v.name, l.version_after DESC, e.at DESC) last GROUP BY name";

const TAGS_HAD: &str = "WITH had AS (
        SELECT DISTINCT t.id::uuid AS id FROM activity_log_lines l
         CROSS JOIN LATERAL jsonb_array_elements_text(coalesce(nullif(l.before -> 'tagIds', 'null'), '[]') || coalesce(nullif(l.after -> 'tagIds', 'null'), '[]')) t(id)
         WHERE l.sub_account_id = $1 AND l.account_id = tenancy.account_id() AND l.record_id = ANY ($2::uuid[]))
      SELECT t.name FROM had JOIN tags t ON t.sub_account_id = $1 AND t.account_id = tenancy.account_id() AND t.id = had.id
      UNION
      SELECT n.name FROM had
        JOIN activity_log_lines l ON l.sub_account_id = $1 AND l.account_id = tenancy.account_id() AND l.record_kind = 'tag' AND l.record_id = had.id
       CROSS JOIN LATERAL (VALUES (l.before ->> 'name'), (l.after ->> 'name')) n(name)
       WHERE n.name IS NOT NULL";

struct Here {
    id: String,
    ids: Vec<String>,
    now: Value,
    imported: HashMap<String, bool>,
    keeps: bool,
    shared: bool,
}

fn empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => js_trim(text).is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(parts) => parts.values().all(empty),
        _ => false,
    }
}

fn same(now: &Value, given: &Value) -> bool {
    match (now, given) {
        (Value::Object(now), Value::Object(given)) => given.iter().all(|(key, value)| same(now.get(key).unwrap_or(&Value::Null), value)),
        (Value::Array(now), Value::Array(given)) => now.len() == given.len() && now.iter().zip(given).all(|(now, given)| same(now, given)),
        (Value::Number(now), Value::Number(given)) => now.as_f64() == given.as_f64(),
        (Value::String(now), Value::String(given)) => js_trim(now) == js_trim(given),
        _ => now == given || (empty(now) && empty(given)),
    }
}

impl Here {
    fn has(&self, name: &str, value: &Value) -> bool {
        let now = match name.strip_prefix("fields.") {
            Some(key) => self.now.get("fields").and_then(|fields| fields.get(key)),
            None => self.now.get(name),
        };
        same(now.unwrap_or(&Value::Null), value)
    }

    fn takes(&mut self, name: &str, value: &Value) -> bool {
        if self.has(name, value) {
            return false;
        }
        let takes = self.imported.get(name).copied().filter(|by_import| !(*by_import && self.shared)).unwrap_or_else(|| self.has(name, &Value::Null));
        self.keeps |= !takes;
        takes
    }
}

async fn here_now(run: &mut Run<'_>, id: &str, merged: &[String], key: &str, what: &str) -> Result<Option<Here>, Fail> {
    let (kind, get) = match what {
        "Contact" => ("contact", "contacts.get"),
        "Company" => ("company", "companies.get"),
        "Opportunity" => ("opportunity", "opportunities.get"),
        "Task" => ("task", "tasks.get"),
        _ => ("note", "records.notes.get"),
    };
    let now = match call(run.ctx, get, json!({ "id": id }), &format!("{key}-here")).await {
        Err(Fail::Refused(error)) if error.code == ErrorCode::NotFound => return Ok(None),
        now => now?,
    };
    let db = db_of(run.ctx)?;
    if run.field_keys.is_none() {
        let place = place_of(&run.ctx.tenant).map_err(Error::from)?;
        run.field_keys = Some(load_fields(db, &place, None, LoadFields::default()).await?.into_iter().map(|def| (def.id, def.key)).collect());
    }
    let keys = run.field_keys.as_ref();
    let ids: Vec<String> = merged.iter().cloned().chain([id.to_owned()]).collect();
    let written = rows(db, LAST_WRITERS, &[Param::from(run.ctx.tenant.sub_account_id.clone()), Param::from(kind), Param::array(&ids)]).await?;
    let imported = written.iter().map(|row| {
        let name = match row.string("name") {
            name if name == "amountMicros" => "value".to_owned(),
            name => name.strip_prefix("fields.").and_then(|id| keys?.get(id)).map_or_else(|| name.clone(), |key| format!("fields.{key}")),
        };
        (name, row.bool("imported").unwrap_or(false))
    });
    Ok(Some(Here { id: id.to_owned(), ids, now, imported: imported.collect(), keeps: false, shared: false }))
}

async fn refresh(run: &mut Run<'_>, here: &mut Here, name: &str, mut input: Map<String, Value>, key: &str, what: &str) -> Result<(), Fail> {
    if let Some(Value::Object(fields)) = input.get_mut("fields") {
        fields.retain(|field, value| here.takes(&format!("fields.{field}"), value));
    }
    input.retain(|name, value| if name == "fields" { !empty(value) } else { here.takes(name, value) });
    if input.is_empty() {
        return Ok(());
    }
    input.insert("id".into(), json!(here.id));
    here.now = lenient(run, name, input, key, what).await?;
    Ok(())
}

async fn updated(run: &mut Run<'_>, link: Option<&Link>, name: &str, input: Map<String, Value>, key: &str, what: &str) -> Result<Option<Here>, Fail> {
    let Some(link) = link else { return Ok(None) };
    let Some(mut here) = here_now(run, &link.target_id, &link.merged, key, what).await? else { return Err(GONE) };
    here.shared = link.shared;
    refresh(run, &mut here, name, input, key, what).await?;
    Ok(Some(here))
}

async fn give_owner(run: &mut Run<'_>, here: &mut Here, owner: Option<&Value>, key: &str, what: &str) -> Result<(), Fail> {
    let Some(owner) = run.owner(owner).map(Value::String) else { return Ok(()) };
    if !here.has("ownerId", &Value::Null) || !here.takes("ownerId", &owner) {
        return Ok(());
    }
    let (tool, input) =
        if what == "Opportunity" { ("opportunities.update", json!({ "id": here.id, "ownerId": owner })) } else { ("records.owner.set", json!({ "recordId": here.id, "ownerId": owner })) };
    match call(run.ctx, tool, input, &format!("{key}-owner")).await {
        Err(Fail::Refused(error)) => run.left_out(what, "Owner".to_owned(), &error.message),
        given => given.map(|_| ())?,
    }
    Ok(())
}

fn is_date_prefix(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() >= 10 && b[..4].iter().all(u8::is_ascii_digit) && b[4] == b'-' && b[5..7].iter().all(u8::is_ascii_digit) && b[7] == b'-' && b[8..10].iter().all(u8::is_ascii_digit)
}

fn field_value(kind: &str, raw: &Value) -> Option<Value> {
    let text = |v: &Value| -> String {
        match v {
            Value::String(s) => js_trim(s).to_owned(),
            Value::Number(_) | Value::Bool(_) => z::value_string(v),
            Value::Null => String::new(),
            Value::Object(parts) => parts.values().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
            Value::Array(_) => stringify(v),
        }
    };
    let items: Vec<String> = match raw {
        Value::Array(values) => values.iter().map(text).collect(),
        other => vec![text(other)],
    }
    .into_iter()
    .filter(|v| !v.is_empty())
    .collect();
    let first = items.first()?;
    Some(match kind {
        "number" | "money" => raw.as_f64().map_or_else(|| json!(first), z::number_value),
        "checkbox" => match to_lower(first).as_str() {
            "true" | "yes" | "1" | "on" | "checked" => json!(true),
            "false" | "no" | "0" | "off" | "unchecked" => json!(false),
            _ => json!(first),
        },
        "date" | "datetime" => {
            if kind == "date" && is_date_prefix(first) {
                return Some(json!(first[..10]));
            }
            let at = if first.len() >= 10 && first.bytes().all(|b| b.is_ascii_digit()) { Some(js_number(first)) } else { date_parse(first).map(|ms| ms as f64) };
            json!(at.and_then(|at| js_iso(at).ok()).map_or_else(|| first.clone(), |iso| if kind == "date" { slice(&iso, 0, Some(10)) } else if date_read(first).is_some_and(|(_, zoned)| !zoned) { iso.trim_end_matches('Z').to_owned() } else { iso }))
        }
        "multiple-choice" if raw.is_array() => json!(items),
        "single-choice" | "multiple-choice" => json!(first),
        "link" if !first.contains("://") => json!(format!("https://{first}")),
        _ => json!(written(&items.join(", ")).unwrap_or_else(|_| items.join(", "))),
    })
}

fn fields_of(run: &mut Run<'_>, values: Option<&Value>, object: &str) -> Option<Value> {
    let mut out = Map::new();
    if let Some(Value::Object(values)) = values {
        for source_id in js_keys(values) {
            let Some(target) = run.api.plan.fields.get(source_id).filter(|t| truthy(t)).cloned() else { continue };
            if target.get("object").and_then(Value::as_str) != Some(object) {
                continue;
            }
            if present(&target, "key").is_none() {
                let what = if object == "opportunity" { "Opportunity" } else if object == "company" { "Company" } else { "Contact" };
                run.left_out(what, js_text(target.get("name")), &format!("A {} field of this type has no match here.", run.title));
                continue;
            }
            if let Some(value) = field_value(target.get("type").and_then(Value::as_str).unwrap_or_default(), &values[source_id]) {
                out.insert(js_text(target.get("key")), value);
            }
        }
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

async fn address_of(run: &mut Run<'_>, a: Option<&Value>) -> Result<Option<Value>, Fail> {
    let Some(a) = a.filter(|a| !a.is_null()) else { return Ok(None) };
    let Some(line) = present(a, "line1") else {
        if present(a, "region").or(present(a, "postalCode")).is_some() {
            run.left_out("Contact", "Address".to_owned(), "It has no street.");
        }
        return Ok(None);
    };
    if run.country.is_none() {
        run.country = Some(place_country(db_of(run.ctx)?, &place_of(&run.ctx.tenant).map_err(Error::from)?).await?);
    }
    let Some(country) = present(a, "country").or_else(|| run.country.clone().flatten().map(Value::String)) else {
        run.left_out("Contact", "Address".to_owned(), "It names no country, and none is set in Business profile.");
        return Ok(None);
    };
    Ok(Some(json!({ "lines": [line], "city": present(a, "city").unwrap_or_else(|| json!("")), "region": field(a, "region"), "postalCode": field(a, "postalCode"), "country": country })))
}

async fn closed_on(run: &mut Run<'_>, o: &Value) -> Result<Option<Value>, Fail> {
    let at = o.get("closedAt").and_then(Value::as_str).and_then(date_parse);
    let Some(at) = at.filter(|_| matches!(o.get("status").and_then(Value::as_str), Some("won" | "lost"))) else { return Ok(None) };
    if run.zone.is_none() {
        run.zone = Some(place_zone(db_of(run.ctx)?, &place_of(&run.ctx.tenant).map_err(Error::from)?).await?);
    }
    Ok(run.zone.as_deref().map(|zone| json!(date_of(at, zone).into_string())))
}

const STANDS_FOR: &str = "SELECT 1 AS taken FROM platform_import_links
      WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND source = $2 AND business_id = $3 AND kind = 'company' AND target_id = ANY ($4::text[]) LIMIT 1";

async fn company_with(run: &mut Run<'_>, domain: &Value, key: &str) -> Result<Option<Here>, Fail> {
    let found = call(run.ctx, "companies.list", json!({ "filter": { "field": "domain", "op": "is", "value": domain }, "limit": 1 }), &format!("{key}-find")).await?;
    let Some(held) = list_of(found.get("companies")).first().map(|first| js_text(first.get("id"))) else { return Ok(None) };
    let who = [Param::from(run.ctx.tenant.sub_account_id.clone()), Param::from(run.api.source_name.as_str()), Param::from(run.api.business_id()), Param::array(&merged_into(run.ctx, "company", &held).await?)];
    if !rows(db_of(run.ctx)?, STANDS_FOR, &who).await?.is_empty() {
        return Ok(None);
    }
    Ok(here_now(run, &held, &[], key, "Company").await?.map(|here| Here { shared: true, ..here }))
}

async fn write_company(run: &mut Run<'_>, c: &Value) -> Result<&'static str, Fail> {
    let cid = js_text(c.get("id"));
    let address = c.get("address").filter(|a| truthy(a));
    let fields = fields_of(run, c.get("fields"), "company");
    let values = defined(vec![
        ("name", c.get("name").cloned()),
        ("domain", present(c, "domain")),
        ("phone", present(c, "phone")),
        ("email", present(c, "email")),
        ("city", address.and_then(|a| present(a, "city"))),
        (
            "address",
            address.filter(|a| !matches!(a.get("line1"), Some(Value::Null))).map(|a| {
                Value::Object(defined(vec![
                    ("lines", Some(json!([field(a, "line1")]))),
                    ("region", a.get("region").cloned()),
                    ("postalCode", a.get("postalCode").cloned()),
                    ("country", a.get("country").cloned()),
                ]))
            }),
        ),
        ("fields", fields),
    ]);
    let link = run.linked("company", c.get("id"));
    let mut here = updated(run, link.as_ref(), "companies.update", values.clone(), &format!("company-{cid}"), "Company").await?;
    if here.is_none()
        && let Some(domain) = present(c, "domain")
    {
        here = company_with(run, &domain, &format!("company-{cid}-matched")).await?;
        if let Some(here) = &mut here {
            refresh(run, here, "companies.update", values.clone(), &format!("company-{cid}-matched"), "Company").await?;
        }
    }
    if let Some(mut here) = here {
        give_owner(run, &mut here, c.get("ownerId"), &format!("company-{cid}"), "Company").await?;
        if link.is_some() {
            run.keeps("Company", &here);
        }
        run.keep("company", &cid, &here.id, false).await?;
        run.links.insert(format!("company:{cid}"), Link { target_id: here.id, ..Link::default() });
        return Ok("updated");
    }
    let mut input = values;
    input.extend(defined(vec![("ownerId", run.owner(c.get("ownerId")).map(Value::String))]));
    let made = lenient(run, "companies.create", input, &format!("company-{cid}-new"), "Company").await?;
    let id = id_of(&made)?;
    run.keep("company", &cid, &id, true).await?;
    let made_by = Some(run.import_id.clone());
    run.links.insert(format!("company:{cid}"), Link { target_id: id, made_by, ..Link::default() });
    Ok("made")
}

async fn contact_holding(run: &mut Run<'_>, c: &Value, cid: &str) -> Result<Option<String>, Fail> {
    let mut any = Vec::new();
    if let Some(email) = c.get("email").filter(|e| truthy(e)) {
        any.push(json!({ "field": "email", "op": "is", "value": to_lower(email.as_str().unwrap_or_default()) }));
    }
    if let Some(phone) = c.get("phone").filter(|p| truthy(p)) {
        any.push(json!({ "field": "phone", "op": "is", "value": phone }));
    }
    if any.is_empty() {
        return Ok(None);
    }
    let listed = call(run.ctx, "contacts.list", json!({ "filter": { "any": any }, "limit": 20, "count": false }), &format!("contact-{cid}-find")).await?;
    let holders = list_of(listed.get("contacts"));
    let digits = |v: Option<&Value>| js_text(v).chars().filter(char::is_ascii_digit).collect::<String>();
    let phone = digits(present(c, "phone").as_ref());
    let phone = phone.trim_start_matches('0');
    let email = lower(c.get("email"));
    let theirs = holders.iter().find(|h| h.get("email").is_some_and(truthy) && lower(h.get("email")) == email);
    let name_of = |of: &Value| ["firstName", "lastName"].iter().filter_map(|part| of.get(*part).and_then(Value::as_str)).collect::<Vec<_>>().join(" ");
    let named: Vec<(String, String)> = holders.iter().map(|h| (js_text(h.get("id")), name_of(h))).collect();
    if let Some(held) = theirs.map(|h| js_text(h.get("id"))).or_else(|| person_named(&name_of(c), &named).cloned()) {
        return Ok(Some(held));
    }
    for id in holders.iter().filter_map(|h| h.get("id").and_then(Value::as_str)) {
        let key = format!("contact-{cid}-of-{id}");
        let Some(here) = here_now(run, id, &[], &key, "Contact").await? else { continue };
        for (more, name) in [("emails", "A second email"), ("phones", "A second phone")] {
            let held = list_of(here.now.get(more));
            let theirs = |h: &&Value| !h.get("primary").is_some_and(truthy) && if more == "emails" { lower(h.get("value")) == email } else { !phone.is_empty() && digits(h.get("value")).ends_with(phone) };
            let by_import = here.imported.get(more).copied().unwrap_or_else(|| run.links.values().any(|link| link.target_id == id && link.made_by.as_deref() == Some(&run.import_id)));
            if !by_import || !held.iter().any(|h| theirs(&h)) {
                continue;
            }
            let rest: Vec<Value> = held.iter().filter(|h| !theirs(h)).map(listed_address).collect();
            call(run.ctx, "contacts.update", json!({ "id": id, more: rest }), &format!("{key}-{more}")).await?;
            run.left_out("Contact", name.to_owned(), ANOTHERS);
        }
    }
    Ok(None)
}

const LINKED_TO: &str = "SELECT l.id, r.id AS company, coalesce((SELECT bool_and(e.principal_kind = 'import') FROM activity_log_lines x JOIN activity_log e ON e.account_id = x.account_id AND e.id = x.entry_id
             WHERE x.sub_account_id = l.sub_account_id AND x.account_id = l.account_id AND x.record_kind = 'link' AND x.record_id = l.id), false)
          AND EXISTS (SELECT 1 FROM platform_import_links p WHERE p.sub_account_id = l.sub_account_id AND p.account_id = l.account_id
             AND p.source = $3 AND p.business_id = $4 AND p.kind = 'company' AND p.target_id = r.id::text)
          AND 1 = (SELECT count(*) FROM platform_import_links p WHERE p.sub_account_id = l.sub_account_id AND p.account_id = l.account_id AND p.kind = 'contact' AND p.target_id = ANY ($5::text[]))
          AND NOT EXISTS (SELECT 1 FROM company_settings s JOIN companies f ON f.sub_account_id = s.sub_account_id AND f.account_id = s.account_id JOIN contacts c ON c.sub_account_id = s.sub_account_id AND c.account_id = s.account_id
             WHERE s.sub_account_id = l.sub_account_id AND s.account_id = l.account_id AND s.auto_link AND f.id = r.id AND c.id = $2::uuid AND f.domain = split_part(lower(c.email), '@', 2)) AS ours
       FROM record_links l
       JOIN records r ON r.sub_account_id = l.sub_account_id AND r.account_id = l.account_id AND r.kind = 'company' AND r.id IN (l.from_id, l.to_id)
      WHERE l.sub_account_id = $1 AND l.account_id = tenancy.account_id() AND l.deleted_at IS NULL AND (l.from_id = $2::uuid OR l.to_id = $2::uuid)";

const MAY_LINK: &str = "SELECT 1 AS may FROM records r WHERE r.sub_account_id = $1 AND r.account_id = tenancy.account_id() AND r.id = $3::uuid AND r.deleted_at IS NULL
        AND NOT EXISTS (SELECT 1 FROM record_links l
          LEFT JOIN LATERAL (SELECT e.principal_kind FROM activity_log_lines x JOIN activity_log e ON e.account_id = x.account_id AND e.id = x.entry_id
             WHERE x.sub_account_id = l.sub_account_id AND x.account_id = l.account_id AND x.record_kind = 'link' AND x.record_id = l.id ORDER BY x.version_after DESC LIMIT 1) last ON true
          WHERE l.sub_account_id = r.sub_account_id AND l.account_id = r.account_id AND l.deleted_at IS NOT NULL
            AND ((l.from_id = $2::uuid AND l.to_id = r.id) OR (l.to_id = $2::uuid AND l.from_id = r.id)) AND last.principal_kind IS DISTINCT FROM 'import')";

async fn link_companies(run: &mut Run<'_>, contact_id: &str, is_new: bool, c: &Value, cid: &str) -> Result<(), Fail> {
    let there: Vec<String> = list_of(c.get("companyIds")).iter().filter_map(|id| run.linked("company", Some(id))).map(|company| company.target_id).collect();
    if there.is_empty() {
        return Ok(());
    }
    let here = || vec![Param::from(run.ctx.tenant.sub_account_id.clone()), Param::from(contact_id)];
    let (mut linked, mut left) = (Vec::new(), Vec::new());
    if !is_new {
        let of_source = vec![Param::from(run.api.source_name.as_str()), Param::from(run.api.business_id()), Param::array(&merged_into(run.ctx, "contact", contact_id).await?)];
        for link in rows(db_of(run.ctx)?, LINKED_TO, &[here(), of_source].concat()).await? {
            if link.bool("ours") == Some(true) && !there.contains(&link.string("company")) {
                left.push(link.string("id"));
            }
            linked.push(link.string("company"));
        }
    }
    let mut missing = Vec::new();
    for company in there {
        if linked.contains(&company) || missing.contains(&company) {
            continue;
        }
        if rows(db_of(run.ctx)?, MAY_LINK, &[here(), vec![Param::from(company.as_str())]].concat()).await?.is_empty() {
            left.clear();
        } else {
            missing.push(company);
        }
    }
    if missing.is_empty() && left.is_empty() {
        return Ok(());
    }
    if run.label.is_none() {
        let settings = call(run.ctx, "companies.settings.get", json!({}), "company-settings").await.unwrap_or_else(|_| json!({}));
        let listed = call(run.ctx, "records.link-labels.list", json!({}), "link-labels").await?;
        let labels: Vec<&Value> = list_of(listed.get("labels")).iter().filter(|l| company_contact(l)).collect();
        let chosen = settings.get("linkLabelId").filter(|id| !id.is_null());
        let label = labels.iter().find(|l| chosen.is_some() && l.get("id") == chosen).or_else(|| labels.iter().find(|l| l.get("automatic").is_some_and(truthy))).or(labels.first());
        run.label = Some(label.map(|l| (*l).clone()));
    }
    let Some(Some(label)) = run.label.clone() else {
        run.note("Contacts were not linked to their Companies: add a link label between Contacts and Companies, then start the import again.".to_owned());
        return Ok(());
    };
    let many = |kind: &str| label.get(if label.get("fromKind").and_then(Value::as_str) == Some(kind) { "fromMany" } else { "toMany" }).is_some_and(truthy);
    if !many("contact") && many("company") && !missing.is_empty() {
        unlink(run, cid, std::mem::take(&mut left)).await?;
    }
    for company in missing {
        match call(run.ctx, "records.links.add", json!({ "fromId": contact_id, "toId": company, "labelId": label.get("id") }), &format!("contact-{cid}-company-{company}")).await {
            Ok(_) => {}
            Err(Fail::Refused(error)) => {
                run.left_out("Contact", "Company".to_owned(), &error.fields.iter().flatten().next().map_or(error.message.clone(), |f| f.message.clone()));
                left.clear();
            }
            Err(other) => return Err(other),
        }
    }
    unlink(run, cid, left).await
}

async fn unlink(run: &Run<'_>, cid: &str, links: Vec<String>) -> Result<(), Fail> {
    for id in links {
        call(run.ctx, "records.links.remove", json!({ "id": id }), &format!("contact-{cid}-company-left-{id}")).await?;
    }
    Ok(())
}

fn dnd_channels(item: &Value) -> Vec<String> {
    let dnd = item.get("dnd");
    if dnd.and_then(|d| d.get("all")).is_some_and(truthy) {
        return vec!["all".to_owned()];
    }
    list_of(dnd.and_then(|d| d.get("channels"))).iter().map(z::value_string).collect()
}

fn dnd_groups(channel: &str) -> Vec<&str> {
    match channel {
        "all" => vec!["sms", "email", "calls", "whatsapp", "social"],
        "call" => vec!["calls"],
        "sms" | "email" | "whatsapp" => vec![channel],
        _ => vec!["social"],
    }
}

async fn keep_opt_outs(run: &mut Run<'_>, c: &Value, cid: &str, contact_id: Option<&str>, is_new: bool) -> Result<(), Fail> {
    let stops: Vec<String> = dnd_channels(c).into_iter().filter(|stop| is_new || !run.links.contains_key(&format!("consent:{cid}:{stop}"))).collect();
    if stops.is_empty() {
        return Ok(());
    }
    let here = match contact_id {
        Some(id) => call(run.ctx, "contacts.get", json!({ "id": id }), &format!("contact-{cid}-dnd")).await?,
        None => Value::Null,
    };
    let held = |one: &str, more: &str, address: &Value| here.get(one) == Some(address) || list_of(here.get(more)).iter().any(|v| v.get("value") == Some(address));
    let elsewhere = |one: &str, more: &str| -> Vec<Value> { addresses_of(c, one, more).iter().filter_map(|a| present(a, "value")).filter(|a| !held(one, more, a)).collect() };
    let (emails, phones) = (elsewhere("email", "emails"), elsewhere("phone", "phones"));
    for stop in stops {
        let (channel, purpose) = stop.split_once(':').map_or((&*stop, None), |(channel, purpose)| (channel, Some(purpose)));
        let mut kept = None;
        let mut refused = None;
        let mut whose: Vec<(&str, Value)> = contact_id.map(|id| ("contactId", json!(id))).into_iter().collect();
        if matches!(channel, "all" | "email") {
            whose.extend(emails.iter().map(|e| ("destination", json!({ "email": e }))));
        }
        if matches!(channel, "all" | "sms" | "call" | "whatsapp") {
            whose.extend(phones.iter().map(|p| ("destination", json!({ "phone": p }))));
        }
        for (i, (whose, who)) in whose.into_iter().enumerate() {
            let mut input = defined(vec![("channel", (channel != "all").then(|| json!(channel))), ("purpose", purpose.map(|p| json!(p)))]);
            input.insert(whose.into(), who);
            input.insert("method".into(), json!("import"));
            input.insert("note".into(), json!(format!("Do Not Disturb in {}, brought by an import", run.title)));
            match call(run.ctx, "consent.withdraw", Value::Object(input), &format!("contact-{cid}-dnd-{stop}-{i}")).await {
                Ok(done) => kept = Some(done.get("entry").and_then(|e| e.get("id")).and_then(Value::as_str).unwrap_or_default().to_owned()),
                Err(Fail::Refused(error)) => refused = Some(error),
                Err(other) => return Err(other),
            }
        }
        if let (None, None, Some(id)) = (&kept, purpose, contact_id) {
            match call(run.ctx, "contacts.dnd.set", json!({ "id": id, "channels": dnd_groups(channel), "on": true }), &format!("contact-{cid}-dnd-{stop}-here")).await {
                Ok(_) => kept = Some(id.to_owned()),
                Err(Fail::Refused(error)) => refused = Some(error),
                Err(other) => return Err(other),
            }
        }
        if let Some(entry) = kept {
            run.keep("consent", &format!("{cid}:{stop}"), &entry, false).await?;
            run.links.insert(format!("consent:{cid}:{stop}"), Link { target_id: entry, ..Link::default() });
        } else if let Some(error) = refused {
            run.note(format!("A Do Not Disturb {} recorded could not be kept: {}", run.title, error.message));
        }
    }
    Ok(())
}

fn addresses_of(c: &Value, one: &str, more: &str) -> Vec<Value> {
    let first = present(c, one).map(|value| json!({ "value": value }));
    let shown = |a: Value| match a.get("value") {
        Some(Value::String(email)) if one == "email" => json!({ "value": to_lower(js_trim(email)) }),
        _ => a,
    };
    first.into_iter().chain(list_of(c.get(more)).iter().cloned()).map(shown).collect()
}

const ANOTHERS: &str = "It is another Contact's.";

fn listed_address(held: &Value) -> Value {
    json!({ "value": field(held, "value"), "label": field(held, "label"), "primary": held.get("primary").is_some_and(truthy) })
}

async fn add_addresses(run: &mut Run<'_>, c: &Value, here: &mut Here, key: &str) -> Result<(), Fail> {
    for (one, more, name) in [("email", "emails", "A second email"), ("phone", "phones", "A second phone")] {
        let mut held: Vec<Value> = list_of(here.now.get(more)).to_vec();
        for (i, address) in addresses_of(c, one, more).into_iter().enumerate() {
            if held.iter().any(|h| h.get("value") == address.get("value")) {
                continue;
            }
            if here.shared || here.imported.get(more) == Some(&false) {
                here.keeps = true;
                break;
            }
            let whose = json!({ "filter": { "field": one, "op": "is", "value": address.get("value") }, "limit": 2, "count": false });
            let whose = match call(run.ctx, "contacts.list", whose, &format!("{key}-{more}-{i}-whose")).await {
                Err(Fail::Refused(_)) => Value::Null,
                whose => whose?,
            };
            if list_of(whose.get("contacts")).iter().any(|h| h.get("id").and_then(Value::as_str) != Some(&here.id)) {
                run.left_out("Contact", name.to_owned(), ANOTHERS);
                continue;
            }
            let list: Vec<Value> = held.iter().map(listed_address).chain([address]).collect();
            match call(run.ctx, "contacts.update", json!({ "id": here.id, more: list }), &format!("{key}-{more}-{i}")).await {
                Ok(saved) => held = list_of(saved.get(more)).to_vec(),
                Err(Fail::Refused(error)) => {
                    let why = error.fields.iter().flatten().next().map_or(&error.message, |f| &f.message);
                    run.left_out("Contact", name.to_owned(), why);
                }
                Err(other) => return Err(other),
            }
        }
    }
    Ok(())
}

async fn write_contact(run: &mut Run<'_>, c: &Value) -> Result<&'static str, Fail> {
    let cid = js_text(c.get("id"));
    let before = run.linked("contact", c.get("id")).map(|link| link.target_id);
    let brought = bring_contact(run, c, &cid).await;
    if !matches!(brought, Err(Fail::Other(_))) {
        let id = brought.as_ref().ok().map(|(id, _)| id.as_str());
        let is_new = id.is_some() && id != before.as_deref();
        keep_opt_outs(run, c, &cid, id, is_new).await?;
    }
    brought.map(|(_, outcome)| outcome)
}

async fn new_tags(run: &Run<'_>, here: &mut Here, tags: Vec<Value>) -> Result<Vec<Value>, Fail> {
    let names = |tags: &[Value]| tags.iter().map(|tag| lower(tag.get("name").or(Some(tag)))).collect::<HashSet<_>>();
    let on = names(list_of(here.now.get("tags")));
    let mut off: Vec<Value> = tags.into_iter().filter(|tag| !on.contains(&lower(Some(tag)))).collect();
    if off.is_empty() {
        return Ok(off);
    }
    let sought = off.len();
    if here.imported.contains_key("made") {
        let had = rows(db_of(run.ctx)?, TAGS_HAD, &[Param::from(run.ctx.tenant.sub_account_id.clone()), Param::array(&here.ids)]).await?;
        let had: HashSet<String> = had.iter().map(|row| to_lower(&row.string("name"))).collect();
        off.retain(|tag| !had.contains(&lower(Some(tag))));
    } else {
        off.clear();
    }
    here.keeps |= off.len() < sought;
    Ok(off)
}

async fn is_somebody_there(run: &Run<'_>, id: &str) -> Result<bool, Error> {
    let linked = "SELECT 1 AS linked FROM platform_import_links WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND kind = 'contact' AND target_id = ANY ($2::text[]) LIMIT 1";
    Ok(!rows(db_of(run.ctx)?, linked, &[Param::from(run.ctx.tenant.sub_account_id.clone()), Param::array(&merged_into(run.ctx, "contact", id).await?)]).await?.is_empty())
}

async fn bring_contact(run: &mut Run<'_>, c: &Value, cid: &str) -> Result<(String, &'static str), Fail> {
    let fields = fields_of(run, c.get("fields"), "contact");
    let address = address_of(run, c.get("address")).await?;
    let zone = present(c, "timeZone").map(|zone| js_text(Some(&zone)));
    let time_zone = zone.as_deref().filter(|zone| is_full_time_zone_name(zone)).and_then(time_zone_named);
    if let (Some(zone), None) = (&zone, time_zone) {
        run.left_out("Contact", "Time zone".to_owned(), &format!("\"{zone}\" is not a time zone."));
    }
    let own = defined(vec![
        ("firstName", present(c, "firstName")),
        ("lastName", present(c, "lastName")),
        ("companyName", present(c, "companyName")),
        ("city", c.get("address").and_then(|a| present(a, "city"))),
        ("address", address),
        ("dateOfBirth", present(c, "dateOfBirth")),
        ("timeZone", time_zone.map(|zone| json!(zone))),
        ("type", present(c, "type").filter(|kind| kind == "customer")),
        ("fields", fields),
    ]);
    let reach = defined(vec![("email", c.get("email").and_then(Value::as_str).map(|e| json!(to_lower(e)))), ("phone", present(c, "phone"))]);
    let link = run.linked("contact", c.get("id"));
    let mut outcome = "updated";
    let mut is_new = false;
    let mut here = match &link {
        Some(link) => here_now(run, &link.target_id, &link.merged, &format!("contact-{cid}"), "Contact").await?,
        None => None,
    };
    let mut update = own.clone();
    let mut shared = link.as_ref().is_some_and(|link| link.shared);
    let mut held = None;
    if here.is_none() {
        if let Some(link) = &link
            && erased(run, link).await?
        {
            return Err(Fail::Skip(ERASED));
        }
        held = contact_holding(run, c, cid).await?;
        if let Some(id) = &held
            && (link.is_some() || is_somebody_there(run, id).await?)
        {
            here = here_now(run, id, &[], &format!("contact-{cid}-merged"), "Contact").await?;
            shared = true;
        }
        if link.is_some() && here.is_none() {
            return Err(GONE);
        }
    } else if link.as_ref().and_then(|link| link.made_by.as_deref()).is_some_and(|m| !m.is_empty()) {
        update.extend(reach.clone());
    }
    if let Some(here) = &mut here {
        here.shared = shared;
        refresh(run, here, "contacts.update", update, &format!("contact-{cid}"), "Contact").await?;
    }
    let mut tags = list_of(c.get("tags")).to_vec();
    let id = match &mut here {
        Some(here) => {
            if link.is_some() {
                tags = new_tags(run, here, tags).await?;
            }
            give_owner(run, here, c.get("ownerId"), &format!("contact-{cid}"), "Contact").await?;
            add_addresses(run, c, here, &format!("contact-{cid}")).await?;
            run.keeps("Contact", here);
            run.keep("contact", cid, &here.id, false).await?;
            run.links.insert(format!("contact:{cid}"), Link { target_id: here.id.clone(), ..Link::default() });
            here.id.clone()
        }
        None => {
            let id = match held {
                Some(held) => {
                    let mut input = Map::new();
                    input.insert("id".into(), json!(held));
                    input.extend(own.clone());
                    let now = lenient(run, "contacts.update", input, &format!("contact-{cid}-matched"), "Contact").await?;
                    let mut here = Here { id: held.clone(), ids: Vec::new(), now, imported: HashMap::new(), keeps: false, shared: false };
                    give_owner(run, &mut here, c.get("ownerId"), &format!("contact-{cid}"), "Contact").await?;
                    add_addresses(run, c, &mut here, &format!("contact-{cid}")).await?;
                    run.keep("contact", cid, &held, false).await?;
                    held
                }
                None => {
                    let mut input = own.clone();
                    input.extend(reach.clone());
                    input.extend(defined(vec![
                        ("ownerId", run.owner(c.get("ownerId")).map(Value::String)),
                        ("source", Some(present(c, "source").unwrap_or_else(|| json!(format!("{} import", run.title))))),
                        ("tags", (!tags.is_empty()).then(|| Value::Array(tags.clone()))),
                        ("attribution", Some(json!({ "via": "import" }))),
                    ]));
                    let made = lenient(run, "contacts.create", input, &format!("contact-{cid}-new"), "Contact").await?;
                    let id = id_of(&made)?;
                    add_addresses(run, c, &mut Here { id: id.clone(), ids: Vec::new(), now: made, imported: HashMap::new(), keeps: false, shared: false }, &format!("contact-{cid}")).await?;
                    outcome = "made";
                    is_new = true;
                    run.keep("contact", cid, &id, true).await?;
                    id
                }
            };
            let made_by = if is_new { Some(run.import_id.clone()) } else { None };
            run.links.insert(format!("contact:{cid}"), Link { target_id: id.clone(), made_by, ..Link::default() });
            id
        }
    };
    if !is_new && !tags.is_empty() {
        call(run.ctx, "records.tags.add", json!({ "recordId": id, "tags": tags }), &format!("contact-{cid}-tags")).await?;
    }
    link_companies(run, &id, is_new, c, cid).await?;
    Ok((id, outcome))
}

async fn write_opportunity(run: &mut Run<'_>, o: &Value) -> Result<&'static str, Fail> {
    let oid = js_text(o.get("id"));
    let Some(pipeline) = run.api.plan.pipelines.get(&js_text(o.get("pipelineId"))).filter(|p| truthy(p)).cloned() else {
        return Err(Fail::Skip("Its pipeline was left out of the import."));
    };
    let Some(stage_id) = pipeline.get("stages").and_then(|s| s.get(js_text(o.get("stageId")))).cloned() else { return Err(Fail::Skip("Its stage has no stage here.")) };
    let contact_id = run.linked("contact", o.get("contactId")).map(|l| l.target_id);
    let company_id = run.linked("company", o.get("companyId")).map(|l| l.target_id);
    if contact_id.is_none() && company_id.is_none() {
        return Err(Fail::Skip("Neither its Contact nor its Company was brought."));
    }
    let value = match o.get("value") {
        Some(Value::Null) => None,
        given => Some(json!({ "amountMicros": z::number_value(js_round(given.and_then(Value::as_f64).unwrap_or(f64::NAN) * 100.0) * 10_000.0) })),
    };
    let fields = fields_of(run, o.get("fields"), "opportunity");
    let values = defined(vec![
        ("name", Some(json!(slice(o.get("name").and_then(Value::as_str).unwrap_or_default(), 0, Some(300))))),
        ("value", value),
        ("expectedCloseDate", present(o, "closeDate")),
        ("probability", present(o, "probability")),
        ("fields", fields),
    ]);
    let pipeline_id = field(&pipeline, "pipelineId");
    let status = field(o, "status");
    let lost_reason = present(o, "lostReason").filter(|_| status == "lost").map(|id| run.api.plan.lost_reasons.get(&js_text(Some(&id))).cloned().unwrap_or(id));
    let closed = defined(vec![("status", Some(status)), ("closedOn", closed_on(run, o).await?), ("lostReason", lost_reason)]);
    let link = run.linked("opportunity", o.get("id"));
    if let Some(mut here) = updated(run, link.as_ref(), "opportunities.update", values.clone(), &format!("opportunity-{oid}"), "Opportunity").await? {
        give_owner(run, &mut here, o.get("ownerId"), &format!("opportunity-{oid}"), "Opportunity").await?;
        if here.has("companyId", &Value::Null) {
            refresh(run, &mut here, "opportunities.update", defined(vec![("companyId", company_id.map(Value::String))]), &format!("opportunity-{oid}-company"), "Opportunity").await?;
        }
        let place = defined(vec![("pipelineId", Some(pipeline_id)), ("stageId", Some(stage_id))]);
        let mut all = place.iter().chain(&closed);
        let ours = all.clone().all(|(name, _)| here.imported.get(name).copied().unwrap_or_else(|| here.has(name, &Value::Null)));
        let there = all.all(|(name, value)| here.has(name, value));
        here.keeps |= !ours && !there;
        for (name, mut input) in [("opportunities.move", place), ("opportunities.status.set", closed)].into_iter().filter(|_| ours && !there) {
            input.insert("id".into(), json!(here.id));
            match lenient(run, name, input, &format!("opportunity-{oid}-{name}"), "Opportunity").await {
                Ok(_) => {}
                Err(Fail::Refused(error)) => run.note(format!("Some Opportunities brought before kept their stage or status here: {}", error.message)),
                Err(other) => return Err(other),
            }
        }
        run.keeps("Opportunity", &here);
        run.keep("opportunity", &oid, &here.id, false).await?;
        return Ok("updated");
    }
    let mut input = values;
    input.insert("pipelineId".into(), pipeline_id);
    input.insert("stageId".into(), stage_id);
    input.extend(closed);
    input.extend(defined(vec![
        ("ownerId", run.owner(o.get("ownerId")).map(Value::String)),
        ("contactId", contact_id.map(Value::String)),
        ("companyId", company_id.map(Value::String)),
        ("source", Some(present(o, "source").unwrap_or_else(|| json!(format!("{} import", run.title))))),
    ]));
    let made = lenient(run, "opportunities.create", input, &format!("opportunity-{oid}-new"), "Opportunity").await?;
    let id = id_of(&made)?;
    run.keep("opportunity", &oid, &id, true).await?;
    let made_by = Some(run.import_id.clone());
    run.links.insert(format!("opportunity:{oid}"), Link { target_id: id, made_by, ..Link::default() });
    Ok("made")
}

async fn write_appointment(run: &mut Run<'_>, a: &Value) -> Result<&'static str, Fail> {
    let aid = js_text(a.get("id"));
    let Some(calendar_id) = run.api.plan.calendars.get(&js_text(a.get("calendarId"))).filter(|c| truthy(c)).cloned() else {
        return Err(Fail::Skip("Its calendar was left out of the import."));
    };
    let Some(contact_id) = run.linked("contact", a.get("contactId")).map(|l| l.target_id) else { return Err(Fail::Skip("Its Contact was not brought.")) };
    let before = run.linked("appointment", a.get("id")).map(|link| json!(link.target_id));
    let known = before.clone();
    let external = format!("{}:{}:{aid}", run.api.source_name, run.api.business_id());
    let input = defined(vec![
        ("id", before),
        ("calendarId", Some(calendar_id)),
        ("contactId", Some(json!(contact_id))),
        ("startsAt", a.get("startsAt").cloned()),
        ("endsAt", present(a, "endsAt")),
        ("title", present(a, "title").map(|t| json!(slice(&z::value_string(&t), 0, Some(200))))),
        ("status", a.get("status").cloned()),
        ("externalId", Some(json!(slice(&external, 0, Some(200))))),
        ("userIds", run.owner(a.get("ownerId")).map(|owner| json!([owner]))),
    ]);
    let made = match call(run.ctx, "calendars.history.add", Value::Object(input), &format!("appointment-{aid}")).await {
        Err(Fail::Refused(error)) if known.is_some() && error.code == ErrorCode::NotFound => return Err(Fail::Skip("It was deleted here.")),
        made => made?,
    };
    let id = id_of(&made)?;
    if known.is_some_and(|known| known == json!(id)) {
        return Ok("updated");
    }
    run.keep("appointment", &aid, &id, true).await?;
    Ok("made")
}

fn about(run: &Run<'_>, refs: Option<&Value>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in list_of(refs) {
        if let Some(link) = run.linked(&js_text(r.get("kind")), r.get("id"))
            && !out.contains(&link.target_id)
        {
            out.push(link.target_id);
        }
    }
    out.truncate(100);
    out
}

async fn write_note(run: &mut Run<'_>, n: &Value) -> Result<&'static str, Fail> {
    let nid = js_text(n.get("id"));
    let body = field(n, "body");
    let link = run.linked("note", n.get("id"));
    let mut update = Map::new();
    update.insert("body".into(), body.clone());
    if let Some(here) = updated(run, link.as_ref(), "records.notes.update", update, &format!("note-{nid}"), "note").await? {
        run.keeps("note", &here);
        return Ok("updated");
    }
    let record_ids = about(run, n.get("about"));
    if record_ids.is_empty() {
        return Err(Fail::Skip("The Records it is about were not brought."));
    }
    let input = defined(vec![("recordIds", Some(json!(record_ids))), ("body", Some(body)), ("at", present(n, "at"))]);
    let made = lenient(run, "records.notes.create", input, &format!("note-{nid}-new"), "note").await?;
    let id = id_of(&made)?;
    run.keep("note", &nid, &id, true).await?;
    Ok("made")
}

async fn write_task(run: &mut Run<'_>, t: &Value) -> Result<&'static str, Fail> {
    let tid = js_text(t.get("id"));
    let values = defined(vec![("title", t.get("title").cloned()), ("description", present(t, "body")), ("dueAt", present(t, "dueAt"))]);
    let link = run.linked("task", t.get("id"));
    let done = t.get("done").is_some_and(truthy);
    if done && run.done_status.is_none() {
        let statuses = call(run.ctx, "tasks.statuses.get", json!({}), "task-statuses").await?;
        run.done_status =
            Some(list_of(statuses.get("statuses")).iter().find(|s| s.get("done").is_some_and(truthy)).and_then(|s| s.get("id")).and_then(Value::as_str).map(str::to_owned));
    }
    let assignees = run.owner(t.get("ownerId")).map(|assignee| json!([assignee]));
    let done_status = run.done_status.clone().flatten().filter(|_| done).map(Value::String);
    if let Some(mut here) = updated(run, link.as_ref(), "tasks.update", values.clone(), &format!("task-{tid}"), "Task").await? {
        let since = defined(vec![
            ("statusId", done_status.filter(|status| here.has("done", &json!(false)) && here.takes("statusId", status))),
            ("assigneeIds", assignees.filter(|who| here.has("assigneeIds", &Value::Null) && here.takes("assigneeIds", who))),
        ]);
        if !since.is_empty() {
            refresh(run, &mut here, "tasks.update", since, &format!("task-{tid}-since"), "Task").await?;
        }
        run.keeps("Task", &here);
        return Ok("updated");
    }
    let mut input = values;
    input.insert("recordIds".into(), json!(about(run, t.get("about"))));
    input.extend(defined(vec![("assigneeIds", assignees), ("statusId", done_status)]));
    let made = lenient(run, "tasks.create", input, &format!("task-{tid}-new"), "Task").await?;
    let id = id_of(&made)?;
    run.keep("task", &tid, &id, true).await?;
    Ok("made")
}

fn history_of(run: &Run<'_>, item: &Value) -> Result<Map<String, Value>, Fail> {
    match item.get("lost").and_then(Value::as_str) {
        Some("unsent") => Err(Fail::Skip("It was not sent there yet.")),
        Some("failed") => Err(Fail::Skip("It never reached anyone there.")),
        Some("unfinished") => Err(Fail::Skip("The call had not ended there yet.")),
        Some("internal") => Err(Fail::Skip("It is private there.")),
        Some(_) => Err(Fail::Skip("It could not be read there.")),
        None => Ok(defined(vec![("source", Some(json!(history_source(&run.api)))), ("sourceId", present(item, "id"))])),
    }
}

fn history_source(api: &ApiImport) -> String {
    format!("{}:{}", api.source_name, api.business_id())
}

fn is_anothers(run: &Run<'_>, item: &Value, contact_id: &str) -> bool {
    let theirs = written_from(item);
    let mut held = run.holders.iter().filter(|(address, _)| theirs.contains(address)).peekable();
    held.peek().is_some() && held.all(|(_, id)| id != contact_id)
}

async fn write_history(run: &mut Run<'_>, item: &Value) -> Result<&'static str, Fail> {
    let mut input = history_of(run, item)?;
    let contact = run.linked("contact", Some(&field(item, "contactId"))).ok_or(Fail::Skip("Its Contact was not brought."))?;
    if erased(run, &contact).await? {
        return Err(Fail::Skip(ERASED));
    }
    if contact.parted {
        return Err(Fail::Skip("Contacts merged here were separated again, so whose messages these are is not certain."));
    }
    if contact.shared && contact.merged.is_empty() {
        return Err(Fail::Skip("Several people there are one Contact here."));
    }
    if contact.made_by.is_none() && is_anothers(run, item, &contact.target_id) {
        return Err(Fail::Skip("Its phone or email belongs to another Contact here."));
    }
    if present(item, "at").is_none() {
        return Err(Fail::Skip("It has no date there."));
    }
    let is_call = item["kind"] == "call";
    input.extend(defined(["direction", "channel", "from", "cc", "bcc", "subject", "html", "body", "at"].map(|key| (key, present(item, key))).to_vec()));
    input.extend(defined(vec![
        ("contactId", Some(json!(contact.brought()))),
        ("importId", Some(json!(run.import_id))),
        ("kind", Some(if item["voicemail"] == true { json!("voicemail") } else { field(item, "kind") })),
        ("to", present(item, "to").map(|to| if to.is_array() { to } else { json!([to]) })),
        ("call", is_call.then(|| json!({ "result": item["result"], "durationSeconds": field(item, "seconds"), "userId": run.owner(item.get("ownerId")) }))),
    ]));
    let made = call(run.ctx, "conversations.imported.add", Value::Object(input), &format!("history-{}", js_text(item.get("id")))).await.map_err(|fail| match fail {
        Fail::Refused(error) if error.code == ErrorCode::NotFound => Fail::Skip("Its Contact was deleted or merged here."),
        fail => fail,
    })?;
    Ok(if made["added"] == true { "made" } else { "unchanged" })
}

async fn write_recording(run: &mut Run<'_>, item: &Value) -> Result<&'static str, Fail> {
    let mut input = history_of(run, item)?;
    input.insert("importId".into(), json!(run.import_id));
    input.extend(defined(["contentType", "contentBase64"].map(|key| (key, present(item, key))).to_vec()));
    let made = call(run.ctx, "conversations.imported.recording.add", Value::Object(input), &format!("recording-{}", js_text(item.get("id")))).await?;
    Ok(if made["added"] == true { "made" } else { "unchanged" })
}

async fn still_silent(ctx: &Ctx, api: &ApiImport) -> Result<Option<String>, Error> {
    let Some(mut at) = api.cursor.as_deref().and_then(|cursor| serde_json::from_str::<Value>(cursor).ok()).filter(|at| at["ids"].is_array()) else { return Ok(api.cursor.clone()) };
    let ids: Vec<&str> = list_of(at.get("ids")).iter().filter_map(Value::as_str).collect();
    let silent = "SELECT source_id FROM conversation_history
        WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND source = $2 AND source_id = ANY ($3::text[]) AND call ->> 'recordingState' = 'none'";
    let found = rows(db_of(ctx)?, silent, &[Param::from(ctx.tenant.sub_account_id.clone()), Param::from(history_source(api)), Param::array(&ids)]).await?;
    let found: HashSet<String> = found.iter().map(|r| r.string("source_id")).collect();
    let ids: Vec<&str> = ids.into_iter().filter(|id| found.contains(*id)).collect();
    at["ids"] = json!(ids);
    Ok(Some(stringify(&at)))
}

async fn write_item(run: &mut Run<'_>, item: &Value) -> Result<&'static str, Fail> {
    if let Some(website) = present(item, "website") {
        run.left_out("Company", "Website".to_owned(), &format!("{} is a page on a site many firms share, not a domain of its own.", js_text(Some(&website))));
    }
    let (what, outcome) = match item.get("kind").and_then(Value::as_str) {
        Some("company") => ("Company", write_company(run, item).await?),
        Some("contact") => ("Contact", write_contact(run, item).await?),
        Some("opportunity") => ("Opportunity", write_opportunity(run, item).await?),
        Some("appointment") => ("booking", write_appointment(run, item).await?),
        Some("note") => ("note", write_note(run, item).await?),
        Some("message" | "call") => ("message", write_history(run, item).await?),
        Some(RECORDINGS) => (RECORDINGS, write_recording(run, item).await?),
        _ => ("Task", write_task(run, item).await?),
    };
    for name in list_of(item.get("left")) {
        run.left_out(what, js_text(Some(name)), "madOps has no place for it.");
    }
    Ok(outcome)
}

fn wanted_for(items: &[Value]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut want = |kind: &str, id: Option<&Value>| {
        if let Some(id) = id.filter(|id| !id.is_null()) {
            out.push((kind.to_owned(), z::value_string(id)));
        }
    };
    for item in items {
        let kind = js_text(item.get("kind"));
        want(&kind, item.get("id"));
        match kind.as_str() {
            "contact" => {
                for id in list_of(item.get("companyIds")) {
                    want("company", Some(id));
                }
                for channel in dnd_channels(item) {
                    want("consent", Some(&json!(format!("{}:{channel}", js_text(item.get("id"))))));
                }
            }
            "opportunity" => {
                want("contact", item.get("contactId"));
                want("company", item.get("companyId"));
            }
            "appointment" | "message" | "call" => want("contact", item.get("contactId")),
            "note" | "task" => {
                for r in list_of(item.get("about")) {
                    want(&js_text(r.get("kind")), r.get("id"));
                }
            }
            _ => {}
        }
    }
    out
}

fn name_of(item: &Value) -> Option<String> {
    let text = |key: &str| present(item, key).map(|v| z::value_string(&v));
    match item.get("kind").and_then(Value::as_str) {
        Some("contact") => {
            let parts: Vec<String> = ["firstName", "lastName"]
                .iter()
                .filter_map(|k| match item.get(*k) {
                    Some(Value::Null) => None,
                    None => Some(String::new()),
                    Some(v) => Some(z::value_string(v)),
                })
                .collect();
            let joined = parts.join(" ");
            if !joined.is_empty() {
                return Some(joined);
            }
            if let Some(email) = item.get("email").filter(|e| truthy(e)) {
                return Some(z::value_string(email));
            }
            text("phone")
        }
        Some("company" | "opportunity") => text("name"),
        Some("appointment" | "task") => text("title"),
        _ => None,
    }
}

fn counted(api: &mut ApiImport, kind: &str, what: &str) {
    let mut c = match api.counts.get(kind) {
        Some(Value::Object(c)) => c.clone(),
        _ => {
            let mut fresh = Map::new();
            fresh.insert("made".into(), json!(0));
            fresh.insert("updated".into(), json!(0));
            fresh.insert("unchanged".into(), json!(0));
            fresh.insert("skipped".into(), json!(0));
            fresh
        }
    };
    let n = c.get(what).and_then(Value::as_f64).unwrap_or(0.0) + 1.0;
    c.insert(what.into(), z::number_value(n));
    api.counts.insert(kind.into(), Value::Object(c));
}

fn totals_of(api: &ApiImport) -> (f64, f64) {
    let mut written = 0.0;
    let mut skipped = 0.0;
    for c in api.counts.values() {
        let n = |key: &str| c.get(key).and_then(Value::as_f64).unwrap_or(f64::NAN);
        written += n("made") + n("updated");
        skipped += n("skipped");
    }
    (written, skipped)
}

enum RunEvent {
    Continued,
    Finished,
    Stopped(String),
    Waiting,
}

async fn save_run(ctx: &Ctx, imp: &PlatformObject, api: &ApiImport, status: &str, event: RunEvent) -> Result<Value, Error> {
    let now = iso_ms(ctx.now());
    let (written, skipped) = totals_of(api);
    let mut data = imp.data_map();
    data.insert("api".into(), serde_json::to_value(api).map_err(|e| Error::other(e.to_string()))?);
    data.insert("status".into(), json!(status));
    data.insert("written".into(), z::number_value(written));
    data.insert("skipped".into(), z::number_value(skipped));
    if status == "finished" {
        data.insert("finishedAt".into(), json!(now));
    }
    let saved = save(ctx, imp, Value::Object(data)).await?;
    let title = source_title(&api.source_name);
    let mut event_data = Map::new();
    event_data.insert("importId".into(), json!(imp.id));
    match event {
        RunEvent::Continued => import_event(ctx, "platform.import.continued", &imp.id, event_data),
        RunEvent::Finished => {
            if !matches!(saved.get("startedBy"), Some(Value::Null)) {
                let body = format!("{} Records were brought from {}; {} were skipped.", z::number_string(written), js_text(api.business.get("name")), z::number_string(skipped));
                event_data.insert("notify".into(), json!({ "userIds": [field(&saved.data, "startedBy")], "title": format!("Your import from {title} finished"), "body": body, "recordId": imp.id, "recordKind": "import" }));
            }
            import_event(ctx, IMPORT_FINISHED, &imp.id, event_data);
        }
        RunEvent::Stopped(reason) => {
            let detail = format!("{reason} Connect {title} again, then start the import again: it goes on where it stopped.");
            event_data.insert(
                "attention".into(),
                json!({
                    "key": stopped_key(&imp.id),
                    "kind": "imports",
                    "title": format!("The import from {title} stopped"),
                    "detail": js_trim(&detail),
                    "about": { "kind": IMPORT_KIND, "id": imp.id },
                    "fix": { "label": format!("Connect {title} again"), "tool": null, "input": null, "url": madops_base::attention::fix_page(ctx.tenant.sub_account_id.as_deref(), "settings/imports") },
                    "right": { "module": "settings", "action": "manage-settings" },
                }),
            );
            import_event(ctx, "platform.import.stopped", &imp.id, event_data);
        }
        RunEvent::Waiting => {}
    }
    import_out(ctx, &saved).await
}

async fn wait_for(ctx: &Ctx, import_id: &str, ms: i64) -> Result<String, Error> {
    let at = js_iso(ctx.now() as f64 + ms.max(1000) as f64)?;
    let event = ScheduledEventInput {
        record_kind: Some(IMPORT_KIND.to_owned()),
        record_id: Some(import_id.to_owned()),
        data: Some(Map::new()),
        now: Some(ctx.now()),
        tool: Some(RESUME_TOOL.to_owned()),
        ..ScheduledEventInput::new(format!("imports.resume:{import_id}"), RESUME_DUE, EventAt::Text(at.clone()))
    };
    schedule_event(db_of(ctx)?, &event).await?;
    Ok(at)
}

fn api_of(imp: &PlatformObject) -> Result<Option<ApiImport>, Error> {
    match imp.get("api") {
        None => Ok(None),
        Some(api) => serde_json::from_value(api.clone()).map(Some).map_err(|e| Error::other(e.to_string())),
    }
}

pub async fn run_from_source(ctx: &Ctx, import_id: &str, sources: &ImportSources) -> Result<Value, Error> {
    let Some(first) = find_here(ctx, IMPORT_KIND, import_id, false, false).await? else { return Err(not_found().into()) };
    let start = api_of(&first)?;
    let Some(start) = start.filter(|s| {
        first.text("status") == Some("running") && !s.waiting.as_ref().is_some_and(|w| date_parse(&js_text(w.get("until"))).is_some_and(|until| until > ctx.now()))
    }) else {
        return Ok(kept(ctx, import_out(ctx, &first).await?));
    };
    let kind = usize::try_from(start.phase).ok().and_then(|phase| start.kinds.get(phase)).cloned();
    let conn = find_here(ctx, CONNECTION_KIND, &start.connection_id, false, false).await?;
    let token = match conn.as_ref().and_then(secret_id_of) {
        Some(secret_id) => secrets::get(db_of(ctx)?, &secret_id, KEY_PURPOSE).await?,
        None => None,
    };
    let mut asked: Option<Asked> = None;
    if let (Some(kind), Some(conn), Some(token)) = (&kind, &conn, &token) {
        let source = sources.get(&start.source_name).cloned();
        let credential = credential_of(&conn.data, token);
        let cursor = if kind == RECORDINGS { still_silent(ctx, &start).await? } else { start.cursor.clone() };
        let kind = kind.clone();
        asked = Some(
            ask(ctx, move || async move {
                match source {
                    Some(source) => source.page(&credential, &kind, cursor.as_deref()).await,
                    None => Err(missing("page")),
                }
            })
            .await?,
        );
    }
    let Some(imp) = find_here(ctx, IMPORT_KIND, import_id, true, false).await? else { return Err(not_found().into()) };
    let was = api_of(&imp)?;
    let Some(mut api) = was.filter(|w| imp.text("status") == Some("running") && w.phase == start.phase && w.cursor == start.cursor) else {
        return Ok(kept(ctx, import_out(ctx, &imp).await?));
    };
    let Some(kind) = kind else { return save_run(ctx, &imp, &api, "finished", RunEvent::Finished).await };
    let Some(asked) = asked else {
        api.waiting = None;
        let reason = format!("{} was disconnected here.", source_title(&api.source_name));
        return save_run(ctx, &imp, &api, "stopped", RunEvent::Stopped(reason)).await;
    };
    let page = match asked {
        Asked::Ok(page) => page,
        Asked::Lacks(permission) if kind != "contact" => {
            api.notes.insert(0, unread(&kind, &permission, source_title(&api.source_name)));
            json!({ "items": [], "next": null })
        }
        Asked::Lacks(permission) => {
            api.waiting = None;
            let reason = unread(&kind, &permission, source_title(&api.source_name));
            return save_run(ctx, &imp, &api, "stopped", RunEvent::Stopped(reason)).await;
        }
        Asked::Unavailable { reason, retry_after_ms } => {
            let until = wait_for(ctx, &imp.id, retry_after_ms).await?;
            api.waiting = Some(json!({ "reason": reason, "until": until }));
            return save_run(ctx, &imp, &api, "running", RunEvent::Waiting).await;
        }
        Asked::Failed { reason, refused } => {
            if !refused && api.failures + 1 < MAX_FAILURES {
                api.failures += 1;
                let until = wait_for(ctx, &imp.id, 60_000 * 2_i64.pow(u32::try_from(api.failures).unwrap_or(0))).await?;
                api.waiting = Some(json!({ "reason": reason, "until": until }));
                return save_run(ctx, &imp, &api, "running", RunEvent::Waiting).await;
            }
            api.waiting = None;
            if refused && let Some(conn) = &conn {
                let mut data = conn.data_map();
                data.insert("status".into(), json!("refused"));
                data.insert("problem".into(), json!(reason));
                save(ctx, conn, Value::Object(data)).await?;
            }
            return save_run(ctx, &imp, &api, "stopped", RunEvent::Stopped(reason)).await;
        }
    };
    api.failures = 0;
    api.waiting = None;
    if let Some(note) = page.get("note").and_then(Value::as_str) {
        note_on(&mut api.notes, note.to_owned());
    }
    let items = list_of(page.get("items"));
    let links = links_of(ctx, &api, &wanted_for(items)).await?;
    let holders = holders_of(ctx, items).await?;
    let title = source_title(&api.source_name);
    let mut run = Run { ctx, import_id: imp.id.clone(), api, title, links, holders, label: None, done_status: None, field_keys: None, country: None, zone: None };
    let changes = || ctx.activity.held().lines.len();
    for item in items {
        if item.get("kind").and_then(Value::as_str) != Some(kind.as_str()) {
            continue;
        }
        let before = changes();
        match write_item(&mut run, item).await {
            Ok(outcome) => counted(&mut run.api, &kind, if changes() == before { "unchanged" } else { outcome }),
            Err(Fail::Other(error)) => return Err(error),
            Err(fail) => {
                counted(&mut run.api, &kind, "skipped");
                if run.api.problems.len() < MAX_PROBLEMS {
                    let name = name_of(item).filter(|_| !matches!(fail, Fail::Skip(ERASED))).map_or(Value::Null, |n| json!(slice(&n, 0, Some(200))));
                    run.api.problems.push(json!({ "kind": kind, "sourceId": field(item, "id"), "name": name, "reason": slice(&fail.message(), 0, Some(1000)) }));
                }
            }
        }
    }
    let mut api = run.api;
    match page.get("next").and_then(Value::as_str) {
        Some(next) if Some(next) != start.cursor.as_deref() => api.cursor = Some(next.to_owned()),
        _ => {
            api.phase += 1;
            api.cursor = None;
        }
    }
    let finished = usize::try_from(api.phase).is_ok_and(|phase| phase >= api.kinds.len());
    save_run(ctx, &imp, &api, if finished { "finished" } else { "running" }, if finished { RunEvent::Finished } else { RunEvent::Continued }).await
}

const REASONS_HAD: &str = "SELECT DISTINCT k AS id FROM platform_objects o CROSS JOIN LATERAL jsonb_object_keys(o.data #> '{api,plan,lost_reasons}') k
      WHERE o.sub_account_id = $1 AND o.account_id = tenancy.account_id() AND o.kind = $2 AND o.data #>> '{api,sourceName}' = $3 AND o.data #>> '{api,business,id}' = $4";

const MADE_LINKS: &str = "SELECT kind, target_id FROM platform_import_links
      WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND made_by = $2 AND kind <> 'consent' ORDER BY kind, target_id";
const HAS_HISTORY: &str = "(SELECT 1 AS n FROM conversation_history WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND import_id = $2::uuid LIMIT 1)
     UNION ALL (SELECT 1 FROM owned_files WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND owner_kind = 'imported-call' AND created_by_id = $2::uuid::text AND deleted_at IS NULL LIMIT 1)";
const PASS_ON: &str = "UPDATE platform_import_links l SET made_by = h.import_id
       FROM (SELECT DISTINCT ON (contact_id) contact_id, import_id FROM conversation_history
              WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND import_id <> $2 ORDER BY contact_id, created_at DESC) h
      WHERE l.sub_account_id = $1 AND l.account_id = tenancy.account_id() AND l.made_by = $2 AND l.kind = 'contact' AND l.target_id = h.contact_id::text";
const FORGET_MADE: &str = "DELETE FROM platform_import_links l WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND made_by = $2 AND kind <> 'consent'
        AND NOT EXISTS (SELECT 1 FROM contact_erasures e WHERE e.sub_account_id = l.sub_account_id AND e.account_id = l.account_id AND l.kind = 'contact' AND e.contact_id::text = l.target_id)";

async fn removing(ctx: &Ctx, name: &str, input: Value, key: &str, ignore_gone: bool) -> Result<Value, Error> {
    match ctx.tools().call_with(name, input, nested(key)).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) if ignore_gone && error.code == ErrorCode::NotFound => Ok(Value::Null),
        CallResult::Err(error) => Err(ToolError { message: format!("Nothing was removed: {}", error.message), ..error }.into()),
    }
}

pub async fn remove_from_source(ctx: &Ctx, imp: &PlatformObject) -> Result<Value, Error> {
    let ours = [Param::from(imp.sub_account_id.clone()), Param::from(imp.id.as_str())];
    let mut proofs = 0;
    if !rows(db_of(ctx)?, HAS_HISTORY, &ours).await?.is_empty() {
        proofs = removing(ctx, "conversations.imported.remove", json!({ "importId": imp.id }), "history", false).await?["kept"].as_i64().unwrap_or(0);
    }
    db_of(ctx)?.query(PASS_ON, &ours).await?;
    let made: Vec<(String, String)> = rows(db_of(ctx)?, MADE_LINKS, &[Param::from(imp.sub_account_id.clone()), Param::from(imp.id.as_str())])
        .await?
        .iter()
        .map(|r| (r.string("kind"), r.string("target_id")))
        .collect();
    let of = |kind: &str| -> Vec<String> { made.iter().filter(|(k, _)| k == kind).map(|(_, id)| id.clone()).collect() };
    for (i, ids) in of("appointment").chunks(500).enumerate() {
        removing(ctx, "calendars.history.remove", json!({ "ids": ids }), &format!("bookings-{}", i * 500), false).await?;
    }
    for id in of("note") {
        removing(ctx, "records.notes.delete", json!({ "id": id }), &format!("note-{id}"), true).await?;
    }
    for kind in ["opportunity", "task", "contact", "company"] {
        for (i, ids) in of(kind).chunks(BULK_CHUNK).enumerate() {
            let input = json!({ "kind": kind, "selection": { "ids": ids }, "action": { "type": "delete", "appointments": "keep" } });
            removing(ctx, "records.bulk.start", input, &format!("bulk-{kind}-{}", i * BULK_CHUNK), false).await?;
        }
    }
    for id in of("pipeline") {
        removing(ctx, "pipelines.delete", json!({ "id": id }), &format!("pipeline-{id}"), true).await?;
    }
    for id in of("calendar") {
        removing(ctx, "calendars.delete", json!({ "id": id }), &format!("calendar-{id}"), true).await?;
    }
    let fields = of("field");
    if !fields.is_empty() {
        removing(ctx, "custom-fields.delete", json!({ "ids": fields }), "fields", true).await?;
    }
    for id in of("custom-value") {
        removing(ctx, "custom-values.delete", json!({ "id": id }), &format!("custom-value-{id}"), true).await?;
    }
    db_of(ctx)?.query(FORGET_MADE, &[Param::from(imp.sub_account_id.clone()), Param::from(imp.id.as_str())]).await?;
    let mut data = imp.data_map();
    data.insert("status".into(), json!("removed"));
    data.insert("removedAt".into(), json!(iso_ms(ctx.now())));
    if let Some(notes) = data.get_mut("api").and_then(|api| api["notes"].as_array_mut()).filter(|_| proofs > 0) {
        notes.insert(0, json!(format!("Recordings kept as proof of consent: {proofs}.")));
    }
    let saved = save(ctx, imp, Value::Object(data)).await?;
    import_out(ctx, &saved).await
}

async fn connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let name = input_text(&input, "source");
    let source = sources_of(&platform_of(&ctx)?).get(&name).cloned();
    let title = source_title(&name);
    let token = input_text(&input, "token");
    let business_id = input.get("businessId").and_then(Value::as_str).filter(|s| !s.is_empty());
    let mut credential = Map::new();
    credential.insert("token".into(), json!(token));
    if let Some(business_id) = business_id {
        credential.insert("businessId".into(), json!(business_id));
    }
    let credential = Value::Object(credential);
    let asked = ask(&ctx, move || async move {
        match source {
            Some(source) => source.connect(&credential).await,
            None => Err(missing("connect")),
        }
    })
    .await?;
    let answer = match asked {
        Asked::Ok(answer) => answer,
        Asked::Unavailable { reason, .. } => return Err(invalid("token", format!("{title} could not answer now ({reason}); try again shortly.")).into()),
        Asked::Failed { reason, .. } => return Err(invalid("token", format!("{title} did not take the key: {reason}")).into()),
        Asked::Lacks(permission) => return Err(invalid("token", format!("{title} did not take the key: {}", lacks(&permission))).into()),
    };
    if !answer.get("ok").is_some_and(truthy) {
        let path = if business_id.is_some() { "businessId" } else { "token" };
        return Err(invalid(path, format!("{title} did not take the key: {}", js_text(answer.get("reason")))).into());
    }
    let db = db_of(&ctx)?;
    let business = field(&answer, "business");
    let filter = "o.sub_account_id = $2 AND o.data->>'source' = $3 AND o.data->'business'->>'id' = $4";
    let same =
        list(db, CONNECTION_KIND, filter, &[Param::from(ctx.tenant.sub_account_id.clone()), Param::from(name.as_str()), Param::from(js_text(business.get("id")))]).await?.into_iter().next();
    if let Some(same) = &same {
        if same.text("status") == Some("connected") && !matches!(same.get("secretId"), Some(Value::Null)) {
            let held = match secret_id_of(same) {
                Some(secret_id) => secrets::get(db, &secret_id, KEY_PURPOSE).await?,
                None => None,
            };
            if held.as_deref() == Some(token.as_str()) {
                return Ok(kept(&ctx, json!({ "connection": connection_out(same) })));
            }
        }
    }
    let secret_id = secrets::put(db, PutSecret { purpose: KEY_PURPOSE.to_owned(), value: token.clone(), sub_account_id: None }).await?;
    let mut data = Map::new();
    data.insert("source".into(), json!(name));
    data.insert("business".into(), business);
    data.insert("secretId".into(), json!(secret_id));
    data.insert("lastFour".into(), json!(slice(&token, -4, None)));
    data.insert("status".into(), json!("connected"));
    data.insert("problem".into(), Value::Null);
    data.insert("connectedBy".into(), acting_user(&ctx.tenant).map_or(Value::Null, Value::String));
    data.insert("connectedAt".into(), json!(iso_ms(ctx.now())));
    if let Some(same) = same {
        if let Some(old) = secret_id_of(&same) {
            secrets::delete(db, &old).await?;
        }
        let saved = save(&ctx, &same, Value::Object(data)).await?;
        return Ok(json!({ "connection": connection_out(&saved) }));
    }
    let made = create(&ctx, NewObject::new(CONNECTION_KIND, Value::Object(data))).await?;
    Ok(json!({ "connection": connection_out(&made) }))
}

async fn list_connections(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = list(db_of(&ctx)?, CONNECTION_KIND, "o.sub_account_id = $2", &[Param::from(ctx.tenant.sub_account_id.clone())]).await?;
    let connections: Vec<Value> = all.iter().filter(|c| c.text("status") != Some("disconnected")).map(connection_out).collect();
    let available: Vec<Value> = SOURCES
        .iter()
        .map(|source| {
            let keys = source_keys(source);
            json!({ "source": source, "title": source_title(source), "businessId": keys.business_id, "hint": keys.hint })
        })
        .collect();
    Ok(json!({ "connections": connections, "available": available }))
}

async fn disconnect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(conn) = find_here(&ctx, CONNECTION_KIND, &input_text(&input, "id"), true, false).await? else { return Err(not_found().into()) };
    if conn.text("status") == Some("disconnected") {
        return Ok(kept(&ctx, connection_out(&conn)));
    }
    if let Some(secret_id) = secret_id_of(&conn) {
        secrets::delete(db_of(&ctx)?, &secret_id).await?;
    }
    let mut data = conn.data_map();
    data.insert("secretId".into(), Value::Null);
    data.insert("status".into(), json!("disconnected"));
    data.insert("problem".into(), Value::Null);
    Ok(connection_out(&save(&ctx, &conn, Value::Object(data)).await?))
}

async fn stops_nothing(ctx: &Ctx, title: &str, proposal: &Value) -> Result<Vec<String>, Error> {
    let columns: Map<String, Value> = list_of(proposal.get("fields"))
        .iter()
        .filter(|f| f["object"] == "contact")
        .map(|f| (js_text(f.get("name")), if list_of(f.get("options")).is_empty() { json!(["yes", "no"]) } else { field(f, "options") }))
        .collect();
    if columns.is_empty() {
        return Ok(Vec::new());
    }
    let answer = read(ctx, READ_ANSWERS, json!({ "columns": columns }), "opt-out-fields").await?;
    Ok(answer["stops"].as_object().into_iter().flatten()
        .map(|(name, _)| format!("The {title} field \"{name}\" seems to say who may not be contacted. It comes as a plain field and stops no messages: turn on Do Not Disturb for those people after the import."))
        .collect())
}

async fn preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (conn, token) = connected(&ctx, &input_text(&input, "connectionId")).await?;
    let setup = setup_of(&ctx, &conn, &token).await?;
    let mut out = propose(&conn, &setup, &read_ours(&ctx).await?);
    let told = stops_nothing(&ctx, source_title(conn.text("source").unwrap_or_default()), &out).await?;
    if let Some(notes) = out["notes"].as_array_mut() {
        notes.extend(told.into_iter().map(Value::String));
    }
    Ok(out)
}

fn chosen<'v>(choices: &HashMap<String, &'v Value>, source_id: &str, key: &str) -> Option<&'v Value> {
    choices.get(source_id).and_then(|c| c.get(key)).filter(|v| !v.is_null())
}

fn choices_of<'v>(input: &'v Value, key: &str) -> HashMap<String, &'v Value> {
    list_of(input.get(key)).iter().map(|c| (js_text(c.get("sourceId")), c)).collect()
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (conn, token) = connected(&ctx, &input_text(&input, "connectionId")).await?;
    let source_name = conn.text("source").unwrap_or_default().to_owned();
    let title = source_title(&source_name);
    let filter = "o.sub_account_id = $2 AND o.data->'api'->>'connectionId' = $3 AND o.data->>'status' IN ('running', 'stopped')";
    let open = list(db_of(&ctx)?, IMPORT_KIND, filter, &[Param::from(ctx.tenant.sub_account_id.clone()), Param::from(conn.id.as_str())]).await?.pop();
    if let Some(open) = open.filter(|o| o.get("api").is_some()) {
        if open.text("status") == Some("running") {
            return Ok(kept(&ctx, import_out(&ctx, &open).await?));
        }
        let mut api = match open.get("api") {
            Some(Value::Object(api)) => api.clone(),
            _ => Map::new(),
        };
        api.insert("waiting".into(), Value::Null);
        api.insert("failures".into(), json!(0));
        let mut data = open.data_map();
        data.insert("status".into(), json!("running"));
        data.insert("api".into(), Value::Object(api));
        let saved = save(&ctx, &open, Value::Object(data)).await?;
        let mut event = Map::new();
        event.insert("importId".into(), json!(open.id));
        event.insert("attentionResolved".into(), json!(stopped_key(&open.id)));
        import_event(&ctx, "platform.import.continued", &open.id, event);
        if conn.text("status") == Some("refused") {
            let mut data = conn.data_map();
            data.insert("status".into(), json!("connected"));
            data.insert("problem".into(), Value::Null);
            save(&ctx, &conn, Value::Object(data)).await?;
        }
        return import_out(&ctx, &saved).await;
    }
    let setup = setup_of(&ctx, &conn, &token).await?;
    let proposal = propose(&conn, &setup, &read_ours(&ctx).await?);
    let import_id = uuidv7();
    let setup_kinds: Vec<String> = list_of(setup.get("kinds")).iter().map(z::value_string).collect();
    let wanted: Option<Vec<String>> = input.get("kinds").and_then(Value::as_array).map(|k| k.iter().map(z::value_string).collect());
    let lacking: Vec<&str> = wanted.iter().flatten().map(String::as_str).filter(|k| !setup_kinds.iter().any(|s| s == k)).collect();
    if !lacking.is_empty() {
        return Err(invalid("kinds", format!("An import from {title} can't bring this yet: {}. It brings {}.", lacking.join(", "), setup_kinds.join(", "))).into());
    }
    let kinds: Vec<String> = SOURCE_KINDS
        .iter()
        .filter(|k| setup_kinds.iter().any(|s| s == *k) && wanted.as_ref().map_or(**k != RECORDINGS, |w| w.iter().any(|x| x == *k)))
        .map(|k| (*k).to_owned())
        .collect();
    let mut api = ApiImport {
        connection_id: conn.id.clone(),
        source_name: source_name.clone(),
        business: field(&conn.data, "business"),
        plan: Plan::default(),
        kinds,
        phase: 0,
        cursor: None,
        counts: Map::new(),
        problems: Vec::new(),
        notes: Vec::new(),
        left_out: Vec::new(),
        kept_here: Map::new(),
        waiting: None,
        failures: 0,
    };
    if api.kinds.iter().any(|kind| kind == "contact") {
        for told in stops_nothing(&ctx, title, &proposal).await? {
            note_on(&mut api.notes, told);
        }
    }
    let mut users: Map<String, Value> = Map::new();
    for u in list_of(proposal.get("users")) {
        users.insert(js_text(u.get("sourceId")), field(u, "userId"));
    }
    for choice in list_of(input.get("users")) {
        users.insert(js_text(choice.get("sourceId")), field(choice, "userId"));
    }
    let ours = read_ours(&ctx).await?;
    let staff: HashSet<&str> = ours.users.iter().map(|(id, _)| id.as_str()).collect();
    for (source_id, user_id) in users {
        if !user_id.is_null() && !user_id.as_str().is_some_and(|u| staff.contains(u)) {
            return Err(invalid("users", "Choose Users who work in this Sub-account.").into());
        }
        api.plan.users.insert(source_id, user_id);
    }
    for f in list_of(setup.get("fields")).iter().filter(|f| present(f, "type").is_none()) {
        api.plan.fields.insert(js_text(f.get("id")), json!({ "key": null, "name": field(f, "name"), "object": field(f, "object") }));
    }
    let field_choice = choices_of(&input, "fields");
    for f in list_of(proposal.get("fields")) {
        let sid = js_text(f.get("sourceId"));
        let fname = js_text(f.get("name"));
        let action = chosen(&field_choice, &sid, "action").or(f.get("action")).and_then(Value::as_str).unwrap_or_default();
        if action == "skip" {
            continue;
        }
        let object = field(f, "object");
        if action == "match" {
            let key = chosen(&field_choice, &sid, "key").or(f.get("key"));
            let Some(here) = ours.fields.iter().find(|o| o.get("kind") == f.get("object") && o.get("key") == key) else {
                return Err(invalid("fields", format!("\"{fname}\" has no custom field here to match: choose one, or make it.")).into());
            };
            api.plan.fields.insert(sid, json!({ "key": field(here, "key"), "name": field(here, "name"), "type": field(here, "type"), "object": object }));
            continue;
        }
        let kind = f.get("type").and_then(Value::as_str).unwrap_or_default();
        let mut made_input = Map::new();
        made_input.insert("kind".into(), object.clone());
        made_input.insert("name".into(), json!(slice(&fname, 0, Some(200))));
        made_input.insert("type".into(), field(f, "type"));
        if kind == "single-choice" || kind == "multiple-choice" {
            let options = list_of(f.get("options"));
            made_input.insert("options".into(), if options.is_empty() { json!(["Yes"]) } else { Value::Array(options.to_vec()) });
        }
        let what = format!("The {title} field \"{fname}\"");
        let made = setup_made(&ctx, &mut api.notes, "custom-fields.create", Value::Object(made_input), &format!("field-{sid}"), &what).await?;
        let (Some(made_id), Some(made_key)) = (made.get("id").and_then(Value::as_str), made.get("key").and_then(Value::as_str)) else { continue };
        api.plan.fields.insert(sid.clone(), json!({ "key": made_key, "name": fname, "type": field(f, "type"), "object": object }));
        keep_link(&ctx, &api, &import_id, "field", &sid, made_id, true).await?;
    }
    let pipeline_choice = choices_of(&input, "pipelines");
    for p in list_of(proposal.get("pipelines")) {
        let sid = js_text(p.get("sourceId"));
        let pname = js_text(p.get("name"));
        let action = chosen(&pipeline_choice, &sid, "action").or(p.get("action")).and_then(Value::as_str).unwrap_or_default();
        if action == "skip" {
            api.plan.pipelines.insert(sid, Value::Null);
            continue;
        }
        if action == "match" {
            let wanted = chosen(&pipeline_choice, &sid, "pipelineId").or(p.get("pipelineId"));
            let Some(here) = ours.pipelines.iter().find(|o| o.get("id") == wanted) else {
                return Err(invalid("pipelines", format!("\"{pname}\" has no pipeline here to match: choose one, or make it.")).into());
            };
            let here_stages = list_of(here.get("stages"));
            let fallback = here_stages.first().and_then(|s| s.get("id")).cloned();
            let mut stages = Map::new();
            for s in list_of(p.get("stages")) {
                let found = here_stages.iter().find(|h| lower(h.get("name")) == lower(s.get("name")));
                if let Some(stage_id) = found.and_then(|h| present(h, "id")).or_else(|| fallback.clone()) {
                    stages.insert(js_text(s.get("sourceId")), stage_id);
                }
                if found.is_none() {
                    let text = format!(
                        "Opportunities in the {title} stage \"{}\" go to the first stage of \"{}\", which has no stage of that name.",
                        js_text(s.get("name")),
                        js_text(here.get("name"))
                    );
                    note_on(&mut api.notes, text);
                }
            }
            api.plan.pipelines.insert(sid, json!({ "pipelineId": field(here, "id"), "stages": stages }));
            continue;
        }
        let source_stages: Vec<&Value> =
            list_of(setup.get("pipelines")).iter().find(|s| s.get("id") == p.get("sourceId")).map_or(&[][..], |s| list_of(s.get("stages"))).iter().take(50).collect();
        let stage_inputs: Vec<Value> = source_stages
            .iter()
            .map(|s| {
                let mut stage = Map::new();
                stage.insert("name".into(), json!(slice(&js_text(s.get("name")), 0, Some(100))));
                if let Some(probability) = s.get("probability").filter(|v| !v.is_null()) {
                    stage.insert("probability".into(), probability.clone());
                }
                Value::Object(stage)
            })
            .collect();
        let what = format!("The {title} pipeline \"{pname}\" and its Opportunities");
        let made = setup_made(
            &ctx,
            &mut api.notes,
            "pipelines.create",
            json!({ "name": slice(&pname, 0, Some(200)), "stages": stage_inputs }),
            &format!("pipeline-{sid}"),
            &what,
        )
        .await?;
        let stages_here = list_of(made.get("stages"));
        let mut stages = Map::new();
        for (i, s) in source_stages.iter().enumerate() {
            if let Some(stage_id) = stages_here.get(i).and_then(|h| h.get("id")) {
                stages.insert(js_text(s.get("id")), stage_id.clone());
            }
        }
        let Some(made_id) = made.get("id").and_then(Value::as_str) else {
            api.plan.pipelines.insert(sid, Value::Null);
            continue;
        };
        api.plan.pipelines.insert(sid.clone(), json!({ "pipelineId": made_id, "stages": stages }));
        keep_link(&ctx, &api, &import_id, "pipeline", &sid, made_id, true).await?;
    }
    let lost_reasons = list_of(setup.get("lostReasons"));
    if !lost_reasons.is_empty() {
        let mut reasons = list_of(read(&ctx, "opportunities.lost-reasons.list", json!({}), "lost-reasons").await?.get("reasons")).to_vec();
        let had = rows(db_of(&ctx)?, REASONS_HAD, &[Param::from(ctx.tenant.sub_account_id.clone()), Param::from(IMPORT_KIND), Param::from(api.source_name.as_str()), Param::from(api.business_id())]).await?;
        let had: HashSet<String> = had.iter().map(|row| row.string("id")).collect();
        for reason in lost_reasons {
            let name = json!(slice(&js_text(reason.get("name")), 0, Some(200)));
            if !had.contains(&js_text(reason.get("id"))) && !reasons.iter().any(|here| lower(Some(here)) == lower(Some(&name))) {
                reasons.push(name.clone());
            }
            api.plan.lost_reasons.insert(js_text(reason.get("id")), name);
        }
        setup_made(&ctx, &mut api.notes, "opportunities.lost-reasons.update", json!({ "reasons": reasons }), "lost-reasons-new", &format!("The {title} lost reasons")).await?;
    }
    let calendar_choice = choices_of(&input, "calendars");
    for c in list_of(proposal.get("calendars")) {
        let sid = js_text(c.get("sourceId"));
        let cname = js_text(c.get("name"));
        let action = chosen(&calendar_choice, &sid, "action").or(c.get("action")).and_then(Value::as_str).unwrap_or_default();
        if action == "skip" {
            api.plan.calendars.insert(sid, Value::Null);
            continue;
        }
        if action == "match" {
            let wanted = chosen(&calendar_choice, &sid, "calendarId").or(c.get("calendarId"));
            if matches!(wanted, Some(Value::Null)) || !ours.calendars.iter().any(|o| o.get("id") == wanted) {
                return Err(invalid("calendars", format!("\"{cname}\" has no calendar here to match: choose one, or make it.")).into());
            }
            api.plan.calendars.insert(sid, wanted.cloned().unwrap_or(Value::Null));
            continue;
        }
        let source = list_of(setup.get("calendars")).iter().find(|s| s.get("id") == c.get("sourceId"));
        let mut made_input = Map::new();
        made_input.insert("name".into(), json!(slice(&cname, 0, Some(200))));
        if let Some(zone) = source.and_then(|s| present(s, "timeZone")) {
            made_input.insert("timeZone".into(), zone);
        }
        if let Some(minutes) = source.and_then(|s| s.get("durationMinutes")).filter(|d| truthy(d)) {
            made_input.insert("durationMinutes".into(), z::number_value(js_round(minutes.as_f64().unwrap_or(f64::NAN)).clamp(1.0, 10_080.0)));
        }
        let what = format!("The {title} calendar \"{cname}\" and its bookings");
        let made = setup_made(&ctx, &mut api.notes, "calendars.create", Value::Object(made_input), &format!("calendar-{sid}"), &what).await?;
        let Some(made_id) = made.get("id").and_then(Value::as_str) else {
            api.plan.calendars.insert(sid, Value::Null);
            continue;
        };
        api.plan.calendars.insert(sid.clone(), json!(made_id));
        keep_link(&ctx, &api, &import_id, "calendar", &sid, made_id, true).await?;
    }
    let value_choice = choices_of(&input, "customValues");
    for v in list_of(proposal.get("customValues")) {
        let sid = js_text(v.get("sourceId"));
        let action = chosen(&value_choice, &sid, "action").or(v.get("action")).and_then(Value::as_str);
        if action != Some("create") || !matches!(v.get("customValueId"), Some(Value::Null)) {
            continue;
        }
        let what = format!("The {title} custom value \"{}\"", js_text(v.get("name")));
        let made = setup_made(
            &ctx,
            &mut api.notes,
            "custom-values.create",
            json!({ "name": field(v, "name"), "value": field(v, "value") }),
            &format!("custom-value-{sid}"),
            &what,
        )
        .await?;
        if let Some(made_id) = made.get("id").and_then(Value::as_str) {
            keep_link(&ctx, &api, &import_id, "custom-value", &sid, made_id, true).await?;
        }
    }
    if api.kinds.iter().any(|k| k == "contact") && api.kinds.iter().any(|k| k == "company") {
        let listed = read(&ctx, "records.link-labels.list", json!({}), "link-labels").await?;
        if !list_of(listed.get("labels")).iter().any(company_contact) {
            let label = json!({ "name": "employee", "otherName": "company", "fromKind": "contact", "toKind": "company", "fromMany": true, "toMany": true });
            setup_made(&ctx, &mut api.notes, "records.link-labels.create", label, "link-label", "The link between Contacts and their Companies").await?;
        }
    }
    let totals = setup.get("totals");
    let total: f64 = api.kinds.iter().map(|k| totals.and_then(|t| t.get(k)).filter(|v| !v.is_null()).and_then(Value::as_f64).unwrap_or(0.0)).sum();
    let now = iso_ms(ctx.now());
    let empty = api.kinds.is_empty();
    let mut data = Map::new();
    data.insert("status".into(), json!(if empty { "finished" } else { "running" }));
    data.insert("source".into(), json!(title));
    data.insert("fileName".into(), json!(format!("{title}: {}", js_text(conn.get("business").and_then(|b| b.get("name"))))));
    data.insert("fileSha256".into(), json!(""));
    data.insert("format".into(), json!("api"));
    data.insert("total".into(), z::number_value(total));
    data.insert("written".into(), json!(0));
    data.insert("skipped".into(), json!(0));
    data.insert("byKind".into(), json!({}));
    data.insert("startedBy".into(), acting_user(&ctx.tenant).map_or(Value::Null, Value::String));
    data.insert("startedAt".into(), json!(now));
    data.insert("finishedAt".into(), if empty { json!(now) } else { Value::Null });
    data.insert("removedAt".into(), Value::Null);
    data.insert("api".into(), serde_json::to_value(&api).map_err(|e| Error::other(e.to_string()))?);
    let imp = create(&ctx, NewObject::new(IMPORT_KIND, Value::Object(data)).with_id(import_id)).await?;
    if !empty {
        let mut event = Map::new();
        event.insert("importId".into(), json!(imp.id));
        import_event(&ctx, STARTED, &imp.id, event);
    }
    import_out(&ctx, &imp).await
}

async fn resume(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let resumed = |done: bool| json!({ "resumed": done });
    if !take_due(db_of(&ctx)?, &js_text(input.get("eventId"))).await? {
        return Ok(kept(&ctx, resumed(false)));
    }
    let Some(record_id) = input.get("recordId").and_then(Value::as_str) else { return Ok(kept(&ctx, resumed(false))) };
    let imp = find_here(&ctx, IMPORT_KIND, record_id, true, false).await?;
    let Some(imp) =
        imp.filter(|i| i.text("status") == Some("running") && i.get("api").is_some_and(|api| !matches!(api.get("waiting"), Some(Value::Null))))
    else {
        return Ok(kept(&ctx, resumed(false)));
    };
    let mut api = match imp.get("api") {
        Some(Value::Object(api)) => api.clone(),
        _ => Map::new(),
    };
    api.insert("waiting".into(), Value::Null);
    let mut data = imp.data_map();
    data.insert("api".into(), Value::Object(api));
    save(&ctx, &imp, Value::Object(data)).await?;
    let mut event = Map::new();
    event.insert("importId".into(), json!(imp.id));
    import_event(&ctx, "platform.import.continued", &imp.id, event);
    Ok(resumed(true))
}

fn choice(extra: Vec<(&'static str, z::Schema)>) -> z::Schema {
    let mut shape = vec![("sourceId", z::string().min(1).max(300)), ("action", action())];
    shape.extend(extra);
    z::array(z::object(shape)).max(2000).optional()
}

fn connect_tool() -> Tool {
    static DESCRIPTION: LazyLock<String> = LazyLock::new(|| {
        let [funnels, hubspot] = (*SOURCES).map(source_title);
        format!("Connects {funnels} or {hubspot} to this Sub-account with its key, so an import can bring its Records here: a {hubspot} private app's token, or a {funnels} private integration token with the id of the {funnels} sub-account it reads. The source checks the key first; it is kept sealed and only its last four characters are shown again. Connecting the same business again replaces its key.")
    });
    platform_tool(Tool {
        name: "imports.sources.connect",
        title: "Connect another CRM to import from",
        description: &DESCRIPTION,
        input: z::object([
            ("source", z::enumeration(SOURCES.as_slice())),
            ("token", not_a_guess(z::string().trim().min(8).max(4000))),
            ("businessId", z::string().trim().min(1).max(200).optional()),
        ]),
        output: z::object([("connection", connection())]),
        scope: ToolScope::SubAccount,
        tables: vec!["platform_objects"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Disconnect it with imports.sources.disconnect, which deletes the key."),
        permission: Permission { module: "settings", action: RoleAction::ManageSettings },
        sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
        examples: vec![json!({ "source": "hubspot", "token": EXAMPLE_SOURCE_KEY })],
        handler: handler(connect),
        ..defaults()
    })
}

fn list_tool() -> Tool {
    platform_tool(Tool {
        name: "imports.sources.list",
        title: "List connected CRMs to import from",
        description: "The CRMs connected to this Sub-account to import from: each source, the business there, the last four characters of its key, and whether the source still takes it; and every source an import can read (available), with what its key needs.",
        input: z::object([]),
        output: z::object([
            ("connections", z::array(connection())),
            (
                "available",
                z::array(z::object([
                    ("source", z::enumeration(SOURCES.as_slice())),
                    ("title", z::string()),
                    ("businessId", z::boolean()),
                    ("hint", z::string()),
                ])),
            ),
        ]),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "settings", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(list_connections),
        ..defaults()
    })
}

fn disconnect_tool() -> Tool {
    platform_tool(Tool {
        name: "imports.sources.disconnect",
        title: "Disconnect a CRM imported from",
        description: "Deletes the key of a connected CRM. An import from it that is still running stops at its next page; what it brought stays.",
        input: z::object([("id", id())]),
        output: connection(),
        scope: ToolScope::SubAccount,
        tables: vec!["platform_objects"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Connect it again with its key."),
        permission: Permission { module: "settings", action: RoleAction::ManageSettings },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(disconnect),
        ..defaults()
    })
}

fn preview_tool() -> Tool {
    platform_tool(Tool {
        name: "imports.sources.preview",
        title: "Preview an import from another CRM",
        description: "Reads how a connected CRM's business is set up and proposes how it maps here: its users to the Users with the same email (what they own comes in owned by them), its custom fields, pipelines and calendars to the ones here of the same name or to be made, and its custom values to be made where none of that name is here. imports.sources.start takes the proposal, with any choice changed.",
        input: z::object([("connectionId", id())]),
        output: proposal(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "settings", action: RoleAction::ManageSettings },
        calls: Some(Calls::Only(SETUP_READS.to_vec())),
        examples: vec![json!({ "connectionId": EXAMPLE_ID })],
        handler: handler(preview),
        ..defaults()
    })
}

fn start_tool() -> Tool {
    platform_tool(Tool {
        name: "imports.sources.start",
        title: "Start an import from another CRM",
        description: "Starts bringing a connected CRM's Records into this Sub-account: its Companies, Contacts (with custom fields, tags and Do Not Disturb as it recorded them), Opportunities in their pipelines and stages, appointments, notes and tasks, and their past messages and calls (with the calls' recordings when kinds names them), which show on the Contact and open no conversation, as imports.sources.preview proposes unless a choice here changes it (a user's User, a field, pipeline or calendar matched, made or left out). The custom fields, pipelines, calendars and custom values it makes are made now, as you; the Records come in the background as the Import, which sends, charges and deletes nothing and starts no workflow. A Record brought before is updated, never added twice; what was changed, removed or deleted here since stays as it is here. A Contact here with the same email or phone is matched. imports.get shows the progress and what was skipped, with why; imports.remove takes back what it made within 30 days. Starting while it runs answers it; an import its source stopped goes on where it stopped.",
        input: z::object([
            ("connectionId", id()),
            ("kinds", z::array(z::enumeration(&SOURCE_KINDS)).min(1).optional().describe("The kinds of Record to bring; every kind the source has when absent, except recording: the calls' recordings come only when it is named, with call. One it does not have is refused.")),
            ("users", z::array(z::object([("sourceId", z::string().min(1).max(300)), ("userId", id().nullable())])).max(2000).optional()),
            ("fields", choice(vec![("key", z::string().max(200).optional())])),
            ("pipelines", choice(vec![("pipelineId", id().optional())])),
            ("calendars", choice(vec![("calendarId", id().optional())])),
            ("customValues", choice(vec![])),
        ]),
        output: import_schema(),
        scope: ToolScope::SubAccount,
        tables: vec!["platform_objects", "platform_import_links"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Remove the import with imports.remove: what it made goes to the trash."),
        permission: Permission { module: "settings", action: RoleAction::ManageSettings },
        calls: Some(Calls::Only(SETUP_READS.iter().chain(START_CALLS.iter()).copied().collect())),
        examples: vec![json!({ "connectionId": EXAMPLE_ID })],
        handler: handler(start),
        ..defaults()
    })
}

fn resume_tool() -> Tool {
    platform_tool(Tool {
        name: RESUME_TOOL,
        title: "Run an import again once its source can answer",
        description: "The platform's own timer: an import from another CRM whose source could not answer runs again when the source said to ask again.",
        input: due_event(),
        output: z::object([("resumed", z::boolean())]),
        scope: ToolScope::SubAccount,
        principals: vec![PrincipalKind::System],
        tables: vec!["platform_objects"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "settings", action: RoleAction::Edit },
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": RESUME_DUE,
            "recordKind": IMPORT_KIND,
            "recordId": EXAMPLE_ID,
            "data": {},
            "activityId": null,
            "occurredAt": "2026-11-09T10:00:00.000Z",
        })],
        handler: handler(resume),
        ..defaults()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![connect_tool(), list_tool(), disconnect_tool(), preview_tool(), start_tool(), resume_tool()]
}

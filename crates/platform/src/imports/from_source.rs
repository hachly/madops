// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::LazyLock;

use madops_base::context::{BusinessEventInput, CallResult, Ctx, NestedCallOptions, OutsideAgain, OutsideOptions, kept};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::js::{date_parse, js_keys, truthy};
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::uuidv7;
use madops_base::record::{acting_user, db_of, invalid, not_found, rows};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::shared::js::{iso_string, number as js_number, slice, to_lower, trim as js_trim};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::history::{IMPORT_FINISHED, IMPORT_KIND};
use super::out::{import_out, import_schema};
use crate::sources::port::{ImportSources, SOURCE_FIELD_TYPES, SOURCE_KINDS, SOURCES, SourceError, source_keys, source_title};
use crate::sources::sources_of;
use crate::store::{NewObject, PlatformObject, create, find_here, list, save};
use crate::util::{EXAMPLE_ID, defaults, id, instant, platform_of, platform_tool};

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

pub const RUN_CALLS: [&str; 22] = [
    "contacts.list",
    "contacts.create",
    "contacts.update",
    "records.tags.add",
    "consent.withdraw",
    "companies.create",
    "companies.update",
    "companies.list",
    "companies.contacts.link",
    "companies.settings.get",
    "records.link-labels.list",
    "records.links.add",
    "opportunities.create",
    "opportunities.update",
    "opportunities.move",
    "opportunities.status.set",
    "calendars.history.add",
    "records.notes.create",
    "records.notes.update",
    "tasks.statuses.get",
    "tasks.create",
    "tasks.update",
];
const SETUP_READS: [&str; 6] = ["users.list", "custom-fields.list", "pipelines.list", "calendars.list", "custom-values.list", "records.link-labels.list"];
const START_CALLS: [&str; 5] = ["custom-fields.create", "pipelines.create", "calendars.create", "custom-values.create", "records.link-labels.create"];
pub const REMOVE_CALLS: [&str; 7] = ["calendars.history.remove", "records.notes.delete", "pipelines.delete", "records.bulk.start", "calendars.delete", "custom-fields.delete", "custom-values.delete"];

const LEAVABLE: [&str; 17] =
    ["fields", "phone", "email", "address", "dateOfBirth", "timeZone", "city", "domain", "value", "expectedCloseDate", "dueAt", "ownerId", "assigneeIds", "companyName", "source", "lastName", "tags"];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Plan {
    users: Map<String, Value>,
    fields: Map<String, Value>,
    pipelines: Map<String, Value>,
    calendars: Map<String, Value>,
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

fn input_text(input: &Value, key: &str) -> String {
    input.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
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
        ("parentId", z::string().nullable()),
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
    out.insert("parentId".into(), field(d, "parentId"));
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
    if let Some(parent_id) = present(c, "parentId") {
        out.insert("parentId".into(), parent_id);
    }
    Value::Object(out)
}

enum Asked {
    Ok(Value),
    Unavailable { reason: String, retry_after_ms: i64 },
    Failed { reason: String, refused: bool },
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
    }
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
    })
}

#[derive(Clone, Debug)]
struct Link {
    target_id: String,
    made_by: Option<String>,
}

const LINKS_OF: &str = "SELECT l.kind, l.source_id, l.target_id, l.made_by::text FROM platform_import_links l
       JOIN unnest($4::text[], $5::text[]) AS w(kind, source_id) ON w.kind = l.kind AND w.source_id = l.source_id
      WHERE l.sub_account_id = $1 AND l.account_id = tenancy.account_id() AND l.source = $2 AND l.business_id = $3";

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
        out.insert(format!("{}:{}", r.string("kind"), r.string("source_id")), Link { target_id: r.string("target_id"), made_by: r.str("made_by") });
    }
    Ok(out)
}

const KEEP_LINK: &str = "INSERT INTO platform_import_links (sub_account_id, account_id, source, business_id, kind, source_id, target_id, made_by, last_import)
     VALUES ($1, tenancy.account_id(), $2, $3, $4, $5, $6, $7, $8)
     ON CONFLICT (sub_account_id, account_id, source, business_id, kind, source_id) DO UPDATE
       SET target_id = EXCLUDED.target_id, last_import = EXCLUDED.last_import,
           made_by = CASE WHEN EXCLUDED.made_by IS NOT NULL THEN EXCLUDED.made_by ELSE platform_import_links.made_by END";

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
            Self::Refused(error) => error.message.clone(),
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
    label: Option<Option<String>>,
    done_status: Option<Option<String>>,
}

impl Run<'_> {
    fn note(&mut self, text: String) {
        note_on(&mut self.api.notes, text);
    }

    fn linked(&self, kind: &str, source_id: Option<&Value>) -> Option<Link> {
        if matches!(source_id, Some(Value::Null)) {
            return None;
        }
        self.links.get(&format!("{kind}:{}", js_text(source_id))).cloned()
    }

    fn owner(&self, source_user_id: Option<&Value>) -> Option<String> {
        if matches!(source_user_id, Some(Value::Null)) {
            return None;
        }
        self.api.plan.users.get(&js_text(source_user_id)).and_then(Value::as_str).map(str::to_owned)
    }

    async fn keep(&self, kind: &str, source_id: &str, target_id: &str, made: bool) -> Result<(), Error> {
        keep_link(self.ctx, &self.api, &self.import_id, kind, source_id, target_id, made).await
    }
}

async fn call(ctx: &Ctx, name: &str, input: Value, key: &str) -> Result<Value, Fail> {
    match ctx.tools().call_with(name, input, nested(key)).await? {
        CallResult::Ok { data, .. } => Ok(data_of(data)),
        CallResult::Err(error) => Err(Fail::Refused(error)),
    }
}

async fn lenient(run: &mut Run<'_>, name: &str, input: Map<String, Value>, key: &str, what: &str) -> Result<Value, Fail> {
    match call(run.ctx, name, Value::Object(input.clone()), key).await {
        Err(Fail::Refused(error)) if error.code == ErrorCode::InvalidInput => {
            let fields = error.fields.clone().unwrap_or_default();
            let mut drop: Vec<String> = Vec::new();
            for f in &fields {
                let first = f.path.split('.').next().unwrap_or_default().to_owned();
                if input.contains_key(&first) && LEAVABLE.contains(&first.as_str()) && !drop.contains(&first) {
                    drop.push(first);
                }
            }
            if drop.is_empty() {
                return Err(Fail::Refused(error));
            }
            let said = fields.first().map_or_else(|| error.message.clone(), |f| f.message.clone());
            run.note(format!("Some {what} values {} held were left out where we could not take them ({}): {said}", run.title, drop.join(", ")));
            let rest: Map<String, Value> = input.into_iter().filter(|(k, _)| !drop.contains(k)).collect();
            call(run.ctx, name, Value::Object(rest), &format!("{key}-again")).await
        }
        other => other,
    }
}

fn id_of(data: &Value) -> Result<String, Fail> {
    data.get("id").and_then(Value::as_str).map(str::to_owned).ok_or(Fail::Skip("The module answered no id for it."))
}

async fn updated(run: &mut Run<'_>, link: Option<&Link>, name: &str, input: Map<String, Value>, key: &str, what: &str) -> Result<bool, Fail> {
    let Some(link) = link else { return Ok(false) };
    let mut full = Map::new();
    full.insert("id".into(), json!(link.target_id));
    full.extend(input);
    match lenient(run, name, full, key, what).await {
        Ok(_) => Ok(true),
        Err(Fail::Refused(error)) if error.code == ErrorCode::NotFound => Ok(false),
        Err(other) => Err(other),
    }
}

fn is_date_prefix(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() >= 10 && b[..4].iter().all(u8::is_ascii_digit) && b[4] == b'-' && b[5..7].iter().all(u8::is_ascii_digit) && b[7] == b'-' && b[8..10].iter().all(u8::is_ascii_digit)
}

fn field_value(kind: &str, raw: &Value) -> Result<Option<Value>, Error> {
    let text = |v: &Value| -> String {
        match v {
            Value::String(s) => s.clone(),
            Value::Number(_) | Value::Bool(_) => z::value_string(v),
            Value::Null => String::new(),
            other => stringify(other),
        }
    };
    let items: Vec<String> = match raw {
        Value::Array(values) => values.iter().map(text).collect(),
        other => vec![text(other)],
    }
    .into_iter()
    .filter(|v| !js_trim(v).is_empty())
    .collect();
    let Some(first) = items.first().cloned() else { return Ok(None) };
    Ok(match kind {
        "number" | "money" => {
            let n = js_number(&first.chars().filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect::<String>());
            n.is_finite().then(|| z::number_value(n))
        }
        "checkbox" => Some(Value::Bool(["true", "yes", "1", "on", "checked"].contains(&to_lower(js_trim(&first)).as_str()))),
        "date" => {
            if is_date_prefix(&first) {
                return Ok(Some(json!(first[..10])));
            }
            let n = js_number(&first);
            let at = if n.is_finite() && first.len() >= 10 && first.bytes().all(|b| b.is_ascii_digit()) { Some(n) } else { date_parse(&first).map(|ms| ms as f64) };
            match at {
                None => None,
                Some(at) => Some(json!(slice(&js_iso(at)?, 0, Some(10)))),
            }
        }
        "multiple-choice" => Some(json!(items.iter().flat_map(|v| v.split([',', ';'])).map(|v| js_trim(v).to_owned()).filter(|v| !v.is_empty()).collect::<Vec<_>>())),
        "single-choice" => Some(json!(js_trim(&first))),
        _ => Some(json!(slice(&items.join(", "), 0, Some(10_000)))),
    })
}

fn fields_of(api: &ApiImport, values: Option<&Value>, object: &str) -> Result<Option<Value>, Error> {
    let mut out = Map::new();
    if let Some(Value::Object(values)) = values {
        for source_id in js_keys(values) {
            let Some(target) = api.plan.fields.get(source_id).filter(|t| truthy(t)) else { continue };
            if target.get("object").and_then(Value::as_str) != Some(object) {
                continue;
            }
            if let Some(value) = field_value(target.get("type").and_then(Value::as_str).unwrap_or_default(), &values[source_id])? {
                out.insert(js_text(target.get("key")), value);
            }
        }
    }
    Ok((!out.is_empty()).then_some(Value::Object(out)))
}

fn address_of(a: Option<&Value>) -> Option<Value> {
    let a = a.filter(|a| !a.is_null())?;
    if matches!(a.get("line1"), Some(Value::Null)) || matches!(a.get("country"), Some(Value::Null)) {
        return None;
    }
    let mut out = Map::new();
    out.insert("lines".into(), json!([field(a, "line1")]));
    out.insert("city".into(), present(a, "city").unwrap_or_else(|| json!("")));
    for key in ["region", "postalCode", "country"] {
        if let Some(value) = a.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    Some(Value::Object(out))
}

async fn write_company(run: &mut Run<'_>, c: &Value) -> Result<&'static str, Fail> {
    let cid = js_text(c.get("id"));
    let address = c.get("address").filter(|a| truthy(a));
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
        ("fields", fields_of(&run.api, c.get("fields"), "company")?),
    ]);
    let link = run.linked("company", c.get("id"));
    if updated(run, link.as_ref(), "companies.update", values.clone(), &format!("company-{cid}"), "Company").await? {
        run.keep("company", &cid, link.as_ref().map_or("", |l| l.target_id.as_str()), false).await?;
        return Ok("updated");
    }
    let mut input = values.clone();
    input.extend(defined(vec![("ownerId", run.owner(c.get("ownerId")).map(Value::String))]));
    let attempt: Result<&'static str, Fail> = async {
        let made = lenient(run, "companies.create", input, &format!("company-{cid}-new"), "Company").await?;
        let id = id_of(&made)?;
        run.keep("company", &cid, &id, true).await?;
        let made_by = Some(run.import_id.clone());
        run.links.insert(format!("company:{cid}"), Link { target_id: id, made_by });
        Ok("made")
    }
    .await;
    match attempt {
        Err(Fail::Refused(error))
            if error.code == ErrorCode::InvalidInput && error.fields.as_ref().is_some_and(|f| f.iter().any(|f| f.path == "domain")) && values.contains_key("domain") =>
        {
            let filter = json!({ "field": "domain", "op": "is", "value": present(c, "domain").unwrap_or_else(|| json!("")) });
            let found = call(run.ctx, "companies.list", json!({ "filter": filter, "limit": 1 }), &format!("company-{cid}-find")).await?;
            let Some(first) = list_of(found.get("companies")).first().filter(|f| truthy(f)) else { return Err(Fail::Refused(error)) };
            let first_id = js_text(first.get("id"));
            run.keep("company", &cid, &first_id, false).await?;
            run.links.insert(format!("company:{cid}"), Link { target_id: first_id, made_by: None });
            Ok("updated")
        }
        other => other,
    }
}

async fn contact_holding(run: &Run<'_>, c: &Value, cid: &str) -> Result<Option<String>, Fail> {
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
    let listed = call(run.ctx, "contacts.list", json!({ "filter": { "any": any }, "limit": 1, "count": false }), &format!("contact-{cid}-find")).await?;
    Ok(list_of(listed.get("contacts")).first().and_then(|c| c.get("id")).and_then(Value::as_str).map(str::to_owned))
}

async fn link_company(run: &mut Run<'_>, contact_id: &str, c: &Value, cid: &str) -> Result<(), Fail> {
    let Some(company) = run.linked("company", c.get("companyId")) else { return Ok(()) };
    if run.label.is_none() {
        let settings = call(run.ctx, "companies.settings.get", json!({}), "company-settings").await.unwrap_or_else(|_| json!({}));
        let chosen = settings.get("linkLabelId").and_then(Value::as_str).map(str::to_owned);
        let listed = call(run.ctx, "records.link-labels.list", json!({}), "link-labels").await?;
        let labels: Vec<&Value> = list_of(listed.get("labels")).iter().filter(|l| company_contact(l)).collect();
        let pick = |found: Option<&&Value>| found.and_then(|l| l.get("id")).and_then(Value::as_str).map(str::to_owned);
        let label = chosen
            .as_deref()
            .and_then(|chosen| pick(labels.iter().find(|l| l.get("id").and_then(Value::as_str) == Some(chosen))))
            .or_else(|| pick(labels.iter().find(|l| l.get("automatic").is_some_and(truthy))))
            .or_else(|| pick(labels.first()));
        run.label = Some(label);
    }
    let Some(Some(label)) = run.label.clone() else {
        run.note("Contacts were not linked to their Companies: add a link label between Contacts and Companies, then start the import again.".to_owned());
        return Ok(());
    };
    match call(run.ctx, "records.links.add", json!({ "fromId": contact_id, "toId": company.target_id, "labelId": label }), &format!("contact-{cid}-company")).await {
        Ok(_) | Err(Fail::Refused(_)) => Ok(()),
        Err(other) => Err(other),
    }
}

fn dnd_channels(item: &Value) -> Vec<String> {
    let dnd = item.get("dnd");
    if dnd.and_then(|d| d.get("all")).is_some_and(truthy) {
        return vec!["all".to_owned()];
    }
    list_of(dnd.and_then(|d| d.get("channels"))).iter().map(z::value_string).collect()
}

async fn write_contact(run: &mut Run<'_>, c: &Value) -> Result<&'static str, Fail> {
    let cid = js_text(c.get("id"));
    let fields = fields_of(&run.api, c.get("fields"), "contact")?;
    let own = defined(vec![
        ("firstName", present(c, "firstName")),
        ("lastName", present(c, "lastName")),
        ("companyName", present(c, "companyName")),
        ("city", c.get("address").and_then(|a| present(a, "city"))),
        ("address", address_of(c.get("address"))),
        ("dateOfBirth", present(c, "dateOfBirth")),
        ("timeZone", present(c, "timeZone")),
        ("fields", fields),
    ]);
    let reach = defined(vec![("email", c.get("email").and_then(Value::as_str).map(|e| json!(to_lower(e)))), ("phone", present(c, "phone"))]);
    let link = run.linked("contact", c.get("id"));
    let mut outcome = "updated";
    let mut is_new = false;
    let mut update = own.clone();
    if link.as_ref().is_some_and(|l| l.made_by.as_deref().is_some_and(|m| !m.is_empty())) {
        update.extend(reach.clone());
    }
    let mut id: Option<String> = None;
    if updated(run, link.as_ref(), "contacts.update", update, &format!("contact-{cid}"), "Contact").await? {
        id = link.as_ref().map(|l| l.target_id.clone());
    }
    let tags = list_of(c.get("tags"));
    let id = match id {
        Some(id) => {
            run.keep("contact", &cid, &id, false).await?;
            id
        }
        None => {
            let id = match contact_holding(run, c, &cid).await? {
                Some(held) => {
                    let mut input = Map::new();
                    input.insert("id".into(), json!(held));
                    input.extend(own.clone());
                    lenient(run, "contacts.update", input, &format!("contact-{cid}-matched"), "Contact").await?;
                    run.keep("contact", &cid, &held, false).await?;
                    held
                }
                None => {
                    let mut input = own.clone();
                    input.extend(reach.clone());
                    input.extend(defined(vec![
                        ("ownerId", run.owner(c.get("ownerId")).map(Value::String)),
                        ("source", Some(present(c, "source").unwrap_or_else(|| json!(format!("{} import", run.title))))),
                        ("tags", (!tags.is_empty()).then(|| Value::Array(tags.to_vec()))),
                    ]));
                    let made = lenient(run, "contacts.create", input, &format!("contact-{cid}-new"), "Contact").await?;
                    let id = id_of(&made)?;
                    outcome = "made";
                    is_new = true;
                    run.keep("contact", &cid, &id, true).await?;
                    id
                }
            };
            let made_by = if is_new { Some(run.import_id.clone()) } else { None };
            run.links.insert(format!("contact:{cid}"), Link { target_id: id.clone(), made_by });
            id
        }
    };
    if !is_new && !tags.is_empty() {
        call(run.ctx, "records.tags.add", json!({ "recordId": id, "tags": tags }), &format!("contact-{cid}-tags")).await?;
    }
    for channel in dnd_channels(c) {
        let key = format!("{cid}:{channel}");
        if run.links.contains_key(&format!("consent:{key}")) {
            continue;
        }
        let mut input = Map::new();
        input.insert("contactId".into(), json!(id));
        if channel != "all" {
            input.insert("channel".into(), json!(channel));
        }
        input.insert("method".into(), json!("import"));
        input.insert("note".into(), json!(format!("Do Not Disturb in {}, brought by an import", run.title)));
        let attempt: Result<(), Fail> = async {
            let done = call(run.ctx, "consent.withdraw", Value::Object(input), &format!("contact-{cid}-dnd-{channel}")).await?;
            let entry = done.get("entry").and_then(|e| e.get("id")).and_then(Value::as_str).map(str::to_owned);
            run.keep("consent", &key, entry.as_deref().unwrap_or(&id), false).await?;
            run.links.insert(format!("consent:{key}"), Link { target_id: id.clone(), made_by: None });
            Ok(())
        }
        .await;
        match attempt {
            Ok(()) => {}
            Err(Fail::Refused(error)) => {
                let lacks = if channel == "email" { "email" } else { "phone" };
                run.note(format!("A Do Not Disturb {} recorded could not be kept for a Contact with no {lacks}: {}", run.title, error.message));
            }
            Err(other) => return Err(other),
        }
    }
    if !matches!(c.get("companyId"), Some(Value::Null)) && (is_new || link.is_none()) {
        link_company(run, &id, c, &cid).await?;
    }
    Ok(outcome)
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
    let values = defined(vec![
        ("name", Some(json!(slice(o.get("name").and_then(Value::as_str).unwrap_or_default(), 0, Some(300))))),
        ("value", value),
        ("ownerId", run.owner(o.get("ownerId")).map(Value::String)),
        ("expectedCloseDate", present(o, "closeDate")),
        ("fields", fields_of(&run.api, o.get("fields"), "opportunity")?),
    ]);
    let pipeline_id = field(&pipeline, "pipelineId");
    let status = field(o, "status");
    let link = run.linked("opportunity", o.get("id"));
    if let Some(link) = &link
        && updated(run, Some(link), "opportunities.update", values.clone(), &format!("opportunity-{oid}"), "Opportunity").await?
    {
        let steps = [
            ("opportunities.move", json!({ "id": link.target_id, "pipelineId": pipeline_id, "stageId": stage_id })),
            ("opportunities.status.set", json!({ "id": link.target_id, "status": status })),
        ];
        for (name, input) in steps {
            match call(run.ctx, name, input, &format!("opportunity-{oid}-{name}")).await {
                Ok(_) => {}
                Err(Fail::Refused(error)) => run.note(format!("Some Opportunities brought before kept their stage or status here: {}", error.message)),
                Err(other) => return Err(other),
            }
        }
        run.keep("opportunity", &oid, &link.target_id, false).await?;
        return Ok("updated");
    }
    let mut input = values;
    input.insert("pipelineId".into(), pipeline_id);
    input.insert("stageId".into(), stage_id);
    input.insert("status".into(), status);
    input.extend(defined(vec![
        ("contactId", contact_id.map(Value::String)),
        ("companyId", company_id.map(Value::String)),
        ("source", Some(json!(format!("{} import", run.title)))),
    ]));
    let made = lenient(run, "opportunities.create", input, &format!("opportunity-{oid}-new"), "Opportunity").await?;
    let id = id_of(&made)?;
    run.keep("opportunity", &oid, &id, true).await?;
    let made_by = Some(run.import_id.clone());
    run.links.insert(format!("opportunity:{oid}"), Link { target_id: id, made_by });
    Ok("made")
}

async fn write_appointment(run: &mut Run<'_>, a: &Value) -> Result<&'static str, Fail> {
    let aid = js_text(a.get("id"));
    let Some(calendar_id) = run.api.plan.calendars.get(&js_text(a.get("calendarId"))).filter(|c| truthy(c)).cloned() else {
        return Err(Fail::Skip("Its calendar was left out of the import."));
    };
    let Some(contact_id) = run.linked("contact", a.get("contactId")).map(|l| l.target_id) else { return Err(Fail::Skip("Its Contact was not brought.")) };
    if run.linked("appointment", a.get("id")).is_some() {
        return Ok("updated");
    }
    let external = format!("{}:{}:{aid}", run.api.source_name, run.api.business_id());
    let input = defined(vec![
        ("calendarId", Some(calendar_id)),
        ("contactId", Some(json!(contact_id))),
        ("startsAt", a.get("startsAt").cloned()),
        ("endsAt", present(a, "endsAt")),
        ("title", present(a, "title").map(|t| json!(slice(&z::value_string(&t), 0, Some(200))))),
        ("status", a.get("status").cloned()),
        ("externalId", Some(json!(slice(&external, 0, Some(200))))),
    ]);
    let made = call(run.ctx, "calendars.history.add", Value::Object(input), &format!("appointment-{aid}")).await?;
    let id = id_of(&made)?;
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
    if updated(run, link.as_ref(), "records.notes.update", update, &format!("note-{nid}"), "note").await? {
        return Ok("updated");
    }
    let record_ids = about(run, n.get("about"));
    if record_ids.is_empty() {
        return Err(Fail::Skip("The Records it is about were not brought."));
    }
    let made = call(run.ctx, "records.notes.create", json!({ "recordIds": record_ids, "body": body }), &format!("note-{nid}-new")).await?;
    let id = id_of(&made)?;
    run.keep("note", &nid, &id, true).await?;
    Ok("made")
}

async fn write_task(run: &mut Run<'_>, t: &Value) -> Result<&'static str, Fail> {
    let tid = js_text(t.get("id"));
    let values = defined(vec![("title", t.get("title").cloned()), ("description", present(t, "body")), ("dueAt", present(t, "dueAt"))]);
    let link = run.linked("task", t.get("id"));
    if updated(run, link.as_ref(), "tasks.update", values.clone(), &format!("task-{tid}"), "Task").await? {
        return Ok("updated");
    }
    let done = t.get("done").is_some_and(truthy);
    if done && run.done_status.is_none() {
        let statuses = call(run.ctx, "tasks.statuses.get", json!({}), "task-statuses").await?;
        run.done_status =
            Some(list_of(statuses.get("statuses")).iter().find(|s| s.get("done").is_some_and(truthy)).and_then(|s| s.get("id")).and_then(Value::as_str).map(str::to_owned));
    }
    let assignee = run.owner(t.get("ownerId"));
    let mut input = values;
    input.insert("recordIds".into(), json!(about(run, t.get("about"))));
    if let Some(assignee) = assignee.filter(|a| !a.is_empty()) {
        input.insert("assigneeIds".into(), json!([assignee]));
    }
    if let Some(Some(status)) = run.done_status.as_ref().filter(|_| done)
        && !status.is_empty()
    {
        input.insert("statusId".into(), json!(status));
    }
    let made = lenient(run, "tasks.create", input, &format!("task-{tid}-new"), "Task").await?;
    let id = id_of(&made)?;
    run.keep("task", &tid, &id, true).await?;
    Ok("made")
}

async fn write_item(run: &mut Run<'_>, item: &Value) -> Result<&'static str, Fail> {
    match item.get("kind").and_then(Value::as_str) {
        Some("company") => write_company(run, item).await,
        Some("contact") => write_contact(run, item).await,
        Some("opportunity") => write_opportunity(run, item).await,
        Some("appointment") => write_appointment(run, item).await,
        Some("note") => write_note(run, item).await,
        _ => write_task(run, item).await,
    }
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
                want("company", item.get("companyId"));
                for channel in dnd_channels(item) {
                    want("consent", Some(&json!(format!("{}:{channel}", js_text(item.get("id"))))));
                }
            }
            "opportunity" => {
                want("contact", item.get("contactId"));
                want("company", item.get("companyId"));
            }
            "appointment" => want("contact", item.get("contactId")),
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
        Some("note") => text("body").map(|b| slice(&b, 0, Some(80))),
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
            fresh.insert("skipped".into(), json!(0));
            fresh
        }
    };
    let n = c.get(what).and_then(Value::as_f64).unwrap_or(f64::NAN) + 1.0;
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
        let (kind, cursor) = (kind.clone(), start.cursor.clone());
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
    let items = list_of(page.get("items"));
    let links = links_of(ctx, &api, &wanted_for(items)).await?;
    let title = source_title(&api.source_name);
    let mut run = Run { ctx, import_id: imp.id.clone(), api, title, links, label: None, done_status: None };
    for item in items {
        if item.get("kind").and_then(Value::as_str) != Some(kind.as_str()) {
            continue;
        }
        match write_item(&mut run, item).await {
            Ok(outcome) => counted(&mut run.api, &kind, outcome),
            Err(Fail::Other(error)) => return Err(error),
            Err(fail) => {
                counted(&mut run.api, &kind, "skipped");
                if run.api.problems.len() < MAX_PROBLEMS {
                    let name = name_of(item).map_or(Value::Null, |n| json!(slice(&n, 0, Some(200))));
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

const MADE_LINKS: &str = "SELECT kind, target_id FROM platform_import_links
      WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND made_by = $2 AND kind <> 'consent' ORDER BY kind, target_id";
const FORGET_MADE: &str = "DELETE FROM platform_import_links WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND made_by = $2 AND kind <> 'consent'";

async fn removing(ctx: &Ctx, name: &str, input: Value, key: &str, ignore_gone: bool) -> Result<(), Error> {
    match ctx.tools().call_with(name, input, nested(key)).await? {
        CallResult::Ok { .. } => Ok(()),
        CallResult::Err(error) if ignore_gone && error.code == ErrorCode::NotFound => Ok(()),
        CallResult::Err(error) => Err(ToolError { message: format!("Nothing was removed: {}", error.message), ..error }.into()),
    }
}

pub async fn remove_from_source(ctx: &Ctx, imp: &PlatformObject) -> Result<Value, Error> {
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
            let input = json!({ "kind": kind, "selection": { "ids": ids }, "action": { "type": "delete" } });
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
    let saved = save(ctx, imp, Value::Object(data)).await?;
    import_out(ctx, &saved).await
}

async fn connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let name = input_text(&input, "source");
    let source = sources_of(&platform_of(&ctx)?).get(&name).cloned();
    let title = source_title(&name);
    let token = input_text(&input, "token");
    let business_id = input.get("businessId").and_then(Value::as_str).filter(|s| !s.is_empty());
    let parent_id = input.get("parentId").and_then(Value::as_str).filter(|s| !s.is_empty());
    let mut credential = Map::new();
    credential.insert("token".into(), json!(token));
    if let Some(business_id) = business_id {
        credential.insert("businessId".into(), json!(business_id));
    }
    if let Some(parent_id) = parent_id {
        credential.insert("parentId".into(), json!(parent_id));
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
    };
    if !answer.get("ok").is_some_and(truthy) {
        let path = if business_id.is_some() { "businessId" } else { "token" };
        return Err(invalid(path, format!("{title} did not take the key: {}", js_text(answer.get("reason")))).into());
    }
    if let Some(choose) = answer.get("choose") {
        return Ok(kept(&ctx, json!({ "connection": null, "businesses": choose })));
    }
    let db = db_of(&ctx)?;
    let business = field(&answer, "business");
    let filter = "o.sub_account_id = $2 AND o.data->>'source' = $3 AND o.data->'business'->>'id' = $4";
    let same =
        list(db, CONNECTION_KIND, filter, &[Param::from(ctx.tenant.sub_account_id.clone()), Param::from(name.as_str()), Param::from(js_text(business.get("id")))]).await?.into_iter().next();
    if let Some(same) = &same {
        let same_parent = match (same.get("parentId"), parent_id) {
            (Some(Value::Null), None) => true,
            (Some(Value::String(held)), Some(given)) => held == given,
            _ => false,
        };
        if same.text("status") == Some("connected") && !matches!(same.get("secretId"), Some(Value::Null)) && same_parent {
            let held = match secret_id_of(same) {
                Some(secret_id) => secrets::get(db, &secret_id, KEY_PURPOSE).await?,
                None => None,
            };
            if held.as_deref() == Some(token.as_str()) {
                return Ok(kept(&ctx, json!({ "connection": connection_out(same), "businesses": [] })));
            }
        }
    }
    let secret_id = secrets::put(db, PutSecret { purpose: KEY_PURPOSE.to_owned(), value: token.clone(), sub_account_id: None }).await?;
    let mut data = Map::new();
    data.insert("source".into(), json!(name));
    data.insert("business".into(), business);
    data.insert("parentId".into(), parent_id.map_or(Value::Null, |p| json!(p)));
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
        return Ok(json!({ "connection": connection_out(&saved), "businesses": [] }));
    }
    let made = create(&ctx, NewObject::new(CONNECTION_KIND, Value::Object(data))).await?;
    Ok(json!({ "connection": connection_out(&made), "businesses": [] }))
}

async fn list_connections(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = list(db_of(&ctx)?, CONNECTION_KIND, "o.sub_account_id = $2", &[Param::from(ctx.tenant.sub_account_id.clone())]).await?;
    let connections: Vec<Value> = all.iter().filter(|c| c.text("status") != Some("disconnected")).map(connection_out).collect();
    let available: Vec<Value> = SOURCES
        .iter()
        .map(|source| {
            let keys = source_keys(source);
            json!({ "source": source, "title": source_title(source), "businessId": keys.business_id, "parentId": keys.parent_id, "hint": keys.hint })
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

async fn preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (conn, token) = connected(&ctx, &input_text(&input, "connectionId")).await?;
    let setup = setup_of(&ctx, &conn, &token).await?;
    Ok(propose(&conn, &setup, &read_ours(&ctx).await?))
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
    let kinds: Vec<String> = SOURCE_KINDS
        .iter()
        .filter(|k| setup_kinds.iter().any(|s| s == *k) && wanted.as_ref().is_none_or(|w| w.iter().any(|x| x == *k)))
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
        waiting: None,
        failures: 0,
    };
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
            api.plan.fields.insert(sid, json!({ "key": field(here, "key"), "type": field(here, "type"), "object": object }));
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
        api.plan.fields.insert(sid.clone(), json!({ "key": made_key, "type": field(f, "type"), "object": object }));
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
        made_input.insert("timeZone".into(), source.and_then(|s| present(s, "timeZone")).unwrap_or_else(|| json!("UTC")));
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
        format!("Connects {funnels} or {hubspot} to this Sub-account with its key, so an import can bring its Records here: a {hubspot} private app's token, or a {funnels} private integration token with the id of the {funnels} sub-account it reads. A {funnels} key of the account above several sub-accounts (with that account's id as parentId) answers them in businesses to choose from, keeping nothing; call again with the one chosen as businessId. The source checks the key first; it is kept sealed and only its last four characters are shown again. Connecting the same business again replaces its key.")
    });
    platform_tool(Tool {
        name: "imports.sources.connect",
        title: "Connect another CRM to import from",
        description: &DESCRIPTION,
        input: z::object([
            ("source", z::enumeration(SOURCES.as_slice())),
            ("token", z::string().trim().min(8).max(4000)),
            ("businessId", z::string().trim().min(1).max(200).optional()),
            ("parentId", z::string().trim().min(1).max(200).optional()),
        ]),
        output: z::object([("connection", connection().nullable()), ("businesses", z::array(business()))]),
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
                    ("parentId", z::boolean()),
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
        description: "Starts bringing a connected CRM's Records into this Sub-account: its Companies, Contacts (with custom fields, tags and Do Not Disturb as it recorded them), Opportunities in their pipelines and stages, appointments, notes and tasks, as imports.sources.preview proposes unless a choice here changes it (a user's User, a field, pipeline or calendar matched, made or left out). The custom fields, pipelines, calendars and custom values it makes are made now, as you; the Records come in the background as the Import, which sends, charges and deletes nothing and starts no workflow. A Record brought before is updated, never added twice, and a Contact here with the same email or phone is matched. imports.get shows the progress and what was skipped, with why; imports.remove takes back what it made within 30 days. Starting while it runs answers it; an import its source stopped goes on where it stopped.",
        input: z::object([
            ("connectionId", id()),
            ("kinds", z::array(z::enumeration(&SOURCE_KINDS)).min(1).optional().describe("The kinds of Record to bring; every kind the source has when absent.")),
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

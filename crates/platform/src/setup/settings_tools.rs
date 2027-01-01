// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::json::iso_ms;
use madops_base::kit::{LinkedCopy, NamedBy, linked_copy, names_id};
use madops_base::record::kinds::KINDS;
use madops_base::record::merge::CUSTOM_VALUE_FIELD;
use madops_base::record::references::{USED_BY_READS, used_by};
use madops_base::record::running_ads::PLAN_END_SETTING;
use madops_base::record::schemas::{PURPOSE, RECORD_KIND};
use madops_base::record::util::PRINCIPALS;
use madops_base::record::{db_of, forbidden, invalid, not_found};
use madops_base::roles::{Role, allows};
use madops_base::seams::declared::payments::OrdersDue;
use madops_base::seams::engine::due_event;
use madops_base::shared::js::is_space;
use madops_base::shared::postal_address::country_code;
use madops_base::shared::wall_clock::{TIME_ZONE_WANTED, date_of, is_full_time_zone_name};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::business_hours::{BUSINESS_HOURS, business_hours, business_hours_value, dates_out, dates_that_differ, hours_text, hours_words};
use crate::settings::{GEMINI_SEARCH_SETTING, GENERAL_SETTINGS, SETTINGS, SettingDef, SettingRead, own_setting, read_setting, setting_def, setting_here, write_setting};
use crate::store::{FindOptions, NewObject, PlatformObject, create, find, list, list_all, save, save_as};
use crate::util::{EXAMPLE_ID, PEOPLE, defaults, id, platform_tool, role_here, setup_copied};
use madops_base::json::str_of as text;
use crate::store::opt;

fn sees(role: Option<&Role>, def: &SettingDef) -> bool {
    role.is_some_and(|role| allows(role, def.module, RoleAction::View) || allows(role, def.module, RoleAction::ManageSettings))
}

fn changes(role: Option<&Role>, def: &SettingDef) -> bool {
    role.is_some_and(|role| allows(role, def.module, RoleAction::ManageSettings))
}

fn score(def: &SettingDef, query: &str) -> (i64, String) {
    let q = query.to_lowercase();
    let words: Vec<&str> = q.split(is_space).filter(|w| !w.is_empty()).collect();
    let mut names = vec![def.name];
    names.extend(def.aliases.iter().copied());
    let mut best = (0, String::new());
    for (i, name) in names.iter().enumerate() {
        let n = name.to_lowercase();
        let s = if n == q {
            100
        } else if n.contains(&q) {
            80
        } else if !words.is_empty() && words.iter().all(|w| n.contains(w)) {
            60
        } else if words.iter().any(|w| w.chars().count() > 2 && n.contains(w)) {
            20
        } else {
            0
        };
        let weighted = s - if i == 0 { 0 } else { 5 };
        if s > 0 && weighted > best.0 {
            best = (weighted, (*name).to_owned());
        }
    }
    if best.0 == 0 {
        let mut dashed = String::new();
        let mut in_space = false;
        for c in q.chars() {
            if is_space(c) {
                if !in_space {
                    dashed.push('-');
                }
                in_space = true;
            } else {
                dashed.push(c);
                in_space = false;
            }
        }
        if def.key.contains(&dashed) {
            best = (40, def.key.to_owned());
        }
    }
    best
}

fn locale() -> z::Schema {
    z::string().regex("^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$", None)
}

fn record_label() -> z::Schema {
    z::object([("kind", z::string()), ("singular", z::string()), ("plural", z::string()), ("locale", z::string())])
}

fn cap(word: &str) -> String {
    let mut units = word.encode_utf16();
    match units.next() {
        None => String::new(),
        Some(first) => {
            let head = String::from_utf16_lossy(&[first]).to_uppercase();
            format!("{head}{}", String::from_utf16_lossy(&units.collect::<Vec<u16>>()))
        }
    }
}

fn default_labels() -> Vec<Value> {
    KINDS.iter().map(|(kind, spec)| json!({ "kind": kind, "singular": cap(&spec.word), "plural": cap(&spec.words), "locale": "en" })).collect()
}

fn labels_with(overrides: &Value) -> Vec<Value> {
    let own = overrides.as_array().cloned().unwrap_or_default();
    let mut base = default_labels();
    for label in own {
        let kind = label.get("kind").cloned();
        match base.iter().position(|l| l.get("kind").cloned() == kind) {
            Some(at) => base[at] = label,
            None => base.push(label),
        }
    }
    base
}

const CUSTOM_VALUE: &str = "custom-value";

fn custom_value() -> z::Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("value", z::string()),
        ("reference", z::string()),
        ("source", z::enumeration(&["sub-account", "account"])),
        ("locked", z::boolean()),
    ])
}

fn value_out(object: &PlatformObject, copy: Option<&LinkedCopy>) -> Value {
    let (linked, locked, following) = copy.map_or((false, false, false), |c| (c.linked, c.locked, c.following));
    let account = object.sub_account_id.is_none() || (linked && following);
    json!({
        "id": object.id,
        "name": object.get("name").cloned().unwrap_or(Value::Null),
        "value": object.get("value").cloned().unwrap_or(Value::Null),
        "reference": format!("{{{{ custom_values.{} }}}}", object.id),
        "source": if account { "account" } else { "sub-account" },
        "locked": object.get("locked") == Some(&Value::Bool(true)) || locked,
    })
}

async fn value_shown(ctx: &Ctx, object: &PlatformObject) -> Result<Value, Error> {
    if object.sub_account_id.is_none() {
        return Ok(value_out(object, None));
    }
    let copy = linked_copy(ctx, &object.id).await?;
    Ok(value_out(object, Some(&copy)))
}

async fn live_value(ctx: &Ctx, id: &str, lock: bool) -> Result<PlatformObject, Error> {
    find(db_of(ctx)?, CUSTOM_VALUE, id, FindOptions { lock, ..FindOptions::default() }).await?.ok_or_else(|| not_found().into())
}

async fn refuse_value_name(ctx: &Ctx, name: &str, except: Option<&str>) -> Result<(), Error> {
    let clash = list(
        db_of(ctx)?,
        CUSTOM_VALUE,
        "lower(o.data->>'name') = lower($2) AND o.id IS DISTINCT FROM $3::uuid AND o.sub_account_id IS NOT DISTINCT FROM $4::uuid",
        &[Param::from(name), opt(except), opt(ctx.tenant.sub_account_id.as_deref())],
    )
    .await?;
    if let Some(first) = clash.first() {
        let shown = first.text("name").unwrap_or(name);
        return Err(invalid("name", format!("A custom value named \"{shown}\" already exists. Choose another name.")).into());
    }
    Ok(())
}

const TIME_ZONE: &str = "general.time-zone";
const CLIENT_READ: &str = "clients.get";
const CLIENT_WRITE: &str = "clients.update";

fn client_field(key: &str) -> Option<&'static str> {
    match key {
        TIME_ZONE => Some("timeZone"),
        "general.business-name" => Some("name"),
        _ => None,
    }
}

fn called(result: CallResult) -> Result<Option<Value>, Error> {
    match result {
        CallResult::Ok { data, .. } => Ok(Some(data)),
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(None),
        CallResult::Err(error) => Err(error.into()),
    }
}

async fn client_zone(ctx: &Ctx, key: &str) -> Result<Option<SettingRead>, Error> {
    let (Some(id), Some(field)) = (ctx.tenant.sub_account_id.clone(), client_field(key)) else { return Ok(None) };
    let Some(client) = called(ctx.tools().call(CLIENT_READ, json!({ "id": id })).await?)? else { return Ok(None) };
    let locked = client.get("locked").and_then(Value::as_array).is_some_and(|l| l.iter().any(|f| f.as_str() == Some(field)));
    Ok(Some(SettingRead { value: client.get(field).cloned().unwrap_or(Value::Null), source: if locked { "account" } else { "sub-account" }, locked, sources: None }))
}

fn hours_in(saved: &Value, time_zone: &str) -> Option<Value> {
    let value = business_hours_value().parse(saved).ok().filter(|_| !saved.is_null())?;
    Some(json!({ "timeZone": time_zone, "weekly": value.get("weekly"), "exceptions": value.get("exceptions") }))
}

pub struct HoursOfBusiness;

#[async_trait::async_trait]
impl madops_base::seams::declared::platform::BusinessHoursOf for HoursOfBusiness {
    async fn of(&self, db: &Db, account_id: &str, sub_account_id: &str, now: i64) -> Result<Value, Error> {
        let read = read_setting(db, account_id, Some(sub_account_id), BUSINESS_HOURS).await?;
        if read.value.is_null() {
            return Ok(Value::Null);
        }
        let zone = db.query_opt("SELECT time_zone FROM client_settings WHERE sub_account_id = $1 AND account_id = $2", &[Param::from(sub_account_id), Param::from(account_id)]).await?.and_then(|row| row.str("time_zone"));
        let time_zone = zone.as_deref().filter(|z| !z.is_empty()).unwrap_or("UTC");
        let Some(mut hours) = hours_in(&read.value, time_zone) else { return Ok(Value::Null) };
        hours["exceptions"] = json!(dates_that_differ(&hours, &date_of(now, time_zone)));
        Ok(hours)
    }

    async fn in_words(&self, db: &Db, account_id: &str, sub_account_id: &str, now: i64) -> Result<Option<String>, Error> {
        let hours = self.of(db, account_id, sub_account_id, now).await?;
        let Some(zone) = hours.get("timeZone").and_then(Value::as_str) else { return Ok(None) };
        let (week, tail) = hours_words(&hours, &date_of(now, zone), 3);
        Ok(Some(format!("{week}.{tail}")))
    }
}

async fn business_hours_here(ctx: &Ctx) -> Result<Value, Error> {
    let read = setting_here(ctx, BUSINESS_HOURS).await?;
    let own = match client_zone(ctx, TIME_ZONE).await? {
        Some(zone) => zone.value,
        None => setting_here(ctx, TIME_ZONE).await?.value,
    };
    let time_zone = own.as_str().filter(|z| !z.is_empty()).unwrap_or("UTC").to_owned();
    let Some(hours) = hours_in(&read.value, &time_zone) else { return Ok(json!({ "hours": null, "text": null, "dates": [], "source": read.source })) };
    let today = date_of(ctx.now(), &time_zone);
    Ok(json!({ "text": hours_text(&hours, &today, 10), "dates": dates_that_differ(&hours, &today), "hours": hours, "source": read.source }))
}

async fn set_client_zone(ctx: &Ctx, key: &str, value: &str) -> Result<bool, Error> {
    let (Some(id), Some(field)) = (ctx.tenant.sub_account_id.clone(), client_field(key)) else { return Ok(false) };
    let mut input = Map::new();
    input.insert("id".into(), json!(id));
    input.insert(field.into(), json!(value));
    Ok(called(ctx.tools().call(CLIENT_WRITE, Value::Object(input)).await?)?.is_some())
}

const DATE_FORMATS: [&str; 3] = ["month-day-year", "day-month-year", "year-month-day"];

fn general_value(key: &str, raw: &str) -> Result<String, Error> {
    let value = crate::util::js_trim(raw).to_owned();
    match key {
        "general.time-zone" => {
            if !is_full_time_zone_name(&value) {
                return Err(invalid("value", TIME_ZONE_WANTED).into());
            }
        }
        "general.date-format" => {
            if !DATE_FORMATS.contains(&value.as_str()) {
                return Err(invalid("value", format!("Choose one of: {}.", DATE_FORMATS.join(", "))).into());
            }
        }
        "general.number-format" | "general.language" => {
            if locale().parse(&json!(value)).is_err() {
                return Err(invalid("value", format!("\"{raw}\" is not a locale. Use one such as en or fr-CA.")).into());
            }
        }
        "general.business-name" => {
            if value.encode_utf16().count() > 200 {
                return Err(invalid("value", "A business name is at most 200 characters.").into());
            }
        }
        PLAN_END_SETTING => {
            if value != "pause" && value != "keep" {
                return Err(invalid("value", "Choose pause or keep.").into());
            }
        }
        _ => {}
    }
    Ok(value)
}

const RETENTION_KINDS: [&str; 6] = ["activity-log", "message-events", "message-bodies", "recordings", "transcripts", "workflow-history"];

fn keep() -> z::Schema {
    z::union(vec![z::number().int().positive(), z::literal(json!("kept"))])
}

struct Retention {
    default: Value,
    maximum: Value,
    choices: Vec<Value>,
}

fn retention(kind: &str) -> Retention {
    let kept_ = || json!("kept");
    match kind {
        "activity-log" | "message-events" => Retention { default: json!(365), maximum: json!(730), choices: vec![json!(90), json!(180), json!(365), json!(730)] },
        "message-bodies" => Retention { default: kept_(), maximum: kept_(), choices: vec![json!(90), json!(180), json!(365), json!(730), kept_()] },
        "recordings" | "transcripts" => Retention { default: kept_(), maximum: kept_(), choices: vec![json!(30), json!(90), json!(180), json!(365), kept_()] },
        _ => Retention { default: json!(90), maximum: json!(365), choices: vec![json!(30), json!(90), json!(180), json!(365)] },
    }
}

fn retention_removers(kind: &str) -> &'static [&'static str] {
    match kind {
        "activity-log" => &["activity-log.purge"],
        "message-events" | "message-bodies" => &["conversations.retention.purge", "email.retention.purge"],
        "recordings" | "transcripts" => &["phone.retention.purge", "conversations.retention.purge"],
        _ => &["workflows.history.purge"],
    }
}

fn retention_by(tool: &str) -> &'static [&'static str] {
    match tool {
        "activity-log.purge" => &["keepDays"],
        "email.retention.purge" | "workflows.history.purge" => &["before", "keepDays"],
        _ => &["before"],
    }
}

const DAY_MS: i64 = 86_400_000;

fn source_schema() -> z::Schema {
    z::enumeration(&["default", "sub-account", "account"])
}

fn retention_row() -> z::Schema {
    z::object([
        ("kind", z::enumeration(&RETENTION_KINDS)),
        ("keep", keep()),
        ("maximum", keep()),
        ("choices", z::array(keep())),
        ("source", z::enumeration(&["default", "sub-account", "account"])),
        ("locked", z::boolean()),
    ])
}

async fn retention_row_of(ctx: &Ctx, kind: &str) -> Result<Value, Error> {
    let read = setting_here(ctx, &format!("retention.{kind}")).await?;
    let spec = retention(kind);
    let keep = if read.source == "default" { spec.default } else { read.value.clone() };
    let mut choices = spec.choices;
    if !choices.contains(&keep) {
        let at = choices.iter().position(|c| c.as_f64().is_none_or(|days| Some(days) > keep.as_f64())).unwrap_or(choices.len());
        choices.insert(at, keep.clone());
    }
    Ok(json!({ "kind": kind, "keep": keep, "maximum": spec.maximum, "choices": choices, "source": read.source, "locked": read.locked }))
}

const EU: [&str; 27] = ["AT", "BE", "BG", "HR", "CY", "CZ", "DK", "EE", "FI", "FR", "DE", "GR", "HU", "IE", "IT", "LV", "LT", "LU", "MT", "NL", "PL", "PT", "RO", "SK", "SI", "ES", "SE"];

fn rule_country() -> z::Schema {
    z::string().trim().to_upper_case().refine(
        |code: &Value| {
            let code = code.as_str().unwrap_or("");
            code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase()) && (code == "EU" || country_code(code).is_some())
        },
        "A country is a two-letter ISO code, such as FR, or EU for its member states.",
    )
}

fn email_tracking_rule() -> z::Schema {
    z::object([
        ("purpose", PURPOSE.clone().optional()),
        ("countries", z::array(rule_country()).min(1).max(250).optional()),
        ("opens", z::boolean().optional()),
        ("clicks", z::boolean().optional()),
    ])
}

fn tracking() -> z::Schema {
    z::object([
        ("opens", z::boolean()),
        ("clicks", z::boolean()),
        ("marketingOpens", z::boolean()),
        ("marketingClicks", z::boolean()),
        ("callRecording", z::boolean()),
        ("transcription", z::boolean()),
        ("emailAddress", z::boolean()),
        ("marketingUnsubscribe", z::boolean()),
        ("bulkUnsubscribe", z::boolean()),
        ("emailRules", z::array(email_tracking_rule()).max(50)),
    ])
}

const BACK_TO_DEFAULT: [&str; 4] = ["opens", "clicks", "marketingOpens", "marketingClicks"];

fn tracking_change() -> z::Schema {
    z::object([
        ("opens", z::boolean().nullable().optional()),
        ("clicks", z::boolean().nullable().optional()),
        ("marketingOpens", z::boolean().nullable().optional()),
        ("marketingClicks", z::boolean().nullable().optional()),
        ("callRecording", z::boolean().optional()),
        ("transcription", z::boolean().optional()),
        ("emailAddress", z::boolean().optional()),
        ("marketingUnsubscribe", z::boolean().optional()),
        ("bulkUnsubscribe", z::boolean().optional()),
        ("emailRules", z::array(email_tracking_rule()).max(50).optional()),
    ])
}

async fn tracking_here(ctx: &Ctx) -> Result<Value, Error> {
    Ok(read_setting(db_of(ctx)?, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), "tracking").await?.value)
}

fn covers(rule: &Value, purpose: &str, country: Option<&str>) -> bool {
    if let Some(wanted) = rule.get("purpose").and_then(Value::as_str) {
        if wanted != purpose {
            return false;
        }
    }
    let Some(countries) = rule.get("countries").and_then(Value::as_array) else { return true };
    country.is_some_and(|country| countries.iter().filter_map(Value::as_str).any(|c| c == country || (c == "EU" && EU.contains(&country))))
}

fn tracks(tracking: &SettingRead, which: &str, purpose: &str, country: Option<&str>) -> bool {
    let rules = tracking.value.get("emailRules").and_then(Value::as_array).cloned().unwrap_or_default();
    if let Some(rule) = rules.iter().find(|rule| rule.get(which).is_some_and(|v| !v.is_null()) && covers(rule, purpose, country)) {
        return rule.get(which) == Some(&Value::Bool(true));
    }
    let chosen = |field: &str| tracking.sources.as_ref().and_then(|s| s.get(field)).and_then(Value::as_str).unwrap_or(tracking.source) != "default";
    let on = |field: &str| tracking.value.get(field) == Some(&Value::Bool(true));
    let marketing = if which == "opens" { "marketingOpens" } else { "marketingClicks" };
    match purpose {
        "marketing" if !chosen(marketing) && chosen(which) => on(which),
        "marketing" => on(marketing),
        _ => on(which),
    }
}

pub const EMAIL_TRACKING: &str = "tracking.email.get";

async fn search_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let role = role_here(&ctx).await?;
    let query = text(&input, "query").unwrap_or("");
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(10).max(0) as usize;
    let mut hits: Vec<(&SettingDef, i64, String)> = SETTINGS
        .iter()
        .filter(|def| sees(role.as_ref(), def))
        .map(|def| {
            let (s, matched) = score(def, query);
            (def, s, matched)
        })
        .filter(|hit| hit.1 > 0)
        .collect();
    hits.sort_by(|a, b| b.1.cmp(&a.1));
    let results: Vec<Value> = hits
        .into_iter()
        .take(limit)
        .map(|(def, _, matched)| json!({ "key": def.key, "name": def.name, "matched": matched, "area": def.area, "path": def.path }))
        .collect();
    let ask = results.is_empty();
    Ok(json!({ "results": results, "askAssistant": ask }))
}

async fn get_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(def) = setting_def(text(&input, "key").unwrap_or("")) else { return Err(not_found().into()) };
    let role = role_here(&ctx).await?;
    if !def.every_tool && !sees(role.as_ref(), def) {
        return Err(forbidden(format!("Your Role may not view {}.", def.name), None).into());
    }
    let read = match client_zone(&ctx, def.key).await? {
        Some(read) => read,
        None => setting_here(&ctx, def.key).await?,
    };
    let value = if def.key == "record-labels" { json!(labels_with(&read.value)) } else { read.value.clone() };
    let mut out = Map::new();
    out.insert("key".into(), json!(def.key));
    out.insert("name".into(), json!(def.name));
    out.insert("value".into(), value);
    out.insert("source".into(), json!(read.source));
    out.insert("locked".into(), json!(read.locked));
    out.insert("editable".into(), json!(changes(role.as_ref(), def) && !read.locked && !(def.key == PLAN_END_SETTING && ctx.tenant.sub_account_id.is_some())));
    if let Some(sources) = &read.sources {
        out.insert("sources".into(), Value::Object(sources.clone()));
    }
    Ok(Value::Object(out))
}

async fn gemini_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let enabled = input.get("enabled").cloned().unwrap_or(Value::Bool(false));
    write_setting(&ctx, GEMINI_SEARCH_SETTING, enabled.clone()).await?;
    Ok(json!({ "enabled": enabled }))
}

async fn labels_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let read = read_setting(db, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), "record-labels").await?;
    let current = labels_with(&read.value);
    let kind = text(&input, "kind").unwrap_or("").to_owned();
    for other in &current {
        if text(other, "kind") == Some(kind.as_str()) {
            continue;
        }
        for path in ["singular", "plural"] {
            let given = text(&input, path).unwrap_or("");
            let word = given.to_lowercase();
            if text(other, "singular").unwrap_or("").to_lowercase() == word || text(other, "plural").unwrap_or("").to_lowercase() == word {
                return Err(invalid(path, format!("\"{given}\" is taken: it is the name of {} ({}). Choose another name.", text(other, "plural").unwrap_or(""), text(other, "kind").unwrap_or(""))).into());
            }
        }
    }
    let own: Vec<Value> = match (&read.value, read.source) {
        (Value::Array(items), "sub-account") => items.iter().filter(|l| text(l, "kind") != Some(kind.as_str())).cloned().collect(),
        _ => Vec::new(),
    };
    let next = json!({ "kind": kind, "singular": text(&input, "singular").unwrap_or(""), "plural": text(&input, "plural").unwrap_or(""), "locale": text(&input, "locale").unwrap_or("en") });
    let is_default = default_labels().into_iter().find(|l| text(l, "kind") == Some(kind.as_str()));
    let same_as_default = is_default.is_some_and(|d| d.get("singular") == next.get("singular") && d.get("plural") == next.get("plural") && text(&next, "locale") == Some("en"));
    let value = if same_as_default {
        own
    } else {
        let mut all = own;
        all.push(next);
        all
    };
    write_setting(&ctx, "record-labels", json!(value)).await?;
    Ok(json!({ "labels": labels_with(&json!(value)) }))
}

async fn value_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let name = text(&input, "name").unwrap_or("").to_owned();
    refuse_value_name(&ctx, &name, None).await?;
    let made = create(&ctx, NewObject::new(CUSTOM_VALUE, json!({ "name": name, "value": input.get("value").cloned().unwrap_or(Value::Null) }))).await?;
    Ok(value_out(&made, None))
}

async fn value_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = live_value(&ctx, text(&input, "id").unwrap_or(""), true).await?;
    if found.sub_account_id.is_none() || found.get("locked") == Some(&Value::Bool(true)) {
        return Err(forbidden("The Account set this value, so it cannot be changed here.", None).into());
    }
    let current = found.text("name").unwrap_or("").to_owned();
    if let Some(name) = text(&input, "name") {
        if name.to_lowercase() != current.to_lowercase() {
            refuse_value_name(&ctx, name, Some(&found.id)).await?;
        }
    }
    let mut next = found.data_map();
    next.insert("name".into(), json!(text(&input, "name").unwrap_or(&current)));
    let value = input.get("value").cloned().unwrap_or_else(|| found.get("value").cloned().unwrap_or(Value::Null));
    next.insert("value".into(), value);
    let saved = save(&ctx, &found, Value::Object(next)).await?;
    let out = value_out(&saved, None);
    Ok(if saved.version == found.version { kept(&ctx, out) } else { out })
}

async fn value_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = live_value(&ctx, text(&input, "id").unwrap_or(""), true).await?;
    if found.sub_account_id.is_none() {
        return Err(forbidden("The Account set this value, so it cannot be deleted here.", None).into());
    }
    let used = used_by(&ctx, "custom-value", &found.id, Some(&format!("{CUSTOM_VALUE_FIELD}{}", found.id))).await?;
    if !used.is_empty() {
        let names = used.iter().map(|one| format!("the {} '{}'", text(one, "kind").unwrap_or("").replace('-', " "), text(one, "name").unwrap_or(""))).collect::<Vec<_>>().join(", ");
        return Err(invalid("id", format!("'{}' is used in {names}. Remove it there first, then delete it.", found.text("name").unwrap_or(""))).into());
    }
    let saved = save_as(&ctx, &found, found.data.clone(), Some(true)).await?;
    Ok(value_out(&saved, None))
}

async fn value_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = live_value(&ctx, text(&input, "id").unwrap_or(""), false).await?;
    value_shown(&ctx, &found).await
}

async fn value_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let values = list_all(db_of(&ctx)?, CUSTOM_VALUE).await?;
    let mut custom_values = Vec::new();
    for value in &values {
        custom_values.push(value_shown(&ctx, value).await?);
    }
    let hours = business_hours_here(&ctx).await?;
    Ok(json!({ "customValues": custom_values, "businessHours": hours.get("text").cloned().unwrap_or(Value::Null) }))
}

async fn retention_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut settings = Vec::new();
    for kind in RETENTION_KINDS {
        settings.push(retention_row_of(&ctx, kind).await?);
    }
    Ok(json!({ "settings": settings }))
}

fn js_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => madops_base::json::stringify(other),
    }
}

async fn retention_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let kind = text(&input, "kind").unwrap_or("").to_owned();
    let keep = input.get("keep").cloned().unwrap_or(Value::Null);
    let spec = retention(&kind);
    let over = match spec.maximum.as_i64() {
        None => false,
        Some(maximum) => keep.as_str() == Some("kept") || keep.as_f64().is_some_and(|k| k > maximum as f64),
    };
    if over {
        return Err(invalid("keep", format!("That is longer than the platform maximum: {kind} is kept at most {} days.", js_string(&spec.maximum))).into());
    }
    let taken_over = ctx.tenant.principal.kind == PrincipalKind::System;
    if !taken_over && !spec.choices.iter().any(|c| madops_base::json::same_value(c, &keep)) {
        return Err(invalid("keep", format!("Choose one of: {}.", spec.choices.iter().map(js_string).collect::<Vec<_>>().join(", "))).into());
    }
    write_setting(&ctx, &format!("retention.{kind}"), keep).await?;
    retention_row_of(&ctx, &kind).await
}

async fn tracking_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let own = own_setting(db_of(&ctx)?, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), "tracking").await?;
    let mut merged = match own {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    if let Value::Object(given) = &input {
        for (key, value) in given {
            if value.is_null() && BACK_TO_DEFAULT.contains(&key.as_str()) {
                merged.remove(key);
            } else {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    write_setting(&ctx, "tracking", Value::Object(merged)).await?;
    tracking_here(&ctx).await
}

async fn email_tracking(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let tracking = read_setting(db_of(&ctx)?, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), "tracking").await?;
    let purpose = text(&input, "purpose").unwrap_or("");
    let country = text(&input, "country");
    let on = |field: &str| tracking.value.get(field) == Some(&Value::Bool(true));
    Ok(json!({
        "opens": tracks(&tracking, "opens", purpose, country),
        "clicks": tracks(&tracking, "clicks", purpose, country),
        "address": on("emailAddress"),
        "unsubscribe": on(if purpose == "marketing" { "marketingUnsubscribe" } else { "bulkUnsubscribe" }),
    }))
}

async fn general_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let key = text(&input, "key").unwrap_or("").to_owned();
    let value = general_value(&key, text(&input, "value").unwrap_or(""))?;
    if key == PLAN_END_SETTING && ctx.tenant.sub_account_id.is_some() {
        return Err(invalid("key", "This is set for the whole Account.").into());
    }
    if let Some(held) = client_zone(&ctx, &key).await? {
        if held.value.as_str() == Some(value.as_str()) {
            return Ok(kept(&ctx, json!({ "key": key, "value": value, "source": held.source, "locked": held.locked })));
        }
        if value.is_empty() {
            return Err(invalid("value", "A business needs a name.").into());
        }
        set_client_zone(&ctx, &key, &value).await?;
        let zone = client_zone(&ctx, &key).await?.unwrap_or(held);
        return Ok(json!({ "key": key, "value": zone.value, "source": zone.source, "locked": zone.locked }));
    }
    write_setting(&ctx, &key, json!(value)).await?;
    let read = setting_here(&ctx, &key).await?;
    Ok(json!({ "key": key, "value": js_string(&read.value), "source": read.source, "locked": read.locked }))
}

async fn hours_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    business_hours_here(&ctx).await
}

async fn hours_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let was = closed_from_today(&ctx, &business_hours_here(&ctx).await?);
    write_setting(&ctx, BUSINESS_HOURS, input.get("hours").cloned().unwrap_or(Value::Null)).await?;
    let mut set = business_hours_here(&ctx).await?;
    let closed: Vec<String> = closed_from_today(&ctx, &set).into_iter().filter(|date| !was.contains(date)).collect();
    let due = match ctx.services.seams().find::<dyn OrdersDue>() {
        Some(orders) => orders.on(&ctx, &closed).await?,
        None => Vec::new(),
    };
    if !due.is_empty() {
        set["ordersDue"] = due.into_iter().map(|(date, orders)| json!({ "date": date, "orders": orders })).collect();
    }
    Ok(set)
}

fn closed_from_today(ctx: &Ctx, read: &Value) -> Vec<String> {
    let today = date_of(ctx.now(), read["hours"]["timeZone"].as_str().unwrap_or("UTC")).to_string();
    let closed = read["dates"].as_array().into_iter().flatten().filter(|date| date["windows"].as_array().is_some_and(Vec::is_empty));
    closed.filter_map(|date| date["date"].as_str()).filter(|date| *date >= today.as_str()).map(str::to_owned).collect()
}

async fn retention_run(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let account_id = ctx.tenant.account_id.clone();
    let sub = ctx.tenant.sub_account_id.clone();
    let tools = ctx.tools();
    let mut removed: Vec<Value> = Vec::new();
    let mut chosen = false;
    for kind in RETENTION_KINDS {
        let read = read_setting(db_of(&ctx)?, &account_id, sub.as_deref(), &format!("retention.{kind}")).await?;
        let mut keep = if read.source == "default" { retention(kind).default } else { read.value.clone() };
        if kind == "recordings"
            && !read.locked
            && let Some(older) = called(tools.call("phone.retention.purge", json!({ "kind": kind, "before": iso_ms(0), "handOver": true })).await?)?
            && let Some(days) = older.get("keepDays")
            && (read.source == "default" || keep.as_f64().is_some_and(|keep| days.as_f64().is_some_and(|days| days > keep)))
        {
            keep = days.clone();
            called(tools.call("retention.set", json!({ "kind": kind, "keep": keep })).await?)?;
            chosen = true;
        }
        if keep.as_str() == Some("kept") {
            continue;
        }
        let days = keep.as_f64().unwrap_or(f64::NAN);
        let before = iso_ms(ctx.now() - (days * DAY_MS as f64) as i64);
        let mut count: f64 = 0.0;
        for tool in retention_removers(kind) {
            let by = retention_by(tool);
            let mut call = Map::new();
            call.insert("kind".into(), json!(kind));
            if by.contains(&"before") {
                call.insert("before".into(), json!(before));
            }
            if by.contains(&"keepDays") {
                call.insert("keepDays".into(), keep.clone());
            }
            match tools.call(tool, Value::Object(call)).await? {
                CallResult::Err(error) if matches!(error.code, ErrorCode::UnknownTool | ErrorCode::NotFound) => continue,
                CallResult::Err(error) => return Err(error.into()),
                CallResult::Ok { data, .. } => count += data.get("removed").and_then(Value::as_f64).unwrap_or(0.0),
            }
        }
        removed.push(json!({ "kind": kind, "before": before, "count": count }));
    }
    if removed.iter().all(|r| r.get("count").and_then(Value::as_f64) == Some(0.0)) {
        let out = json!({ "removed": removed });
        return Ok(if chosen { out } else { kept(&ctx, out) });
    }
    let mut data = Map::new();
    data.insert("removed".into(), json!(removed));
    ctx.activity.event(BusinessEventInput::new("retention.removed", data));
    Ok(json!({ "removed": removed }))
}

fn weekdays_example() -> Vec<Value> {
    ["mon", "tue", "wed", "thu", "fri"].iter().map(|day| json!({ "day": day, "windows": [{ "opens": "09:00", "closes": "17:00" }] })).collect()
}

fn hours_out() -> z::Schema {
    z::object([("hours", business_hours().nullable()), ("text", z::string().nullable()), ("dates", dates_out()), ("source", z::enumeration(&["default", "sub-account", "account"]))])
}

pub fn tools() -> Vec<Tool> {
    let view = Permission { module: "settings", action: RoleAction::View };
    let manage = Permission { module: "settings", action: RoleAction::ManageSettings };
    vec![
        platform_tool(Tool {
            name: "settings.search",
            title: "Find a setting",
            description: "Finds settings by their name or the other names people use for them, best first. Only settings your Role may view or change are listed; when nothing matches, the page offers the assistant instead.",
            input: z::object([("query", z::string().trim().min(1)), ("limit", z::coerce_number().int().min(1).max(50).optional())]),
            output: z::object([
                ("results", z::array(z::object([("key", z::string()), ("name", z::string()), ("matched", z::string()), ("area", z::enumeration(&["sub-account", "account"])), ("path", z::string())]))),
                ("askAssistant", z::boolean()),
            ]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: view,
            examples: vec![json!({ "query": "time zone" })],
            handler: handler(search_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "settings.get",
            title: "Read a setting",
            description: "Reads one setting by its key: the value in force, who set it (the Sub-account, the Account or the default), whether the Account locked it, and whether you may change it here. A setting each of whose fields follows on its own (tracking, notifications.defaults) also answers sources: who set each field (each Notification kind's ways).",
            input: z::object([("key", z::string().min(1))]),
            output: z::object([
                ("key", z::string()),
                ("name", z::string()),
                ("value", z::unknown()),
                ("source", source_schema()),
                ("locked", z::boolean()),
                ("editable", z::boolean()),
                ("sources", z::record(z::string(), z::union(vec![source_schema(), z::record(z::string(), source_schema())])).optional()),
            ]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: view,
            examples: vec![json!({ "key": "general.time-zone" })],
            includes: vec![CLIENT_READ],
            handler: handler(get_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "settings.gemini-search.set",
            title: "Allow or turn off Gemini web search",
            description: "Use this to let staff across this Account and its Sub-accounts send assistant web searches to Google, or turn that access off. Google keeps derived queries and supplied context for up to three days. Each Sub-account also needs web search enabled.",
            input: z::object([("enabled", z::boolean())]),
            output: z::object([("enabled", z::boolean())]),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::Account,
            principals: PEOPLE.to_vec(),
            permission: manage,
            examples: vec![json!({ "enabled": false })],
            handler: handler(gemini_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "settings.record-labels.set",
            title: "Rename a kind of Record",
            description: "Renames a kind of Record in this Sub-account, such as Opportunities to Deals. Only the words people see change; tools and API fields keep their names. A name another kind has is refused.",
            input: z::object([("kind", RECORD_KIND.clone()), ("singular", z::string().trim().min(1)), ("plural", z::string().trim().min(1)), ("locale", locale().optional())]),
            output: z::object([("labels", z::array(record_label()))]),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::SubAccount,
            copy: setup_copied(),
            permission: manage,
            examples: vec![
                json!({ "kind": "opportunity", "singular": "Deal", "plural": "Deals" }),
                json!({ "kind": "task", "singular": "Job", "plural": "Jobs" }),
                json!({ "kind": "opportunity", "singular": "Lead deal", "plural": "Lead deals" }),
            ],
            handler: handler(labels_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "custom-values.create",
            title: "Add a custom value",
            description: "Adds a custom value to this Sub-account, such as opening hours. Messages, emails, site pages, workflows and agent instructions insert it by its reference, which names its id, so renaming it keeps every use.",
            input: z::object([("name", z::string().trim().min(1)), ("value", z::string())]),
            output: custom_value(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::SubAccount,
            copy: setup_copied(),
            permission: manage,
            examples: vec![json!({ "name": "opening hours", "value": "9 to 17" })],
            handler: handler(value_create),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "custom-values.update",
            title: "Change a custom value",
            description: "Changes a custom value\u{2019}s name or value. Everything that inserts it shows the new value. A value the Account locked cannot be changed here.",
            input: z::object([("id", names_id(NamedBy::Read("custom-values.get".into()))), ("name", z::string().trim().min(1).optional()), ("value", z::string().optional())]),
            output: custom_value(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::SubAccount,
            copy: setup_copied(),
            permission: manage,
            examples: vec![json!({ "id": EXAMPLE_ID, "value": "8 to 16" })],
            handler: handler(value_update),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "custom-values.delete",
            title: "Delete a custom value",
            description: "Deletes a custom value from this Sub-account. A value in use cannot be deleted until its uses are removed; the refusal lists them. Undo brings it back.",
            input: z::object([("id", id())]),
            output: custom_value(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            takes_away: TakesAway::Yes,
            scope: ToolScope::SubAccount,
            copy: setup_copied(),
            permission: manage,
            includes: USED_BY_READS.to_vec(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(value_delete),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "custom-values.get",
            title: "Read a custom value",
            description: "Reads one custom value: its name, value, reference and whether the Account set it.",
            input: z::object([("id", id())]),
            output: custom_value(),
            tables: vec![],
            action_class: ActionClass::Read,
            scope: ToolScope::SubAccount,
            permission: view,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(value_get),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "custom-values.list",
            title: "List custom values",
            description: "Lists this Sub-account's custom values, its own and those the Account set, and its business hours in words (businessHours, null while none are set), which the merge field {{business.hours}} fills.",
            input: z::object([]),
            output: z::object([("customValues", z::array(custom_value())), ("businessHours", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            scope: ToolScope::SubAccount,
            permission: view,
            examples: vec![json!({})],
            includes: vec![CLIENT_READ],
            handler: handler(value_list),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "retention.get",
            title: "Read retention settings",
            description: "How long each kind of data is kept here, the choices, the platform maximum and who set it.",
            input: z::object([]),
            output: z::object([("settings", z::array(retention_row()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: view,
            examples: vec![json!({})],
            handler: handler(retention_get),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "retention.set",
            title: "Choose how long data is kept",
            description: "Sets how long one kind of data is kept, from its choices and never past the platform maximum. Data older than that is deleted by the nightly run.",
            input: z::object([("kind", z::enumeration(&RETENTION_KINDS)), ("keep", keep())]),
            output: retention_row(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            copy: setup_copied(),
            permission: manage,
            examples: vec![
                json!({ "kind": "activity-log", "keep": 180 }),
                json!({ "kind": "recordings", "keep": 90 }),
                json!({ "kind": "workflow-history", "keep": 30 }),
                json!({ "kind": "activity-log", "keep": 90 }),
            ],
            handler: handler(retention_set),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "tracking.set",
            title: "Choose email tracking, the email footer and recording",
            description: "Turns email open and click tracking, call recording and transcription on or off here. marketingOpens and marketingClicks are for marketing email (on by default); opens and clicks for one-to-one and transactional email (off by default). null returns one of those four to the default (or to the Account's choice), and all four null is marketing only again. An opens or clicks chosen before marketingOpens and marketingClicks existed still covers marketing email until those are chosen. emailRules, in order, choose open and click tracking for some email only: by Purpose, and by the recipient's country (ISO codes, or EU for its member states); the first rule that covers an email and names opens or clicks decides it. emailAddress says whether emails carry the business's postal address at the bottom, when it has one (on by default). marketingUnsubscribe says whether marketing email shows our unsubscribe link at the bottom (on by default; an email that holds an unsubscribe link of its own never gets ours too), and bulkUnsubscribe the same for other email sent to many (off by default). The Account sets them for its Sub-accounts, and a Sub-account may change its own unless the Account locked them.",
            input: tracking_change(),
            output: tracking(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            copy: setup_copied(),
            permission: manage,
            examples: vec![
                json!({ "opens": false }),
                json!({ "opens": true }),
                json!({ "marketingOpens": false }),
                json!({ "marketingClicks": true }),
                json!({ "opens": null, "clicks": null, "marketingOpens": null, "marketingClicks": null }),
                json!({ "clicks": false }),
                json!({ "clicks": true }),
                json!({ "callRecording": true }),
                json!({ "callRecording": false }),
                json!({ "transcription": true }),
                json!({ "transcription": false }),
                json!({ "emailAddress": false }),
                json!({ "marketingUnsubscribe": false }),
                json!({ "bulkUnsubscribe": true }),
                json!({ "emailRules": [{ "purpose": "marketing", "countries": ["EU"], "opens": false }] }),
                json!({ "emailRules": [] }),
            ],
            handler: handler(tracking_set),
            ..defaults()
        }),
        platform_tool(Tool {
            name: EMAIL_TRACKING,
            title: "Read the tracking and footer of an email",
            description: "Whether an email of a Purpose to a recipient in a country (none when it is not known) carries open and click tracking here: the first email rule that covers it and says so, else marketingOpens and marketingClicks for marketing email (on by default) and opens and clicks for one-to-one and transactional email (off by default). address says whether it carries the business's postal address, unsubscribe whether an email sent to many shows our unsubscribe link. Only Email's send asks it.",
            input: z::object([("purpose", PURPOSE.clone()), ("country", z::string().regex("^[A-Z]{2}$", None).optional())]),
            output: z::object([("opens", z::boolean()), ("clicks", z::boolean()), ("address", z::boolean()), ("unsubscribe", z::boolean())]),
            tables: vec![],
            action_class: ActionClass::Read,
            scope: ToolScope::SubAccount,
            principals: PRINCIPALS.to_vec(),
            nested_in: Some(vec!["email.send"]),
            permission: view,
            examples: vec![json!({ "purpose": "marketing", "country": "FR" }), json!({ "purpose": "marketing" })],
            handler: handler(email_tracking),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "settings.general.set",
            title: "Change a general setting",
            description: "Changes one of the General and Business profile settings here: the time zone (an IANA name such as Europe/London), the date format (month-day-year, day-month-year or year-month-day; never set, a Sub-account's is the one its country writes), the number format and language (a locale such as en or fr-CA), or the business name. For the whole Account only, general.plan-end-ads: what happens to a client's ads when its Client plan ends (not paid, cancelled, or its trial over) and its Sub-account is paused. keep, the default: they go on spending in its own ad account. pause: those made here are paused at their networks within about an hour (switched on later, also for plans that ended in the last three days); one that can't be is tried again for three days and named in Needs attention for as long as it runs, and resuming the Sub-account switches none back on. A setting the Account locked cannot be changed here.",
            input: z::object([("key", z::enumeration(&GENERAL_SETTINGS)), ("value", z::string())]),
            output: z::object([("key", z::string()), ("value", z::string()), ("source", z::enumeration(&["default", "sub-account", "account"])), ("locked", z::boolean())]),
            tables: vec!["platform_objects", "client_settings", "sub_accounts"],
            action_class: ActionClass::Reversible,
            copy: setup_copied(),
            permission: manage,
            examples: vec![
                json!({ "key": "general.date-format", "value": "day-month-year" }),
                json!({ "key": "general.date-format", "value": "month-day-year" }),
                json!({ "key": "general.time-zone", "value": "Europe/London" }),
                json!({ "key": "general.plan-end-ads", "value": "pause" }),
            ],
            includes: vec![CLIENT_READ, CLIENT_WRITE],
            handler: handler(general_set),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "settings.business-hours.get",
            title: "Read business hours",
            description: "This Sub-account's business hours: the open windows per day of the week and the dates that differ (a holiday closed, or other hours), in its time zone, with the same in words (text), every date that differs written out from a year ago to three years ahead (dates), and who set them (source: this Sub-account, the Account, or the default). Null while none are set. An AI agent with no working hours of its own keeps these, and so do people, Resources and Calendars that set none.",
            input: z::object([]),
            output: hours_out(),
            tables: vec![],
            action_class: ActionClass::Read,
            scope: ToolScope::SubAccount,
            permission: view,
            examples: vec![json!({})],
            includes: vec![CLIENT_READ],
            handler: handler(hours_get),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "settings.business-hours.set",
            title: "Set business hours",
            description: "Sets this Sub-account's business hours, in its time zone: for each day it opens, one or more windows (opens and closes as HH:MM; one that closes at or before it opens runs past midnight into the next day, such as 12:00 to 02:00), a day not listed being closed; and dates that differ (exceptions: a date, or date to until, with no windows is closed all day, such as a holiday; yearly brings it back every year; name says what it is). null clears them. No Calendar takes online or agent bookings on a closed date unless its opensOnClosedDays is on, though the evening before still runs to its own closing time; appointments already there stay, and calendars.bookings.list over those dates names them. Shops deliver nothing on a closed date either; orders already due on a date closed now stay due, ordersDue says how many, and payments.orders.list by deliveryDay names them. AI agents with no working hours of their own keep these, as do people, Resources and Calendars that set none, and {{business.hours}} says them in messages and agent briefs.",
            input: z::object([("hours", business_hours_value().nullable())]),
            output: hours_out().extend([("ordersDue", z::array(z::object([("date", z::string()), ("orders", z::number().int())])).optional().describe("Orders still to be delivered on the dates this closed; only for who sees orders."))]),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::SubAccount,
            copy: setup_copied(),
            permission: manage,
            examples: vec![
                json!({ "hours": {
                    "weekly": weekdays_example(),
                    "exceptions": [{ "date": "2026-12-25", "yearly": true, "windows": [], "name": "Christmas Day" }, { "date": "2027-08-02", "until": "2027-08-13", "windows": [], "name": "Summer break" }],
                } }),
                json!({ "hours": null }),
            ],
            includes: vec![CLIENT_READ],
            handler: handler(hours_set),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "retention.run",
            title: "Remove data past its retention",
            description: "For the platform's timers only: once a night, removes this Sub-account's data older than the retention chosen for it (retention.set), each kind through the module that keeps it. A kind kept for good is left alone, and so are an opt-out's minimal record and the financial records the law requires.",
            input: due_event(),
            output: z::object([("removed", z::array(z::object([("kind", z::enumeration(&RETENTION_KINDS)), ("before", z::string()), ("count", z::number().int().nonnegative())])))]),
            tables: vec!["messages", "email_messages", "email_events", "phone.objects", "platform_objects", "activity_log", "activity_log_lines", "workflow_enrollments"],
            scope: ToolScope::SubAccount,
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What the nightly run removes is gone for good."),
            principals: vec![PrincipalKind::System],
            platform_calls: vec!["retention.set"],
            purges: true,
            permission: manage,
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "privacy.retention-nightly", "recordKind": null, "recordId": null, "data": {}, "activityId": null, "occurredAt": "2027-02-04T03:00:00.000Z" })],
            handler: handler(retention_run),
            ..defaults()
        }),
    ]
}

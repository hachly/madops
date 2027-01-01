// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use madops_base::collate::locale_compare;
use madops_base::context::{BusinessEventInput, Ctx, NestedCallOptions, kept};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::identity::crypto::{hex, hmac_sha256};
use madops_base::json::iso_ms;
use madops_base::record::access::account_role_allows;
use madops_base::record::{db_of, forbidden, invalid, not_found};
use madops_base::roles::BuiltInRole;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::frames::frames_of;
use super::script_keys::{brand_key_set, sign_for_brand};
use super::{blocked_hosts, brand_of, host_of, place_brand, script_key};
use crate::store::{FindOptions, NewObject, PlatformObject, create, find, find_here, list_all, save, save_as};
use crate::util::{EXAMPLE_ID, PEOPLE, defaults, derived_id, hash, id, instant, migrator, omit, platform_of, platform_tool, require_user, role_here, scope_schema};
use madops_base::json::strings as strings_of;
use madops_base::json::text_of as text;

pub const SCRIPT: &str = "script";
pub const SCRIPT_SOURCE: &str = "script-source";
pub const ALL_SCRIPTS: &str = "scripts-all";
const MAX_SOURCE: usize = 1024 * 1024;

static HOST_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$").expect("host name pattern"));

type Data = Map<String, Value>;

fn number_text(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".to_owned(), z::value_string)
}

fn source_id_of(script_id: &str, version: &str) -> String {
    derived_id(&[SCRIPT_SOURCE, script_id, version])
}

fn number_json(n: f64) -> Value {
    if !n.is_finite() {
        Value::Null
    } else if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

fn slot() -> z::Schema {
    z::object([("slot", z::string()), ("label", z::string())])
}

fn script_version() -> z::Schema {
    z::object([
        ("version", z::number().int().min(1)),
        ("status", z::enumeration(&["draft", "waiting-approval", "running", "replaced", "rolled-back"])),
        ("hosts", z::array(z::string())),
        ("scopes", z::array(scope_schema())),
        ("slots", z::array(slot())),
        ("sizeBytes", z::number().int()),
    ])
}

fn sub_accounts() -> z::Schema {
    z::union(vec![z::object([("all", z::literal(true))]), z::object([("only", z::array(id()))]), z::object([("except", z::array(id()))])])
}

fn views() -> z::Schema {
    z::enumeration(&["sub-account", "account", "both"])
}

fn script_fields() -> Vec<(&'static str, z::Schema)> {
    vec![
        ("id", id()),
        ("name", z::string()),
        ("running", z::number().int().nullable()),
        ("versions", z::array(script_version())),
        ("switches", z::object([("on", z::boolean()), ("brandIds", z::array(id()).nullable()), ("subAccounts", sub_accounts()), ("views", views())])),
    ]
}

fn script() -> z::Schema {
    z::object(script_fields())
}

fn source_fields() -> Vec<(&'static str, z::Schema)> {
    vec![
        ("source", z::string()),
        ("hosts", z::array(z::string()).default(json!([]))),
        ("scopes", z::array(scope_schema()).default(json!([]))),
        ("slots", z::array(slot()).default(json!([]))),
    ]
}

fn data_of(s: &PlatformObject) -> Data {
    s.data_map()
}

fn versions_of(data: &Data) -> Vec<Value> {
    data.get("versions").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn same_number(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a.and_then(Value::as_f64), b.and_then(Value::as_f64)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

fn version_numbered<'a>(versions: &'a [Value], number: Option<&Value>) -> Option<&'a Value> {
    versions.iter().find(|v| same_number(v.get("version"), number))
}

fn running_version(data: &Data) -> Option<Value> {
    let versions = versions_of(data);
    version_numbered(&versions, data.get("running")).cloned()
}

fn values_of(value: Option<&Value>) -> Vec<Value> {
    value.and_then(Value::as_array).cloned().unwrap_or_default()
}

pub fn script_out(s: &PlatformObject) -> Value {
    let data = data_of(s);
    let mut out = Map::new();
    out.insert("id".into(), Value::String(s.id.clone()));
    if let Some(name) = data.get("name") {
        out.insert("name".into(), name.clone());
    }
    if let Some(running) = data.get("running") {
        out.insert("running".into(), running.clone());
    }
    if let Some(Value::Array(versions)) = data.get("versions") {
        out.insert("versions".into(), Value::Array(versions.iter().map(|v| omit(v, &["sourceHash"])).collect()));
    }
    if let Some(switches) = data.get("switches") {
        out.insert("switches".into(), switches.clone());
    }
    Value::Object(out)
}

fn check_source(input: &Value) -> Result<(), Error> {
    if input.get("source").and_then(Value::as_str).unwrap_or_default().len() > MAX_SOURCE {
        return Err(invalid("source", "A script may be at most 1 MB.").into());
    }
    if input.get("hosts").and_then(Value::as_array).map_or(0, Vec::len) > 20 {
        return Err(invalid("hosts", "A script may list at most 20 hosts.").into());
    }
    Ok(())
}

fn account_only(ctx: &Ctx) -> Result<(), Error> {
    if ctx.tenant.sub_account_id.is_some() {
        return Err(forbidden("Scripts belong to the Account; a Sub-account's own staff cannot change them.", None).into());
    }
    Ok(())
}

fn blocked_in(data: &Data, blocked: &BTreeMap<String, String>) -> Vec<String> {
    let hosts = strings_of(running_version(data).as_ref().and_then(|v| v.get("hosts")));
    let mut out: Vec<String> = Vec::new();
    for host in hosts.iter().map(|h| host_of(h)) {
        if let Some(b) = blocked.get(&host) {
            if !out.contains(b) {
                out.push(b.clone());
            }
        }
    }
    out
}

fn runs_in(data: &Data, sub_account_id: Option<&str>, brand_id: Option<&str>, all_on: &Value, blocked: &BTreeMap<String, String>) -> bool {
    let switches = data.get("switches").cloned().unwrap_or(Value::Null);
    if !madops_base::js::truthy(all_on) || !switches.get("on").is_some_and(madops_base::js::truthy) || matches!(data.get("running"), Some(Value::Null)) {
        return false;
    }
    if !blocked_in(data, blocked).is_empty() {
        return false;
    }
    if let Some(brand_ids) = switches.get("brandIds").filter(|b| !b.is_null()) {
        let listed = brand_id.is_some_and(|b| brand_ids.as_array().is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(b))));
        if !listed {
            return false;
        }
    }
    let views = switches.get("views").and_then(Value::as_str);
    let Some(sub) = sub_account_id else { return views != Some("sub-account") };
    if views == Some("account") {
        return false;
    }
    let place = switches.get("subAccounts").cloned().unwrap_or(Value::Null);
    let has = |key: &str| place.as_object().is_some_and(|o| o.contains_key(key));
    let includes = |key: &str| place.get(key).and_then(Value::as_array).is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(sub)));
    if has("all") {
        return true;
    }
    if has("only") {
        return includes("only");
    }
    !includes("except")
}

async fn approver_of(ctx: &Ctx) -> Result<Option<String>, Error> {
    if ctx.tenant.principal.kind != PrincipalKind::User || ctx.not_by_a_person() {
        return Ok(None);
    }
    let role = role_here(ctx).await?;
    let built_in = role.and_then(|r| r.built_in);
    Ok(if built_in == Some(BuiltInRole::Owner) || built_in == Some(BuiltInRole::Admin) { Some(ctx.tenant.principal.id.clone()) } else { None })
}

fn approved_at(v: &Value) -> &str {
    v.get("approvedAt").and_then(Value::as_str).unwrap_or("")
}

fn approved_reach(data: Option<&Data>) -> (Vec<Value>, Vec<Value>) {
    let versions = data.map(versions_of).unwrap_or_default();
    let mut approved: Vec<&Value> = versions.iter().filter(|v| v.get("approvedAt").is_some()).collect();
    approved.sort_by(|a, b| {
        locale_compare(approved_at(a), approved_at(b)).then_with(|| {
            let x = a.get("version").and_then(Value::as_f64).unwrap_or(f64::NAN);
            let y = b.get("version").and_then(Value::as_f64).unwrap_or(f64::NAN);
            x.partial_cmp(&y).unwrap_or(Ordering::Equal)
        })
    });
    if let Some(last) = approved.last() {
        return (values_of(last.get("hosts")), values_of(last.get("scopes")));
    }
    let before = data.filter(|d| !matches!(d.get("running"), Some(Value::Null))).and_then(|d| version_numbered(&versions, d.get("running")).cloned());
    match before {
        Some(v) => (values_of(v.get("hosts")), values_of(v.get("scopes"))),
        None => (Vec::new(), Vec::new()),
    }
}

fn is_waiting(version: &Value) -> bool {
    version.get("status").and_then(Value::as_str) == Some("waiting-approval")
}

fn overtaken(version: &Value, by: Option<&Value>) -> bool {
    is_waiting(version) && version.get("version").and_then(Value::as_f64) < by.and_then(Value::as_f64)
}

fn asks_of(data: &Data) -> Vec<Value> {
    let (hosts, scopes) = approved_reach(Some(data));
    let beyond = |version: &Value, key: &str, approved: &[Value]| values_of(version.get(key)).into_iter().filter(|x| !approved.contains(x)).collect::<Vec<Value>>();
    versions_of(data)
        .iter()
        .filter(|v| is_waiting(v))
        .map(|v| {
            let (hosts, scopes) = (beyond(v, "hosts", &hosts), beyond(v, "scopes", &scopes));
            json!({ "version": v.get("version"), "key": hash(&json!([v, hosts, scopes]).to_string()), "hosts": hosts, "scopes": scopes })
        })
        .collect()
}

fn may_run(data: Option<&Data>, version: &Value, approver: Option<&str>, approves: bool, at: i64) -> Option<Value> {
    if version.get("approvedAt").is_some() {
        return Some(version.clone());
    }
    let (hosts, scopes) = approved_reach(data);
    let within = values_of(version.get("hosts")).iter().all(|h| hosts.contains(h)) && values_of(version.get("scopes")).iter().all(|x| scopes.contains(x));
    if let Some(approver) = approver {
        if within || approves {
            let mut approved = version.as_object().cloned().unwrap_or_default();
            approved.insert("approvedBy".into(), Value::String(approver.to_owned()));
            approved.insert("approvedAt".into(), Value::String(iso_ms(at)));
            return Some(Value::Object(approved));
        }
    }
    within.then(|| version.clone())
}

pub(crate) async fn may_put_back(ctx: &Ctx, id: &str, state: &Value) -> Result<(), Error> {
    let held = find(db_of(ctx)?, SCRIPT, id, FindOptions { lock: true, ..FindOptions::default() }).await?.map(|s| data_of(&s));
    let (was, next) = (held.as_ref(), state.as_object().filter(|s| !s.get("deletedAt").is_some_and(Value::is_string)));
    let bare = |version: &Value| omit(version, &["status"]);
    let approved = |data: &Data| versions_of(data).iter().filter(|v| v.get("approvedAt").is_some()).map(bare).collect::<Vec<Value>>();
    let approves = next.map(approved).unwrap_or_default() != was.map(approved).unwrap_or_default();
    let ran = was.and_then(running_version).as_ref().map(bare);
    let runs = next.and_then(running_version).is_some_and(|v| ran != Some(bare(&v)) && may_run(was, &v, None, false, ctx.now()).is_none());
    if (approves || runs) && approver_of(ctx).await?.is_none() {
        return Err(forbidden("Undoing this would change what an Owner or Admin approved for a script, or run a version that needs their approval. An Owner or Admin can undo it, signed in themselves.", None).into());
    }
    Ok(())
}

fn with_status(version: &Value, status: &str) -> Value {
    let mut out = version.as_object().cloned().unwrap_or_default();
    out.insert("status".into(), Value::String(status.to_owned()));
    Value::Object(out)
}

fn asked_version(input: &Value, number: Value) -> Value {
    let source = input.get("source").and_then(Value::as_str).unwrap_or_default();
    let mut out = Map::new();
    out.insert("version".into(), number);
    out.insert("status".into(), json!("running"));
    out.insert("hosts".into(), input.get("hosts").cloned().unwrap_or(Value::Null));
    out.insert("scopes".into(), input.get("scopes").cloned().unwrap_or(Value::Null));
    out.insert("slots".into(), input.get("slots").cloned().unwrap_or(Value::Null));
    out.insert("sizeBytes".into(), json!(source.len()));
    out.insert("sourceHash".into(), Value::String(hash(source)));
    Value::Object(out)
}

async fn keep_source(ctx: &Ctx, script_id: &str, version: f64, source: &str) -> Result<(), Error> {
    let data = json!({ "scriptId": script_id, "version": number_json(version), "source": source });
    create(ctx, NewObject::new(SCRIPT_SOURCE, data).with_id(source_id_of(script_id, &z::number_string(version))).account()).await?;
    Ok(())
}

async fn own_script(ctx: &Ctx, id: &str) -> Result<PlatformObject, Error> {
    account_only(ctx)?;
    find_here(ctx, SCRIPT, id, true, false).await?.ok_or_else(|| not_found().into())
}

async fn script_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    account_only(&ctx)?;
    check_source(&input)?;
    let asked = asked_version(&input, json!(1));
    let approver = approver_of(&ctx).await?;
    let may = may_run(None, &asked, approver.as_deref(), true, ctx.now());
    let runs = may.is_some();
    let version = may.unwrap_or_else(|| with_status(&asked, "waiting-approval"));
    let mut data = Map::new();
    data.insert("name".into(), input.get("name").cloned().unwrap_or(Value::Null));
    data.insert("running".into(), if runs { json!(1) } else { Value::Null });
    data.insert("versions".into(), Value::Array(vec![version]));
    data.insert("switches".into(), json!({ "on": true, "brandIds": null, "subAccounts": { "all": true }, "views": "both" }));
    let made = create(&ctx, NewObject::new(SCRIPT, Value::Object(data)).account()).await?;
    keep_source(&ctx, &made.id, 1.0, text(&input, "source")).await?;
    Ok(script_out(&made))
}

async fn script_publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let s = own_script(&ctx, text(&input, "id")).await?;
    check_source(&input)?;
    let data = data_of(&s);
    let versions = versions_of(&data);
    let top = versions.iter().map(|v| v.get("version").and_then(Value::as_f64).unwrap_or(f64::NAN)).fold(f64::NEG_INFINITY, |m, v| if v.is_nan() || m.is_nan() { f64::NAN } else { m.max(v) });
    let number = top + 1.0;
    let number_value = number_json(number);
    let asked = asked_version(&input, number_value.clone());
    let may = if input.get("draft") == Some(&Value::Bool(true)) {
        None
    } else {
        let approver = approver_of(&ctx).await?;
        Some(may_run(Some(&data), &asked, approver.as_deref(), matches!(data.get("running"), Some(Value::Null)), ctx.now()))
    };
    let status = match &may {
        None => "draft",
        Some(Some(_)) => "running",
        Some(None) => "waiting-approval",
    };
    let mut next: Vec<Value> = versions
        .iter()
        .map(|v| match v.get("status").and_then(Value::as_str) {
            Some("running") if status == "running" => with_status(v, "replaced"),
            _ if status == "running" && overtaken(v, Some(&number_value)) => with_status(v, "draft"),
            _ => v.clone(),
        })
        .collect();
    next.push(match may {
        Some(Some(version)) => version,
        _ => with_status(&asked, status),
    });
    let mut changed = data.clone();
    changed.insert("versions".into(), Value::Array(next));
    changed.insert("running".into(), if status == "running" { number_value.clone() } else { data.get("running").cloned().unwrap_or(Value::Null) });
    let saved = save(&ctx, &s, Value::Object(changed)).await?;
    keep_source(&ctx, &s.id, number, text(&input, "source")).await?;
    Ok(script_out(&saved))
}

async fn script_rollback(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let s = own_script(&ctx, text(&input, "id")).await?;
    let data = data_of(&s);
    let versions = versions_of(&data);
    let asked = input.get("version");
    let Some(target) = version_numbered(&versions, asked).cloned() else {
        return Err(invalid("version", format!("The script has no version {}.", number_text(asked))).into());
    };
    if same_number(data.get("running"), asked) {
        return Ok(kept(&ctx, script_out(&s)));
    }
    if input.get("ask").is_some_and(|seen| !asks_of(&data).iter().any(|ask| same_number(ask.get("version"), asked) && ask.get("key") == Some(seen))) {
        return Err(invalid("version", format!("What version {} asks for has changed, or it no longer waits. Look at it again.", number_text(asked))).into());
    }
    let approver = approver_of(&ctx).await?;
    let Some(may) = may_run(Some(&data), &target, approver.as_deref(), input.get("ask").is_some(), ctx.now()) else {
        if is_waiting(&target) {
            return Ok(kept(&ctx, script_out(&s)));
        }
        let next: Vec<Value> = versions.iter().map(|v| if same_number(v.get("version"), asked) { with_status(v, "waiting-approval") } else { v.clone() }).collect();
        let mut changed = data.clone();
        changed.insert("versions".into(), Value::Array(next));
        return Ok(script_out(&save(&ctx, &s, Value::Object(changed)).await?));
    };
    let next: Vec<Value> = versions
        .iter()
        .map(|v| {
            if same_number(v.get("version"), asked) {
                with_status(&may, "running")
            } else if same_number(v.get("version"), data.get("running")) {
                with_status(v, "rolled-back")
            } else if overtaken(v, asked) {
                with_status(v, "draft")
            } else {
                v.clone()
            }
        })
        .collect();
    let mut changed = data.clone();
    changed.insert("versions".into(), Value::Array(next));
    changed.insert("running".into(), asked.cloned().unwrap_or(Value::Null));
    Ok(script_out(&save(&ctx, &s, Value::Object(changed)).await?))
}

async fn all_scripts_on(ctx: &Ctx) -> Result<Value, Error> {
    let found = list_all(db_of(ctx)?, ALL_SCRIPTS).await?;
    Ok(match found.first().and_then(|o| o.get("on")) {
        Some(on) if !on.is_null() => on.clone(),
        _ => Value::Bool(true),
    })
}

async fn script_switches(input: Value, ctx: Ctx) -> Result<Value, Error> {
    account_only(&ctx)?;
    let db = db_of(&ctx)?;
    match input.get("id").and_then(Value::as_str) {
        None => {
            let Some(on) = input.get("on").and_then(Value::as_bool) else {
                return Err(invalid("on", "Say whether every script runs (on) or stops (off).").into());
            };
            let id = derived_id(&[ALL_SCRIPTS, &ctx.tenant.account_id]);
            match find(db, ALL_SCRIPTS, &id, FindOptions { lock: true, deleted: true, account_id: None }).await? {
                None => {
                    if on {
                        ctx.activity.keep();
                    } else {
                        create(&ctx, NewObject::new(ALL_SCRIPTS, json!({ "on": false })).with_id(id).account()).await?;
                    }
                }
                Some(found) => {
                    let same = if found.deleted_at.is_none() { found.get("on") == Some(&Value::Bool(on)) } else { on };
                    if same {
                        ctx.activity.keep();
                    } else {
                        save_as(&ctx, &found, json!({ "on": on }), Some(false)).await?;
                    }
                }
            }
        }
        Some(id) => {
            let s = own_script(&ctx, id).await?;
            let data = data_of(&s);
            let current = data.get("switches").cloned().unwrap_or(Value::Null);
            let pick = |key: &str| match input.get(key) {
                Some(given) => given.clone(),
                None => current.get(key).cloned().unwrap_or(Value::Null),
            };
            let picked_or = |key: &str| match input.get(key).filter(|v| !v.is_null()) {
                Some(given) => given.clone(),
                None => current.get(key).cloned().unwrap_or(Value::Null),
            };
            let mut switches = Map::new();
            switches.insert("on".into(), picked_or("on"));
            switches.insert("brandIds".into(), pick("brandIds"));
            switches.insert("subAccounts".into(), picked_or("subAccounts"));
            switches.insert("views".into(), picked_or("views"));
            let mut changed = data.clone();
            changed.insert("switches".into(), Value::Object(switches));
            let saved = save(&ctx, &s, Value::Object(changed)).await?;
            if saved == s {
                ctx.activity.keep();
            }
        }
    }
    let all_on = all_scripts_on(&ctx).await?;
    let scripts: Vec<Value> = list_all(db, SCRIPT).await?.iter().map(script_out).collect();
    Ok(json!({ "scripts": scripts, "allOn": all_on }))
}

async fn script_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all_on = all_scripts_on(&ctx).await?;
    let found = list_all(db_of(&ctx)?, SCRIPT).await?;
    let hosts: Vec<String> = found.iter().flat_map(|s| strings_of(running_version(&data_of(s)).as_ref().and_then(|v| v.get("hosts")))).collect();
    let platform = platform_of(&ctx)?;
    let blocked = blocked_hosts(&migrator(&platform).await?, &hosts).await?;
    let brand_id = place_brand(&ctx).await?;
    let here = ctx.tenant.sub_account_id.as_deref();
    let approves = here.is_none() && approver_of(&ctx).await?.is_some();
    let scripts: Vec<Value> = found
        .iter()
        .map(|s| {
            let data = data_of(s);
            let mut out = script_out(s).as_object().cloned().unwrap_or_default();
            out.insert("runsHere".into(), Value::Bool(runs_in(&data, here, brand_id.as_deref(), &all_on, &blocked)));
            out.insert("blockedHosts".into(), json!(blocked_in(&data, &blocked)));
            out.insert("setBy".into(), json!("account"));
            out.insert("asks".into(), if approves { asks_of(&data).into() } else { json!([]) });
            Value::Object(out)
        })
        .collect();
    Ok(json!({ "scripts": scripts, "allOn": all_on }))
}

async fn may_change_scripts(ctx: &Ctx) -> Result<bool, Error> {
    if ctx.tenant.sub_account_id.is_none() {
        return ctx.services.may_do("settings", RoleAction::ManageSettings).await;
    }
    if ctx.tenant.principal.kind != PrincipalKind::User || ctx.not_by_a_person() {
        return Ok(false);
    }
    account_role_allows(db_of(ctx)?, &ctx.tenant, "settings", RoleAction::ManageSettings).await
}

struct Running {
    s: PlatformObject,
    version: Value,
}

async fn running_script(ctx: &Ctx, id: &str) -> Result<Running, Error> {
    let found = find(db_of(ctx)?, SCRIPT, id, FindOptions::default()).await?;
    let here = ctx.tenant.sub_account_id.as_deref();
    let blocked = match &found {
        Some(s) => {
            let platform = platform_of(ctx)?;
            blocked_hosts(&migrator(&platform).await?, &strings_of(running_version(&data_of(s)).as_ref().and_then(|v| v.get("hosts")))).await?
        }
        None => BTreeMap::new(),
    };
    let Some(s) = found else { return Err(not_found().into()) };
    if s.sub_account_id.is_some() && s.sub_account_id.as_deref() != here {
        return Err(not_found().into());
    }
    let brand_id = place_brand(ctx).await?;
    let all_on = all_scripts_on(ctx).await?;
    let data = data_of(&s);
    if !runs_in(&data, here, brand_id.as_deref(), &all_on, &blocked) {
        return Err(not_found().into());
    }
    let Some(version) = running_version(&data) else { return Err(not_found().into()) };
    Ok(Running { s, version })
}

async fn script_source(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let id = text(&input, "id");
    let running_here = match running_script(&ctx, id).await {
        Ok(found) => Some(found),
        Err(Error::Tool(error)) if error.code == ErrorCode::NotFound => None,
        Err(error) => return Err(error),
    };
    let asked = input.get("version");
    let found = if asked.is_none() || running_here.as_ref().is_some_and(|r| same_number(r.version.get("version"), asked)) {
        running_here.ok_or_else(not_found)?
    } else {
        if ctx.tenant.sub_account_id.is_some() && running_here.is_none() {
            return Err(not_found().into());
        }
        if !may_change_scripts(&ctx).await? {
            return Err(not_found().into());
        }
        let s = find(db, SCRIPT, id, FindOptions::default()).await?;
        let version = s.as_ref().and_then(|s| version_numbered(&versions_of(&data_of(s)), asked).cloned());
        match (s, version) {
            (Some(s), Some(version)) if s.sub_account_id.is_none() => Running { s, version },
            _ => return Err(not_found().into()),
        }
    };
    let kept_source = find(db, SCRIPT_SOURCE, &source_id_of(&found.s.id, &number_text(found.version.get("version"))), FindOptions::default()).await?;
    let Some(kept_source) = kept_source.filter(|kept| kept.text("source").map(hash).as_deref() == found.version.get("sourceHash").and_then(Value::as_str)) else {
        return Err(not_found().into());
    };
    let version = &found.version;
    let brand_id = match &ctx.tenant.brand_id {
        Some(brand) => Some(brand.clone()),
        None => brand_of(&ctx).await?.map(|b| b.id),
    };
    let Some(brand_id) = brand_id else { return Err(not_found().into()) };
    let hosts = strings_of(version.get("hosts"));
    let frame = frames_of(&platform_of(&ctx)?).await?.frame_url(&brand_id, &hosts);
    let mut out = Map::new();
    out.insert("id".into(), Value::String(found.s.id.clone()));
    out.insert("version".into(), version.get("version").cloned().unwrap_or(Value::Null));
    out.insert("source".into(), kept_source.get("source").cloned().unwrap_or(Value::Null));
    out.insert("hosts".into(), version.get("hosts").cloned().unwrap_or(Value::Null));
    out.insert("scopes".into(), version.get("scopes").cloned().unwrap_or(Value::Null));
    out.insert("slots".into(), version.get("slots").cloned().unwrap_or(Value::Null));
    out.insert("frame".into(), Value::String(frame));
    Ok(Value::Object(out))
}

async fn script_call(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Running { version, .. } = running_script(&ctx, text(&input, "scriptId")).await?;
    let name = text(&input, "name");
    let catalogue = platform_of(&ctx)?.catalogue();
    let Some(tool) = catalogue.iter().find(|t| t.name == name) else {
        return Err(forbidden(format!("The script may not call {name}: it is outside the script's approved scopes."), None).into());
    };
    let options = NestedCallOptions { code_scopes: Some(strings_of(version.get("scopes"))), as_own_action: true, ..NestedCallOptions::default() };
    let data = ctx.tools().call_with(name, input.get("input").cloned().unwrap_or(Value::Null), options).await?.into_result()?;
    if tool.action_class == ActionClass::Read {
        let mut event = Map::new();
        event.insert("scriptId".into(), input.get("scriptId").cloned().unwrap_or(Value::Null));
        event.insert("tool".into(), Value::String(name.to_owned()));
        ctx.activity.event(BusinessEventInput::new("scripts.tool.called", event));
    }
    Ok(json!({ "result": data }))
}

async fn script_identity(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Running { s, version } = running_script(&ctx, text(&input, "scriptId")).await?;
    let host = text(&input, "host");
    if !version.get("hosts").and_then(Value::as_array).is_some_and(|hosts| hosts.iter().any(|h| h.as_str() == Some(host))) {
        return Err(invalid("host", format!("The script does not list {host}.")).into());
    }
    let issued_at = ctx.now();
    let expires_at = issued_at + 60_000;
    let platform = platform_of(&ctx)?;
    let key = script_key(&platform)?;
    let user = require_user(&ctx.tenant)?;
    let pseudonym: String = hex(&hmac_sha256(key.as_bytes(), format!("script-user:{}:{user}", ctx.tenant.account_id).as_bytes())).chars().take(32).collect();
    let Some(brand) = brand_of(&ctx).await? else {
        return Err(ToolError::new(ErrorCode::Internal, "This place has no Brand to sign for.").into());
    };
    let mut claims = Map::new();
    claims.insert("sub".into(), Value::String(pseudonym));
    claims.insert("aud".into(), Value::String(host.to_owned()));
    claims.insert("script".into(), Value::String(s.id.clone()));
    claims.insert("subAccount".into(), ctx.tenant.sub_account_id.clone().map_or(Value::Null, Value::String));
    claims.insert("brand".into(), Value::String(brand.id.clone()));
    let token = sign_for_brand(&key, &brand.id, claims, issued_at, expires_at);
    let mut event = Map::new();
    event.insert("scriptId".into(), Value::String(s.id.clone()));
    event.insert("host".into(), Value::String(host.to_owned()));
    ctx.activity.event(BusinessEventInput::new("scripts.identity.asserted", event));
    Ok(json!({ "token": token, "expiresAt": iso_ms(expires_at) }))
}

fn operator_only(ctx: &Ctx) -> Result<(), Error> {
    if ctx.tenant.principal.kind != PrincipalKind::Operator {
        return Err(forbidden("Only our own support staff (Operators) keep the blocklist of script hosts.", None).into());
    }
    Ok(())
}

async fn blocked_host_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    operator_only(&ctx)?;
    let given = text(&input, "host");
    let host = host_of(given);
    if !HOST_NAME.is_match(&host) {
        return Err(invalid("host", format!("{given} is not a host name, such as cdn.example.com.")).into());
    }
    let blocked = input.get("blocked").and_then(Value::as_bool).unwrap_or(false);
    let reason = input.get("reason").and_then(Value::as_str);
    if blocked && reason.is_none() {
        return Err(invalid("reason", "Say why the host is blocked; Accounts that use it see the reason.").into());
    }
    let platform = platform_of(&ctx)?;
    let db = migrator(&platform).await?;
    let changed = if blocked {
        db.execute(
            "INSERT INTO public.platform_script_host_blocks (host, reason, blocked_by) VALUES ($1, $2, $3)
             ON CONFLICT (host) DO UPDATE SET reason = excluded.reason, blocked_by = excluded.blocked_by
              WHERE public.platform_script_host_blocks.reason IS DISTINCT FROM excluded.reason",
            &[Param::from(host.as_str()), Param::from(reason.unwrap_or_default()), Param::from(ctx.tenant.principal.id.as_str())],
        )
        .await?
    } else {
        db.execute("DELETE FROM public.platform_script_host_blocks WHERE host = $1", &[Param::from(host.as_str())]).await?
    };
    let out = json!({ "host": host, "blocked": blocked });
    if changed == 0 {
        return Ok(kept(&ctx, out));
    }
    let mut event = Map::new();
    event.insert("host".into(), Value::String(host));
    ctx.activity.event(BusinessEventInput::new(if blocked { "scripts.host.blocked" } else { "scripts.host.unblocked" }, event));
    Ok(out)
}

async fn blocked_host_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    operator_only(&ctx)?;
    let platform = platform_of(&ctx)?;
    let found = migrator(&platform).await?.query("SELECT host, reason, blocked_at FROM public.platform_script_host_blocks ORDER BY host", &[]).await?;
    let hosts: Vec<Value> = found
        .iter()
        .map(|r| json!({ "host": r.string("host"), "reason": r.string("reason"), "blockedAt": r.ms("blocked_at").map(iso_ms).unwrap_or_default() }))
        .collect();
    Ok(json!({ "hosts": hosts }))
}

async fn script_identity_keys(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let visitor = ctx.tenant.principal.kind == PrincipalKind::Visitor;
    let named = input.get("brandId").and_then(Value::as_str);
    let wanted = if visitor {
        ctx.tenant.brand_id.clone()
    } else {
        match named {
            Some(id) => Some(id.to_owned()),
            None => brand_of(&ctx).await?.map(|b| b.id),
        }
    };
    let Some(wanted) = wanted else { return Err(not_found().into()) };
    if visitor && named.is_some_and(|n| n != wanted) {
        return Err(not_found().into());
    }
    let platform = platform_of(&ctx)?;
    let found = migrator(&platform)
        .await?
        .query("SELECT id FROM brands WHERE account_id = $1 AND id = $2", &[Param::from(ctx.tenant.account_id.as_str()), Param::from(wanted.as_str())])
        .await?;
    let Some(brand) = found.first().map(|r| r.string("id")) else { return Err(not_found().into()) };
    let keys = brand_key_set(&script_key(&platform)?, &brand);
    Ok(json!({ "brandId": brand, "keys": keys }))
}

fn script_tool(name: &'static str) -> Arc<dyn Fn(&Value) -> String + Send + Sync> {
    Arc::new(move |input: &Value| format!("script:{}", number_text(input.get(name))))
}

fn json_web_key() -> z::Schema {
    z::object([("kty", z::string()), ("crv", z::string()), ("x", z::string()), ("kid", z::string()), ("alg", z::string()), ("use", z::string())])
}

const MANAGE: Permission = Permission { module: "settings", action: RoleAction::ManageSettings };
const VIEW: Permission = Permission { module: "contacts", action: RoleAction::View };

pub fn tools() -> Vec<Tool> {
    let mut create_input = vec![("name", z::string().trim().min(1))];
    create_input.extend(source_fields());
    let mut publish_input = vec![("id", id())];
    publish_input.extend(source_fields());
    publish_input.push(("draft", z::boolean().optional()));
    let mut listed = script_fields();
    listed.extend([("runsHere", z::boolean()), ("blockedHosts", z::array(z::string())), ("setBy", z::literal("account"))]);
    listed.push(("asks", z::array(z::object([("version", z::number().int()), ("key", z::string()), ("hosts", z::array(z::string())), ("scopes", z::array(scope_schema()))])).describe("For an Owner or Admin at Account scope: the versions that wait for their approval, with the hosts and scopes each adds. scripts.rollback approves one.")));
    vec![
        platform_tool(Tool {
            name: "scripts.create",
            title: "Add an Account script",
            description: "Adds JavaScript the Account runs in the app for its staff, in a sandboxed frame, through the extension message API, acting with the viewing User's rights and adding items only to named slots. Its first version runs at once when an Owner or Admin adds it, or when it names no outside hosts or scopes; otherwise it waits for an Owner's or Admin's approval. Scripts belong to the Account.",
            input: z::object(create_input),
            output: script(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::Account,
            permission: MANAGE,
            examples: vec![json!({ "name": "help", "source": "document.body.textContent = 'Help'", "slots": [{ "slot": "menu-link", "label": "Help" }] })],
            handler: handler(script_create),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "scripts.publish",
            title: "Publish an Account script version",
            description: "Saves an unchanging new version of a script and runs it, unless it adds hosts or scopes: then it waits for an Owner or Admin, and the running version keeps running. A draft is saved without running.",
            input: z::object(publish_input),
            output: script(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            undo: UndoRule::none("Roll back to an earlier version instead."),
            scope: ToolScope::Account,
            permission: MANAGE,
            examples: vec![json!({ "id": EXAMPLE_ID, "source": "document.body.textContent = 'Help'" })],
            handler: handler(script_publish),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "scripts.rollback",
            title: "Roll back an Account script",
            description: "Runs another version of a script: an earlier one again, or a draft or one waiting for approval. One going beyond the hosts and scopes an Owner or Admin approved last waits, whoever asks, until an Owner or Admin approves it by calling this with its ask from scripts.list.",
            input: z::object([("id", id()), ("version", z::number().int().min(1)), ("ask", z::string().optional().describe("Approves what the version asks for: the key in its `asks` in scripts.list. Refused when that has changed since or it no longer waits."))]),
            output: script(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            undo: UndoRule::none("Roll back to the version you want instead."),
            scope: ToolScope::Account,
            permission: MANAGE,
            examples: vec![json!({ "id": EXAMPLE_ID, "version": 1 })],
            handler: handler(script_rollback),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "scripts.switches.set",
            title: "Choose where Account scripts run",
            description: "Sets one script's switches (on, Brands, Sub-accounts, views), or turns every script on or off at once when no script is named.",
            input: z::object([
                ("id", id().optional()),
                ("on", z::boolean().optional()),
                ("brandIds", z::array(id()).nullable().optional()),
                ("subAccounts", sub_accounts().optional()),
                ("views", views().optional()),
            ]),
            output: z::object([("scripts", z::array(script())), ("allOn", z::boolean())]),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::Account,
            permission: MANAGE,
            examples: vec![json!({ "on": false }), json!({ "on": true }), json!({ "on": false })],
            handler: handler(script_switches),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "scripts.list",
            title: "List Account scripts",
            description: "In a Sub-account: the Account scripts and whether each runs there, with their hosts and scopes. From Account scope: every script. A script that loads a host on our blocklist runs nowhere, and names it (blockedHosts).",
            input: z::object([]),
            output: z::object([("scripts", z::array(z::object(listed))), ("allOn", z::boolean())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: VIEW,
            examples: vec![json!({})],
            handler: handler(script_list),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "scripts.source.get",
            title: "Read an Account script's code",
            description: "The code of an Account script where the call is, for the app's sandboxed frame to run: its running version there, with the hosts, scopes and slots that version declares, and the address of the frame it runs in (`frame`, on the Brand's own host under the scripts domain, never the app's). A User who may change the Account's settings may also read another version by its number (a draft they preview in their own tab). A script that does not run here answers not found.",
            input: z::object([("id", id()), ("version", z::coerce_number().int().min(1).optional())]),
            output: z::object([
                ("id", id()),
                ("version", z::number().int()),
                ("source", z::string()),
                ("hosts", z::array(z::string())),
                ("scopes", z::array(scope_schema())),
                ("slots", z::array(slot())),
                ("frame", z::string()),
            ]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: PEOPLE.to_vec(),
            permission: VIEW,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(script_source),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "scripts.tools.call",
            calls: Some(Calls::Any),
            title: "Call a tool from an Account script",
            description: "Calls a tool from a running Account script as the viewing User, within the script's approved scopes. Its effect is the called tool's. The script acts for the User as an agent does: a sensitive action, or a call deleting more than 20 items, waits for the User's approval (approval_required, filed in Approvals as made through the script), and runs once when called again with that approval.",
            input: z::object([("scriptId", id()), ("name", z::string()), ("input", z::unknown())]),
            for_code: Some(script_tool("scriptId")),
            output: z::object([("result", z::unknown())]).loose(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            principals: PEOPLE.to_vec(),
            permission: VIEW,
            examples: vec![json!({ "scriptId": EXAMPLE_ID, "name": "contacts.list", "input": {} })],
            handler: handler(script_call),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "scripts.identity.assert",
            not_shown_once: vec!["token"],
            title: "Name the User to a script host",
            description: "Issues a short-lived signed token naming the viewing User, for one host the script lists, so its own service knows who is using it.",
            input: z::object([("scriptId", id()), ("host", z::string())]),
            output: z::object([("token", z::string()), ("expiresAt", instant())]),
            tables: vec!["platform_objects"],
            answers_credential: Some(Some("a signed assertion of who the caller is, for a script's own service")),
            own_code_credential: Some(script_tool("scriptId")),
            action_class: ActionClass::Irreversible,
            principals: PEOPLE.to_vec(),
            permission: VIEW,
            examples: vec![json!({ "scriptId": EXAMPLE_ID, "host": "chat.harbor.example" })],
            handler: handler(script_identity),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "scripts.identity.keys",
            title: "Read a Brand's script signing keys",
            description: "The public keys a Brand's script identity tokens are signed with, as a JSON Web Key Set: the Account's own server checks a token (EdDSA, its key named by kid, its issuer brand:<id>) against them, with no shared secret. Public on the Brand's host; from a session, the place's Brand or the one named.",
            input: z::object([("brandId", id().optional())]),
            output: z::object([("brandId", id()), ("keys", z::array(json_web_key()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::Visitor, PrincipalKind::User],
            permission: VIEW,
            visitor: Some(super::host_visitor()),
            examples: vec![json!({})],
            handler: handler(script_identity_keys),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "scripts.blocked-hosts.set",
            title: "Block a script host",
            description: "Operators only: puts a host on our blocklist of script hosts (blocked true, with the reason), or takes it off. No Account script that loads it, or a subdomain of it, runs anywhere, and each Account using one sees it in Needs attention. Customers never change the list.",
            input: z::object([("host", z::string().trim().min(1).max(300)), ("blocked", z::boolean()), ("reason", z::string().trim().min(1).max(500).optional())]),
            output: z::object([("host", z::string()), ("blocked", z::boolean())]),
            tables: vec!["platform_script_host_blocks"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Set it again the other way: blocking or letting a host back is its own change."),
            permission: Permission { module: "operations", action: RoleAction::ManageSettings },
            principals: vec![PrincipalKind::Operator, PrincipalKind::User],
            examples: vec![json!({ "host": "cdn.bad.example", "blocked": true, "reason": "Serves malware" })],
            handler: handler(blocked_host_set),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "scripts.blocked-hosts.list",
            title: "List blocked script hosts",
            description: "Operators only: our blocklist of script hosts, with why and when each was blocked.",
            input: z::object([]),
            output: z::object([("hosts", z::array(z::object([("host", z::string()), ("reason", z::string()), ("blockedAt", instant())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "operations", action: RoleAction::View },
            principals: vec![PrincipalKind::Operator, PrincipalKind::User],
            examples: vec![json!({})],
            handler: handler(blocked_host_list),
            ..defaults()
        }),
    ]
}

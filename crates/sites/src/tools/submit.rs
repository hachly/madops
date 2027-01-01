// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use madops_base::Module;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, NestedCallOptions, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::json::{iso_ms, js_number, stringify};
use madops_base::kit::{APPROVAL_DECIDED, APPROVAL_KIND, AttemptRule, CODE_MASK, VISITOR_SENDS, bearer_text, count_visitor_sends, define_attempt_limit, event_job_input, reader_as, require_turnstile, turnstile_prompt, visitor_prompt, Turnstile};
use madops_base::params;
use madops_base::record::access::users_by_email;
use madops_base::record::asked::unseen_ids;
use madops_base::record::country::{phone_country, place_language};
use madops_base::record::attachments::{CreatedBy, FileOwner, FilePut, OwnedFile, add_owned_file};
use madops_base::record::contact_answers::{BIRTH, CONTACT_FIELDS, UNANSWERED, contact_values, number_value};
use madops_base::record::csv::csv_file;
use madops_base::record::cursor::{input_key, list_key, read_cursor, write_cursor};
use madops_base::record::kinds::kind_spec;
use madops_base::record::exports::{ExportFound, ExportHolds, FindExport, HeldKeys, MadeBy, export_owner, holds_json, read_holds};
use madops_base::record::merge_fields::merge_text;
use madops_base::record::schemas::ID;
use madops_base::record::util::{acting_user, lock_key};
use madops_base::record::{AGENT_PRINCIPALS, BoxesLeft, EXAMPLE_ID, Place, Told, VisibleOptions, changed, confirmed_addresses, db_of, find_records, keep_consent_boxes, names_shown, not_found, one, place_country, place_of, record_tool, rows, users_who_see, visible_record, who_is_told};
use madops_base::seams::pages::{BrandTheme, Document, NO_FILL, PrintOptions, RenderError, render_pdf, resolve_tokens};
use madops_base::shared::email::is_email_shaped;
use madops_base::shared::form_fields::{Condition, FormField, holds, pattern_matches, pattern_message, shows, unanswered};
use madops_base::shared::postal_address::{address_answer, address_text, country_code};
use madops_base::shared::hidden_addresses::with_other_forms;
use madops_base::js as core_js;
use madops_base::shared::js;
use madops_base::shared::phone::{display_phone, normalise_phone};
use madops_base::shared::visitor_files::VISITOR_FILES_AT_ONCE;
use madops_base::shared::words::{date_time_said, words};
use madops_base::tenant::{Principal, PrincipalKind};
use madops_base::tool::{ActionClass, AttemptLimit, Permission, PublicToken, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, VisitorEntry, handler, WhenPaused};
use madops_base::z::{self, Schema};
use rand::RngExt;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::business_name::form_name;
use crate::deps::{Deps, deps, now_iso};
use crate::format::Problem;
use crate::forms::definition::{calculate, delivery_part, fields_of, map_to, score, slides_of};
use crate::forms::files::{claim, file_names, fit_file_fields, keep, upload_tool};
use crate::forms::sale::{SUBMISSION_REFERENCE, Sale, sale_of, tax_address};
use crate::forms::store::{ANSWERS_CLOSED, FormRow, SUBMISSION_KIND, SUBMISSION_SELECT, SubmissionRow, UNPAID_SELECT, forms_of, load_form, load_submission, mapping_of, public_form, reads_answers, require_form, submission_state, target_fields};
use crate::save::refuse;
use crate::schemas::instant;
use crate::store::MODULE;
use crate::tools::forms::{FORM_TOKEN, names_to_tell};
use crate::tools::tracking::{own_networks, tie_visitor};
use crate::url::parse;
use crate::visitors::opt_in::{OPTED_IN, SubmissionVisitor, next_step_of, opt_in_of, submission_visit, touch_of};
use crate::visitors::place::{CLICK_KINDS, campaign_of, campaign_page, in_networks, page_only, visitor_place};
use crate::visitors::site::{device_hash, join_device, submission_source, visit_now, visitor_hosts};
use madops_base::json::object_of as object;
use madops_base::json::str_of;

pub const SPAM_PER_MINUTE: i64 = 10;
const PHONE_CODE_MS: i64 = 10 * 60_000;
pub const PHONE_CODE_DUE: &str = "sites.form.phone-code-due";
const PHONE_CODE_KIND: &str = "sites-phone-code";
const FORM_EMAIL_KIND: &str = "sites-form-email";
const OPEN_SUBMISSION: &str = "Open the submission";
pub const PHONE_CODE_TRIES: &str = "sites.phone-code";
pub const PHONE_CODE_SENDS: &str = "sites.phone-code-sends";
pub const PHONE_CODE_ADDRESS: &str = "sites.phone-code-address";
pub const EMAIL_DUE: &str = "sites.form.email-due";
pub const EXPORT_OWNER: &str = "sites-submissions-export";

fn phone_code_limits() -> Vec<AttemptLimit> {
    let rule = |pause_after: i64, pause_ms: i64, quiet_ms: i64| AttemptRule { slow_after: None, pause_after, pause_ms, quiet_ms };
    let mut out = vec![
        define_attempt_limit(PHONE_CODE_TRIES, "place", rule(3, 15 * 60_000, 15 * 60_000), "refuse", "reset", "Too many wrong codes for this number: try again in a while."),
        define_attempt_limit(PHONE_CODE_SENDS, "place", rule(5, 60 * 60_000, 60 * 60_000), "refuse", "none", "Too many codes were sent to this number: try again in an hour."),
        define_attempt_limit(PHONE_CODE_ADDRESS, "place", rule(10, 60 * 60_000, 10 * 60_000), "refuse", "none", "Too many codes were asked from here: try again in an hour."),
    ];
    out.extend(VISITOR_SENDS.iter().cloned());
    out
}

fn money() -> Schema {
    z::object([("amountMicros", z::number().int()), ("currency", z::string())])
}

fn flag() -> Schema {
    z::preprocess(
        |value, _| match value {
            Some(Value::String(s)) if s == "true" => Some(Value::Bool(true)),
            Some(Value::String(s)) if s == "false" => Some(Value::Bool(false)),
            other => other,
        },
        z::boolean(),
    )
    .optional()
}

fn submission_out_fields() -> Vec<(&'static str, Schema)> {
    vec![
        ("id", ID.clone()),
        ("formId", ID.clone()),
        ("contactId", ID.clone().nullable()),
        ("answers", z::record(z::string(), z::unknown())),
        ("pageUrl", z::string().nullable()),
        ("source", z::object([("referrer", z::string().nullable()), ("utm", z::record(z::string(), z::string())), ("click", z::object([("id", z::string()), ("kind", z::enumeration(&CLICK_KINDS))]).nullable())])),
        ("status", z::enumeration(&["finished", "partial", "spam"])),
        ("orderId", ID.clone().nullable()),
        ("unused", z::array(z::object([("key", z::string().nullable()), ("reason", z::string())]))),
        ("at", instant()),
    ]
}

fn submission_out_schema() -> Schema {
    z::object(submission_out_fields())
}

pub(crate) fn sha(text: &str) -> String {
    device_hash(text)
}

fn spoken_day(at: &str) -> Option<(&'static str, String)> {
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let p = madops_base::shared::js::parts(madops_base::js::date_parse(at)?);
    Some((DAYS[p.weekday as usize], format!("{} {} {}", p.day, MONTHS[(p.month - 1) as usize], p.year)))
}

fn spoken_minute(at: &str) -> String {
    let minute = minute_of(at);
    spoken_day(at).zip(minute.get(11..)).map_or_else(|| format!("{minute} UTC"), |((weekday, day), time)| format!("{weekday} {day} at {time} UTC"))
}

async fn app_origin(ctx: &Ctx) -> Option<String> {
    let brands = madops_base::seams::declared::brands::brands(&ctx.services.seams())?;
    let host = brands.app_host(&ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), true).await.ok().flatten()?;
    madops_base::shared::domain_name::routable(&host).then(|| format!("https://{host}"))
}

async fn submission_link(ctx: &Ctx, place: &Place, form: &FormRow, id: &str) -> Option<String> {
    let origin = app_origin(ctx).await?;
    Some(format!("{origin}/s/{}/sites/{}?type=form&view=submissions&submission={id}", place.sub_account_id, form.project_id))
}

fn minute_of(at: &str) -> String {
    js::slice(&at.replacen('T', " ", 1), 0, Some(16))
}

fn closed(message: Option<&str>) -> Error {
    ToolError::new(ErrorCode::Forbidden, message.unwrap_or("This form is closed.")).into()
}

pub(crate) fn live_definition(row: &FormRow, now: i64) -> Result<Value, Error> {
    let Some(live) = row.live() else { return Err(not_found().into()) };
    let message = str_of(live, "closedMessage");
    if !row.open {
        return Err(closed(Some(message.unwrap_or("This form is closed."))));
    }
    let at = |key: &str| str_of(live, key).and_then(core_js::date_parse);
    if at("opensAt").is_some_and(|t| t > now) {
        return Err(closed(message));
    }
    if at("closesAt").is_some_and(|t| t <= now) {
        return Err(closed(message));
    }
    Ok(live.clone())
}

static DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$").unwrap_or_else(|_| unreachable!()));
static PHONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\+?[0-9 ()./-]{6,20}$").unwrap_or_else(|_| unreachable!()));
static NOT_DIALLED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^0-9+]").unwrap_or_else(|_| unreachable!()));
static NOT_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^A-Za-z0-9_ .-]+").unwrap_or_else(|_| unreachable!()));

fn dialled(text: &str) -> String {
    NOT_DIALLED.replace_all(text, "").into_owned()
}

struct Checked {
    asked: HashSet<String>,
    answers: Map<String, Value>,
    calculated: Map<String, Value>,
}

fn check_answers(definition: &Value, raw: &Map<String, Value>, partial: bool, language: &str) -> Result<Checked, Error> {
    let fields = fields_of(definition);
    let mut given = Map::new();
    for field in &fields {
        if let Some(value) = raw.get(&field.key)
            && field.kind != "calculated"
            && field.kind != "content"
            && !(partial && field.kind == "file")
        {
            given.insert(field.key.clone(), value.clone());
        }
    }
    let mut asked = HashSet::new();
    let mut answers = Map::new();
    let mut problems = Vec::new();
    let reached = slides_reached(definition, &given);
    let slide_count = slides_of(definition).len() as i64;
    for field in &fields {
        if field.kind == "calculated" || field.kind == "content" {
            continue;
        }
        if !shows(field, &fields, &given) {
            continue;
        }
        if let Some(reached) = &reached
            && !reached.contains(&field.slide.unwrap_or(0).max(0).min(slide_count - 1))
        {
            continue;
        }
        asked.insert(field.key.clone());
        let value = given.get(&field.key);
        let required = field.kind != "hidden" && (field.required == Some(true) || (field.required_when.is_some() && holds(field.required_when.as_ref(), &given)));
        let Some(value) = value.filter(|_| !unanswered(field, value)) else {
            if required && !partial && field.kind != "consent" {
                problems.push(Problem::new(format!("answers.{}", field.key), words(language, "server.answer.required", &[("label", &field.label)])));
            } else if field.kind == "payment" && value == Some(&Value::Bool(false)) {
                answers.insert(field.key.clone(), json!(false));
            }
            continue;
        };
        let problem = type_problem(field, value, language).or_else(|| (!pattern_matches(field, value)).then(|| pattern_message(field, Some(value), language)));
        match problem {
            Some(problem) => problems.push(Problem::new(format!("answers.{}", field.key), problem)),
            None => {
                let kept = match value {
                    Value::String(s) => Value::String(js::trim(s).to_owned()),
                    other => other.clone(),
                };
                answers.insert(field.key.clone(), kept);
            }
        }
    }
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let mut calculated = Map::new();
    for field in &fields {
        let Some(formula) = field.formula.as_deref().filter(|_| field.kind == "calculated") else { continue };
        if !shows(field, &fields, &answers) {
            continue;
        }
        if let Some(value) = calculate(formula, &answers) {
            calculated.insert(field.key.clone(), number_value(value));
            answers.insert(field.key.clone(), number_value(value));
        }
    }
    Ok(Checked { asked, answers, calculated })
}

fn slides_reached(definition: &Value, answers: &Map<String, Value>) -> Option<HashSet<i64>> {
    let slides = slides_of(definition);
    if slides.is_empty() {
        return None;
    }
    let mut reached = HashSet::new();
    let mut at: i64 = 0;
    while (at as usize) < slides.len() && !reached.contains(&at) {
        reached.insert(at);
        let jumps = slides.get(at as usize).and_then(|s| s.get("jumpTo")).and_then(Value::as_array).cloned().unwrap_or_default();
        let jump = jumps.iter().find(|j| match j.get("when") {
            None | Some(Value::Null) => true,
            Some(when) => holds(serde_json::from_value::<Condition>(when.clone()).ok().as_ref(), answers),
        });
        let to = jump.map_or(-1, |j| slides.iter().position(|s| s.get("id") == j.get("slide").or(Some(&Value::Null))).map_or(-1, |i| i as i64));
        at = if to > at { to } else { at + 1 };
    }
    Some(reached)
}

fn type_problem(field: &FormField, value: &Value, language: &str) -> Option<String> {
    let label = &field.label;
    let options = field.options.clone().unwrap_or_default();
    let must = |key: &str| words(language, &format!("server.answer.{key}"), &[("label", label), ("options", &options.join(", "))]);
    let is_text = |v: &Value| v.is_string();
    match field.kind.as_str() {
        "email" => (!matches!(value, Value::String(s) if is_email_shaped(js::trim(s)))).then(|| must("email")),
        "phone" => (!matches!(value, Value::String(s) if PHONE.is_match(js::trim(s)))).then(|| must("phone")),
        "date" => (!matches!(value, Value::String(s) if DATE.is_match(js::trim(s)) && core_js::date_parse(s).is_some())).then(|| must("date")),
        "number" => {
            let ok = match value {
                Value::Number(n) => n.as_f64().is_some_and(f64::is_finite),
                Value::String(s) => !js::trim(s).is_empty() && js::number(s).is_finite(),
                _ => false,
            };
            (!ok).then(|| must("number"))
        }
        "choice" => {
            let values: Vec<&Value> = match value {
                Value::Array(items) => items.iter().collect(),
                other => vec![other],
            };
            let ok = options.is_empty() || values.iter().all(|v| v.as_str().is_some_and(|s| options.iter().any(|o| o == s)));
            (!ok).then(|| must("choice"))
        }
        "checkbox" | "consent" => {
            if field.kind == "checkbox" && field.options.is_some() {
                let ok = matches!(value, Value::Array(items) if items.iter().all(|v| v.as_str().is_some_and(|s| options.iter().any(|o| o == s))));
                return (!ok).then(|| must("choice"));
            }
            let ok = value.is_boolean() || matches!(value, Value::Array(items) if items.iter().all(is_text));
            (!ok).then(|| format!("{label} must be ticked or not."))
        }
        "payment" => None,
        "file" => match value.as_array() {
            Some(items) if items.len() > VISITOR_FILES_AT_ONCE => Some(format!("{label} takes at most {VISITOR_FILES_AT_ONCE} files.")),
            Some(items) if items.iter().all(is_text) => None,
            _ => Some(format!("{label} must be files added to this form.")),
        },
        "address" => (!(value.is_string() || value.is_object())).then(|| format!("{label} must be an address.")),
        _ => (!(value.is_string() || value.is_number())).then(|| format!("{label} must be text.")),
    }
}

pub const OTHER_NAME: &str = "Different name on this form: ";

fn delivery_target(field: &FormField) -> Option<&str> {
    map_to(field).and_then(delivery_part)
}

fn delivery_asked(fields: &[FormField], asked: &HashSet<String>, answers: &Map<String, Value>, home: Option<&str>) -> (Option<Value>, bool) {
    let parts: Vec<(&str, &FormField)> = fields.iter().filter_map(|f| Some((delivery_target(f)?, f))).collect();
    let mut told = Map::new();
    for (part, field) in &parts {
        let Some(value) = answers.get(&field.key) else { continue };
        let value = if *part == "address" {
            let Some(a) = address_answer(value) else { continue };
            let given = |v: &str| (!v.is_empty()).then(|| v.to_owned());
            let Some(country) = country_code(&a.country).or_else(|| home.map(str::to_owned)) else { continue };
            let lines = if a.lines.is_empty() { vec![String::new()] } else { a.lines };
            json!({ "lines": lines, "city": a.city, "region": given(&a.region), "postalCode": given(&a.postal_code), "country": country })
        } else {
            json!(answer_text(value))
        };
        told.insert((*part).to_owned(), value);
    }
    let mut addresses = parts.iter().filter(|(part, _)| *part == "address").peekable();
    let ships = !parts.is_empty() && (addresses.peek().is_none() || addresses.any(|(_, field)| asked.contains(&field.key)));
    ((ships || !told.is_empty()).then_some(Value::Object(told)), ships)
}
fn of_question(error: Error, fields: &[FormField]) -> Error {
    let Error::Tool(mut error) = error else { return error };
    for refused in error.fields.iter_mut().flatten() {
        if let Some(field) = delivery_part(&refused.path).and_then(|part| fields.iter().find(|f| delivery_target(f) == Some(part))) {
            refused.path = format!("answers.{}", field.key);
        }
    }
    Error::Tool(error)
}
fn unused_of(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn unused_param(unused: &[Value]) -> Option<String> {
    (!unused.is_empty()).then(|| stringify(&json!(unused)))
}

#[derive(Default)]
pub struct Fitted {
    pub contact_id: Option<String>,
    pub made: bool,
    pub created: bool,
    pub unused: Vec<Value>,
}

pub fn arrival(form: &FormRow, touch: Option<&Value>, page_url: Option<&str>, referrer: Option<&str>, source: &Value) -> Map<String, Value> {
    let named = touch.and_then(|t| t.get("source")).filter(|s| !s.is_null()).cloned();
    let mut from = campaign_of(page_url, referrer).and_then(|c| c["utm"].as_object().cloned()).unwrap_or_default();
    from.extend(object(json!({
        "via": "form",
        "page": page_only(page_url),
        "referrer": page_only(referrer),
        "clickId": source["click"]["id"],
        "clickKind": source["click"]["kind"],
        "adId": touch.map_or(Value::Null, |t| t["adId"].clone()),
        "throughId": form.id,
    })));
    object(json!({ "source": named.unwrap_or_else(|| json!(format!("Form: {}", form_name(&form.name)))), "attribution": from, "updatesMatched": true }))
}

async fn made_by_form(ctx: &Ctx, contact: &Value, form_id: &Value) -> Result<bool, Error> {
    if form_id.is_null() || contact["attribution"]["throughId"] != *form_id {
        return Ok(false);
    }
    let place = place_of(&ctx.tenant)?;
    let sent = one(
        db_of(ctx)?,
        "SELECT 1 FROM sites_submissions WHERE sub_account_id = $1 AND account_id = $2 AND form_id = $3 AND contact_id = $4 AND status = 'finished' LIMIT 1",
        params![&place.sub_account_id, &place.account_id, form_id.as_str(), contact["id"].as_str()],
    )
    .await?;
    Ok(sent.is_none())
}

pub async fn fit_contact(ctx: &Ctx, mut upsert: Map<String, Value>, mapping: &Map<String, Value>) -> Result<Fitted, Error> {
    let mut unused = Vec::new();
    let through = upsert.get("attribution").map_or(Value::Null, |a| a["throughId"].clone());
    let key_of = |name: &str| mapping.iter().find(|(_, to)| to.as_str().is_some_and(|to| delivery_part(to).is_none() && target_fields(to).iter().any(|f| f == name))).map(|(key, _)| key.clone());
    while ["email", "phone"].iter().any(|kind| upsert.get(*kind).and_then(Value::as_str).is_some_and(|v| !js::trim(v).is_empty())) {
        let error = match ctx.tools().call("contacts.upsert", Value::Object(upsert.clone())).await? {
            CallResult::Ok { data, .. } => {
                let created = data["result"] == json!("created");
                let made = created || made_by_form(ctx, &data["contact"], &through).await?;
                let skipped = |field: &str| data["skipped"].as_array().is_some_and(|s| s.iter().any(|one| one["field"] == field));
                if skipped("name") {
                    let name = ["firstName", "lastName"].iter().filter_map(|k| upsert.get(*k)?.as_str()).map(js::trim).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
                    unused.push(json!({ "key": null, "field": "firstName", "reason": format!("{OTHER_NAME}{name}") }));
                }
                if let Some(field) = ["address", "city"].into_iter().find(|field| skipped(field)) {
                    unused.push(json!({ "key": null, "field": field, "reason": format!("Different {field} on this form. The Contact keeps the one on file.") }));
                }
                if skipped(BIRTH) {
                    unused.push(json!({ "key": null, "field": null, "reason": "The Contact with this email or phone is another person, and duplicates are not allowed here, so nothing was changed on the Contact." }));
                }
                return Ok(Fitted { contact_id: data["contact"]["id"].as_str().map(str::to_owned), made, created, unused });
            }
            CallResult::Err(error) => error,
        };
        let mut lighter = false;
        for problem in error.fields.iter().flatten() {
            let custom = problem.path.strip_prefix("fields.");
            let name = custom.unwrap_or(&problem.path).split('.').next().unwrap_or("");
            let gone = if custom.is_some() { upsert.get_mut("fields").and_then(Value::as_object_mut).and_then(|f| f.remove(name)) } else if name == BIRTH { upsert.insert(name.to_owned(), UNANSWERED.clone()).filter(|v| *v != UNANSWERED) } else {
                upsert.remove(name).or_else(|| upsert.get_mut("fields").and_then(Value::as_object_mut)?.remove(name))
            };
            lighter |= gone.is_some();
            if !["source", "attribution"].contains(&name) {
                unused.push(json!({ "key": key_of(name), "field": name, "reason": problem.message }));
            }
        }
        if !lighter {
            if error.fields.as_ref().is_none_or(Vec::is_empty) {
                unused.push(json!({ "key": null, "field": null, "reason": error.message }));
            }
            break;
        }
    }
    Ok(Fitted { unused, ..Fitted::default() })
}

fn submission_out(row: &SubmissionRow, hidden: &HashSet<String>) -> Value {
    let answers: Map<String, Value> = row.answers.as_object().map(|a| a.iter().filter(|(k, _)| !hidden.contains(*k)).map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
    let referrer = row.source.get("referrer").filter(|r| r.is_string()).cloned().unwrap_or(Value::Null);
    let utm = row.source.get("utm").filter(|u| !u.is_null()).cloned().unwrap_or_else(|| json!({}));
    let click = row.source.get("click").cloned().unwrap_or(Value::Null);
    let unused: Vec<Value> = unused_of(&row.unused).filter(|u| str_of(u, "field").is_none_or(|f| !hidden.contains(&format!("contact.{f}")))).map(|u| json!({ "key": u["key"], "reason": u["reason"] })).collect();
    json!({
        "id": row.id,
        "formId": row.form_id,
        "contactId": row.contact_id,
        "answers": answers,
        "pageUrl": page_only(row.page_url.as_deref()),
        "source": { "referrer": referrer, "utm": utm, "click": click },
        "status": row.status,
        "orderId": row.order_id,
        "unused": unused,
        "at": row.created_at,
    })
}

fn form_field_values(form: &FormRow) -> Vec<&Value> {
    let draft = form.draft.get("fields").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let live = form.live().and_then(|l| l.get("fields")).and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    draft.iter().chain(live.iter()).collect()
}

pub(crate) fn hidden_answers(ctx: &Ctx, form: &FormRow, row: &SubmissionRow) -> HashSet<String> {
    let hidden: HashSet<String> = with_other_forms(&ctx.visibility.hidden_fields).into_iter().collect();
    let hides = |target: &str| target_fields(target).iter().any(|f| hidden.contains(f));
    let mut out: HashSet<String> = unused_of(&row.unused).filter_map(|u| str_of(u, "field")).filter(|f| hides(f)).map(|f| format!("contact.{f}")).collect();
    let fields = form_field_values(form);
    if let Some(mapped) = row.mapped.as_object() {
        for (key, target) in mapped {
            if target.as_str().is_some_and(hides) {
                out.insert(key.clone());
            }
        }
        return out;
    }
    for field in &fields {
        if let Some(target) = str_of(field, "mapTo").and_then(|m| m.strip_prefix("contact."))
            && hides(target)
        {
            out.insert(str_of(field, "key").unwrap_or("").to_owned());
        }
    }
    if !ctx.visibility.hidden_fields.is_empty() {
        let known: HashSet<&str> = fields.iter().filter_map(|f| str_of(f, "key")).collect();
        if let Some(answers) = row.answers.as_object() {
            for key in answers.keys() {
                if !known.contains(key.as_str()) {
                    out.insert(key.clone());
                }
            }
        }
    }
    out
}

struct Shown {
    label: String,
    kind: Option<String>,
    value: String,
}

fn answer_text(value: &Value) -> String {
    if let Some(names) = file_names(value) {
        return names.join(", ");
    }
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => js_number(n.as_f64().unwrap_or(0.0)),
        Value::Bool(b) => if *b { "Yes" } else { "No" }.to_owned(),
        Value::Array(items) if items.iter().all(Value::is_string) => items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
        Value::Array(items) if items.iter().all(|i| i["priceId"].is_string()) => merge_text(value, None).filter(|names| !names.is_empty()).unwrap_or_else(|| "Yes".to_owned()),
        other => match (other["amountMicros"].as_i64(), other["currency"].as_str()) {
            (Some(micros), Some(currency)) => madops_base::shared::money::display(micros, currency),
            _ => address_text(other).unwrap_or_else(|| stringify(other)),
        },
    }
}

fn shown_answers(form: &FormRow, answers: &Map<String, Value>, hidden: &HashSet<String>) -> Vec<(String, Shown)> {
    let draft = form.draft.get("fields").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let live = form.live().and_then(|l| l.get("fields")).and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let mut labels = IndexMap::new();
    for field in live.iter().chain(draft.iter()) {
        let key = str_of(field, "key").unwrap_or("");
        labels.entry(key).or_insert_with(|| (str_of(field, "label").unwrap_or(""), str_of(field, "type")));
    }
    let extras = answers.keys().map(String::as_str).filter(|key| !labels.contains_key(*key));
    labels.keys().copied().chain(extras)
        .filter(|key| !hidden.contains(*key) && answers.contains_key(*key))
        .map(|key| {
            let (label, kind) = labels.get(key).copied().unwrap_or((key, None));
            let value = answer_text(&answers[key]);
            let value = match kind {
                Some("date") => spoken_day(&value).map_or(value, |(_, day)| day),
                Some("phone") => display_phone(&value, None),
                _ => value,
            };
            (key.to_owned(), Shown { label: label.to_owned(), kind: kind.map(str::to_owned), value })
        })
        .collect()
}

async fn answers_for(ctx: &Ctx, place: &Place, form: &FormRow, row: &SubmissionRow, user_id: &str) -> Result<Option<Vec<(String, Shown)>>, Error> {
    let Some(reader) = reader_as(ctx, Principal { kind: PrincipalKind::User, id: user_id.to_owned(), on_behalf_of: None }, "sites.submissions.get").await? else { return Ok(None) };
    if !reader.services.may_do(MODULE, RoleAction::View).await? || !reads_answers(&reader, place).await? {
        return Ok(None);
    }
    if let Some(contact) = &row.contact_id
        && unseen_ids(&reader, place, std::slice::from_ref(contact)).await?.contains(contact)
    {
        return Ok(None);
    }
    let answers = row.answers.as_object().cloned().unwrap_or_default();
    Ok(Some(shown_answers(form, &answers, &hidden_answers(&reader, form, row))))
}

pub struct Finished {
    pub id: String,
    pub contact_id: Option<String>,
    pub answers: Map<String, Value>,
    pub page_url: Option<String>,
    pub source: Value,
    pub result: Value,
    pub idempotency_key: Option<String>,
    pub device_hash: Option<String>,
    pub country: Option<Option<String>>,
    pub contact_made: bool,
    pub client_hash: Option<String>,
    pub order_id: Option<String>,
    pub mapped: Option<Map<String, Value>>,
    pub unused: Vec<Value>,
    pub site_key: Option<String>,
    pub join_device: bool,
}

struct FromVisit {
    opt_in: Option<Value>,
    touch: Option<Value>,
    contact_made: bool,
}

struct Submitted<'a> {
    id: &'a str,
    contact_id: Option<&'a str>,
    answers: &'a Map<String, Value>,
    page_url: Option<&'a str>,
    click: Option<&'a Value>,
    result: &'a Value,
    order_id: Option<&'a str>,
}

pub(crate) fn event(type_: &str, record: Option<(&str, &str)>, data: Value) -> BusinessEventInput {
    let mut out = BusinessEventInput::new(type_, object(data));
    if let Some((kind, id)) = record {
        out.record_kind = Some(kind.to_owned());
        out.record_id = Some(id.to_owned());
    }
    out
}

pub async fn save_finished(ctx: &Ctx, sites_domain: &str, form: &FormRow, definition: &Value, sub: Finished, now: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    db.execute(
        "INSERT INTO sites_submissions (sub_account_id, account_id, id, form_id, contact_id, answers, page_url, source, status, slide, result, idempotency_key, device_hash, client_hash, order_id, mapped, unused, created_at, updated_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'finished', $9, $10, $11, $12, $13, $14, $15, $16, $17, $17)",
        params![
            &place.sub_account_id,
            &place.account_id,
            &sub.id,
            &form.id,
            sub.contact_id.clone(),
            stringify(&Value::Object(sub.answers.clone())),
            page_only(sub.page_url.as_deref()),
            stringify(&sub.source),
            sub.answers.len() as i64,
            (!sub.result.is_null()).then(|| stringify(&sub.result)),
            sub.idempotency_key.clone(),
            sub.device_hash.clone(),
            sub.client_hash.clone(),
            sub.order_id.clone(),
            sub.mapped.as_ref().map(|m| stringify(&Value::Object(m.clone()))),
            unused_param(&sub.unused),
            now
        ],
    )
    .await?;
    changed(ctx, SUBMISSION_KIND, &sub.id, None, (&json!({ "deletedAt": null }), 1));
    if sub.join_device
        && let (Some(hash), Some(contact)) = (&sub.device_hash, &sub.contact_id)
    {
        join_device(db, &place, hash, contact, true).await?;
    }
    let visit = submission_visit(db, &place, sites_domain, now, sub.page_url.as_deref(), SubmissionVisitor { hash: sub.device_hash.clone(), country: sub.country.clone() }, sub.site_key.as_deref()).await?;
    let opt_in = opt_in_of(db, &place, now, &sub.id, sub.contact_id.as_deref(), &visit).await?;
    let referrer = str_of(&sub.source, "referrer");
    let touch = touch_of(&visit, sub.page_url.as_deref(), referrer);
    submitted(
        ctx,
        form,
        definition,
        Submitted { id: &sub.id, contact_id: sub.contact_id.as_deref(), answers: &sub.answers, page_url: sub.page_url.as_deref(), click: sub.source.get("click"), result: &sub.result, order_id: sub.order_id.as_deref() },
        FromVisit { opt_in, touch, contact_made: sub.contact_made },
    )
    .await?;
    Ok(())
}

const AD_TRACKING: &str = "informational:ad-tracking";
const COOKIE_BANNER: &str = "cookie-banner";

async fn banner_word(ctx: &Ctx, db: &Db, place: &Place, visitor: &str, agrees: bool, about: Value, page: &str) -> Result<(), Error> {
    let with = |more: Value| Value::Object(about.as_object().into_iter().chain(more.as_object()).flatten().map(|(k, v)| (k.clone(), v.clone())).collect());
    if !agrees {
        ctx.tools().call("consent.withdraw", with(json!({ "method": COOKIE_BANNER }))).await?;
        return Ok(());
    }
    let Some(shown) = one(db, "SELECT wording FROM sites_visitor_choices WHERE sub_account_id = $1 AND account_id = $2 AND visitor_hash = $3 ORDER BY at DESC, id DESC LIMIT 1", params![&place.sub_account_id, &place.account_id, visitor]).await? else { return Ok(()) };
    let yes = json!({ "kind": "consent", "source": COOKIE_BANNER, "wording": shown.string("wording"), "doubleOptIn": false, "evidence": { "pageUrl": page } });
    ctx.tools().call("consent.record", with(yes)).await?;
    Ok(())
}

async fn told_of(ctx: &Ctx, definition: &Value, contact_id: Option<&str>) -> Result<Told, Error> {
    let (db, place) = (db_of(ctx)?, place_of(&ctx.tenant)?);
    if let Some(named) = names_to_tell(db, &place, definition).await?.as_array() {
        return Ok(Told { theirs: named.iter().filter_map(Value::as_str).map(str::to_owned).collect(), others: Vec::new() });
    }
    let contact = match contact_id {
        Some(id) => find_records(db, &place, &[id.to_owned()], false).await?.shift_remove(id),
        None => None,
    };
    let (module, owner, followers) = match &contact {
        Some(contact) => ("contacts", contact.owner_id.clone(), contact.follower_ids.as_slice()),
        None => (MODULE, None, [].as_slice()),
    };
    let may = users_who_see(db, &place, module, owner.as_deref(), followers).await?;
    who_is_told(db, &place, &may, owner.as_slice()).await
}

async fn submitted(ctx: &Ctx, form: &FormRow, definition: &Value, sub: Submitted<'_>, visit: FromVisit) -> Result<(), Error> {
    if definition.get("emailTo").and_then(Value::as_array).is_some_and(|e| !e.is_empty()) {
        ctx.activity.event(event(EMAIL_DUE, Some((SUBMISSION_KIND, sub.id)), json!({ "formId": form.id })));
    }
    let contact_id = sub.contact_id;
    let fields = fields_of(definition);
    let terms = fields.iter().find(|f| f.kind == "checkbox" && f.terms == Some(true));
    let click = sub.click.filter(|c| core_js::truthy(c)).map(|c| json!({ "id": c.get("id").cloned().unwrap_or(Value::Null), "kind": c.get("kind").cloned().unwrap_or(Value::Null) }));
    let mut answers = sub.answers.clone();
    if answers.values().any(|a| file_names(a).is_some()) {
        let link = submission_link(ctx, &place_of(&ctx.tenant)?, form, sub.id).await;
        answers.values_mut().filter(|a| file_names(a).is_some()).for_each(|a| *a = json!(link.clone().unwrap_or_else(|| answer_text(a))));
    }
    let mut data = Map::new();
    data.insert("formId".into(), json!(form.id));
    data.insert("kind".into(), json!(form.kind));
    data.insert("contactId".into(), json!(contact_id));
    data.insert("submissionId".into(), json!(sub.id));
    data.insert("answers".into(), Value::Object(answers));
    data.insert("page".into(), json!(page_only(sub.page_url)));
    data.insert("click".into(), click.unwrap_or(Value::Null));
    data.insert("touch".into(), visit.touch.unwrap_or(Value::Null));
    data.insert("contactMade".into(), json!(visit.contact_made));
    if let Some(terms) = terms {
        let answer = sub.answers.get(&terms.key);
        data.insert("termsAccepted".into(), json!(answer == Some(&Value::Bool(true)) || answer == Some(&json!("true"))));
    }
    if let Some(order) = sub.order_id {
        data.insert("orderId".into(), json!(order));
    }
    if !sub.result.is_null() {
        data.insert("score".into(), sub.result.get("score").cloned().unwrap_or(Value::Null));
        data.insert("category".into(), sub.result.get("category").cloned().unwrap_or(Value::Null));
    }
    let told = told_of(ctx, definition, contact_id).await?;
    if !told.theirs.is_empty() || !told.others.is_empty() {
        let mut note = Map::new();
        note.insert("userIds".into(), json!(told.theirs));
        note.insert("others".into(), json!(told.others));
        note.insert("kind".into(), json!("form"));
        note.insert("module".into(), json!(if contact_id.is_some() { "contacts" } else { MODULE }));
        note.insert("title".into(), json!(format!("New {} submission: {}", form.kind, form.name)));
        if let Some(contact) = contact_id {
            note.insert("recordId".into(), json!(contact));
        }
        data.insert("notify".into(), Value::Object(note));
    }
    ctx.activity.event(event("sites.form.submitted", contact_id.map(|c| ("contact", c)), Value::Object(data)));
    if let (Some(opt_in), Some(contact)) = (visit.opt_in, contact_id) {
        ctx.activity.event(event(OPTED_IN, Some(("contact", contact)), opt_in));
    }
    Ok(())
}

struct WaitingRow {
    id: String,
    form_id: String,
    checkout_id: String,
    contact_id: Option<String>,
    answers: Value,
    page_url: Option<String>,
    source: Value,
    result: Value,
    mapped: Value,
    idempotency_key: Option<String>,
    device_hash: Option<String>,
    client_hash: Option<String>,
    total: Value,
    tax: Value,
    paid: bool,
}

const WAITING_SELECT: &str = "SELECT id, form_id, checkout_id, contact_id, answers, page_url, source, result, mapped, idempotency_key, device_hash, client_hash, total, tax, paid_at FROM sites_form_checkouts";

async fn waiting_row(db: &Db, sql: &str, params: &[madops_base::db::Param]) -> Result<Option<WaitingRow>, Error> {
    let found = one(db, sql, params).await?;
    Ok(found.map(|r| WaitingRow {
        id: r.string("id"),
        form_id: r.string("form_id"),
        checkout_id: r.string("checkout_id"),
        contact_id: r.str("contact_id"),
        answers: r.value("answers"),
        page_url: r.str("page_url"),
        source: r.value("source"),
        result: r.value("result"),
        mapped: r.value("mapped"),
        idempotency_key: r.str("idempotency_key"),
        device_hash: r.str("device_hash"),
        client_hash: r.str("client_hash"),
        total: r.value("total"),
        tax: r.value("tax"),
        paid: !r.value("paid_at").is_null(),
    }))
}

struct SubmissionExports;

#[async_trait]
impl FindExport for SubmissionExports {
    async fn find(&self, ctx: &Ctx, place: &Place, owner_id: &str) -> Result<Option<ExportFound>, Error> {
        let db = db_of(ctx)?;
        let Some(made) = one(
            db,
            "SELECT form_id, holds, created_by_kind, created_by_id, created_for FROM sites_submission_exports WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![&place.sub_account_id, &place.account_id, owner_id],
        )
        .await?
        else {
            return Ok(None);
        };
        let form = one(db, "SELECT 1 FROM sites_forms WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, made.string("form_id")]).await?;
        if form.is_none() {
            return Ok(None);
        }
        let holds = read_holds(&made.value("holds")).map(|holds| ExportHolds { views: Some(vec!["contacts".to_owned()]), ..holds });
        Ok(Some(ExportFound { made_by: Some(MadeBy { kind: made.str("created_by_kind"), id: made.str("created_by_id"), for_user: made.str("created_for") }), holds }))
    }
}

pub fn export_owners() -> Vec<(&'static str, Arc<dyn FileOwner>)> {
    vec![(EXPORT_OWNER, export_owner(MODULE, RoleAction::Export, Arc::new(SubmissionExports)))]
}

async fn account_user_emails(db: &Db, place: &Place, emails: &[String]) -> Result<HashSet<String>, Error> {
    let mut wanted: Vec<String> = Vec::new();
    for email in emails {
        let e = js::to_lower(js::trim(email));
        if !e.is_empty() && !wanted.contains(&e) {
            wanted.push(e);
        }
    }
    if wanted.is_empty() {
        return Ok(HashSet::new());
    }
    let found = rows(db, "SELECT lower(email) AS email FROM users WHERE account_id = $1 AND lower(email) = ANY ($2::text[])", params![&place.account_id, wanted]).await?;
    Ok(found.iter().map(|r| r.string("email")).collect())
}

async fn require_answers(ctx: &Ctx, place: &Place) -> Result<(), Error> {
    if reads_answers(ctx, place).await? { Ok(()) } else { Err(ToolError::new(ErrorCode::Forbidden, ANSWERS_CLOSED).into()) }
}

async fn shown_submission(ctx: &Ctx, db: &Db, place: &Place, row: &SubmissionRow) -> Result<(FormRow, HashSet<String>), Error> {
    require_answers(ctx, place).await?;
    if let Some(contact) = &row.contact_id
        && unseen_ids(ctx, place, std::slice::from_ref(contact)).await?.contains(contact)
    {
        return Err(not_found().into());
    }
    let form = require_form(db, place, &row.form_id, false).await?;
    let hidden = hidden_answers(ctx, &form, row);
    Ok((form, hidden))
}

struct Wanted<'a> {
    form_id: Option<&'a str>,
    contact_id: Option<&'a str>,
    trash: bool,
    from: Option<&'a str>,
    to: Option<&'a str>,
}

async fn visible_submissions(ctx: &Ctx, db: &Db, place: &Place, wanted: Wanted<'_>) -> Result<Vec<SubmissionRow>, Error> {
    let all: Vec<SubmissionRow> = rows(
        db,
        &format!(
            "{SUBMISSION_SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND ($3::uuid IS NULL OR form_id = $3) AND (deleted_at IS NOT NULL) = $4
       AND ($5::timestamptz IS NULL OR created_at >= $5) AND ($6::timestamptz IS NULL OR created_at <= $6) AND ($7::uuid IS NULL OR contact_id = $7) ORDER BY created_at DESC, id DESC"
        ),
        params![&place.sub_account_id, &place.account_id, wanted.form_id, wanted.trash, wanted.from, wanted.to, wanted.contact_id],
    )
    .await?
    .iter()
    .map(SubmissionRow::from_row)
    .collect();
    let contacts: Vec<String> = all.iter().filter_map(|row| row.contact_id.clone()).collect();
    let hidden = unseen_ids(ctx, place, &contacts).await?;
    Ok(all.into_iter().filter(|r| r.contact_id.as_ref().is_none_or(|c| !hidden.contains(c))).collect())
}

fn plain(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace("{{", "{ {")
}

async fn submission_pdf(ctx: &Ctx, form: &FormRow, row: &SubmissionRow, hidden: &HashSet<String>) -> Result<String, Error> {
    let line = |text: &str| json!({ "type": "text", "props": { "text": plain(text) } });
    let theme = match ctx.tools().call("brands.theme.get", json!({})).await? {
        CallResult::Ok { data, .. } => serde_json::from_value::<BrandTheme>(data).ok(),
        CallResult::Err(_) => None,
    };
    let place = place_of(&ctx.tenant)?;
    let language = place_language(db_of(ctx)?, &place).await?;
    let at = core_js::date_parse(&row.created_at).filter(|_| language != "en").map_or_else(|| minute_of(&row.created_at), |at| date_time_said(language, at));
    let mut children = vec![json!({ "type": "heading", "props": { "text": plain(&form.name), "level": 1 } }), line(&words(language, "server.pdf.submitted", &[("at", &at)]))];
    if let Some(page) = page_only(row.page_url.as_deref()) {
        children.push(line(&words(language, "server.pdf.formPage", &[("page", &page)])));
    }
    if let Some(utm) = row.source.get("utm").and_then(Value::as_object) {
        for (k, v) in utm {
            children.push(line(&format!("{k}: {}", js_text_of(v))));
        }
    }
    let answers = row.answers.as_object().cloned().unwrap_or_default();
    for (_, a) in shown_answers(form, &answers, hidden) {
        children.push(line(&format!("{}: {}", a.label, a.value)));
    }
    let document: Document = serde_json::from_value(json!({ "format": 1, "kind": "print", "body": [{ "type": "section", "children": children }] })).map_err(|e| Error::other(e.to_string()))?;
    let options = PrintOptions {
        title: form.name.clone(),
        language,
        saved_at: Some(row.created_at.clone()),
        tokens: resolve_tokens(theme.as_ref(), None),
        fill: Arc::new(NO_FILL),
        data: None,
        base: None,
        field: None,
        image: None,
        sandbox: None,
        max_pages: None,
        owner: Some(place.sub_account_id),
    };
    let rendered = render_pdf(&ctx.services.seams(), &document, options).await.map_err(|e| match e {
        RenderError::Failed(error) => error,
        refusal => Error::other(refusal.to_string()),
    })?;
    Ok(STANDARD.encode(rendered.bytes))
}

fn js_text_of(value: &Value) -> String {
    crate::forms::definition::js_text(Some(value))
}

async fn finish_waiting(ctx: &Ctx, deps: &Deps, waiting: &WaitingRow, order_id: Option<String>, now: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let form = require_form(db, &place, &waiting.form_id, false).await?;
    db.execute(
        "UPDATE sites_form_checkouts SET paid_at = $4, order_id = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![&place.sub_account_id, &place.account_id, &waiting.id, now, order_id.clone()],
    )
    .await?;
    let definition = form.live().cloned().unwrap_or_else(|| form.draft.clone());
    let source = &waiting.source;
    let page_url = source.get("page").and_then(Value::as_str).map(str::to_owned).or_else(|| waiting.page_url.clone());
    let sub = Finished {
        id: waiting.id.clone(),
        contact_id: waiting.contact_id.clone(),
        answers: waiting.answers.as_object().cloned().unwrap_or_default(),
        page_url,
        source: json!({
            "referrer": source.get("referrer").filter(|r| r.is_string()).cloned().unwrap_or(Value::Null),
            "utm": source.get("utm").filter(|u| !u.is_null()).cloned().unwrap_or_else(|| json!({})),
            "click": source.get("click").cloned().unwrap_or(Value::Null),
            "visit": source.get("visit").cloned().unwrap_or(Value::Null),
        }),
        result: waiting.result.clone(),
        idempotency_key: waiting.idempotency_key.clone(),
        device_hash: waiting.device_hash.clone(),
        country: None,
        contact_made: source.get("contactMade") == Some(&Value::Bool(true)),
        client_hash: waiting.client_hash.clone(),
        order_id,
        mapped: waiting.mapped.as_object().cloned(),
        unused: unused_of(&source["unused"]).cloned().collect(),
        site_key: None,
        join_device: false,
    };
    save_finished(ctx, &deps.sites_domain, &form, &definition, sub, now).await
}

async fn sending_grant(db: &Db, place: &Place, deps: &Deps, definition: &Value, page_url: Option<&str>) -> Result<Option<String>, Error> {
    let host = page_url.and_then(parse).map(|u| js::to_lower(&u.hostname));
    if let Some(host) = host {
        let suffix = format!(".{}", js::to_lower(&deps.sites_domain));
        let key = host.strip_suffix(&suffix).map(str::to_owned);
        let framing = match key.filter(|k| !k.contains('.')) {
            Some(key) => one(
                db,
                "SELECT live->>'grantId' AS grant FROM sites_projects WHERE sub_account_id = $1 AND account_id = $2 AND site_key = $3 AND live IS NOT NULL AND deleted_at IS NULL",
                params![&place.sub_account_id, &place.account_id, key],
            )
            .await?,
            None => one(
                db,
                "SELECT p.live->>'grantId' AS grant FROM sites_domains d JOIN sites_projects p ON p.sub_account_id = d.sub_account_id AND p.account_id = d.account_id AND p.id = d.project_id
              WHERE d.sub_account_id = $1 AND d.account_id = $2 AND d.status = 'verified' AND (d.host = $3 OR 'www.' || d.host = $3) AND p.live IS NOT NULL AND p.deleted_at IS NULL LIMIT 1",
                params![&place.sub_account_id, &place.account_id, &host],
            )
            .await?,
        };
        if let Some(grant) = framing.and_then(|r| r.str("grant")).filter(|g| !g.is_empty()) {
            return Ok(Some(grant));
        }
    }
    Ok(str_of(definition, "publishedUnder").map(str::to_owned))
}

pub(crate) fn forms_entry(key: &'static str, may_call: Vec<&'static str>, turnstile: bool) -> VisitorEntry {
    VisitorEntry {
        turnstile,
        token: Arc::new(move |input: &Value| Some(PublicToken { kind: FORM_TOKEN.to_owned(), value: input.get(key).and_then(Value::as_str).unwrap_or("").to_owned() })),
        host: false,
        portal_host: false,
        form_on: None,
        may_call,
        own_object: false,
        proves: None,
        allowed_hosts: Some(Arc::new(move |input: Value, ctx: Ctx| {
            Box::pin(async move {
                let deps = deps(&ctx)?;
                let db = db_of(&ctx)?;
                let place = place_of(&ctx.tenant)?;
                let mut hosts = visitor_hosts(db, &place, &deps.sites_domain, &deps.form_base, false, true).await?;
                let extra = rows(db, "SELECT jsonb_object_keys(p.settings->'formHosts') AS host FROM sites_forms f JOIN sites_projects p ON (p.sub_account_id,p.account_id,p.id) = (f.sub_account_id,f.account_id,f.project_id)
                    WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id = $3 AND p.deleted_at IS NULL AND p.purged_at IS NULL",
                    params![&place.sub_account_id, &place.account_id, input[key].as_str().unwrap_or("")]).await?;
                hosts.extend(extra.iter().map(|row| row.string("host")));
                Ok(hosts)
            })
        })),
    }
}

async fn open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = public_form(db, &place, input["id"].as_str().unwrap_or("")).await?;
    let definition = match live_definition(&row, deps.now()) {
        Ok(definition) => definition,
        Err(Error::Tool(e)) if e.code == ErrorCode::Forbidden => {
            let message = row.live().and_then(|l| str_of(l, "closedMessage")).unwrap_or("This form is closed.");
            return Ok(json!({ "open": false, "closedMessage": message, "fields": [], "prefill": {}, "resume": null }));
        }
        Err(other) => return Err(other),
    };
    let fields: Vec<Value> = definition.get("fields").and_then(Value::as_array).cloned().unwrap_or_default();
    let typed = fields_of(&definition);
    let mut prefill = Map::new();
    let mut resume = Value::Null;
    if let Some(token) = input.get("deviceToken").and_then(Value::as_str) {
        let device = sha(token);
        let last = one(
            db,
            &format!("{SUBMISSION_SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND form_id = $3 AND device_hash = $4 AND deleted_at IS NULL AND status <> 'spam' ORDER BY created_at DESC LIMIT 1"),
            params![&place.sub_account_id, &place.account_id, &row.id, &device],
        )
        .await?
        .as_ref()
        .map(SubmissionRow::from_row);
        if let Some(last) = last {
            for field in &typed {
                let mapped = field.map_to.as_ref().and_then(Option::as_deref).is_some_and(|m| m.starts_with("contact."));
                if let Some(answer) = last.answers.get(&field.key)
                    && mapped
                    && !["consent", "payment", "file"].contains(&field.kind.as_str())
                {
                    prefill.insert(field.key.clone(), answer.clone());
                }
            }
            if last.status == "partial" {
                let mut answers = last.answers;
                if let Some(answers) = answers.as_object_mut() {
                    typed.iter().filter(|f| f.kind == "file").for_each(|f| drop(answers.remove(&f.key)));
                }
                resume = json!({ "responseId": last.id, "slide": last.slide, "answers": answers });
            }
        }
    }
    if let Some(page) = input.get("pageUrl").and_then(Value::as_str).and_then(parse) {
        for field in &typed {
            if let Some(from) = field.prefill_from.as_ref().filter(|_| field.kind != "file")
                && let Some(value) = page.param(from)
                && !prefill.contains_key(&field.key)
            {
                prefill.insert(field.key.clone(), json!(value));
            }
        }
    }
    let mut answer = Map::new();
    if let Some(service) = turnstile(&ctx) {
        answer.insert("turnstile".into(), visitor_prompt(&*service, &ctx, "form_submit").to_json());
    }
    answer.insert("open".into(), json!(true));
    answer.insert("closedMessage".into(), Value::Null);
    answer.insert("fields".into(), json!(fields));
    answer.insert("prefill".into(), json!(prefill));
    answer.insert("resume".into(), json!(resume));
    Ok(Value::Object(answer))
}

fn with_url(result: &Value, url: Value) -> Value {
    let mut out = result.as_object().cloned().unwrap_or_default();
    out.insert("url".into(), url);
    Value::Object(out)
}

fn answer(status: &str, device_token: &str) -> Map<String, Value> {
    object(json!({
        "status": status,
        "submissionId": null,
        "responseId": null,
        "contactId": null,
        "deviceToken": device_token,
        "checkoutId": null,
        "payUrl": null,
        "total": null,
        "tax": null,
        "result": null,
        "calculated": {},
    }))
}

fn with(mut base: Map<String, Value>, more: Value) -> Value {
    for (k, v) in object(more) {
        base.insert(k, v);
    }
    Value::Object(base)
}

pub async fn call_ok(ctx: &Ctx, name: &str, input: Value) -> Result<Value, Error> {
    match ctx.tools().call(name, input).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(error.into()),
    }
}

pub(crate) fn turnstile(ctx: &Ctx) -> Option<Arc<dyn Turnstile>> {
    ctx.services.seams().find::<dyn Turnstile>()
}

async fn submit(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_turnstile(turnstile(&ctx), &ctx, "form_submit").await?;
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let row = public_form(db, &place, input["formId"].as_str().unwrap_or("")).await?;
    let definition = live_definition(&row, deps.now())?;
    if let Some(revision) = input.get("revision")
        && *revision != crate::forms::html::revision(&definition)
    {
        return Err(refuse(&[Problem::new("revision", "This Form has changed. Refresh the published fields and consent wording.")]));
    }
    let fields = fields_of(&definition);
    let device_token = input.get("deviceToken").and_then(Value::as_str).map_or_else(|| URL_SAFE_NO_PAD.encode(rand::random::<[u8; 24]>()), str::to_owned);
    let input_str = |key: &str| input.get(key).and_then(Value::as_str);
    let page_url = input_str("pageUrl");
    let referrer = input_str("referrer");
    let request_key = if let Some(key) = input_str("idempotencyKey").filter(|key| !key.is_empty()) {
        lock_key(db, &["sites-submit", &row.id, key]).await?;
        Some(key.to_owned())
    } else {
        None
    };
    if let Some(key) = request_key.as_deref() {
        let again = one(db, &format!("{SUBMISSION_SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND form_id = $3 AND idempotency_key = $4"), params![&place.sub_account_id, &place.account_id, &row.id, key]).await?.as_ref().map(SubmissionRow::from_row);
        if let Some(again) = again {
            let status = match again.status.as_str() {
                "spam" => "spam",
                "partial" => "partial",
                _ => "saved",
            };
            let result = if core_js::truthy(&again.result) { with_url(&again.result, Value::Null) } else { Value::Null };
            let response = if again.status == "partial" { json!(again.id) } else { Value::Null };
            return Ok(kept(&ctx, with(answer(status, &device_token), json!({ "submissionId": again.id, "responseId": response, "result": result }))));
        }
        let waiting = waiting_row(db, &format!("{WAITING_SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND form_id = $3 AND idempotency_key = $4 AND paid_at IS NULL"), params![&place.sub_account_id, &place.account_id, &row.id, key]).await?;
        if let Some(waiting) = waiting {
            return Ok(kept(&ctx, with(answer("awaiting-payment", &device_token), json!({ "checkoutId": waiting.checkout_id, "total": waiting.total, "tax": waiting.tax }))));
        }
    }
    if let Some(response) = input_str("responseId")
        && let Some(finished) = load_submission(db, &place, response, false, true).await?.filter(|e| e.form_id == row.id && e.status == "finished")
    {
        let result = if core_js::truthy(&finished.result) { with_url(&finished.result, Value::Null) } else { Value::Null };
        return Ok(kept(&ctx, with(answer("saved", &device_token), json!({ "submissionId": finished.id, "result": result }))));
    }
    let partial = input.get("partial") == Some(&Value::Bool(true)) && (row.kind == "survey" || row.kind == "quiz");
    let empty_answers = Map::new();
    let language = place_language(db, &place).await?;
    let Checked { asked, mut answers, calculated } = check_answers(&definition, input.get("answers").and_then(Value::as_object).unwrap_or(&empty_answers), partial, language)?;
    let id = new_id();
    let home = if input.get("address").is_some() || fields.iter().any(|f| f.kind == "address") { place_country(db, &place).await?.or_else(|| visitor_place(&ctx).country) } else { None };
    let mut sale: Option<Sale> = None;
    let mut address: Option<Value> = None;
    if !partial && fields.iter().any(|f| f.kind == "payment") {
        let (worked, mut problems) = sale_of(&definition, &answers, &id, language);
        if !worked.items.is_empty() && worked.taxed {
            let answered = |delivered: bool| fields.iter().filter(|f| f.kind == "address" && delivery_target(f).is_some() == delivered).find_map(|f| Some((&f.key, answers.get(&f.key)?)));
            let sent_to = answered(true).filter(|_| input.get("address").is_none());
            let given = input.get("address").or_else(|| sent_to.or_else(|| answered(false)).map(|(_, value)| value));
            match tax_address(given, home.as_deref()) {
                Ok(whole) => address = Some(whole),
                Err(problem) => problems.push(match sent_to {
                    Some((key, _)) => Problem { path: format!("answers.{key}"), ..problem },
                    None => problem,
                }),
            }
        }
        if !problems.is_empty() {
            return Err(refuse(&problems));
        }
        for (k, v) in &worked.answers {
            answers.insert(k.clone(), v.clone());
        }
        if !worked.items.is_empty() {
            sale = Some(worked);
        }
    }
    let contactless = definition.get("contactless") == Some(&Value::Bool(true));
    let device_given = input_str("deviceToken").map(sha);
    let mut source = submission_source(db, &place, page_url, referrer, device_given.as_deref(), &now).await?;
    let from = visitor_place(&ctx);
    let country = from.country.clone();
    let visit = submission_visit(db, &place, &deps.sites_domain, &now, page_url, SubmissionVisitor { hash: Some(sha(&device_token)), country: Some(country.clone()) }, None).await?;
    let mut ads: Option<bool> = None;
    if let Some(visitor) = input_str("visitorToken").map(sha).filter(|_| !from.crawler) {
        let seen = submission_visit(db, &place, &deps.sites_domain, &now, page_url, SubmissionVisitor { hash: Some(visitor.clone()), country: Some(country.clone()) }, None).await?;
        ads = seen.ads;
        if seen.tracked
            && !in_networks(from.address.as_deref(), &own_networks(db, &place).await?)
            && let Some(visit) = visit_now(db, &place, &visitor).await?
        {
            source["visit"] = json!({ "id": visit, "at": now });
        }
    }
    let arrived = arrival(&row, touch_of(&visit, page_url, referrer).as_ref(), page_url, referrer, &source);
    let verified = if partial { None } else { fields.iter().find(|f| f.kind == "phone" && f.verify == Some(true) && answers.get(&f.key).and_then(Value::as_str).is_some_and(|v| !js::trim(v).is_empty())) };
    let mut proven: Option<String> = None;
    let mut code_passed: Option<String> = None;
    if let Some(checked) = verified.filter(|_| !contactless) {
        let phone = dialled(&answer_text(&answers[&checked.key]));
        let key = format!("{}:{phone}", row.id);
        let typed = input_str("phoneCode").map(js::trim).unwrap_or("");
        if typed.is_empty() {
            if let Some(address) = ctx.client_address.as_deref().filter(|a| !a.is_empty()) {
                ctx.services.count_attempt(PHONE_CODE_ADDRESS, address).await?;
            }
            ctx.services.count_attempt(PHONE_CODE_SENDS, &key).await?;
            if let Some(refused) = count_visitor_sends(&ctx, std::slice::from_ref(&phone), None).await? {
                return Err(refused.into());
            }
            let mut upsert = arrived.clone();
            upsert.insert("phone".into(), json!(phone));
            let upserted = call_ok(&ctx, "contacts.upsert", Value::Object(upsert)).await?;
            let contact = upserted.get("contact").and_then(|c| c.get("id")).and_then(Value::as_str).unwrap_or("").to_owned();
            let code_id = new_id();
            db.execute(
                "INSERT INTO sites_phone_codes (sub_account_id, account_id, id, form_id, contact_id, phone, expires_at, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                params![&place.sub_account_id, &place.account_id, &code_id, &row.id, &contact, &phone, iso_ms(deps.now() + PHONE_CODE_MS), &now],
            )
            .await?;
            ctx.activity.event(event(PHONE_CODE_DUE, Some((PHONE_CODE_KIND, &code_id)), json!({ "formId": row.id })));
            return Ok(with(answer("awaiting-code", &device_token), json!({ "calculated": calculated })));
        }
        ctx.services.count_attempt(PHONE_CODE_TRIES, &key).await?;
        let code = one(
            db,
            "SELECT id, code_hash, expires_at, used_at, contact_id FROM sites_phone_codes WHERE sub_account_id = $1 AND account_id = $2 AND form_id = $3 AND phone = $4 AND code_hash IS NOT NULL ORDER BY created_at DESC, id DESC LIMIT 1 FOR UPDATE",
            params![&place.sub_account_id, &place.account_id, &row.id, &phone],
        )
        .await?;
        let Some(code) = code.filter(|c| c.str("code_hash").as_deref() == Some(sha(typed).as_str())) else {
            return Err(refuse(&[Problem::new("phoneCode", "That code is wrong.")]));
        };
        if !code.value("used_at").is_null() || code.ms("expires_at").unwrap_or(0) <= deps.now() {
            return Err(refuse(&[Problem::new("phoneCode", "That code no longer works: ask for a new one.")]));
        }
        ctx.services.passed_attempt(PHONE_CODE_TRIES, &key).await?;
        code_passed = Some(phone.clone());
        db.execute("UPDATE sites_phone_codes SET used_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, code.string("id"), &now]).await?;
        if let (Some(contact), Some(number)) = (code.str("contact_id"), normalise_phone(&phone, Some(&phone_country(db, &place).await?)))
            && confirmed_addresses(db, &place, &contact).await?.contains(&number)
        {
            proven = Some(contact);
        }
    }
    let result = if row.kind == "quiz" && !partial { score(&definition, &answers) } else { Value::Null };
    let client = ctx.client_address.as_deref().filter(|a| !a.is_empty()).map(sha);
    let mut spam = false;
    if let Some(client) = &client {
        let recent = one(
            db,
            "SELECT count(*)::text AS n FROM sites_submissions WHERE sub_account_id = $1 AND account_id = $2 AND form_id = $3 AND client_hash = $4 AND created_at > $5::timestamptz - interval '1 minute'",
            params![&place.sub_account_id, &place.account_id, &row.id, client, &now],
        )
        .await?;
        spam = recent.and_then(|r| r.i64("n")).unwrap_or(0) >= SPAM_PER_MINUTE;
    }
    let mut added = claim(&ctx, db, &place, &row.id, &fields, &mut answers, deps.now()).await?;
    let mut contact_id: Option<String> = None;
    let mut contact_made = false;
    let mut unused: Vec<Value> = Vec::new();
    let mapping = mapping_of(&definition, &answers);
    let unproven = partial && fields.iter().any(|f| f.kind == "phone" && f.verify == Some(true));
    if !spam && !contactless && !unproven {
        let mut values = contact_values(&fields, &answers);
        if let Some(address) = values.get_mut("address").filter(|a| a["country"].is_null()) {
            address["country"] = json!(home);
        }
        let save_to = definition.get("scoring").and_then(|s| s.get("saveTo")).and_then(Value::as_str);
        if !result.is_null()
            && let Some(target) = save_to.and_then(|s| s.strip_prefix("contact."))
        {
            let category = result.get("category").filter(|c| !c.is_null());
            let message = result.get("message").filter(|m| m.as_str() != Some(""));
            let value = category.or(message).or(result.get("score")).cloned().unwrap_or(Value::Null);
            if !value.is_null() {
                if CONTACT_FIELDS.iter().any(|f| f == target) {
                    values.insert(target.to_owned(), json!(js_text_of(&value)));
                } else {
                    let mut more = values.get("fields").and_then(Value::as_object).cloned().unwrap_or_default();
                    more.insert(target.to_owned(), value);
                    values.insert("fields".into(), Value::Object(more));
                }
            }
        }
        let nobody_yet = partial && values.contains_key(BIRTH) && !values.contains_key("firstName") && !values.contains_key("lastName");
        if !nobody_yet && (values.contains_key("email") || values.contains_key("phone")) {
            let misfits = fit_file_fields(db, &place, &fields, &mut values, &mut added).await?;
            let mut upsert = values.clone();
            upsert.extend(arrived);
            let fitted = fit_contact(&ctx, upsert, &mapping).await?;
            (contact_id, contact_made, unused) = (fitted.contact_id, fitted.made, fitted.unused);
            let proven = proven.is_some() && proven == contact_id;
            if let (Some(page), Some(visitor), Some(contact)) = (page_url, input_str("visitorToken"), contact_id.as_deref())
                && (proven || fitted.created)
            {
                tie_visitor(&ctx, page, visitor, contact, proven).await?;
            }
            unused.extend(misfits);
        }
        if !partial {
            let typed = |type_: &str| {
                let target = format!("contact.{type_}");
                let answer = |f: &FormField| answers.get(&f.key).and_then(Value::as_str).map(js::trim).filter(|v| !v.is_empty());
                let mapped = fields.iter().filter(|f| map_to(f) == Some(target.as_str()));
                let given = mapped.rev().find_map(answer).or_else(|| fields.iter().filter(|f| f.kind == type_ && delivery_target(f).is_none()).find_map(answer));
                given.map(str::to_owned)
            };
            let phone = typed("phone").map(|p| dialled(&p));
            let held = code_passed.is_some() && code_passed == phone;
            let left = BoxesLeft {
                email: typed("email"),
                phone,
                page: page_only(page_url).unwrap_or_else(|| format!("{}{}", deps.form_base, row.id)),
                empty_counts: held || contact_made,
                made: contact_id.as_deref().filter(|_| !held),
            };
            let shown: Vec<&FormField> = fields.iter().filter(|f| asked.contains(&f.key)).collect();
            for (key, reason) in keep_consent_boxes(&ctx, db, &place, &shown, &answers, &left).await? {
                unused.push(json!({ "key": key, "field": null, "reason": reason }));
            }
            let boxed = fields.iter().any(|f| f.consent.as_ref().is_some_and(|c| c.purpose == AD_TRACKING && c.checked_by_default != Some(true)) && answers.get(&f.key) == Some(&Value::Bool(true)));
            if let (Some(agrees), Some(visitor), Some(page)) = (ads.filter(|_| !boxed), input_str("visitorToken").map(sha), page_only(page_url)) {
                let at = match (typed("email"), typed("phone")) {
                    (Some(email), _) => Some(("email", json!({ "email": email }))),
                    (None, Some(phone)) => Some(("sms", json!({ "phone": dialled(&phone) }))),
                    (None, None) => None,
                };
                if let Some((channel, destination)) = at {
                    let mut about = json!({ "channel": channel, "purpose": AD_TRACKING, "destination": destination });
                    if let Some(contact) = &contact_id {
                        about["contactId"] = json!(contact);
                    }
                    banner_word(&ctx, db, &place, &visitor, agrees, about, &page).await?;
                }
            }
        }
    }
    let status = if spam {
        "spam"
    } else if partial {
        "partial"
    } else {
        "finished"
    };
    let result_with = |url: Value| if result.is_null() { Value::Null } else { with_url(&result, url) };
    if let Some(sale) = sale.as_ref().filter(|_| status == "finished") {
        let values = contact_values(&fields, &answers);
        let mut customer = Map::new();
        for key in ["email", "phone", "firstName", "lastName"] {
            if let Some(Value::String(v)) = values.get(key) {
                customer.insert(key.to_owned(), json!(v));
            }
        }
        if let Some(address) = &address {
            customer.insert("address".into(), address.clone());
        }
        let mut create = Map::new();
        create.insert("items".into(), Value::Array(sale.items.clone()));
        create.insert("reference".into(), json!({ "kind": SUBMISSION_REFERENCE, "id": id }));
        let (delivery, ships) = delivery_asked(&fields, &asked, &answers, home.as_deref());
        if let Some(delivery) = delivery {
            create.insert("delivery".into(), delivery);
        }
        if !ships {
            create.insert("shipping".into(), json!(false));
        }
        create.insert("customer".into(), Value::Object(customer));
        if let Some(coupon) = input_str("couponCode").map(js::trim).filter(|c| !c.is_empty()) {
            create.insert("couponCode".into(), json!(coupon));
        }
        if let Some(account) = definition.get("paymentAccountId").filter(|a| !a.is_null()) {
            create.insert("paymentAccountId".into(), account.clone());
        }
        if let Some(contact) = &contact_id {
            create.insert("contactId".into(), json!(contact));
        }
        if let Some(page) = page_url {
            create.insert("cameFrom".into(), madops_base::json::without_nulls(&json!({ "page": page, "referrer": referrer, "formId": row.id })));
        }
        if deps.form_base.starts_with("https://") {
            create.insert("returnUrl".into(), json!(format!("{}{}?paid=1", deps.form_base, row.id)));
        }
        let checkout = call_ok(&ctx, "payments.checkouts.create", Value::Object(create)).await.map_err(|e| of_question(e, &fields))?;
        for field in fields.iter().filter(|f| f.payment.is_some()) {
            for item in answers.get_mut(&field.key).and_then(Value::as_array_mut).into_iter().flatten() {
                let lines = checkout["lines"].as_array().map_or(&[][..], Vec::as_slice);
                let asked = |i: usize| lines.len() == sale.items.len() && sale.items[i]["priceId"] == item["priceId"];
                if let Some((_, line)) = lines.iter().enumerate().find(|(i, line)| line["priceId"] == item["priceId"] || asked(*i)) {
                    item["name"] = line["description"].clone();
                }
            }
        }
        let checkout_id = checkout.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        let total = checkout.get("total").cloned().unwrap_or(Value::Null);
        let tax = checkout.get("tax").cloned().unwrap_or(Value::Null);
        let mut kept_source = source.as_object().cloned().unwrap_or_default();
        kept_source.insert("contactMade".into(), json!(contact_made));
        kept_source.insert("page".into(), json!(campaign_page(page_url)));
        kept_source.insert("unused".into(), json!(unused));
        db.execute(
            "INSERT INTO sites_form_checkouts (sub_account_id, account_id, id, form_id, checkout_id, contact_id, answers, page_url, source, result, idempotency_key, device_hash, client_hash, total, tax, mapped, created_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)",
            params![
                &place.sub_account_id,
                &place.account_id,
                &id,
                &row.id,
                &checkout_id,
                contact_id.clone(),
                stringify(&Value::Object(answers.clone())),
                page_only(page_url),
                stringify(&Value::Object(kept_source)),
                (!result.is_null()).then(|| stringify(&result)),
                request_key.as_deref(),
                sha(&device_token),
                client.clone(),
                stringify(&total),
                stringify(&tax),
                stringify(&Value::Object(mapping.clone())),
                &now
            ],
        )
        .await?;
        keep(&ctx, db, &place, &added, &id, contact_id.as_deref()).await?;
        let pays_on_page = checkout.get("asksOnPage") == Some(&Value::Bool(true)) || checkout.get("lines").and_then(Value::as_array).is_some_and(|lines| lines.is_empty() || lines.iter().any(|l| l.get("trial").is_some_and(|t| !t.is_null())));
        if !pays_on_page && total.get("amountMicros").and_then(Value::as_f64) == Some(0.0) {
            let paid = call_ok(&ctx, "payments.checkouts.complete", json!({ "id": checkout_id })).await?;
            let waiting = waiting_row(db, &format!("{WAITING_SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE"), params![&place.sub_account_id, &place.account_id, &id]).await?;
            if let Some(waiting) = waiting.filter(|w| !w.paid) {
                let order = paid.get("order").and_then(|o| o.get("id")).and_then(Value::as_str).map(str::to_owned);
                finish_waiting(&ctx, &deps, &waiting, order, &now).await?;
            }
            return Ok(with(answer("saved", &device_token), json!({ "submissionId": id, "total": total, "tax": tax, "result": result_with(Value::Null), "calculated": calculated })));
        }
        let pay_url = checkout.get("payUrl").filter(|u| !u.is_null()).cloned().unwrap_or(Value::Null);
        return Ok(with(answer("awaiting-payment", &device_token), json!({ "checkoutId": checkout_id, "payUrl": pay_url, "total": total, "tax": tax, "result": result_with(Value::Null), "calculated": calculated })));
    }
    let existing = match input_str("responseId") {
        Some(response) => load_submission(db, &place, response, false, true).await?,
        None => None,
    };
    let existing = existing.filter(|e| e.form_id == row.id && e.status == "partial");
    let saved = existing.as_ref().map_or(&id, |e| &e.id).clone();
    let filed_on = contact_id.clone().or_else(|| existing.as_ref().and_then(|e| e.contact_id.clone())).filter(|_| !spam);
    keep(&ctx, db, &place, &added, &saved, filed_on.as_deref()).await?;
    match existing {
        Some(existing) => {
            let mut merged = existing.answers.as_object().cloned().unwrap_or_default();
            for (k, v) in &answers {
                merged.insert(k.clone(), v.clone());
            }
            let mapped = existing.mapped.as_object().map(|before| {
                let mut out: Map<String, Value> = before.iter().filter(|(k, _)| !answers.contains_key(*k)).map(|(k, v)| (k.clone(), v.clone())).collect();
                for (k, v) in &mapping {
                    out.insert(k.clone(), v.clone());
                }
                out
            });
            unused.extend(unused_of(&existing.unused).filter(|u| str_of(u, "key").is_some_and(|key| !answers.contains_key(key))).cloned());
            db.execute(
                "UPDATE sites_submissions SET answers = $4, contact_id = coalesce($5, contact_id), status = $6, slide = $7, result = $8, updated_at = $9, mapped = $10, idempotency_key = coalesce($11, idempotency_key), unused = $12, source = source || $13::jsonb, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                params![
                    &place.sub_account_id,
                    &place.account_id,
                    &saved,
                    stringify(&Value::Object(merged.clone())),
                    contact_id.clone(),
                    status,
                    merged.len() as i64,
                    (!result.is_null()).then(|| stringify(&result)),
                    &now,
                    mapped.as_ref().map(|m| stringify(&Value::Object(m.clone()))),
                    request_key.as_deref().filter(|_| status == "finished"),
                    unused_param(&unused),
                    stringify(&json!({ "visit": source.get("visit") }))
                ],
            )
            .await?;
            changed(&ctx, SUBMISSION_KIND, &saved, Some((&submission_state(existing.deleted_at.as_deref()), existing.row_version)), (&json!({ "deletedAt": null }), existing.row_version + 1));
            if status == "finished" {
                let sub_contact = contact_id.clone().or_else(|| existing.contact_id.clone());
                let click = existing.source.get("click").filter(|c| !c.is_null()).or(source.get("click")).cloned().unwrap_or(Value::Null);
                let opt_in = opt_in_of(db, &place, &now, &saved, sub_contact.as_deref(), &visit).await?;
                let touch = touch_of(&visit, page_url, str_of(&source, "referrer"));
                let made = existing.source.get("contactMade") == Some(&Value::Bool(true)) || (existing.contact_id.is_none() && contact_made);
                submitted(
                    &ctx,
                    &row,
                    &definition,
                    Submitted { id: &saved, contact_id: sub_contact.as_deref(), answers: &answers, page_url, click: Some(&click), result: &result, order_id: None },
                    FromVisit { opt_in, touch, contact_made: made },
                )
                .await?;
            }
        }
        None if status == "finished" => {
            let sub = Finished {
                id: id.clone(),
                contact_id: contact_id.clone(),
                answers: answers.clone(),
                page_url: page_url.map(str::to_owned),
                source: source.clone(),
                result: result.clone(),
                idempotency_key: request_key.clone(),
                device_hash: Some(sha(&device_token)),
                country: Some(country.clone()),
                contact_made,
                client_hash: client.clone(),
                order_id: None,
                mapped: Some(mapping.clone()),
                unused,
                site_key: None,
                join_device: false,
            };
            save_finished(&ctx, &deps.sites_domain, &row, &definition, sub, &now).await?;
        }
        None => {
            let kept_source = if status == "partial" {
                let mut s = source.as_object().cloned().unwrap_or_default();
                s.insert("contactMade".into(), json!(contact_made));
                Value::Object(s)
            } else {
                source.clone()
            };
            db.execute(
                "INSERT INTO sites_submissions (sub_account_id, account_id, id, form_id, contact_id, answers, page_url, source, status, slide, result, idempotency_key, device_hash, client_hash, mapped, unused, created_at, updated_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $17)",
                params![
                    &place.sub_account_id,
                    &place.account_id,
                    &id,
                    &row.id,
                    contact_id.clone(),
                    stringify(&Value::Object(answers.clone())),
                    page_only(page_url),
                    stringify(&kept_source),
                    status,
                    answers.len() as i64,
                    (!result.is_null()).then(|| stringify(&result)),
                    request_key.as_deref(),
                    sha(&device_token),
                    client.clone(),
                    stringify(&Value::Object(mapping.clone())),
                    unused_param(&unused),
                    &now
                ],
            )
            .await?;
            changed(&ctx, SUBMISSION_KIND, &id, None, (&json!({ "deletedAt": null }), 1));
        }
    }
    let next_url = if partial {
        None
    } else {
        let visit = submission_visit(db, &place, &deps.sites_domain, &now, page_url, SubmissionVisitor { hash: None, country: None }, None).await?;
        next_step_of(&visit)
    };
    let out_status = if spam {
        "spam"
    } else if partial {
        "partial"
    } else {
        "saved"
    };
    let out_result = match (&next_url, result.is_null()) {
        (None, true) => Value::Null,
        (Some(url), true) => json!({ "score": null, "category": null, "message": "", "url": url }),
        (url, false) => with_url(&result, json!(url)),
    };
    Ok(with(
        answer(out_status, &device_token),
        json!({
            "submissionId": if partial { Value::Null } else { json!(saved) },
            "responseId": if partial { json!(saved) } else { Value::Null },
            "contactId": null,
            "result": out_result,
            "calculated": calculated,
        }),
    ))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(row) = load_submission(db, &place, input["id"].as_str().unwrap_or(""), false, false).await? else { return Err(not_found().into()) };
    let (form, hidden) = shown_submission(&ctx, db, &place, &row).await?;
    let pdf = if input.get("pdf") == Some(&Value::Bool(true)) { json!(submission_pdf(&ctx, &form, &row, &hidden).await?) } else { Value::Null };
    let mut out = object(submission_out(&row, &hidden));
    out.insert("pdfBase64".into(), pdf);
    Ok(Value::Object(out))
}

fn page_of(input: &Value, key: &str, found: Vec<SubmissionRow>) -> Result<(Vec<SubmissionRow>, Value), Error> {
    let offset = input["cursor"].as_str().map_or(Ok(0), |cursor| read_cursor(cursor, key))?;
    let next = offset + input["limit"].as_i64().unwrap_or(50);
    let cursor = if found.len() as i64 > next { json!(write_cursor(next, key)) } else { Value::Null };
    Ok((found.into_iter().take(next as usize).skip(offset as usize).collect(), cursor))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let form = require_form(db, &place, input["formId"].as_str().unwrap_or(""), false).await?;
    let from = input.get("from").and_then(Value::as_str);
    let to = input.get("to").and_then(Value::as_str);
    if let (Some(from), Some(to)) = (from, to)
        && let (Some(a), Some(b)) = (core_js::date_parse(from), core_js::date_parse(to))
        && b < a
    {
        return Err(refuse(&[Problem::new("to", "The range ends before it starts.")]));
    }
    let status = input.get("status").and_then(Value::as_str);
    let trash = input.get("trash") == Some(&Value::Bool(true));
    let key = list_key(&json!({ "list": "sites.submissions.list", "formId": form.id, "from": from, "to": to, "status": status, "trash": trash }));
    let visible = visible_submissions(&ctx, db, &place, Wanted { form_id: Some(&form.id), contact_id: None, trash, from, to }).await?;
    let mut counts: HashMap<&str, i64> = HashMap::from([("finished", 0), ("partial", 0), ("spam", 0)]);
    for r in &visible {
        if let Some(n) = counts.get_mut(r.status.as_str()) {
            *n += 1;
        }
    }
    let (page, cursor) = page_of(&input, &key, visible.into_iter().filter(|r| status.is_none_or(|s| r.status == s)).collect())?;
    let reads = reads_answers(&ctx, &place).await?;
    let page: Vec<Value> = page
        .into_iter()
        .map(|mut r| {
            if !reads {
                r.answers = json!({});
                r.unused = Value::Null;
            }
            submission_out(&r, &hidden_answers(&ctx, &form, &r))
        })
        .collect();
    Ok(json!({ "submissions": page, "answersClosed": (!reads).then_some(ANSWERS_CLOSED), "cursor": cursor, "counts": { "finished": counts["finished"], "partial": counts["partial"], "spam": counts["spam"] } }))
}

async fn of_contact(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact = visible_record(&ctx, &place, input["contactId"].as_str().unwrap_or(""), VisibleOptions::default()).await?;
    let only = input.get("id").and_then(Value::as_str);
    let mut found = visible_submissions(&ctx, db, &place, Wanted { form_id: None, contact_id: Some(&contact.id), trash: false, from: None, to: None }).await?;
    found.retain(|row| only.is_none_or(|id| row.id == id));
    if let (Some(id), true) = (only, found.is_empty()) {
        let unpaid = one(
            db,
            &format!("{UNPAID_SELECT} AND sub_account_id = $1 AND account_id = $2 AND id = $3 AND (contact_id = $4 OR ($5 AND contact_id IS NULL))"),
            params![&place.sub_account_id, &place.account_id, id, &contact.id, ctx.services.may_do(MODULE, RoleAction::View).await?],
        )
        .await?;
        found.extend(unpaid.as_ref().map(SubmissionRow::from_row));
    }
    let forms = forms_of(db, &place, &found).await?;
    found.retain(|row| forms.contains_key(&row.form_id));
    let (page, cursor) = page_of(&input, &input_key("sites.submissions.of-contact", &input), found)?;
    let out = page.iter().map(|row| {
        let form = &forms[&row.form_id];
        let answers = row.answers.as_object().cloned().unwrap_or_default();
        let shown = shown_answers(form, &answers, &hidden_answers(&ctx, form, row));
        json!({
            "id": row.id,
            "projectId": (!form.gone).then_some(&form.project_id),
            "form": form.name,
            "status": row.status,
            "pageUrl": page_only(row.page_url.as_deref()),
            "at": row.created_at,
            "answers": shown.into_iter().map(|(key, a)| json!({ "question": a.label, "type": a.kind, "answer": a.value, "value": answers[&key], "files": file_names(&answers[&key]).map_or_else(|| json!([]), |_| answers[&key].clone()) })).collect::<Vec<_>>(),
        })
    });
    Ok(json!({ "submissions": out.collect::<Vec<_>>(), "cursor": cursor }))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(row) = load_submission(db, &place, input["id"].as_str().unwrap_or(""), true, true).await? else { return Err(not_found().into()) };
    let (_, hidden) = shown_submission(&ctx, db, &place, &row).await?;
    if row.deleted_at.is_some() {
        return Ok(kept(&ctx, submission_out(&row, &hidden)));
    }
    let now = now_iso(&ctx);
    db.execute("UPDATE sites_submissions SET deleted_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, &row.id, &now]).await?;
    changed(&ctx, SUBMISSION_KIND, &row.id, Some((&submission_state(row.deleted_at.as_deref()), row.row_version)), (&json!({ "deletedAt": now }), row.row_version + 1));
    Ok(submission_out(&row, &hidden))
}

async fn export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let form = require_form(db, &place, input["formId"].as_str().unwrap_or(""), false).await?;
    require_answers(&ctx, &place).await?;
    let Some(store) = ctx.services.seams().find::<dyn FilePut>() else {
        return Err(refuse(&[Problem::new("formId", "Exports are not set up on this server: it keeps no files.")]));
    };
    let found = visible_submissions(&ctx, db, &place, Wanted { form_id: Some(&form.id), contact_id: None, trash: false, from: None, to: None }).await?;
    let mut hidden_of: HashMap<String, HashSet<String>> = HashMap::new();
    let mut shown = Map::new();
    for (i, r) in found.iter().enumerate() {
        if i > 0 && i % 1_024 == 0 {
            tokio::task::yield_now().await;
        }
        let hidden = hidden_answers(&ctx, &form, r);
        if let Some(answers) = r.answers.as_object() {
            for key in answers.keys() {
                if !hidden.contains(key) {
                    shown.insert(key.clone(), Value::Bool(true));
                }
            }
        }
        hidden_of.insert(r.id.clone(), hidden);
    }
    let fields = shown_answers(&form, &shown, &HashSet::new());
    let mut header: Vec<String> = ["Submission", "Submitted at", "Status", "Contact", "Page", "Referrer", "Campaign", "Order"].iter().map(|s| (*s).to_owned()).collect();
    header.extend(fields.iter().map(|(_, f)| f.label.clone()));
    let csv = csv_file(&header, &found, |r| {
        let every: HashSet<String> = r.answers.as_object().map(|a| a.keys().cloned().collect()).unwrap_or_default();
        let out = submission_out(r, hidden_of.get(&r.id).unwrap_or(&every));
        let text = |key: &str| out.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
        let utm = out["source"]["utm"].as_object().map(|u| u.iter().map(|(k, v)| format!("{k}={}", js_text_of(v))).collect::<Vec<_>>().join("&")).unwrap_or_default();
        let mut cells = vec![text("id"), text("at"), text("status"), text("contactId"), text("pageUrl"), out["source"]["referrer"].as_str().unwrap_or("").to_owned(), utm, text("orderId")];
        let answers = out["answers"].as_object().cloned().unwrap_or_default();
        cells.extend(fields.iter().map(|(key, _)| answers.get(key).map(answer_text).unwrap_or_default()));
        cells
    });
    let export_id = new_id();
    let named = js::trim(&NOT_NAME.replace_all(&form.name, "")).to_owned();
    let day = js::slice(&iso_ms(deps.now()), 0, Some(10));
    let name = format!("{}-submissions-{day}.csv", if named.is_empty() { "form" } else { named.as_str() });
    let file = add_owned_file(
        db,
        &place,
        store.as_ref(),
        OwnedFile {
            owner_kind: EXPORT_OWNER,
            owner_id: &export_id,
            name: &name,
            content_type: "text/csv",
            content: &csv,
            created_by: CreatedBy { kind: ctx.tenant.principal.kind.as_str().to_owned(), id: ctx.tenant.principal.id.clone() },
        },
    )
    .await?;
    let all_fields = form_field_values(&form);
    let by_form: HashMap<String, String> = all_fields.iter().filter_map(|f| Some((str_of(f, "key")?.to_owned(), str_of(f, "mapTo")?.strip_prefix("contact.")?.to_owned()))).fold(HashMap::new(), |mut m, (k, v)| {
        m.insert(k, v);
        m
    });
    let known: HashSet<&str> = all_fields.iter().filter_map(|f| str_of(f, "key")).collect();
    let columns: HashSet<&str> = fields.iter().map(|(k, _)| k.as_str()).collect();
    let mut targets = IndexSet::new();
    let mut any_field = false;
    for (i, r) in found.iter().enumerate() {
        if i > 0 && i % 1_024 == 0 {
            tokio::task::yield_now().await;
        }
        let Some(answers) = r.answers.as_object() else { continue };
        for key in answers.keys() {
            let hides = hidden_of.get(&r.id).is_none_or(|h| h.contains(key));
            if !columns.contains(key.as_str()) || hides {
                continue;
            }
            let target = match r.mapped.as_object() {
                Some(mapped) => mapped.get(key).map(|t| js_text_of(t)),
                None => by_form.get(key).cloned(),
            };
            match target {
                Some(target) => {
                    targets.extend(target_fields(&target));
                }
                None => {
                    if r.mapped.is_null() && !known.contains(key.as_str()) {
                        any_field = true;
                    }
                }
            }
        }
    }
    let held = holds_json(&ExportHolds { fields: [("contact".to_owned(), if any_field { HeldKeys::Every } else { HeldKeys::Keys(targets.into_iter().collect()) })].into_iter().collect(), views: None });
    db.execute(
        "INSERT INTO sites_submission_exports (sub_account_id, account_id, id, form_id, file_id, rows, holds, created_by_kind, created_by_id, created_for)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        params![
            &place.sub_account_id,
            &place.account_id,
            &export_id,
            &form.id,
            &file.id,
            found.len() as i64,
            stringify(&held),
            ctx.tenant.principal.kind.as_str(),
            &ctx.tenant.principal.id,
            acting_user(&ctx.tenant)
        ],
    )
    .await?;
    changed(&ctx, EXPORT_OWNER, &file.id, None, (&json!({ "formId": form.id, "rows": found.len() }), file.version));
    let link = call_ok(&ctx, "records.files.link", json!({ "fileId": file.id })).await?;
    Ok(json!({ "url": link.get("url").cloned().unwrap_or(Value::Null), "expiresAt": link.get("expiresAt").cloned().unwrap_or(Value::Null), "rows": found.len() }))
}

async fn describe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = json!({ "rows": [], "from": null, "form": "" });
    let Some(row) = load_submission(db, &place, input["id"].as_str().unwrap_or_default(), false, false).await? else { return Ok(none) };
    let Some(form) = load_form(db, &place, &row.form_id, false).await? else { return Ok(none) };
    let user_id = input["userId"].as_str().unwrap_or_default();
    let shown = answers_for(&ctx, &place, &form, &row, user_id).await?;
    let reader = reader_as(&ctx, Principal { kind: PrincipalKind::User, id: user_id.to_owned(), on_behalf_of: None }, "contacts.get").await?;
    let from = match (&reader, &row.contact_id) {
        (Some(reader), Some(contact)) if shown.is_some() => names_shown(reader, &place, std::slice::from_ref(contact)).await?.get(contact).cloned().filter(|name| *name != format!("this {}", kind_spec("contact").word)),
        _ => None,
    };
    let shown = shown.unwrap_or_default();
    Ok(json!({ "from": from, "form": form.name, "rows": shown.iter().filter(|(_, a)| !a.value.is_empty()).map(|(_, a)| json!({ "label": a.label, "value": a.value })).collect::<Vec<_>>() }))
}

async fn email(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = |reason: &str| Ok(kept(&ctx, json!({ "sent": 0, "waiting": 0, "reason": reason })));
    let record_id = input.get("recordId").and_then(Value::as_str);
    let (Some(SUBMISSION_KIND), Some(record_id)) = (input.get("recordKind").and_then(Value::as_str), record_id) else { return none("The event names no submission.") };
    let Some(row) = load_submission(db, &place, record_id, false, false).await?.filter(|r| r.status == "finished") else { return none("The submission is gone or not finished.") };
    let form = load_form(db, &place, &row.form_id, false).await?;
    let Some((form, definition)) = form.and_then(|f| f.live().cloned().map(|d| (f, d))) else { return none("The form emails no one.") };
    let email_to: Vec<String> = definition.get("emailTo").and_then(Value::as_array).map(|e| e.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    if email_to.is_empty() {
        return none("The form emails no one.");
    }
    let grant = sending_grant(db, &place, &deps, &definition, row.page_url.as_deref()).await?;
    let page = page_only(row.page_url.as_deref());
    let mut head = vec![format!("Submitted on {}", spoken_minute(&row.created_at))];
    let opened = submission_link(&ctx, &place, &form, &row.id).await;
    if let Some(page) = &page {
        head.push(format!("Page: {page}"));
    }
    head.push(String::new());
    let users = users_by_email(db, &place, &email_to).await?;
    let staff = account_user_emails(db, &place, &email_to).await?;
    let mut sent = 0;
    let mut waiting = 0;
    let mut skipped: Vec<String> = Vec::new();
    let answers = row.answers.as_object().cloned().unwrap_or_default();
    let submitter = contact_values(&fields_of(&definition), &answers).get("email").cloned();
    let reply_to = submitter.as_ref().and_then(Value::as_str).map(js::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let mut addresses: Vec<String> = Vec::new();
    for a in &email_to {
        let lower = js::to_lower(a);
        if !addresses.contains(&lower) {
            addresses.push(lower);
        }
    }
    addresses.sort_by(|a, b| js::cmp16(a, b));
    for to in addresses {
        let user_id = users.get(&to).cloned();
        if user_id.is_none() && staff.contains(&to) {
            skipped.push(format!("{to} is a User who cannot work in this Sub-account now."));
            continue;
        }
        let shown = match &user_id {
            None => Some(shown_answers(&form, &answers, &HashSet::new())),
            Some(user) => answers_for(&ctx, &place, &form, &row, user).await?,
        };
        let Some(shown) = shown else {
            skipped.push(format!("{to} may not see this submission."));
            continue;
        };
        let mut lines = head.clone();
        lines.extend(shown.iter().map(|(_, a)| format!("{}: {}", a.label, a.value)));
        let link = opened.as_deref().filter(|_| user_id.is_some());
        if let Some(url) = link {
            lines.push(String::new());
            lines.push(format!("{OPEN_SUBMISSION}: {url}"));
        }
        let system = link.map_or_else(|| json!({}), |url| json!({ "action": { "label": OPEN_SUBMISSION, "url": url } }));
        let notice = match &reply_to {
            Some(reply) if shown.iter().any(|(_, a)| js::to_lower(js::trim(&a.value)) == js::to_lower(reply)) => json!({ "replyTo": reply }),
            _ => json!({}),
        };
        let message = json!({ "to": to, "subject": format!("New {} submission: {}", form.kind, form.name), "text": lines.join("\n"), "purpose": "informational:form-submissions", "system": system, "notice": notice });
        let out = ctx.tools().call_with("email.send", message.clone(), NestedCallOptions { key: Some(to.clone()), under_grant: grant.clone(), ..NestedCallOptions::default() }).await?;
        match out {
            CallResult::Ok { .. } => sent += 1,
            CallResult::Err(error) if error.code == ErrorCode::ApprovalRequired => {
                waiting += 1;
                if let (Some(approval), Some(grant)) = (error.approval.as_ref().map(|a| a.id.clone()), &grant) {
                    let inserted = db.execute(
                        "INSERT INTO sites_form_emails (sub_account_id, account_id, approval_id, submission_id, address, grant_id, email, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
               ON CONFLICT (sub_account_id, account_id, approval_id) DO NOTHING",
                        params![&place.sub_account_id, &place.account_id, &approval, &row.id, &to, grant, stringify(&message), now_iso(&ctx)],
                    )
                    .await?;
                    if inserted > 0 {
                        changed(&ctx, FORM_EMAIL_KIND, &approval, None, (&json!({ "status": "waiting" }), 1));
                    }
                }
            }
            CallResult::Err(error) => return Err(error.into()),
        }
    }
    let reason = if sent == 0 && waiting > 0 {
        json!("Each email waits for a person to approve it.")
    } else if skipped.is_empty() {
        Value::Null
    } else {
        json!(skipped.join(" "))
    };
    let out = json!({ "sent": sent, "waiting": waiting, "reason": reason });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn email_approved(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = |reason: &str| Ok(kept(&ctx, json!({ "sent": 0, "closed": 0, "reason": reason })));
    let record_id = input.get("recordId").and_then(Value::as_str);
    let (Some(APPROVAL_KIND), Some(record_id)) = (input.get("recordKind").and_then(Value::as_str), record_id) else { return none("The event names no request.") };
    let Some(wait) = one(
        db,
        "SELECT submission_id, address, grant_id::text AS grant_id, email FROM sites_form_emails WHERE sub_account_id = $1 AND account_id = $2 AND approval_id = $3 AND status = 'waiting' FOR UPDATE",
        params![&place.sub_account_id, &place.account_id, record_id],
    )
    .await?
    else {
        return none("No form email waits for this request.");
    };
    let decide = async |status: &str| {
        db.execute(
            "UPDATE sites_form_emails SET status = $5, decided_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND approval_id = $3",
            params![&place.sub_account_id, &place.account_id, record_id, now_iso(&ctx), status],
        )
        .await?;
        changed(&ctx, FORM_EMAIL_KIND, record_id, Some((&json!({ "status": "waiting" }), 1)), (&json!({ "status": status }), 2));
        Ok::<(), Error>(())
    };
    let close = || async {
        decide("closed").await?;
        Ok::<Value, Error>(json!({ "sent": 0, "closed": 1, "reason": "The request was not approved for this email, or its submission is gone." }))
    };
    let address = wait.string("address");
    let Some(submission) = load_submission(db, &place, &wait.string("submission_id"), false, false).await?.filter(|s| s.status == "finished") else { return close().await };
    let user_id = users_by_email(db, &place, std::slice::from_ref(&address)).await?.get(&js::to_lower(&address)).cloned();
    if user_id.is_none() && !account_user_emails(db, &place, std::slice::from_ref(&address)).await?.is_empty() {
        return close().await;
    }
    let email = wait.value("email");
    if let Some(user) = &user_id {
        let form = load_form(db, &place, &submission.form_id, false).await?;
        let shown = match &form {
            None => None,
            Some(form) => answers_for(&ctx, &place, form, &submission, user).await?,
        };
        let text = str_of(&email, "text").unwrap_or("");
        let after: Vec<&str> = text.split("\n\n").skip(1).collect();
        let after = after.join("\n\n");
        let kept_lines: Vec<&str> = after.split('\n').filter(|l| !l.is_empty()).collect();
        let action = &email["system"]["action"];
        let own = action["label"].as_str().zip(action["url"].as_str());
        let shown_text: Vec<String> = shown.iter().flatten().map(|(_, a)| format!("{}: {}", a.label, a.value)).chain(own.map(|(label, url)| format!("{label}: {url}"))).collect();
        let seen: HashSet<&str> = shown_text.iter().flat_map(|a| a.split('\n')).collect();
        if shown.is_none() || kept_lines.iter().any(|l| !seen.contains(l)) {
            return close().await;
        }
    }
    let out = ctx
        .tools()
        .call_with("email.send", email, NestedCallOptions { key: Some(address.clone()), under_grant: wait.str("grant_id"), approval_id: Some(record_id.to_owned()), ..NestedCallOptions::default() })
        .await?;
    match out {
        CallResult::Ok { .. } => {
            decide("sent").await?;
            Ok(json!({ "sent": 1, "closed": 0, "reason": null }))
        }
        CallResult::Err(error) if error.code == ErrorCode::ApprovalRequired => none("The request still waits for a person."),
        CallResult::Err(error) if error.code == ErrorCode::Forbidden => close().await,
        CallResult::Err(error) => Err(error.into()),
    }
}

async fn payment_report(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if ctx.via.is_empty() {
        return Err(ToolError::new(ErrorCode::Forbidden, "Only Payments reports a form's payment, inside its own call.").into());
    }
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let waiting = waiting_row(
        db,
        &format!("{WAITING_SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND checkout_id = $4 FOR UPDATE"),
        params![&place.sub_account_id, &place.account_id, input["submissionId"].as_str().unwrap_or(""), input["checkoutId"].as_str().unwrap_or("")],
    )
    .await?;
    let Some(mut waiting) = waiting else { return Err(not_found().into()) };
    if input["status"].as_str() != Some("paid") || waiting.paid {
        return Ok(kept(&ctx, json!({ "submissionId": if waiting.paid { json!(waiting.id) } else { Value::Null }, "refund": null })));
    }
    if let Some(total) = input.get("orderTotal") {
        waiting.total = total.clone();
    }
    finish_waiting(&ctx, &deps, &waiting, input.get("orderId").and_then(Value::as_str).map(str::to_owned), &now_iso(&ctx)).await?;
    Ok(json!({ "submissionId": waiting.id, "refund": null }))
}

async fn phone_code(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = |reason: &str| Ok(kept(&ctx, json!({ "sent": false, "reason": reason })));
    let record_id = input.get("recordId").and_then(Value::as_str);
    let (Some(PHONE_CODE_KIND), Some(record_id)) = (input.get("recordKind").and_then(Value::as_str), record_id) else { return none("The event names no phone code.") };
    let asked = one(
        db,
        "SELECT id, form_id, contact_id, phone, expires_at, sent_at, used_at FROM sites_phone_codes WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
        params![&place.sub_account_id, &place.account_id, record_id],
    )
    .await?;
    let Some(asked) = asked.filter(|a| !a.value("contact_id").is_null()) else { return none("The request is gone.") };
    if !asked.value("sent_at").is_null() || !asked.value("used_at").is_null() {
        return none("Its code was texted already.");
    }
    if asked.ms("expires_at").unwrap_or(0) <= deps.now() {
        return none("The request expired before its code went.");
    }
    let Some(form) = load_form(db, &place, &asked.string("form_id"), false).await? else { return none("The form is gone.") };
    let code = format!("{:06}", rand::rng().random_range(0..1_000_000));
    call_ok(
        &ctx,
        "conversations.send",
        json!({
            "contactId": asked.string("contact_id"),
            "channel": "sms",
            "to": asked.string("phone"),
            "code": code,
            "body": words(place_language(db, &place).await?, "server.form.codeText", &[("code", CODE_MASK), ("form", &form.name)]),
            "purpose": "informational:verification",
        }),
    )
    .await?;
    db.execute(
        "UPDATE sites_phone_codes SET code_hash = $4, sent_at = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![&place.sub_account_id, &place.account_id, asked.string("id"), sha(&code), now_iso(&ctx)],
    )
    .await?;
    Ok(json!({ "sent": true, "reason": null }))
}

fn payment_report_input() -> Schema {
    z::object([
        ("submissionId", ID.clone()),
        ("checkoutId", ID.clone()),
        ("paymentId", ID.clone().optional()),
        ("orderId", ID.clone().optional()),
        ("orderTotal", money().optional()),
        ("status", z::enumeration(&["paid", "failed", "refunded"])),
        ("amount", money()),
    ])
}

fn payment_report_output() -> Schema {
    z::object([("submissionId", ID.clone().nullable()), ("refund", z::object([("reason", z::string())]).nullable())])
}

const NO_SUBMISSION_UNDO: &str = "A submission is taken out with sites.submissions.delete.";

pub fn tools() -> Vec<Tool> {
    let principals_visitor = || vec![PrincipalKind::Visitor];
    let money_example = json!({ "submissionId": EXAMPLE_ID, "checkoutId": EXAMPLE_ID, "status": "paid", "amount": { "amountMicros": 20_000_000, "currency": "USD" } });
    vec![
        record_tool(Tool {
            name: "sites.forms.open",
            title: "Open a form as a visitor",
            description: "What a visitor's device gets when a published form loads: whether it is open (and its closed message), its fields, what to prefill (only on a device that submitted before, from its own answers) and a partial survey to resume. If the answer includes turnstile, render that siteKey with its action and cData, keep Visitor-Session, and send a fresh proof as the Turnstile-Response header on each sites.forms.submit call.",
            input: z::object([("id", ID.clone()), ("deviceToken", bearer_text(z::string().max(200)).optional()), ("pageUrl", z::string().max(2000).optional())]),
            output: z::object([
                ("open", z::boolean()),
                ("turnstile", turnstile_prompt().optional()),
                ("closedMessage", z::string().nullable()),
                ("fields", z::array(z::record(z::string(), z::unknown()))),
                ("prefill", z::record(z::string(), z::unknown())),
                ("resume", z::object([("responseId", ID.clone()), ("slide", z::number().int()), ("answers", z::record(z::string(), z::unknown()))]).nullable()),
            ]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            principals: principals_visitor(),
            visitor: Some(forms_entry("id", Vec::new(), false)),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(open),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.forms.submit",
            title: "Submit a form",
            description: "A visitor's answers to a published form, survey or quiz, checked again on our server: conditions decide which fields count, calculations and scores are worked out here, required fields and types are checked. The Contact is matched by email or phone, or made, unless the form is contactless; ticked consent boxes reach the consent ledger. partial saves a survey or quiz as it goes (responseId continues it until it is finished, after which it is answered as saved; a quiz is scored when finished); idempotencyKey saves a double press once; visitorToken, the one sites.visits.record answered, counts it as a conversion of that visit. A form that sells answers awaiting-payment with the checkout to pay (payments.checkouts.complete), its total and tax: catalogue prices the field offers (a payment answer names them: true, a price id, or { priceId, quantity }), its fixed amount, or a donation ({ amountMicros, currency }) at or above its minimum; a taxed one needs address (street, city, postcode and country, by its name or code); couponCode applies a coupon. The submission is saved once the payment succeeds; a total of zero is saved at once, with no card.",
            input: z::object([
                ("formId", ID.clone()),
                ("revision", z::string().max(64).optional()),
                ("answers", z::record(z::string(), z::unknown())),
                ("pageUrl", z::string().max(2000).optional()),
                ("referrer", z::string().max(2000).optional()),
                ("deviceToken", bearer_text(z::string().max(200)).optional()),
                ("visitorToken", bearer_text(z::string().max(200)).optional()),
                ("idempotencyKey", z::string().max(200).optional()),
                ("partial", z::boolean().optional()),
                ("responseId", ID.clone().optional()),
                ("phoneCode", z::string().max(20).optional()),
                ("couponCode", z::string().max(100).optional()),
                ("address", z::record(z::string(), z::unknown()).optional()),
                ("score", z::number().optional()),
            ]),
            output: z::object([
                ("status", z::enumeration(&["saved", "partial", "spam", "awaiting-payment", "awaiting-code", "awaiting-confirmation"])),
                ("submissionId", ID.clone().nullable()),
                ("responseId", ID.clone().nullable()),
                ("contactId", ID.clone().nullable()),
                ("deviceToken", z::string()),
                ("checkoutId", ID.clone().nullable()),
                ("payUrl", z::string().nullable()),
                ("total", money().nullable()),
                ("tax", money().nullable()),
                (
                    "result",
                    z::object([
                        ("score", z::number().nullable()),
                        ("category", z::string().nullable()),
                        ("message", z::string()),
                        ("url", z::string().nullable()),
                        ("max", z::number().nullable().optional()),
                        ("title", z::string().nullable().optional()),
                        ("colour", z::string().nullable().optional()),
                        ("button", z::object([("text", z::string()), ("url", z::string())]).nullable().optional()),
                    ])
                    .nullable(),
                ),
                ("calculated", z::record(z::string(), z::unknown())),
            ]),
            not_shown_once: vec!["deviceToken"],
            tables: vec!["sites_submissions", "sites_phone_codes", "sites_form_uploads", "owned_files", "record_files", "record_file_blobs"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::None { none: NO_SUBMISSION_UNDO, leaves: vec![SUBMISSION_KIND, "consent-entry", "checkout"] },
            permission: Permission { module: MODULE, action: RoleAction::Create },
            principals: principals_visitor(),
            visitor: Some(forms_entry("formId", vec!["contacts.upsert", "consent.record", "consent.withdraw", "payments.checkouts.create", "payments.checkouts.complete"], true)),
            attempt_limits: phone_code_limits(),
            examples: vec![json!({ "formId": EXAMPLE_ID, "answers": { "email": "ada@example.com" } })],
            handler: handler(submit),
            ..Tool::default()
        }),
        upload_tool(),
        record_tool(Tool {
            name: "sites.submissions.get",
            title: "Read a submission",
            description: "One submission with every answer, its Contact, page, source and time; pdf: true adds it as a PDF (base64). A question that takes files answers with each file's id and name; records.files.link opens one. Answers mapped to a field the caller's Role hides stay hidden, in the PDF too; one whose Contact the Role does not show is not found. Needs the right to view Contacts too.",
            input: z::object([("id", ID.clone()), ("pdf", flag())]),
            output: z::object({
                let mut fields = submission_out_fields();
                fields.push(("pdfBase64", z::string().nullable()));
                fields
            }),
            action_class: ActionClass::Read,
            includes: vec!["brands.theme.get"],
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.submissions.describe",
            title: "Read a submission's answers for a Notification",
            description: "For the Notifications mailer only. The answers of one submission as its User may see them, by the form's own labels.",
            input: z::object([("id", ID.clone()), ("userId", ID.clone())]),
            output: z::object([("rows", z::array(z::object([("label", z::string()), ("value", z::string())]))), ("from", z::string().nullable()), ("form", z::string())]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            principals: vec![PrincipalKind::System],
            examples: vec![json!({ "id": EXAMPLE_ID, "userId": EXAMPLE_ID })],
            handler: handler(describe),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.submissions.list",
            title: "List a form's submissions",
            description: "A form's submissions, newest first, by time and status (finished, partial, spam), or its trash, with counts of each. They follow the caller's Record visibility: one whose Contact the Role does not show is left out, and hidden fields stay hidden. Without the right to view Contacts it answers when, from which page and how many, without the answers.",
            input: z::object([
                ("formId", ID.clone()),
                ("cursor", z::string().optional()),
                ("limit", z::coerce_number().int().min(1.0).max(200.0).optional()),
                ("from", instant().optional()),
                ("to", instant().optional()),
                ("status", z::enumeration(&["finished", "partial", "spam"]).optional()),
                ("trash", flag()),
            ]),
            output: z::object([
                ("submissions", z::array(submission_out_schema())),
                ("answersClosed", z::string().nullable().describe("Why the answers are left out; null when they are shown.")),
                ("cursor", z::string().nullable()),
                ("counts", z::object([("finished", z::number().int()), ("partial", z::number().int()), ("spam", z::number().int())])),
            ]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "formId": EXAMPLE_ID })],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.submissions.of-contact",
            title: "Read a Contact's answers",
            description: "What a Contact answered on forms, newest first: each form's name, the page, the time, whether it was finished, left partial or taken for spam, and its questions with their answers in words; records.files.link opens the files they sent. For whoever may open the Contact, also without the right to view Sites; answers in fields their Role hides are left out. id gives one submission only, also one whose payment never came (unpaid), as payments.checkouts.list names it.",
            input: z::object([
                ("contactId", ID.clone()),
                ("id", ID.clone().optional()),
                ("cursor", z::string().optional()),
                ("limit", z::coerce_number().int().min(1.0).max(200.0).optional()),
            ]),
            output: z::object([
                (
                    "submissions",
                    z::array(z::object([
                        ("id", ID.clone()),
                        ("projectId", ID.clone().nullable().describe("The form's Site; null once that is deleted.")),
                        ("form", z::string()),
                        ("status", z::enumeration(&["finished", "partial", "spam", "unpaid"])),
                        ("pageUrl", z::string().nullable()),
                        ("at", instant()),
                        ("answers", z::array(z::object([("question", z::string()), ("type", z::string().nullable().describe("The field's type; null when the form no longer has it.")), ("answer", z::string()), ("value", z::unknown().describe("The answer as it was sent.")), ("files", z::array(z::object([("id", ID.clone()), ("name", z::string())])))]))),
                    ])),
                ),
                ("cursor", z::string().nullable()),
            ]),
            action_class: ActionClass::Read,
            permission: Permission { module: "contacts", action: RoleAction::View },
            principals: AGENT_PRINCIPALS.to_vec(),
            examples: vec![json!({ "contactId": EXAMPLE_ID })],
            handler: handler(of_contact),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.submissions.delete",
            title: "Delete a submission",
            description: "Moves a submission to the trash; its Contact stays as it is. Undo brings it back. Needs the right to view Contacts too.",
            input: z::object([("id", ID.clone())]),
            output: submission_out_schema(),
            tables: vec!["sites_submissions"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Delete },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.submissions.export",
            title: "Export a form's submissions",
            description: "A form's submissions as a CSV (every answer, its Contact, page, source and time) behind a short-lived link (records.files.link, at most 15 minutes); a fresh link needs a new call and its permission check. It follows the caller's Record visibility, and fields their Role hides are left out. Needs the right to view Contacts too. An internal agent waits for a person: every bulk export does.",
            input: z::object([("formId", ID.clone())]),
            output: z::object([("url", z::string()), ("expiresAt", instant()), ("rows", z::number().int())]),
            tables: vec!["owned_files", "sites_submission_exports"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An export is a file made once; a new export makes another."),
            permission: Permission { module: MODULE, action: RoleAction::Export },
            sensitive: Some(Sensitivity::always(SensitiveKind::BulkExport)),
            includes: vec!["records.files.link"],
            examples: vec![json!({ "formId": EXAMPLE_ID })],
            handler: handler(export),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.forms.email",
            title: "Email a form's answers",
            description: "The platform's own job: emails a finished submission's answers to each address its form names (emailTo), as the Sub-account, under the Grant of the agent that published the page framing the form or the form itself: a User of the Sub-account gets them as they would read them now (sites.submissions.get: answers their Role hides left out, none when their Role does not let them view Sites and Contacts or does not show its Contact); any other address gets every answer, as whoever set it chose (only a Role that views Contacts and sees every Contact field the form collects may set one). That Grant's Send limit holds a send to an address outside it for a person's approval; a form people published sends at once. It reads the submission and the form itself, never addresses or words from the event.",
            input: event_job_input(),
            output: z::object([("sent", z::number().int()), ("waiting", z::number().int()), ("reason", z::string().nullable())]),
            tables: vec!["sites_form_emails", "email_messages"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An email that went cannot be called back."),
            permission: Permission { module: MODULE, action: RoleAction::View },
            principals: vec![PrincipalKind::System],
            on_events: vec![EMAIL_DUE],
            when_paused: Some(WhenPaused::Hold),
            platform_calls: vec!["email.send"],
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": EMAIL_DUE, "recordKind": SUBMISSION_KIND, "recordId": EXAMPLE_ID })],
            handler: handler(email),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.forms.email-approved",
            title: "Send a form's approved email",
            description: "The platform's own job: once a person decides a request that a form's email filed (an agent's Grant held it for approval), sends that very email again with the approval, under the same Grant. The approval decides: an approved one goes once, a rejected one is refused and goes nowhere. It reads the email it kept with the submission, never anything from the event, and sends nothing for a submission deleted since.",
            input: event_job_input(),
            output: z::object([("sent", z::number().int()), ("closed", z::number().int()), ("reason", z::string().nullable())]),
            tables: vec!["sites_form_emails", "email_messages"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An email that went cannot be called back."),
            permission: Permission { module: MODULE, action: RoleAction::View },
            principals: vec![PrincipalKind::System],
            on_events: vec![APPROVAL_DECIDED],
            when_paused: Some(WhenPaused::Hold),
            platform_calls: vec!["email.send"],
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": APPROVAL_DECIDED, "recordKind": APPROVAL_KIND, "recordId": EXAMPLE_ID })],
            handler: handler(email_approved),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.submissions.payment.report",
            title: "Apply a form's payment",
            description: "Payments reports the checkout a form's submission waits for, nested as the payer on the hosted page or the provider's signed event: once it is paid, the submission is saved with its order and the form's workflows and notifications follow; a failed payment leaves it waiting, so the visitor can try again.",
            input: payment_report_input(),
            output: payment_report_output(),
            tables: vec!["sites_submissions", "sites_form_checkouts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none(NO_SUBMISSION_UNDO),
            permission: Permission { module: MODULE, action: RoleAction::Create },
            principals: vec![PrincipalKind::Visitor, PrincipalKind::Provider],
            examples: vec![money_example.clone()],
            handler: handler(payment_report),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.submissions.payment.found",
            title: "Apply a form's payment the platform found",
            description: "For the platform's look at pending payments only (payments.charges.look): the checkout payment a form's submission waits for, whose provider never sent word of it, read from the provider since, applied as the provider's event would apply it: paid, the submission is saved with its order and the form's workflows and notifications follow; failed, it keeps waiting.",
            input: payment_report_input(),
            output: payment_report_output(),
            tables: vec!["sites_submissions", "sites_form_checkouts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none(NO_SUBMISSION_UNDO),
            permission: Permission { module: MODULE, action: RoleAction::Create },
            principals: vec![PrincipalKind::System],
            settles: true,
            examples: vec![money_example],
            handler: handler(payment_report),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.forms.phone-code",
            title: "Text a phone code",
            description: "The platform's own job: texts the six-digit code a visitor's number asked for on a form whose phone field checks it, to the Contact holding that number, as the Sub-account. Only its SHA-256 is kept; it works once, for 10 minutes. It reads the request itself, never words or numbers from the event.",
            input: event_job_input(),
            output: z::object([("sent", z::boolean()), ("reason", z::string().nullable())]),
            tables: vec!["sites_phone_codes"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A text that went cannot be called back."),
            permission: Permission { module: MODULE, action: RoleAction::View },
            principals: vec![PrincipalKind::System],
            on_events: vec![PHONE_CODE_DUE],
            when_paused: Some(WhenPaused::Drop),
            platform_calls: vec!["conversations.send"],
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": PHONE_CODE_DUE, "recordKind": PHONE_CODE_KIND, "recordId": EXAMPLE_ID })],
            handler: handler(phone_code),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}

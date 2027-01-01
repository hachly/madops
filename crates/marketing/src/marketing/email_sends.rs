// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, NeedsPerson, ToolError};
use madops_base::indexmap::IndexMap;
use madops_base::json::iso_ms;
use madops_base::record::asked::{asked_selection, keep_asked_selection};
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, place_of, record_tool};
use madops_base::seams::engine::{DueEvent, ScheduledEventInput, cancel_events, due_event, scheduled_by, schedule_event, take_due};
use madops_base::shared::wall_clock;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::marketing::approval_state::{APPROVAL, BATCHES_AGAIN, ask_again, waiting_request};
use crate::marketing::approvals::mark_requested;
use crate::marketing::common::{CAMPAIGN, approval_state, campaign_status, instant, kept_sender, live_campaign, zone_here};
use crate::marketing::email_ab::judgeable;
use crate::marketing::email_campaigns::{AbRun, FOR_NOBODY, ab_run_of, email_content_of, email_out, email_shown, first_send_jobs, held_test, job_statuses, judge_of, jobs_of, live_email_statuses, read, recipients_of, status_of_send, unsent_again, SPAM_CHECK, TEMPLATE_READ};
use crate::marketing::email_list::emails_of_sends;
use crate::marketing::email_outcome::not_sent_attention;
use crate::objects::{change_row, field, id_of, js_number_value, load_row, number, obj, row_of, rows_of, sha256_hex, str_list, text, to_fixed, Row};

const EMAIL_CANCEL: &str = "email.bulk.cancel";
pub const BULK_START: &str = "records.bulk.start";
const METRICS_QUERY: &str = "metrics.query";
pub const BULK_GET: &str = "records.bulk.get";
pub const BULK_CANCEL: &str = "records.bulk.cancel";
pub const BULK_PAUSE: &str = "records.bulk.pause";
pub const BULK_RESUME: &str = "records.bulk.resume";
const CONTACTS_LIST: &str = "contacts.list";
const OPEN_JOB: [&str; 4] = ["scheduled", "queued", "running", "waiting"];
pub const SEND_TOOL: &str = "email-campaigns.schedule";
pub const LOG_SUMMARY: &str = "email-logs.summary";
pub const LOG_RECIPIENTS: &str = "email-logs.recipients";
pub const DECIDE_TOOL: &str = "email-campaigns.ab-test.decide";
const HOUR_MS: i64 = 3_600_000;

fn decide_key(campaign_id: &str) -> String {
    format!("email-ab-test:{campaign_id}")
}

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

fn forbidden(message: &str) -> Error {
    ToolError::new(ErrorCode::Forbidden, message).into()
}

async fn cancel_emails(ctx: &Ctx, jobs: &[String]) -> Result<(), Error> {
    for chunk in jobs.chunks(50) {
        if let CallResult::Err(error) = ctx.tools().call(EMAIL_CANCEL, json!({ "bulkJobIds": chunk })).await?
            && error.code != ErrorCode::UnknownTool
        {
            return Err(error.into());
        }
    }
    Ok(())
}

async fn call_or_throw(ctx: &Ctx, tool: &str, input: Value) -> Result<Value, Error> {
    match ctx.tools().call(tool, input).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(error.into()),
    }
}

fn buttons_lead_somewhere(checked: &Value, path: &str) -> Result<(), Error> {
    match checked["warnings"].as_array().into_iter().flatten().find(|w| w["code"] == "button-link") {
        Some(w) => Err(invalid(path, format!("{} {}", text(&w["message"]), text(&w["fix"]))).into()),
        None => Ok(()),
    }
}

pub async fn check_buttons(ctx: &Ctx, template_id: &Value, path: &str) -> Result<(), Error> {
    match ctx.tools().call(SPAM_CHECK, json!({ "templateId": template_id })).await?.answered()? {
        Some(data) => buttons_lead_somewhere(&data, path),
        None => Ok(()),
    }
}

fn batch_of(value: &Value) -> Option<Value> {
    let in_range = |v: &Value, max: f64| v.as_f64().is_some_and(|n| n.fract() == 0.0 && (1.0..=max).contains(&n));
    if in_range(&value["size"], 100_000.0) && in_range(&value["everyMinutes"], (366 * 24 * 60) as f64) {
        Some(json!({ "size": value["size"], "everyMinutes": value["everyMinutes"] }))
    } else {
        None
    }
}

pub async fn unschedule(ctx: &Ctx, db: &Db, place: &Place, campaign: &Row) -> Result<Option<Value>, Error> {
    let jobs = jobs_of(campaign);
    if jobs.is_empty() {
        return Ok(None);
    }
    let mut batch: Option<Value> = None;
    for job_id in &jobs {
        let job = match ctx.tools().call(BULK_GET, json!({ "id": job_id })).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) if error.code == ErrorCode::NotFound => return Err(forbidden("Only whoever scheduled this email Campaign, or an Admin, may take its send back; ask them.")),
            CallResult::Err(error) => return Err(error.into()),
        };
        if job["status"].as_str() != Some("scheduled") {
            return Err(invalid("id", "This email Campaign has started sending; what went cannot be taken back. Cancel the rest with email-campaigns.cancel.").into());
        }
        if batch.is_none() {
            batch = batch_of(&job["batch"]);
        }
    }
    for job_id in &jobs {
        read(ctx, BULK_CANCEL, json!({ "id": job_id })).await?;
    }
    cancel_events(db, &decide_key(&id_of(campaign))).await?;
    let mut params = place_params(place);
    params.push(Param::from(id_of(campaign)));
    db.query("UPDATE email_ab_tests SET status = 'cancelled', updated_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3 AND status = 'testing'", &params).await?;
    db.query("UPDATE campaigns SET bulk_job_ids = '{}' WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
    Ok(batch)
}

struct Split {
    a: Vec<String>,
    b: Vec<String>,
    rest: Vec<String>,
}

fn split_test(campaign_id: &str, ids: &[String], percent: f64) -> Split {
    let key: HashMap<&String, String> = ids.iter().map(|id| (id, sha256_hex(&format!("{campaign_id}:{id}")))).collect();
    let mut order: Vec<String> = ids.to_vec();
    order.sort_by(|x, y| if key.get(x) < key.get(y) { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater });
    let test = (ids.len()).min(((ids.len() as f64 * percent) / 100.0 + 0.5).floor() as usize);
    let half = test.div_ceil(2);
    let mut rest = order[test..].to_vec();
    rest.sort();
    Split { a: order[..half].to_vec(), b: order[half..test].to_vec(), rest }
}

pub fn version_of(c: &Value, version: &str) -> Value {
    let v = if version == "b" { c["abTest"]["variant"].clone() } else { Value::Null };
    let pick = |key: &str| v.get(key).filter(|x| !x.is_null()).cloned().unwrap_or_else(|| c[key].clone());
    json!({ "subject": pick("subject"), "previewText": pick("previewText"), "templateId": pick("templateId"), "templateName": pick("templateName") })
}

fn versions_words(c: &Value, test: &Value) -> String {
    let say = |version: &str| {
        let v = version_of(c, version);
        let template = if test["variant"]["templateId"].is_null() { String::new() } else { format!(" (template \"{}\")", text(&v["templateName"])) };
        format!("\"{}\"{template}", text(&v["subject"]))
    };
    let wait = test["waitHours"].as_f64().unwrap_or(0.0);
    format!(
        "an A/B test sends {} and {} to {}% of them, then the version with more {} to the rest after {} hour{}",
        say("a"),
        say("b"),
        madops_base::z::value_string(&test["testPercent"]),
        text(&test["judgeBy"]),
        madops_base::z::value_string(&test["waitHours"]),
        if wait == 1.0 { "" } else { "s" }
    )
}

async fn add_job(db: &Db, place: &Place, id: &str, job_id: &str) -> Result<(), Error> {
    let mut params = place_params(place);
    params.extend([Param::from(id), Param::from(job_id)]);
    db.query("UPDATE campaigns SET bulk_job_ids = array_append(bulk_job_ids, $4::uuid) WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
    Ok(())
}

async fn sends_of(ctx: &Ctx, row: &Row) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    for job_id in jobs_of(row) {
        let CallResult::Ok { data: job, .. } = ctx.tools().call(BULK_GET, json!({ "id": job_id })).await? else { continue };
        out.push(json!({
            "jobId": job["id"],
            "status": job["status"],
            "total": job["total"],
            "done": job["done"],
            "skipped": job["skipped"],
            "failed": job["failed"],
            "notStarted": job["notStarted"],
            "waitingFor": job.get("waitingFor").cloned().unwrap_or(Value::Null),
        }));
    }
    Ok(out)
}

fn live_status(row: &Row, sends: &[Value], run: Option<&AbRun>) -> String {
    status_of_send(row, run, &|id| {
        let send = sends.iter().find(|s| s["jobId"].as_str() == Some(id));
        if send.is_some_and(|s| s["waitingFor"]["kind"].as_str() == Some("paused")) {
            Some("paused".into())
        } else if send.is_some_and(|s| s["status"] == "finished" && s["done"] == 0) {
            Some(FOR_NOBODY.into())
        } else {
            send.and_then(|s| s["status"].as_str().map(str::to_owned))
        }
    })
}

async fn holds_test(ctx: &Ctx, run: &AbRun, words: &str) -> Result<(), Error> {
    match ctx.tools().call(BULK_GET, json!({ "id": run.job_a })).await? {
        CallResult::Ok { .. } => Ok(()),
        CallResult::Err(error) if error.code == ErrorCode::NotFound => Err(forbidden(words)),
        CallResult::Err(error) => Err(error.into()),
    }
}

async fn sent_out(ctx: &Ctx, row: &Row) -> Result<Value, Error> {
    let run = ab_run_of(db_of(ctx)?, &place_of(&ctx.tenant)?, &id_of(row)).await?;
    let sends = sends_of(ctx, row).await?;
    let mut out = email_out(ctx, row, run.as_ref()).await?;
    out["status"] = json!(live_status(row, &sends, run.as_ref()));
    out["sends"] = json!(sends);
    Ok(out)
}

fn ask_of(parts: &Value) -> String {
    sha256_hex(&madops_base::json::stringify(parts))
}

async fn asked_ids(ctx: &Ctx, place: &Place, tool: &str, ask: &str) -> Result<Option<Vec<String>>, Error> {
    if ctx.not_by_a_person() { asked_selection(db_of(ctx)?, place, ctx, tool, ask).await } else { Ok(None) }
}

fn must_ask(ctx: &Ctx, place: &Place, tool: &str, input: &Value, ask: &str, asked: bool, ids: &[String], words: String) -> Result<(), Error> {
    if ctx.not_by_a_person() && !ctx.approved {
        if !asked {
            keep_asked_selection(ctx, place, tool, input, ask, ids, None);
        }
        return Err(Error::NeedsPerson(NeedsPerson { kind: SensitiveKind::BulkSend, message: words, count: Some(ids.len() as u64), cost: None, later: false }));
    }
    Ok(())
}

#[derive(Default, Clone)]
struct SendOptions {
    subject: Option<String>,
    template_id: Option<String>,
    template_version: Option<Option<i64>>,
    at: Option<String>,
    batch: Option<Value>,
    sender: Option<Value>,
    preview_text: Option<String>,
    window: Option<Value>,
    zones: Option<Vec<Value>>,
}

async fn window_of(ctx: &Ctx, c: &Value) -> Result<Option<Value>, Error> {
    let w = &c["sendWindow"];
    if w.is_null() {
        return Ok(None);
    }
    Ok(Some(json!({ "days": w["days"], "opens": w["from"], "closes": w["to"], "timeZone": zone_here(ctx).await? })))
}

async fn zones_of(ctx: &Ctx, ids: &[String], at: Option<i64>, home: &str) -> Result<Vec<Value>, Error> {
    let mut zone_of: HashMap<String, String> = HashMap::new();
    for chunk in ids.chunks(500) {
        let got = read(ctx, CONTACTS_LIST, json!({ "ids": chunk, "limit": 500 })).await?;
        for contact in got["contacts"].as_array().cloned().unwrap_or_default() {
            if let Some(zone) = contact["timeZone"].as_str().filter(|z| wall_clock::is_time_zone(z)) {
                zone_of.insert(text(&contact["id"]), zone.to_owned());
            }
        }
    }
    let mut groups: IndexMap<String, Vec<String>> = IndexMap::new();
    for id in ids {
        let zone = zone_of.get(id).cloned().unwrap_or_else(|| home.to_owned());
        groups.entry(zone).or_default().push(id.clone());
    }
    let Some(at) = at else { return Ok(groups.into_iter().map(|(zone, members)| json!({ "zone": zone, "ids": members })).collect()) };
    let date = wall_clock::date_of(at, home);
    let wall = madops_base::json::iso_ms(at + wall_clock::offset_at(at, home))[11..19].to_owned();
    Ok(groups
        .into_iter()
        .map(|(zone, members)| {
            let local = wall_clock::instant_at(date.as_str(), &wall, &zone);
            let mut g = obj(vec![("zone", json!(zone))]);
            if local > ctx.now() {
                g.insert("at".into(), json!(madops_base::json::iso_ms(local)));
            }
            g.insert("ids".into(), json!(members));
            Value::Object(g)
        })
        .collect())
}

fn zones_for(zones: Option<&Vec<Value>>, ids: &[String]) -> Option<Vec<Value>> {
    let zones = zones?;
    let ids: HashSet<_> = ids.iter().map(String::as_str).collect();
    let out: Vec<Value> = zones
        .iter()
        .filter_map(|g| {
            let mut group = g.clone();
            let members = group.get_mut("ids")?.as_array_mut()?;
            members.retain(|id| id.as_str().is_some_and(|s| ids.contains(s)));
            (!members.is_empty()).then_some(group)
        })
        .collect();
    if out.is_empty() { None } else { Some(out) }
}

async fn start_send(ctx: &Ctx, row: &Row, ids: &[String], options: &SendOptions) -> Result<(String, Option<i64>), Error> {
    let c = email_content_of(row);
    let template_id = options.template_id.clone().unwrap_or_else(|| text(&c["templateId"]));
    let template_version = match options.template_version {
        Some(v) => v,
        None => {
            let template = read(ctx, TEMPLATE_READ, json!({ "id": template_id })).await?;
            template.get("version").and_then(Value::as_f64).filter(|v| *v > 0.0).map(|v| v as i64)
        }
    };
    let subject = options.subject.clone().unwrap_or_else(|| text(&c["subject"]));
    let preview_text = options.preview_text.clone().unwrap_or_else(|| text(&c["previewText"]));
    let mut action = obj(vec![("type", json!("send")), ("channel", json!("email")), ("body", json!(""))]);
    if !subject.is_empty() {
        action.insert("subject".into(), json!(subject));
    }
    action.insert("emailTemplateId".into(), json!(template_id));
    if let Some(v) = template_version {
        action.insert("emailTemplateVersion".into(), json!(v));
    }
    if !madops_base::z::js_trim(&preview_text).is_empty() {
        action.insert("previewText".into(), json!(preview_text));
    }
    for key in ["from", "fromName", "replyTo"] {
        if !c[key].is_null() {
            action.insert(key.into(), c[key].clone());
        }
    }
    action.insert("purpose".into(), c["purpose"].clone());
    action.insert("variables".into(), json!({ "campaign.id": id_of(row), "campaign.name": text(field(row, "name")) }));
    let mut ask = obj(vec![("kind", json!("contact")), ("selection", json!({ "ids": ids })), ("action", Value::Object(action))]);
    if let Some(batch) = &options.batch {
        ask.insert("batch".into(), batch.clone());
    }
    if let Some(at) = &options.at {
        ask.insert("startAt".into(), json!(at));
    }
    if let Some(sender) = &options.sender {
        ask.insert("sender".into(), sender.clone());
    }
    if let Some(window) = &options.window {
        ask.insert("window".into(), window.clone());
    }
    if let Some(zones) = zones_for(options.zones.as_ref(), ids) {
        ask.insert("zones".into(), json!(zones));
    }
    ask.insert("source".into(), json!({ "module": "marketing", "id": id_of(row) }));
    let job = read(ctx, BULK_START, Value::Object(ask)).await?;
    Ok((text(&job["id"]), template_version))
}

async fn sales_of(ctx: &Ctx, row: &Row) -> Result<Value, Error> {
    let ask = json!({
        "metric": "payments.net",
        "period": { "from": iso_ms(madops_base::js::date_parse(&text(field(row, "created_at"))).unwrap_or(0)), "to": iso_ms(ctx.now() + 60_000) },
        "timeZone": "UTC",
        "filter": { "all": [{ "field": "campaignId", "op": "is", "value": id_of(row) }] },
    });
    Ok(match ctx.tools().call(METRICS_QUERY, ask).await? {
        CallResult::Ok { data, .. } if !data["total"]["value"].is_null() => json!({ "amountMicros": data["total"]["value"], "currency": data["total"]["currency"] }),
        _ => Value::Null,
    })
}

async fn summary_of(ctx: &Ctx, row: &Row, only: Option<&[String]>) -> Result<Option<Value>, Error> {
    let ids = only.map_or_else(|| jobs_of(row), <[String]>::to_vec);
    if ids.is_empty() {
        return Ok(None);
    }
    Ok(Some(read(ctx, LOG_SUMMARY, json!({ "bulkJobIds": ids.into_iter().take(50).collect::<Vec<_>>() })).await?))
}

fn rate(part: f64, whole: f64) -> Value {
    if whole == 0.0 { Value::Null } else { js_number_value(((part / whole) * 10_000.0 + 0.5).floor() / 10_000.0) }
}

fn n(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

pub async fn asks_client_again(ctx: &Ctx, db: &Db, place: &Place, before: &Row, at: Option<&Value>, batched: bool, went: bool) -> Result<Option<Value>, Error> {
    match field(before, "approval").as_str() {
        Some("requested") => return Err(invalid("id", "This Campaign is waiting for its client's approval; send it once it is approved.").into()),
        Some("approved") => {
            let (_, version) = email_shown(ctx, before).await?;
            if number(field(before, "approved_version")) as i64 == version {
                return Ok(None);
            }
        }
        Some("rejected") => {}
        _ => return Ok(None),
    }
    let mut values = obj(vec![("approval", json!("requested")), ("approval_comment", Value::Null)]);
    let from = if went { before.clone() } else { mark_requested(ctx, db, place, before).await? };
    let batched = batched || (!went && !field(before, "scheduled_at").is_null() && field(&from, "scheduled_at").is_null());
    if batched {
        values.insert("scheduled_at".into(), Value::Null);
    } else if let Some(at) = at {
        values.insert("scheduled_at".into(), at.clone());
    }
    let (row, _) = change_row(ctx, db, place, &CAMPAIGN, &from, &values, false).await?;
    ask_again(ctx, db, place, &row, None).await?;
    if batched && let Some(open) = waiting_request(db, place, &id_of(&row), true).await? {
        let message = format!("{} {BATCHES_AGAIN}", text(field(&open, "message")));
        change_row(ctx, db, place, &APPROVAL, &open, &obj(vec![("message", json!(message.trim()))]), false).await?;
    }
    ctx.activity.event(BusinessEventInput::new("marketing.campaign.approval-needed-again", obj(vec![("campaignId", json!(id_of(&row)))])));
    Ok(Some(sent_out(ctx, &row).await?))
}

async fn email_campaigns_schedule(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = unsent_again(&ctx, db, &place, live_campaign(db, &place, &text(&input["id"]), true, Some("email")).await?).await?;
    let status = text(field(&before, "status"));
    if !jobs_of(&before).is_empty() || !matches!(status.as_str(), "draft" | "failed" | "scheduled") {
        if !jobs_of(&before).is_empty() {
            let mut out = sent_out(&ctx, &before).await?;
            out["spam"] = Value::Null;
            return Ok(kept(&ctx, out));
        }
        return Err(invalid("id", "This Campaign is not a draft: it went, or it was cancelled.").into());
    }
    let at_input = input.get("at").and_then(Value::as_str).map(str::to_owned);
    let at_ms = at_input.as_deref().and_then(madops_base::js::date_parse);
    if at_input.is_some() && at_ms.is_none_or(|at| at < ctx.now() - 60_000) {
        return Err(invalid("at", "That time has passed; choose a later one, or send it now.").into());
    }
    if let Some(mut out) = asks_client_again(&ctx, db, &place, &before, input.get("at"), input.get("batch").is_some_and(|b| !b.is_null()), false).await? {
        out["spam"] = Value::Null;
        return Ok(out);
    }
    let c = email_content_of(&before);
    if text(&c["templateId"]).is_empty() {
        return Err(invalid("id", "Choose an Email template before sending.").into());
    }
    let test = c["abTest"].clone();
    if !test.is_null() {
        judgeable(&ctx, &c, "id").await?;
    }
    let mut spam_ask = obj(vec![("templateId", c["templateId"].clone()), ("subject", c["subject"].clone())]);
    if !c["from"].is_null() {
        spam_ask.insert("from".into(), c["from"].clone());
    }
    let spam = match ctx.tools().call(SPAM_CHECK, Value::Object(spam_ask)).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(_) => Value::Null,
    };
    buttons_lead_somewhere(&spam, "id")?;
    let other = &test["variant"]["templateId"];
    if other.is_string() && *other != c["templateId"] {
        check_buttons(&ctx, other, "id").await?;
    }
    let ask = ask_of(&json!({
        "id": id_of(&before),
        "version": js_number_value(crate::objects::number(field(&before, "content_version"))),
        "at": input.get("at").cloned().unwrap_or(Value::Null),
        "batch": input.get("batch").cloned().unwrap_or(Value::Null),
    }));
    let asked = asked_ids(&ctx, &place, "email-campaigns.schedule", &ask).await?;
    let ids = match &asked {
        Some(ids) => ids.clone(),
        None => recipients_of(&ctx, &c["audience"]).await?,
    };
    let count = ids.len();
    let words = format!(
        "Sending the email Campaign \"{}\" to {count} Contact{}{} needs a person's approval.",
        text(field(&before, "name")),
        if count == 1 { "" } else { "s" },
        if test.is_null() { String::new() } else { format!(" ({})", versions_words(&c, &test)) }
    );
    must_ask(&ctx, &place, "email-campaigns.schedule", &input, &ask, asked.is_some(), &ids, words)?;
    if ids.is_empty() {
        return Err(invalid("id", "Its audience reaches no Contacts you can see; choose its audience first.").into());
    }
    let later = at_ms.is_some_and(|at| at > ctx.now());
    let window = window_of(&ctx, &c).await?;
    let zones = if c["recipientTimeZone"].as_bool() == Some(true) && later {
        let home = match window.as_ref().and_then(|w| w["timeZone"].as_str()) {
            Some(z) => z.to_owned(),
            None => zone_here(&ctx).await?,
        };
        Some(zones_of(&ctx, &ids, at_ms, &home).await?)
    } else {
        None
    };
    let start_at = match &zones {
        None => if later { at_input.clone() } else { None },
        Some(zones) => {
            if zones.iter().all(|g| g.get("at").is_some()) {
                let mut ats: Vec<String> = zones.iter().map(|g| text(&g["at"])).collect();
                ats.sort();
                ats.into_iter().next()
            } else {
                None
            }
        }
    };
    let timing = SendOptions { at: start_at, batch: input.get("batch").cloned(), window: window.clone(), zones: zones.clone(), ..SendOptions::default() };
    let mut job_ids: Vec<String> = Vec::new();
    if test.is_null() {
        job_ids.push(start_send(&ctx, &before, &ids, &timing).await?.0);
    } else {
        let split = split_test(&id_of(&before), &ids, test["testPercent"].as_f64().unwrap_or(20.0));
        if split.b.is_empty() {
            let a = split.a.len();
            return Err(invalid("id", format!("Its test share reaches {a} Contact{}, and each version needs at least one: raise the test share, or remove the second version.", if a == 1 { "" } else { "s" })).into());
        }
        let b = version_of(&c, "b");
        let sent_a = start_send(&ctx, &before, &split.a, &timing).await?;
        let b_options = SendOptions { subject: Some(text(&b["subject"])), preview_text: Some(text(&b["previewText"])), template_id: Some(text(&b["templateId"])), ..timing.clone() };
        let sent_b = start_send(&ctx, &before, &split.b, &b_options).await?;
        job_ids.push(sent_a.0.clone());
        job_ids.push(sent_b.0.clone());
        let now = ctx.now();
        let last_zone = zones.as_ref().map(|zones| zones.iter().fold(now, |latest, g| latest.max(g.get("at").and_then(Value::as_str).and_then(madops_base::js::date_parse).unwrap_or(now))));
        let wait = test["waitHours"].as_f64().unwrap_or(4.0) as i64;
        let decide_at = last_zone.unwrap_or(if later { at_ms.unwrap_or(now) } else { now }) + wait * HOUR_MS;
        let mut params = place_params(&place);
        params.extend([
            Param::from(id_of(&before)),
            Param::from(sent_a.0.as_str()),
            Param::from(sent_b.0.as_str()),
            sent_a.1.map_or(Param::Null, Param::from),
            sent_b.1.map_or(Param::Null, Param::from),
            Param::array(&split.rest),
            Param::from(text(&test["judgeBy"])),
            Param::from(madops_base::json::iso_ms(decide_at)),
        ]);
        db.query(
            "INSERT INTO email_ab_tests (sub_account_id, account_id, campaign_id, job_a, job_b, version_a, version_b, remainder, judge_by, decide_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8::uuid[], $9, $10)
           ON CONFLICT (sub_account_id, account_id, campaign_id) DO UPDATE SET job_a = EXCLUDED.job_a, job_b = EXCLUDED.job_b, version_a = EXCLUDED.version_a, version_b = EXCLUDED.version_b,
             remainder = EXCLUDED.remainder, judge_by = EXCLUDED.judge_by, decide_at = EXCLUDED.decide_at, status = 'testing', winner = NULL, rate_a = NULL, rate_b = NULL, decided_at = NULL,
             remainder_job = NULL, detail = NULL, updated_at = now(), version = email_ab_tests.version + 1",
            &params,
        )
        .await?;
        schedule_decide(db, &id_of(&before), decide_at, now).await?;
    }
    for job_id in &job_ids {
        add_job(db, &place, &id_of(&before), job_id).await?;
    }
    let scheduled_at = if later { at_input.clone().unwrap_or_default() } else { madops_base::json::iso_ms(ctx.now()) };
    let (row, _) = change_row(
        &ctx,
        db,
        &place,
        &CAMPAIGN,
        &before,
        &obj(vec![
            ("status", json!(if later { "scheduled" } else { "sending" })),
            ("scheduled_at", json!(scheduled_at)),
            ("scheduled_by", serde_json::to_value(scheduled_by(&ctx.tenant, "email-campaigns.schedule")).unwrap_or(Value::Null)),
        ]),
        false,
    )
    .await?;
    let mut data = obj(vec![("campaignId", json!(id_of(&row))), ("bulkJobId", json!(job_ids.first())), ("recipients", json!(count)), ("attentionResolved", json!(not_sent_attention(&id_of(&row))))]);
    if !test.is_null() {
        data.insert("abTest".into(), json!({ "bulkJobIds": job_ids, "testPercent": test["testPercent"] }));
    }
    ctx.activity.event(BusinessEventInput::new(if later { "marketing.email-campaign.scheduled" } else { "marketing.email-campaign.sending" }, data));
    let mut out = sent_out(&ctx, &row).await?;
    out["spam"] = spam;
    Ok(out)
}

async fn schedule_decide(db: &Db, campaign_id: &str, at: i64, now: i64) -> Result<(), Error> {
    schedule_event(
        db,
        &ScheduledEventInput {
            data: Some(obj(vec![("campaignId", json!(campaign_id))])),
            now: Some(now),
            tool: Some(DECIDE_TOOL.into()),
            ..ScheduledEventInput::new(decide_key(campaign_id), "marketing.email-campaign.ab-test-due", at)
        },
    )
    .await
}

async fn email_campaigns_cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_campaign(db, &place, &text(&input["id"]), true, Some("email")).await?;
    if field(&before, "status").as_str() == Some("cancelled") {
        return Ok(kept(&ctx, sent_out(&ctx, &before).await?));
    }
    let jobs = jobs_of(&before);
    if jobs.is_empty() {
        return Err(invalid("id", "This Campaign has not been sent; there is nothing to cancel.").into());
    }
    let live = live_email_statuses(&ctx, db, &place, std::slice::from_ref(&before)).await?.get(&id_of(&before)).cloned();
    if matches!(live.as_deref(), Some("sent" | "failed")) {
        let status_of = job_statuses(&ctx, &jobs).await?.unwrap_or_default();
        let going: Vec<String> = jobs.iter().filter(|id| !matches!(status_of.get(*id).map_or("finished", String::as_str), "finished" | "cancelled")).cloned().collect();
        if !going.is_empty() {
            for job_id in &going {
                call_or_throw(&ctx, BULK_CANCEL, json!({ "id": job_id })).await?;
            }
            cancel_emails(&ctx, &going).await?;
            ctx.activity.event(BusinessEventInput::new("marketing.email-campaign.resend-cancelled", obj(vec![("campaignId", json!(id_of(&before))), ("bulkJobIds", json!(going))])));
            return sent_out(&ctx, &before).await;
        }
        let Some(emails) = emails_of_sends(&ctx, &jobs).await? else {
            return Err(invalid("id", "Whether any email of this Campaign still waits to go could not be read; try again.").into());
        };
        if !emails.waiting {
            return Err(invalid("id", "Every email of this Campaign already went; there is nothing left to cancel.").into());
        }
    }
    for job_id in &jobs {
        call_or_throw(&ctx, BULK_CANCEL, json!({ "id": job_id })).await?;
    }
    cancel_emails(&ctx, &jobs).await?;
    cancel_events(db, &decide_key(&id_of(&before))).await?;
    let mut params = place_params(&place);
    params.push(Param::from(id_of(&before)));
    db.query("UPDATE email_ab_tests SET status = 'cancelled', updated_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3 AND status = 'testing'", &params).await?;
    let (row, _) = change_row(&ctx, db, &place, &CAMPAIGN, &before, &obj(vec![("status", json!("cancelled"))]), false).await?;
    ctx.activity.event(BusinessEventInput::new("marketing.email-campaign.cancelled", obj(vec![("campaignId", json!(id_of(&row)))])));
    sent_out(&ctx, &row).await
}

async fn email_campaigns_resend(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_campaign(db, &place, &text(&input["id"]), true, Some("email")).await?;
    let run = ab_run_of(db, &place, &id_of(&before)).await?;
    let first = first_send_jobs(&before, run.as_ref());
    if first.is_empty() {
        return Err(invalid("id", "This Campaign has not been sent yet; send it before resending.").into());
    }
    if run.as_ref().is_some_and(|r| r.status == "testing") {
        return Err(invalid("id", "Its A/B test has not picked a winner yet; resend once the winner went to the rest.").into());
    }
    let jobs = jobs_of(&before);
    let Some(status_of) = job_statuses(&ctx, &jobs).await? else {
        return Err(invalid("id", "Whether this Campaign is still going out could not be read; try again shortly.").into());
    };
    if status_of.values().any(|s| s == "paused" || OPEN_JOB.contains(&s.as_str())) {
        return Err(invalid("id", "This Campaign is still going out; resend it once that send has finished.").into());
    }
    if let Some(out) = asks_client_again(&ctx, db, &place, &before, None, false, true).await? {
        return Ok(out);
    }
    if field(&before, "approval").as_str() == Some("approved") && input.get("subject").and_then(Value::as_str).is_some_and(|s| s != text(&email_content_of(&before)["subject"])) {
        return Err(invalid("subject", "Its client approved another subject; resend it with that one.").into());
    }
    let at_input = input.get("at").and_then(Value::as_str).map(str::to_owned);
    let at_ms = at_input.as_deref().and_then(madops_base::js::date_parse);
    if at_input.is_some() && at_ms.is_none_or(|at| at < ctx.now() - 60_000) {
        return Err(invalid("at", "That time has passed; choose a later one, or send it now.").into());
    }
    let c = email_content_of(&before);
    check_buttons(&ctx, &c["templateId"], "id").await?;
    let summary = summary_of(&ctx, &before, Some(&first)).await?;
    if let Some(s) = &summary
        && n(&s["emails"]) > 0.0
        && !madops_base::js::truthy(&s["openTracking"])
    {
        return Err(invalid("id", "Opens were not tracked when this Campaign was sent, so nobody can tell who did not open it.").into());
    }
    let ask = ask_of(&json!({
        "id": id_of(&before),
        "resend": jobs_of(&before).len(),
        "subject": input.get("subject").cloned().unwrap_or(Value::Null),
        "at": input.get("at").cloned().unwrap_or(Value::Null),
        "batch": input.get("batch").cloned().unwrap_or(Value::Null),
    }));
    let asked = asked_ids(&ctx, &place, "email-campaigns.resend", &ask).await?;
    let ids = match &asked {
        Some(ids) => ids.clone(),
        None => str_list(&read(&ctx, LOG_RECIPIENTS, json!({ "bulkJobIds": jobs.iter().take(50).collect::<Vec<_>>(), "event": "not-opened" })).await?["contactIds"]),
    };
    let count = ids.len();
    let words = format!("Resending the email Campaign \"{}\" to {count} Contact{} who did not open it needs a person's approval.", text(field(&before, "name")), if count == 1 { "" } else { "s" });
    must_ask(&ctx, &place, "email-campaigns.resend", &input, &ask, asked.is_some(), &ids, words)?;
    if ids.is_empty() {
        return Ok(kept(&ctx, sent_out(&ctx, &before).await?));
    }
    let later = at_ms.is_some_and(|at| at > ctx.now());
    let winner = if run.as_ref().and_then(|r| r.winner.as_deref()) == Some("b") { Some(version_of(&c, "b")) } else { None };
    let window = window_of(&ctx, &c).await?;
    let mut options = SendOptions { window, ..SendOptions::default() };
    if let Some(w) = &winner {
        options.subject = Some(text(&w["subject"]));
        options.preview_text = Some(text(&w["previewText"]));
        options.template_id = Some(text(&w["templateId"]));
    }
    if let Some(subject) = input.get("subject").and_then(Value::as_str) {
        options.subject = Some(subject.to_owned());
    }
    if later {
        options.at = at_input.clone();
    }
    options.batch = input.get("batch").cloned();
    let (job_id, _) = start_send(&ctx, &before, &ids, &options).await?;
    add_job(db, &place, &id_of(&before), &job_id).await?;
    ctx.activity.event(BusinessEventInput::new("marketing.email-campaign.resent", obj(vec![("campaignId", json!(id_of(&before))), ("bulkJobId", json!(job_id)), ("recipients", json!(count))])));
    let row = live_campaign(db, &place, &id_of(&before), false, None).await?;
    sent_out(&ctx, &row).await
}

async fn results_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = live_campaign(db, &place, &text(&input["id"]), false, Some("email")).await?;
    let held = ab_run_of(db, &place, &id_of(&row)).await?;
    let run = held_test(&row, held.as_ref());
    let c = email_content_of(&row);
    let mut versions = Vec::new();
    if let Some(run) = run {
        for version in ["a", "b"] {
            let mut jobs = vec![if version == "a" { run.job_a.clone() } else { run.job_b.clone() }];
            if run.winner.as_deref() == Some(version)
                && let Some(rest) = &run.remainder_job
            {
                jobs.push(rest.clone());
            }
            let v = summary_of(&ctx, &row, Some(&jobs)).await?;
            let delivered = v.as_ref().map_or(0.0, |v| n(&v["delivered"]));
            let mut replied = (text(&c["abTest"]["judgeBy"]) == "replies").then_some(0.0);
            for job in &jobs {
                let Some(so_far) = replied else { break };
                replied = match ctx.tools().call(BULK_GET, json!({ "id": job })).await? {
                    CallResult::Ok { data, .. } => Some(so_far + n(&data["replied"])),
                    _ => None,
                };
            }
            let v2 = version_of(&c, version);
            let opens_on = v.as_ref().is_none_or(|v| madops_base::js::truthy(&v["openTracking"]));
            let clicks_on = v.as_ref().is_none_or(|v| madops_base::js::truthy(&v["clickTracking"]));
            versions.push(json!({
                "version": version,
                "subject": v2["subject"],
                "templateId": v2["templateId"],
                "winner": run.winner.as_deref() == Some(version),
                "delivered": js_number_value(delivered),
                "opened": if opens_on { js_number_value(v.as_ref().map_or(0.0, |v| n(&v["opened"]))) } else { Value::Null },
                "clicked": if clicks_on { js_number_value(v.as_ref().map_or(0.0, |v| n(&v["clicked"]))) } else { Value::Null },
                "replied": replied.map_or(Value::Null, js_number_value),
                "openRate": match &v { Some(v) if madops_base::js::truthy(&v["openTracking"]) => rate(n(&v["opened"]), v["deliveredOpenTracked"].as_f64().unwrap_or(delivered)), _ => Value::Null },
                "clickRate": match &v { Some(v) if madops_base::js::truthy(&v["clickTracking"]) => rate(n(&v["clicked"]), v["deliveredClickTracked"].as_f64().unwrap_or(delivered)), _ => Value::Null },
            }));
        }
    }
    let s = summary_of(&ctx, &row, None).await?.unwrap_or_else(|| {
        json!({ "emails": 0, "sent": 0, "delivered": 0, "opened": 0, "clicked": 0, "bounced": 0, "unsubscribed": 0, "complained": 0, "machineOpens": 0, "machineClicks": 0, "openTracking": true, "clickTracking": true, "expired": false, "links": [] })
    });
    let (delivered, sent) = (n(&s["delivered"]), n(&s["sent"]));
    let opens_on = madops_base::js::truthy(&s["openTracking"]);
    let clicks_on = madops_base::js::truthy(&s["clickTracking"]);
    let open_over = s["deliveredOpenTracked"].as_f64().unwrap_or(delivered);
    let click_over = s["deliveredClickTracked"].as_f64().unwrap_or(delivered);
    let of = |key: &str| json!({ "count": s[key], "rate": rate(n(&s[key]), delivered) });
    let total = |part: &str, key: &str| s.get(part).and_then(|p| p.get("total")).filter(|t| !t.is_null()).cloned().unwrap_or_else(|| s[key].clone());
    Ok(json!({
        "campaignId": id_of(&row),
        "emails": s["emails"],
        "sent": s["sent"],
        "delivered": { "count": s["delivered"], "rate": rate(delivered, sent) },
        "opened": { "count": if opens_on { s["opened"].clone() } else { Value::Null }, "rate": if opens_on { rate(n(&s["opened"]), open_over) } else { Value::Null }, "total": if opens_on { total("opens", "opened") } else { Value::Null } },
        "clicked": { "count": if clicks_on { s["clicked"].clone() } else { Value::Null }, "rate": if clicks_on { rate(n(&s["clicked"]), click_over) } else { Value::Null }, "total": if clicks_on { total("clicks", "clicked") } else { Value::Null } },
        "bounced": { "count": s["bounced"], "rate": rate(n(&s["bounced"]), sent), "hard": s["bounces"].get("hard").cloned().unwrap_or(json!(0)), "soft": s["bounces"].get("soft").cloned().unwrap_or(json!(0)) },
        "unsubscribed": of("unsubscribed"),
        "complained": of("complained"),
        "machineOpens": s["machineOpens"],
        "machineClicks": s["machineClicks"],
        "openTracking": s["openTracking"],
        "clickTracking": s["clickTracking"],
        "notTracked": { "opens": js_number_value(delivered - open_over), "clicks": js_number_value(delivered - click_over) },
        "expired": s["expired"],
        "links": s["links"],
        "sends": sends_of(&ctx, &row).await?,
        "versions": versions,
        "sales": sales_of(&ctx, &row).await?,
    }))
}

async fn usage_find(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut params = place_params(&place);
    params.push(Param::from(text(&input["domain"])));
    params.push(Param::from(input.get("unnamed").and_then(Value::as_bool) == Some(true)));
    let found = rows_of(
        &db.query(
            "SELECT * FROM campaigns
          WHERE sub_account_id = $1 AND account_id = $2 AND type = 'email' AND deleted_at IS NULL AND status IN ('scheduled', 'sending')
            AND (lower(split_part(content->>'from', '@', 2)) = $3 OR ($4 AND content->>'from' IS NULL))
          ORDER BY coalesce(scheduled_at, updated_at) DESC, id LIMIT 200",
            &params,
        )
        .await?,
    );
    let waiting: HashSet<_> = str_list(&input["jobIds"]).into_iter().collect();
    let all: Vec<String> = found.iter().flat_map(jobs_of).collect();
    let mut status_of: HashMap<String, String> = HashMap::new();
    if !all.is_empty() {
        let data = call_or_throw(&ctx, crate::marketing::email_campaigns::BULK_STATUS, json!({ "ids": all.into_iter().take(1000).collect::<Vec<_>>() })).await?;
        for j in data["jobs"].as_array().cloned().unwrap_or_default() {
            status_of.insert(text(&j["id"]), text(&j["status"]));
        }
    }
    let mut campaigns: Vec<Value> = Vec::new();
    for row in &found {
        let jobs = jobs_of(row);
        let run = ab_run_of(db, &place, &id_of(row)).await?;
        let going = |id: &String| status_of.get(id).is_some_and(|s| s != "finished" && s != "cancelled");
        let to_go = jobs.is_empty()
            || jobs.iter().any(going)
            || run.as_ref().is_some_and(|r| r.status == "testing")
            || jobs.iter().any(|id| waiting.contains(id) && status_of.get(id).map(String::as_str) != Some("cancelled"));
        if !to_go {
            continue;
        }
        campaigns.push(json!({ "id": id_of(row), "name": text(field(row, "name")), "from": email_content_of(row)["from"], "scheduledAt": crate::objects::iso_or_null(field(row, "scheduled_at")) }));
    }
    campaigns.sort_by(|a, b| madops_base::collate::locale_compare(a["scheduledAt"].as_str().unwrap_or("9"), b["scheduledAt"].as_str().unwrap_or("9")));
    campaigns.truncate(50);
    Ok(json!({ "campaigns": campaigns }))
}

async fn results_contacts(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = live_campaign(db_of(&ctx)?, &place_of(&ctx.tenant)?, &text(&input["id"]), false, Some("email")).await?;
    let jobs = jobs_of(&row);
    let url = input.get("url").and_then(Value::as_str).map(str::to_owned);
    if url.is_some() && input["event"].as_str() != Some("clicked") {
        return Err(invalid("url", "A link narrows only the Contacts who clicked.").into());
    }
    if jobs.is_empty() {
        if let Some(url) = &url {
            return Err(invalid("url", format!("The Campaign holds no link {url}: it has not been sent.")).into());
        }
        return Ok(json!({ "contactIds": [], "expired": false }));
    }
    if let Some(url) = &url {
        let summary = summary_of(&ctx, &row, None).await?;
        let links = summary.as_ref().and_then(|s| s["links"].as_array().cloned()).unwrap_or_default();
        if !links.iter().any(|l| l["url"].as_str() == Some(url.as_str())) {
            return Err(invalid("url", format!("The Campaign holds no link {url}.")).into());
        }
    }
    let mut ask = obj(vec![("bulkJobIds", json!(jobs.into_iter().take(50).collect::<Vec<_>>())), ("event", input["event"].clone())]);
    if let Some(url) = url {
        ask.insert("url".into(), json!(url));
    }
    read(&ctx, LOG_RECIPIENTS, Value::Object(ask)).await
}

async fn ab_test_decide(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = json!({ "campaignId": null, "winner": null, "rest": 0, "bulkJobId": null });
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, none));
    }
    let id = match event.data.get("campaignId") {
        Some(v @ Value::String(s)) if ID.parse(v).is_ok() => s.clone(),
        _ => return Ok(kept(&ctx, none)),
    };
    let mut with_id = none.clone();
    with_id["campaignId"] = json!(id);
    let mut params = place_params(&place);
    params.push(Param::from(id.as_str()));
    let test = db.query("SELECT * FROM email_ab_tests WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3 FOR UPDATE", &params).await?.first().map(row_of);
    let row = load_row(db, &place, &CAMPAIGN, &id, false).await?;
    let (Some(test), Some(row)) = (test, row) else { return Ok(kept(&ctx, with_id)) };
    if field(&test, "status").as_str() != Some("testing") || !field(&row, "deleted_at").is_null() || field(&row, "status").as_str() == Some("cancelled") {
        return Ok(kept(&ctx, with_id));
    }
    let (job_a, job_b) = (madops_base::z::value_string(field(&test, "job_a")), madops_base::z::value_string(field(&test, "job_b")));
    let jobs = match ctx.tools().call(crate::marketing::email_campaigns::BULK_STATUS, json!({ "ids": [job_a, job_b] })).await? {
        CallResult::Ok { data, .. } => data["jobs"].as_array().cloned().unwrap_or_default(),
        CallResult::Err(_) => Vec::new(),
    };
    if !field(&test, "paused_at").is_null() || jobs.iter().any(|j| j["paused"] == true) {
        schedule_decide(db, &id, ctx.now() + HOUR_MS, ctx.now()).await?;
        return Ok(kept(&ctx, with_id));
    }
    let wait = email_content_of(&row)["abTest"]["waitHours"].as_f64().unwrap_or(4.0) as i64 * HOUR_MS;
    let ready = jobs.iter().map(|j| j["finishedAt"].as_str().and_then(madops_base::js::date_parse).map_or(ctx.now() + HOUR_MS, |ended| ended + wait)).max();
    if let Some(at) = ready.filter(|at| *at > ctx.now()) {
        let mut params = place_params(&place);
        params.extend([Param::from(id.as_str()), Param::from(madops_base::json::iso_ms(at))]);
        db.query("UPDATE email_ab_tests SET decide_at = $4, updated_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3", &params).await?;
        schedule_decide(db, &id, at, ctx.now()).await?;
        return Ok(kept(&ctx, with_id));
    }
    let judge_by = judge_of(Some(field(&test, "judge_by")));
    let mut rates = [0.0_f64; 2];
    for (i, job) in [&job_a, &job_b].into_iter().enumerate() {
        let s = summary_of(&ctx, &row, Some(std::slice::from_ref(job))).await?;
        let tracked = match judge_by {
            "opens" => "deliveredOpenTracked",
            "clicks" => "deliveredClickTracked",
            _ => "delivered",
        };
        let replied = if judge_by == "replies" { n(&read(&ctx, BULK_GET, json!({ "id": job })).await?["replied"]) } else { 0.0 };
        let over = s.as_ref().and_then(|s| s[tracked].as_f64().or(s["delivered"].as_f64())).map(|over| over.max(replied));
        let count = |s: &Value| match judge_by {
            "opens" => n(&s["opened"]),
            "clicks" => n(&s["clicked"]),
            _ => replied,
        };
        rates[i] = match (s, over) {
            (Some(s), Some(over)) if over != 0.0 => count(&s) / over,
            _ => 0.0,
        };
    }
    let [rate_a, rate_b] = rates;
    let winner = if rate_b > rate_a { "b" } else { "a" };
    let rest = str_list(field(&test, "remainder"));
    let c = email_content_of(&row);
    let mut bulk_job_id: Option<String> = None;
    let mut failed: Option<String> = None;
    if !rest.is_empty() {
        let v = version_of(&c, winner);
        let sender = kept_sender(field(&row, "scheduled_by"));
        let version_kept = field(&test, if winner == "a" { "version_a" } else { "version_b" }).clone();
        let tried: Result<String, Error> = async {
            let window = window_of(&ctx, &c).await?;
            let tested = read(&ctx, crate::marketing::email_campaigns::BULK_STATUS, json!({ "ids": [job_a] })).await?["jobs"].get(0).cloned();
            let zones = if tested.as_ref().is_some_and(|t| t["zoned"].as_bool() == Some(true)) {
                let home = match window.as_ref().and_then(|w| w["timeZone"].as_str()) {
                    Some(z) => z.to_owned(),
                    None => zone_here(&ctx).await?,
                };
                Some(zones_of(&ctx, &rest, None, &home).await?)
            } else {
                None
            };
            let options = SendOptions {
                window,
                batch: tested.as_ref().map(|t| t["batch"].clone()).filter(madops_base::js::truthy),
                zones,
                subject: Some(text(&v["subject"])),
                preview_text: Some(text(&v["previewText"])),
                template_id: Some(text(&v["templateId"])),
                template_version: Some(if version_kept.is_null() { None } else { Some(crate::objects::number(&version_kept) as i64) }),
                sender: sender.map(|s| serde_json::to_value(s).unwrap_or(Value::Null)),
                ..SendOptions::default()
            };
            let (job_id, _) = start_send(&ctx, &row, &rest, &options).await?;
            add_job(db, &place, &id, &job_id).await?;
            Ok(job_id)
        }
        .await;
        match tried {
            Ok(job_id) => bulk_job_id = Some(job_id),
            Err(Error::Tool(error)) => failed = Some(error.message),
            Err(other) => return Err(other),
        }
    }
    let mut params = place_params(&place);
    params.extend([
        Param::from(id.as_str()),
        Param::from(if failed.is_none() { "decided" } else { "failed" }),
        Param::from(winner),
        Param::from(to_fixed(rate_a, 5)),
        Param::from(to_fixed(rate_b, 5)),
        Param::from(madops_base::json::iso_ms(ctx.now())),
        bulk_job_id.as_deref().map_or(Param::Null, Param::from),
        failed.as_deref().map_or(Param::Null, Param::from),
    ]);
    db.query(
        "UPDATE email_ab_tests SET status = $4, winner = $5, rate_a = $6, rate_b = $7, decided_at = $8, remainder_job = $9, detail = $10, updated_at = now(), version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3",
        &params,
    )
    .await?;
    let mut data = obj(vec![
        ("campaignId", json!(id)),
        ("winner", json!(winner)),
        ("judgeBy", json!(judge_by)),
        ("rateA", js_number_value(rate_a)),
        ("rateB", js_number_value(rate_b)),
        ("rest", json!(rest.len())),
        ("bulkJobId", json!(bulk_job_id)),
    ]);
    if let Some(failed) = &failed {
        let others = rest.len();
        data.insert(
            "attention".into(),
            json!({
                "key": format!("email-ab-test-failed:campaign:{id}"),
                "kind": "email-ab-test-failed",
                "news": true,
                "title": format!("The winner of \"{}\" did not go to the rest", text(field(&row, "name"))),
                "detail": format!("Sending version {} to the other {others} Contact{} was refused: {failed} Send them a copy of the Campaign.", winner.to_uppercase(), if others == 1 { "" } else { "s" }),
                "about": { "kind": CAMPAIGN.kind, "id": id },
                "right": { "module": "marketing", "action": "send" },
            }),
        );
    }
    ctx.activity.event(BusinessEventInput::new("marketing.email-campaign.ab-test-decided", data));
    Ok(json!({ "campaignId": id, "winner": winner, "rest": rest.len(), "bulkJobId": bulk_job_id }))
}

async fn email_campaigns_pause(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_campaign(db, &place, &text(&input["id"]), true, Some("email")).await?;
    let jobs = jobs_of(&before);
    if jobs.is_empty() {
        return Err(invalid("id", "This Campaign has not been sent or scheduled; there is nothing to pause.").into());
    }
    let status_of = job_statuses(&ctx, &jobs).await?.unwrap_or_default();
    let going: Vec<String> = jobs.iter().filter(|id| OPEN_JOB.contains(&status_of.get(*id).map_or("finished", String::as_str))).cloned().collect();
    let run = ab_run_of(db, &place, &id_of(&before)).await?;
    let testing = run.as_ref().is_some_and(|r| r.status == "testing" && jobs.contains(&r.job_a));
    let unpaused_test = testing && run.as_ref().is_some_and(|r| r.paused_at.is_none());
    if going.is_empty() && !unpaused_test {
        if jobs.iter().any(|id| status_of.get(id).map(String::as_str) == Some("paused")) || (testing && run.as_ref().is_some_and(|r| r.paused_at.is_some())) {
            return Ok(kept(&ctx, sent_out(&ctx, &before).await?));
        }
        return Err(invalid("id", "Every email of this Campaign already went, or it was cancelled; there is nothing left to pause.").into());
    }
    if unpaused_test && let Some(run) = &run {
        holds_test(&ctx, run, "Only whoever sent this email Campaign, or an Admin, may pause it; ask them.").await?;
        let mut params = place_params(&place);
        params.push(Param::from(id_of(&before)));
        db.query("UPDATE email_ab_tests SET paused_at = now(), updated_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3", &params).await?;
    }
    for job_id in &going {
        match ctx.tools().call(BULK_PAUSE, json!({ "id": job_id })).await? {
            CallResult::Ok { .. } => {}
            CallResult::Err(error) if error.code == ErrorCode::NotFound => return Err(forbidden("Only whoever sent this email Campaign, or an Admin, may pause it; ask them.")),
            CallResult::Err(error) => return Err(error.into()),
        }
    }
    ctx.activity.event(BusinessEventInput::new("marketing.email-campaign.paused", obj(vec![("campaignId", json!(id_of(&before))), ("bulkJobIds", json!(going))])));
    sent_out(&ctx, &before).await
}

async fn email_campaigns_resume(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_campaign(db, &place, &text(&input["id"]), true, Some("email")).await?;
    let jobs = jobs_of(&before);
    let status_of = job_statuses(&ctx, &jobs).await?.unwrap_or_default();
    let paused: Vec<String> = jobs.iter().filter(|id| status_of.get(*id).map(String::as_str) == Some("paused")).cloned().collect();
    let held = ab_run_of(db, &place, &id_of(&before)).await?;
    let test_paused = held.as_ref().is_some_and(|h| h.status == "testing" && h.paused_at.is_some());
    if paused.is_empty() && !test_paused {
        if jobs.iter().any(|id| OPEN_JOB.contains(&status_of.get(id).map_or("finished", String::as_str))) {
            return Ok(kept(&ctx, sent_out(&ctx, &before).await?));
        }
        return Err(invalid("id", "This Campaign is not paused; there is nothing to resume.").into());
    }
    if test_paused && let Some(held) = &held {
        holds_test(&ctx, held, "Only whoever sent this email Campaign, or an Admin, may resume it; ask them.").await?;
        let mut params = place_params(&place);
        params.push(Param::from(id_of(&before)));
        db.query("UPDATE email_ab_tests SET paused_at = NULL, updated_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3", &params).await?;
    }
    for job_id in &paused {
        match ctx.tools().call(BULK_RESUME, json!({ "id": job_id })).await? {
            CallResult::Ok { .. } => {}
            CallResult::Err(error) if error.code == ErrorCode::NotFound => return Err(forbidden("Only whoever sent this email Campaign, or an Admin, may resume it; ask them.")),
            CallResult::Err(error) => return Err(error.into()),
        }
    }
    let run = ab_run_of(db, &place, &id_of(&before)).await?;
    if let Some(run) = &run
        && run.status == "testing"
        && madops_base::js::date_parse(&run.decide_at).is_some_and(|at| at <= ctx.now())
    {
        schedule_decide(db, &id_of(&before), ctx.now(), ctx.now()).await?;
    }
    ctx.activity.event(BusinessEventInput::new("marketing.email-campaign.resumed", obj(vec![("campaignId", json!(id_of(&before))), ("bulkJobIds", json!(paused))])));
    sent_out(&ctx, &before).await
}

pub fn email_send_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "email-campaigns.schedule",
            title: "Send an email Campaign",
            description: "Sends an email Campaign now, at a time (at), or in batches (batch: so many every so many minutes), through the bulk send, only inside its send window (a batch due outside waits for the next opening), and when scheduled with recipientTimeZone at that local time in each recipient's zone: its recipients are fixed now; with an A/B test, both versions go to its test share and, after its wait, the version with the higher open or click rate (the first on a tie) goes to the rest; consent and suppression are checked for each Contact as their email goes (opted-out, bounced and DND Contacts are skipped with the reason), every email has a one-click unsubscribe, and the Wallet is reserved as it goes (the send waits, with Needs attention, when it cannot cover the next email). A Campaign waiting for its client's approval is sent once approved; one its client rejected is sent to the same approvers again, and nothing goes until they approve. An internal agent's send always needs a person's approval, naming the Contacts, and then goes to exactly those. Its answer says sending while the emails are still going out: they have not gone yet, and Needs attention says when they could not. One that reached nobody can be sent again.",
            input: z::object([("id", ID.clone()), ("at", instant().optional().describe("When it goes; now when absent.")), ("batch", z::object([("size", z::number().int().gte(1).lte(100000)), ("everyMinutes", z::number().int().gte(1).lte(527040))]).optional())]),
            output: z::object([("id", ID.clone()), ("type", z::literal(json!("email"))), ("name", z::string()), ("status", campaign_status()), ("scheduledAt", instant().nullable()), ("templateId", ID.clone()), ("templateName", z::string()), ("subject", z::string()), ("previewText", z::string()), ("from", z::string().nullable()), ("fromName", z::string().nullable()), ("replyTo", z::string().nullable().describe("Where replies go: an address on a verified sending domain; null: the tracked reply address, so replies come back to Conversations.")), ("audience", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone())), ("exclude", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone()))]))])), ("purpose", z::string()), ("abTest", z::object([("variant", z::object([("subject", z::string().nullable()), ("previewText", z::string().nullable()), ("templateId", ID.clone().nullable()), ("templateName", z::string().nullable())]).describe("The second version: what differs from the first (null: as the first).")), ("testPercent", z::number().int().describe("The share of the recipients the test goes to, split evenly between the two versions.")), ("waitHours", z::number().int()), ("judgeBy", z::enumeration(&["opens", "clicks", "replies"])), ("status", z::enumeration(&["draft", "testing", "decided", "cancelled", "failed"]).describe("draft until sent; testing until the wait ends; decided once the winner went to the rest.")), ("winner", z::enumeration(&["a", "b"]).nullable()), ("decideAt", instant().nullable()), ("decidedAt", instant().nullable())]).nullable().describe("Its A/B test, or null for none.")), ("sendWindow", z::object([("days", z::array(z::number().int())), ("from", z::string()), ("to", z::string())]).nullable().describe("The weekdays (0 Sunday to 6 Saturday) and hours it sends in, in the Sub-account's time zone (each recipient's with recipientTimeZone); null: any time.")), ("recipientTimeZone", z::boolean().describe("A scheduled send goes at the same local time in each recipient's time zone (the Contact's, else the Sub-account's).")), ("tags", z::array(z::string())), ("notes", z::string()), ("approval", approval_state()), ("approvalComment", z::string().nullable()), ("contentVersion", z::number().int()), ("createdAt", instant()), ("updatedAt", instant()), ("sends", z::array(z::object([("jobId", ID.clone()), ("status", z::enumeration(&["scheduled", "queued", "running", "waiting", "finished", "cancelled"])), ("total", z::number().int()), ("done", z::number().int()), ("skipped", z::number().int()), ("failed", z::number().int()), ("notStarted", z::number().int()), ("waitingFor", z::object([("kind", z::string()), ("detail", z::string())]).nullable())])).describe("Each send of the Campaign (the first, then each resend), as it stands; one you may not see is left out.")), ("spam", z::object([("score", z::number()), ("warnings", z::array(z::loose_object([("message", z::string())])))]).nullable().describe("The spam check's findings as it was sent: a warning, never a block; null when the check could not run."))]),
            tables: vec!["campaigns", "email_ab_tests", "campaign_approvals"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Emails that went cannot be taken back; email-campaigns.cancel stops what has not gone."),
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::BulkSend) }),
            permission: Permission { module: "marketing", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Sends to Contacts, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "at": "2027-01-19T09:00:00.000Z", "batch": { "size": 50, "everyMinutes": 60 } })],
            includes: vec!["email-templates.render", "email-domains.list", "records.bulk.start", "conversations.send", "records.bulk.get", "records.bulk.status", "records.bulk.preview", "records.smart-lists.get", "email-templates.get", "email.spam-check", "settings.get", "contacts.list"],
            handler: handler(email_campaigns_schedule),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.cancel",
            title: "Cancel an email Campaign",
            description: "Stops an email Campaign that has not finished: no more emails go, those sent stay sent, and it shows as cancelled. A scheduled one never starts, an A/B test's winner never goes to the rest, and emails still held never go, even on one that reads sent. One whose every email went is refused, nothing being left to stop (a resend still going is stopped, and the Campaign stays sent).",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("type", z::literal(json!("email"))), ("name", z::string()), ("status", campaign_status()), ("scheduledAt", instant().nullable()), ("templateId", ID.clone()), ("templateName", z::string()), ("subject", z::string()), ("previewText", z::string()), ("from", z::string().nullable()), ("fromName", z::string().nullable()), ("replyTo", z::string().nullable().describe("Where replies go: an address on a verified sending domain; null: the tracked reply address, so replies come back to Conversations.")), ("audience", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone())), ("exclude", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone()))]))])), ("purpose", z::string()), ("abTest", z::object([("variant", z::object([("subject", z::string().nullable()), ("previewText", z::string().nullable()), ("templateId", ID.clone().nullable()), ("templateName", z::string().nullable())]).describe("The second version: what differs from the first (null: as the first).")), ("testPercent", z::number().int().describe("The share of the recipients the test goes to, split evenly between the two versions.")), ("waitHours", z::number().int()), ("judgeBy", z::enumeration(&["opens", "clicks", "replies"])), ("status", z::enumeration(&["draft", "testing", "decided", "cancelled", "failed"]).describe("draft until sent; testing until the wait ends; decided once the winner went to the rest.")), ("winner", z::enumeration(&["a", "b"]).nullable()), ("decideAt", instant().nullable()), ("decidedAt", instant().nullable())]).nullable().describe("Its A/B test, or null for none.")), ("sendWindow", z::object([("days", z::array(z::number().int())), ("from", z::string()), ("to", z::string())]).nullable().describe("The weekdays (0 Sunday to 6 Saturday) and hours it sends in, in the Sub-account's time zone (each recipient's with recipientTimeZone); null: any time.")), ("recipientTimeZone", z::boolean().describe("A scheduled send goes at the same local time in each recipient's time zone (the Contact's, else the Sub-account's).")), ("tags", z::array(z::string())), ("notes", z::string()), ("approval", approval_state()), ("approvalComment", z::string().nullable()), ("contentVersion", z::number().int()), ("createdAt", instant()), ("updatedAt", instant()), ("sends", z::array(z::object([("jobId", ID.clone()), ("status", z::enumeration(&["scheduled", "queued", "running", "waiting", "finished", "cancelled"])), ("total", z::number().int()), ("done", z::number().int()), ("skipped", z::number().int()), ("failed", z::number().int()), ("notStarted", z::number().int()), ("waitingFor", z::object([("kind", z::string()), ("detail", z::string())]).nullable())])).describe("Each send of the Campaign (the first, then each resend), as it stands; one you may not see is left out."))]),
            tables: vec!["campaigns", "email_ab_tests"],
            action_class: ActionClass::Irreversible,
            takes_away: TakesAway::Yes,
            undo: UndoRule::none("A cancelled send cannot be started again; make a copy and send that."),
            permission: Permission { module: "marketing", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Sends to Contacts, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["records.bulk.cancel", "records.bulk.get", "records.bulk.status", "email-logs.went-out", "email.bulk.cancel"],
            handler: handler(email_campaigns_cancel),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.resend",
            title: "Resend an email Campaign to those who did not open it",
            description: "Sends a Campaign again (an A/B test's winner, once it went to the rest), with a new subject if given, to the Contacts it reached who neither opened it nor clicked in it, in its first send or a resend (nothing, and kept, when there are none). Refused while a send of it is still going out, and when opens were not tracked on the first send, since nobody can tell who opened. Same checks as a send; an internal agent's needs a person's approval.",
            input: z::object([("id", ID.clone()), ("subject", z::string().trim().min(1).max(998).optional()), ("at", instant().optional()), ("batch", z::object([("size", z::number().int().gte(1).lte(100000)), ("everyMinutes", z::number().int().gte(1).lte(527040))]).optional())]),
            output: z::object([("id", ID.clone()), ("type", z::literal(json!("email"))), ("name", z::string()), ("status", campaign_status()), ("scheduledAt", instant().nullable()), ("templateId", ID.clone()), ("templateName", z::string()), ("subject", z::string()), ("previewText", z::string()), ("from", z::string().nullable()), ("fromName", z::string().nullable()), ("replyTo", z::string().nullable().describe("Where replies go: an address on a verified sending domain; null: the tracked reply address, so replies come back to Conversations.")), ("audience", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone())), ("exclude", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone()))]))])), ("purpose", z::string()), ("abTest", z::object([("variant", z::object([("subject", z::string().nullable()), ("previewText", z::string().nullable()), ("templateId", ID.clone().nullable()), ("templateName", z::string().nullable())]).describe("The second version: what differs from the first (null: as the first).")), ("testPercent", z::number().int().describe("The share of the recipients the test goes to, split evenly between the two versions.")), ("waitHours", z::number().int()), ("judgeBy", z::enumeration(&["opens", "clicks", "replies"])), ("status", z::enumeration(&["draft", "testing", "decided", "cancelled", "failed"]).describe("draft until sent; testing until the wait ends; decided once the winner went to the rest.")), ("winner", z::enumeration(&["a", "b"]).nullable()), ("decideAt", instant().nullable()), ("decidedAt", instant().nullable())]).nullable().describe("Its A/B test, or null for none.")), ("sendWindow", z::object([("days", z::array(z::number().int())), ("from", z::string()), ("to", z::string())]).nullable().describe("The weekdays (0 Sunday to 6 Saturday) and hours it sends in, in the Sub-account's time zone (each recipient's with recipientTimeZone); null: any time.")), ("recipientTimeZone", z::boolean().describe("A scheduled send goes at the same local time in each recipient's time zone (the Contact's, else the Sub-account's).")), ("tags", z::array(z::string())), ("notes", z::string()), ("approval", approval_state()), ("approvalComment", z::string().nullable()), ("contentVersion", z::number().int()), ("createdAt", instant()), ("updatedAt", instant()), ("sends", z::array(z::object([("jobId", ID.clone()), ("status", z::enumeration(&["scheduled", "queued", "running", "waiting", "finished", "cancelled"])), ("total", z::number().int()), ("done", z::number().int()), ("skipped", z::number().int()), ("failed", z::number().int()), ("notStarted", z::number().int()), ("waitingFor", z::object([("kind", z::string()), ("detail", z::string())]).nullable())])).describe("Each send of the Campaign (the first, then each resend), as it stands; one you may not see is left out."))]),
            tables: vec!["campaigns", "campaign_approvals"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Emails that went cannot be taken back."),
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::BulkSend) }),
            permission: Permission { module: "marketing", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Sends to Contacts, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "subject": "In case you missed it" })],
            includes: vec!["email-templates.render", "records.bulk.start", "conversations.send", "records.bulk.get", "records.bulk.status", "email-logs.summary", "email-logs.recipients", "email-templates.get", "email.spam-check", "settings.get"],
            handler: handler(email_campaigns_resend),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.results.get",
            title: "See an email Campaign's results",
            description: "An email Campaign's results over all its sends: emails made for the recipients (emails: whether each went or not, cancelled ones too), sent (those that went), delivered and bounced (hard and soft apart; a soft bounce delivered after is none) with rates of the sent, as Statistics takes them, opened, clicked, unsubscribed and complained with rates of the delivered, opens and clicks unique (each email once: count and rate) and total (every open and click a person made: total), each link's clicks, and an A/B test's figures per version. Opens and clicks count people only, where tracking was on (null, not zero, where it was off); machine opens and clicks, such as security scanners' and Apple's mail privacy proxy's, count apart. expired says message events past the Sub-account's keeping time are gone, though the totals stay.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("campaignId", ID.clone()), ("emails", z::number().int().describe("The emails its sends made for their recipients, whether each went or not (blocked, held, failed and cancelled ones too; a recipient skipped before an email was made is counted only in its send's total).")), ("sent", z::number().int().describe("The emails that went to the receiving server (not blocked, held, failed or cancelled), as Statistics counts sent: the delivered and bounced rates are taken of it, since an email that never went was never attempted.")), ("delivered", z::object([("count", z::number().int().nullable()), ("rate", z::number().nullable().describe("Of the sent emails, 0 to 1; null while none went."))])), ("opened", z::object([("count", z::number().int().nullable()), ("rate", z::number().nullable().describe("Of the delivered emails sent with open tracking on, 0 to 1 (an email whose opens could not be seen never counts unopened); null when none was delivered or tracked.")), ("total", z::number().int().nullable().describe("Every open a person made (an email opened three times counts three); count is the unique opens."))])), ("clicked", z::object([("count", z::number().int().nullable()), ("rate", z::number().nullable().describe("Of the delivered emails sent with click tracking on, 0 to 1; null when none was delivered or tracked.")), ("total", z::number().int().nullable().describe("Every click a person made on any link; count is the unique clicks."))])), ("bounced", z::object([("count", z::number().int().nullable()), ("rate", z::number().nullable().describe("Of the sent emails, 0 to 1; null while none went.")), ("hard", z::number().int().describe("Hard bounces: the address does not exist, or its server refuses for good (the address is suppressed).")), ("soft", z::number().int().describe("Soft bounces: a full mailbox or a busy server, never delivered after (an address that keeps bouncing softly is suppressed)."))])), ("unsubscribed", z::object([("count", z::number().int().nullable()), ("rate", z::number().nullable().describe("Of the delivered emails, 0 to 1; null when nothing was delivered or it was not tracked."))])), ("complained", z::object([("count", z::number().int().nullable()), ("rate", z::number().nullable().describe("Of the delivered emails, 0 to 1; null when nothing was delivered or it was not tracked."))])), ("machineOpens", z::number().int()), ("machineClicks", z::number().int()), ("openTracking", z::boolean()), ("clickTracking", z::boolean()), ("notTracked", z::object([("opens", z::number().int()), ("clicks", z::number().int())]).describe("Delivered emails left out of the open (click) rate, sent while that tracking was off.")), ("expired", z::boolean()), ("links", z::array(z::object([("url", z::string()), ("clicks", z::number().int()), ("machineClicks", z::number().int())]))), ("sends", z::array(z::object([("jobId", ID.clone()), ("status", z::enumeration(&["scheduled", "queued", "running", "waiting", "finished", "cancelled"])), ("total", z::number().int()), ("done", z::number().int()), ("skipped", z::number().int()), ("failed", z::number().int()), ("notStarted", z::number().int()), ("waitingFor", z::object([("kind", z::string()), ("detail", z::string())]).nullable())]))), ("versions", z::array(z::object([("version", z::enumeration(&["a", "b"])), ("subject", z::string()), ("templateId", ID.clone()), ("winner", z::boolean()), ("delivered", z::number().int()), ("opened", z::number().int().nullable()), ("clicked", z::number().int().nullable()), ("replied", z::number().int().nullable().describe("Recipients who replied, in a test judged by replies.")), ("openRate", z::number().nullable()), ("clickRate", z::number().nullable())])).describe("An A/B test's two versions, each over every email of it (the winner's with the rest's); empty without a test.")), ("sales", z::object([("amountMicros", z::number().int()), ("currency", z::string())]).nullable().describe("Payments less refunds of the sales its links led to, whenever paid; null for who may not see payments."))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Sends to Contacts, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["email-logs.summary", "records.bulk.get", METRICS_QUERY],
            handler: handler(results_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.usage.find",
            title: "Find the email Campaigns still to go from a sending domain",
            description: "The email Campaigns that still have email to send from a sending domain, soonest first, so the domain is not removed under them (email-domains.delete asks it): one scheduled for later, one going out in batches or testing two versions with the rest to follow, and one whose emails wait (jobIds: its sends that Email says still hold emails for a later day), until its last email is on its way and not after. With unnamed, also those that name no sender and so go from the Sub-account's default one.",
            input: z::object([("domain", z::string().trim().to_lower_case().min(1).max(253)), ("unnamed", z::boolean().optional()), ("jobIds", z::array(ID.clone()).max(200).optional())]),
            output: z::object([("campaigns", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("from", z::string().nullable()), ("scheduledAt", z::string().nullable())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Sends to Contacts, not configuration.") },
            examples: vec![json!({ "domain": "acme.example" })],
            includes: vec!["records.bulk.status"],
            handler: handler(usage_find),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.results.contacts",
            title: "List the Contacts behind a result",
            description: "The Contacts behind one of a Campaign's results (opened, clicked, bounced, unsubscribed, or not opened; clicked one link with url), as you may see them, to tag, add to a workflow or export. A link the Campaign does not contain is refused, naming it. expired says the detail is past the Sub-account's keeping time, so the list is empty though the totals stay.",
            input: z::object([("id", ID.clone()), ("event", z::enumeration(&["opened", "clicked", "bounced", "unsubscribed", "not-opened"])), ("url", z::url().max(2000).optional())]),
            output: z::object([("contactIds", z::array(ID.clone())), ("expired", z::boolean())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Sends to Contacts, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "event": "clicked" })],
            includes: vec!["email-logs.summary", "email-logs.recipients"],
            handler: handler(results_contacts),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.ab-test.decide",
            title: "Send an email A/B test's winner to the rest",
            description: "For the platform's timers only: once an email Campaign's A/B test has waited its hours, the version with the higher open or click rate in the test (the first on a tie) goes to the rest of the recipients fixed when it was sent, through the bulk send, for whoever sent the Campaign; consent is checked for each Contact as their email goes, so one who unsubscribed meanwhile is skipped. When it cannot go (whoever sent it lost the right), Needs attention says why.",
            input: due_event(),
            output: z::object([("campaignId", ID.clone().nullable()), ("winner", z::enumeration(&["a", "b"]).nullable()), ("rest", z::number().int()), ("bulkJobId", ID.clone().nullable())]),
            tables: vec!["email_ab_tests", "campaigns"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Emails that went cannot be taken back; email-campaigns.cancel stops what has not gone."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "marketing", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Sends to Contacts, not configuration.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "marketing.email-campaign.ab-test-due", "recordKind": null, "recordId": null, "data": { "campaignId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-19T13:00:00.000Z" })],
            platform_calls: vec!["email-logs.summary", "records.bulk.start", "records.bulk.get", "email-templates.get", "records.bulk.status", "settings.get", "contacts.list"],
            handler: handler(ab_test_decide),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.pause",
            title: "Pause an email Campaign",
            description: "Pauses an email Campaign that is sending or scheduled: no further batch of it goes (a round already handing its emails over, a few hundred at most, finishes, and emails already queued go) and it shows as paused until email-campaigns.resume carries on with those not yet sent. An A/B test's winner waits too. Only whoever sent it, or an Admin, may pause its send.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("type", z::literal(json!("email"))), ("name", z::string()), ("status", campaign_status()), ("scheduledAt", instant().nullable()), ("templateId", ID.clone()), ("templateName", z::string()), ("subject", z::string()), ("previewText", z::string()), ("from", z::string().nullable()), ("fromName", z::string().nullable()), ("replyTo", z::string().nullable().describe("Where replies go: an address on a verified sending domain; null: the tracked reply address, so replies come back to Conversations.")), ("audience", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone())), ("exclude", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone()))]))])), ("purpose", z::string()), ("abTest", z::object([("variant", z::object([("subject", z::string().nullable()), ("previewText", z::string().nullable()), ("templateId", ID.clone().nullable()), ("templateName", z::string().nullable())]).describe("The second version: what differs from the first (null: as the first).")), ("testPercent", z::number().int().describe("The share of the recipients the test goes to, split evenly between the two versions.")), ("waitHours", z::number().int()), ("judgeBy", z::enumeration(&["opens", "clicks", "replies"])), ("status", z::enumeration(&["draft", "testing", "decided", "cancelled", "failed"]).describe("draft until sent; testing until the wait ends; decided once the winner went to the rest.")), ("winner", z::enumeration(&["a", "b"]).nullable()), ("decideAt", instant().nullable()), ("decidedAt", instant().nullable())]).nullable().describe("Its A/B test, or null for none.")), ("sendWindow", z::object([("days", z::array(z::number().int())), ("from", z::string()), ("to", z::string())]).nullable().describe("The weekdays (0 Sunday to 6 Saturday) and hours it sends in, in the Sub-account's time zone (each recipient's with recipientTimeZone); null: any time.")), ("recipientTimeZone", z::boolean().describe("A scheduled send goes at the same local time in each recipient's time zone (the Contact's, else the Sub-account's).")), ("tags", z::array(z::string())), ("notes", z::string()), ("approval", approval_state()), ("approvalComment", z::string().nullable()), ("contentVersion", z::number().int()), ("createdAt", instant()), ("updatedAt", instant()), ("sends", z::array(z::object([("jobId", ID.clone()), ("status", z::enumeration(&["scheduled", "queued", "running", "waiting", "finished", "cancelled"])), ("total", z::number().int()), ("done", z::number().int()), ("skipped", z::number().int()), ("failed", z::number().int()), ("notStarted", z::number().int()), ("waitingFor", z::object([("kind", z::string()), ("detail", z::string())]).nullable())])).describe("Each send of the Campaign (the first, then each resend), as it stands; one you may not see is left out."))]),
            tables: vec!["bulk_jobs", "email_ab_tests"],
            action_class: ActionClass::Compensatable,
            permission: Permission { module: "marketing", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Sends to Contacts, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["records.bulk.pause", "records.bulk.get", "records.bulk.status"],
            handler: handler(email_campaigns_pause),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.resume",
            title: "Resume a paused email Campaign",
            description: "Carries on an email Campaign a person paused, with the Contacts not yet sent to (nobody gets it twice), at its batches and inside its send window; a scheduled one keeps its time, and an A/B test's winner goes once its wait is over. An internal agent's resume needs a person's approval, as sending does.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("type", z::literal(json!("email"))), ("name", z::string()), ("status", campaign_status()), ("scheduledAt", instant().nullable()), ("templateId", ID.clone()), ("templateName", z::string()), ("subject", z::string()), ("previewText", z::string()), ("from", z::string().nullable()), ("fromName", z::string().nullable()), ("replyTo", z::string().nullable().describe("Where replies go: an address on a verified sending domain; null: the tracked reply address, so replies come back to Conversations.")), ("audience", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone())), ("exclude", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone()))]))])), ("purpose", z::string()), ("abTest", z::object([("variant", z::object([("subject", z::string().nullable()), ("previewText", z::string().nullable()), ("templateId", ID.clone().nullable()), ("templateName", z::string().nullable())]).describe("The second version: what differs from the first (null: as the first).")), ("testPercent", z::number().int().describe("The share of the recipients the test goes to, split evenly between the two versions.")), ("waitHours", z::number().int()), ("judgeBy", z::enumeration(&["opens", "clicks", "replies"])), ("status", z::enumeration(&["draft", "testing", "decided", "cancelled", "failed"]).describe("draft until sent; testing until the wait ends; decided once the winner went to the rest.")), ("winner", z::enumeration(&["a", "b"]).nullable()), ("decideAt", instant().nullable()), ("decidedAt", instant().nullable())]).nullable().describe("Its A/B test, or null for none.")), ("sendWindow", z::object([("days", z::array(z::number().int())), ("from", z::string()), ("to", z::string())]).nullable().describe("The weekdays (0 Sunday to 6 Saturday) and hours it sends in, in the Sub-account's time zone (each recipient's with recipientTimeZone); null: any time.")), ("recipientTimeZone", z::boolean().describe("A scheduled send goes at the same local time in each recipient's time zone (the Contact's, else the Sub-account's).")), ("tags", z::array(z::string())), ("notes", z::string()), ("approval", approval_state()), ("approvalComment", z::string().nullable()), ("contentVersion", z::number().int()), ("createdAt", instant()), ("updatedAt", instant()), ("sends", z::array(z::object([("jobId", ID.clone()), ("status", z::enumeration(&["scheduled", "queued", "running", "waiting", "finished", "cancelled"])), ("total", z::number().int()), ("done", z::number().int()), ("skipped", z::number().int()), ("failed", z::number().int()), ("notStarted", z::number().int()), ("waitingFor", z::object([("kind", z::string()), ("detail", z::string())]).nullable())])).describe("Each send of the Campaign (the first, then each resend), as it stands; one you may not see is left out."))]),
            tables: vec!["bulk_jobs", "email_ab_tests"],
            action_class: ActionClass::Compensatable,
            sensitive: Some(Sensitivity { agents_only: true, ..Sensitivity::always(SensitiveKind::BulkSend) }),
            permission: Permission { module: "marketing", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Sends to Contacts, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["records.bulk.resume", "records.bulk.get", "records.bulk.status"],
            handler: handler(email_campaigns_resume),
            ..Tool::default()
        }),
    ]
}

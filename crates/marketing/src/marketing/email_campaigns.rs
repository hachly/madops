// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};

use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::indexmap::IndexSet;
use madops_base::record::asked::{seen_live_ids, unseen_ids};
use madops_base::record::merge::{MergeSpot, fill_merge_fields, merge_fields_in};
use madops_base::record::merge_fields::{MergeWords, contact_merge_text, custom_values_for};
use madops_base::record::schemas::ID;
use madops_base::record::state::find_records;
use madops_base::record::{EXAMPLE_ID, Place, acting_user, db_of, invalid, not_found, place_of, record_tool};
use madops_base::tool::{ActionClass, CopyRule, CostEstimate, Permission, RoleAction, Spends, Tool, UndoRule, handler};
use madops_base::z::{PathItem, RefineParams};
use std::sync::Arc;
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::marketing::ads::asked_change::version_of as counted_from;
use crate::marketing::approval_state::{approval_request, approval_request_of, ask_again, watch_approval};
use crate::marketing::common::{CAMPAIGN, approval_state, campaign_status, instant, live_campaign, sent_to_schema};
use crate::marketing::email_sends::version_of;
use crate::marketing::posts::reopened;
use crate::objects::{change_row, field, id_of, insert_row, iso_or_null, js_number_value, log_change, number, obj, principal_of, row_of, same_stored, str_list, text, Row};

pub const TEMPLATE_READ: &str = "email-templates.get";
pub const TEMPLATE_RENDER: &str = "email-templates.render";
pub const DOMAINS_READ: &str = "email-domains.list";
pub const LIST_READ: &str = "records.smart-lists.get";
pub const PREVIEW: &str = "records.bulk.preview";
pub const CONTACT_READ: &str = "contacts.get";
pub const SPAM_CHECK: &str = "email.spam-check";
pub const SEND_TEST: &str = "email-templates.send-test";
const USER_READ: &str = "users.get";
pub const BULK_STATUS: &str = "records.bulk.status";

#[derive(Clone, Debug)]
pub struct AbRun {
    pub status: String,
    pub winner: Option<String>,
    pub decide_at: String,
    pub decided_at: Option<String>,
    pub job_a: String,
    pub job_b: String,
    pub remainder_job: Option<String>,
    pub paused_at: Option<String>,
}

fn empty_part() -> Value {
    json!({ "smartLists": [], "tags": [], "contactIds": [] })
}

fn str_or_null(v: Option<&Value>) -> Value {
    match v {
        Some(Value::String(s)) => json!(s),
        _ => Value::Null,
    }
}

fn send_window_of(value: Option<&Value>) -> Value {
    let Some(w) = value.and_then(Value::as_object) else { return Value::Null };
    let days: Vec<Value> = w.get("days").and_then(Value::as_array).map(|d| d.iter().filter(|x| x.is_number()).cloned().collect()).unwrap_or_default();
    match (w.get("from"), w.get("to")) {
        (Some(Value::String(from)), Some(Value::String(to))) if !days.is_empty() => json!({ "days": days, "from": from, "to": to }),
        _ => Value::Null,
    }
}

pub fn judge_of(value: Option<&Value>) -> &'static str {
    match value.and_then(Value::as_str) {
        Some("clicks") => "clicks",
        Some("replies") => "replies",
        _ => "opens",
    }
}

fn ab_test_of(value: Option<&Value>) -> Value {
    let Some(t) = value.and_then(Value::as_object) else { return Value::Null };
    let v = t.get("variant").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!({}));
    json!({
        "variant": { "subject": str_or_null(v.get("subject")), "previewText": str_or_null(v.get("previewText")), "templateId": str_or_null(v.get("templateId")), "templateName": str_or_null(v.get("templateName")) },
        "testPercent": t.get("testPercent").filter(|x| x.is_number()).cloned().unwrap_or(json!(20)),
        "waitHours": t.get("waitHours").filter(|x| x.is_number()).cloned().unwrap_or(json!(4)),
        "judgeBy": judge_of(t.get("judgeBy")),
    })
}

fn part_of(p: Option<&Value>) -> Value {
    let list = |key: &str| p.and_then(|p| p.get(key)).filter(|v| v.is_array()).cloned().unwrap_or_else(|| json!([]));
    json!({ "smartLists": list("smartLists"), "tags": list("tags"), "contactIds": list("contactIds") })
}

pub fn email_content_of(row: &Row) -> Value {
    let c = field(row, "content");
    let s = |key: &str| c.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let audience = c.get("audience");
    let mut aud = part_of(audience);
    aud["exclude"] = part_of(audience.and_then(|a| a.get("exclude")));
    json!({
        "templateId": s("templateId"),
        "templateName": s("templateName"),
        "subject": s("subject"),
        "previewText": s("previewText"),
        "from": str_or_null(c.get("from")),
        "fromName": str_or_null(c.get("fromName")),
        "replyTo": str_or_null(c.get("replyTo")),
        "audience": aud,
        "purpose": c.get("purpose").and_then(Value::as_str).unwrap_or("marketing"),
        "abTest": ab_test_of(c.get("abTest")),
        "sendWindow": send_window_of(c.get("sendWindow")),
        "recipientTimeZone": c.get("recipientTimeZone").and_then(Value::as_bool) == Some(true),
    })
}

pub fn chosen_in(audience: &Value) -> Vec<String> {
    let mut out = str_list(&audience["contactIds"]);
    out.extend(str_list(&audience["exclude"]["contactIds"]));
    out
}

pub fn shown_audience(audience: &Value, hidden: &HashSet<String>) -> Value {
    if hidden.is_empty() {
        return audience.clone();
    }
    let shown = |ids: &Value| json!(str_list(ids).into_iter().filter(|id| !hidden.contains(id)).collect::<Vec<_>>());
    let mut out = audience.clone();
    out["contactIds"] = shown(&audience["contactIds"]);
    out["exclude"]["contactIds"] = shown(&audience["exclude"]["contactIds"]);
    out
}

pub async fn kept_audience(ctx: &Ctx, next: Value, current: &Value) -> Result<Value, Error> {
    let hidden = unseen_ids(ctx, &place_of(&ctx.tenant)?, &chosen_in(current)).await?;
    if hidden.is_empty() {
        return Ok(next);
    }
    let keep = |asked: &[String], had: &[String]| -> Vec<String> {
        let wanted: HashSet<_> = asked.iter().collect();
        let mut out: Vec<_> = had.iter().filter(|id| hidden.contains(*id) || wanted.contains(*id)).cloned().collect();
        let mut seen: HashSet<_> = out.iter().cloned().collect();
        for id in asked {
            if seen.insert(id.clone()) {
                out.push(id.clone());
            }
        }
        out
    };
    let mut out = next.clone();
    out["contactIds"] = json!(keep(&str_list(&next["contactIds"]), &str_list(&current["contactIds"])));
    out["exclude"]["contactIds"] = json!(keep(&str_list(&next["exclude"]["contactIds"]), &str_list(&current["exclude"]["contactIds"])));
    Ok(out)
}

pub async fn email_out(ctx: &Ctx, row: &Row, given: Option<&AbRun>) -> Result<Value, Error> {
    let c = email_content_of(row);
    let hidden: HashSet<String> = unseen_ids(ctx, &place_of(&ctx.tenant)?, &chosen_in(&c["audience"])).await?.into_iter().collect();
    let run = given.filter(|g| jobs_of(row).contains(&g.job_a));
    let ab_test = if c["abTest"].is_null() {
        Value::Null
    } else {
        let mut t = c["abTest"].clone();
        t["status"] = json!(run.map_or("draft", |r| r.status.as_str()));
        t["winner"] = json!(run.and_then(|r| r.winner.clone()));
        t["decideAt"] = json!(run.map(|r| r.decide_at.clone()));
        t["decidedAt"] = json!(run.and_then(|r| r.decided_at.clone()));
        t
    };
    let or_empty = |v: &Value| if v.is_null() { json!([]) } else { v.clone() };
    Ok(json!({
        "id": id_of(row),
        "type": "email",
        "name": text(field(row, "name")),
        "status": field(row, "status").clone(),
        "scheduledAt": iso_or_null(field(row, "scheduled_at")),
        "templateId": c["templateId"],
        "templateName": c["templateName"],
        "subject": c["subject"],
        "previewText": c["previewText"],
        "from": c["from"],
        "fromName": c["fromName"],
        "replyTo": c["replyTo"],
        "audience": shown_audience(&c["audience"], &hidden),
        "purpose": c["purpose"],
        "abTest": ab_test,
        "sendWindow": c["sendWindow"],
        "recipientTimeZone": c["recipientTimeZone"],
        "tags": or_empty(field(row, "tags")),
        "notes": text(field(row, "notes")),
        "approval": field(row, "approval").clone(),
        "approvalComment": field(row, "approval_comment").clone(),
        "contentVersion": js_number_value(number(field(row, "content_version"))),
        "createdAt": iso_or_null(field(row, "created_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
        "updatedAt": iso_or_null(field(row, "updated_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
    }))
}

pub async fn email_shown(ctx: &Ctx, campaign: &Row) -> Result<([Option<Value>; 2], i64), Error> {
    let c = email_content_of(campaign);
    let mut pages = [None, None];
    let mut seen = Vec::new();
    for (page, version) in pages.iter_mut().zip(["a", "b"]).filter(|(_, version)| *version == "a" || !c["abTest"].is_null()) {
        let v = version_of(&c, version);
        let mut ask = obj(vec![("id", v["templateId"].clone()), ("previewText", json!(text(&v["previewText"])))]);
        if !text(&v["subject"]).is_empty() {
            ask.insert("subject".into(), v["subject"].clone());
        }
        let shown = if text(&v["templateId"]).is_empty() { None } else { ctx.tools().call(TEMPLATE_RENDER, Value::Object(ask)).await?.answered_or(&[ErrorCode::NotFound])? };
        seen.push(shown.as_ref().map_or(Value::Null, |p| p["contentHash"].clone()));
        *page = shown.map(|p| json!({ "subject": p["subject"], "html": p["html"], "text": p["text"] }));
    }
    let lists = |part: &Value| part["smartLists"].as_array().into_iter().flatten().map(|list| list["id"].clone()).collect::<Vec<_>>();
    let mut audience = c["audience"].clone();
    audience["smartLists"] = json!(lists(&c["audience"]));
    audience["exclude"]["smartLists"] = json!(lists(&c["audience"]["exclude"]));
    Ok((pages, counted_from(&json!([seen, audience, c["from"], c["fromName"], c["replyTo"], c["purpose"], c["sendWindow"], c["recipientTimeZone"]]))))
}

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

pub async fn ab_run_of(db: &Db, place: &Place, campaign_id: &str) -> Result<Option<AbRun>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(campaign_id));
    let found = db
        .query("SELECT status, winner, decide_at, decided_at, job_a, job_b, remainder_job, paused_at FROM email_ab_tests WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3", &params)
        .await?;
    Ok(found.first().map(|r| run_out(&row_of(r))))
}

pub fn run_out(run: &Row) -> AbRun {
    let winner = field(run, "winner").as_str().filter(|w| *w == "a" || *w == "b").map(str::to_owned);
    AbRun {
        status: madops_base::z::value_string(field(run, "status")),
        winner,
        decide_at: iso_or_null(field(run, "decide_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
        decided_at: iso_or_null(field(run, "decided_at")),
        job_a: madops_base::z::value_string(field(run, "job_a")),
        job_b: madops_base::z::value_string(field(run, "job_b")),
        remainder_job: field(run, "remainder_job").as_str().map(str::to_owned),
        paused_at: iso_or_null(field(run, "paused_at")),
    }
}

pub fn jobs_of(row: &Row) -> Vec<String> {
    str_list(field(row, "bulk_job_ids"))
}

pub fn first_send_jobs(row: &Row, run: Option<&AbRun>) -> Vec<String> {
    match run {
        None => jobs_of(row).into_iter().take(1).collect(),
        Some(run) => {
            let mut out = vec![run.job_a.clone(), run.job_b.clone()];
            out.extend(run.remainder_job.clone());
            out
        }
    }
}

pub fn held_test<'a>(row: &Row, run: Option<&'a AbRun>) -> Option<&'a AbRun> {
    run.filter(|r| jobs_of(row).contains(&r.job_a))
}

pub const FOR_NOBODY: &str = "for-nobody";

pub fn sent_to(row: &Row) -> Value {
    let (count, of) = (field(row, "sent_to"), field(row, "sent_of"));
    if of.is_null() { Value::Null } else { json!({ "count": count, "of": of }) }
}

fn reached_nobody(row: &Row, first: &[String]) -> bool {
    first.iter().all(|s| s == FOR_NOBODY) || (first.iter().all(|s| s == FOR_NOBODY || s == "finished") && field(row, "sent_to").as_i64() == Some(0))
}

pub async fn unsent_again(ctx: &Ctx, db: &Db, place: &Place, row: Row) -> Result<Row, Error> {
    if jobs_of(&row).is_empty() {
        return Ok(row);
    }
    let run = ab_run_of(db, place, &id_of(&row)).await?;
    let run = held_test(&row, run.as_ref());
    let first = first_send_jobs(&row, run);
    let states = send_states(ctx, &first).await?.unwrap_or_default();
    let first: Vec<String> = first.iter().filter_map(|id| states.get(id).cloned()).collect();
    if first.is_empty() || run.is_some_and(|r| r.status == "testing") || !reached_nobody(&row, &first) {
        return Ok(row);
    }
    let mut params = place_params(place);
    params.push(Param::from(id_of(&row)));
    let fresh = db
        .query("UPDATE campaigns SET status = 'failed', bulk_job_ids = '{}', sent_to = NULL, sent_of = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *", &params)
        .await?;
    Ok(fresh.first().map_or(row, row_of))
}

pub fn status_of_send(row: &Row, given: Option<&AbRun>, job_status: &dyn Fn(&str) -> Option<String>) -> String {
    let status = text(field(row, "status"));
    if status != "scheduled" && status != "sending" {
        return status;
    }
    let run = held_test(row, given);
    let first: Vec<String> = first_send_jobs(row, run).iter().filter_map(|id| job_status(id)).collect();
    if first.is_empty() {
        return status;
    }
    if first.iter().any(|s| s == "cancelled") {
        return "cancelled".into();
    }
    if first.iter().any(|s| s == "paused") || run.is_some_and(|r| r.status == "testing" && r.paused_at.is_some()) {
        return "paused".into();
    }
    if first.iter().all(|s| s == "scheduled") {
        return "scheduled".into();
    }
    if run.is_some_and(|r| r.status == "testing") || !first.iter().all(|s| s == "finished" || s == FOR_NOBODY) {
        return "sending".into();
    }
    if run.is_some_and(|r| r.status == "failed") || reached_nobody(row, &first) { "failed".into() } else { "sent".into() }
}

pub async fn live_email_statuses(ctx: &Ctx, db: &Db, place: &Place, found: &[Row]) -> Result<HashMap<String, String>, Error> {
    let mut out = HashMap::new();
    let going: Vec<&Row> = found
        .iter()
        .filter(|r| field(r, "type").as_str() == Some("email") && matches!(field(r, "status").as_str(), Some("scheduled" | "sending")) && !jobs_of(r).is_empty())
        .collect();
    if going.is_empty() {
        return Ok(out);
    }
    let mut params = place_params(place);
    params.push(Param::array(&going.iter().map(|r| id_of(r)).collect::<Vec<_>>()));
    let tests = db
        .query(
            "SELECT campaign_id, status, winner, decide_at, decided_at, job_a, job_b, remainder_job, paused_at FROM email_ab_tests WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = ANY ($3::uuid[])",
            &params,
        )
        .await?;
    let mut runs: HashMap<String, AbRun> = HashMap::new();
    for t in &tests {
        let t = row_of(t);
        runs.insert(madops_base::z::value_string(field(&t, "campaign_id")), run_out(&t));
    }
    let mut ids: Vec<String> = Vec::new();
    for r in &going {
        ids.extend(first_send_jobs(r, runs.get(&id_of(r))));
        ids.extend(jobs_of(r).into_iter().take(1));
    }
    let Some(status_of) = send_states(ctx, &ids).await? else { return Ok(out) };
    for r in going {
        out.insert(id_of(r), status_of_send(r, runs.get(&id_of(r)), &|id| status_of.get(id).cloned()));
    }
    Ok(out)
}

pub async fn job_statuses(ctx: &Ctx, job_ids: &[String]) -> Result<Option<HashMap<String, String>>, Error> {
    let states = send_states(ctx, job_ids).await?;
    Ok(states.map(|states| states.into_iter().map(|(id, state)| (id, if state == FOR_NOBODY { "finished".to_owned() } else { state })).collect()))
}

async fn send_states(ctx: &Ctx, job_ids: &[String]) -> Result<Option<HashMap<String, String>>, Error> {
    let ids: Vec<String> = job_ids.iter().collect::<IndexSet<_>>().into_iter().take(1000).cloned().collect();
    if ids.is_empty() {
        return Ok(Some(HashMap::new()));
    }
    match ctx.tools().call(BULK_STATUS, json!({ "ids": ids })).await? {
        CallResult::Ok { data, .. } => {
            let mut out = HashMap::new();
            for j in data["jobs"].as_array().cloned().unwrap_or_default() {
                let status = if j["paused"] == true {
                    "paused".to_owned()
                } else if j["forNobody"] == true {
                    FOR_NOBODY.to_owned()
                } else {
                    text(&j["status"])
                };
                out.insert(text(&j["id"]), status);
            }
            Ok(Some(out))
        }
        CallResult::Err(_) => Ok(None),
    }
}

pub async fn read(ctx: &Ctx, tool: &str, input: Value) -> Result<Value, Error> {
    match ctx.tools().call(tool, input).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(error.into()),
    }
}

pub fn no_hidden_fields(ctx: &Ctx, texts: &[(&str, Option<&str>)]) -> Result<(), Error> {
    let hidden: HashSet<String> = madops_base::shared::hidden_addresses::with_other_forms(ctx.visibility.hidden_fields.iter()).into_iter().map(|k| k.to_lowercase().replace('-', "_")).collect();
    if hidden.is_empty() {
        return Ok(());
    }
    for (path, value) in texts {
        let Some(value) = value else { continue };
        for f in merge_fields_in(value) {
            let first = f.split('|').next().unwrap_or_default();
            let key = madops_base::z::js_trim(first).split('.').next_back().unwrap_or_default().to_lowercase().replace('-', "_");
            if hidden.contains(&key) {
                return Err(invalid(*path, format!("Your Role hides the field {key}, so it cannot go in a merge field.")).into());
            }
        }
    }
    Ok(())
}

pub async fn sender_ok(ctx: &Ctx, from: &str, path: &str) -> Result<(), Error> {
    let domain = from.split('@').next_back().unwrap_or_default().to_lowercase();
    let got = read(ctx, DOMAINS_READ, json!({})).await?;
    let domains = got["domains"].as_array().cloned().unwrap_or_default();
    let Some(found) = domains.iter().find(|d| text(&d["domain"]).to_lowercase() == domain && d["deletedAt"].is_null()) else {
        return Err(invalid(path, format!("{domain} is not one of this Sub-account's sending domains; add it and verify it first.")).into());
    };
    if found["status"].as_str() != Some("verified") || found["canSend"].as_bool() != Some(true) {
        return Err(invalid(path, format!("{domain} is not verified yet, so it cannot send; finish its DNS records first.")).into());
    }
    Ok(())
}

async fn check_chosen(ctx: &Ctx, ids: &[String], path: &str, had: &HashSet<String>) -> Result<(), Error> {
    let fresh: Vec<_> = ids.iter().filter(|id| !had.contains(*id)).collect::<IndexSet<_>>().into_iter().cloned().collect();
    if fresh.is_empty() {
        return Ok(());
    }
    let place = place_of(&ctx.tenant)?;
    let found = find_records(db_of(ctx)?, &place, &fresh, false).await?;
    let contacts: Vec<String> = fresh.into_iter().filter(|id| found.get(id).is_some_and(|r| r.kind == "contact")).collect();
    let seen: HashSet<String> = seen_live_ids(ctx, &place, &contacts).await?.into_iter().collect();
    if let Some(at) = ids.iter().position(|id| !had.contains(id) && !seen.contains(id)) {
        return Err(invalid(format!("{path}.{at}"), format!("Not found: there is no Contact {} in this Sub-account.", ids[at])).into());
    }
    Ok(())
}

fn unique(items: &[String]) -> Vec<String> {
    items.iter().cloned().collect::<IndexSet<_>>().into_iter().collect()
}

async fn lists_of(ctx: &Ctx, ids: &[String], path: &str) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    for (i, id) in unique(ids).iter().enumerate() {
        match ctx.tools().call(LIST_READ, json!({ "id": id })).await? {
            CallResult::Ok { data, .. } => out.push(json!({ "id": id, "name": text(&data["name"]) })),
            CallResult::Err(error) => {
                return Err(if error.code == ErrorCode::NotFound {
                    ToolError::new(ErrorCode::NotFound, "Not found.").with_fields(vec![FieldProblem::new(format!("{path}.{i}"), "Not found.")]).into()
                } else {
                    error.into()
                });
            }
        }
    }
    Ok(out)
}

pub async fn audience_of(ctx: &Ctx, input: &Value, current: Option<&Value>) -> Result<Value, Error> {
    let had: HashSet<String> = current.map(chosen_in).unwrap_or_default().into_iter().collect();
    let contact_ids = str_list(&input["contactIds"]);
    let excluded_ids = str_list(&input["exclude"]["contactIds"]);
    check_chosen(ctx, &contact_ids, "audience.contactIds", &had).await?;
    check_chosen(ctx, &excluded_ids, "audience.exclude.contactIds", &had).await?;
    Ok(json!({
        "smartLists": lists_of(ctx, &str_list(&input["smartListIds"]), "audience.smartListIds").await?,
        "tags": unique(&str_list(&input["tags"])),
        "contactIds": unique(&contact_ids),
        "exclude": {
            "smartLists": lists_of(ctx, &str_list(&input["exclude"]["smartListIds"]), "audience.exclude.smartListIds").await?,
            "tags": unique(&str_list(&input["exclude"]["tags"])),
            "contactIds": unique(&excluded_ids),
        },
    }))
}

async fn preview_ids(ctx: &Ctx, selection: Value) -> Result<Vec<String>, Error> {
    let allow_empty = selection.get("ids").is_none();
    let got = read(ctx, PREVIEW, json!({ "kind": "contact", "selection": selection, "withIds": true, "allowEmpty": allow_empty })).await?;
    Ok(str_list(&got["recordIds"]))
}

async fn recipients_part(ctx: &Ctx, p: &Value, path: &str) -> Result<BTreeSet<String>, Error> {
    let mut out: BTreeSet<String> = BTreeSet::new();
    for list in p["smartLists"].as_array().cloned().unwrap_or_default() {
        if !ctx.tools().call(LIST_READ, json!({ "id": list["id"] })).await?.ok() {
            return Err(invalid(path, format!("The smart list \"{}\" no longer exists; choose another audience.", text(&list["name"]))).into());
        }
        out.extend(preview_ids(ctx, json!({ "smartListId": list["id"] })).await?);
    }
    for tag in p["tags"].as_array().cloned().unwrap_or_default() {
        out.extend(preview_ids(ctx, json!({ "filter": { "field": "tags", "op": "is", "value": tag } })).await?);
    }
    if p["contactIds"].as_array().is_some_and(|a| !a.is_empty()) {
        out.extend(preview_ids(ctx, json!({ "ids": p["contactIds"] })).await?);
    }
    Ok(out)
}

pub async fn recipients_of(ctx: &Ctx, audience: &Value) -> Result<Vec<String>, Error> {
    let included = recipients_part(ctx, audience, "audience").await?;
    let ex = &audience["exclude"];
    let size = |key: &str| ex[key].as_array().map_or(0, Vec::len);
    let excluded = if size("smartLists") + size("tags") + size("contactIds") == 0 { BTreeSet::new() } else { recipients_part(ctx, ex, "audience.exclude").await? };
    Ok(included.into_iter().filter(|id| !excluded.contains(id)).collect())
}

fn window_in(w: &Value) -> Value {
    if w.is_null() {
        return Value::Null;
    }
    let mut days: Vec<i64> = w["days"].as_array().map(|d| d.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
    days.sort();
    days.dedup();
    let mut out = w.clone();
    out["days"] = json!(days);
    out
}

async fn email_campaigns_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    no_hidden_fields(&ctx, &[("subject", input.get("subject").and_then(Value::as_str)), ("previewText", input.get("previewText").and_then(Value::as_str))])?;
    let template = read(&ctx, TEMPLATE_READ, json!({ "id": input["templateId"] })).await?;
    if let Some(from) = input.get("from").and_then(Value::as_str).filter(|f| !f.is_empty()) {
        sender_ok(&ctx, from, "from").await?;
    }
    if let Some(reply_to) = input.get("replyTo").and_then(Value::as_str).filter(|f| !f.is_empty()) {
        sender_ok(&ctx, reply_to, "replyTo").await?;
    }
    let audience = match input.get("audience") {
        None => {
            let mut a = empty_part();
            a["exclude"] = empty_part();
            a
        }
        Some(a) => audience_of(&ctx, a, None).await?,
    };
    let opt = |key: &str| input.get(key).cloned().unwrap_or(Value::Null);
    let content = json!({
        "templateId": template["id"],
        "templateName": text(&template["name"]),
        "subject": input.get("subject").and_then(Value::as_str).map_or_else(|| text(&template["subject"]), str::to_owned),
        "previewText": input.get("previewText").and_then(Value::as_str).unwrap_or_default(),
        "from": opt("from"),
        "fromName": opt("fromName"),
        "replyTo": opt("replyTo"),
        "audience": audience,
        "purpose": input.get("purpose").and_then(Value::as_str).unwrap_or("marketing"),
        "abTest": null,
        "sendWindow": window_in(&opt("sendWindow")),
        "recipientTimeZone": input.get("recipientTimeZone").and_then(Value::as_bool) == Some(true),
    });
    let row = insert_row(
        db,
        &place,
        &CAMPAIGN,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("type", json!("email")),
            ("name", input.get("name").cloned().unwrap_or_else(|| content["subject"].clone())),
            ("status", json!("draft")),
            ("scheduled_at", opt("scheduledAt")),
            ("content", content),
            ("tags", json!(unique(&str_list(&input["tags"])))),
            ("notes", json!(input.get("notes").and_then(Value::as_str).unwrap_or_default())),
            ("created_by", json!(principal_of(&ctx))),
        ]),
    )
    .await?;
    log_change(&ctx, &CAMPAIGN, None, &row);
    ctx.activity.event(BusinessEventInput::new("marketing.email-campaign.drafted", obj(vec![("campaignId", json!(id_of(&row)))])));
    email_out(&ctx, &row, None).await
}

fn second_of(value: &Value) -> Option<i64> {
    value.as_str().and_then(madops_base::js::date_parse).map(|ms| ms.div_euclid(1000))
}

async fn email_campaigns_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut before = live_campaign(db, &place, &text(&input["id"]), true, Some("email")).await?;
    let labels_only = input.as_object().is_none_or(|o| o.keys().all(|k| matches!(k.as_str(), "id" | "name" | "tags" | "notes")));
    if !labels_only {
        before = unsent_again(&ctx, db, &place, before).await?;
    }
    let sent = !jobs_of(&before).is_empty();
    let going = sent || !matches!(field(&before, "status").as_str(), Some("draft" | "scheduled" | "waiting-approval" | "failed"));
    if going && !labels_only {
        return Err(invalid("id", "This Campaign was sent or set to send; only its name, tags and notes can be changed now (cancel it, then send a copy).").into());
    }
    no_hidden_fields(&ctx, &[("subject", input.get("subject").and_then(Value::as_str)), ("previewText", input.get("previewText").and_then(Value::as_str))])?;
    let current = email_content_of(&before);
    let mut next = current.clone();
    if let Some(template_id) = input.get("templateId").filter(|t| **t != current["templateId"]) {
        let template = read(&ctx, TEMPLATE_READ, json!({ "id": template_id })).await?;
        next["templateId"] = template["id"].clone();
        next["templateName"] = json!(text(&template["name"]));
    }
    for key in ["subject", "previewText", "fromName", "purpose", "recipientTimeZone"] {
        if let Some(v) = input.get(key) {
            next[key] = v.clone();
        }
    }
    if let Some(from) = input.get("from") {
        if let Some(f) = from.as_str().filter(|f| Some(*f) != current["from"].as_str()) {
            sender_ok(&ctx, f, "from").await?;
        }
        next["from"] = from.clone();
    }
    if let Some(reply_to) = input.get("replyTo") {
        if let Some(f) = reply_to.as_str().filter(|f| Some(*f) != current["replyTo"].as_str()) {
            sender_ok(&ctx, f, "replyTo").await?;
        }
        next["replyTo"] = reply_to.clone();
    }
    if let Some(a) = input.get("audience") {
        let asked = audience_of(&ctx, a, Some(&current["audience"])).await?;
        next["audience"] = kept_audience(&ctx, asked, &current["audience"]).await?;
    }
    if let Some(w) = input.get("sendWindow") {
        next["sendWindow"] = window_in(w);
    }
    let content_changed = !same_stored(&next, &current);
    let mut values = if going {
        Map::new()
    } else {
        let mut v = obj(vec![("content", next)]);
        for (k, x) in reopened(&before, content_changed) {
            v.insert(k, x);
        }
        v
    };
    if let Some(name) = input.get("name") {
        values.insert("name".into(), name.clone());
    }
    if input.get("tags").is_some() {
        values.insert("tags".into(), json!(unique(&str_list(&input["tags"]))));
    }
    if let Some(notes) = input.get("notes") {
        values.insert("notes".into(), notes.clone());
    }
    if let Some(at) = input.get("scheduledAt") {
        values.insert("scheduled_at".into(), at.clone());
    }
    let (row, changed) = change_row(&ctx, db, &place, &CAMPAIGN, &before, &values, false).await?;
    if !changed {
        return Ok(kept(&ctx, email_out(&ctx, &row, None).await?));
    }
    if field(&before, "approval").as_str() == Some("approved") && field(&row, "approval").as_str() == Some("requested") {
        ask_again(&ctx, db, &place, &row, None).await?;
    }
    if field(&row, "status") != field(&before, "status") || second_of(field(&row, "scheduled_at")) != second_of(field(&before, "scheduled_at")) {
        watch_approval(db, &row, ctx.now()).await?;
    }
    email_out(&ctx, &row, None).await
}

async fn email_campaigns_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = live_campaign(db, &place, &text(&input["id"]), false, Some("email")).await?;
    let run = ab_run_of(db, &place, &id_of(&row)).await?;
    let mut out = email_out(&ctx, &row, run.as_ref()).await?;
    if let Some(status) = live_email_statuses(&ctx, db, &place, std::slice::from_ref(&row)).await?.get(&id_of(&row)) {
        out["status"] = json!(status);
    }
    out["sentTo"] = sent_to(&row);
    out["approvalRequest"] = approval_request_of(&ctx, db, &place, &id_of(&row)).await?;
    if !out["approvalRequest"].is_null()
        && let Ok((_, version)) = email_shown(&ctx, &row).await
    {
        out["contentVersion"] = json!(version);
    }
    Ok(out)
}

async fn contact_of(ctx: &Ctx, contact_id: &str) -> Result<Value, Error> {
    match ctx.tools().call(CONTACT_READ, json!({ "id": contact_id })).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(if error.code == ErrorCode::NotFound { not_found().into() } else { error.into() }),
    }
}

async fn email_campaigns_preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = live_campaign(db, &place, &text(&input["id"]), false, Some("email")).await?;
    let c = email_content_of(&row);
    let recipients = recipients_of(&ctx, &c["audience"]).await?.len();
    let preview_text = text(&c["previewText"]);
    let mut ask = obj(vec![("id", c["templateId"].clone())]);
    if !madops_base::z::js_trim(&preview_text).is_empty() {
        ask.insert("previewText".into(), json!(preview_text));
    }
    for key in ["contactId", "device", "mode"] {
        if let Some(v) = input.get(key) {
            ask.insert(key.into(), v.clone());
        }
    }
    let rendered = read(&ctx, TEMPLATE_RENDER, Value::Object(ask)).await?;
    let mut contact = match input.get("contactId").and_then(Value::as_str) {
        None => None,
        Some(id) => Some(contact_of(&ctx, id).await?),
    };
    let subject = text(&c["subject"]);
    let mut used = merge_fields_in(&subject);
    used.extend(merge_fields_in(&preview_text));
    let custom = custom_values_for(&ctx, &used).await?;
    let said = MergeWords::for_contact(db, &place, &used, contact.as_mut()).await?;
    let fill = |words: &str| {
        fill_merge_fields(
            words,
            &|f: &str, spot: &MergeSpot| custom(f, Some(spot)).or_else(|| contact.as_ref().and_then(|contact| contact_merge_text(Some(contact), f, Some(spot), said.as_ref()).flatten())),
            MergeSpot::default(),
        )
    };
    let mut spam_ask = obj(vec![("templateId", c["templateId"].clone()), ("subject", c["subject"].clone())]);
    if !c["from"].is_null() {
        spam_ask.insert("from".into(), c["from"].clone());
    }
    let spam = match ctx.tools().call(SPAM_CHECK, Value::Object(spam_ask)).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(_) => Value::Null,
    };
    Ok(json!({
        "subject": if subject.is_empty() { rendered["subject"].clone() } else { json!(fill(&subject)) },
        "previewText": fill(&preview_text),
        "html": rendered["html"],
        "text": rendered["text"],
        "recipients": recipients,
        "spam": spam,
    }))
}

async fn own_address(ctx: &Ctx) -> Result<String, Error> {
    let email = match acting_user(&ctx.tenant) {
        None => None,
        Some(me) => match ctx.tools().call(USER_READ, json!({ "id": me })).await? {
            CallResult::Ok { data, .. } => data.get("email").and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_owned),
            CallResult::Err(_) => None,
        },
    };
    email.ok_or_else(|| invalid("to", "Name the addresses the test goes to: this caller has no email address of its own.").into())
}

async fn email_campaigns_send_test(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = live_campaign(db_of(&ctx)?, &place_of(&ctx.tenant)?, &text(&input["id"]), false, Some("email")).await?;
    let c = email_content_of(&row);
    if text(&c["templateId"]).is_empty() {
        return Err(invalid("id", "Choose an Email template before sending a test.").into());
    }
    let (subject, preview_text) = (text(&c["subject"]), text(&c["previewText"]));
    no_hidden_fields(&ctx, &[("subject", Some(&subject)), ("previewText", Some(&preview_text))])?;
    let to = match input.get("to") {
        Some(to) => str_list(to),
        None => vec![own_address(&ctx).await?],
    };
    let mut ask = obj(vec![("id", c["templateId"].clone()), ("to", json!(unique(&to)))]);
    if let Some(contact) = input.get("contactId") {
        ask.insert("contactId".into(), contact.clone());
    }
    if !madops_base::z::js_trim(&subject).is_empty() {
        ask.insert("subject".into(), json!(subject));
    }
    if !madops_base::z::js_trim(&preview_text).is_empty() {
        ask.insert("previewText".into(), json!(preview_text));
    }
    for key in ["from", "fromName", "replyTo"] {
        if !c[key].is_null() {
            ask.insert(key.into(), c[key].clone());
        }
    }
    let sent = read(&ctx, SEND_TEST, Value::Object(ask)).await?;
    let emails: Vec<Value> = sent["emails"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|e| {
            let to = match &e["to"] {
                Value::Array(list) => json!(list.iter().map(text).collect::<Vec<_>>().join(", ")),
                other => other.clone(),
            };
            json!({ "id": e["id"], "to": to, "status": e["status"] })
        })
        .collect();
    Ok(json!({ "emails": emails }))
}

pub fn email_campaign_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "email-campaigns.create",
            title: "Create an email Campaign",
            description: "Creates a draft email Campaign from an Email template: its subject and preview text (merge fields with fallbacks), a sender and an optional reply-to on a verified domain, an audience of smart lists, tags and chosen Contacts with exclusions, and a Purpose (marketing by default). It sits on the campaign calendar. A merge field your Role hides is refused. email-campaigns.preview renders it for a Contact and counts its recipients.",
            input: z::object([("templateId", ID.clone()), ("name", z::string().trim().max(200).optional()), ("subject", z::string().trim().max(998).optional().describe("The subject; the template's when absent. Merge fields take fallbacks: {{contact.first_name|there}}.")), ("previewText", z::string().max(500).optional()), ("from", z::email().max(320).nullable().optional().describe("A sender address on a verified domain; the Sub-account's default sender when absent.")), ("fromName", z::string().trim().max(200).nullable().optional()), ("replyTo", z::email().max(320).nullable().optional().describe("Where replies go: an address on a verified sending domain; null or absent: the tracked reply address, so replies come back to Conversations.")), ("audience", z::object([("smartListIds", z::array(ID.clone()).max(50).optional()), ("tags", z::array(z::string().trim().min(1).max(100)).max(50).optional()), ("contactIds", z::array(ID.clone()).max(10000).optional()), ("exclude", z::object([("smartListIds", z::array(ID.clone()).max(50).optional()), ("tags", z::array(z::string().trim().min(1).max(100)).max(50).optional()), ("contactIds", z::array(ID.clone()).max(10000).optional())]).optional())]).optional()), ("purpose", z::union(vec![z::literal(json!("marketing")), z::string().regex("^informational:[a-z0-9-]+$", None)]).optional().describe("marketing (the default), or a named informational category.")), ("tags", z::array(z::string().trim().min(1).max(100)).max(50).optional()), ("notes", z::string().max(10000).optional()), ("scheduledAt", instant().nullable().optional().describe("The time it is planned for, while it is a draft; email-campaigns.schedule sets it to go.")), ("sendWindow", z::object([("days", z::array(z::number().int().gte(0).lte(6)).min(1).max(7).describe("The weekdays it may send on: 0 Sunday to 6 Saturday; Monday to Friday is [1, 2, 3, 4, 5].")), ("from", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time of day written HH:MM, such as 09:00.")).describe("When sending may start each of those days, such as 09:00.")), ("to", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time of day written HH:MM, such as 09:00.")).describe("When sending stops each of those days, such as 17:00."))]).refine_with(|v: Option<&Value>| v.is_none_or(|w| text(&w["from"]) < text(&w["to"])), RefineParams { message: Some("The window ends after it starts, on the same day.".into()), path: vec![PathItem::Key("to".into())], abort: false, params: None }).nullable().optional().describe("Send only on these weekdays and hours, in the Sub-account's time zone (each recipient's with recipientTimeZone); batches due outside wait for the next opening. null: any time.")), ("recipientTimeZone", z::boolean().optional().describe("A scheduled send goes at the same local time in each recipient's time zone (the Contact's, else the Sub-account's); Send now goes at once."))]),
            output: z::object([("id", ID.clone()), ("type", z::literal(json!("email"))), ("name", z::string()), ("status", campaign_status()), ("scheduledAt", instant().nullable()), ("templateId", ID.clone()), ("templateName", z::string()), ("subject", z::string()), ("previewText", z::string()), ("from", z::string().nullable()), ("fromName", z::string().nullable()), ("replyTo", z::string().nullable().describe("Where replies go: an address on a verified sending domain; null: the tracked reply address, so replies come back to Conversations.")), ("audience", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone())), ("exclude", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone()))]))])), ("purpose", z::string()), ("abTest", z::object([("variant", z::object([("subject", z::string().nullable()), ("previewText", z::string().nullable()), ("templateId", ID.clone().nullable()), ("templateName", z::string().nullable())]).describe("The second version: what differs from the first (null: as the first).")), ("testPercent", z::number().int().describe("The share of the recipients the test goes to, split evenly between the two versions.")), ("waitHours", z::number().int()), ("judgeBy", z::enumeration(&["opens", "clicks", "replies"])), ("status", z::enumeration(&["draft", "testing", "decided", "cancelled", "failed"]).describe("draft until sent; testing until the wait ends; decided once the winner went to the rest.")), ("winner", z::enumeration(&["a", "b"]).nullable()), ("decideAt", instant().nullable()), ("decidedAt", instant().nullable())]).nullable().describe("Its A/B test, or null for none.")), ("sendWindow", z::object([("days", z::array(z::number().int())), ("from", z::string()), ("to", z::string())]).nullable().describe("The weekdays (0 Sunday to 6 Saturday) and hours it sends in, in the Sub-account's time zone (each recipient's with recipientTimeZone); null: any time.")), ("recipientTimeZone", z::boolean().describe("A scheduled send goes at the same local time in each recipient's time zone (the Contact's, else the Sub-account's).")), ("tags", z::array(z::string())), ("notes", z::string()), ("approval", approval_state()), ("approvalComment", z::string().nullable()), ("contentVersion", z::number().int()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["campaigns"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "templateId": EXAMPLE_ID, "subject": "Spring news, {{contact.first_name|there}}", "audience": { "tags": ["newsletter"] } })],
            includes: vec!["email-templates.get", "email-domains.list", "records.smart-lists.get"],
            handler: handler(email_campaigns_create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.update",
            title: "Change an email Campaign",
            description: "Changes an email Campaign that has not gone: its template, subject, preview text, sender, reply-to, audience, Purpose, send window, recipients' time zones, name, tags, notes or planned time; one sent or sending takes only a new name, tags or notes. A change to what goes out after approval asks for approval again. A merge field your Role hides is refused and nothing changes. Logged and undone.",
            input: z::object([("id", ID.clone()), ("templateId", ID.clone().optional()), ("name", z::string().trim().max(200).optional()), ("subject", z::string().trim().max(998).optional().describe("The subject; the template's when absent. Merge fields take fallbacks: {{contact.first_name|there}}.")), ("previewText", z::string().max(500).optional()), ("from", z::email().max(320).nullable().optional().describe("A sender address on a verified domain; the Sub-account's default sender when absent.")), ("fromName", z::string().trim().max(200).nullable().optional()), ("replyTo", z::email().max(320).nullable().optional().describe("Where replies go: an address on a verified sending domain; null or absent: the tracked reply address, so replies come back to Conversations.")), ("audience", z::object([("smartListIds", z::array(ID.clone()).max(50).optional()), ("tags", z::array(z::string().trim().min(1).max(100)).max(50).optional()), ("contactIds", z::array(ID.clone()).max(10000).optional()), ("exclude", z::object([("smartListIds", z::array(ID.clone()).max(50).optional()), ("tags", z::array(z::string().trim().min(1).max(100)).max(50).optional()), ("contactIds", z::array(ID.clone()).max(10000).optional())]).optional())]).optional()), ("purpose", z::union(vec![z::literal(json!("marketing")), z::string().regex("^informational:[a-z0-9-]+$", None)]).optional().describe("marketing (the default), or a named informational category.")), ("tags", z::array(z::string().trim().min(1).max(100)).max(50).optional()), ("notes", z::string().max(10000).optional()), ("scheduledAt", instant().nullable().optional().describe("The time it is planned for, while it is a draft; email-campaigns.schedule sets it to go.")), ("sendWindow", z::object([("days", z::array(z::number().int().gte(0).lte(6)).min(1).max(7).describe("The weekdays it may send on: 0 Sunday to 6 Saturday; Monday to Friday is [1, 2, 3, 4, 5].")), ("from", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time of day written HH:MM, such as 09:00.")).describe("When sending may start each of those days, such as 09:00.")), ("to", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time of day written HH:MM, such as 09:00.")).describe("When sending stops each of those days, such as 17:00."))]).refine_with(|v: Option<&Value>| v.is_none_or(|w| text(&w["from"]) < text(&w["to"])), RefineParams { message: Some("The window ends after it starts, on the same day.".into()), path: vec![PathItem::Key("to".into())], abort: false, params: None }).nullable().optional().describe("Send only on these weekdays and hours, in the Sub-account's time zone (each recipient's with recipientTimeZone); batches due outside wait for the next opening. null: any time.")), ("recipientTimeZone", z::boolean().optional().describe("A scheduled send goes at the same local time in each recipient's time zone (the Contact's, else the Sub-account's); Send now goes at once."))]),
            output: z::object([("id", ID.clone()), ("type", z::literal(json!("email"))), ("name", z::string()), ("status", campaign_status()), ("scheduledAt", instant().nullable()), ("templateId", ID.clone()), ("templateName", z::string()), ("subject", z::string()), ("previewText", z::string()), ("from", z::string().nullable()), ("fromName", z::string().nullable()), ("replyTo", z::string().nullable().describe("Where replies go: an address on a verified sending domain; null: the tracked reply address, so replies come back to Conversations.")), ("audience", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone())), ("exclude", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone()))]))])), ("purpose", z::string()), ("abTest", z::object([("variant", z::object([("subject", z::string().nullable()), ("previewText", z::string().nullable()), ("templateId", ID.clone().nullable()), ("templateName", z::string().nullable())]).describe("The second version: what differs from the first (null: as the first).")), ("testPercent", z::number().int().describe("The share of the recipients the test goes to, split evenly between the two versions.")), ("waitHours", z::number().int()), ("judgeBy", z::enumeration(&["opens", "clicks", "replies"])), ("status", z::enumeration(&["draft", "testing", "decided", "cancelled", "failed"]).describe("draft until sent; testing until the wait ends; decided once the winner went to the rest.")), ("winner", z::enumeration(&["a", "b"]).nullable()), ("decideAt", instant().nullable()), ("decidedAt", instant().nullable())]).nullable().describe("Its A/B test, or null for none.")), ("sendWindow", z::object([("days", z::array(z::number().int())), ("from", z::string()), ("to", z::string())]).nullable().describe("The weekdays (0 Sunday to 6 Saturday) and hours it sends in, in the Sub-account's time zone (each recipient's with recipientTimeZone); null: any time.")), ("recipientTimeZone", z::boolean().describe("A scheduled send goes at the same local time in each recipient's time zone (the Contact's, else the Sub-account's).")), ("tags", z::array(z::string())), ("notes", z::string()), ("approval", approval_state()), ("approvalComment", z::string().nullable()), ("contentVersion", z::number().int()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["campaigns", "campaign_approvals"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "subject": "Our spring news" })],
            includes: vec!["email-templates.get", "email-templates.render", "email-domains.list", "records.smart-lists.get", "records.bulk.status"],
            handler: handler(email_campaigns_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.get",
            title: "Read an email Campaign",
            description: "One email Campaign: its template, subject, preview text, sender, audience, Purpose, status (sent once its first send ended, failed when that reached nobody: change it and send it again), how many that send reached (sentTo) and approval, with its open approval request (who may approve it) or else the last one decided.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("type", z::literal(json!("email"))), ("name", z::string()), ("status", campaign_status()), ("scheduledAt", instant().nullable()), ("templateId", ID.clone()), ("templateName", z::string()), ("subject", z::string()), ("previewText", z::string()), ("from", z::string().nullable()), ("fromName", z::string().nullable()), ("replyTo", z::string().nullable().describe("Where replies go: an address on a verified sending domain; null: the tracked reply address, so replies come back to Conversations.")), ("audience", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone())), ("exclude", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone()))]))])), ("purpose", z::string()), ("abTest", z::object([("variant", z::object([("subject", z::string().nullable()), ("previewText", z::string().nullable()), ("templateId", ID.clone().nullable()), ("templateName", z::string().nullable())]).describe("The second version: what differs from the first (null: as the first).")), ("testPercent", z::number().int().describe("The share of the recipients the test goes to, split evenly between the two versions.")), ("waitHours", z::number().int()), ("judgeBy", z::enumeration(&["opens", "clicks", "replies"])), ("status", z::enumeration(&["draft", "testing", "decided", "cancelled", "failed"]).describe("draft until sent; testing until the wait ends; decided once the winner went to the rest.")), ("winner", z::enumeration(&["a", "b"]).nullable()), ("decideAt", instant().nullable()), ("decidedAt", instant().nullable())]).nullable().describe("Its A/B test, or null for none.")), ("sendWindow", z::object([("days", z::array(z::number().int())), ("from", z::string()), ("to", z::string())]).nullable().describe("The weekdays (0 Sunday to 6 Saturday) and hours it sends in, in the Sub-account's time zone (each recipient's with recipientTimeZone); null: any time.")), ("recipientTimeZone", z::boolean().describe("A scheduled send goes at the same local time in each recipient's time zone (the Contact's, else the Sub-account's).")), ("tags", z::array(z::string())), ("notes", z::string()), ("approval", approval_state()), ("approvalComment", z::string().nullable()), ("contentVersion", z::number().int()), ("createdAt", instant()), ("updatedAt", instant()), ("sentTo", sent_to_schema()), ("approvalRequest", approval_request())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["records.bulk.status", "email-templates.render"],
            handler: handler(email_campaigns_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.preview",
            title: "Preview an email Campaign",
            description: "Renders an email Campaign for a Contact (its subject and preview text with their merge fields filled, fallbacks where a value is missing, and the template's body), counts the recipients its audience reaches now, and gives the spam check's findings, which never stop it. An audience naming a smart list deleted since is refused, naming it, with no count.",
            input: z::object([("id", ID.clone()), ("contactId", ID.clone().optional()), ("device", z::enumeration(&["desktop", "mobile"]).optional()), ("mode", z::enumeration(&["light", "dark"]).optional())]),
            output: z::object([("subject", z::string()), ("previewText", z::string()), ("html", z::string()), ("text", z::string()), ("recipients", z::number().int()), ("spam", z::object([("score", z::number()), ("warnings", z::array(z::loose_object([("message", z::string())])))]).nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["email-templates.render", "records.bulk.preview", "records.smart-lists.get", "contacts.get", "email.spam-check", "custom-values.list", "phone-numbers.list"],
            handler: handler(email_campaigns_preview),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "email-campaigns.send-test",
            title: "Send a test of an email Campaign",
            description: "Sends an email Campaign as a test to up to 5 addresses (your own when none are given): its template with its subject, preview text, sender, sender name and reply-to, filled as a chosen Contact would get it (contactId; fallbacks without one), marked [Test]. Unless a person sends it by hand, each address must be a User's. Tests go through Email's test path, so they never count in the Campaign's results, statistics or workflow events, and the Campaign stays as it is.",
            input: z::object([("id", ID.clone()), ("to", z::array(z::email().max(320)).min(1).max(5).optional()), ("contactId", ID.clone().optional())]),
            output: z::object([("emails", z::array(z::object([("id", ID.clone()), ("to", z::string()), ("status", z::string())])))]),
            tables: vec!["email_messages"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A test email that went cannot be taken back."),
            permission: Permission { module: "marketing", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "to": ["owner-of-harbor@harbor.example"] })],
            includes: vec!["email-templates.send-test", "users.get"],
            spends: Some(Spends {
                estimate: Arc::new(|input: &Value, _| {
                    let n = input.get("to").and_then(Value::as_array).map_or(1, Vec::len);
                    CostEstimate { amount_micros: 100 * n as i64, currency: "USD".into(), description: format!("A test email to {n} address{}", if n == 1 { "" } else { "es" }) }
                }),
                reserve: None,
                when_refused: None,
                named: None,
            }),
            handler: handler(email_campaigns_send_test),
            ..Tool::default()
        }),
    ]
}

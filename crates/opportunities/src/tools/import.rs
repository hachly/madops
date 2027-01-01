// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode};
use madops_base::ids::new_id;
use madops_base::js::{js_keys, node_base64};
use madops_base::json::{JsonObject, iso_ms, stringify};
use madops_base::record::attachments::{FileOwner, FilePut};
use madops_base::record::imports::{ImportTable, RejectedFile, RejectedRow, add_rejected_file, first_import_batch, import_file_owner, import_table};
use madops_base::record::{
    CellReader, ContactValueKind, EXAMPLE_ID, FollowTally, ID, NamedContact, Place, RoomKind, acting_user, apply_values, db_of, ensure_tags, find_records, follow_summaries, heard_names, invalid, listed_tags, lock_contact_values,
    lock_owner_change, lock_records, lock_room, not_found, one, phone_country, place_money_text, place_of, place_today, record_tool, require_right, rows, sees_record, state_of, tag_names, text,
    uncut_tags, user_in_sub_account,
};
use madops_base::shared::email::normalise_email;
use madops_base::shared::js;
use madops_base::shared::person_name::{person_named, split_name};
use madops_base::shared::phone::normalise_phone;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::deps::Deps;
use crate::opportunity::{Extras, add_opportunity, checked_lost_reason, fields_for, followers_added, hold_linked, log_new_tag, moved, refuse_second_open, save_opportunity, status_event};
use crate::schemas::{import_job, local_date, source};
use crate::store::{
    MODULE, PipelineRow, StageRow, Typed, admin_here, hold_pipelines, load_pipelines, lock_contacts_open, named_for, open_for, sees_pipeline, settings_of, visible_opportunity,
    visible_pipeline,
};

pub const IMPORT_OWNER: &str = "opportunity-import";
pub const IMPORT_START: &str = "opportunities.import.start";
pub const IMPORT_STEP: &str = "opportunities.import.run";
pub const IMPORT_BATCH: i64 = 100;
const BACKGROUND: bool = true;

const TARGETS: [&str; 18] = [
    "name",
    "pipeline",
    "stage",
    "status",
    "lostReason",
    "value",
    "currency",
    "expectedCloseDate",
    "closedOn",
    "source",
    "tags",
    "ownerEmail",
    "followerEmails",
    "email",
    "phone",
    "firstName",
    "lastName",
    "fullName",
];
const STATUSES: [&str; 4] = ["open", "won", "lost", "abandoned"];
const JOB_COLUMNS: &str = "id, status, rows, added, updated, rejected, contacts_added, rejected_file_id";

static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^(?i)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("uuid pattern"));
static DAY: LazyLock<Regex> = LazyLock::new(|| Regex::new("^([0-9]{4}-[0-9]{2}-[0-9]{2})(?:[T ].*)?$").expect("day pattern"));

pub fn import_owner() -> Arc<dyn FileOwner> {
    import_file_owner("opportunity_imports")
}

struct Job {
    id: String,
    status: String,
    rows: i64,
    added: i64,
    updated: i64,
    rejected: i64,
    contacts_added: i64,
    rejected_file_id: Option<String>,
}

impl Job {
    fn of(row: &Row) -> Job {
        Job {
            id: row.string("id"),
            status: row.string("status"),
            rows: row.i64("rows").unwrap_or(0),
            added: row.i64("added").unwrap_or(0),
            updated: row.i64("updated").unwrap_or(0),
            rejected: row.i64("rejected").unwrap_or(0),
            contacts_added: row.i64("contacts_added").unwrap_or(0),
            rejected_file_id: row.str("rejected_file_id"),
        }
    }

    fn out(&self, results: Option<Value>) -> Value {
        let mut out = json!({
            "id": self.id,
            "status": self.status,
            "rows": self.rows,
            "added": self.added,
            "updated": self.updated,
            "rejected": self.rejected,
            "contactsAdded": self.contacts_added,
            "rejectedFileId": self.rejected_file_id,
        });
        if let Some(results) = results {
            out["results"] = results;
        }
        out
    }
}

struct Step {
    job: Job,
    pipeline_id: String,
    file_name: String,
    content: Option<Vec<u8>>,
    sliced: bool,
    mapping: Option<Map<String, Value>>,
    next_row: i64,
    told: Vec<String>,
    tally: Value,
}

#[derive(Default)]
struct Progress {
    results: Vec<Value>,
    contacts_added: i64,
    told: HashSet<String>,
    tally: FollowTally,
}

struct Plan<'a> {
    header: &'a [String],
    lines: &'a [Vec<String>],
    mapping: &'a Map<String, Value>,
    pipeline_id: &'a str,
    import_id: &'a str,
    file: Option<&'a [u8]>,
}

fn tally_row(tally: &FollowTally) -> Value {
    Value::Array(tally.iter().map(|(user, kinds)| json!([user, kinds.iter().map(|(k, n)| json!([k, n])).collect::<Vec<_>>()])).collect())
}

fn tally_of(row: &Value) -> FollowTally {
    row.as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let user = entry.get(0)?.as_str()?.to_owned();
            let kinds = entry.get(1)?.as_array()?.iter().filter_map(|k| Some((k.get(0)?.as_str()?.to_owned(), k.get(1)?.as_i64()?))).collect();
            Some((user, kinds))
        })
        .collect()
}

fn result(row: i64, outcome: &str, opportunity_id: Option<&str>, contact_id: Option<&str>, reason: Option<&str>) -> Value {
    json!({ "row": row, "outcome": outcome, "opportunityId": opportunity_id, "contactId": contact_id, "reason": reason })
}

fn listed(text: Option<&str>, uncut: &[String]) -> Vec<String> {
    let text = text.unwrap_or_default();
    listed_tags(text, uncut, &[if text.contains(';') { ';' } else { ',' }])
}

fn date_of(cells: &CellReader, text: &str) -> Option<String> {
    let day = DAY.captures(text).and_then(|c| c.get(1)).map_or(text, |m| m.as_str());
    local_date().parse(&json!(cells.date(day).ok()?)).ok().and_then(|v| v.as_str().map(str::to_owned))
}

fn passes(error: &Error, codes: &[ErrorCode]) -> Option<String> {
    match error {
        Error::Tool(t) if !codes.contains(&t.code) => Some(t.message.clone()),
        _ => None,
    }
}

fn stays_open(status: Option<&str>, stage: Option<&str>, stages: &[StageRow]) -> bool {
    match status {
        Some(status) => !STATUSES[1..].contains(&js::to_lower(status).as_str()),
        None => !stage.is_some_and(|name| stages.iter().any(|s| s.won && js::to_lower(&s.name) == js::to_lower(name))),
    }
}

async fn earlier_rows(db: &Db, place: &Place, import_id: &str) -> Result<HashMap<String, i64>, Error> {
    let found = rows(
        db,
        "SELECT r ->> 'opportunityId' AS id, min((r ->> 'row')::bigint) AS row FROM opportunity_imports, jsonb_array_elements(results) r
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND r ->> 'opportunityId' IS NOT NULL GROUP BY 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(import_id)],
    )
    .await?;
    Ok(found.iter().filter_map(|r| Some((r.string("id"), r.i64("row")?))).collect())
}

async fn kept_file(db: &Db, place: &Place, import_id: &str) -> Result<Vec<u8>, Error> {
    let found = one(
        db,
        "SELECT content FROM opportunity_imports WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(import_id)],
    )
    .await?;
    let content: Option<Vec<u8>> = found.map(|row| row.get("content")).transpose().map_err(Error::Db)?.flatten();
    Ok(content.unwrap_or_default())
}

async fn import_rows(ctx: &Ctx, plan: Plan<'_>, from: i64, progress: &mut Progress) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (every_def, hidden) = fields_for(ctx, db, &place).await?;
    let defs: Vec<_> = every_def.iter().filter(|d| d.deleted_at.is_none()).cloned().collect();
    let mut columns: Vec<(String, Vec<usize>)> = Vec::new();
    for column in js_keys(plan.mapping) {
        let Some(target) = plan.mapping.get(column).and_then(Value::as_str) else { continue };
        let Some(index) = plan.header.iter().position(|h| h == column) else { continue };
        match columns.iter_mut().find(|(t, _)| t == target) {
            Some((_, indexes)) => indexes.push(index),
            None => columns.push((target.to_owned(), vec![index])),
        }
    }
    let has = |target: &str| columns.iter().any(|(t, _)| t == target);
    let at = |line: &[String], target: &str| -> Option<String> {
        for index in columns.iter().find(|(t, _)| t == target).map(|(_, i)| i.as_slice()).unwrap_or(&[]) {
            let value = js::trim(line.get(*index).map_or("", String::as_str));
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
        None
    };
    let mut editing: Option<bool> = None;

    let country = if has("phone") { Some(phone_country(db, &place).await?) } else { None };
    let email_at = |line: &[String]| at(line, "email").map(|raw| normalise_email(&raw).unwrap_or_else(|| js::to_lower(&raw)));
    let phone_at = |line: &[String]| at(line, "phone").map(|raw| normalise_phone(&raw, country.as_deref()).unwrap_or(raw));
    let inputs: Vec<(&Vec<String>, Option<String>, Option<String>)> = plan.lines.iter().map(|line| (line, email_at(line), phone_at(line))).collect();
    let mut emails: Vec<String> = Vec::new();
    let mut phones: Vec<String> = Vec::new();
    for (_, email, phone) in &inputs {
        if let Some(e) = email {
            if !emails.contains(e) {
                emails.push(e.clone());
            }
        }
        if let Some(p) = phone {
            if !phones.contains(p) {
                phones.push(p.clone());
            }
        }
    }
    let mut values: Vec<(ContactValueKind, String)> = emails.iter().map(|v| (ContactValueKind::Email, v.clone())).collect();
    values.extend(phones.iter().map(|v| (ContactValueKind::Phone, v.clone())));
    lock_contact_values(db, &place, &values).await?;
    let mut email_holder: HashMap<String, String> = HashMap::new();
    let mut phone_holders: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let mut conditions: Vec<Value> = Vec::new();
    if !emails.is_empty() {
        conditions.push(json!({ "field": "email", "op": "is", "value": emails }));
    }
    if !phones.is_empty() {
        conditions.push(json!({ "field": "phone", "op": "is", "value": phones }));
    }
    if !conditions.is_empty() {
        let mut cursor: Option<String> = None;
        loop {
            let limit = if emails.len() == 1 && phones.is_empty() { 1 } else { 500 };
            let mut input = json!({ "filter": { "any": conditions }, "limit": limit, "count": false, "sort": [{ "field": "createdAt", "direction": "asc" }] });
            if let Some(c) = &cursor {
                input["cursor"] = json!(c);
            }
            let page = crate::nested::call_tool(ctx, "contacts.list", input, None).await?;
            let listed = page.get("contacts").and_then(Value::as_array).cloned().unwrap_or_default();
            let part = |c: &Value, key: &str| c.get(key).and_then(Value::as_str).map(str::to_owned);
            let on_file: Vec<NamedContact> = listed.iter().map(|c| (part(c, "id").unwrap_or_default(), part(c, "firstName"), part(c, "lastName"))).collect();
            let heard = heard_names(db, &place, &on_file).await?;
            for c in &listed {
                let id = c.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                let listed_values = |one: &str, many: &str| -> Vec<String> {
                    let mut out: Vec<String> = c.get(one).and_then(Value::as_str).map(str::to_owned).into_iter().collect();
                    out.extend(c.get(many).and_then(Value::as_array).into_iter().flatten().filter_map(|e| e.get("value").and_then(Value::as_str)).map(str::to_owned));
                    out
                };
                for v in listed_values("email", "emails") {
                    if !v.is_empty() {
                        email_holder.entry(js::to_lower(&v)).or_insert_with(|| id.clone());
                    }
                }
                let name = ["firstName", "lastName"].iter().filter(|_| !heard.contains(&id)).filter_map(|k| c.get(*k).and_then(Value::as_str)).collect::<Vec<_>>().join(" ");
                for v in listed_values("phone", "phones").into_iter().collect::<HashSet<_>>() {
                    phone_holders.entry(v).or_default().push((id.clone(), name.clone()));
                }
            }
            if phones.is_empty() && emails.iter().all(|v| email_holder.contains_key(v)) {
                break;
            }
            cursor = page.get("cursor").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
    }

    let name_of = |line: &[String]| {
        let whole = at(line, "fullName").map(|whole| split_name(&whole)).unwrap_or_default();
        (at(line, "firstName").or(whole.first_name), at(line, "lastName").or(whole.last_name))
    };
    let person_of = |line: &[String]| <[_; 2]>::from(name_of(line)).into_iter().flatten().collect::<Vec<_>>().join(" ");
    let contact_for = |email_holder: &HashMap<String, String>, phone_holders: &HashMap<String, Vec<(String, String)>>, line: &[String], email: &Option<String>, phone: &Option<String>| {
        email.as_ref().and_then(|e| email_holder.get(e)).or_else(|| phone.as_ref().and_then(|p| phone_holders.get(p)).and_then(|held| person_named(&person_of(line), held))).cloned()
    };
    let needs_contact = inputs.iter().any(|(line, email, phone)| (email.is_some() || phone.is_some()) && contact_for(&email_holder, &phone_holders, line, email, phone).is_none());
    if needs_contact {
        lock_room(db, &place.sub_account_id, RoomKind::Contact).await?;
    }

    let admin = admin_here(ctx, &place).await?;
    let visible = || async {
        Ok::<_, Error>(load_pipelines(db, &place, None, false).await?.into_iter().filter(|p| p.state.deleted_at.is_none() && sees_pipeline(p, &ctx.visibility, admin)).collect::<Vec<_>>())
    };
    let pipeline_of = |list: &[PipelineRow], line: &[String]| -> Option<PipelineRow> {
        match at(line, "pipeline") {
            None => list.iter().find(|x| x.id == plan.pipeline_id).cloned(),
            Some(text) => {
                let lower = js::to_lower(&text);
                list.iter().find(|x| x.id == lower).or_else(|| list.iter().find(|x| js::to_lower(&x.state.name) == lower)).cloned()
            }
        }
    };
    let seen = visible().await?;
    let mut held: Vec<String> = vec![plan.pipeline_id.to_owned()];
    held.extend(plan.lines.iter().filter_map(|line| pipeline_of(&seen, line).map(|p| p.id)));
    hold_pipelines(db, &place, &held).await?;
    if from == 0 {
        visible_pipeline(ctx, &place, plan.pipeline_id, false, false).await?;
    }
    let pipelines = visible().await?;
    let users = if has("ownerEmail") || has("followerEmails") {
        rows(db, "SELECT id, lower(email) AS email FROM users WHERE account_id = $1 AND deactivated_at IS NULL", &[text(&place.account_id)]).await?
    } else {
        Vec::new()
    };
    let by_email: HashMap<String, String> = users.iter().rev().map(|u| (u.string("email"), u.string("id"))).collect();
    let user_ids: HashSet<String> = users.iter().map(|u| u.string("id")).collect();
    let mut working: HashMap<String, bool> = HashMap::new();
    let mut whole: Option<(HashMap<String, i64>, HashMap<String, Vec<(i64, Vec<String>)>>)> = None;
    let settings = settings_of(db, &place).await?;
    let currency = settings.currency.clone();
    let several_open = settings.several_open;
    let today = place_today(db, &place, ctx.now()).await?;
    let cells = CellReader::load(db, &place, None).await?;
    let uncut = uncut_tags(db, &place).await?;
    let money = if has("value") { Some(place_money_text(db, &place, Some(&currency)).await?) } else { None };

    for (offset, (line, email, phone)) in inputs.iter().enumerate() {
        let i = from + offset as i64;
        let line: &[String] = line.as_slice();
        let row_number = i + 1;
        let reject = |reason: &str, contact_id: Option<&str>| result(row_number, "rejected", None, contact_id, Some(reason));
        let pipeline_text = at(line, "pipeline");
        let Some(p) = pipeline_of(&pipelines, line) else {
            progress.results.push(reject(
                &match &pipeline_text {
                    None => "The import's pipeline is no longer there to import into.".to_owned(),
                    Some(t) => format!("There is no pipeline \"{t}\" to import into; one in the trash takes no rows."),
                },
                None,
            ));
            continue;
        };
        let stage_text = at(line, "stage");
        let stage = match &stage_text {
            None => p.state.stages.first(),
            Some(t) => {
                let lower = js::to_lower(t);
                p.state.stages.iter().find(|s| js::to_lower(&s.name) == lower)
            }
        };
        let Some(stage) = stage.cloned() else {
            progress.results.push(reject(&format!("There is no stage \"{}\" in \"{}\".", stage_text.unwrap_or_default(), p.state.name), None));
            continue;
        };
        let status_text = at(line, "status").map(|s| js::to_lower(&s));
        let wanted = status_text.clone().unwrap_or_else(|| "open".to_owned());
        let Some(status) = STATUSES.iter().find(|s| **s == wanted).map(|s| (*s).to_owned()) else {
            progress.results.push(reject(&format!("\"{}\" is not a status; use open, won, lost or abandoned.", status_text.unwrap_or_default()), None));
            continue;
        };
        if let Some(currency_text) = at(line, "currency") {
            if currency_text.to_uppercase() != currency {
                progress.results.push(reject(&format!("This row is in {currency_text}, and values here are in the Sub-account's currency, {currency}."), None));
                continue;
            }
        }
        let value_text = at(line, "value");
        let read = match (&value_text, &money) {
            (Some(t), Some(m)) => m.read(t).map_err(|e| e.message),
            _ => Ok(0),
        };
        let amount_micros = match read {
            Err(problem) => {
                progress.results.push(reject(&problem, None));
                continue;
            }
            Ok(m) => m,
        };
        if amount_micros < 0 {
            progress.results.push(reject(&format!("\"{}\" is below zero, and a value is 0 or more.", value_text.unwrap_or_default()), None));
            continue;
        }
        let mut expected_close_date: Option<String> = None;
        let mut closed_on_date: Option<String> = None;
        let mut bad_date: Option<String> = None;
        for target in ["expectedCloseDate", "closedOn"] {
            let Some(text) = at(line, target) else { continue };
            let parsed = date_of(&cells, &text);
            if parsed.is_none() {
                bad_date = Some(format!("\"{text}\" is not a date; write it as YYYY-MM-DD, such as 2027-03-31."));
            }
            if target == "expectedCloseDate" {
                expected_close_date = parsed;
            } else {
                closed_on_date = parsed;
            }
        }
        if let Some(bad) = bad_date {
            progress.results.push(reject(&bad, None));
            continue;
        }
        let source_value = match at(line, "source") {
            None => None,
            Some(t) => match source().parse(&json!(t)) {
                Ok(v) => Some(v.as_str().unwrap_or("").to_owned()),
                Err(_) => {
                    progress.results.push(reject("The source is longer than 300 characters.", None));
                    continue;
                }
            },
        };
        let mut staff = async |text: &str| -> Result<Option<String>, Error> {
            let lower = js::to_lower(text);
            let id = if UUID.is_match(text) { user_ids.contains(&lower).then_some(lower) } else { by_email.get(&lower).cloned() };
            let Some(id) = id else { return Ok(None) };
            if !working.contains_key(&id) {
                let ok = user_in_sub_account(db, &place, &id).await?.ok;
                working.insert(id.clone(), ok);
            }
            Ok(if working.get(&id) == Some(&true) { Some(id) } else { None })
        };
        let owner_text = at(line, "ownerEmail");
        let owner_id = match &owner_text {
            None => None,
            Some(t) => staff(t).await?,
        };
        if let (Some(t), None) = (&owner_text, &owner_id) {
            progress.results.push(reject(&format!("There is no User {} who can own it.", js::to_lower(t)), None));
            continue;
        }
        let mut follower_ids: Vec<String> = Vec::new();
        let mut no_follower: Option<String> = None;
        for t in listed(at(line, "followerEmails").as_deref(), &[]) {
            match staff(&t).await? {
                None => no_follower = Some(t),
                Some(id) => follower_ids.push(id),
            }
        }
        if let Some(t) = no_follower {
            progress.results.push(reject(&format!("There is no User {} who can follow it.", js::to_lower(&t)), None));
            continue;
        }
        let tags = listed(at(line, "tags").as_deref(), &uncut);
        let mut fields = JsonObject::new();
        for d in &defs {
            if let Some(v) = at(line, &d.key) {
                fields.insert(d.key.clone(), cells.value(d, &v));
            }
        }
        let mut contact_id = contact_for(&email_holder, &phone_holders, line, email, phone);
        let attempt: Result<Option<Value>, Error> = async {
            let lost_reason = match at(line, "lostReason") {
                None => None,
                Some(t) => Some(checked_lost_reason(db, &place, &t, &format!("rows.{i}.lostReason")).await?),
            };
            let names = tag_names(&tags, &format!("rows.{i}.tags"))?;
            let mut just_created = false;
            if contact_id.is_none() {
                if email.is_none() && phone.is_none() {
                    return Ok(Some(reject("The row has no email or phone to find or add its Contact.", None)));
                }
                let (first_name, last_name) = name_of(line);
                let first_name = first_name
                    .or_else(|| email.as_ref().map(|e| e.split('@').next().unwrap_or("").to_owned()))
                    .or_else(|| phone.clone())
                    .unwrap_or_else(|| "Contact".to_owned());
                let mut input = json!({ "firstName": first_name, "attribution": { "via": "import" } });
                if let Some(l) = last_name.filter(|l| !l.is_empty()) {
                    input["lastName"] = json!(l);
                }
                if let Some(e) = email.as_ref().filter(|e| !e.is_empty()) {
                    input["email"] = json!(e);
                }
                if let Some(p) = phone.as_ref().filter(|p| !p.is_empty()) {
                    input["phone"] = json!(p);
                }
                let made: Result<(String, bool), Error> = async {
                    match ctx.tools().call("contacts.create", input).await? {
                        madops_base::context::CallResult::Ok { data, operation } => {
                            Ok((data.get("id").and_then(Value::as_str).unwrap_or("").to_owned(), operation.as_ref().is_some_and(|o| !o.replayed)))
                        }
                        madops_base::context::CallResult::Err(error) => Err(Error::Tool(error)),
                    }
                }
                .await;
                match made {
                    Ok((id, created)) => {
                        contact_id = Some(id);
                        just_created = created;
                    }
                    Err(error) => match passes(&error, &[ErrorCode::ApprovalRequired, ErrorCode::Forbidden]) {
                        Some(message) => return Ok(Some(reject(&format!("Its Contact could not be added: {message}"), None))),
                        None => return Err(error),
                    },
                }
                progress.contacts_added += 1;
                let made_id = contact_id.clone().unwrap_or_default();
                if let Some(e) = email.as_ref().filter(|e| !e.is_empty()) {
                    email_holder.insert(e.clone(), made_id.clone());
                }
                if let Some(p) = phone.as_ref().filter(|p| !p.is_empty()) {
                    phone_holders.entry(p.clone()).or_default().push((made_id.clone(), person_of(line)));
                }
            }
            let contact = contact_id.clone().unwrap_or_default();
            let name = at(line, "name");
            let mut match_id: Option<String> = None;
            let mut by_open = false;
            if !just_created {
                hold_linked(db, &place, &[Some(contact.clone())]).await?;
                let found = find_records(db, &place, std::slice::from_ref(&contact), false).await?;
                if found.get(&contact).is_none_or(|r| r.deleted_at.is_some()) {
                    return Ok(Some(reject("Its Contact was deleted or merged while the file was imported. Import this row again.", Some(&contact))));
                }
                let mut likely: Vec<String> = Vec::new();
                if let Some(name) = &name {
                    likely.extend(named_for(db, &place, &contact, &p.id, name, &status).await?.into_iter().map(|(id, _)| id));
                }
                if !(several_open || status != "open") {
                    likely.extend(open_for(db, &place, std::slice::from_ref(&contact), &p.id, None).await?.into_iter().map(|o| o.id));
                }
                lock_records(db, &place, &likely).await?;
                lock_contacts_open(db, &place, &[Some(contact.clone())]).await?;
                if let Some(name) = &name {
                    let named = named_for(db, &place, &contact, &p.id, name, &status).await?;
                    let ids: Vec<String> = named.iter().map(|(id, _)| id.clone()).collect();
                    let records = find_records(db, &place, &ids, false).await?;
                    for id in &ids {
                        if let Some(record) = records.get(id) {
                            if sees_record(ctx, &place, record).await? {
                                match_id = Some(id.clone());
                                break;
                            }
                        }
                    }
                }
                if match_id.is_none() && !several_open && status == "open" {
                    if let Some(open) = open_for(db, &place, std::slice::from_ref(&contact), &p.id, None).await?.into_iter().next() {
                        let record = find_records(db, &place, std::slice::from_ref(&open.id), false).await?.get(&open.id).cloned();
                        let seen = match &record {
                            Some(record) => sees_record(ctx, &place, record).await?,
                            None => false,
                        };
                        if !seen {
                            return Ok(Some(reject(
                                "Its Contact already has an open Opportunity in this pipeline that you may not see, and the Sub-account allows one per Contact.",
                                Some(&contact),
                            )));
                        }
                        if whole.is_none() {
                            let kept = if has("name") && plan.file.is_none() { kept_file(db, &place, plan.import_id).await? } else { Vec::new() };
                            let file = plan.file.filter(|_| has("name")).unwrap_or(&kept);
                            let mut named: HashMap<String, Vec<(i64, Vec<String>)>> = HashMap::new();
                            for (n, other) in import_table(file).map(|table| table.lines).unwrap_or_default().into_iter().enumerate() {
                                if let Some(name) = at(&other, "name") {
                                    named.entry(js::to_lower(&name)).or_default().push((n as i64 + 1, other));
                                }
                            }
                            whole = Some((earlier_rows(db, &place, plan.import_id).await?, named));
                        }
                        let (earlier, named) = whole.as_ref().ok_or_else(|| Error::other("the import's file was not read"))?;
                        let done = progress.results.iter().find(|r| r["opportunityId"] == open.id.as_str()).and_then(|r| r["row"].as_i64());
                        let its_row = done.or_else(|| earlier.get(&open.id).copied()).or_else(|| {
                            named.get(&js::to_lower(&open.name)).into_iter().flatten().find_map(|(n, other)| {
                                let same = *n != row_number
                                    && stays_open(at(other, "status").as_deref(), at(other, "stage").as_deref(), &p.state.stages)
                                    && pipeline_of(&pipelines, other).is_some_and(|x| x.id == p.id)
                                    && contact_for(&email_holder, &phone_holders, other, &email_at(other), &phone_at(other)).as_ref() == Some(&contact);
                                same.then_some(*n)
                            })
                        });
                        match its_row {
                            None => {
                                match_id = Some(open.id);
                                by_open = true;
                            }
                            Some(its_row) if stays_open(status_text.as_deref(), stage_text.as_deref(), &p.state.stages) => {
                                return Ok(Some(reject(
                                    &format!(
                                        "Row {its_row} of this file is the open Opportunity of the same Contact in this pipeline, and the Sub-account allows one per Contact. Import this row into another pipeline, or leave it out."
                                    ),
                                    Some(&contact),
                                )));
                            }
                            Some(_) => {}
                        }
                    }
                }
            }
            let now = iso_ms(ctx.now());
            if let Some(match_id) = match_id {
                let may_edit = match editing {
                    Some(e) => e,
                    None => {
                        let e = match require_right(ctx, &place, MODULE, RoleAction::Edit, "updating an Opportunity from an import row").await {
                            Ok(()) => true,
                            Err(Error::Tool(t)) if t.code == ErrorCode::Forbidden => false,
                            Err(other) => return Err(other),
                        };
                        editing = Some(e);
                        e
                    }
                };
                if !may_edit {
                    return Ok(Some(reject(
                        if by_open {
                            "Its Contact already has an open Opportunity in this pipeline, and your Role does not allow you to edit Opportunities, which updating it needs."
                        } else {
                            "This row is an Opportunity that is already there, and your Role does not allow you to edit Opportunities, which updating it needs."
                        },
                        Some(&contact),
                    )));
                }
                if owner_id.is_some() {
                    lock_owner_change(db, &place, std::slice::from_ref(&match_id)).await?;
                }
                let (record, was_row) = visible_opportunity(ctx, &place, &match_id, true, false).await?;
                let was = &was_row.typed;
                let mut next: Typed = was.clone();
                if let Some(name) = &name {
                    next.name = name.clone();
                }
                if value_text.is_some() {
                    next.amount_micros = amount_micros;
                    next.currency = currency.clone();
                }
                if stage_text.is_some() && stage.id != next.stage_id {
                    next = moved(&next, &p.id, &stage, &now, &today);
                }
                if status_text.is_some() && status != next.status {
                    if status == "open" {
                        refuse_second_open(ctx, &place, was.contact_id.as_deref(), &was.pipeline_id, Some(&was_row.id), &format!("rows.{i}.status")).await?;
                    }
                    next.status = status.clone();
                    let closed_before = match &was.closed_on {
                        Some(on) if was.status == "won" || was.status == "lost" => Some(on.clone()),
                        _ => None,
                    };
                    next.closed_on = if status == "won" || status == "lost" { Some(closed_before.unwrap_or_else(|| today.clone())) } else { None };
                    next.lost_reason = None;
                }
                if (next.status == "won" || next.status == "lost") && closed_on_date.is_some() {
                    next.closed_on = closed_on_date.clone();
                }
                if next.status == "lost" && lost_reason.is_some() {
                    next.lost_reason = lost_reason.clone();
                }
                if expected_close_date.is_some() {
                    next.expected_close_date = expected_close_date.clone();
                }
                if let Some(s) = &source_value {
                    next.source = Some(s.clone());
                }
                let mut shared = state_of(&record.shared());
                if let Some(owner) = &owner_id {
                    shared.owner_id = Some(owner.clone());
                }
                if !follower_ids.is_empty() {
                    let mut all: Vec<String> = shared.follower_ids.clone();
                    for f in &follower_ids {
                        if !all.contains(f) {
                            all.push(f.clone());
                        }
                    }
                    all.sort();
                    shared.follower_ids = all;
                }
                if !names.is_empty() {
                    let made = ensure_tags(db, &place, &names, &mut |tag| log_new_tag(ctx, tag)).await?;
                    let mut all: Vec<String> = shared.tag_ids.clone();
                    for t in made {
                        if !all.contains(&t.id) {
                            all.push(t.id);
                        }
                    }
                    all.sort();
                    shared.tag_ids = all;
                }
                if !fields.is_empty() {
                    shared.fields = apply_values(&every_def, &record.fields, &fields, &hidden, &format!("rows.{i}.fields"))?;
                }
                let version = save_opportunity(ctx, db, &place, (&record, &was_row), next.clone(), shared.clone(), &every_def, Some(&mut progress.tally)).await?;
                if version.is_some() {
                    followers_added(ctx, &match_id, &record.follower_ids, &shared.follower_ids, Some(&mut progress.told));
                    if next.status != was.status {
                        ctx.activity.event(status_event(&match_id, was, &next));
                    }
                }
                return Ok(Some(result(row_number, "updated", Some(&match_id), Some(&contact), None)));
            }
            let status = if status_text.is_none() { stage.status().to_owned() } else { status.clone() };
            let closes = status == "won" || status == "lost";
            let typed = Typed {
                name: name.unwrap_or_else(|| format!("Opportunity {}", i + 1)),
                pipeline_id: p.id.clone(),
                stage_id: stage.id.clone(),
                stage_entered_at: now.clone(),
                stage_history: vec![json!({ "stageId": stage.id, "enteredAt": now })],
                status: status.clone(),
                lost_reason: if status == "lost" { lost_reason } else { None },
                amount_micros,
                currency: currency.clone(),
                contact_id: Some(contact.clone()),
                company_id: None,
                expected_close_date: expected_close_date.clone(),
                closed_on: if closes { Some(closed_on_date.clone().unwrap_or_else(|| today.clone())) } else { None },
                source: source_value.clone(),
                probability: None,
                close_date_slips: 0,
                close_date_slip_days: 0,
                close_date_last: None,
            };
            let extras = Extras {
                owner_id: owner_id.clone(),
                follower_ids: Some(follower_ids.clone()),
                tags: Some(names),
                fields: Some(fields.clone()),
                told: Some(&mut progress.told),
                tally: Some(&mut progress.tally),
            };
            let id = add_opportunity(ctx, db, &place, typed, extras, &format!("rows.{i}.")).await?;
            Ok(Some(result(row_number, "added", Some(&id), Some(&contact), None)))
        }
        .await;
        match attempt {
            Ok(Some(entry)) => progress.results.push(entry),
            Ok(None) => {}
            Err(error) => match passes(&error, &[ErrorCode::NotFound, ErrorCode::Forbidden, ErrorCode::ApprovalRequired]) {
                Some(message) => progress.results.push(reject(&message, contact_id.as_deref())),
                None => return Err(error),
            },
        }
    }
    Ok(())
}

async fn rejected_file(ctx: &Ctx, files: &dyn FilePut, id: &str, file_name: &str, table: (&[String], &[Vec<String>]), results: &[Value], offset: i64) -> Result<Option<String>, Error> {
    let mut rejected: Vec<&Value> = results.iter().filter(|r| r.get("outcome").and_then(Value::as_str) == Some("rejected")).collect();
    rejected.sort_by_key(|r| r.get("row").and_then(Value::as_i64).unwrap_or(0));
    let rows: Vec<RejectedRow> = rejected
        .iter()
        .map(|r| {
            let row = r.get("row").and_then(Value::as_i64).unwrap_or(0);
            let at = row - 1 - offset;
            RejectedRow {
                row,
                reason: r.get("reason").and_then(Value::as_str).map(str::to_owned),
                cells: if at >= 0 { table.1.get(at as usize).cloned().unwrap_or_default() } else { Vec::new() },
            }
        })
        .collect();
    add_rejected_file(ctx, files, RejectedFile { owner_kind: IMPORT_OWNER, owner_id: id, file_name, header: table.0, rows: &rows, reason_last: true }).await
}

fn counts_of(results: &[Value]) -> (i64, i64, i64) {
    let n = |o: &str| results.iter().filter(|r| r.get("outcome").and_then(Value::as_str) == Some(o)).count() as i64;
    (n("added"), n("updated"), n("rejected"))
}

async fn own_job(ctx: &Ctx, db: &Db, place: &Place, id: &str, next_batch: bool) -> Result<Step, Error> {
    let partial =
        if next_batch { format!("row_ends IS NOT NULL AND next_row % {IMPORT_BATCH} = 0 AND (next_row + {IMPORT_BATCH} < rows OR rejected = 0)") } else { "false".to_owned() };
    let page = format!("1 + next_row / {IMPORT_BATCH}");
    let found = one(
        db,
        &format!(
            "SELECT {JOB_COLUMNS}, pipeline_id, file_name, mapping, next_row, told, tally, {partial} AS sliced,
            CASE WHEN {partial} THEN substring(content FROM 1 FOR row_ends[1]) ||
              substring(content FROM row_ends[{page}] + 1 FOR row_ends[{page} + 1] - row_ends[{page}])
            ELSE content END AS content
       FROM opportunity_imports
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE"
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    let Some(row) = found else { return Err(not_found().into()) };
    if !import_owner().can_open(ctx, place, id, None).await? {
        return Err(not_found().into());
    }
    let content: Option<Vec<u8>> = row.get("content").map_err(Error::Db)?;
    Ok(Step {
        job: Job::of(&row),
        pipeline_id: row.string("pipeline_id"),
        file_name: row.string("file_name"),
        content,
        sliced: row.bool("sliced").unwrap_or(false),
        mapping: row.value("mapping").as_object().cloned(),
        next_row: row.i64("next_row").unwrap_or(0),
        told: row.value("told").as_array().map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
        tally: row.value("tally"),
    })
}

async fn rejections_of(db: &Db, place: &Place, id: &str) -> Result<Vec<Value>, Error> {
    let row = one(
        db,
        "SELECT jsonb_path_query_array(results, '$[*] ? (@.outcome == \"rejected\")') AS results
     FROM opportunity_imports WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    Ok(row.and_then(|r| r.value("results").as_array().cloned()).unwrap_or_default())
}

async fn start(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let p = visible_pipeline(&ctx, &place, input.get("pipelineId").and_then(Value::as_str).unwrap_or(""), false, false).await?;
    let (defs, hidden) = fields_for(&ctx, db, &place).await?;
    let known: Vec<String> =
        TARGETS.iter().map(|t| (*t).to_owned()).chain(defs.iter().filter(|d| d.deleted_at.is_none()).map(|d| d.key.clone())).filter(|t| !hidden.contains(t)).collect();
    let mapping = input.get("mapping").and_then(Value::as_object).cloned().unwrap_or_default();
    for column in js_keys(&mapping) {
        let Some(target) = mapping.get(column).and_then(Value::as_str) else { continue };
        if !known.iter().any(|k| k == target) {
            return Err(invalid(&format!("mapping.{column}"), format!("There is no field \"{target}\" to import into. The fields are: {}.", known.join(", "))).into());
        }
    }
    let file_name = input.get("fileName").and_then(Value::as_str).unwrap_or("").to_owned();
    let content = node_base64(input.get("contentBase64").and_then(Value::as_str).unwrap_or(""));
    let Some(table) = first_import_batch(&content, if BACKGROUND { Some(IMPORT_BATCH) } else { None }) else {
        return Err(invalid("contentBase64", "This file is not a CSV file.").into());
    };
    if table.header.is_empty() || table.count == 0 {
        return Err(invalid("contentBase64", "The CSV file has no rows under its header.").into());
    }
    let id = new_id();
    let principal = &ctx.tenant.principal;
    let who = [text(principal.kind.as_str()), text(&principal.id), Param::from(acting_user(&ctx.tenant))];
    let background = BACKGROUND && table.count > IMPORT_BATCH;
    let first = if background { IMPORT_BATCH } else { table.count };
    let mut progress = Progress::default();
    let lines: Vec<Vec<String>> = table.lines.iter().take(first.max(0) as usize).cloned().collect();
    import_rows(&ctx, Plan { header: &table.header, lines: &lines, mapping: &mapping, pipeline_id: &p.id, import_id: &id, file: Some(&content) }, 0, &mut progress).await?;
    let (added, updated, rejected) = counts_of(&progress.results);
    let told: Vec<&String> = progress.told.iter().collect();
    if background {
        let mut params = vec![
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&id),
            text(&p.id),
            text(&file_name),
            text(table.count.to_string()),
            text(added.to_string()),
            text(updated.to_string()),
            text(rejected.to_string()),
            text(progress.contacts_added.to_string()),
            text(stringify(&Value::Array(progress.results.clone()))),
            text(first.to_string()),
            text(stringify(&json!(told))),
            text(stringify(&tally_row(&progress.tally))),
            Param::bytea(&content),
            text(stringify(&Value::Object(mapping.clone()))),
            text(ctx.activity.entry_id()),
        ];
        params.extend(who);
        params.push(Param::from(principal.on_behalf_of.clone()));
        params.push(text(ctx.tenant.permission_version.to_string()));
        params.push(text(ctx.surface.as_str()));
        params.push(Param::from(ctx.approved));
        params.push(match &table.ends {
            Some(ends) => Param::array(&ends.iter().map(|e| e.to_string()).collect::<Vec<_>>()),
            None => Param::Null,
        });
        db.query(
            "INSERT INTO opportunity_imports (sub_account_id, account_id, id, pipeline_id, file_name, status, rows, added, updated, rejected, contacts_added, results,
             next_row, told, tally, content, mapping, entry_id, created_by_kind, created_by_id, created_for, on_behalf_of, permission_version, surface, approved, row_ends)
           VALUES ($1, $2, $3, $4, $5, 'running', $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25)",
            &params,
        )
        .await?;
        ctx.activity.event(madops_base::context::BusinessEventInput::new(
            "opportunities.import.started",
            madops_base::record::json_object(&json!({ "importId": id, "pipelineId": p.id, "rows": table.count, "done": first })),
        ));
        let job = Job { id, status: "running".into(), rows: table.count, added, updated, rejected, contacts_added: progress.contacts_added, rejected_file_id: None };
        return Ok(job.out(None));
    }
    let files = deps.files()?;
    let file_id = rejected_file(&ctx, files.as_ref(), &id, &file_name, (&table.header, &table.lines), &progress.results, 0).await?;
    let mut params = vec![
        text(&place.sub_account_id),
        text(&place.account_id),
        text(&id),
        text(&p.id),
        text(&file_name),
        text(table.count.to_string()),
        text(added.to_string()),
        text(updated.to_string()),
        text(rejected.to_string()),
        text(progress.contacts_added.to_string()),
        Param::from(file_id.clone()),
        text(stringify(&Value::Array(progress.results.clone()))),
    ];
    params.extend(who);
    db.query(
        "INSERT INTO opportunity_imports (sub_account_id, account_id, id, pipeline_id, file_name, status, rows, added, updated, rejected, contacts_added,
           rejected_file_id, results, next_row, created_by_kind, created_by_id, created_for, finished_at)
         VALUES ($1, $2, $3, $4, $5, 'finished', $6, $7, $8, $9, $10, $11, $12, $6, $13, $14, $15, now())",
        &params,
    )
    .await?;
    ctx.activity.event(madops_base::context::BusinessEventInput::new(
        "opportunities.imported",
        madops_base::record::json_object(&json!({ "importId": id, "pipelineId": p.id, "added": added, "updated": updated, "rejected": rejected, "contactsAdded": progress.contacts_added })),
    ));
    for e in follow_summaries(&progress.tally) {
        ctx.activity.event(e);
    }
    let job = Job { id, status: "finished".into(), rows: table.count, added, updated, rejected, contacts_added: progress.contacts_added, rejected_file_id: file_id };
    Ok(job.out(None))
}

async fn step(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let failed = input.get("failed").and_then(Value::as_str).map(str::to_owned);
    let step = own_job(&ctx, db, &place, input.get("id").and_then(Value::as_str).unwrap_or(""), failed.is_none()).await?;
    let job = &step.job;
    if job.status != "queued" && job.status != "running" {
        return Ok(kept(&ctx, job.out(None)));
    }
    let table: Option<ImportTable> = step.content.as_deref().and_then(import_table);
    let (Some(table), Some(mapping)) = (table, step.mapping.as_ref()) else { return Err(Error::other(format!("import {} holds no file to run", job.id))) };
    let mut progress = Progress { told: step.told.iter().cloned().collect(), tally: tally_of(&step.tally), ..Progress::default() };
    let mut to = (step.next_row + IMPORT_BATCH).min(job.rows);
    if let Some(failed) = &failed {
        to = job.rows;
        for i in step.next_row..to {
            progress.results.push(result(i + 1, "rejected", None, None, Some(&format!("The import stopped before this row: {failed}"))));
        }
    } else {
        let start = if step.sliced { 0 } else { step.next_row };
        let lines: Vec<Vec<String>> = table.lines.iter().skip(start.max(0) as usize).take(IMPORT_BATCH as usize).cloned().collect();
        if lines.len() as i64 != to - step.next_row {
            return Err(Error::other(format!("import {} has an incomplete batch", job.id)));
        }
        let file = step.content.as_deref().filter(|_| !step.sliced);
        let plan = Plan { header: &table.header, lines: &lines, mapping, pipeline_id: &step.pipeline_id, import_id: &job.id, file };
        import_rows(&ctx, plan, step.next_row, &mut progress).await?;
    }
    let done = to >= job.rows;
    let (added, updated, rejected_now) = counts_of(&progress.results);
    let rejected = job.rejected + rejected_now;
    let earlier = if done && job.rejected > 0 { rejections_of(db, &place, &job.id).await? } else { Vec::new() };
    let rejected_file_id = if done && rejected > 0 {
        let mut all = earlier;
        all.extend(progress.results.iter().cloned());
        let files = deps.files()?;
        rejected_file(&ctx, files.as_ref(), &job.id, &step.file_name, (&table.header, &table.lines), &all, if step.sliced { step.next_row } else { 0 }).await?
    } else {
        None
    };
    let after = Job {
        id: job.id.clone(),
        status: if done { "finished" } else { "running" }.to_owned(),
        rows: job.rows,
        added: job.added + added,
        updated: job.updated + updated,
        rejected,
        contacts_added: job.contacts_added + progress.contacts_added,
        rejected_file_id,
    };
    let told: Vec<&String> = progress.told.iter().collect();
    db.query(
        "UPDATE opportunity_imports SET status = $4, added = $5, updated = $6, rejected = $7, contacts_added = $8, rejected_file_id = $9, results = results || $10::jsonb,
           next_row = $11, told = $12, tally = $13, row_ends = CASE WHEN $4 = 'finished' THEN NULL ELSE row_ends END, content = CASE WHEN $4 = 'finished' THEN NULL ELSE content END, finished_at = CASE WHEN $4 = 'finished' THEN now() END
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&job.id),
            text(&after.status),
            text(after.added.to_string()),
            text(after.updated.to_string()),
            text(after.rejected.to_string()),
            text(after.contacts_added.to_string()),
            Param::from(after.rejected_file_id.clone()),
            text(stringify(&Value::Array(progress.results.clone()))),
            text(to.to_string()),
            text(stringify(&json!(told))),
            text(stringify(&tally_row(&progress.tally))),
        ],
    )
    .await?;
    let event = if done {
        madops_base::context::BusinessEventInput::new(
            "opportunities.imported",
            madops_base::record::json_object(&json!({
                "importId": job.id, "pipelineId": step.pipeline_id, "added": after.added, "updated": after.updated, "rejected": after.rejected, "contactsAdded": after.contacts_added
            })),
        )
    } else {
        madops_base::context::BusinessEventInput::new("opportunities.import.progressed", madops_base::record::json_object(&json!({ "importId": job.id, "rows": job.rows, "done": to })))
    };
    ctx.activity.event(event);
    if done {
        for e in follow_summaries(&progress.tally) {
            ctx.activity.event(e);
        }
    }
    Ok(after.out(None))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let with_results = input.get("results") == Some(&Value::Bool(true));
    let found = one(
        db,
        &format!("SELECT {JOB_COLUMNS}{} FROM opportunity_imports WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", if with_results { ", results" } else { "" }),
        &[text(&place.sub_account_id), text(&place.account_id), text(input.get("id").and_then(Value::as_str).unwrap_or(""))],
    )
    .await?;
    let Some(row) = found else { return Err(not_found().into()) };
    let job = Job::of(&row);
    if !import_owner().can_open(&ctx, &place, &job.id, None).await? {
        return Err(not_found().into());
    }
    Ok(job.out(if with_results { Some(row.value("results")) } else { None }))
}

async fn cancel(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let step = own_job(&ctx, db, &place, input.get("id").and_then(Value::as_str).unwrap_or(""), false).await?;
    let job = &step.job;
    if job.status != "queued" && job.status != "running" {
        return Ok(kept(&ctx, job.out(None)));
    }
    let table = if job.rejected == 0 { None } else { step.content.as_deref().and_then(import_table) };
    let file_id = match &table {
        None => None,
        Some(table) => {
            let earlier = rejections_of(db, &place, &job.id).await?;
            let files = deps.files()?;
            rejected_file(&ctx, files.as_ref(), &job.id, &step.file_name, (&table.header, &table.lines), &earlier, 0).await?
        }
    };
    db.query(
        "UPDATE opportunity_imports SET status = 'cancelled', rejected_file_id = $4, content = NULL, row_ends = NULL, claimed_until = NULL, finished_at = now()
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(&job.id), Param::from(file_id.clone())],
    )
    .await?;
    ctx.activity.event(madops_base::context::BusinessEventInput::new(
        "opportunities.import.cancelled",
        madops_base::record::json_object(&json!({ "importId": job.id, "rows": job.rows, "done": step.next_row })),
    ));
    for e in follow_summaries(&tally_of(&step.tally)) {
        ctx.activity.event(e);
    }
    let out = Job {
        id: job.id.clone(),
        status: "cancelled".into(),
        rows: job.rows,
        added: job.added,
        updated: job.updated,
        rejected: job.rejected,
        contacts_added: job.contacts_added,
        rejected_file_id: file_id,
    };
    Ok(out.out(None))
}

const WRITE_TABLES: [&str; 9] = ["records", "opportunities", "record_state", "record_followers", "record_tags", "tags", "custom_field_index", "opportunity_imports", "owned_files"];

pub fn tools(deps: &Arc<Deps>) -> Vec<Tool> {
    let starting = deps.clone();
    let stepping = deps.clone();
    let cancelling = deps.clone();
    vec![
        record_tool(Tool {
            name: IMPORT_START,
            title: "Import Opportunities",
            description: "Imports Opportunities from a CSV file. mapping names, for each CSV column, the field it fills, or null to skip it: name, pipeline (a pipeline's name, for a row that goes to another one than pipelineId), stage (a stage name of the row's pipeline), status, lostReason, value (such as 5,000.50, 5.000,50, 65,00 or $5,000.50: a point or comma before the last one or two digits is the decimal mark, in every Sub-account; another currency's symbol or code rejects the row), currency (must be the Sub-account's), expectedCloseDate and closedOn (YYYY-MM-DD), source, tags (parted by ; or ,), ownerEmail and followerEmails (a User's email or id), email, phone, firstName, lastName, fullName (the Contact's whole name in one column), or a custom field key. Each row's Contact is matched by email or phone and added when none matches; a phone alone never matches a Contact with a clearly different name. Matching: a row updates its Contact's Opportunity of the same name in that pipeline, whatever its status; else, where the Sub-account allows one open Opportunity per Contact, an open row updates the Contact's open one, or is rejected when another row of the file is that one; else it adds one. A row that updates needs edit in Opportunities. A bad row is rejected with its reason and the rest go on. A file of over 100 rows answers once its first 100 are done and goes on in the background: read it with opportunities.import.get and stop it with opportunities.import.cancel. The import is one Activity log entry, undone in one step.",
            input: z::object([
                ("fileName", z::string().min(1).max(255)),
                ("contentBase64", z::string().max(70_000_000)),
                ("pipelineId", ID.clone()),
                ("mapping", z::record(z::string(), z::string().nullable())),
            ]),
            output: import_job(),
            tables: WRITE_TABLES.to_vec(),
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Create },
            examples: vec![json!({
                "fileName": "deals.csv",
                "contentBase64": "bmFtZSxzdGFnZSx2YWx1ZSxlbWFpbApBZGEgd2Vic2l0ZSxOZXcsNTAwMCxhZGFAZXhhbXBsZS5jb20K",
                "pipelineId": EXAMPLE_ID,
                "mapping": { "name": "name", "stage": "stage", "value": "value", "email": "email" },
            })],
            handler: handler(move |input, ctx| start(starting.clone(), input, ctx)),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: IMPORT_STEP,
            title: "Run an import's next rows",
            description: "An import's step, run by the import runner as part of the opportunities.import.start that started it: the next rows of its file are imported in one transaction as whoever started it, with their rights as they are now, and added to that call's Activity log entry. With failed (why a step could not run), every row left is rejected with that reason and the import ends.",
            input: z::object([("id", ID.clone()), ("failed", z::string().max(2000).optional())]),
            output: import_job(),
            tables: WRITE_TABLES.to_vec(),
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Create },
            nested_in: Some(vec![IMPORT_START]),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(move |input, ctx| step(stepping.clone(), input, ctx)),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.import.get",
            title: "Read an Opportunity import's progress",
            description: "An import's status (queued, running, finished or cancelled) and its counts so far: added, updated and rejected add up to the rows done, of rows in all. With results, a result per row done (added, updated or rejected, with the reason). Only whoever started it, or an agent acting for the same User, may read it.",
            input: z::object([("id", ID.clone()), ("results", z::query_boolean().optional())]),
            output: import_job(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID, "results": true })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.import.cancel",
            title: "Cancel an import",
            description: "Stops a running import between batches of rows. The rows already done keep what they did (their Opportunities and Contacts stay, and its counts say how many); the rest are not imported. The rows rejected so far are kept in its rejected-rows file. A cancelled import is undone like a finished one, through the Activity log entry of opportunities.import.start. Only whoever started it, or an agent acting for the same User, may cancel it; one already finished stays finished.",
            input: z::object([("id", ID.clone())]),
            output: import_job(),
            tables: vec!["opportunity_imports", "owned_files"],
            action_class: ActionClass::Compensatable,
            takes_away: TakesAway::Yes,
            permission: Permission { module: MODULE, action: RoleAction::Create },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(move |input, ctx| cancel(cancelling.clone(), input, ctx)),
            ..Tool::default()
        }),
    ]
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use base64::Engine;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::json::JsonObject;
use madops_base::record::{EXAMPLE_ID, ID, Place, db_of, derived_id, find_records, forbidden, one, place_of, record_tool, row_iso, rows, text};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, cancel_events, due_event, schedule_event, take_due};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CostEstimate, GuidePrice, Permission, RoleAction, Tool, UndoRule, estimate_at, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::contact::visible_contact;
use crate::schemas::email_status_value;
use crate::store::{hidden_own, load_rows};
use crate::verifier::status_of;

pub const CHECK_TOOL: &str = "email-validation.run";
pub const CHECK_SETTINGS_TOOL: &str = "email-validation.settings.get";
const VALIDATION_ITEM: &str = "email.validation";
pub const EMAIL_VERIFY_PRICE_MICROS: i64 = 12_000;
const IMPORT_BATCH: i64 = 100;
const WALLET_WAIT_MS: i64 = 15 * 60_000;
const WALLET_WAIT_AGAIN_MS: i64 = 60 * 60_000;
pub const IMPORT_VERIFY_TOOL: &str = "contacts.import.verify";
const DUE_TYPE: &str = "contacts.import.verify-due";

pub const CHECK_KIND: &str = "contact-email-check";
pub const IMPORT_VERIFY_KIND: &str = "contact-import-verification";

pub const NOT_AVAILABLE: &str = "Email verification is not available on this server.";
pub const NOT_AVAILABLE_NEXT: &str = "An email verification provider must be set up on the server first; contacts.settings.get answers emailVerification.available once it is.";

pub async fn email_verification(ctx: &Ctx) -> Result<(bool, Option<i64>), Error> {
    match ctx.tools().call(CHECK_SETTINGS_TOOL, json!({})).await?.into_result() {
        Ok(settings) => Ok((settings.get("available").and_then(Value::as_bool).unwrap_or(false), settings.get("priceMicros").and_then(Value::as_i64))),
        Err(_) => {
            let ours = Some((madops_base::pricing::our_price(ctx, VALIDATION_ITEM, EMAIL_VERIFY_PRICE_MICROS).await?, "USD".to_owned()));
            let shown = ctx.services.shown_prices(&[(VALIDATION_ITEM.to_owned(), 1.0)], vec![ours.clone()]).await?.unwrap_or_else(|| vec![ours]);
            let first = shown.into_iter().next().flatten();
            Ok((false, first.filter(|(_, currency)| currency == "USD").map(|(amount, _)| amount)))
        }
    }
}

#[derive(Clone, Debug)]
struct Answer {
    result: String,
    reason: Value,
    checked_at: Value,
    charged: bool,
    cost: Option<(i64, String)>,
}

fn answer_of(a: &Value) -> Answer {
    Answer {
        result: a.get("result").and_then(Value::as_str).unwrap_or("unknown").to_owned(),
        reason: a.get("reason").cloned().unwrap_or(Value::Null),
        checked_at: a.get("checkedAt").cloned().unwrap_or(Value::Null),
        charged: a.get("charged").and_then(Value::as_bool).unwrap_or(false),
        cost: a.get("cost").filter(|c| c.is_object()).map(|c| (c.get("amountMicros").and_then(Value::as_i64).unwrap_or(0), c.get("currency").and_then(Value::as_str).unwrap_or("").to_owned())),
    }
}

fn check_state(row: &madops_base::db::Row) -> Option<JsonObject> {
    json!({ "status": row.string("status"), "reason": row.value("reason"), "checkedAt": row_iso(row, "checked_at") }).as_object().cloned()
}

async fn keep_checks(ctx: &Ctx, db: &Db, place: &Place, answers: &[Value]) -> Result<(), Error> {
    let known: Vec<&Value> = answers.iter().filter(|a| a.get("result").and_then(Value::as_str) != Some("unknown")).collect();
    if known.is_empty() {
        return Ok(());
    }
    let addresses: Vec<String> = known.iter().map(|a| a.get("address").and_then(Value::as_str).unwrap_or("").to_owned()).collect();
    let before: BTreeMap<String, madops_base::db::Row> = rows(
        db,
        "SELECT address, status, reason, checked_at, version FROM contact_email_checks WHERE sub_account_id = $1 AND account_id = $2 AND address = ANY ($3::text[]) FOR UPDATE",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&addresses)],
    )
    .await?
    .into_iter()
    .map(|r| (r.string("address"), r))
    .collect();
    let payload: Vec<Value> = known
        .iter()
        .map(|a| {
            json!({
                "address": a.get("address"),
                "status": status_of(a.get("result").and_then(Value::as_str).unwrap_or("")),
                "reason": a.get("reason").cloned().unwrap_or(Value::Null),
                "checked_at": a.get("checkedAt"),
            })
        })
        .collect();
    let after = rows(
        db,
        "INSERT INTO contact_email_checks AS k (sub_account_id, account_id, address, status, reason, checked_at)
     SELECT $1, $2, v.address, v.status, v.reason, v.checked_at FROM jsonb_to_recordset($3::jsonb) AS v(address text, status text, reason text, checked_at timestamptz)
     ON CONFLICT (sub_account_id, account_id, address) DO UPDATE SET status = excluded.status, reason = excluded.reason, checked_at = excluded.checked_at, version = k.version + 1
       WHERE k.status IS DISTINCT FROM excluded.status OR k.reason IS DISTINCT FROM excluded.reason OR k.checked_at IS DISTINCT FROM excluded.checked_at
     RETURNING address, status, reason, checked_at, version",
        &[text(&place.sub_account_id), text(&place.account_id), Param::json(&Value::Array(payload))],
    )
    .await?;
    for row in &after {
        let address = row.string("address");
        let was = before.get(&address);
        ctx.activity.change(ChangeLine::new(
            CHECK_KIND,
            &derived_id(&[CHECK_KIND, &place.account_id, &place.sub_account_id, &address]),
            was.and_then(check_state),
            check_state(row),
            was.and_then(|w| w.i64("version")),
            row.i64("version").unwrap_or(0),
        ));
    }
    Ok(())
}

struct Checked {
    answers: IndexMap<String, Answer>,
    unanswered: i64,
}

async fn check(ctx: &Ctx, addresses: &[String], key: &str) -> Result<Result<Checked, ToolError>, Error> {
    if addresses.is_empty() {
        return Ok(Ok(Checked { answers: IndexMap::new(), unanswered: 0 }));
    }
    let ran = ctx.tools().call_with(CHECK_TOOL, json!({ "addresses": addresses }), NestedCallOptions { key: Some(key.to_owned()), ..NestedCallOptions::default() }).await?;
    let out = match ran.into_result() {
        Ok(out) => out,
        Err(error) => return Ok(Err(error)),
    };
    let results: Vec<Value> = out.get("results").and_then(Value::as_array).cloned().unwrap_or_default();
    keep_checks(ctx, db_of(ctx)?, &place_of(&ctx.tenant)?, &results).await?;
    Ok(Ok(Checked {
        answers: results.iter().map(|a| (a.get("address").and_then(Value::as_str).unwrap_or("").to_owned(), answer_of(a))).collect(),
        unanswered: out.get("unanswered").and_then(Value::as_i64).unwrap_or(0),
    }))
}

fn unavailable(code: ErrorCode) -> bool {
    code == ErrorCode::Forbidden || code == ErrorCode::NotFound
}

pub fn verification_out(row: &madops_base::db::Row) -> Value {
    let Some(status) = row.str("verify_status") else { return Value::Null };
    let counts = row.value("verify_counts");
    let count = |k: &str| counts.get(k).and_then(Value::as_i64).unwrap_or(0);
    let total = row.i64("verify_total").unwrap_or(0);
    json!({
        "status": status,
        "waiting": row.value("verify_waiting"),
        "total": total,
        "done": row.i64("verify_position").unwrap_or(0).min(total),
        "deliverable": count("deliverable"),
        "undeliverable": count("undeliverable"),
        "risky": count("risky"),
        "unknown": count("unknown"),
    })
}

fn verify_key(import_id: &str) -> String {
    format!("contacts.import-verify:{import_id}")
}

pub async fn plan_import_verify(ctx: &Ctx, import_id: &str, after_ms: i64) -> Result<(), Error> {
    let now = ctx.now();
    let mut data = Map::new();
    data.insert("importId".into(), Value::String(import_id.to_owned()));
    schedule_event(
        db_of(ctx)?,
        &ScheduledEventInput {
            key: verify_key(import_id),
            kind: DUE_TYPE.to_owned(),
            record_kind: None,
            record_id: None,
            data: Some(data),
            at: EventAt::Ms(now + after_ms),
            now: Some(now),
            tool: Some(IMPORT_VERIFY_TOOL.to_owned()),
        },
    )
    .await
}

pub fn import_verify_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    if input.get("verifyEmails").and_then(Value::as_bool) != Some(true) {
        return CostEstimate { amount_micros: 0, currency: "USD".to_owned(), description: "Importing Contacts".to_owned() };
    }
    let content = base64::engine::general_purpose::STANDARD.decode(input.get("contentBase64").and_then(Value::as_str).unwrap_or("").trim()).unwrap_or_default();
    let mut lines = 0i64;
    for (i, b) in content.iter().enumerate() {
        if *b == 10 || (*b == 13 && content.get(i + 1) != Some(&10)) {
            lines += 1;
        }
    }
    let rows_guess = lines.max(1);
    let typed = CostEstimate {
        amount_micros: rows_guess * EMAIL_VERIFY_PRICE_MICROS,
        currency: "USD".to_owned(),
        description: format!("Verifying the email addresses of up to {rows_guess} imported Contacts"),
    };
    estimate_at(price, &[(VALIDATION_ITEM, rows_guess as f64)], typed)
}

async fn verify(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let hidden: std::collections::BTreeSet<String> = ctx.visibility.hidden_fields.iter().cloned().collect();
    if hidden_own(&hidden).contains("email") {
        return Err(forbidden("Your Role hides Contacts' email, so it cannot verify them.", None).into());
    }
    let ids: Vec<String> = input["ids"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect::<IndexSet<String>>().into_iter().collect();
    let mut emails: IndexMap<String, Option<String>> = IndexMap::new();
    for id in &ids {
        let found = visible_contact(&ctx, &place, id, false, false).await?;
        emails.insert(id.clone(), found.row.typed.email.map(|e| e.to_lowercase()));
    }
    let addresses: Vec<String> = emails.values().flatten().cloned().collect::<IndexSet<String>>().into_iter().collect();
    let checked = match check(&ctx, &addresses, "verify").await? {
        Ok(checked) => checked,
        Err(error) if unavailable(error.code) => return Err(forbidden(NOT_AVAILABLE, Some(NOT_AVAILABLE_NEXT)).into()),
        Err(error) => return Err(error.into()),
    };
    let mut billed: IndexSet<String> = IndexSet::new();
    let mut charged = 0i64;
    let mut cost: Option<(i64, String)> = Some((0, "USD".to_owned()));
    let mut results = Vec::new();
    for contact_id in &ids {
        let email = emails.get(contact_id).cloned().flatten();
        let a = email.as_ref().and_then(|e| checked.answers.get(e));
        let first = match (a, &email) {
            (Some(a), Some(e)) => a.charged && !billed.contains(e),
            _ => false,
        };
        if first {
            if let (Some(a), Some(e)) = (a, &email) {
                billed.insert(e.clone());
                charged += 1;
                cost = match (&a.cost, &cost) {
                    (Some((amount, currency)), Some((so_far, _))) => Some((so_far + amount, currency.clone())),
                    _ => None,
                };
            }
        }
        let known = a.is_some_and(|a| a.result != "unknown");
        results.push(json!({
            "contactId": contact_id,
            "email": email,
            "status": a.map(|a| status_of(&a.result)),
            "reason": if known { a.map_or(Value::Null, |a| a.reason.clone()) } else { Value::Null },
            "checkedAt": if known { a.map_or(Value::Null, |a| a.checked_at.clone()) } else { Value::Null },
            "charged": first,
        }));
    }
    ctx.activity.event(BusinessEventInput::new("contacts.emails.verified", json!({ "contactIds": ids, "checked": charged }).as_object().cloned().unwrap_or_default()));
    Ok(json!({ "results": results, "cost": cost.map(|(amount, currency)| json!({ "amountMicros": amount, "currency": currency })) }))
}

fn none_out(import_id: Option<&str>) -> Value {
    json!({ "importId": import_id, "done": 0, "status": null })
}

struct Job {
    status: String,
    position: i64,
    total: i64,
    waiting: Value,
    counts: Value,
    version: i64,
}

async fn save(ctx: &Ctx, place: &Place, import_id: &str, job: &Job, status: &str, position: i64, waiting: Value, counts: &Value) -> Result<(), Error> {
    db_of(ctx)?
        .query(
            "UPDATE contact_imports SET verify_status = $4, verify_position = $5, verify_waiting = $6, verify_counts = $7, verify_version = verify_version + 1
            WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                text(import_id),
                text(status),
                text(position.to_string()),
                waiting.as_str().map_or(Param::Null, text),
                Param::json(counts),
            ],
        )
        .await?;
    ctx.activity.change(ChangeLine::new(
        IMPORT_VERIFY_KIND,
        import_id,
        json!({ "status": job.status, "position": job.position, "waiting": job.waiting, "counts": job.counts }).as_object().cloned(),
        json!({ "status": status, "position": position, "waiting": waiting, "counts": counts }).as_object().cloned(),
        Some(job.version),
        job.version + 1,
    ));
    Ok(())
}

fn verified_event(ctx: &Ctx, kind: &str, data: Value) {
    ctx.activity.event(BusinessEventInput::new(kind, data.as_object().cloned().unwrap_or_default()));
}

async fn finish(ctx: &Ctx, place: &Place, import_id: &str, job: &Job, waiting: Value) -> Result<Value, Error> {
    save(ctx, place, import_id, job, "finished", job.position, waiting, &job.counts).await?;
    cancel_events(db_of(ctx)?, &verify_key(import_id)).await?;
    verified_event(ctx, "contacts.import.verified", json!({ "importId": import_id, "done": job.position, "finished": true }));
    Ok(json!({ "importId": import_id, "done": job.position, "status": "finished" }))
}

async fn wait(ctx: &Ctx, place: &Place, import_id: &str, job: &Job, why: &str) -> Result<Value, Error> {
    save(ctx, place, import_id, job, "waiting", job.position, Value::String(why.to_owned()), &job.counts).await?;
    plan_import_verify(ctx, import_id, if job.status == "waiting" { WALLET_WAIT_AGAIN_MS } else { WALLET_WAIT_MS }).await?;
    verified_event(ctx, "contacts.import.verification-waiting", json!({ "importId": import_id, "done": job.position, "reason": why }));
    Ok(json!({ "importId": import_id, "done": job.position, "status": "waiting" }))
}

const NO_ANSWER: &str = "The email verification provider did not answer; the checks try again later.";

async fn import_verify(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if !take_due(db, input["eventId"].as_str().unwrap_or("")).await? {
        return Ok(kept(&ctx, none_out(None)));
    }
    let import_id = input["data"].get("importId").and_then(Value::as_str).filter(|raw| ID.parse(&Value::String((*raw).to_owned())).is_ok()).map(str::to_owned);
    let Some(import_id) = import_id else { return Ok(kept(&ctx, none_out(None))) };
    let row = one(
        db,
        "SELECT verify_version, verify_status, cardinality(verify_contact_ids) AS verify_total, verify_position, verify_waiting, verify_counts,
                verify_contact_ids[verify_position + 1 : verify_position + $4::int] AS batch FROM contact_imports
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
        &[text(&place.sub_account_id), text(&place.account_id), text(&import_id), text(IMPORT_BATCH.to_string())],
    )
    .await?;
    let Some(row) = row.filter(|r| r.str("verify_status").is_some_and(|s| s != "finished")) else { return Ok(kept(&ctx, none_out(Some(&import_id)))) };
    let job = Job {
        status: row.string("verify_status"),
        position: row.i64("verify_position").unwrap_or(0),
        total: row.i64("verify_total").unwrap_or(0),
        waiting: row.value("verify_waiting"),
        counts: row.value("verify_counts"),
        version: row.i64("verify_version").unwrap_or(0),
    };
    let batch: Vec<String> = row.value("batch").as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    if batch.is_empty() {
        return finish(&ctx, &place, &import_id, &job, Value::Null).await;
    }
    let records = find_records(db, &place, &batch, false).await?;
    let contact_rows = load_rows(db, &place, &batch, false).await?;
    let mut email_of: IndexMap<String, String> = IndexMap::new();
    for id in &batch {
        let (Some(record), Some(row)) = (records.get(id), contact_rows.get(id)) else { continue };
        if record.deleted_at.is_none() && row.erased_at.is_none() {
            if let Some(email) = &row.typed.email {
                email_of.insert(id.clone(), email.to_lowercase());
            }
        }
    }
    let addresses: Vec<String> = email_of.values().cloned().collect::<IndexSet<String>>().into_iter().collect();
    let checked = match check(&ctx, &addresses, &format!("import-verify:{import_id}:{}", job.position)).await? {
        Ok(checked) => checked,
        Err(error) if unavailable(error.code) => return finish(&ctx, &place, &import_id, &job, Value::String(NOT_AVAILABLE.to_owned())).await,
        Err(error) if error.code == ErrorCode::QuotaExceeded => return wait(&ctx, &place, &import_id, &job, &error.message).await,
        Err(_) => return wait(&ctx, &place, &import_id, &job, NO_ANSWER).await,
    };
    if checked.unanswered > 0 && !checked.answers.values().any(|a| a.charged) {
        return wait(&ctx, &place, &import_id, &job, NO_ANSWER).await;
    }
    let mut counts: Map<String, Value> = Map::new();
    for key in ["deliverable", "undeliverable", "risky", "unknown"] {
        counts.insert(key.to_owned(), Value::from(0));
    }
    if let Some(stored) = job.counts.as_object() {
        for (k, v) in stored {
            counts.insert(k.clone(), v.clone());
        }
    }
    for email in email_of.values() {
        let status = status_of(checked.answers.get(email).map_or("unknown", |a| a.result.as_str()));
        let now = counts.get(status).and_then(Value::as_f64).unwrap_or(0.0);
        counts.insert(status.to_owned(), madops_base::z::number_value(now + 1.0));
    }
    let counts = Value::Object(counts);
    let next = job.position + batch.len() as i64;
    let done = next >= job.total;
    save(&ctx, &place, &import_id, &job, if done { "finished" } else { "pending" }, next, Value::Null, &counts).await?;
    if done {
        cancel_events(db_of(&ctx)?, &verify_key(&import_id)).await?;
    } else {
        plan_import_verify(&ctx, &import_id, 0).await?;
    }
    verified_event(&ctx, "contacts.import.verified", json!({ "importId": import_id, "done": next, "finished": done }));
    Ok(json!({ "importId": import_id, "done": next, "status": if done { "finished" } else { "pending" } }))
}

pub fn verify_tools() -> Vec<Tool> {
    let verify = record_tool(Tool {
        name: "contacts.emails.verify",
        title: "Verify Contacts' emails",
        description: "Checks whether mail to each Contact's primary email would be delivered: deliverable, undeliverable, risky (a catch-all domain, a role or disposable address) or unknown, with the provider's reason. Each address checked is charged to the Wallet; one checked in the last 30 days answers that check again, free. The result shows on the Contact as emailStatus, which contacts.list filters by.",
        input: z::object([("ids", z::array(ID.clone()).min(1).max(100))]),
        output: z::object([
            (
                "results",
                z::array(z::object([
                    ("contactId", ID.clone()),
                    ("email", z::string().nullable()),
                    ("status", email_status_value().nullable()),
                    ("reason", z::string().nullable()),
                    ("checkedAt", z::bounded_instant().nullable()),
                    ("charged", z::boolean()),
                ])),
            ),
            ("cost", z::object([("amountMicros", z::number().int()), ("currency", z::string())]).nullable().describe("As the caller reads prices (Email's answer): none where it names none.")),
        ]),
        tables: vec!["contact_email_checks", "contacts"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A check that was made stays made and charged; the next one replaces it."),
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        includes: vec![CHECK_TOOL],
        examples: vec![json!({ "ids": [EXAMPLE_ID] })],
        handler: handler(verify),
        ..Tool::default()
    });

    let import_verify = record_tool(Tool {
        name: IMPORT_VERIFY_TOOL,
        title: "Verify an import's emails",
        description: "For the platform's timers only: checks the next batch of the emails of the Contacts an import added or updated (contacts.import.start's verifyEmails), charged per address to the Wallet. When the Wallet cannot cover a batch, the import's checks wait, saying why, and try again later.",
        input: due_event(),
        output: z::object([("importId", ID.clone().nullable()), ("done", z::number().int()), ("status", z::enumeration(&["pending", "waiting", "finished"]).nullable())]),
        tables: vec!["contact_imports", "contact_email_checks", "contacts"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Checks that were made stay made and charged."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: "contacts", action: RoleAction::Create },
        platform_calls: vec![CHECK_TOOL],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": DUE_TYPE, "recordKind": null, "recordId": null, "data": { "importId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-18T09:00:00.000Z" })],
        handler: handler(import_verify),
        ..Tool::default()
    });

    vec![verify, import_verify]
}

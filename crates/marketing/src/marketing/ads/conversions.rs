// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::kit::{NamedBy, names_id};
use madops_base::record::asked::unseen_ids;
use madops_base::record::schemas::{ID, RECORD_ID};
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, place_of, record_tool};
use madops_base::seams::engine::{DueEvent, ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z::{self, value_string};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::marketing::ads::common::{AD_ACCOUNT, AdNets, ad_account_here, ad_account_revoked, ad_networks_of, claim_on_account, connection};
use crate::marketing::ads::sync::{answer_json, threw};
use crate::marketing::common::{MARKETING, instant};
use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, js_number_value, js_slice, js_trim, log_change, number, obj, row_of, rows_of, sha256_hex};
use crate::outside::{Answer, again, outside};
use crate::providers::Net;

pub static CONVERSION_SETTINGS: ObjectKind = ObjectKind::new("ad-conversion-settings", "ad_conversion_settings", &["ad_account_id", "events"], Remove::Values("{\"events\":[]}"));
pub static CONVERSION: ObjectKind = ObjectKind::new("ad-conversion", "ad_conversions", &["status", "reason", "attempts", "sent_at", "received", "messages", "trace"], Remove::Values("{\"status\":\"skipped\"}"));

pub const RETRY_TOOL: &str = "ad-conversions.retry";
const RETRY_MS: i64 = 5 * 60_000;
const MAX_ATTEMPTS: i64 = 5;
const CONSENT_COUNTRIES: [&str; 32] = ["AT", "BE", "BG", "HR", "CY", "CZ", "DK", "EE", "FI", "FR", "DE", "GR", "HU", "IE", "IT", "LV", "LT", "LU", "MT", "NL", "PL", "PT", "RO", "SK", "SI", "ES", "SE", "IS", "LI", "NO", "GB", "CH"];
const CONTACT_READ: &str = "contacts.get";
const ADDRESSES: &str = "contacts.addresses.get";
const ATTRIBUTION: &str = "attribution.get";
const CONSENT_LIST: &str = "consent.list";
const OPPORTUNITY_READ: &str = "opportunities.get";
const BOOKING_READ: &str = "calendars.bookings.get";
const PAYMENT_READ: &str = "payments.payments.get";
pub const TRACKING_PURPOSE: &str = "informational:ad-tracking";
const GONE: &str = "The Contact's details could not be read (they may have been deleted or erased), so their consent could not be checked.";
const STATUSES: [&str; 5] = ["sent", "rejected", "retrying", "failed", "skipped"];

static NOT_DIGIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^0-9]").expect("a fixed pattern"));
static NOT_SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").expect("a fixed pattern"));
static DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}$").expect("a fixed pattern"));

fn conversion_out(row: &Row) -> Value {
    let status = STATUSES.iter().find(|s| field(row, "status").as_str() == Some(**s)).copied().unwrap_or("failed");
    let value = field(row, "value_micros");
    json!({
        "id": id_of(row),
        "adAccountId": value_string(field(row, "ad_account_id")),
        "eventId": value_string(field(row, "event_id")),
        "name": value_string(field(row, "name")),
        "contactId": field(row, "contact_id").as_str().map_or(Value::Null, |s| json!(s)),
        "happenedAt": iso_or_null(field(row, "happened_at")).unwrap_or_else(|| iso_ms(0)),
        "valueMicros": if value.is_null() { Value::Null } else { js_number_value(number(value)) },
        "currency": field(row, "currency").as_str().map_or(Value::Null, |s| json!(s)),
        "clickId": field(row, "click_id").as_str().map_or(Value::Null, |s| json!(s)),
        "status": status,
        "reason": field(row, "reason").as_str().map_or(Value::Null, |s| json!(s)),
        "attempts": js_number_value(match field(row, "attempts") { Value::Null => 0.0, v => number(v) }),
        "received": if field(row, "received").is_number() { field(row, "received").clone() } else { Value::Null },
        "messages": field(row, "messages").as_array().map(|m| m.iter().filter(|x| x.is_string()).cloned().collect::<Vec<_>>()).unwrap_or_default(),
        "trace": field(row, "trace").as_str().map_or(Value::Null, |s| json!(s)),
    })
}

struct Who {
    email: Option<String>,
    phone: Option<String>,
    country: Option<String>,
    click_id: Option<String>,
}

fn kinds_of(nets: &AdNets, account: &Row) -> Option<Vec<String>> {
    let net = nets.get(&value_string(field(account, "network")))?;
    net.fact("clickKinds").as_array().map(|k| k.iter().map(value_string).collect())
}

async fn who_is(ctx: &Ctx, contact_id: &str, kinds: Option<&[String]>) -> Result<Option<Who>, Error> {
    let CallResult::Ok { data: c, .. } = ctx.tools().call(ADDRESSES, json!({ "id": contact_id })).await? else { return Ok(None) };
    let country = match c["address"]["country"].as_str() {
        Some(country) => Some(country.to_owned()),
        None => c["timeZone"].as_str().filter(|z| z.starts_with("Europe/")).map(|_| "EU".to_owned()),
    };
    let mut click_id = None;
    if let CallResult::Ok { data: all, .. } = ctx.tools().call(ATTRIBUTION, json!({ "contactId": contact_id })).await? {
        let mut list: Vec<Value> = all["touches"].as_array().cloned().unwrap_or_default();
        for key in ["latest", "first"] {
            if madops_base::js::truthy(&all[key]) {
                list.push(all[key].clone());
            }
        }
        click_id = list
            .iter()
            .find(|t| t["clickId"].as_str().is_some_and(|c| !c.is_empty()) && kinds.is_none_or(|k| t["clickKind"].as_str().is_some_and(|kind| k.iter().any(|x| x == kind))))
            .and_then(|t| t["clickId"].as_str().map(str::to_owned));
    }
    let email = c["email"].as_str().map(js_trim).filter(|e| !e.is_empty()).map(|e| sha256_hex(&e.to_lowercase()));
    let phone = c["phone"].as_str().map(|p| NOT_DIGIT.replace_all(p, "").into_owned()).filter(|d| !d.is_empty()).map(|d| sha256_hex(&d));
    Ok(Some(Who { email, phone, country: country.map(|c| js_slice(&c.to_uppercase(), 0, Some(2))), click_id }))
}

fn no_consent(country: Option<&str>) -> String {
    let place = match country {
        Some("EU") => "Europe".to_owned(),
        other => format!("a country ({})", other.unwrap_or("")),
    };
    format!("The Contact is in {place}, where sharing their actions with an ad network needs their consent ({TRACKING_PURPOSE}), and they have not given it.")
}

async fn tracking_allowed(ctx: &Ctx, contact_id: &str, country: Option<&str>) -> Result<bool, Error> {
    match country {
        None => return Ok(true),
        Some(c) if c != "EU" && !CONSENT_COUNTRIES.contains(&c) => return Ok(true),
        _ => {}
    }
    let CallResult::Ok { data, .. } = ctx.tools().call(CONSENT_LIST, json!({ "contactId": contact_id })).await? else { return Ok(false) };
    Ok(data["states"].as_array().is_some_and(|s| s.iter().any(|state| state["purpose"].as_str() == Some(TRACKING_PURPOSE) && state["status"].as_str() == Some("granted"))))
}

struct Ask {
    account: Row,
    event_id: String,
    name: String,
    contact_id: Option<String>,
    at: String,
    value_micros: Value,
    currency: Value,
    click_id: Option<String>,
}

#[derive(Clone)]
struct Outgoing {
    network: Net,
    token: String,
    ref_: String,
    event: Value,
}

enum Prepared {
    Existing(Row),
    Skip { account: Row, values: Row },
    Try { account: Row, values: Row, out: Option<Outgoing>, trouble: Option<Value> },
    Busy,
}

fn not_sent() -> Value {
    json!({ "ok": false, "reason": "It was not sent.", "retry": true })
}

fn sending_now() -> Error {
    ToolError {
        retry_after_seconds: Some(120),
        ..ToolError::new(ErrorCode::OperationInProgress, "This conversion is being sent to its network now; it shows in ad-conversions.list once the network answers.")
    }
    .into()
}

fn event_of_row(row: &Row, who: Option<&Who>, now: i64) -> Map<String, Value> {
    let value = field(row, "value_micros");
    let mut event = Map::new();
    event.insert("eventId".into(), json!(value_string(field(row, "event_id"))));
    event.insert("name".into(), json!(value_string(field(row, "name"))));
    event.insert("at".into(), json!(iso_or_null(field(row, "happened_at")).unwrap_or_else(|| iso_ms(now))));
    event.insert("valueMicros".into(), if value.is_null() { Value::Null } else { js_number_value(number(value)) });
    event.insert("currency".into(), field(row, "currency").as_str().map_or(Value::Null, |s| json!(s)));
    event.insert("person".into(), json!({ "emailSha256": who.and_then(|w| w.email.clone()), "phoneSha256": who.and_then(|w| w.phone.clone()) }));
    event.insert("clickId".into(), field(row, "click_id").as_str().map_or(Value::Null, |s| json!(s)));
    event
}

enum Reached {
    Busy,
    Got { out: Option<Outgoing>, trouble: Option<Value> },
}

async fn reach(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, account: &Row, row: &Row, who: Option<&Who>) -> Result<Reached, Error> {
    let link = match connection(Some(ctx), db, nets, account, false).await {
        Ok(link) => link,
        Err(error) => return Ok(Reached::Got { out: None, trouble: Some(answer_json(Answer::Threw(error.into()))) }),
    };
    if !claim_on_account(ctx, db, place, &id_of(account), &format!("conversion:{}", value_string(field(row, "event_id")))).await? {
        return Ok(Reached::Busy);
    }
    let lead = match field(row, "contact_id").as_str() {
        Some(contact_id) => lead_of(db, place, &id_of(account), contact_id, field(row, "happened_at"), field(row, "created_at")).await?,
        None => None,
    };
    let mut event = event_of_row(row, who, ctx.now());
    if let Some(dataset) = field(account, "dataset_ref").as_str() {
        event.insert("datasetRef".into(), json!(dataset));
    }
    if let Some(lead) = lead {
        event.insert("leadRef".into(), lead);
    }
    Ok(Reached::Got { out: Some(Outgoing { network: link.network, token: link.token, ref_: link.ref_, event: Value::Object(event) }), trouble: None })
}

async fn lead_of(db: &Db, place: &Place, ad_account_id: &str, contact_id: &str, happened_at: &Value, kept_at: &Value) -> Result<Option<Value>, Error> {
    let found = db
        .query(
            "SELECT l.external_ref FROM ad_leads l JOIN ad_lead_forms f ON f.sub_account_id = l.sub_account_id AND f.account_id = l.account_id AND f.id = l.form_id
      WHERE l.sub_account_id = $1 AND l.account_id = $2 AND f.ad_account_id = $3 AND l.contact_id = $4 AND l.status = 'added'
        AND l.answered_at <= $5 AND ($6::timestamptz IS NULL OR l.answered_at <= $6)
      ORDER BY l.answered_at DESC LIMIT 1",
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from(ad_account_id),
                Param::from(contact_id),
                Param::from_value(&json!(iso_or_null(happened_at).map_or(happened_at.clone(), Value::String))),
                Param::from_value(&json!(iso_or_null(kept_at).map_or(kept_at.clone(), Value::String))),
            ],
        )
        .await?;
    Ok(found.first().map(row_of).map(|r| field(&r, "external_ref").clone()))
}

async fn kept_as(db: &Db, place: &Place, ad_account_id: &str, event_id: &str) -> Result<Option<Row>, Error> {
    Ok(db
        .query(
            "SELECT * FROM ad_conversions WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND event_id = $4",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(ad_account_id), Param::from(event_id)],
        )
        .await?
        .first()
        .map(row_of))
}

async fn conversion_row(db: &Db, place: &Place, id: &str) -> Result<Option<Row>, Error> {
    Ok(db
        .query(
            "SELECT * FROM ad_conversions WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id)],
        )
        .await?
        .first()
        .map(row_of))
}

async fn prepare(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, ask: Ask) -> Result<Prepared, Error> {
    let account_id = id_of(&ask.account);
    if let Some(existing) = kept_as(db, place, &account_id, &ask.event_id).await? {
        return Ok(Prepared::Existing(existing));
    }
    let kinds = kinds_of(nets, &ask.account);
    let who = match &ask.contact_id {
        Some(contact_id) => who_is(ctx, contact_id, kinds.as_deref()).await?,
        None => None,
    };
    let click_id = ask.click_id.clone().or_else(|| who.as_ref().and_then(|w| w.click_id.clone()));
    let base = obj(vec![
        ("id", json!(madops_base::ids::new_id())),
        ("ad_account_id", json!(account_id)),
        ("event_id", json!(ask.event_id)),
        ("name", json!(ask.name)),
        ("contact_id", json!(ask.contact_id)),
        ("happened_at", json!(ask.at)),
        ("value_micros", ask.value_micros.clone()),
        ("currency", ask.currency.clone()),
        ("click_id", json!(click_id)),
    ]);
    let unread = ask.contact_id.is_some() && who.is_none();
    let refused = match (&ask.contact_id, &who) {
        (Some(contact_id), Some(w)) => !tracking_allowed(ctx, contact_id, w.country.as_deref()).await?,
        _ => false,
    };
    if unread || refused {
        let mut values = base;
        values.insert("status".into(), json!("skipped"));
        values.insert("reason".into(), json!(if unread { GONE.to_owned() } else { no_consent(who.as_ref().and_then(|w| w.country.as_deref())) }));
        return Ok(Prepared::Skip { account: ask.account, values });
    }
    match reach(ctx, db, place, nets, &ask.account, &base, who.as_ref()).await? {
        Reached::Busy => Ok(Prepared::Busy),
        Reached::Got { out, trouble } => {
            if out.is_some()
                && let Some(meanwhile) = kept_as(db, place, &account_id, &ask.event_id).await?
            {
                return Ok(Prepared::Existing(meanwhile));
            }
            Ok(Prepared::Try { account: ask.account, values: base, out, trouble })
        }
    }
}

async fn send_conversions(outgoing: Vec<Outgoing>) -> Result<Value, Error> {
    let mut out = Vec::new();
    for o in &outgoing {
        out.push(answer_json(Answer::of(o.network.call("sendConversion", vec![json!(o.token), json!(o.ref_), o.event.clone()]).await)));
    }
    Ok(Value::Array(out))
}

fn revoked_by(ctx: &Ctx, place: &Place, nets: &AdNets, account: &Row, answer: Option<&Value>) {
    if let Some(answer) = answer
        && answer["ok"].as_bool() != Some(true)
        && threw(answer).is_none()
        && answer["revoked"].as_bool() == Some(true)
    {
        ad_account_revoked(ctx, place, nets, account, &value_string(&answer["reason"]));
    }
}

fn after_try(ctx: &Ctx, answer: &Value, attempts: i64) -> Row {
    let reason = answer.get("reason").cloned().unwrap_or(Value::Null);
    if answer["ok"].as_bool() == Some(true) {
        let or_null = |k: &str| answer.get(k).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null);
        return obj(vec![
            ("status", json!("sent")),
            ("reason", Value::Null),
            ("attempts", json!(attempts)),
            ("sent_at", json!(iso_ms(ctx.now()))),
            ("received", or_null("received")),
            ("messages", or_null("messages")),
            ("trace", or_null("trace")),
        ]);
    }
    let again = threw(answer).is_some() || answer["retry"].as_bool() == Some(true) || answer["revoked"].as_bool() == Some(true);
    if again && attempts < MAX_ATTEMPTS {
        return obj(vec![("status", json!("retrying")), ("reason", reason), ("attempts", json!(attempts))]);
    }
    obj(vec![("status", json!(if again { "failed" } else { "rejected" })), ("reason", reason), ("attempts", json!(attempts))])
}

async fn record_first(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, prepared: &Prepared, answer: Option<&Value>) -> Result<(Row, bool), Error> {
    let (account, values, tried) = match prepared {
        Prepared::Skip { account, values } => (account, values, None),
        Prepared::Try { account, values, trouble, .. } => {
            revoked_by(ctx, place, nets, account, answer);
            (account, values, Some(trouble.clone().or_else(|| answer.cloned()).unwrap_or_else(not_sent)))
        }
        _ => return Err(Error::other("Nothing to record.")),
    };
    if let Some(there) = kept_as(db, place, &id_of(account), &value_string(field(values, "event_id"))).await? {
        return Ok((there, false));
    }
    let mut all = values.clone();
    if let Some(tried) = &tried {
        all.extend(after_try(ctx, tried, 1));
    }
    let row = insert_row(db, place, &CONVERSION, &all).await?;
    log_change(ctx, &CONVERSION, None, &row);
    if tried.is_some() {
        follow_up(ctx, db, account, &row).await?;
    }
    Ok((row, true))
}

async fn follow_up(ctx: &Ctx, db: &Db, account: &Row, after: &Row) -> Result<(), Error> {
    let attempts = match field(after, "attempts") {
        Value::Null => 0.0,
        v => number(v),
    };
    let status = field(after, "status").as_str();
    if status == Some("retrying") {
        plan_retry(ctx, db, &id_of(after), attempts as i64).await?;
    }
    if status == Some("failed") {
        let reason = field(after, "reason").as_str().unwrap_or("The network did not take it.");
        ctx.activity.event(BusinessEventInput::new(
            "marketing.ad-conversion.failed",
            obj(vec![
                ("conversionId", json!(id_of(after))),
                (
                    "attention",
                    json!({
                        "key": format!("ad-conversions-failing:ad-account:{}", id_of(account)),
                        "kind": "ad-conversions-failing",
                        "title": format!("Conversions are not reaching {}", value_string(field(account, "name"))),
                        "detail": reason,
                        "about": { "kind": AD_ACCOUNT.kind, "id": id_of(account) },
                        "fix": { "label": "Check the ad account", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), "settings/ad-accounts") },
                        "right": { "module": MARKETING, "action": "manage-settings" },
                    }),
                ),
            ]),
        ));
    }
    Ok(())
}

async fn plan_retry(ctx: &Ctx, db: &Db, conversion_id: &str, attempts: i64) -> Result<(), Error> {
    let now = ctx.now();
    schedule_event(
        db,
        &ScheduledEventInput {
            data: Some(obj(vec![("conversionId", json!(conversion_id))])),
            now: Some(now),
            tool: Some(RETRY_TOOL.into()),
            ..ScheduledEventInput::new(format!("{RETRY_TOOL}:{conversion_id}"), "ad-conversions.retry-due", now + RETRY_MS * attempts.max(1))
        },
    )
    .await
}

async fn sent_outside(ctx: &Ctx, outgoing: Vec<Outgoing>) -> Result<Vec<Value>, Error> {
    if outgoing.is_empty() {
        return Ok(Vec::new());
    }
    let answers = outside(ctx, again(OutsideAgain::ChecksFirst), move || send_conversions(outgoing)).await?;
    Ok(answers.as_array().cloned().unwrap_or_default())
}

async fn ad_conversions_configure(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let account = ad_account_here(&ctx, db, &place, &nets, &value_string(&input["adAccountId"]), false).await?;
    let mut events: Vec<String> = input["events"].as_array().map(|e| e.iter().map(value_string).collect()).unwrap_or_default();
    events.sort();
    events.dedup();
    let before = db
        .query(
            "SELECT * FROM ad_conversion_settings WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 FOR UPDATE",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id_of(&account))],
        )
        .await?
        .first()
        .map(row_of);
    let out = json!({ "adAccountId": id_of(&account), "events": events });
    let Some(before) = before else {
        let row = insert_row(db, &place, &CONVERSION_SETTINGS, &obj(vec![("id", json!(madops_base::ids::new_id())), ("ad_account_id", json!(id_of(&account))), ("events", json!(events))])).await?;
        log_change(&ctx, &CONVERSION_SETTINGS, None, &row);
        return Ok(out);
    };
    let (_, changed) = change_row(&ctx, db, &place, &CONVERSION_SETTINGS, &before, &obj(vec![("events", json!(events))]), false).await?;
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn ad_conversions_send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let first = db_of(&ctx)?;
    let nets = ad_networks_of(&ctx).await?;
    let account = ad_account_here(&ctx, first, &place, &nets, &value_string(&input["adAccountId"]), false).await?;
    let contact_id = value_string(&input["contactId"]);
    if let CallResult::Err(error) = ctx.tools().call(CONTACT_READ, json!({ "id": contact_id })).await? {
        if matches!(error.code, ErrorCode::NotFound | ErrorCode::Forbidden) {
            return Err(ToolError { fields: Some(vec![FieldProblem { path: "contactId".into(), message: "Not found.".into() }]), ..ToolError::new(ErrorCode::NotFound, "Not found.") }.into());
        }
        return Err(error.into());
    }
    if input.get("valueMicros").is_none() != input.get("currency").is_none() {
        return Err(invalid(if input.get("currency").is_none() { "currency" } else { "valueMicros" }, "A value goes with its currency.").into());
    }
    let now_iso = iso_ms(ctx.now());
    let name = value_string(&input["name"]);
    let event_id = match input.get("eventId").and_then(Value::as_str) {
        Some(e) => e.to_owned(),
        None => format!("{}:{contact_id}:{}", NOT_SLUG.replace_all(&name.to_lowercase(), "-"), js_slice(&now_iso, 0, Some(10))),
    };
    let prepared = prepare(
        &ctx,
        first,
        &place,
        &nets,
        Ask {
            account,
            event_id,
            name,
            contact_id: Some(contact_id),
            at: now_iso,
            value_micros: input.get("valueMicros").cloned().unwrap_or(Value::Null),
            currency: input.get("currency").cloned().unwrap_or(Value::Null),
            click_id: input.get("clickId").and_then(Value::as_str).map(str::to_owned),
        },
    )
    .await?;
    let out = match &prepared {
        Prepared::Existing(row) => return Ok(kept(&ctx, conversion_out(row))),
        Prepared::Busy => return Err(sending_now()),
        Prepared::Try { out, .. } => out.clone(),
        Prepared::Skip { .. } => None,
    };
    let answers = sent_outside(&ctx, out.into_iter().collect()).await?;
    let (row, fresh) = record_first(&ctx, db_of(&ctx)?, &place, &nets, &prepared, answers.first()).await?;
    Ok(if fresh { conversion_out(&row) } else { kept(&ctx, conversion_out(&row)) })
}

async fn ad_conversions_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    if let Some(id) = input.get("adAccountId").and_then(Value::as_str) {
        ad_account_here(&ctx, db, &place, &nets, id, false).await?;
    }
    let found = rows_of(
        &db.query(
            "SELECT * FROM ad_conversions WHERE sub_account_id = $1 AND account_id = $2 AND ($3::uuid IS NULL OR ad_account_id = $3) AND ($4::uuid IS NULL OR contact_id = $4) ORDER BY created_at DESC, id DESC LIMIT $5",
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from_value(input.get("adAccountId").unwrap_or(&Value::Null)),
                Param::from_value(input.get("contactId").unwrap_or(&Value::Null)),
                Param::from_value(input.get("limit").unwrap_or(&json!(50))),
            ],
        )
        .await?,
    );
    let contacts: Vec<String> = found.iter().filter_map(|r| field(r, "contact_id").as_str().map(str::to_owned)).collect();
    let hidden = unseen_ids(&ctx, &place, &contacts).await?;
    let shown: Vec<Value> = found.iter().filter(|r| field(r, "contact_id").as_str().is_none_or(|c| !hidden.contains(c))).map(conversion_out).collect();
    Ok(json!({ "conversions": shown }))
}

async fn ad_conversions_retry(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let event: DueEvent = serde_json::from_value(input.clone()).map_err(|e| Error::other(e.to_string()))?;
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, json!({ "conversionId": null, "status": "none" })));
    }
    let given = &input["data"]["conversionId"];
    if !(given.is_string() && ID.parse(given).is_ok()) {
        return Ok(kept(&ctx, json!({ "conversionId": null, "status": "none" })));
    }
    let id = value_string(given);
    let status_of = |row: Option<&Row>| row.and_then(|r| field(r, "status").as_str().map(str::to_owned)).unwrap_or_else(|| "none".into());
    let found = conversion_row(db, &place, &id).await?;
    let row = match found {
        Some(row) if field(&row, "status").as_str() == Some("retrying") => row,
        other => return Ok(kept(&ctx, json!({ "conversionId": id, "status": status_of(other.as_ref()) }))),
    };
    let account = db
        .query(
            "SELECT * FROM ad_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(value_string(field(&row, "ad_account_id")))],
        )
        .await?
        .first()
        .map(row_of);
    let Some(account) = account else { return Ok(kept(&ctx, json!({ "conversionId": id, "status": "retrying" }))) };
    let contact_id = field(&row, "contact_id").as_str().map(str::to_owned);
    let kinds = kinds_of(&nets, &account);
    let who = match &contact_id {
        Some(c) => who_is(&ctx, c, kinds.as_deref()).await?,
        None => None,
    };
    if let Some(contact_id) = &contact_id {
        let allowed = match &who {
            None => false,
            Some(w) => tracking_allowed(&ctx, contact_id, w.country.as_deref()).await?,
        };
        if !allowed {
            let reason = match &who {
                None => GONE.to_owned(),
                Some(w) => no_consent(w.country.as_deref()),
            };
            let (after, _) = change_row(&ctx, db, &place, &CONVERSION, &row, &obj(vec![("status", json!("skipped")), ("reason", json!(reason))]), false).await?;
            return Ok(json!({ "conversionId": id, "status": value_string(field(&after, "status")) }));
        }
    }
    let attempts = match field(&row, "attempts") {
        Value::Null => 0,
        v => number(v) as i64,
    } + 1;
    let (out, trouble) = match reach(&ctx, db, &place, &nets, &account, &row, who.as_ref()).await? {
        Reached::Busy => {
            plan_retry(&ctx, db, &id, attempts).await?;
            return Ok(kept(&ctx, json!({ "conversionId": id, "status": "retrying" })));
        }
        Reached::Got { out, trouble } => {
            if trouble.is_none() {
                plan_retry(&ctx, db, &id, attempts).await?;
            }
            (out, trouble)
        }
    };
    let answers = sent_outside(&ctx, out.into_iter().collect()).await?;
    revoked_by(&ctx, &place, &nets, &account, answers.first());
    let tx = db_of(&ctx)?;
    let now = match conversion_row(tx, &place, &id).await? {
        Some(row) if field(&row, "status").as_str() == Some("retrying") => row,
        other => return Ok(kept(&ctx, json!({ "conversionId": id, "status": status_of(other.as_ref()) }))),
    };
    let tried = trouble.or_else(|| answers.first().cloned()).unwrap_or_else(not_sent);
    let (after, _) = change_row(&ctx, tx, &place, &CONVERSION, &now, &after_try(&ctx, &tried, attempts), false).await?;
    follow_up(&ctx, tx, &account, &after).await?;
    Ok(json!({ "conversionId": id, "status": value_string(field(&after, "status")) }))
}

struct Captured {
    kind: &'static str,
    event_id: String,
    name: &'static str,
    contact_id: Option<String>,
    at: String,
    value_micros: Value,
    currency: Value,
}

async fn event_of(ctx: &Ctx, input: &Value) -> Result<Option<Captured>, Error> {
    let at = iso_ms(ctx.now());
    let Some(id) = input["recordId"].as_str().map(str::to_owned) else { return Ok(None) };
    let read = |tool: &'static str| {
        let id = id.clone();
        async move {
            Ok::<Option<Value>, Error>(match ctx.tools().call(tool, json!({ "id": id })).await? {
                CallResult::Ok { data, .. } => Some(data),
                CallResult::Err(_) => None,
            })
        }
    };
    let micros_of = |v: &Value| if v.is_number() { v.clone() } else { Value::Null };
    let currency_of = |micros: &Value, c: &Value| if micros.is_null() || !c.is_string() { Value::Null } else { c.clone() };
    let contact_of = |v: &Value| v.as_str().map(str::to_owned);
    Ok(match input["type"].as_str() {
        Some("opportunities.status-changed") => {
            let Some(o) = read(OPPORTUNITY_READ).await? else { return Ok(None) };
            if o["status"].as_str() != Some("won") {
                return Ok(None);
            }
            let micros = micros_of(&o["value"]["amountMicros"]);
            let closed = match o["closedOn"].as_str().filter(|d| DATE.is_match(d)) {
                Some(day) => format!("{day}T12:00:00.000Z"),
                None => at,
            };
            Some(Captured { kind: "opportunity-won", event_id: format!("opportunity-won:{id}"), name: "Purchase", contact_id: contact_of(&o["contactId"]), at: closed, currency: currency_of(&micros, &o["value"]["currency"]), value_micros: micros })
        }
        Some("calendars.booking.created") => {
            let Some(b) = read(BOOKING_READ).await? else { return Ok(None) };
            let contact_id = contact_of(&b["contactId"]).or_else(|| contact_of(&b["booking"]["contactId"]));
            Some(Captured { kind: "booking", event_id: format!("booking:{id}"), name: "Schedule", contact_id, at, value_micros: Value::Null, currency: Value::Null })
        }
        Some("payments.payment.succeeded") => {
            if input["recordKind"].as_str() != Some("payment") {
                return Ok(None);
            }
            let Some(p) = read(PAYMENT_READ).await? else { return Ok(None) };
            if p["status"].as_str() != Some("succeeded") {
                return Ok(None);
            }
            let micros = micros_of(&p["amount"]["amountMicros"]);
            let paid = p["paidAt"].as_str().and_then(date_parse).map_or(at, iso_ms);
            Some(Captured { kind: "payment", event_id: format!("payment:{id}"), name: "Purchase", contact_id: contact_of(&p["contactId"]), at: paid, currency: currency_of(&micros, &p["amount"]["currency"]), value_micros: micros })
        }
        Some("sites.form.submitted") => {
            if input["recordKind"].as_str() != Some("contact") {
                return Ok(None);
            }
            Some(Captured { kind: "form-lead", event_id: format!("form-lead:{}", value_string(&input["eventId"])), name: "Lead", contact_id: Some(id), at, value_micros: Value::Null, currency: Value::Null })
        }
        _ => None,
    })
}

async fn ad_conversions_capture(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let Some(ev) = event_of(&ctx, &input).await? else { return Ok(kept(&ctx, json!({ "sent": 0 }))) };
    let settings = rows_of(
        &db.query(
            "SELECT s.*, a.status AS account_status FROM ad_conversion_settings s JOIN ad_accounts a ON a.sub_account_id = s.sub_account_id AND a.account_id = s.account_id AND a.id = s.ad_account_id WHERE s.sub_account_id = $1 AND s.account_id = $2 AND $3 = ANY (s.events) ORDER BY s.ad_account_id",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(ev.kind)],
        )
        .await?,
    );
    let mut prepared: Vec<Prepared> = Vec::new();
    for s in &settings {
        let account = db
            .query(
                "SELECT * FROM ad_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(value_string(field(s, "ad_account_id")))],
            )
            .await?
            .first()
            .map(row_of);
        let Some(account) = account.filter(|a| field(a, "status").as_str() != Some("disconnected")) else { continue };
        let got = prepare(
            &ctx,
            db,
            &place,
            &nets,
            Ask {
                account,
                event_id: ev.event_id.clone(),
                name: ev.name.to_owned(),
                contact_id: ev.contact_id.clone(),
                at: ev.at.clone(),
                value_micros: ev.value_micros.clone(),
                currency: ev.currency.clone(),
                click_id: None,
            },
        )
        .await?;
        match got {
            Prepared::Busy => return Err(sending_now()),
            Prepared::Existing(_) => {}
            other => prepared.push(other),
        }
    }
    let mut outgoing: Vec<Outgoing> = Vec::new();
    let mut slots: Vec<Option<usize>> = Vec::new();
    for p in &prepared {
        match p {
            Prepared::Try { out: Some(o), .. } => {
                slots.push(Some(outgoing.len()));
                outgoing.push(o.clone());
            }
            _ => slots.push(None),
        }
    }
    let answers = sent_outside(&ctx, outgoing).await?;
    let tx = db_of(&ctx)?;
    let mut sent = 0;
    for (p, slot) in prepared.iter().zip(slots) {
        let answer = slot.and_then(|i| answers.get(i));
        let (_, fresh) = record_first(&ctx, tx, &place, &nets, p, answer).await?;
        if fresh {
            sent += 1;
        }
    }
    let out = json!({ "sent": sent });
    Ok(if sent == 0 { kept(&ctx, out) } else { out })
}

pub fn conversion_tools() -> Vec<Tool> {
    vec![
        // ad-conversions.configure
        record_tool(Tool {
            name: "ad-conversions.configure",
            title: "Choose which events go to an ad network",
            description: "Chooses which events go to an ad account as conversions: form-lead (a form answered by a Contact), booking, opportunity-won and payment (a payment that succeeded). Each then goes once, with hashed identifiers, the ad click id when known, and its value and currency. Undo puts the earlier choice back.",
            input: z::object([("adAccountId", ID.clone()), ("events", z::array(z::enumeration(&["form-lead", "booking", "opportunity-won", "payment"])).max(4))]),
            output: z::object([("adAccountId", ID.clone()), ("events", z::array(z::enumeration(&["form-lead", "booking", "opportunity-won", "payment"])))]),
            tables: vec!["ad_conversion_settings"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad account and Contacts.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID, "events": ["opportunity-won"] })],
            handler: handler(ad_conversions_configure),
            ..Tool::default()
        }),
        // ad-conversions.send
        record_tool(Tool {
            name: "ad-conversions.send",
            title: "Send a conversion to an ad network",
            description: "Sends one conversion for a Contact to an ad account (a workflow step can): its name, value and currency, with hashed email and phone and the ad click id when known, under an event id (one is made from the name and Contact when absent) so it goes once. Where the Contact's country needs consent for tracking, it goes only with it, else it is kept as skipped with why. A rejection is kept with the network's reason and never retried; a timeout is retried with the same event id.",
            input: z::object([
                ("adAccountId", names_id(NamedBy::Read("ad-accounts.get".into()))),
                ("contactId", RECORD_ID.clone()),
                ("name", z::string().trim().min(1).max(100)),
                ("valueMicros", z::number().int().gte(0).lte(1000000000000000.0).optional()),
                ("currency", z::string().regex("^[A-Z]{3}$", None).optional()),
                ("eventId", z::string().trim().min(1).max(200).optional()),
                ("clickId", z::string().trim().min(1).max(500).optional()),
            ]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("eventId", z::string()), ("name", z::string()), ("contactId", ID.clone().nullable()), ("happenedAt", instant()), ("valueMicros", z::number().nullable()), ("currency", z::string().nullable()), ("clickId", z::string().nullable()), ("status", z::enumeration(&["sent", "rejected", "retrying", "failed", "skipped"])), ("reason", z::string().nullable()), ("attempts", z::number().int()), ("received", z::number().int().nullable()), ("messages", z::array(z::string())), ("trace", z::string().nullable())]),
            tables: vec!["ad_conversions", "ad_accounts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A conversion that reached the network stays there."),
            permission: Permission { module: "marketing", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad account and Contacts.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID, "contactId": EXAMPLE_ID, "name": "Purchase", "valueMicros": 1000000000, "currency": "USD" })],
            includes: vec!["contacts.get", "contacts.addresses.get", "attribution.get", "consent.list"],
            handler: handler(ad_conversions_send),
            ..Tool::default()
        }),
        // ad-conversions.list
        record_tool(Tool {
            name: "ad-conversions.list",
            title: "List conversions sent to ad networks",
            description: "Conversions sent (or skipped, rejected, retrying) to an ad account, newest first, with why. A sent one carries the network's answer: the events it says it received (null when it does not say) and its messages; one it received none of, or answered with messages, may not count there. Those of Contacts your Role does not show are left out.",
            input: z::object([("adAccountId", ID.clone().optional()), ("contactId", ID.clone().optional()), ("limit", z::coerce_number().int().gte(1).lte(200).optional())]),
            output: z::object([("conversions", z::array(z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("eventId", z::string()), ("name", z::string()), ("contactId", ID.clone().nullable()), ("happenedAt", instant()), ("valueMicros", z::number().nullable()), ("currency", z::string().nullable()), ("clickId", z::string().nullable()), ("status", z::enumeration(&["sent", "rejected", "retrying", "failed", "skipped"])), ("reason", z::string().nullable()), ("attempts", z::number().int()), ("received", z::number().int().nullable()), ("messages", z::array(z::string())), ("trace", z::string().nullable())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad account and Contacts.") },
            examples: vec![json!({  })],
            handler: handler(ad_conversions_list),
            ..Tool::default()
        }),
        // ad-conversions.retry
        record_tool(Tool {
            name: "ad-conversions.retry",
            title: "Send a conversion again",
            description: "For the platform's timers only: a conversion the network timed out on goes again with the same event id.",
            input: due_event(),
            output: z::object([("conversionId", ID.clone().nullable()), ("status", z::string())]),
            tables: vec!["ad_conversions", "ad_accounts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A conversion that reached the network stays there."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "marketing", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad account and Contacts.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "ad-conversions.retry-due", "recordKind": null, "recordId": null, "data": { "conversionId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-18T10:00:00.000Z" })],
            platform_calls: vec!["contacts.addresses.get", "attribution.get", "consent.list"],
            handler: handler(ad_conversions_retry),
            ..Tool::default()
        }),
        // ad-conversions.capture
        record_tool(Tool {
            name: "ad-conversions.capture",
            title: "Send the chosen events as conversions",
            description: "The platform's own job: a form's new lead, an appointment, an Opportunity won or a payment that succeeded goes as a conversion to each ad account that chose that event, once per event, read from its own module.",
            input: z::object([("eventId", z::uuid()), ("type", z::string().min(1)), ("recordKind", z::string().min(1).nullable()), ("recordId", z::uuid().nullable()), ("missed", z::boolean().optional())]),
            output: z::object([("sent", z::number().int())]),
            tables: vec!["ad_conversions", "ad_accounts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A conversion that reached the network stays there."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "marketing", action: RoleAction::Send },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad account and Contacts.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "opportunities.status-changed", "recordKind": "opportunity", "recordId": EXAMPLE_ID })],
            platform_calls: vec!["contacts.addresses.get", "attribution.get", "consent.list", "opportunities.get", "calendars.bookings.get", "payments.payments.get"],
            on_events: vec!["opportunities.status-changed", "calendars.booking.created", "sites.form.submitted", "payments.payment.succeeded"],
            handler: handler(ad_conversions_capture),
            ..Tool::default()
        }),
    ]
}

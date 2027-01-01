// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use madops_base::runtime::operations::operation_token;
use madops_base::context::{Ctx, OutsideAgain, OutsideOptions};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ToolError};
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::kit::usage::{UsageWhere, record_usage};
use madops_base::params;
use madops_base::record::{EXAMPLE_ID, Place, db_of, derived_id, forbidden, lock_key, place_of, record_tool, rows};
use madops_base::shared::js;
use madops_base::shared::wallet_refusal::wallet_refused;
use madops_base::tool::{ActionClass, CostEstimate, HeldReservation, Permission, ReserveRequest, RoleAction, Spends, Tool, estimate_at, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::common::address_at;
use crate::objects::{REPLY_SETTINGS, VALIDATION, VALIDATION_SETTINGS, load_row, log_change_json};
use crate::providers::email;
use crate::schemas::{money, reply_settings, validation_result, validation_settings as validation_settings_schema};

pub const VALIDATION_PRICE_MICROS: i64 = 12_000;
pub const VALIDATION_ITEM: &str = "email.validation";
pub const RECHECK_AFTER_DAYS: i64 = 30;
pub const NOT_AVAILABLE: &str = "Address checks are not available on this server.";
pub const NOT_AVAILABLE_NEXT: &str = "A validation provider must be set up on the server first; email-validation.settings.get answers available once it is.";
const DAY: i64 = 86_400_000;

async fn settings_row(db: &Db, place: &Place, table: &str, lock: bool) -> Result<Value, Error> {
    let id = derived_id(&[table, &place.account_id, &place.sub_account_id]);
    if lock {
        db.query(
            &format!("INSERT INTO {table} (sub_account_id, account_id, id) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING"),
            params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()],
        )
        .await?;
    }
    let kind = if table == "email_reply_settings" { &REPLY_SETTINGS } else { &VALIDATION_SETTINGS };
    if let Some(row) = load_row(db, place, kind, &id, lock).await? {
        return Ok(row.to_json());
    }
    Ok(if table == "email_reply_settings" {
        json!({ "id": id, "version": 0, "forward_copy_to": null })
    } else {
        json!({ "id": id, "version": 0, "enabled": false, "risky": "send", "recheck_after_days": RECHECK_AFTER_DAYS })
    })
}

pub async fn reply_settings_out(db: &Db, place: &Place, row: &Value) -> Result<Value, Error> {
    let domains = rows(
        db,
        "SELECT id, reply_domain FROM email_domains WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY created_at, id",
        params![place.sub_account_id.as_str(), place.account_id.as_str()],
    )
    .await?;
    Ok(json!({
        "forwardCopyTo": row.get("forward_copy_to").cloned().unwrap_or(Value::Null),
        "replyDomains": domains.iter().map(|d| json!({ "domainId": d.value("id"), "replyDomain": d.value("reply_domain") })).collect::<Vec<_>>(),
        "neutralReplyDomain": email().zones().neutral_reply_domain,
    }))
}

#[derive(Clone, Debug)]
pub struct ValidationSettings {
    pub enabled: bool,
    pub risky: &'static str,
    pub recheck_after_days: i64,
    pub available: bool,
    pub price_micros: Option<i64>,
}

impl ValidationSettings {
    fn out(&self) -> Value {
        json!({ "enabled": self.enabled, "risky": self.risky, "recheckAfterDays": self.recheck_after_days, "available": self.available, "priceMicros": self.price_micros })
    }
}

fn validation_out(row: &Value) -> ValidationSettings {
    let days = match row.get("recheck_after_days") {
        Some(Value::Number(n)) => n.as_f64().map_or(RECHECK_AFTER_DAYS, |f| f as i64),
        Some(Value::String(s)) => js::number(s) as i64,
        _ => RECHECK_AFTER_DAYS,
    };
    ValidationSettings {
        enabled: row.get("enabled") == Some(&Value::Bool(true)),
        risky: if row.get("risky").and_then(Value::as_str) == Some("skip") { "skip" } else { "send" },
        recheck_after_days: days,
        available: email().validation().is_some(),
        price_micros: Some(VALIDATION_PRICE_MICROS),
    }
}

pub async fn validation_settings(db: &Db, place: &Place) -> Result<ValidationSettings, Error> {
    Ok(validation_out(&settings_row(db, place, "email_validation_settings", false).await?))
}

async fn check_price(ctx: &Ctx) -> Result<Option<(i64, String)>, Error> {
    let ours = Some((madops_base::pricing::our_price(ctx, VALIDATION_ITEM, VALIDATION_PRICE_MICROS).await?, "USD".to_owned()));
    let shown = ctx.services.shown_prices(&[(VALIDATION_ITEM.to_owned(), 1.0)], vec![ours.clone()]).await?;
    Ok(match shown {
        Some(list) => list.into_iter().next().flatten(),
        None => ours,
    })
}

async fn shown_settings(ctx: &Ctx, settings: ValidationSettings) -> Result<Value, Error> {
    let each = check_price(ctx).await?;
    let mut out = settings.out();
    out["priceMicros"] = match each {
        Some((amount, currency)) if currency == "USD" => json!(amount),
        _ => Value::Null,
    };
    Ok(out)
}

async fn kept_checks(db: &Db, place: &Place, addresses: &[String], recheck_after_days: i64, now: i64) -> Result<BTreeMap<String, Value>, Error> {
    if addresses.is_empty() {
        return Ok(BTreeMap::new());
    }
    let found = rows(
        db,
        "SELECT address, result, reason, checked_at FROM email_validations
      WHERE sub_account_id = $1 AND account_id = $2 AND address = ANY ($3::text[]) AND result <> 'unknown' AND checked_at > $4",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(addresses), Param::from(iso_ms(now - recheck_after_days * DAY))],
    )
    .await?;
    Ok(found.into_iter().map(|r| (r.string("address"), r.to_json())).collect())
}

pub struct Saved {
    pub charged: BTreeSet<String>,
    pub reused: BTreeMap<String, Value>,
}

async fn keep_answers(ctx: &Ctx, db: &Db, place: &Place, answers: &[Value], recheck_after_days: i64, now: i64) -> Result<Saved, Error> {
    let mut charged = BTreeSet::new();
    let mut previous: BTreeMap<String, Value> = BTreeMap::new();
    let known: Vec<&Value> = answers.iter().filter(|a| a.get("result").and_then(Value::as_str) != Some("unknown")).collect();
    if known.is_empty() {
        return Ok(Saved { charged, reused: previous });
    }
    let mut addresses: Vec<String> = known.iter().map(|a| a.get("address").and_then(Value::as_str).unwrap_or_default().to_owned()).collect();
    addresses.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    for address in &addresses {
        lock_key(db, &["email-validation", &place.sub_account_id, address]).await?;
    }
    let before = rows(
        db,
        "SELECT * FROM email_validations WHERE sub_account_id = $1 AND account_id = $2 AND address = ANY ($3::text[]) FOR UPDATE",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&addresses)],
    )
    .await?;
    for row in before {
        previous.insert(row.string("address"), row.to_json());
    }
    let records: Vec<Value> = known
        .iter()
        .map(|a| {
            let address = a.get("address").and_then(Value::as_str).unwrap_or_default();
            json!({ "id": derived_id(&["email-validation", &place.account_id, &place.sub_account_id, address]), "address": address, "result": a.get("result"), "reason": a.get("reason").cloned().unwrap_or(Value::Null) })
        })
        .collect();
    let kept = rows(
        db,
        "INSERT INTO email_validations AS v (sub_account_id, account_id, id, address, result, reason, checked_at)
     SELECT $1, $2, x.id, x.address, x.result, x.reason, $4 FROM jsonb_to_recordset($3::jsonb) AS x(id uuid, address text, result text, reason text)
     ON CONFLICT (sub_account_id, account_id, address) DO UPDATE SET result = excluded.result, reason = excluded.reason, checked_at = excluded.checked_at, version = v.version + 1
       WHERE v.result = 'unknown' OR v.checked_at <= $5
     RETURNING *",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::json(&Value::Array(records)),
            Param::from(iso_ms(now)),
            Param::from(iso_ms(now - recheck_after_days * DAY)),
        ],
    )
    .await?;
    for row in kept {
        let address = row.string("address");
        let after = row.to_json();
        log_change_json(ctx, &VALIDATION, previous.get(&address), &after);
        charged.insert(address.clone());
        previous.remove(&address);
    }
    Ok(Saved { charged, reused: previous })
}

fn answers_for(asked: &[String], answers: &[Value]) -> Vec<Value> {
    answers
        .iter()
        .map(|a| {
            let mut a = a.clone();
            let lowered = a.get("address").and_then(Value::as_str).map(js::to_lower).unwrap_or_default();
            a["address"] = json!(lowered);
            a
        })
        .filter(|a| a.get("address").and_then(Value::as_str).is_some_and(|address| asked.iter().any(|x| x == address)))
        .collect()
}

pub enum Checked {
    Result { result: String, checked_at: String, charged: bool },
    Refused { reason: String, message: String },
}

pub async fn check_address(ctx: &Ctx, db: &Db, place: &Place, address: &str, recheck_after_days: i64, now: i64) -> Result<Checked, Error> {
    if let Some(kept) = kept_checks(db, place, &[address.to_owned()], recheck_after_days, now).await?.remove(address) {
        return Ok(Checked::Result {
            result: kept.get("result").and_then(Value::as_str).unwrap_or("unknown").to_owned(),
            checked_at: kept.get("checked_at").and_then(Value::as_str).unwrap_or_default().to_owned(),
            charged: false,
        });
    }
    let Some(provider) = email().validation() else {
        return Ok(Checked::Result { result: "unknown".into(), checked_at: iso_ms(now), charged: false });
    };
    let hold = ctx.services.reserve(ReserveRequest { item: VALIDATION_ITEM.into(), units: 1.0, sub_account_id: None, hold_days: None }).await?;
    let hold_id = match &hold {
        Some(HeldReservation::Refused { reason, message, .. }) => return Ok(Checked::Refused { reason: reason.clone(), message: message.clone() }),
        Some(HeldReservation::Reserved { id, .. }) => Some(id.clone()),
        None => None,
    };
    let settle = |charged: bool| -> Result<(), Error> {
        if hold_id.is_none() && !charged {
            return Ok(());
        }
        let key = match &hold_id {
            None => format!("email:validation:{}:{now}", derived_id(&["email-validation", &place.account_id, &place.sub_account_id, address])),
            Some(id) => format!("email:validation:{id}"),
        };
        let mut usage = json!({ "key": key, "item": VALIDATION_ITEM, "quantity": if charged { 1 } else { 0 } });
        if let Some(id) = &hold_id {
            usage["reservationId"] = json!(id);
        }
        record_usage(&ctx.activity, &usage, UsageWhere::default())
    };
    let asked = vec![address.to_owned()];
    let answers = provider.check(&asked).await?;
    let Some(answer) = answers_for(&asked, &answers).into_iter().next() else {
        settle(false)?;
        return Ok(Checked::Result { result: "unknown".into(), checked_at: iso_ms(now), charged: false });
    };
    let saved = keep_answers(ctx, db, place, std::slice::from_ref(&answer), recheck_after_days, now).await?;
    let previous = saved.reused.get(address);
    let charged = previous.is_none() && saved.charged.contains(address);
    settle(charged)?;
    if let Some(previous) = previous {
        return Ok(Checked::Result {
            result: previous.get("result").and_then(Value::as_str).unwrap_or("unknown").to_owned(),
            checked_at: previous.get("checked_at").and_then(Value::as_str).unwrap_or_default().to_owned(),
            charged: false,
        });
    }
    Ok(Checked::Result { result: answer.get("result").and_then(Value::as_str).unwrap_or("unknown").to_owned(), checked_at: iso_ms(now), charged })
}

fn view() -> Permission {
    Permission { module: "email", action: RoleAction::View }
}

fn manage() -> Permission {
    Permission { module: "email", action: RoleAction::ManageSettings }
}

async fn reply_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = settings_row(db, &place, "email_reply_settings", false).await?;
    reply_settings_out(db, &place, &row).await
}

async fn reply_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let next = match input.get("forwardCopyTo").and_then(Value::as_str) {
        None => None,
        Some(text) if js::trim(text).is_empty() => None,
        Some(text) => Some(address_at("forwardCopyTo", text)?),
    };
    let current = settings_row(db, &place, "email_reply_settings", false).await?;
    if current.get("forward_copy_to").and_then(Value::as_str) == next.as_deref() {
        ctx.activity.keep();
        return reply_settings_out(db, &place, &current).await;
    }
    let before = settings_row(db, &place, "email_reply_settings", true).await?;
    let id = before.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
    db.query(
        "UPDATE email_reply_settings SET forward_copy_to = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), next],
    )
    .await?;
    let after = settings_row(db, &place, "email_reply_settings", false).await?;
    log_change_json(&ctx, &REPLY_SETTINGS, Some(&before), &after);
    reply_settings_out(db, &place, &after).await
}

async fn validation_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let settings = validation_settings(db_of(&ctx)?, &place_of(&ctx.tenant)?).await?;
    shown_settings(&ctx, settings).await
}

async fn validation_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let was = validation_out(&settings_row(db, &place, "email_validation_settings", false).await?);
    let enabled = input.get("enabled").and_then(Value::as_bool).unwrap_or(was.enabled);
    let risky = match input.get("risky").and_then(Value::as_str) {
        Some("skip") => "skip",
        Some(_) => "send",
        None => was.risky,
    };
    if enabled == was.enabled && risky == was.risky {
        ctx.activity.keep();
        return shown_settings(&ctx, was).await;
    }
    let before = settings_row(db, &place, "email_validation_settings", true).await?;
    let id = before.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
    db.query(
        "UPDATE email_validation_settings SET enabled = $4, risky = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), enabled, risky],
    )
    .await?;
    let after = settings_row(db, &place, "email_validation_settings", false).await?;
    log_change_json(&ctx, &VALIDATION_SETTINGS, Some(&before), &after);
    shown_settings(&ctx, validation_out(&after)).await
}

async fn run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(provider) = email().validation() else { return Err(forbidden(NOT_AVAILABLE, Some(NOT_AVAILABLE_NEXT)).into()) };
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let settings = validation_settings(db, &place).await?;
    let mut addresses: Vec<String> = Vec::new();
    for (i, raw) in input.get("addresses").and_then(Value::as_array).cloned().unwrap_or_default().iter().enumerate() {
        let address = address_at(&format!("addresses.{i}"), raw.as_str().unwrap_or_default())?;
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    let now = ctx.now();
    let kept = kept_checks(db, &place, &addresses, settings.recheck_after_days, now).await?;
    let need: Vec<String> = addresses.iter().filter(|a| !kept.contains_key(*a)).cloned().collect();
    let mut held: Option<(String, String)> = None;
    if !need.is_empty() {
        let hold = ctx.services.reserve(ReserveRequest { item: VALIDATION_ITEM.into(), units: need.len() as f64, sub_account_id: None, hold_days: None }).await?;
        match hold {
            Some(HeldReservation::Refused { reason, message, .. }) => {
                let message = if message.is_empty() { wallet_refused(&reason, None) } else { message };
                return Err(ToolError::wallet_refused(reason, message).into());
            }
            Some(HeldReservation::Reserved { id, item, .. }) => held = Some((id, item)),
            None => {}
        }
    }
    let answers = if need.is_empty() {
        Vec::new()
    } else {
        let asked = need.clone();
        let checker = Arc::clone(&provider);
        let answered = ctx
            .services
            .outside(
                Box::new(move |_caller| Box::pin(async move { checker.check(&asked).await.map(Value::Array) })),
                Some(OutsideOptions { limit_seconds: Some(300), again: Ok(OutsideAgain::Reads) }),
            )
            .await?;
        answers_for(&need, answered.as_array().map(Vec::as_slice).unwrap_or_default())
    };
    let at = ctx.now();
    let saved = keep_answers(&ctx, db, &place, &answers, settings.recheck_after_days, at).await?;
    let key = format!("email:validation-run:{}", ctx.operation_id.as_deref().map(|id| operation_token(&ctx.tenant, id)).or_else(|| held.as_ref().map(|(id, _)| id.clone())).unwrap_or_else(new_id));
    if let Some((id, item)) = &held {
        record_usage(&ctx.activity, &json!({ "key": key, "item": item, "quantity": saved.charged.len(), "reservationId": id }), UsageWhere::default())?;
    } else if !saved.charged.is_empty() {
        record_usage(&ctx.activity, &json!({ "key": key, "item": VALIDATION_ITEM, "quantity": saved.charged.len() }), UsageWhere::default())?;
    }
    let each = check_price(&ctx).await?;
    let results: Vec<Value> = addresses
        .iter()
        .map(|address| {
            if let Some(old) = kept.get(address).or_else(|| saved.reused.get(address)) {
                return json!({ "address": address, "result": old.get("result"), "reason": old.get("reason").cloned().unwrap_or(Value::Null), "checkedAt": old.get("checked_at"), "charged": false, "cost": null });
            }
            let fresh = answers.iter().rev().find(|a| a.get("address").and_then(Value::as_str) == Some(address.as_str()));
            let paid = saved.charged.contains(address);
            json!({
                "address": address,
                "result": fresh.and_then(|f| f.get("result")).cloned().unwrap_or(json!("unknown")),
                "reason": fresh.and_then(|f| f.get("reason")).cloned().unwrap_or(Value::Null),
                "checkedAt": iso_ms(at),
                "charged": paid,
                "cost": if paid { each.as_ref().map_or(Value::Null, |(amount, currency)| json!({ "amountMicros": amount, "currency": currency })) } else { Value::Null },
            })
        })
        .collect();
    if need.is_empty() {
        ctx.activity.event(madops_base::context::BusinessEventInput::new("email-validation.reused", madops_base::record::json_object(&json!({ "count": addresses.len() }))));
    }
    Ok(json!({ "results": results, "unanswered": need.len() as i64 - answers.len() as i64 }))
}

pub fn settings_tools() -> Vec<Tool> {
    let reply_get = record_tool(Tool {
        name: "email-reply-settings.get",
        title: "Read reply settings",
        description: "The address every reply to this Sub-account's email is also copied to (null for none), each sending domain's reply subdomain and our neutral reply domain.",
        input: z::object([]),
        output: reply_settings(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({})],
        handler: handler(reply_get),
        ..Tool::default()
    });
    let reply = record_tool(Tool {
        name: "email-reply-settings.update",
        title: "Set reply settings",
        description: "Sets the address every reply to this Sub-account's email is also copied to, or null for none. Shows each sending domain's reply subdomain and our neutral reply domain.",
        input: z::object([("forwardCopyTo", z::string().nullable())]),
        output: reply_settings(),
        tables: vec!["email_reply_settings"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        examples: vec![json!({ "forwardCopyTo": "owner@acme.example" }), json!({ "forwardCopyTo": null })],
        handler: handler(reply_update),
        ..Tool::default()
    });
    let validation_get_tool = record_tool(Tool {
        name: "email-validation.settings.get",
        title: "Read address validation",
        description: "Whether addresses are checked before bulk sends, whether a risky address still gets the email, how many days a result is reused before an address is checked again, and whether this server can check addresses at all (available) and at what price per address.",
        input: z::object([]),
        output: validation_settings_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({})],
        handler: handler(validation_get),
        ..Tool::default()
    });
    let validation = record_tool(Tool {
        name: "email-validation.settings.update",
        title: "Set address validation",
        description: "Turns checks of addresses before bulk sends on or off, and chooses whether a risky address still gets the email. Invalid addresses are skipped.",
        input: z::object([("enabled", z::boolean().optional()), ("risky", z::enumeration(&["send", "skip"]).optional())]),
        output: validation_settings_schema(),
        tables: vec!["email_validation_settings"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        examples: vec![json!({ "enabled": true }), json!({ "risky": "skip" })],
        handler: handler(validation_update),
        ..Tool::default()
    });
    let result = z::object([
        ("address", z::string()),
        ("result", validation_result()),
        ("reason", z::string().nullable()),
        ("checkedAt", z::bounded_instant()),
        ("charged", z::boolean()),
        ("cost", money().nullable()),
    ]);
    let run_tool = record_tool(Tool {
        name: "email-validation.run",
        title: "Check addresses",
        description: "Use this to check whether mail to email addresses would be delivered: valid, invalid, risky (a catch-all domain, a role or disposable address) or unknown, with the provider's reason. Each address the provider answers is charged to the Wallet; one checked within the recheck period answers that check again, free. An address the provider did not answer is unknown, uncharged, and counted in unanswered.",
        input: z::object([("addresses", z::array(z::string()).min(1).max(100))]),
        output: z::object([("results", z::array(result)), ("unanswered", z::number().int())]),
        tables: vec!["email_validations"],
        action_class: ActionClass::Irreversible,
        permission: manage(),
        spends: Some(Spends {
            estimate: Arc::new(|input, price| {
                let n = input.get("addresses").and_then(Value::as_array).map_or(0, Vec::len);
                let typed = CostEstimate {
                    amount_micros: VALIDATION_PRICE_MICROS * n as i64,
                    currency: "USD".into(),
                    description: format!("Checking {n} email address{}", if n == 1 { "" } else { "es" }),
                };
                estimate_at(price, &[(VALIDATION_ITEM, n as f64)], typed)
            }),
            reserve: None,
            when_refused: None,
            named: None,
        }),
        examples: vec![json!({ "addresses": ["ada@example.com"] })],
        handler: handler(run),
        ..Tool::default()
    });
    let _ = EXAMPLE_ID;
    vec![reply_get, reply, validation_get_tool, validation, run_tool]
}

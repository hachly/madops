// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::LazyLock;

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::record::{EXAMPLE_ID, Place, db_of, forbidden, invalid, not_found, place_of, record_tool, rows, text};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use madops_base::z::Schema;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::checkout::plan_of_price;
use super::common::{ID, MEMBER, instant, money};
use super::portal::{business_name, member_part};
use crate::access::member_here;
use crate::store::{Find, MEMBERSHIPS, find_object, member_data};
use crate::util::{iso, texts, unique};

const PAYABLE: [&str; 3] = ["sent", "partly-paid", "overdue"];
pub const RUNNING: [&str; 3] = ["active", "past-due", "paused"];
const PAGES: usize = 5;

static DAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}$").expect("day pattern"));

pub async fn all_of(ctx: &Ctx, tool: &str, key: &str, contact_id: &str) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    let mut cursor: Option<Value> = None;
    for _ in 0..PAGES {
        let mut input = Map::new();
        input.insert("contactId".to_owned(), json!(contact_id));
        input.insert("limit".to_owned(), json!(200));
        if let Some(cursor) = &cursor {
            input.insert("cursor".to_owned(), cursor.clone());
        }
        let data = ctx.tools().call(tool, Value::Object(input)).await?.into_result()?;
        if let Some(items) = data.get(key).and_then(Value::as_array) {
            out.extend(items.iter().cloned());
        }
        match data.get("cursor") {
            Some(Value::Null) => break,
            next => cursor = next.cloned(),
        }
    }
    Ok(out)
}

fn decode_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn token_of(url: Option<&str>) -> Option<String> {
    let url = js::trim(url?);
    let colon = url.find(':')?;
    let scheme = &url[..colon];
    if !scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
        return None;
    }
    let mut rest = &url[colon + 1..];
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        rest = &after[end..];
    }
    let path = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    let last = path.split('/').filter(|p| !p.is_empty()).last()?;
    decode_component(last)
}

async fn offer_names(db: &Db, place: &Place, price_ids: &[String]) -> Result<BTreeMap<String, String>, Error> {
    if price_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let found = rows(
        db,
        "SELECT p.data->>'priceId' AS price_id, o.name AS offer, p.name AS plan FROM membership_objects p\n       JOIN membership_objects o ON o.sub_account_id = p.sub_account_id AND o.account_id = p.account_id AND o.id = p.parent_id AND o.kind = 'offer'\n      WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.kind = 'plan' AND p.data->>'priceId' = ANY($3::text[])",
        &[text(&place.sub_account_id), text(&place.account_id), texts(&unique(price_ids))],
    )
    .await?;
    Ok(found
        .iter()
        .map(|r| {
            let offer = r.string("offer");
            let plan = r.string("plan");
            (r.string("price_id"), if plan.is_empty() || plan == offer { offer } else { format!("{offer}: {plan}") })
        })
        .collect())
}

fn portal_invoice() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("number", z::string()),
        ("status", z::string()),
        ("total", money()),
        ("amountDue", money()),
        ("dueAt", instant().nullable()),
        ("dueOn", z::string()),
        ("issuedOn", z::string()),
        ("payUrl", z::string().nullable()),
    ])
}

fn portal_estimate() -> Schema {
    z::object([("id", ID.clone()), ("number", z::string()), ("status", z::string()), ("total", money()), ("expiresOn", z::string())])
}

fn portal_subscription() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("status", z::string()),
        ("currentPeriodEnd", instant().nullable()),
        ("cancelAtPeriodEnd", z::boolean()),
        ("mayCancel", z::boolean()),
        ("offerId", ID.clone().nullable()),
        ("planId", ID.clone().nullable()),
        ("switching", z::object([("planId", ID.clone().nullable()), ("name", z::string()), ("at", instant())]).nullable()),
    ])
}

fn scheduled(s: &Value) -> Option<&Value> {
    s.get("scheduledChange").filter(|c| madops_base::js::truthy(c))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let portal = member_part(db, &place, "invoices").await?;
    let asked = input.get("invoiceId").and_then(Value::as_str);
    let invoices: Vec<Value> = all_of(&ctx, "payments.invoices.list", "invoices", &contact_id)
        .await?
        .into_iter()
        .filter(|i| i["status"] != "draft")
        .filter(|i| asked.is_none_or(|id| i["id"].as_str() == Some(id)))
        .map(|i| {
            let due_on = i["dueOn"].as_str().unwrap_or("");
            let payable = i["status"].as_str().is_some_and(|s| PAYABLE.contains(&s)) && i["amountDue"]["amountMicros"].as_f64().is_some_and(|n| n > 0.0);
            json!({
                "id": i["id"],
                "number": i["number"],
                "status": i["status"],
                "total": i["total"],
                "amountDue": i["amountDue"],
                "dueAt": if DAY.is_match(due_on) { json!(format!("{due_on}T00:00:00.000Z")) } else { Value::Null },
                "dueOn": i["dueOn"],
                "issuedOn": i["issuedOn"],
                "payUrl": if payable { i["payUrl"].clone() } else { Value::Null },
            })
        })
        .collect();
    if asked.is_some() {
        if invoices.is_empty() {
            return Err(not_found().into());
        }
        return Ok(json!({ "invoices": invoices, "estimates": [], "subscriptions": [] }));
    }
    let estimates: Vec<Value> = all_of(&ctx, "payments.estimates.list", "estimates", &contact_id)
        .await?
        .into_iter()
        .filter(|e| e["status"] != "draft" && e["recipients"].as_array().is_some_and(|r| r.iter().any(|r| r["contactId"].as_str() == Some(contact_id.as_str()))))
        .map(|e| json!({ "id": e["id"], "number": e["number"], "status": e["status"], "total": e["total"], "expiresOn": e["expiresOn"] }))
        .collect();
    let subscriptions: Vec<Value> = all_of(&ctx, "payments.subscriptions.list", "subscriptions", &contact_id).await?.into_iter().filter(|s| s["contactId"].as_str() == Some(contact_id.as_str())).collect();
    let mut prices = Vec::new();
    for s in &subscriptions {
        prices.push(s["priceId"].as_str().unwrap_or("").to_owned());
        if let Some(change) = scheduled(s) {
            prices.push(change["priceId"].as_str().unwrap_or("").to_owned());
        }
    }
    let names = offer_names(db, &place, &prices).await?;
    let may_cancel = portal.setting("membersMayCancel").as_bool().unwrap_or(false);
    let mut out = Vec::new();
    for s in &subscriptions {
        let price = s["priceId"].as_str().unwrap_or("");
        let sells = plan_of_price(db, &place, price).await?;
        let switching = match scheduled(s) {
            Some(change) => {
                let next_price = change["priceId"].as_str().unwrap_or("");
                let next = plan_of_price(db, &place, next_price).await?;
                json!({ "planId": next.map(|n| n.plan.id), "name": names.get(next_price).cloned().unwrap_or_else(|| "Subscription".to_owned()), "at": change["at"] })
            }
            None => Value::Null,
        };
        let status = s["status"].as_str().unwrap_or("");
        let ending = s["cancelAtPeriodEnd"] == Value::Bool(true);
        out.push(json!({
            "id": s["id"],
            "name": names.get(price).cloned().unwrap_or_else(|| "Subscription".to_owned()),
            "status": s["status"],
            "currentPeriodEnd": s["currentPeriodEnd"],
            "cancelAtPeriodEnd": s["cancelAtPeriodEnd"],
            "mayCancel": may_cancel && RUNNING.contains(&status) && !ending,
            "offerId": sells.as_ref().map(|f| f.offer.id.clone()),
            "planId": sells.as_ref().map(|f| f.plan.id.clone()),
            "switching": switching,
        }));
    }
    Ok(json!({ "invoices": invoices, "estimates": estimates, "subscriptions": out }))
}

async fn decide(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    member_part(db, &place, "invoices").await?;
    let id = input["id"].as_str().unwrap_or("");
    let estimate = all_of(&ctx, "payments.estimates.list", "estimates", &contact_id).await?.into_iter().find(|e| e["id"].as_str() == Some(id) && e["status"] != "draft");
    let url = estimate
        .as_ref()
        .and_then(|e| e["recipients"].as_array().and_then(|r| r.iter().find(|r| r["contactId"].as_str() == Some(contact_id.as_str()))))
        .and_then(|r| r["url"].as_str());
    let token = token_of(url);
    let (Some(estimate), Some(token)) = (estimate, token) else { return Err(not_found().into()) };
    let decision = input["decision"].as_str().unwrap_or("");
    let mut call = Map::new();
    call.insert("token".to_owned(), json!(token));
    call.insert("decision".to_owned(), json!(decision));
    if decision == "decline" {
        if let Some(note) = input.get("note").and_then(Value::as_str).filter(|n| !js::trim(n).is_empty()) {
            call.insert("reason".to_owned(), json!(js::trim(note)));
        }
    }
    let after = match ctx.tools().call("payments.estimates.respond", Value::Object(call)).await?.into_result() {
        Ok(data) => data,
        Err(mut error) => {
            if let Some(fields) = error.fields.as_mut() {
                for f in fields.iter_mut() {
                    f.path = match f.path.as_str() {
                        "token" => "id".to_owned(),
                        "reason" => "note".to_owned(),
                        other => other.to_owned(),
                    };
                }
            }
            return Err(error.into());
        }
    };
    Ok(json!({
        "id": estimate["id"],
        "status": if after["status"] == "declined" { "declined" } else { "accepted" },
        "decidedAt": iso(ctx.now()),
        "invoiceId": after.get("invoiceId").cloned().unwrap_or(Value::Null),
    }))
}

async fn own_subscription(ctx: &Ctx, contact_id: &str, id: &str) -> Result<Value, Error> {
    all_of(ctx, "payments.subscriptions.list", "subscriptions", contact_id)
        .await?
        .into_iter()
        .find(|s| s["id"].as_str() == Some(id) && s["contactId"].as_str() == Some(contact_id))
        .ok_or_else(|| not_found().into())
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let portal = member_part(db, &place, "invoices").await?;
    let subscription = own_subscription(&ctx, &contact_id, input["id"].as_str().unwrap_or("")).await?;
    if portal.setting("membersMayCancel").as_bool() != Some(true) {
        let business = business_name(&ctx, &portal).await?;
        return Err(forbidden(
            format!("Ask {business} to cancel this subscription for you. Nothing was changed."),
            None,
        )
        .into());
    }
    let after = ctx.tools().call("payments.subscriptions.cancel", json!({ "id": subscription["id"], "at": "period-end" })).await?.into_result()?;
    Ok(json!({ "id": after["id"], "status": after["status"], "endsAt": after["currentPeriodEnd"], "cancelAtPeriodEnd": after["cancelAtPeriodEnd"] }))
}

async fn switch_plan(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    member_part(db, &place, "invoices").await?;
    let subscription = own_subscription(&ctx, &contact_id, input["id"].as_str().unwrap_or("")).await?;
    let sells = plan_of_price(db, &place, subscription["priceId"].as_str().unwrap_or("")).await?;
    let plan = find_object(db, &place, "plan", input["planId"].as_str().unwrap_or(""), Find::default()).await?;
    let (Some(sells), Some(plan)) = (sells, plan) else { return Err(not_found().into()) };
    let Some(price) = plan.data.get("priceId").and_then(Value::as_str).map(str::to_owned) else { return Err(not_found().into()) };
    if plan.parent_id.as_deref() != Some(sells.offer.id.as_str()) || plan.status == "withdrawn" {
        return Err(not_found().into());
    }
    let status = subscription["status"].as_str().unwrap_or("");
    if !RUNNING.contains(&status) || subscription["cancelAtPeriodEnd"] == Value::Bool(true) {
        return Err(invalid("id", "This subscription is ending or has ended, so its plan cannot change; buy the plan you want instead.").into());
    }
    let out = |s: &Value| {
        json!({
            "id": s["id"],
            "status": s["status"],
            "currentPeriodEnd": s["currentPeriodEnd"],
            "switching": match scheduled(s) { Some(change) => json!({ "planId": plan.id, "at": change["at"] }), None => Value::Null },
        })
    };
    let wanted = if subscription["priceId"].as_str() == Some(price.as_str()) { Value::Null } else { json!(price) };
    let pending = scheduled(&subscription).and_then(|c| c.get("priceId")).cloned().unwrap_or(Value::Null);
    if pending == wanted {
        return Ok(kept(&ctx, out(&subscription)));
    }
    let changed = ctx.tools().call("payments.subscriptions.update", json!({ "id": subscription["id"], "priceId": price, "at": "period-end" })).await?.into_result()?;
    Ok(out(&changed["subscription"]))
}

fn edit() -> Permission {
    Permission { module: MEMBERSHIPS, action: RoleAction::Edit }
}

pub fn tools() -> Vec<Tool> {
    let list_tool = record_tool(Tool {
        name: "memberships.portal.invoices.list",
        title: "List my invoices, estimates and subscriptions",
        description: "A signed-in Member's own invoices (sent ones, with Payments' page to pay each while something is due), estimates and subscriptions (with whether they may cancel each), newest first. With invoiceId, just that invoice, which is not found unless it is the Member's own. Not found while the portal's invoices part is off.",
        input: z::object([("invoiceId", ID.clone().optional())]),
        output: z::object([("invoices", z::array(portal_invoice())), ("estimates", z::array(portal_estimate())), ("subscriptions", z::array(portal_subscription()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["payments.invoices.list", "payments.estimates.list", "payments.subscriptions.list"],
        examples: vec![json!({}), json!({ "invoiceId": EXAMPLE_ID })],
        handler: handler(list),
        ..Tool::default()
    });
    let decide_tool = record_tool(Tool {
        name: "memberships.portal.estimates.decide",
        title: "Accept or decline my estimate",
        description: "A signed-in Member accepts or declines an estimate the business sent them, as they would on its own page: the first answer wins, the business sees who answered and when, and accepting may make the invoice it promised. A note goes with a decline as its reason. Not found unless it is the Member's own.",
        input: z::object([("id", ID.clone()), ("decision", z::enumeration(&["accept", "decline"])), ("note", z::string().max(2000).optional())]),
        output: z::object([("id", ID.clone()), ("status", z::enumeration(&["accepted", "declined"])), ("decidedAt", instant()), ("invoiceId", ID.clone().nullable())]),
        tables: vec!["payments.estimates", "payments.invoices", "payments.sequences"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An estimate's answer is the customer's; the business makes a new estimate instead."),
        permission: edit(),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["payments.estimates.list", "payments.estimates.respond"],
        examples: vec![json!({ "id": EXAMPLE_ID, "decision": "accept" })],
        handler: handler(decide),
        ..Tool::default()
    });
    let cancel_tool = record_tool(Tool {
        name: "memberships.portal.subscriptions.cancel",
        title: "Cancel my subscription",
        description: "A signed-in Member cancels one of their own subscriptions where the business lets Members cancel: it ends at the end of the period paid for, and what it opens stays open until then. Where the business does not, it is refused with how to ask the business instead, and nothing changes. Not found unless it is the Member's own.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("id", ID.clone()), ("status", z::string()), ("endsAt", instant()), ("cancelAtPeriodEnd", z::boolean())]),
        tables: vec!["payments.subscriptions"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("The business starts the subscription again for the Member, or the Member buys the Offer again."),
        permission: edit(),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["payments.subscriptions.list", "payments.subscriptions.cancel", "brands.theme.get"],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(cancel),
        ..Tool::default()
    });
    let switch_tool = record_tool(Tool {
        name: "memberships.portal.subscriptions.switch",
        title: "Switch my plan",
        description: "A signed-in Member moves one of their own subscriptions to another plan of the same Offer (monthly to yearly, say). Nothing is charged now and their access goes on without a gap: the new plan starts at their next renewal date, charged then at its price. Switching back to the current plan before then calls the switch off. Not found unless it is the Member's own and the plan is one on sale of the Offer it pays for.",
        input: z::object([("id", ID.clone()), ("planId", ID.clone())]),
        output: z::object([("id", ID.clone()), ("status", z::string()), ("currentPeriodEnd", instant()), ("switching", z::object([("planId", ID.clone()), ("at", instant())]).nullable())]),
        tables: vec!["payments.subscriptions"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Switch back to the earlier plan before the renewal, which calls the switch off."),
        permission: edit(),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["payments.subscriptions.list", "payments.subscriptions.update"],
        examples: vec![json!({ "id": EXAMPLE_ID, "planId": EXAMPLE_ID })],
        handler: handler(switch_plan),
        ..Tool::default()
    });
    vec![list_tool, decide_tool, cancel_tool, switch_tool]
}

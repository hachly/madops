// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, place_of, record_tool};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolNeed, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Map, Value, json};

use super::checkout::{sync_catalogue, withdraw_from_catalogue};
use super::common::{ID, instant, money, name_of, recurring};
use super::visits::{plan_visits, visits_here, with_visits};
use super::offers::{CATALOGUE_SYNC, check_dates, check_items, default_offer, is_paid, offer_data, offer_out, offer_out_schema, plan_name, plans_of};
use crate::store::{Find, MEMBERSHIPS, NewObject, ObjectPatch, ObjectRow, config_copy, find_object, get_object, insert_object, log_object, patch_holds, update_object};
use crate::util::spread;

const NOT_CARRIED: &str = "Only courses copy with an Offer; add it to the copy where it lands.";
const ACCOUNTS_LIST: &str = "payments.accounts.list";

fn key() -> Schema {
    z::string().min(1).max(100)
}

fn plan_definition() -> Schema {
    z::object([
        ("key", key().optional()),
        ("name", z::string().max(120)),
        ("amount", money()),
        ("recurring", recurring().nullable().default(Value::Null)),
        ("trialDays", z::number().int().min(0).max(365).default(0)),
        ("visits", plan_visits().nullable().default(Value::Null)),
    ])
}

pub fn offer_definition() -> Schema {
    z::object([
        ("name", z::string().max(200)),
        ("description", z::string().max(5000).default("")),
        ("items", z::array(z::object([("kind", z::literal(json!("course"))), ("id", ID.clone())])).max(200).default(json!([]))),
        ("plans", z::array(plan_definition()).max(10).default(json!([]))),
        ("opensAt", instant().nullable().default(Value::Null)),
        ("closesAt", instant().nullable().default(Value::Null)),
        ("accessDays", z::number().int().min(1).max(36500).nullable().default(Value::Null)),
        ("hidden", z::boolean().default(false)),
        ("oncePerPerson", z::boolean().default(false)),
        ("physical", z::boolean().default(false)),
        ("mature", z::boolean().default(false)),
        ("upsellOfferId", ID.clone().nullable().default(Value::Null)),
    ])
}

fn not_copied() -> Schema {
    z::object([("kind", z::string()), ("id", ID.clone()), ("why", z::string())])
}

async fn export_offer(db: &Db, place: &Place, id: &str) -> Result<(Value, Vec<Value>), Error> {
    let offer = get_object(db, place, "offer", id, Find::default()).await?;
    let d = offer_data(&offer);
    let mut not_copied = Vec::new();
    let mut items = Vec::new();
    for item in d["items"].as_array().cloned().unwrap_or_default() {
        if item["kind"] == "course" {
            items.push(json!({ "kind": "course", "id": item["id"] }));
        } else {
            not_copied.push(json!({ "kind": item["kind"], "id": item["id"], "why": NOT_CARRIED }));
        }
    }
    let plans: Vec<Value> = plans_of(db, place, std::slice::from_ref(&offer.id))
        .await?
        .iter()
        .filter(|p| p.status != "withdrawn")
        .map(|p| {
            json!({
                "key": p.id,
                "name": p.name,
                "amount": p.data.get("amount").filter(|a| !a.is_null()).cloned().unwrap_or_else(|| json!({ "amountMicros": 0, "currency": "USD" })),
                "recurring": p.data.get("recurring").cloned().unwrap_or(Value::Null),
                "trialDays": p.data.get("trialDays").filter(|t| !t.is_null()).cloned().unwrap_or(json!(0)),
                "visits": p.data.get("visits").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    let definition = json!({
        "name": offer.name,
        "description": d["description"],
        "items": items,
        "plans": plans,
        "opensAt": d["opensAt"],
        "closesAt": d["closesAt"],
        "accessDays": d["accessDays"],
        "hidden": d["hidden"],
        "oncePerPerson": d["oncePerPerson"],
        "physical": d["physical"],
        "mature": d["mature"],
        "upsellOfferId": d["upsellOfferId"],
    });
    Ok((definition, not_copied))
}

async fn payment_warnings(ctx: &Ctx, name: &str, paid: bool) -> Result<Vec<String>, Error> {
    if !paid {
        return Ok(Vec::new());
    }
    let accounts = match ctx.tools().call(ACCOUNTS_LIST, json!({})).await?.into_result() {
        Ok(data) => data,
        Err(error) if error.code == ErrorCode::UnknownTool => return Ok(Vec::new()),
        Err(error) => return Ok(vec![format!("\"{name}\" has paid plans; whether a Payment account here takes them could not be read ({}).", error.message)]),
    };
    let listed = accounts.get("accounts").and_then(Value::as_array).cloned().unwrap_or_default();
    if listed.iter().any(|a| a["status"] == "ready") {
        return Ok(Vec::new());
    }
    Ok(vec![format!("\"{name}\" has paid plans, but no Payment account here is ready to take them: connect one in Payments before it is published.")])
}

struct Copied {
    out: Value,
    parts: Map<String, Value>,
    changed: bool,
    paid: bool,
    calendars_missing: Vec<String>,
}

async fn copy_offer(ctx: &Ctx, definition: &Value, name: Option<String>, into: Option<&str>, items: Option<Vec<Value>>) -> Result<Copied, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let at_ms = ctx.now();
    let mut changed = false;
    let path = if name.is_none() { "definition.name" } else { "name" };
    let name = name_of(name.as_deref().unwrap_or(definition["name"].as_str().unwrap_or("")), path)?;
    check_dates(definition["opensAt"].as_str(), definition["closesAt"].as_str())?;
    let items = check_items(ctx, db, &place, &items.unwrap_or_else(|| definition["items"].as_array().cloned().unwrap_or_default())).await?;
    let mut upsell = definition["upsellOfferId"].clone();
    if let Some(id) = upsell.as_str() {
        if Some(id) == into || find_object(db, &place, "offer", id, Find::default()).await?.is_none() {
            upsell = Value::Null;
        }
    }
    let fields = json!({
        "description": definition["description"],
        "items": items,
        "opensAt": definition["opensAt"],
        "closesAt": definition["closesAt"],
        "accessDays": definition["accessDays"],
        "hidden": definition["hidden"],
        "oncePerPerson": definition["oncePerPerson"],
        "physical": definition["physical"],
        "mature": definition["mature"],
        "upsellOfferId": upsell,
    });
    let mut offer: ObjectRow;
    let mut was = Map::new();
    match into {
        None => {
            offer = insert_object(db, &place, at_ms, NewObject { name: Some(name.clone()), status: Some("draft".to_owned()), ..NewObject::new("offer", spread(&default_offer(), &fields)) }).await?;
        }
        Some(into) => {
            offer = get_object(db, &place, "offer", into, Find { lock: true, trash: false }).await?;
            if let Some(Value::Object(parts)) = offer.data.get("copyParts") {
                was = parts.clone();
            }
        }
    }
    let existing = plans_of(db, &place, std::slice::from_ref(&offer.id)).await?;
    let mut parts = Map::new();
    let mut calendars_missing = Vec::new();
    let mut kept_plans = BTreeSet::new();
    for (i, p) in definition["plans"].as_array().cloned().unwrap_or_default().iter().enumerate() {
        let key = p.get("key").and_then(Value::as_str).map_or_else(|| format!("plan-{i}"), str::to_owned);
        let (visits, all_here) = visits_here(ctx, &p["visits"]).await?;
        if !all_here {
            calendars_missing.push(p["name"].as_str().unwrap_or("").to_owned());
        }
        let plan_data = json!({ "amount": p["amount"], "recurring": p["recurring"], "trialDays": p["trialDays"], "visits": visits });
        let label = plan_name(&json!({ "name": p["name"], "amount": p["amount"], "recurring": p["recurring"] }));
        let earlier = was.get(&key).and_then(Value::as_str).and_then(|id| existing.iter().find(|e| e.id == id));
        let Some(earlier) = earlier else {
            let plan = insert_object(
                db,
                &place,
                at_ms,
                NewObject { parent_id: Some(offer.id.clone()), position: Some(i as i64), status: Some("on-sale".to_owned()), name: Some(label), ..NewObject::new("plan", plan_data) },
            )
            .await?;
            log_object(ctx, None, &plan);
            changed = true;
            parts.insert(key, json!(plan.id));
            kept_plans.insert(plan.id.clone());
            continue;
        };
        let patch = ObjectPatch { name: Some(label), position: Some(i as i64), status: Some("on-sale".to_owned()), data: Some(spread(&with_visits(&earlier.data, &visits, at_ms), &plan_data)), ..ObjectPatch::default() };
        if !patch_holds(earlier, &patch) {
            let after = update_object(db, &place, earlier, at_ms, patch).await?;
            log_object(ctx, Some(earlier), &after);
            changed = true;
        }
        parts.insert(key, json!(earlier.id));
        kept_plans.insert(earlier.id.clone());
    }
    for plan in &existing {
        if kept_plans.contains(&plan.id) || plan.status == "withdrawn" {
            continue;
        }
        let after = update_object(db, &place, plan, at_ms, ObjectPatch { status: Some("withdrawn".to_owned()), ..ObjectPatch::default() }).await?;
        log_object(ctx, Some(plan), &after);
        changed = true;
    }
    let mut data = spread(&offer.data, &fields);
    data["copyParts"] = Value::Object(parts.clone());
    let patch = ObjectPatch { name: Some(name), data: Some(data), ..ObjectPatch::default() };
    if !patch_holds(&offer, &patch) {
        let after = update_object(db, &place, &offer, at_ms, patch).await?;
        log_object(ctx, if into.is_none() { None } else { Some(&offer) }, &after);
        changed = true;
        offer = after;
    } else if into.is_none() {
        log_object(ctx, None, &offer);
        changed = true;
    }
    if offer.status == "published" && changed {
        if is_paid(&plans_of(db, &place, std::slice::from_ref(&offer.id)).await?) {
            sync_catalogue(ctx, db, &place, &offer.id).await?;
        } else {
            withdraw_from_catalogue(ctx, &offer, "draft").await?;
        }
    }
    let now = find_object(db, &place, "offer", &offer.id, Find::default()).await?.unwrap_or(offer);
    let plans = plans_of(db, &place, std::slice::from_ref(&now.id)).await?;
    Ok(Copied { out: offer_out(db, &place, &now, Some(&plans)).await?, parts, changed, paid: is_paid(&plans), calendars_missing })
}

async fn export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input["id"].as_str().unwrap_or("").to_owned();
    let (definition, not_copied) = export_offer(db_of(&ctx)?, &place_of(&ctx.tenant)?, &id).await?;
    Ok(json!({ "id": id, "definition": definition, "notCopied": not_copied }))
}

async fn copy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input.get("id").and_then(Value::as_str).map(str::to_owned);
    if id.is_none() == input.get("definition").is_none() {
        return Err(invalid(if id.is_none() { "definition" } else { "id" }, "Name the Offer to copy (id) or give its definition, not both.").into());
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut definition = input.get("definition").cloned().unwrap_or(Value::Null);
    let mut items = None;
    if definition.is_null() {
        let source = get_object(db, &place, "offer", id.as_deref().unwrap_or(""), Find::default()).await?;
        definition = export_offer(db, &place, &source.id).await?.0;
        items = Some(offer_data(&source)["items"].as_array().cloned().unwrap_or_default());
    }
    let name = match input.get("name").and_then(Value::as_str) {
        Some(name) => Some(name.to_owned()),
        None => id.as_ref().map(|_| format!("{} (copy)", definition["name"].as_str().unwrap_or(""))),
    };
    let made = copy_offer(&ctx, &definition, name, input.get("into").and_then(Value::as_str), items).await?;
    let mut warnings = payment_warnings(&ctx, made.out["name"].as_str().unwrap_or(""), made.paid).await?;
    warnings.extend(made.calendars_missing.iter().map(|name| format!("Some Calendars that the visits of \"{name}\" are for are not here: choose its Calendars before it is published.")));
    let mut out = made.out;
    out["parts"] = Value::Object(made.parts);
    out["warnings"] = json!(warnings);
    Ok(if made.changed { out } else { kept(&ctx, out) })
}

pub fn tools() -> Vec<Tool> {
    let export_tool = record_tool(Tool {
        name: "memberships.offers.export",
        title: "Export an Offer",
        description: "An Offer as Snapshots carry it: its name, description, dates and settings, its pricing plans on sale (prices in their own currency, recurring or one payment, trial days), the courses it opens and its upsell, by their ids here. Groups, channels, member pages, events and files it opens are not carried and notCopied lists them. Never its Members, entitlements, purchases, Payment account, store products or catalogue product. memberships.offers.copy makes an Offer from it.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("id", ID.clone()), ("definition", offer_definition()), ("notCopied", z::array(not_copied()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(export),
        ..Tool::default()
    });
    let copy_tool = record_tool(Tool {
        name: "memberships.offers.copy",
        title: "Copy an Offer",
        description: "Makes an Offer here as a draft nobody can buy or be granted until it is published: a copy of one of this Sub-account's Offers (id), with everything it opens, or from a definition memberships.offers.export answered (a Snapshot's), whose items name courses here, with its plans, dates and settings. Its checkout uses this Sub-account's Payment account, and its product in Payments' catalogue is made when it is published; warnings says when a paid Offer has no Payment account ready here. With into, the definition replaces that Offer's words, dates, items and plans instead (a Snapshot applied again): plans it copied before change in place (a new price reaches new buyers only), the others are withdrawn from sale so Members paying on them keep them, and the Offer keeps its status, Payment account and store products; a published one's prices in Payments follow at once. That needs edit in Memberships, as memberships.offers.update does. Undo takes the copy away.",
        input: z::object([("id", ID.clone().optional()), ("definition", offer_definition().optional()), ("name", z::string().max(200).optional()), ("into", ID.clone().optional())]),
        output: offer_out_schema().extend([("parts", z::record(z::string(), ID.clone())), ("warnings", z::array(z::string()))]),
        tables: vec!["membership_objects", "membership_portals"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Create },
        needs: vec![ToolNeed { action: RoleAction::Edit, module: None, for_: "changing an Offer (into)", when: Some(Arc::new(|input: &Value| input.get("into").is_some())) }],
        includes: [CATALOGUE_SYNC.as_slice(), &[ACCOUNTS_LIST, "media.files.get"]].concat(),
        copy: config_copy(),
        examples: vec![
            json!({ "id": EXAMPLE_ID }),
            json!({ "definition": { "name": "Gold", "items": [{ "kind": "course", "id": EXAMPLE_ID }], "plans": [{ "name": "Monthly", "amount": { "amountMicros": 49_000_000, "currency": "USD" }, "recurring": { "interval": "month", "every": 1 } }] } }),
        ],
        handler: handler(copy),
        ..Tool::default()
    });
    vec![export_tool, copy_tool]
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::{db_of, place_of, record_tool};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::common::{MEMBER, money, recurring};
use super::offers::{is_paid, offer_data, plan_out, plans_of};
use super::portal::member_part;
use crate::access::{item, member_here, opened_for};
use crate::store::{ListOptions, MEMBERSHIPS, ObjectRow, list_objects, member_data};

pub const SURFACES: [&str; 5] = ["web", "ios-neutral", "android-neutral", "ios-branded", "android-branded"];

pub fn surface() -> Schema {
    z::enumeration(&SURFACES)
}

fn entry() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("name", z::string()),
        ("description", z::string()),
        ("items", z::array(item())),
        ("held", z::boolean()),
        ("paid", z::boolean()),
        ("plans", z::array(z::object([("id", z::uuid()), ("name", z::string()), ("amount", money()), ("recurring", recurring().nullable())]))),
        ("canBuy", z::boolean()),
    ])
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "catalogue").await?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let surface = input.get("surface").and_then(Value::as_str).unwrap_or("web");
    let opened = opened_for(db, &place, &contact_id, ctx.now()).await?;
    let offers: Vec<ObjectRow> = list_objects(db, &place, "offer", ListOptions::status("published"))
        .await?
        .into_iter()
        .filter(|o| offer_data(o)["hidden"] != Value::Bool(true) || opened.offers.contains(&o.id))
        .collect();
    let plans = plans_of(db, &place, &offers.iter().map(|o| o.id.clone()).collect::<Vec<_>>()).await?;
    let mut hidden_paid = false;
    let mut out = Vec::new();
    for offer in &offers {
        let d = offer_data(offer);
        let own: Vec<ObjectRow> = plans.iter().filter(|p| p.parent_id.as_deref() == Some(offer.id.as_str()) && p.status != "withdrawn").cloned().collect();
        let paid = is_paid(&own);
        let held = opened.offers.contains(&offer.id);
        let ios = &d["inAppProducts"]["ios"];
        let android = &d["inAppProducts"]["android"];
        if surface == "ios-neutral" && paid {
            hidden_paid = true;
            continue;
        }
        if surface == "ios-branded" && paid && ios.is_null() {
            hidden_paid = true;
            continue;
        }
        let sells = surface == "web" || (surface == "ios-branded" && !ios.is_null()) || (surface == "android-branded" && !android.is_null());
        let shown_plans: Vec<Value> = if sells {
            own.iter().map(plan_out).map(|p| json!({ "id": p["id"], "name": p["name"], "amount": p["amount"], "recurring": p["recurring"] })).collect()
        } else {
            Vec::new()
        };
        out.push(json!({
            "id": offer.id,
            "name": offer.name,
            "description": d["description"],
            "items": d["items"],
            "held": held,
            "paid": paid,
            "plans": shown_plans,
            "canBuy": sells && paid && !held,
        }));
    }
    Ok(json!({ "offers": out, "someOnTheWeb": hidden_paid }))
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "memberships.catalogue.list",
        title: "Browse the portal's Offers",
        description: "A Member's catalogue: the Sub-account's published Offers that are not hidden, with what each opens, which they hold, and, where the surface allows, prices and checkout. In the neutral iOS app paid digital Offers do not appear at all (at most a plain line that some items are on the web); the neutral Android app shows Offers but sells none; a branded app sells only what is on its store. The catalogue part turned off is not found.",
        input: z::object([("surface", surface().optional())]),
        output: z::object([("offers", z::array(entry())), ("someOnTheWeb", z::boolean())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({}), json!({ "surface": "ios-neutral" })],
        handler: handler(list),
        ..Tool::default()
    })]
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, db_of, place_of, record_tool};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use super::checkout::plan_of_price;
use super::common::ID;
use super::offers::offer_data;
use crate::store::{Find, MEMBERSHIPS, config_copy, find_object};

pub fn cover_input() -> Schema {
    z::url().max(2000).nullable().optional().describe("Its cover picture: a media library file's address.")
}

pub fn cover_out() -> Schema {
    z::string().nullable()
}

async fn sold(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut items = Vec::new();
    for price_id in input["priceIds"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let Some(found) = plan_of_price(db, &place, price_id).await? else { continue };
        let offer = offer_data(&found.offer);
        let mut image = Value::Null;
        for item in offer["items"].as_array().into_iter().flatten() {
            let kind = match item["kind"].as_str() {
                Some("course") => "course",
                Some("community") => "community",
                _ => continue,
            };
            let row = find_object(db, &place, kind, item["id"].as_str().unwrap_or(""), Find::default()).await?;
            if let Some(cover) = row.map(|row| row.data["coverUrl"].clone()).filter(Value::is_string) {
                image = cover;
                break;
            }
        }
        items.push(json!({ "priceId": price_id, "description": offer["description"], "imageUrl": image }));
    }
    Ok(json!({ "items": items }))
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "memberships.offers.on-checkout",
        title: "Read what a checkout's Offers look like",
        description: "From inside a checkout's own pay page only: the description of each Offer whose plan the checkout sells, and the cover of the first course or community it opens that has one, so the payer sees what they are buying. A price no Offer sells is left out.",
        input: z::object([("priceIds", z::array(ID.clone()).max(100))]),
        output: z::object([("items", z::array(z::object([("priceId", ID.clone()), ("description", z::string()), ("imageUrl", cover_out())])))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Visitor]].concat(),
        nested_in: Some(vec!["payments.checkout-pages.get"]),
        copy: config_copy(),
        examples: vec![json!({ "priceIds": [EXAMPLE_ID] })],
        handler: handler(sold),
        ..Tool::default()
    })]
}

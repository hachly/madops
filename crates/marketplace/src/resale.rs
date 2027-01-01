// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::error::{Error, ErrorCode};
use madops_base::event_jobs::event_job_input;
use madops_base::ids::is_uuid;
use madops_base::json::str_of;
use madops_base::record::{EXAMPLE_ID, invalid, kept, not_found};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule, handler, WhenPaused};
use madops_base::z;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::catalog::Catalog;
use crate::shapes::market;

const RESELL_APP: &str = "reselling.apps.set";
const SUBSCRIPTION_CHANGED: &str = "reselling.subscription.changed";

pub fn tools() -> Vec<Tool> {
    let money = z::object([("amountMicros", z::number().int()), ("currency", z::string().regex("^[A-Z]{3}$", None))]);
    let interval = z::enumeration(&["month", "year"]);
    let product = z::object([("developerAppId", z::uuid()), ("brandId", z::uuid()), ("price", money)]);
    vec![
        Tool {
            name: "marketplace.resale.set",
            title: "Resell a marketplace app",
            description: "Resells an app from the marketplace (or one of your own) to the Account's clients in a Brand at your own price, each month or year, through the Brand's Payment account as our products are resold: clients see only your price and Brand. A Sub-account installs a resold app once it bought it. A price change applies from each client's next billing period. stop takes it out of the Brand's offer: clients who bought it keep it until their paid period ends, then it is uninstalled.",
            examples: vec![
                json!({"developerAppId": EXAMPLE_ID, "brandId": EXAMPLE_ID, "price": {"amountMicros": 10000000, "currency": "USD"}, "interval": "month"}),
            ],
            input: product.clone().extend([("interval", interval.clone().optional()), ("stop", z::boolean().optional())]),
            output: product.extend([("interval", interval), ("reselling", z::boolean())]),
            scope: ToolScope::Account,
            tables: vec!["resale_prices", "resale_subscriptions"],
            permission: Permission { module: "reselling", action: RoleAction::ManageSettings },
            includes: vec![RESELL_APP, "developer-apps.get"],
            handler: handler(set),
            ..market(ActionClass::Reversible)
        },
        Tool {
            name: "marketplace.resale.ended",
            title: "Uninstall a resold app whose subscription ended",
            description: "The platform's own job: once a Sub-account's resale subscription to an app ends (its paid period over after the resale stopped or it cancelled, or its renewals failed), uninstalls that app there, unless a newer subscription pays for it.",
            examples: vec![
                json!({"eventId": EXAMPLE_ID, "type": "reselling.subscription.changed", "recordKind": "resale-subscription", "recordId": EXAMPLE_ID}),
            ],
            input: event_job_input(),
            output: z::object([("uninstalled", z::array(z::uuid()))]),
            scope: ToolScope::SubAccount,
            principals: vec![PrincipalKind::System],
            tables: vec!["platform_objects"],
            undo: UndoRule::none("Buying the app again and installing it brings it back."),
            permission: Permission { module: "apps", action: RoleAction::ManageSettings },
            on_events: vec![SUBSCRIPTION_CHANGED],
            when_paused: Some(WhenPaused::Hold),
            platform_calls: vec!["reselling.products.list", "apps.list", "apps.uninstall"],
            handler: handler(ended),
            ..market(ActionClass::Irreversible)
        },
    ]
}

#[derive(Deserialize)]
pub struct Offer {
    pub price: Value,
    pub interval: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
    id: String,
    status: String,
    cancel_at: Option<String>,
}

#[derive(Deserialize)]
pub struct Product {
    pub key: String,
    pub prices: Vec<Offer>,
    pub subscription: Option<Subscription>,
}

impl Product {
    pub fn pays_for(&self) -> bool {
        self.subscription.as_ref().is_some_and(|s| matches!(s.status.as_str(), "active" | "past-due" | "cancelling"))
    }
}

pub fn product_key(id: &str) -> String {
    format!("app:{id}")
}

pub async fn resold_here(ctx: &Ctx) -> Result<Vec<Product>, Error> {
    match ctx.tools().call("reselling.products.list", json!({})).await? {
        CallResult::Ok { mut data, .. } => Ok(serde_json::from_value(data["products"].take())?),
        CallResult::Err(e) if e.code == ErrorCode::UnknownTool => Ok(Vec::new()),
        CallResult::Err(e) => Err(e.into()),
    }
}

async fn set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if input["price"]["amountMicros"].as_f64().is_some_and(|amount| amount < 0.0) {
        return Err(invalid("price.amountMicros", "A resale price cannot be below zero.").into());
    }
    let id = str_of(&input, "developerAppId").unwrap_or_default();
    let listing = Catalog::of(&ctx)?.listing(id).await?;
    let visible = listing.as_ref().filter(|s| s.listed || s.row.account_id == ctx.tenant.account_id);
    let title = match visible.and_then(|s| s.live().or_else(|| s.pending())) {
        Some(version) => json!(version.content.name),
        None => match ctx.tools().call("developer-apps.get", json!({ "id": id })).await? {
            CallResult::Ok { data, .. } => data["name"].clone(),
            CallResult::Err(e) if e.code == ErrorCode::NotFound => return Err(not_found().into()),
            CallResult::Err(e) => return Err(e.into()),
        },
    };
    let interval = str_of(&input, "interval").unwrap_or("month");
    let stop = input["stop"] == true;
    let mut request = json!({ "developerAppId": id, "title": title, "brandId": input["brandId"], "price": input["price"], "interval": interval });
    if stop {
        request["stop"] = json!(true);
    }
    ctx.tools().call(RESELL_APP, request).await?.into_result()?;
    let out = json!({ "developerAppId": id, "brandId": input["brandId"], "price": input["price"], "interval": interval, "reselling": !stop });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

fn ended_app(product: &Product) -> Option<&str> {
    if product.subscription.as_ref()?.status != "ended" || !product.key.get(..4)?.eq_ignore_ascii_case("app:") {
        return None;
    }
    let id = &product.key[4..];
    is_uuid(&id.to_ascii_lowercase()).then_some(id)
}

async fn ended(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(record_id) = str_of(&input, "recordId") else {
        return Ok(kept(&ctx, json!({ "uninstalled": [] })));
    };
    let products = resold_here(&ctx).await?;
    let product = products.iter().find(|p| p.subscription.as_ref().is_some_and(|s| s.id == record_id));
    let Some(id) = product.and_then(ended_app) else {
        return Ok(kept(&ctx, json!({ "uninstalled": [] })));
    };
    let data = ctx.tools().call("apps.list", json!({ "developerAppId": id })).await?.into_result()?;
    let mut uninstalled = Vec::new();
    for app in data["apps"].as_array().into_iter().flatten() {
        match ctx.tools().call("apps.uninstall", json!({ "id": app["id"] })).await? {
            CallResult::Ok { .. } => uninstalled.push(&app["id"]),
            CallResult::Err(e) if e.code == ErrorCode::NotFound => continue,
            CallResult::Err(e) => return Err(e.into()),
        }
    }
    let out = json!({ "uninstalled": uninstalled });
    Ok(if uninstalled.is_empty() { kept(&ctx, out) } else { out })
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use madops_base::context::{CallResult, ChangeLine, Ctx, Place};
use madops_base::db::Row;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::identity::crypto::{same_bytes, sha256_hex};
use madops_base::ids::new_id;
use madops_base::json::str_of;
use madops_base::record::{EXAMPLE_ID, acting_user, db_of, json_object, kept, not_found};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::catalog::{Catalog, State, Version};
use crate::resale::{product_key, resold_here};
use crate::shapes::{Page, contact, listing, market, page_fields, price, scope, status};
use crate::store::{BLOCK, REVIEW, block_of, blocked_of, own_listing_ids, review_line, review_of, write_block, write_review};

const NO_LONGER_LISTED: &str = "This app is no longer listed in the marketplace. A copy installed here keeps working until it is uninstalled.";

fn market_app() -> z::Schema {
    let money = z::object([("amountMicros", z::number().int()), ("currency", z::string())]);
    let resold = z::object([("kind", z::literal("resold")), ("amount", money), ("interval", z::enumeration(&["month", "year"]))]);
    let subscription = z::object([
        ("id", z::uuid()),
        ("status", z::enumeration(&["pending", "active", "past-due", "cancelling", "ended"])),
        ("cancelAt", z::bounded_offset_instant().nullable()),
    ]);
    let review = z::object([("stars", z::number().int()), ("text", z::string()), ("at", z::bounded_offset_instant()), ("mine", z::boolean())]);
    z::object([
        ("developerAppId", z::uuid()),
        ("name", z::string()),
        ("tagline", z::string().nullable()),
        ("description", z::string()),
        ("screenshots", z::array(z::string())),
        ("scopes", z::array(z::object([("scope", scope()), ("sensitive", z::boolean())]))),
        ("price", z::discriminated_union("kind", vec![price(), resold])),
        ("subscription", subscription.nullable()),
        ("supportContact", contact()),
        ("status", status()),
        ("rating", z::object([("average", z::number().nullable()), ("count", z::number().int())])),
        ("installed", z::boolean()),
        ("blocked", z::boolean()),
        ("own", z::boolean()),
        ("notice", z::string().nullable()),
        ("newScopes", z::array(scope())),
        ("reviews", z::array(review)),
        ("listing", listing().nullable()),
    ])
}

pub fn tools() -> Vec<Tool> {
    let view = Permission { module: "apps", action: RoleAction::View };
    let install_version = z::object([("name", z::string()), ("scopes", z::array(scope())), ("accountId", z::uuid())]);
    let block_input = z::object([("developerAppId", z::uuid()), ("blocked", z::boolean())]);
    vec![
        Tool {
            name: "marketplace.apps.list",
            title: "Browse the marketplace",
            description: "The apps listed in the marketplace, by name, with what they do, the scopes they ask for, their price and their stars, and whether the Account blocked each and whether it is installed here. query narrows them by words; developerAppId opens one app's page with its latest reviews, also for an app no longer listed that is installed here; mine lists your own Account's listings with their review state.",
            examples: vec![json!({}), json!({"query": "calendar"})],
            input: z::object([("query", z::string().trim().max(200).optional()), ("developerAppId", z::uuid().optional()), ("mine", z::boolean().optional())])
                .extend(page_fields()),
            output: z::object([("apps", z::array(market_app())), ("cursor", z::string().nullable())]),
            permission: view,
            includes: vec!["apps.list", "reselling.products.list"],
            handler: handler(list),
            ..market(ActionClass::Read)
        },
        Tool {
            name: "marketplace.apps.installable",
            title: "Check an app can be installed here",
            description: "For the platform's install and scope approval only: whether the Account blocked a developer app for its Sub-accounts (or resells it and this Sub-account has not bought it), and, for an app the caller does not see as its own (another Account's, or another Sub-account's), the version it installs here: the listed one, or the one under review for a holder of its private link (link). An app the caller sees as its own installs as registered.",
            examples: vec![json!({"developerAppId": EXAMPLE_ID})],
            input: z::object([("developerAppId", z::uuid()), ("link", z::string().min(1).max(200).optional())]),
            output: z::object([("blocked", z::boolean()), ("reason", z::string().nullable()), ("listing", install_version.nullable())]),
            permission: view,
            nested_in: Some(vec!["apps.install", "apps.scopes.approve"]),
            includes: vec!["reselling.products.list"],
            handler: handler(installable),
            ..market(ActionClass::Read)
        },
        Tool {
            name: "marketplace.apps.versions",
            title: "Read the versions apps install at here",
            description: "For the platform's Needs attention only: for each of these developer apps that the caller does not see as its own, the scopes the version it installs at here asks for (the listed one), in one read; an app with no such version here is left out.",
            examples: vec![json!({"developerAppIds": [EXAMPLE_ID]})],
            input: z::object([("developerAppIds", z::array(z::uuid()).min(1).max(500))]),
            output: z::object([("apps", z::array(z::object([("developerAppId", z::uuid()), ("scopes", z::array(scope()))])))]),
            permission: view,
            nested_in: Some(vec!["needs-attention.list"]),
            handler: handler(versions),
            ..market(ActionClass::Read)
        },
        Tool {
            name: "marketplace.apps.block",
            title: "Block a marketplace app",
            description: "Blocks an app for all of the Account's Sub-accounts (blocked true), or lets them install it again: a blocked app cannot be installed anywhere in the Account. Copies installed before keep working until they are uninstalled.",
            examples: vec![json!({"developerAppId": EXAMPLE_ID, "blocked": true})],
            input: block_input.clone(),
            output: block_input,
            scope: ToolScope::Account,
            tables: vec!["marketplace_blocks"],
            permission: Permission { module: "apps", action: RoleAction::ManageSettings },
            includes: vec!["apps.list", "developer-apps.get"],
            handler: handler(block),
            ..market(ActionClass::Reversible)
        },
        Tool {
            name: "marketplace.reviews.create",
            title: "Review a marketplace app",
            description: "Reviews an app installed here with 1 to 5 stars and a few words. Each User has one review per app: a second one replaces the first, so only the latest shows. Reviews show in the marketplace with no name.",
            examples: vec![json!({"developerAppId": EXAMPLE_ID, "stars": 5, "text": "Works well."})],
            input: z::object([("developerAppId", z::uuid()), ("stars", z::number().int().min(1).max(5)), ("text", z::string().trim().max(5000))]),
            output: z::object([
                ("id", z::uuid()),
                ("developerAppId", z::uuid()),
                ("stars", z::number().int()),
                ("text", z::string()),
                ("createdAt", z::bounded_offset_instant()),
                ("updatedAt", z::bounded_offset_instant()),
            ]),
            tables: vec!["marketplace_reviews"],
            permission: Permission { module: "apps", action: RoleAction::Create },
            includes: vec!["apps.list"],
            handler: handler(review),
            ..market(ActionClass::Reversible)
        },
    ]
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Installed {
    developer_app_id: Option<String>,
    scopes: Vec<String>,
}

async fn installed_here(ctx: &Ctx, id: Option<&str>) -> Result<Vec<Installed>, Error> {
    let options = id.map_or_else(|| json!({}), |id| json!({ "developerAppId": id, "includeUninstalled": true }));
    let mut data = ctx.tools().call("apps.list", options).await?.into_result()?;
    Ok(serde_json::from_value(data["apps"].take())?)
}

fn own_here(ctx: &Ctx, state: &State) -> bool {
    state.row.account_id == ctx.tenant.account_id && (ctx.tenant.sub_account_id.is_none() || state.row.sub_account_id == ctx.tenant.sub_account_id)
}

fn version_here<'a>(ctx: &Ctx, state: &'a State, link: Option<&str>) -> Option<&'a Version> {
    let seen_as_own = own_here(ctx, state) || (state.row.account_id == ctx.tenant.account_id && state.row.sub_account_id.is_none());
    if seen_as_own || state.taken_down {
        return None;
    }
    if state.listed {
        return state.live();
    }
    if state.pending_state == Some("rejected") {
        return None;
    }
    let given = sha256_hex(link?);
    let kept = state.row.private_link_hash.as_deref()?;
    if same_bytes(kept.as_bytes(), given.as_bytes()) { state.pending().or_else(|| state.live()) } else { None }
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let installed = installed_here(&ctx, None).await?;
    let catalog = Catalog::of(&ctx)?;
    let page = Page::from(&input);
    let requested = str_of(&input, "developerAppId");
    let (states, cursor) = if let Some(id) = requested {
        let state = catalog.listing(id).await?.ok_or_else(not_found)?;
        let here = installed.iter().any(|a| a.developer_app_id.as_deref() == Some(id));
        if !own_here(&ctx, &state) && ((!state.listed && !here) || state.live().is_none()) {
            return Err(not_found().into());
        }
        page.slice(vec![state])
    } else if input["mine"] == true {
        page.slice(catalog.listings(&own_listing_ids(&ctx).await?).await?)
    } else {
        catalog.listed(str_of(&input, "query").filter(|q| !q.is_empty()), &page).await?
    };
    let ids: Vec<_> = states.iter().map(|s| s.row.id.clone()).collect();
    let (ratings, blocked) = tokio::try_join!(catalog.ratings(&ids), blocked_of(db, &ids))?;
    let rows = match requested {
        Some(id) => catalog.reviews(id, 20).await?,
        None => Vec::new(),
    };
    let me = acting_user(&ctx.tenant);
    let reviews: Vec<_> = rows
        .iter()
        .map(|r| {
            let mine = me.is_some() && r.string("account_id") == ctx.tenant.account_id && r.str("user_id") == me;
            json!({ "stars": r.i64("stars"), "text": r.string("body"), "at": r.string("updated_at"), "mine": mine })
        })
        .collect();
    let mut resold = HashMap::new();
    if ctx.tenant.sub_account_id.is_some() {
        for product in resold_here(&ctx).await? {
            resold.insert(product.key.clone(), product);
        }
    }
    let mut apps = Vec::new();
    for s in states {
        let id = &s.row.id;
        let own = own_here(&ctx, &s);
        let shown = s.live().or_else(|| s.pending().filter(|_| own)).ok_or_else(not_found)?;
        let c = &shown.content;
        let copies: Vec<_> = installed.iter().filter(|a| a.developer_app_id.as_ref() == Some(id)).collect();
        let approved: HashSet<_> = copies.iter().flat_map(|a| &a.scopes).collect();
        let scopes: Vec<_> = c.scopes.iter().map(|scope| json!({ "scope": scope, "sensitive": scope.starts_with("sensitive.") })).collect();
        let new_scopes: Vec<_> = match s.live() {
            Some(live) if !copies.is_empty() => live.content.scopes.iter().filter(|scope| !approved.contains(scope)).collect(),
            _ => Vec::new(),
        };
        let product = resold.get(&product_key(id));
        let price = match product.and_then(|p| p.prices.first()) {
            Some(offer) => json!({ "kind": "resold", "amount": offer.price, "interval": offer.interval }),
            None => c.price.clone(),
        };
        let rating = ratings.get(id).cloned().unwrap_or_else(|| json!({ "average": null, "count": 0 }));
        apps.push(json!({
            "developerAppId": id, "name": c.name, "tagline": c.tagline, "description": c.description,
            "screenshots": c.screenshots, "scopes": scopes, "price": price, "subscription": product.and_then(|p| p.subscription.as_ref()),
            "supportContact": c.support_contact, "status": s.status, "rating": rating, "installed": !copies.is_empty(),
            "blocked": blocked.contains(id), "own": own, "notice": (!s.listed && s.live().is_some()).then_some(NO_LONGER_LISTED),
            "newScopes": new_scopes, "reviews": reviews, "listing": own.then(|| s.out()),
        }));
    }
    Ok(json!({ "apps": apps, "cursor": cursor }))
}

async fn installable(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = str_of(&input, "developerAppId").unwrap_or_default();
    let block = block_of(db_of(&ctx)?, id, false).await?;
    let state = Catalog::of(&ctx)?.listing(id).await?;
    let listing = state.as_ref().and_then(|s| {
        let version = version_here(&ctx, s, str_of(&input, "link"))?;
        Some(json!({ "name": version.content.name, "scopes": version.content.scopes, "accountId": s.row.account_id }))
    });
    if block.is_some_and(|b| b.bool("blocked") == Some(true)) {
        return Ok(json!({ "blocked": true, "reason": "The Account blocked this app.", "listing": listing }));
    }
    if ctx.tenant.sub_account_id.is_some() {
        let key = product_key(id);
        let resold = resold_here(&ctx).await?.into_iter().find(|p| p.key == key);
        if resold.is_some_and(|p| !p.prices.is_empty() && !p.pays_for()) {
            return Ok(json!({
                "blocked": true, "reason": "The Account resells this app: buy it on the billing page first, then install it.", "listing": listing,
            }));
        }
    }
    Ok(json!({ "blocked": false, "reason": null, "listing": listing }))
}

async fn versions(mut input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ids: Vec<String> = serde_json::from_value(input["developerAppIds"].take())?;
    let states = Catalog::of(&ctx)?.listings(&ids).await?;
    let apps: Vec<_> = states
        .iter()
        .filter_map(|s| {
            let version = version_here(&ctx, s, None)?;
            Some(json!({ "developerAppId": s.row.id, "scopes": version.content.scopes }))
        })
        .collect();
    Ok(json!({ "apps": apps }))
}

async fn own_app(ctx: &Ctx, id: &str) -> Result<bool, Error> {
    match ctx.tools().call("developer-apps.get", json!({ "id": id })).await? {
        CallResult::Ok { .. } => Ok(true),
        CallResult::Err(e) if e.code == ErrorCode::NotFound => Ok(false),
        CallResult::Err(e) => Err(e.into()),
    }
}

async fn block(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = str_of(&input, "developerAppId").unwrap_or_default();
    let state = Catalog::of(&ctx)?.listing(id).await?;
    let visible = state.is_some_and(|s| s.listed || s.row.account_id == ctx.tenant.account_id)
        || own_app(&ctx, id).await?
        || !installed_here(&ctx, Some(id)).await?.is_empty();
    if !visible {
        return Err(not_found().into());
    }
    let db = db_of(&ctx)?;
    let before = block_of(db, id, true).await?;
    let blocked = input["blocked"] == true;
    let out = json!({ "developerAppId": id, "blocked": blocked });
    if before.as_ref().and_then(|b| b.bool("blocked")).unwrap_or(false) == blocked {
        return Ok(kept(&ctx, out));
    }
    let version = write_block(db, id, blocked).await?;
    ctx.activity.change(ChangeLine {
        sub_account: Place::Account,
        ..ChangeLine::new(
            BLOCK,
            id,
            before.as_ref().map(|r| json_object(&json!({ "blocked": r.bool("blocked") }))),
            Some(json_object(&json!({ "blocked": blocked }))),
            before.and_then(|r| r.i64("version")),
            version,
        )
    });
    Ok(out)
}

async fn review(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user = acting_user(&ctx.tenant).ok_or_else(|| ToolError::forbidden("Only a person, or an assistant acting for one, does this."))?;
    let id = str_of(&input, "developerAppId").unwrap_or_default();
    if installed_here(&ctx, Some(id)).await?.is_empty() {
        return Err(not_found().into());
    }
    let db = db_of(&ctx)?;
    let before = review_of(db, id, &user).await?;
    let here = ctx.tenant.sub_account_id.as_deref();
    let previous = before.as_ref().and_then(|r| r.str("sub_account_id"));
    if before.is_some() && here.is_some() {
        if previous.is_none() {
            return Err(ToolError::forbidden("You reviewed this app from the Account; change your review there.").into());
        }
        if previous.as_deref() != here {
            return Err(ToolError::forbidden("You reviewed this app from another Sub-account; change your review there or from the Account.").into());
        }
    }
    let out = |r: &Row| {
        json!({
            "id": r.string("id"), "developerAppId": id, "stars": r.i64("stars"), "text": r.string("body"),
            "createdAt": r.string("created_at"), "updatedAt": r.string("updated_at"),
        })
    };
    if let Some(r) = &before {
        if r.value("stars") == input["stars"] && r.value("body") == input["text"] {
            return Ok(kept(&ctx, out(r)));
        }
    }
    let line = json!({
        "subAccountId": previous.as_deref().or(here), "developerAppId": id,
        "userId": user, "stars": input["stars"], "body": input["text"],
    });
    let review_id = before.as_ref().map_or_else(new_id, |r| r.string("id"));
    let written = write_review(db, &review_id, &line).await?;
    ctx.activity.change(ChangeLine {
        sub_account: Place::of(written.str("sub_account_id")),
        ..ChangeLine::new(
            REVIEW,
            written.string("id"),
            before.as_ref().map(review_line),
            Some(json_object(&line)),
            before.and_then(|r| r.i64("version")),
            written.i64("version").unwrap_or(0),
        )
    });
    Ok(out(&written))
}

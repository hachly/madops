// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, Place};
use madops_base::error::{Error, ToolError};
use madops_base::identity::crypto::{random_b64url, sha256_hex};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, same_value, str_of};
use madops_base::record::{EXAMPLE_ID, db_of, invalid, json_object, kept, not_found, one};
use madops_base::shared::safe_url;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::{params, z};
use serde_json::{Value, json};

use crate::catalog::{Catalog, Content, Decision, State, Version};
use crate::shapes::{Page, content_input, listing, market, page_fields, scope, version};
use crate::store::{DECISION, LISTING, NextListing, own_listing, write_listing, writes_of};

pub fn tools() -> Vec<Tool> {
    let output = z::object([("listing", listing()), ("privateLinkToken", z::string().nullable())]);
    let decision = z::enumeration(&["approve", "reject", "take-down"]);
    let decision_out = z::object([
        ("id", z::uuid()),
        ("developerAppId", z::uuid()),
        ("n", z::number().int()),
        ("decision", decision.clone()),
        ("note", z::string().nullable()),
        ("decidedAt", z::bounded_offset_instant()),
    ]);
    let queued = z::object([
        ("developerAppId", z::uuid()),
        ("accountId", z::uuid()),
        ("accountName", z::string()),
        ("version", version()),
        ("live", version().nullable()),
        ("scopesAdded", z::array(scope())),
        ("takenDown", z::boolean()),
    ]);
    vec![
        Tool {
            name: "marketplace.listings.submit",
            title: "Submit an app to the marketplace",
            description: "Submits one of your registered developer apps for listing in the marketplace, with its description, screenshots, the scopes it asks for (all of the app's when left out), its price (free for now) and a support contact. It is reviewed before it is public; until then only your own Account and holders of its private install link can install it. The private link's token is shown once (apps.install takes it as link). Submitting an app already listed submits a new version.",
            examples: vec![
                json!({"developerAppId": EXAMPLE_ID, "description": "Keeps your calendars in step with the bookings made here.", "screenshots": ["https://apps.example/screens/1.png"], "price": {"kind": "free"}, "supportContact": {"email": "support@apps.example"}}),
            ],
            input: content_input(),
            output: output.clone(),
            shown_once: vec!["privateLinkToken"],
            tables: vec!["marketplace_listings"],
            permission: Permission { module: "apps", action: RoleAction::Publish },
            includes: vec!["developer-apps.get"],
            handler: handler(|input, ctx| publish(input, ctx, false)),
            ..market(ActionClass::Reversible)
        },
        Tool {
            name: "marketplace.listings.update",
            title: "Change an app listing",
            description: "Changes your listing: any content change (name, tagline, description, screenshots, support contact, or the scopes, which follow the app's own when left out) is a new version that goes back to review, while the approved one stays public and installed copies keep the scopes they were approved for. listed false takes the app out of the marketplace (installed copies keep working) and true puts it back; while it is out, a version waiting for review is not reviewed; newPrivateLink makes a new private install link, shown once, and the old one stops working.",
            examples: vec![json!({"developerAppId": EXAMPLE_ID, "tagline": "Two-way calendar sync"})],
            input: content_input()
                .partial_keys(&["description", "supportContact"])
                .extend([("listed", z::boolean().optional()), ("newPrivateLink", z::boolean().optional())]),
            output,
            shown_once: vec!["privateLinkToken"],
            tables: vec!["marketplace_listings"],
            permission: Permission { module: "apps", action: RoleAction::Publish },
            includes: vec!["developer-apps.get"],
            handler: handler(|input, ctx| publish(input, ctx, true)),
            ..market(ActionClass::Reversible)
        },
        Tool {
            name: "marketplace.listings.review",
            title: "Review an app listing",
            description: "Operators only: approves or rejects the version of a listing that waits for review (a rejection says why), or takes a listed app out of the marketplace, saying why. To approve or reject, give n, the number of the version you looked at: if the developer has changed it since, nothing is decided. Taking an app out needs no n. An approved version is public at once and installed copies keep their scopes until an Admin approves new ones; approving a newer version puts a taken-down app back. A later decision replaces an earlier one.",
            examples: vec![json!({"developerAppId": EXAMPLE_ID, "decision": "approve", "n": 1})],
            input: z::object([("developerAppId", z::uuid()), ("decision", decision), ("n", z::number().int().optional()), ("note", z::string().trim().min(1).max(2000).optional())]),
            output: z::object([("decision", decision_out.nullable()), ("listing", listing())]),
            scope: ToolScope::Account,
            principals: vec![PrincipalKind::Operator],
            tables: vec!["marketplace_decisions"],
            permission: Permission { module: "operations", action: RoleAction::ManageSettings },
            handler: handler(review),
            ..market(ActionClass::Compensatable)
        },
        Tool {
            name: "marketplace.listings.queue",
            title: "Open the listing review queue",
            description: "Operators only: the listings with a version waiting for review, oldest first, with the version, the approved one it would replace and the Account that submitted it.",
            examples: vec![json!({})],
            input: z::object(page_fields()),
            output: z::object([("listings", z::array(queued)), ("cursor", z::string().nullable())]),
            scope: ToolScope::Account,
            principals: vec![PrincipalKind::Operator],
            permission: Permission { module: "operations", action: RoleAction::View },
            handler: handler(queue),
            ..market(ActionClass::Read)
        },
    ]
}

fn https_url(value: &str, path: &str) -> Result<String, ToolError> {
    safe_url(value, &["https"]).ok_or_else(|| invalid(path, format!("{value} is not an https address.")))
}

fn content_from(input: &Value, base: Option<&Content>, app: &Value) -> Result<Content, Error> {
    if input["price"]["kind"] == "paid" {
        return Err(invalid("price.kind", "Listings are free for now; paid apps come once marketplace billing exists.").into());
    }
    let description =
        str_of(input, "description").or_else(|| base.map(|b| b.description.as_str())).ok_or_else(|| invalid("description", "Describe what the app does."))?;
    let contact = match input.get("supportContact") {
        Some(c) => {
            let url = str_of(c, "url").map(|url| https_url(url, "supportContact.url")).transpose()?;
            json!({ "email": c["email"], "url": url })
        }
        None => base.map_or(Value::Null, |b| b.support_contact.clone()),
    };
    if contact["email"].is_null() && contact["url"].is_null() {
        return Err(invalid("supportContact", "Give a support contact: an email address or an https support page.").into());
    }
    let allowed: Vec<String> = serde_json::from_value(app["scopes"].clone())?;
    let mut scopes: Vec<String> = match input.get("scopes") {
        Some(value) => serde_json::from_value(value.clone())?,
        None => allowed.clone(),
    };
    if let Some((i, scope)) = scopes.iter().enumerate().find(|(_, s)| !allowed.contains(s)) {
        return Err(invalid(format!("scopes.{i}"), format!("The app does not ask for {scope}; add it to the app first (developer-apps.update).")).into());
    }
    scopes.sort();
    scopes.dedup();
    let screenshots = match input["screenshots"].as_array() {
        None => base.map(|b| b.screenshots.clone()).unwrap_or_default(),
        Some(urls) => {
            urls.iter().enumerate().map(|(i, url)| https_url(url.as_str().unwrap_or_default(), &format!("screenshots.{i}"))).collect::<Result<_, _>>()?
        }
    };
    Ok(Content {
        name: str_of(input, "name").or_else(|| base.map(|b| b.name.as_str())).or_else(|| str_of(app, "name")).unwrap_or_default().into(),
        tagline: match str_of(input, "tagline") {
            None => base.and_then(|b| b.tagline.clone()),
            Some("") => None,
            Some(s) => Some(s.to_owned()),
        },
        description: description.to_owned(),
        screenshots,
        price: json!({ "kind": "free" }),
        support_contact: contact,
        scopes,
    })
}

async fn developer_app(ctx: &Ctx, id: &str) -> Result<Value, Error> {
    Ok(ctx.tools().call("developer-apps.get", json!({ "id": id })).await?.into_result()?)
}

async fn lock_review(ctx: &Ctx, id: &str) -> Result<(), Error> {
    db_of(ctx)?.query("SELECT pg_advisory_xact_lock(hashtextextended('marketplace.listings:' || $1::uuid::text, 0))", params![id]).await?;
    Ok(())
}

async fn publish(input: Value, ctx: Ctx, update: bool) -> Result<Value, Error> {
    let id = str_of(&input, "developerAppId").unwrap_or_default();
    let (app, row) = if update {
        let before = own_listing(&ctx, id).await?.ok_or_else(not_found)?;
        (developer_app(&ctx, id).await?, Some(before))
    } else {
        (developer_app(&ctx, id).await?, own_listing(&ctx, id).await?)
    };
    lock_review(&ctx, id).await?;
    let catalog = Catalog::of(&ctx)?;
    let decisions = catalog.decisions(str_of(&app, "id").unwrap_or(id)).await?;
    let reviewed = decisions.iter().map(|d| d.n).max().unwrap_or(0);
    let state = row.map(|r| State::new(r, decisions));
    let before = state.as_ref().map(|s| &s.row);
    let latest = before.and_then(|r| r.latest());
    let base = if update { latest.map(|v| &v.content) } else { None };
    let content = content_from(&input, base, &app)?;
    let changed = latest.is_none_or(|v| !same_value(&json!(v.content), &json!(content)));
    let was_withdrawn = before.is_some_and(|r| r.withdrawn);
    let withdrawn = input["listed"].as_bool().map_or(was_withdrawn, |listed| !listed);
    let token = (before.is_none() || input["newPrivateLink"] == true).then(|| format!("mpl_{}", random_b64url(32)));
    if let Some(s) = &state {
        if !changed && withdrawn == was_withdrawn && token.is_none() {
            return Ok(kept(&ctx, json!({ "listing": s.out(), "privateLinkToken": null })));
        }
    }
    let writes = writes_of(&ctx, id).await?;
    let next = changed.then(|| {
        let n = latest.map_or(0, |v| v.n).max(reviewed).max(writes) + 1;
        Version { n, content, submitted_at: iso_ms(ctx.now()) }
    });
    let new_hash = token.as_deref().map(sha256_hex);
    let written = write_listing(
        &ctx,
        before,
        NextListing {
            id: if update { before.map_or(id, |r| &r.id) } else { id },
            sub_account_id: if update { before.and_then(|r| r.sub_account_id.as_deref()) } else { str_of(&app, "subAccountId") },
            live: if changed { state.as_ref().and_then(State::live) } else { before.and_then(|r| r.live.as_ref()) },
            pending: next.as_ref().or_else(|| before.and_then(|r| r.pending.as_ref())),
            withdrawn,
            private_link_hash: new_hash.as_deref().or_else(|| before.and_then(|r| r.private_link_hash.as_deref())),
        },
    )
    .await?;
    let after = catalog.state(written).await?;
    if let Some(version) = after.pending().filter(|_| after.waits() && !state.as_ref().is_some_and(State::waits)) {
        let told = json!({ "operatorListing": { "name": version.content.name, "new": after.live().is_none() } });
        ctx.activity.event(BusinessEventInput {
            record_kind: Some(LISTING.to_owned()),
            record_id: Some(id.to_owned()),
            ..BusinessEventInput::new("marketplace.listing.submitted", json_object(&told))
        });
    }
    Ok(json!({ "listing": after.out(), "privateLinkToken": token }))
}

async fn in_staff_realm(ctx: &Ctx) -> Result<(), Error> {
    let install = one(db_of(ctx)?, "SELECT tenancy.install_account_id() AS id", &[]).await?;
    if install.and_then(|row| row.str("id")).as_deref() != Some(&ctx.tenant.account_id) {
        return Err(ToolError::forbidden("Listings are reviewed from our staff realm.").into());
    }
    Ok(())
}

async fn review(input: Value, ctx: Ctx) -> Result<Value, Error> {
    in_staff_realm(&ctx).await?;
    let app_id = str_of(&input, "developerAppId").unwrap_or_default();
    lock_review(&ctx, app_id).await?;
    let mut state = Catalog::of(&ctx)?.listing(app_id).await?.ok_or_else(not_found)?;
    let choice = str_of(&input, "decision").unwrap_or_default();
    let note = str_of(&input, "note");
    if choice != "approve" && note.is_none() {
        let message = if choice == "reject" {
            "Say why the version is rejected; its developer reads it."
        } else {
            "Say why the app is taken out of the marketplace; its developer reads it."
        };
        return Err(invalid("note", message).into());
    }
    let n = if choice == "take-down" {
        let live = state.live().ok_or_else(|| invalid("decision", "The app has no approved version in the marketplace to take out."))?;
        if state.taken_down {
            return Ok(kept(&ctx, json!({ "decision": null, "listing": state.out() })));
        }
        live.n
    } else {
        let waiting = state
            .row
            .pending
            .as_ref()
            .filter(|_| !(state.pending_approved && choice == "reject"))
            .ok_or_else(|| invalid("decision", "No version of this listing waits for review."))?;
        let seen = input["n"].as_i64().ok_or_else(|| invalid("n", "Give n, the number of the version you looked at."))?;
        if seen != waiting.n {
            return Err(invalid("n", "The app was changed since you opened it. Look at the new version first.").into());
        }
        if (choice == "approve" && state.pending_approved)
            || (choice == "reject" && state.pending_state == Some("rejected") && state.review_note.as_deref() == note)
        {
            return Ok(kept(&ctx, json!({ "decision": null, "listing": state.out() })));
        }
        waiting.n
    };
    let id = new_id();
    let now = ctx.now();
    let row = &state.row;
    let made = one(
        db_of(&ctx)?,
        "INSERT INTO marketplace_decisions (account_id, id, listing_account_id, listing_id, n, decision, note, decided_by)
         VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, $6, $7) RETURNING decided_at",
        params![&id, &row.account_id, &row.id, n, choice, note, &ctx.tenant.principal.id],
    )
    .await?;
    let at = made.and_then(|r| r.ms("decided_at")).unwrap_or(now);
    let decision = json!({ "id": id, "developerAppId": row.id, "n": n, "decision": choice, "note": note, "decidedAt": iso_ms(at) });
    let after = json!({ "listingAccountId": row.account_id, "developerAppId": row.id, "n": n, "decision": choice, "note": note });
    ctx.activity.change(ChangeLine { sub_account: Place::Account, ..ChangeLine::new(DECISION, id, None, Some(json_object(&after)), None, 1) });
    state.decisions.push(Decision { n, decision: choice.into(), note: note.map(str::to_owned), at });
    let after = State::new(state.row, state.decisions);
    Ok(json!({ "decision": decision, "listing": after.out() }))
}

async fn queue(input: Value, ctx: Ctx) -> Result<Value, Error> {
    in_staff_realm(&ctx).await?;
    let waiting = Catalog::of(&ctx)?.waiting().await?;
    let (page, cursor) = Page::from(&input).slice(waiting);
    let listings: Vec<_> = page
        .iter()
        .filter_map(|(s, name)| {
            let pending = s.pending()?;
            let added: Vec<_> = pending.content.scopes.iter().filter(|scope| !s.live().is_some_and(|v| v.content.scopes.contains(scope))).collect();
            Some(json!({
                "developerAppId": s.row.id, "accountId": s.row.account_id, "accountName": name,
                "version": pending, "live": s.live(), "scopesAdded": added, "takenDown": s.taken_down,
            }))
        })
        .collect();
    Ok(json!({ "listings": listings, "cursor": cursor }))
}

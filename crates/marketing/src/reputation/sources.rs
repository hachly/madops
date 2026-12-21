// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, acting_user, db_of, invalid, place_of, record_tool};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::seams::engine::{DueEvent, cancel_events, due_event, take_due};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::marketing::accounts::{place_json, sign_in_context, sign_in_link, started_by};
use crate::objects::{Row, change_row, field, id_of, insert_row, log_change, must_load, obj, principal_of, reconnect_row, row_of, rows_of, str_list, text};
use crate::outside::{again, outside};
use crate::reputation::common::{SOURCE, TOKEN_PURPOSE, keep_sync, read_reviews, reconnected, review_source, reviews_ask, sites_of, source_out, sync_source, ReviewsAsk};
use crate::reputation::forget::plan_source_forget;
use crate::reputation::settings::notify_new_reviews;

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

async fn held_by_another(db: &Db, place: &Place, source: &Row) -> Result<bool, Error> {
    let Some(own) = field(source, "token_secret_id").as_str() else { return Ok(false) };
    let Some(token) = secrets::get(db, own, TOKEN_PURPOSE).await? else { return Ok(false) };
    let mut params = place_params(place);
    params.extend([Param::from(madops_base::z::value_string(field(source, "site"))), Param::from(id_of(source))]);
    let others = rows_of(
        &db.query(
            "SELECT token_secret_id FROM review_sources WHERE sub_account_id = $1 AND account_id = $2 AND site = $3 AND id <> $4 AND status = 'connected' AND token_secret_id IS NOT NULL",
            &params,
        )
        .await?,
    );
    for other in &others {
        if secrets::get(db, &text(field(other, "token_secret_id")), TOKEN_PURPOSE).await?.as_deref() == Some(token.as_str()) {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn review_sources_connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let site_name = text(&input["site"]);
    let Some(site) = sites.get(&site_name).cloned() else {
        let names: Vec<String> = sites.all.iter().map(|s| s.name()).collect();
        let listed = if names.is_empty() { "none".to_owned() } else { names.join(", ") };
        return Err(invalid("site", format!("{site_name} cannot be connected here: no provider for it is set up. Sites: {listed}.")).into());
    };
    let nothing = json!({ "source": null, "sources": [], "signInUrl": null, "imported": 0, "choices": [], "leftOut": [], "notConnected": [], "pending": null });
    let code = input.get("code").and_then(Value::as_str).map(str::to_owned);
    let pending = input.get("pending").and_then(Value::as_str).map(str::to_owned);
    if code.is_none() && pending.is_none() {
        let mut out = nothing.clone();
        out["signInUrl"] = json!(sign_in_link(db_of(&ctx)?, &started_by(&place, acting_user(&ctx.tenant)), &site).await?);
        return Ok(kept(&ctx, out));
    }
    let refs: Option<Vec<String>> = input.get("refs").map(str_list);
    if pending.is_some() && (refs.is_none() || !site.has("choose")) {
        return Err(if refs.is_none() {
            invalid("refs", "Give refs: the locations to connect, among the choices the sign-in answered.")
        } else {
            invalid("pending", format!("{}'s sign-in offers no choice of locations; connect it with its code.", site.label()))
        }
        .into());
    }
    let signed_in = match &code {
        None => Value::Null,
        Some(_) => sign_in_context(&site, &place_json(&place), input.get("state").and_then(Value::as_str)).await?,
    };
    let signer = json!({ "accountId": place.account_id, "subAccountId": place.sub_account_id });
    let (net, chosen_refs, given_pending, given_code) = (site.clone(), refs.clone(), pending.clone(), code.clone());
    let got = outside(&ctx, again(OutsideAgain::ChecksFirst), move || async move {
        let answer = match (&given_pending, &chosen_refs) {
            (Some(pending), Some(refs)) if net.has("choose") => {
                let chosen = net.call("choose", vec![json!(pending), signer, json!(refs)]).await.map_err(Error::from)?;
                if chosen["ok"].as_bool() == Some(true) {
                    let locations: Vec<Value> = chosen["locations"].as_array().cloned().unwrap_or_default().into_iter().filter(|l| refs.iter().any(|r| Some(r.as_str()) == l["ref"].as_str())).collect();
                    json!({ "ok": true, "token": chosen["token"], "rights": chosen["rights"], "locations": locations, "pending": null, "leftOut": [] })
                } else {
                    chosen
                }
            }
            _ => {
                let first = net.call("connect", vec![json!(given_code.clone().unwrap_or_default()), signed_in]).await.map_err(Error::from)?;
                if first["ok"].as_bool() != Some(true) {
                    first
                } else {
                    let waits = first.get("pending").is_some_and(|p| !p.is_null()) && net.has("choose");
                    json!({
                        "ok": true,
                        "token": first["token"],
                        "rights": first["rights"],
                        "locations": if waits { first.get("locations").filter(|l| !l.is_null()).cloned().unwrap_or_else(|| json!([])) } else { json!([first["location"]]) },
                        "pending": if waits { first["pending"].clone() } else { Value::Null },
                        "leftOut": first.get("leftOut").filter(|l| !l.is_null()).cloned().unwrap_or_else(|| json!([])),
                    })
                }
            }
        };
        if answer["ok"].as_bool() != Some(true) || !answer["pending"].is_null() || !str_list(&answer["rights"]).iter().any(|r| r == "reviews") {
            return Ok(json!({ "answer": answer, "read": [] }));
        }
        let mut read = Vec::new();
        for location in answer["locations"].as_array().cloned().unwrap_or_default() {
            let reviews = read_reviews(ReviewsAsk { site: net.clone(), token: text(&answer["token"]), ref_: text(&location["ref"]) }).await;
            read.push(json!({ "location": location, "reviews": reviews }));
        }
        Ok(json!({ "answer": answer, "read": read }))
    })
    .await?;
    let db = db_of(&ctx)?;
    let answer = &got["answer"];
    let read = got["read"].as_array().cloned().unwrap_or_default();
    let which = if pending.is_some() { "pending" } else { "code" };
    let label = site.label();
    if answer["ok"].as_bool() != Some(true) {
        return Err(invalid(which, format!("{label} refused the sign-in: {}", text(&answer["reason"]))).into());
    }
    if !str_list(&answer["rights"]).iter().any(|r| r == "reviews") {
        return Err(invalid(which, format!("{label}'s sign-in did not grant access to reviews, which connecting needs; sign in again and allow it.")).into());
    }
    if !answer["pending"].is_null() {
        let mut out = nothing;
        out["choices"] = json!(answer["locations"].as_array().cloned().unwrap_or_default().iter().map(|l| json!({ "ref": l["ref"], "name": l["name"] })).collect::<Vec<_>>());
        out["leftOut"] = json!(answer["leftOut"].as_array().cloned().unwrap_or_default().iter().map(|l| json!({ "name": l["name"], "why": l["why"] })).collect::<Vec<_>>());
        out["pending"] = answer["pending"].clone();
        return Ok(kept(&ctx, out));
    }
    if read.is_empty() {
        return Err(invalid(which, format!("{label}'s sign-in gave no location to connect.")).into());
    }
    let notify = notify_new_reviews(db, &place).await?;
    let mut connected: Vec<Row> = Vec::new();
    let mut imported = 0;
    let token = text(&answer["token"]);
    let own_credentials = input.get("ownCredentials").and_then(Value::as_bool);
    for entry in &read {
        let location = &entry["location"];
        let secret_id = secrets::put(db, PutSecret { purpose: TOKEN_PURPOSE.into(), value: token.clone(), sub_account_id: None }).await?;
        let mut params = place_params(&place);
        params.extend([Param::from(site.name()), Param::from(text(&location["ref"]))]);
        let existing = db.query("SELECT * FROM review_sources WHERE sub_account_id = $1 AND account_id = $2 AND site = $3 AND external_ref = $4 FOR UPDATE", &params).await?.first().map(row_of);
        let now_iso = madops_base::json::iso_ms(ctx.now());
        let row = match &existing {
            Some(existing) => {
                let row = reconnect_row(
                    &ctx,
                    db,
                    &place,
                    &SOURCE,
                    existing,
                    &secret_id,
                    &obj(vec![
                        ("status", json!("connected")),
                        ("status_reason", Value::Null),
                        ("name", location["name"].clone()),
                        ("review_url", location["reviewUrl"].clone()),
                        ("report_url", location["reportUrl"].clone()),
                        ("own_credentials", json!(own_credentials.unwrap_or(field(existing, "own_credentials").as_bool() == Some(true)))),
                        ("connected_by", json!(principal_of(&ctx))),
                        ("connected_at", json!(now_iso)),
                    ]),
                )
                .await?;
                if field(existing, "status").as_str() != Some("connected") {
                    reconnected(&ctx, &id_of(existing));
                }
                row
            }
            None => {
                let row = insert_row(
                    db,
                    &place,
                    &SOURCE,
                    &obj(vec![
                        ("id", json!(madops_base::ids::new_id())),
                        ("site", json!(site.name())),
                        ("kind", site.fact("kind").clone()),
                        ("name", location["name"].clone()),
                        ("external_ref", location["ref"].clone()),
                        ("review_url", location["reviewUrl"].clone()),
                        ("report_url", location["reportUrl"].clone()),
                        ("status", json!("connected")),
                        ("token_secret_id", json!(secret_id)),
                        ("own_credentials", json!(own_credentials.unwrap_or(false))),
                        ("connected_by", json!(principal_of(&ctx))),
                        ("connected_at", json!(now_iso)),
                    ]),
                )
                .await?;
                log_change(&ctx, &SOURCE, None, &row);
                row
            }
        };
        ctx.activity.event(BusinessEventInput::new("reputation.source.connected", obj(vec![("sourceId", json!(id_of(&row))), ("site", json!(site.name()))])));
        let synced = sync_source(&ctx, db, &place, &sites, &row, &notify, Some(&entry["reviews"]), existing.is_some()).await?;
        keep_sync(db, &ctx, &id_of(&row)).await?;
        imported += synced.added;
        connected.push(must_load(db, &place, &SOURCE, &id_of(&row), false).await?);
    }
    let out: Vec<Value> = connected.iter().map(|row| source_out(&sites, row)).collect();
    let not_connected: Vec<String> = match (&pending, &refs) {
        (Some(_), Some(refs)) => refs.iter().filter(|r| !read.iter().any(|e| e["location"]["ref"].as_str() == Some(r.as_str()))).cloned().collect(),
        _ => Vec::new(),
    };
    let mut result = nothing;
    result["source"] = out.first().cloned().unwrap_or(Value::Null);
    result["sources"] = json!(out);
    result["imported"] = json!(imported);
    result["notConnected"] = json!(not_connected);
    Ok(result)
}

async fn review_sources_disconnect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let id = text(&input["id"]);
    let first = must_load(db_of(&ctx)?, &place, &SOURCE, &id, false).await?;
    if field(&first, "status").as_str() == Some("disconnected") {
        return Ok(kept(&ctx, source_out(&sites, &first)));
    }
    let site = sites.get(&madops_base::z::value_string(field(&first, "site"))).cloned();
    let token = match field(&first, "token_secret_id").as_str() {
        Some(held) => secrets::get(db_of(&ctx)?, held, TOKEN_PURPOSE).await?,
        None => None,
    };
    let shared = token.is_some() && held_by_another(db_of(&ctx)?, &place, &first).await?;
    if let (Some(token), Some(site)) = (&token, &site)
        && !shared
    {
        let (net, token) = (site.clone(), token.clone());
        outside(&ctx, again(OutsideAgain::ChecksFirst), move || async move { net.call("revoke", vec![json!(token)]).await.map_err(Error::from) }).await?;
    }
    let db = db_of(&ctx)?;
    let source = must_load(db, &place, &SOURCE, &id, true).await?;
    if field(&source, "status").as_str() == Some("disconnected") {
        return Ok(kept(&ctx, source_out(&sites, &source)));
    }
    let secret_id = field(&source, "token_secret_id").as_str().map(str::to_owned);
    let (row, _) = change_row(&ctx, db, &place, &SOURCE, &source, &obj(vec![("status", json!("disconnected")), ("status_reason", Value::Null)]), false).await?;
    let mut params = place_params(&place);
    params.push(Param::from(id_of(&source)));
    let after = db.query("UPDATE review_sources SET token_secret_id = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *", &params).await?.first().map(row_of);
    if let Some(secret_id) = secret_id {
        secrets::delete(db, &secret_id).await?;
    }
    cancel_events(db, &format!("review-sources.sync:{}", id_of(&source))).await?;
    let shown = after.unwrap_or(row);
    plan_source_forget(db, &ctx, &shown, site.as_ref(), "disconnected").await?;
    reconnected(&ctx, &id_of(&source));
    ctx.activity.event(BusinessEventInput::new("reputation.source.disconnected", obj(vec![("sourceId", json!(id_of(&source)))])));
    Ok(source_out(&sites, &shown))
}

async fn review_sources_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let mut params = place_params(&place);
    params.push(input.get("status").and_then(Value::as_str).map_or(Param::Null, Param::from));
    let found = rows_of(&db_of(&ctx)?.query("SELECT * FROM review_sources WHERE sub_account_id = $1 AND account_id = $2 AND ($3::text IS NULL OR status = $3) ORDER BY connected_at, id", &params).await?);
    Ok(json!({ "sources": found.iter().map(|r| source_out(&sites, r)).collect::<Vec<_>>() }))
}

async fn review_sources_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sites = sites_of(&ctx).await?;
    Ok(source_out(&sites, &must_load(db_of(&ctx)?, &place_of(&ctx.tenant)?, &SOURCE, &text(&input["id"]), false).await?))
}

async fn review_sources_sync(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let none = json!({ "sourceId": null, "added": 0, "edited": 0, "removed": 0 });
    let db = db_of(&ctx)?;
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, none));
    }
    let id = match event.data.get("sourceId") {
        Some(v @ Value::String(s)) if ID.parse(v).is_ok() => s.clone(),
        _ => return Ok(kept(&ctx, none)),
    };
    let mut params = place_params(&place);
    params.push(Param::from(id.as_str()));
    let first = db.query("SELECT * FROM review_sources WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?.first().map(row_of);
    if let Some(first) = &first
        && field(first, "status").as_str() == Some("needs-reconnect")
    {
        plan_source_forget(db, &ctx, first, sites.get(&madops_base::z::value_string(field(first, "site"))), "revoked").await?;
    }
    let Some(first) = first.filter(|f| field(f, "status").as_str() == Some("connected")) else { return Ok(kept(&ctx, none)) };
    keep_sync(db, &ctx, &id_of(&first)).await?;
    let answer = match reviews_ask(db, &sites, &first).await? {
        None => None,
        Some(ask) => Some(outside(&ctx, again(OutsideAgain::Reads), move || async move { Ok(read_reviews(ask).await) }).await?),
    };
    let tx = db_of(&ctx)?;
    let source = tx.query("SELECT * FROM review_sources WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &params).await?.first().map(row_of);
    let Some(source) = source else { return Ok(kept(&ctx, none)) };
    let notify = notify_new_reviews(tx, &place).await?;
    let synced = sync_source(&ctx, tx, &place, &sites, &source, &notify, answer.as_ref(), true).await?;
    if !synced.revoked && field(&source, "status").as_str() == Some("connected") {
        keep_sync(tx, &ctx, &id_of(&source)).await?;
    }
    let out = json!({ "sourceId": id_of(&source), "added": synced.added, "edited": synced.edited, "removed": synced.removed });
    Ok(if synced.added + synced.edited + synced.removed == 0 && !synced.revoked { kept(&ctx, out) } else { out })
}

async fn review_sources_sites(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sites = sites_of(&ctx).await?;
    let list: Vec<Value> = sites
        .all
        .iter()
        .map(|site| {
            let reasons = site.fact("reportReasons");
            json!({
                "name": site.name(),
                "label": site.label(),
                "kind": site.fact("kind"),
                "signIn": site.has("signIn.authorize") || site.has("signIn.checkState"),
                "takesReports": !reasons.is_null(),
                "reportReasons": if reasons.is_array() { reasons.clone() } else { json!([]) },
                "profile": site.has("profile.get"),
                "closedToOutsideAgents": site.bool_fact("closedToOutsideAgents"),
            })
        })
        .collect();
    Ok(json!({ "sites": list }))
}

pub fn source_tools() -> Vec<Tool> {
    vec![
        // review-sources.connect
        record_tool(Tool {
            name: "review-sources.connect",
            title: "Connect a review site",
            description: "Connects a review site (a business profile, a social page's reviews or a review site) through the site's own sign-in. Without code it answers the site's sign-in link for a person to finish; with the code the sign-in handed back (and the state, where the link carried one) it connects the profile, brings its reviews in and offers its review link in review requests. A sign-in that reaches several locations connects nothing at first: it answers them as choices with a pending reference, and a second call with pending and refs (at most 25) connects each chosen location as a source of its own. Connecting a profile already here again signs it in afresh. The site's token is never shown. An agent's connect needs a person's approval, since it stores a key.",
            input: z::object([("site", z::string().min(1).max(63)), ("code", z::string().min(1).max(4000).optional()), ("state", z::string().min(1).max(2000).optional().describe("The state the site's sign-in link carried, which its callback hands back beside the code; a site whose link differs each time takes a code only with it.")), ("pending", z::string().min(1).max(4000).optional().describe("The pending sign-in an earlier call answered with its choices: give it back with refs to connect the chosen locations.")), ("refs", z::array(z::string().min(1).max(500)).min(1).max(25).optional().describe("With pending: the ref of each location to connect, among the choices.")), ("ownCredentials", z::boolean().optional().describe("The business signed in with its own developer credentials for this site, which opens it to outside agents."))]),
            output: z::object([("source", review_source().nullable()), ("sources", z::array(review_source())), ("signInUrl", z::string().nullable()), ("imported", z::number().int().gte(0)), ("choices", z::array(z::object([("ref", z::string()), ("name", z::string())]))), ("leftOut", z::array(z::object([("name", z::string()), ("why", z::string())]))), ("notConnected", z::array(z::string())), ("pending", z::string().nullable())]),
            tables: vec!["review_sources", "reviews"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("Disconnect it with review-sources.disconnect: the token goes back to the site and is deleted."),
            sensitive: Some(Sensitivity { applies_to: Some(Arc::new(|input: &Value| input.get("code").is_some() || input.get("pending").is_some())), ..Sensitivity::always(SensitiveKind::KeysPermissionsPayments) }),
            permission: Permission { module: "reputation", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A connection holds a key of one Sub-account.") },
            examples: vec![json!({ "site": "fake-reviews", "code": "review-code" }), json!({ "site": "fake-reviews" })],
            includes: vec!["contacts.get"],
            handler: handler(review_sources_connect),
            ..Tool::default()
        }),
        // review-sources.disconnect
        record_tool(Tool {
            name: "review-sources.disconnect",
            title: "Disconnect a review site",
            description: "Disconnects a review site: its token goes back to the site and is deleted, its reviews stay here, it is no longer offered in review requests, and its reviews stop updating. Where the site's terms limit how long its content is kept (Google Business Profile: 30 days), its reviews' words and authors and the location's details are then forgotten. Connect it again through the site's sign-in.",
            input: z::object([("id", ID.clone())]),
            output: review_source(),
            tables: vec!["review_sources"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The token went back to the site; connect it again with review-sources.connect."),
            permission: Permission { module: "reputation", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A connection holds a key of one Sub-account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(review_sources_disconnect),
            ..Tool::default()
        }),
        // review-sources.list
        record_tool(Tool {
            name: "review-sources.list",
            title: "List review sites",
            description: "The Sub-account's review sites, connected or not, with each one's status, review link and share of review requests.",
            input: z::object([("status", z::enumeration(&["connected", "needs-reconnect", "disconnected"]).optional())]),
            output: z::object([("sources", z::array(review_source()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A connection holds a key of one Sub-account.") },
            examples: vec![json!({  }), json!({ "status": "connected" })],
            handler: handler(review_sources_list),
            ..Tool::default()
        }),
        // review-sources.get
        record_tool(Tool {
            name: "review-sources.get",
            title: "Read a review site",
            description: "One connected review site: its status, review link and share of review requests.",
            input: z::object([("id", ID.clone())]),
            output: review_source(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A connection holds a key of one Sub-account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(review_sources_get),
            ..Tool::default()
        }),
        // review-sources.sync
        record_tool(Tool {
            name: "review-sources.sync",
            title: "Read a review site's reviews again",
            description: "For the platform's timers only: every 15 minutes a connected review site's reviews are read again, bringing in new ones, edits and removals.",
            input: due_event(),
            output: z::object([("sourceId", ID.clone().nullable()), ("added", z::number().int()), ("edited", z::number().int()), ("removed", z::number().int())]),
            tables: vec!["review_sources", "reviews"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What the site holds stands; a review read in is changed only by the site's own next read."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A connection holds a key of one Sub-account.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "review-sources.sync-due", "recordKind": null, "recordId": null, "data": { "sourceId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-18T09:00:00.000Z" })],
            platform_calls: vec!["contacts.get"],
            handler: handler(review_sources_sync),
            ..Tool::default()
        }),
        // review-sources.sites
        record_tool(Tool {
            name: "review-sources.sites",
            title: "List the review sites you can connect",
            description: "The review sites this install can connect, each with its name (what review-sources.connect takes as site), label, kind (a review site or a business profile), whether its sign-in hands the code back to the app by itself (signIn; otherwise it shows a code to give connect), whether it takes reports through its API (and the reasons it takes, which reviews.report names), whether its business profile can be edited here, and whether its terms close it to outside agents.",
            input: z::object([]),
            output: z::object([("sites", z::array(z::object([("name", z::string()), ("label", z::string()), ("kind", z::enumeration(&["review-site", "business-profile"])), ("signIn", z::boolean()), ("takesReports", z::boolean()), ("reportReasons", z::array(z::string())), ("profile", z::boolean()), ("closedToOutsideAgents", z::boolean())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("What the install offers, not configuration of a Sub-account.") },
            examples: vec![json!({  })],
            handler: handler(review_sources_sites),
            ..Tool::default()
        }),
    ]
}

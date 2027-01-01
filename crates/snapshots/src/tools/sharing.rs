// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::runtime::operations::operation_token;
use madops_base::attention::{app_link, fix_page};
use madops_base::context::{BusinessEventInput, CheckFor, CheckedFor, Ctx, Place as LinePlace, kept};
use madops_base::error::{Error, ErrorCode, NeedsPerson, ToolError};
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::kit::{bearer_text, new_bearer, not_a_guess};
use madops_base::record::{db_of, forbidden, invalid, lock_key, not_found};
use madops_base::seams::copying::{SetupError, caller_here};
use madops_base::seams::declared::brands::brands;
use madops_base::shared::links::{LinkPlace, link_origin};
use madops_base::tool::{ActionClass, Calls, CostEstimate, RoleAction, SensitiveKind, Tool, UndoRule, handler};
use madops_base::tenant::PrincipalKind;
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use super::{int_of, permission, str_of};
use crate::define::{EXAMPLE_ID, MODULE, snapshot_tool};
use crate::reach::{account_may, origins_reached, require_origin};
use crate::schemas::{id, instant, money, share_link, snapshot};
use crate::snapshot::{live_snap, snap_out, version_of};
use crate::store::{
    LINK_KIND, Link, PURCHASE_KIND, Purchase, PurchaseBy, SNAPSHOT_KIND, Shared, Snap, SnapLoad, VERSION_KIND, Version, links_of, load_link, load_snap, load_version, load_versions,
    locked_purchase, log_row, payment_failed, purchase_status, save_link, save_purchase, save_snap, save_version, shared_by_token, unanswered,
};
use madops_base::json::object_of as object;

pub fn tools() -> Vec<Tool> {
    vec![create_tool(), revoke_tool(), list_tool(), import_tool(), shared_tool(), purchase_tool(), complete_tool(), stuck_tool()]
}

fn status_of(status: &str, expires_at: Option<&str>, now: i64) -> &'static str {
    if status == "revoked" {
        return "revoked";
    }
    if expires_at.and_then(date_parse).is_some_and(|at| at <= now) {
        return "expired";
    }
    "active"
}

fn closed(shared: &Shared, now: i64) -> Option<&'static str> {
    match status_of(&shared.status, shared.expires_at.as_deref(), now) {
        "revoked" => Some("This link was revoked by the Account that shared it, so it no longer works."),
        "expired" => Some("This link expired, so it no longer works. Ask for a new one."),
        _ if shared.gone => Some("The Snapshot this link shared was deleted, so it no longer works."),
        _ => None,
    }
}

async fn origin_of(ctx: &Ctx) -> String {
    let host = crate::platform().and_then(|p| brands(&p.seams)).map(|b| b.link_host(true));
    let place = LinkPlace { account_id: ctx.tenant.account_id.clone(), sub_account_id: ctx.tenant.sub_account_id.clone(), brand_id: ctx.tenant.brand_id.clone() };
    link_origin(host.as_deref(), &place, "").await
}

fn link_out(link: &Link, now: i64, origin: &str) -> Result<Value, Error> {
    Ok(json!({
        "id": link.id,
        "snapshotId": link.snapshot_id,
        "version": link.version,
        "url": if origin.is_empty() { "about:blank".to_owned() } else { app_link(origin, &format!("/snapshots/shared/{}", link.token))? },
        "token": link.token,
        "expiresAt": link.expires_at,
        "protected": link.protected,
        "price": link.price,
        "status": status_of(&link.status, link.expires_at.as_deref(), now),
    }))
}

async fn import_shared(ctx: &Ctx, shared: &Shared, kind: &str) -> Result<Snap, Error> {
    let db = db_of(ctx)?;
    if shared.items.is_null() || shared.bindings.is_null() || shared.counts.is_null() || shared.content.is_null() {
        return Err(invalid("token", "This link does not share its Snapshot with this Account.").into());
    }
    let snap = save_snap(
        db,
        &Snap {
            id: new_id(),
            name: shared.snapshot_name.clone(),
            latest_version: 1,
            source_kind: kind.to_owned(),
            source_name: Some(shared.account_name.clone()),
            protected: shared.protected,
            deleted_at: None,
            row_version: 0,
        },
    )
    .await?;
    let version = save_version(
        db,
        &Version {
            id: new_id(),
            snapshot_id: snap.id.clone(),
            version: 1,
            from_sub_account_id: None,
            choice: json!([]),
            items: shared.items.clone(),
            bindings: shared.bindings.clone(),
            counts: shared.counts.clone(),
            content: shared.content.clone(),
            deleted_at: None,
            created_at: String::new(),
            row_version: 0,
        },
    )
    .await?;
    log_row(ctx, SNAPSHOT_KIND, None, &snap, None)?;
    log_row(ctx, VERSION_KIND, None, &version, None)?;
    Ok(snap)
}

async fn require_own_link_origin(ctx: &Ctx, shared: &Shared) -> Result<(), Error> {
    if shared.account_id != ctx.tenant.account_id {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let Some(link) = load_link(db, &shared.link_id, false).await? else { return Ok(()) };
    let Some(snap) = load_snap(db, &link.snapshot_id, SnapLoad { lock: false, trash: true }).await? else { return Ok(()) };
    let version = load_version(db, &snap.id, link.version.unwrap_or(snap.latest_version), false).await?;
    let from: Vec<Option<String>> = version.map(|v| vec![v.from_sub_account_id]).unwrap_or_default();
    require_origin(ctx, &snap.name, &from, "import it").await
}

fn purchase_out() -> Schema {
    z::object([
        ("status", z::enumeration(&["paid", "pending"])),
        ("paymentId", z::string().nullable()),
        ("snapshot", snapshot().nullable()),
        ("check", z::object([("url", z::string())]).optional()),
    ])
}

fn attention_key(purchase_id: &str) -> String {
    format!("snapshot-purchase:{purchase_id}")
}

fn account_event(type_: &str, data: Value) -> BusinessEventInput {
    let mut event = BusinessEventInput::new(type_, object(data));
    event.sub_account = LinePlace::Account;
    event
}

async fn complete_purchase(ctx: &Ctx, purchase: &Purchase) -> Result<Option<Value>, Error> {
    let db = db_of(ctx)?;
    let Some(shared) = shared_by_token(db, &purchase.link_token).await? else { return Ok(None) };
    if shared.content.is_null() {
        return Ok(None);
    }
    let snap = import_shared(ctx, &shared, "purchased").await?;
    let bought = save_purchase(db, &Purchase { status: "paid".into(), snapshot_id: Some(snap.id.clone()), ..purchase.clone() }).await?;
    log_row(ctx, PURCHASE_KIND, Some(purchase), &bought, None)?;
    let mut data = json!({ "purchaseId": purchase.id, "snapshotId": snap.id, "attentionResolved": attention_key(&purchase.id) });
    if let Some(bought_by) = &purchase.bought_by {
        data["notify"] = json!({
            "userIds": [bought_by],
            "kind": "record.changed",
            "title": format!("{} was imported", shared.snapshot_name),
            "body": format!("Bought from {}", shared.account_name),
            "recordId": snap.id,
            "recordKind": "snapshot",
        });
    }
    ctx.activity.event(account_event("snapshots.purchase.imported", data));
    Ok(Some(json!({ "status": "paid", "paymentId": purchase.payment_id, "snapshot": snap_out(ctx, &snap).await? })))
}

async fn standing(ctx: &Ctx, purchase: &Purchase) -> Result<Value, Error> {
    let snap = match (purchase.status.as_str(), &purchase.snapshot_id) {
        ("paid", Some(snapshot_id)) => load_snap(db_of(ctx)?, snapshot_id, SnapLoad::default()).await?,
        _ => None,
    };
    let snapshot = match &snap {
        Some(snap) => snap_out(ctx, snap).await?,
        None => Value::Null,
    };
    Ok(kept(ctx, json!({ "status": if purchase.status == "paid" { "paid" } else { "pending" }, "paymentId": purchase.payment_id, "snapshot": snapshot })))
}

async fn cannot_pay(ctx: &Ctx) -> Result<Option<String>, Error> {
    let checked = ctx
        .services
        .check_for(CheckFor { tool: Some("snapshots.purchase".into()), permission: Some(("payments".into(), RoleAction::Create)), ..CheckFor::default() })
        .await?;
    Ok(match checked {
        CheckedFor::Refused { approval_required: false, reason } => Some(format!("Buying a Snapshot pays its seller, which needs the right to create in Payments. {reason}")),
        _ => None,
    })
}

fn create_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.share-links.create",
        for_agencies: true,
        not_shown_once: vec!["token"],
        title: "Share or sell a Snapshot by link",
        description: "Makes a link that lets other Accounts import a copy of a Snapshot version (the latest unless named). It can expire, and protected copies can be applied but never shared on or exported. A Snapshot made from a Sub-account outside your reach cannot be shared. With a price, buyers pay through the Account's Payment account before the copy is imported; pricing needs the right to manage settings in Snapshots and a working Payment account.",
        input: z::object([
            ("id", id()),
            ("version", z::number().int().optional()),
            ("expiresAt", instant().optional()),
            ("protected", z::boolean().optional()),
            ("price", money().optional()),
        ]),
        output: share_link(),
        tables: vec!["snapshot_share_links"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Export),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(create),
        ..Tool::default()
    })
}

async fn can_sell(ctx: &Ctx) -> Result<bool, Error> {
    match caller_here(ctx).call_value("payments.accounts.list", json!({}), None).await {
        Ok(out) => Ok(out
            .get("accounts")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::other("payments.accounts.list answered without accounts"))?
            .iter()
            .any(|a| a.get("canTakePayments").and_then(Value::as_bool) == Some(true))),
        Err(SetupError::Failed(_)) => Ok(false),
        Err(SetupError::Error(error)) => Err(error),
    }
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let snap = live_snap(&ctx, str_of(&input, "id").unwrap_or_default(), false).await?;
    if snap.protected {
        return Err(forbidden(
            format!("{} was shared with this Account protected, so it cannot be shared on.", snap.name),
            Some("It can still be applied with snapshots.apply; only the Account that shared it can share it by link."),
        )
        .into());
    }
    let pinned = version_of(&ctx, &snap, int_of(&input, "version")).await?;
    require_origin(&ctx, &snap.name, &[pinned.from_sub_account_id.clone()], "share it").await?;
    let expires_at = str_of(&input, "expiresAt");
    if let Some(at) = expires_at {
        if date_parse(at).is_some_and(|at| at <= ctx.now()) {
            return Err(invalid("expiresAt", "A link cannot expire in the past.").into());
        }
    }
    let price = input.get("price").cloned();
    if let Some(price) = &price {
        if !account_may(&ctx, MODULE, RoleAction::ManageSettings).await? {
            return Err(forbidden("Putting a price on a Snapshot needs the right to manage settings in Snapshots.", None).into());
        }
        if price.get("amountMicros").and_then(Value::as_i64).is_some_and(|a| a < 0) {
            return Err(invalid("price", "A price cannot be below zero.").into());
        }
        if !can_sell(&ctx).await? {
            return Err(invalid("price", "There is no working Payment account to take the payments: connect a Payment account for the Account first.").into());
        }
    }
    let origin = origin_of(&ctx).await;
    if origin.is_empty() {
        return Err(invalid("id", "Set up a link domain for this Brand before sharing a Snapshot.").into());
    }
    let link = save_link(
        db_of(&ctx)?,
        &Link {
            id: new_id(),
            snapshot_id: snap.id.clone(),
            version: Some(pinned.version),
            token: new_bearer(),
            expires_at: expires_at.and_then(date_parse).map(iso_ms),
            protected: input.get("protected").and_then(Value::as_bool).unwrap_or(false),
            price: price.unwrap_or(Value::Null),
            status: "active".into(),
            row_version: 0,
        },
    )
    .await?;
    log_row(&ctx, LINK_KIND, None, &link, None)?;
    link_out(&link, ctx.now(), &origin)
}

fn revoke_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.share-links.revoke",
        ends_access: Some(("journaled", "snapshots.share-link.revoked")),
        not_shown_once: vec!["token"],
        title: "Revoke a share link",
        description: "Stops a share link from importing new copies. Copies already imported or applied stay as they are. A Snapshot made from a Sub-account outside your reach has its links revoked by someone who reaches it.",
        input: z::object([("id", id())]),
        output: share_link(),
        tables: vec!["snapshot_share_links"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Export),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(revoke),
        ..Tool::default()
    })
}

async fn revoke(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let Some(before) = load_link(db, str_of(&input, "id").unwrap_or_default(), true).await? else { return Err(not_found().into()) };
    if let Some(snap) = load_snap(db, &before.snapshot_id, SnapLoad { lock: false, trash: true }).await? {
        let from: Vec<Option<String>> = load_versions(db, &snap.id, true).await?.into_iter().map(|v| v.from_sub_account_id).collect();
        require_origin(&ctx, &snap.name, &from, "revoke its links").await?;
    }
    if before.status == "revoked" {
        let out = link_out(&before, ctx.now(), &origin_of(&ctx).await)?;
        return Ok(kept(&ctx, out));
    }
    let after = save_link(db, &Link { status: "revoked".into(), ..before.clone() }).await?;
    log_row(&ctx, LINK_KIND, Some(&before), &after, None)?;
    let mut event = account_event("snapshots.share-link.revoked", json!({ "linkId": after.id }));
    event.record_kind = Some(LINK_KIND.to_owned());
    event.record_id = Some(after.id.clone());
    ctx.activity.event(event);
    link_out(&after, ctx.now(), &origin_of(&ctx).await)
}

fn list_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.share-links.list",
        title: "List a Snapshot's share links",
        description: "Use this to list a Snapshot's share links that are not revoked, newest first. Each has its version, price (null: free), whether its copies are protected, its status (active or expired), when it expires and when it was made, with its url to copy. Revoke one with snapshots.share-links.revoke; a revoked link opens nothing and is no longer listed. Of a Snapshot made from a Sub-account outside your reach, the url and token are null.",
        input: z::object([("id", id())]),
        output: z::object([("links", z::array(share_link().extend([("url", z::url().nullable()), ("token", z::string().nullable()), ("createdAt", instant())])))]),
        bearer: Some((vec!["links.token", "links.url"], RoleAction::Export)),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::Export),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(list),
        ..Tool::default()
    })
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let Some(snap) = load_snap(db, str_of(&input, "id").unwrap_or_default(), SnapLoad::default()).await? else { return Err(not_found().into()) };
    let now = ctx.now();
    let origin = origin_of(&ctx).await;
    let from: Vec<Option<String>> = load_versions(db, &snap.id, true).await?.into_iter().map(|v| v.from_sub_account_id).collect();
    let hidden = !origins_reached(&ctx, &from).await?;
    let mut links = Vec::new();
    for (link, created_at) in links_of(db, &snap.id).await? {
        let mut out = link_out(&link, now, &origin)?;
        if hidden || origin.is_empty() {
            out["url"] = Value::Null;
        }
        if hidden {
            out["token"] = Value::Null;
        }
        out["createdAt"] = json!(created_at);
        links.push(out);
    }
    Ok(json!({ "links": links }))
}

fn import_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.import",
        title: "Import a shared Snapshot",
        description: "Imports a copy of the Snapshot another Account shared by link into this Account's Snapshots, recorded with where it came from. A priced link is bought with snapshots.purchase. A link of this Account's own imports only for someone who reaches the Sub-account its Snapshot was made from.",
        input: z::object([("token", bearer_text(z::string().min(1)))]),
        output: snapshot(),
        tables: vec!["snapshots", "snapshot_versions"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        examples: vec![json!({ "token": "example-token" })],
        handler: handler(import),
        ..Tool::default()
    })
}

async fn import(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(shared) = shared_by_token(db_of(&ctx)?, str_of(&input, "token").unwrap_or_default()).await? else { return Err(not_found().into()) };
    require_own_link_origin(&ctx, &shared).await?;
    if let Some(why) = closed(&shared, ctx.now()) {
        return Err(invalid("token", why).into());
    }
    if !shared.price.is_null() {
        return Err(ToolError { reason: Some("for_sale".into()), ..invalid("token", "This Snapshot is for sale: buy it with snapshots.purchase.") }.into());
    }
    let snap = import_shared(&ctx, &shared, "shared").await?;
    snap_out(&ctx, &snap).await
}

fn shared_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.shared.get",
        title: "Read what a share link offers",
        description: "Use this to see what a Snapshot share link from another Account offers, by its token, before importing or buying it. It answers the Snapshot's and the sharing Account's names, its price (null: free, imported with snapshots.import), whether its copies are protected, whether the link still opens, how this Account's purchase of it stands (null: not bought, or its payment failed, so it can be bought again), and mayPay: whether your Role may pay for it (create in Payments, which snapshots.purchase needs beyond its own right). For a priced link still open and not bought yet that you may pay for, fieldsUrl is the seller's payment provider's own card fields, to show in a frame: the page asks the frame for a token (the CARD_FIELDS_* messages) and gives it to snapshots.purchase as its card. The card number never reaches us.",
        input: z::object([("token", bearer_text(z::string().min(1)))]),
        output: z::object([
            ("snapshotName", z::string()),
            ("accountName", z::string()),
            ("price", money().nullable()),
            ("protected", z::boolean()),
            ("status", z::enumeration(&["active", "revoked", "expired", "gone"])),
            ("purchase", z::enumeration(&["paid", "pending"]).nullable()),
            ("mayPay", z::boolean()),
            ("fieldsUrl", z::string().nullable()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "token": "example-token" })],
        handler: handler(shared_get),
        ..Tool::default()
    })
}

async fn shared_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let token = str_of(&input, "token").unwrap_or_default();
    let Some(found) = shared_by_token(db, token).await? else { return Err(not_found().into()) };
    let status = if found.gone { "gone" } else { status_of(&found.status, found.expires_at.as_deref(), ctx.now()) };
    let bought = if found.price.is_null() { None } else { purchase_status(db, token, &found).await? };
    let purchase = bought.filter(|b| b == "paid" || b == "pending");
    let may_pay = cannot_pay(&ctx).await?.is_none();
    let mut fields_url = Value::Null;
    if !found.price.is_null() && status == "active" && purchase.is_none() && may_pay && found.account_id != ctx.tenant.account_id {
        match caller_here(&ctx).call_value("payments.card-fields.get", json!({ "sellerAccountId": found.account_id }), None).await {
            Ok(out) => fields_url = out.get("url").cloned().unwrap_or(Value::Null),
            Err(SetupError::Failed(_)) => {}
            Err(SetupError::Error(error)) => return Err(error),
        }
    }
    Ok(json!({
        "snapshotName": found.snapshot_name,
        "accountName": found.account_name,
        "price": found.price,
        "protected": found.protected,
        "status": status,
        "purchase": purchase,
        "mayPay": may_pay,
        "fieldsUrl": fields_url,
    }))
}

fn purchase_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.purchase",
        calls: Some(Calls::Only(vec!["payments.account-sales.charge"])),
        title: "Buy a Snapshot",
        description: "Buys a Snapshot another Account sells by link, paying its price through the seller's Payment account with the card given: a token from the seller's provider's own card fields, which snapshots.shared.get answers as fieldsUrl. It answers pending until the payment provider reports the payment (with `check`, the page of the buyer's own bank check when their bank asks for it first, to show in a frame); then the platform imports the copy into this Account's Snapshots by itself, and tells whoever bought it. Buying the same link again never charges again: it answers the purchase as it stands. A purchase whose payment failed (the bank's check failed or was called off, as the provider reports it) is declined, and buying again charges the card given. It needs create in Payments beyond its own right, and says so before anything is charged. An agent needs a person's approval to buy.",
        input: z::object([("token", bearer_text(z::string().min(1))), ("card", not_a_guess(z::string()))]),
        output: purchase_out(),
        tables: vec!["snapshot_purchases", "snapshots", "snapshot_versions"],
        action_class: ActionClass::Compensatable,
        permission: permission(RoleAction::Create),
        examples: vec![json!({ "token": "example-token", "card": "tok_visa" })],
        handler: handler(purchase),
        ..Tool::default()
    })
}

async fn purchase(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let token = str_of(&input, "token").unwrap_or_default();
    lock_key(db, &["snapshots.purchase", &ctx.tenant.account_id, token]).await?;
    let Some(shared) = shared_by_token(db, token).await? else { return Err(not_found().into()) };
    require_own_link_origin(&ctx, &shared).await?;
    let charge = |reference: &str| {
        json!({
            "sellerAccountId": shared.account_id,
            "amount": shared.price,
            "card": str_of(&input, "card").unwrap_or_default(),
            "description": shared.snapshot_name,
            "reference": reference,
        })
    };
    if let Some(earlier) = locked_purchase(db, PurchaseBy::Token(token)).await? {
        if earlier.status != "pending" {
            return standing(&ctx, &earlier).await;
        }
        if let Some(imported) = complete_purchase(&ctx, &earlier).await? {
            return Ok(imported);
        }
        if purchase_status(db, token, &shared).await?.is_some() {
            return standing(&ctx, &earlier).await;
        }
        if let Some(reference) = unanswered(&ctx.tenant.account_id, &earlier.status, earlier.payment_id.as_deref())
            && !payment_failed(&earlier.status, earlier.payment_id.as_deref(), &shared)
        {
            if let Err(SetupError::Error(error)) = caller_here(&ctx).call_value("payments.account-sales.charge", charge(reference), None).await {
                return Err(error);
            }
            if let Some(imported) = complete_purchase(&ctx, &earlier).await? {
                return Ok(imported);
            }
            let now = shared_by_token(db, token).await?;
            if !now.is_some_and(|now| payment_failed(&earlier.status, earlier.payment_id.as_deref(), &now)) {
                return standing(&ctx, &earlier).await;
            }
        }
        let declined = save_purchase(db, &Purchase { status: "declined".into(), ..earlier.clone() }).await?;
        log_row(&ctx, PURCHASE_KIND, Some(&earlier), &declined, None)?;
    }
    if let Some(why) = closed(&shared, ctx.now()) {
        return Err(invalid("token", why).into());
    }
    if shared.price.is_null() {
        return Err(invalid("token", "This Snapshot is shared for free: import it with snapshots.import.").into());
    }
    if ctx.not_by_a_person() && !ctx.approved {
        return Err(Error::NeedsPerson(NeedsPerson {
            kind: SensitiveKind::MoneyAboveCap,
            message: format!("Buying {} spends money, so a person must approve it.", shared.snapshot_name),
            count: None,
            cost: Some(CostEstimate {
                amount_micros: shared.price.get("amountMicros").and_then(Value::as_i64).unwrap_or(0),
                currency: shared.price.get("currency").and_then(Value::as_str).unwrap_or_default().to_owned(),
                description: shared.snapshot_name.clone(),
            }),
            later: false,
        }));
    }
    if let Some(unpaid) = cannot_pay(&ctx).await? {
        return Err(invalid("token", unpaid).into());
    }
    let purchase_id = new_id();
    let reference = format!("snapshot:{token}:{}", ctx.operation_id.as_deref().map_or_else(|| purchase_id.clone(), |id| operation_token(&ctx.tenant, id)));
    let paid = match caller_here(&ctx).call_value("payments.account-sales.charge", charge(&reference), None).await {
        Ok(paid) => paid,
        Err(SetupError::Failed(failed)) => {
            let declined = failed.error.code == ErrorCode::InvalidInput && failed.error.fields.as_deref().unwrap_or_default().iter().any(|f| f.path == "card");
            return Err(if declined {
                invalid("card", failed.error.message.clone())
            } else {
                invalid("token", format!("The payment could not start: {failed}"))
            }
            .into());
        }
        Err(SetupError::Error(error)) => return Err(error),
    };
    let payment_id = paid.get("providerPaymentId").and_then(Value::as_str).map(str::to_owned);
    let pending = save_purchase(
        db,
        &Purchase {
            id: purchase_id,
            link_token: token.to_owned(),
            seller_account_id: shared.account_id.clone(),
            status: "pending".into(),
            payment_id: payment_id.clone(),
            snapshot_id: None,
            bought_by: None,
            row_version: 0,
        },
    )
    .await?;
    log_row(&ctx, PURCHASE_KIND, None, &pending, None)?;
    let mut out = json!({ "status": "pending", "paymentId": payment_id, "snapshot": null });
    if let Some(check) = paid.get("check").filter(|c| !c.is_null()) {
        out["check"] = check.clone();
    }
    Ok(out)
}

fn system_only() -> Vec<PrincipalKind> {
    vec![PrincipalKind::System]
}

fn complete_tool() -> Tool {
    snapshot_tool(Tool {
        name: "snapshots.purchases.complete",
        title: "Import a bought Snapshot",
        description: "For the platform's job only: once the payment provider reports a Snapshot sale paid, imports the copy into the buyer Account's Snapshots, completing the purchase it recorded, and tells whoever bought it. A purchase already imported is kept as it is.",
        input: z::object([("sellerAccountId", id()), ("paymentId", z::string().min(1))]),
        output: purchase_out(),
        principals: system_only(),
        tables: vec!["snapshot_purchases", "snapshots", "snapshot_versions"],
        action_class: ActionClass::Compensatable,
        permission: permission(RoleAction::Create),
        examples: vec![json!({ "sellerAccountId": EXAMPLE_ID, "paymentId": "pay_example" })],
        handler: handler(complete),
        ..Tool::default()
    })
}

async fn complete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let by = PurchaseBy::Payment { seller_account_id: str_of(&input, "sellerAccountId").unwrap_or_default(), payment_id: str_of(&input, "paymentId").unwrap_or_default() };
    let Some(bought) = locked_purchase(db_of(&ctx)?, by).await? else { return Err(not_found().into()) };
    if bought.status != "pending" {
        return standing(&ctx, &bought).await;
    }
    match complete_purchase(&ctx, &bought).await? {
        Some(done) => Ok(done),
        None => Err(invalid("paymentId", "The link does not open the Snapshot to this Account: the Snapshot or its version is gone.").into()),
    }
}

fn stuck_tool() -> Tool {
    let tool = snapshot_tool(Tool {
        name: "snapshots.purchases.stuck",
        title: "Report a bought Snapshot that was not imported",
        description: "For the platform's job only: a Snapshot bought and paid for that could not be imported is raised in Needs attention, naming why. The payment is kept; buying it again with the same link imports it without charging again.",
        input: z::object([("sellerAccountId", id()), ("paymentId", z::string().min(1)), ("reason", z::string().max(500))]),
        output: z::object([("raised", z::boolean())]),
        principals: system_only(),
        tables: vec!["snapshot_purchases"],
        action_class: ActionClass::Irreversible,
        permission: permission(RoleAction::Create),
        examples: vec![json!({ "sellerAccountId": EXAMPLE_ID, "paymentId": "pay_example", "reason": "The Snapshot was deleted." })],
        handler: handler(stuck),
        ..Tool::default()
    });
    Tool { undo: UndoRule::none("The Needs attention item goes when the Snapshot is imported."), ..tool }
}

async fn stuck(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let by = PurchaseBy::Payment { seller_account_id: str_of(&input, "sellerAccountId").unwrap_or_default(), payment_id: str_of(&input, "paymentId").unwrap_or_default() };
    let bought = locked_purchase(db_of(&ctx)?, by).await?;
    let Some(bought) = bought.filter(|b| b.status == "pending") else { return Ok(kept(&ctx, json!({ "raised": false }))) };
    let detail = format!(
        "The payment {} went through, but the Snapshot could not be imported: {} The payment is kept. Buy it again with the same link to import it; it is not charged again.",
        bought.payment_id.as_deref().unwrap_or_default(),
        str_of(&input, "reason").unwrap_or_default()
    );
    ctx.activity.event(account_event(
        "snapshots.purchase.stuck",
        json!({
            "purchaseId": bought.id,
            "attention": {
                "key": attention_key(&bought.id),
                "kind": "snapshot-purchase",
                "title": "A bought Snapshot was not imported",
                "detail": detail,
                "about": { "kind": "snapshot-purchase", "id": bought.id },
                "fix": { "label": "Open Snapshots", "tool": null, "input": null, "url": fix_page(None, "snapshots") },
                "right": { "module": MODULE, "action": "create" },
            },
        }),
    ));
    Ok(json!({ "raised": true }))
}

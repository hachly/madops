// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::auth::request_link;
use super::common::{ID, actor, held_contacts, instant, instant_of, require_contacts, visible_contacts};
use super::offers::{is_paid, offer_data, plans_of};
use crate::access::{EntitlementFilter, EntitlementRow, ITEM_KINDS, NewEntitlement, SOURCES, Target, end_entitlement, entitlement_status, entitlements_of, insert_entitlement, log_entitlement, member_here, opens_at, unended_entitlement};
use crate::members::{MemberWrite, contact_name, is_member, keep_invited_email, log_member, member_row, put_member, signs_in_as};
use crate::store::{Find, MEMBERSHIPS, ObjectRow, get_object, member_data};
use crate::util::{event, iso, iso_value, unique};

pub const MEMBER_INVITED: &str = "memberships.member.invited";
pub const MEMBER_REMOVED: &str = "memberships.member.removed";
pub const ENTITLEMENT_GRANTED: &str = "memberships.entitlement.granted";
pub const ENTITLEMENT_ENDED: &str = "memberships.entitlement.ended";

pub fn entitlement_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("contactId", ID.clone()),
        ("offerId", ID.clone().nullable()),
        ("offerName", z::string().nullable()),
        ("item", z::object([("kind", z::enumeration(&ITEM_KINDS)), ("id", ID.clone())]).nullable()),
        ("source", z::enumeration(&SOURCES)),
        ("sourceRef", z::string().nullable()),
        ("grantedBy", z::object([("kind", z::string()), ("id", z::string()), ("onBehalfOf", z::string().optional())]).nullable()),
        ("status", z::enumeration(&["active", "scheduled", "expired", "revoked", "refunded", "removed", "deleted", "cancelled"])),
        ("startsAt", instant()),
        ("endsAt", instant().nullable()),
        ("endedAt", instant().nullable()),
        ("paid", z::boolean()),
        ("subscriptionId", ID.clone().nullable()),
    ])
}

pub struct OfferShown {
    pub name: String,
    pub paid: bool,
}

pub fn entitlement_out(e: &EntitlementRow, at_ms: i64, offer: Option<&OfferShown>) -> Value {
    let by = &e.granted_by;
    let granted_by = match (by.get("kind"), by.get("id")) {
        (Some(Value::String(kind)), Some(Value::String(id))) => {
            let mut out = json!({ "kind": kind, "id": id });
            if let Some(Value::String(behalf)) = by.get("onBehalfOf") {
                out["onBehalfOf"] = json!(behalf);
            }
            out
        }
        _ => Value::Null,
    };
    let item = match (&e.item_kind, &e.item_id) {
        (Some(kind), Some(id)) => json!({ "kind": kind, "id": id }),
        _ => Value::Null,
    };
    let subscription = match e.surfaces.get("subscriptionId") {
        Some(Value::String(s)) if e.source == "purchase" => json!(s),
        _ => Value::Null,
    };
    json!({
        "id": e.id,
        "contactId": e.contact_id,
        "offerId": e.offer_id,
        "offerName": offer.map(|o| o.name.clone()),
        "item": item,
        "source": e.source,
        "sourceRef": e.source_ref,
        "grantedBy": granted_by,
        "status": entitlement_status(e, at_ms),
        "startsAt": iso(e.starts_at),
        "endsAt": iso_value(e.ends_at),
        "endedAt": iso_value(e.ended_at),
        "paid": offer.is_some_and(|o| o.paid),
        "subscriptionId": subscription,
    })
}

fn source_of(ctx: &Ctx) -> &'static str {
    match ctx.tenant.principal.kind {
        PrincipalKind::Workflow | PrincipalKind::WorkflowAiStep => "workflow",
        PrincipalKind::Import => "import",
        _ => "hand",
    }
}

#[derive(Clone, Debug, Default)]
pub struct GrantOptions {
    pub source: String,
    pub source_ref: Option<String>,
    pub plan_id: Option<String>,
    pub starts_at: Option<i64>,
    pub ends_at: Option<i64>,
    pub make_member: bool,
    pub quiet: bool,
}

pub async fn grant_offer(ctx: &Ctx, db: &Db, place: &Place, offer: &ObjectRow, asked: &str, options: GrantOptions) -> Result<Option<EntitlementRow>, Error> {
    if offer.status != "published" {
        return Err(invalid("offerId", &format!("\"{}\" is a draft: a draft Offer cannot be granted or bought until it is published.", offer.name)).into());
    }
    let contact_id = if options.make_member { signs_in_as(db, place, asked).await? } else { asked.to_owned() };
    let at_ms = ctx.now();
    let d = offer_data(offer);
    if let Some(held) = unended_entitlement(db, place, &contact_id, Target::Offer(&offer.id), true).await? {
        match held.ends_at {
            Some(end) if end <= at_ms => {
                let ended = end_entitlement(db, place, &held.id, end, "expired").await?;
                log_entitlement(ctx, Some(&held), &ended);
            }
            _ => return Ok(None),
        }
    }
    let member = member_row(db, place, &contact_id, true).await?;
    if !is_member(member.as_ref()) && options.make_member {
        let made = put_member(
            db,
            place,
            &contact_id,
            at_ms,
            MemberWrite {
                status: "invited".to_owned(),
                invited_at: Some(at_ms),
                invited_by: actor(ctx),
                joined_at: None,
                removed_at: None,
                profile: member.as_ref().map_or_else(|| json!({}), |m| m.profile.clone()),
            },
        )
        .await?;
        keep_invited_email(db, place, &contact_id).await?;
        log_member(ctx, member.as_ref(), &made);
        if !options.quiet {
            event(ctx, MEMBER_INVITED, Some(("contact", &contact_id)), json!({ "contactId": contact_id }));
            request_link(ctx, db, place, &contact_id, "invite").await?;
        }
    } else if !is_member(member.as_ref()) {
        return Err(not_found().into());
    }
    let opens = instant_of(d["opensAt"].as_str(), "opensAt")?;
    let starts_at = options.starts_at.unwrap_or(at_ms).max(opens.unwrap_or(i64::MIN));
    let mut ends: Vec<i64> = Vec::new();
    if let Some(end) = options.ends_at {
        ends.push(end);
    }
    if let Some(close) = instant_of(d["closesAt"].as_str(), "closesAt")? {
        ends.push(close);
    }
    if let Some(days) = d["accessDays"].as_f64() {
        ends.push(starts_at + (days * 86_400_000.0) as i64);
    }
    let made = insert_entitlement(
        db,
        place,
        at_ms,
        NewEntitlement {
            contact_id: contact_id.clone(),
            offer_id: Some(offer.id.clone()),
            item: None,
            source: options.source.clone(),
            source_ref: options.source_ref.clone(),
            plan_id: options.plan_id.clone(),
            granted_by: actor(ctx),
            starts_at,
            ends_at: ends.iter().copied().min(),
            surfaces: None,
        },
    )
    .await?;
    log_entitlement(ctx, None, &made);
    let course_ids: Vec<Value> = d["items"].as_array().map(|items| items.iter().filter(|i| i["kind"] == "course").map(|i| i["id"].clone()).collect()).unwrap_or_default();
    event(
        ctx,
        ENTITLEMENT_GRANTED,
        Some(("contact", &contact_id)),
        json!({ "contactId": contact_id, "offerId": offer.id, "entitlementId": made.id, "source": options.source, "courseIds": course_ids }),
    );
    Ok(Some(made))
}

pub async fn end_offer(ctx: &Ctx, db: &Db, place: &Place, held: &EntitlementRow, reason: &str) -> Result<EntitlementRow, Error> {
    let ended = end_entitlement(db, place, &held.id, ctx.now(), reason).await?;
    log_entitlement(ctx, Some(held), &ended);
    event(
        ctx,
        ENTITLEMENT_ENDED,
        Some(("contact", &held.contact_id)),
        json!({ "contactId": held.contact_id, "offerId": held.offer_id, "entitlementId": held.id, "reason": reason }),
    );
    Ok(ended)
}

fn ids_of(input: &Value, key: &str) -> Vec<String> {
    input.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

async fn grant(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let offer = get_object(db, &place, "offer", input["offerId"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let contacts = held_contacts(&ctx, db, &place, &ids_of(&input, "contactIds")).await?;
    let source = source_of(&ctx);
    let ends_at = instant_of(input.get("endsAt").and_then(Value::as_str), "endsAt")?;
    if ends_at.is_some_and(|end| end <= ctx.now()) {
        return Err(invalid("endsAt", "The end must be in the future.").into());
    }
    let started_at = if source == "import" { instant_of(input.get("startedAt").and_then(Value::as_str), "startedAt")? } else { None };
    let paid = is_paid(&plans_of(db, &place, std::slice::from_ref(&offer.id)).await?);
    let mut made: Vec<EntitlementRow> = Vec::new();
    let mut held: Vec<String> = Vec::new();
    for contact_id in &contacts {
        let options = GrantOptions { source: source.to_owned(), starts_at: started_at, ends_at, make_member: true, quiet: source == "import", ..GrantOptions::default() };
        match grant_offer(&ctx, db, &place, &offer, contact_id, options).await? {
            None => held.push(contact_id.clone()),
            Some(row) => made.push(row),
        }
    }
    let mut names = Vec::new();
    for id in &held {
        names.push(contact_name(&ctx, &place, id).await?.unwrap_or_else(|| "A Contact".to_owned()));
    }
    let message = if held.is_empty() {
        Value::Null
    } else {
        json!(format!("{} already {} \"{}\": no second entitlement is made.", names.join(", "), if held.len() == 1 { "holds" } else { "hold" }, offer.name))
    };
    let shown = OfferShown { name: offer.name.clone(), paid };
    let answer = json!({
        "entitlements": made.iter().map(|e| entitlement_out(e, ctx.now(), Some(&shown))).collect::<Vec<_>>(),
        "alreadyHeld": held,
        "message": message,
    });
    Ok(if made.is_empty() { kept(&ctx, answer) } else { answer })
}

async fn revoke(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let offer = get_object(db, &place, "offer", input["offerId"].as_str().unwrap_or(""), Find { lock: false, trash: true }).await?;
    let contacts = held_contacts(&ctx, db, &place, &ids_of(&input, "contactIds")).await?;
    let mut ended: Vec<EntitlementRow> = Vec::new();
    for contact_id in &contacts {
        let Some(held) = unended_entitlement(db, &place, contact_id, Target::Offer(&offer.id), true).await? else { continue };
        ended.push(end_offer(&ctx, db, &place, &held, "revoked").await?);
    }
    if ended.is_empty() {
        return Ok(kept(&ctx, json!({ "entitlements": [] })));
    }
    let shown = OfferShown { name: offer.name.clone(), paid: false };
    Ok(json!({ "entitlements": ended.iter().map(|e| entitlement_out(e, ctx.now(), Some(&shown))).collect::<Vec<_>>() }))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let at_ms = ctx.now();
    let asked = input.get("contactId").and_then(Value::as_str).map(str::to_owned);
    let contact_ids: Option<Vec<String>> = if ctx.tenant.principal.kind == PrincipalKind::Member {
        let own = member_here(&ctx, db, &place).await?;
        if asked.as_ref().is_some_and(|a| *a != own) {
            return Err(not_found().into());
        }
        Some(vec![own])
    } else if let Some(asked) = asked {
        Some(require_contacts(&ctx, db, &place, &[asked]).await?)
    } else {
        None
    };
    let filter = EntitlementFilter { contact_ids: contact_ids.clone(), offer_id: input.get("offerId").and_then(Value::as_str).map(str::to_owned), ..EntitlementFilter::default() };
    let all = entitlements_of(db, &place, &filter).await?;
    let seen = match &contact_ids {
        Some(ids) => ids.iter().cloned().collect(),
        None => visible_contacts(&ctx, db, &place, &unique(&all.iter().map(|e| e.contact_id.clone()).collect::<Vec<_>>())).await?,
    };
    let include_ended = input.get("includeEnded") == Some(&Value::Bool(true));
    let shown: Vec<&EntitlementRow> = all
        .iter()
        .filter(|e| seen.contains(&e.contact_id) && (include_ended || (e.ended_at.is_none() && (e.ends_at.is_none() || opens_at(e, at_ms) || e.starts_at > at_ms))))
        .collect();
    let offer_ids = unique(&shown.iter().filter_map(|e| e.offer_id.clone()).collect::<Vec<_>>());
    let mut offers: BTreeMap<String, OfferShown> = BTreeMap::new();
    for id in &offer_ids {
        if let Ok(o) = get_object(db, &place, "offer", id, Find { lock: false, trash: true }).await {
            let paid = is_paid(&plans_of(db, &place, std::slice::from_ref(id)).await?);
            offers.insert(id.clone(), OfferShown { name: o.name, paid });
        }
    }
    Ok(json!({ "entitlements": shown.iter().map(|e| entitlement_out(e, at_ms, e.offer_id.as_ref().and_then(|id| offers.get(id)))).collect::<Vec<_>>() }))
}

fn permission(action: RoleAction) -> Permission {
    Permission { module: MEMBERSHIPS, action }
}

pub fn tools() -> Vec<Tool> {
    let grant_tool = record_tool(Tool {
        name: "memberships.entitlements.grant",
        title: "Grant an Offer",
        description: "Grants a published Offer to Contacts, by hand or from a workflow or an Import: each gets one entitlement recording its source, who granted it and its dates (until endsAt, the Offer's close or its days of access, whichever comes first). A Contact who is not a Member yet becomes one and gets their sign-in invite (an Import sends nothing), unless another Member signs in with their email: that Member gets the entitlement instead, since the portal's sign-in knows a person by their email. Refused for a draft Offer; a Contact who already holds it keeps it (alreadyHeld), with no second entitlement.",
        input: z::object([("offerId", ID.clone()), ("contactIds", z::array(ID.clone()).min(1).max(1000)), ("endsAt", instant().optional()), ("startedAt", instant().optional())]),
        output: z::object([("entitlements", z::array(entitlement_out_schema())), ("alreadyHeld", z::array(ID.clone())), ("message", z::string().nullable())]),
        tables: vec!["membership_entitlements", "membership_members"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Import]].concat(),
        history: true,
        copy: member_data(),
        examples: vec![json!({ "offerId": EXAMPLE_ID, "contactIds": [EXAMPLE_ID] })],
        handler: handler(grant),
        ..Tool::default()
    });
    let revoke_tool = record_tool(Tool {
        name: "memberships.entitlements.revoke",
        title: "Revoke an Offer",
        description: "Revokes an Offer from Members: each one's entitlement ends at once, on the web and in the member apps, and what it opened closes. Revoking it from more than 20 Members at once needs a person's approval for an internal agent. Undo puts each entitlement back with its original source and dates.",
        input: z::object([("offerId", ID.clone()), ("contactIds", z::array(ID.clone()).min(1).max(5000))]),
        output: z::object([("entitlements", z::array(entitlement_out_schema()))]),
        tables: vec!["membership_entitlements"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        sensitive: Some(Sensitivity { applies_to: Some(Arc::new(|input: &Value| unique(&ids_of(input, "contactIds")).len() > 20)), ..Sensitivity::always(SensitiveKind::BulkDelete) }),
        copy: member_data(),
        examples: vec![json!({ "offerId": EXAMPLE_ID, "contactIds": [EXAMPLE_ID] })],
        handler: handler(revoke),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.entitlements.list",
        title: "List entitlements",
        description: "Entitlements with their source, who granted them, their dates and whether each is active, scheduled, expired or ended: a Member's (contactId), an Offer's holders (offerId), or every one. A Member reads only their own.",
        input: z::object([("contactId", ID.clone().optional()), ("offerId", ID.clone().optional()), ("includeEnded", z::boolean().optional())]),
        output: z::object([("entitlements", z::array(entitlement_out_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Member]].concat(),
        copy: member_data(),
        examples: vec![json!({}), json!({ "contactId": EXAMPLE_ID })],
        handler: handler(list),
        ..Tool::default()
    });
    vec![grant_tool, revoke_tool, list_tool]
}

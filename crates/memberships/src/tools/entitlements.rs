// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::js::date_parse;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, db_of, invalid, lock_key, not_found, place_of, record_tool};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::auth::request_link;
use super::common::{ID, actor, held_contacts, instant, instant_of, money, recurring, require_contacts, visible_contacts};
use super::offers::{is_paid, offer_data, plans_of};
use super::visits::{Holder, SoldVisits, given_visits, grant_sold};
use crate::access::{EntitlementFilter, EntitlementRow, ITEM_KINDS, NewEntitlement, SOURCES, end_entitlement, entitlement_status, entitlements_of, held_at, insert_entitlement, keep_paid_until, log_entitlement, member_here, opens_at, paid_through, pause_entitlement};
use crate::members::{MemberWrite, contact_name, is_member, keep_invited_email, log_member, member_row, own_email, put_member, signs_in_as};
use crate::store::{Find, ObjectRow, find_object, get_object, member_data};
use crate::util::{event, iso, iso_value, unique};
use crate::visits::move_end;
use madops_base::json::strings_of as ids_of;
use crate::store::permission;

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
        ("status", z::enumeration(&["active", "paused", "scheduled", "expired", "revoked", "refunded", "removed", "deleted", "cancelled"])),
        ("startsAt", instant()),
        ("endsAt", instant().nullable()),
        ("endedAt", instant().nullable()),
        ("paid", z::boolean()),
        ("subscriptionId", ID.clone().nullable()),
    ])
}

pub const PAYMENT_READ: &str = "payments.subscriptions.get";

fn payment_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("contactId", ID.clone()),
        ("offerId", ID.clone().nullable()),
        ("offerName", z::string().nullable()),
        ("amount", money().nullable().optional()),
        ("recurring", recurring().nullable().optional()),
    ])
}

pub fn payments_ended_schema() -> Schema {
    z::array(z::object([("id", ID.clone()), ("contactId", ID.clone()), ("offerId", ID.clone().nullable()), ("cancelled", z::boolean())]))
}

pub fn amount_of(subscription: &Value) -> Value {
    match (subscription["unitAmount"]["amountMicros"].as_i64(), subscription["quantity"].as_i64()) {
        (Some(unit), Some(quantity)) => json!({ "amountMicros": unit * quantity, "currency": subscription["unitAmount"]["currency"] }),
        _ => Value::Null,
    }
}

pub async fn hold_purchase(db: &Db, id: &str) -> Result<(), Error> {
    lock_key(db, &["memberships.purchase", id]).await
}

pub async fn subscription_now(ctx: &Ctx, hold: Option<&Db>, id: &str) -> Result<Option<Value>, Error> {
    let mut next = id.to_owned();
    loop {
        if let Some(db) = hold {
            hold_purchase(db, &next).await?;
        }
        let found = match ctx.tools().call(PAYMENT_READ, json!({ "id": next })).await?.into_result() {
            Ok(found) => found,
            Err(error) if error.code == ErrorCode::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        match found["movedToId"].as_str() {
            Some(to) => next = to.to_owned(),
            None => return Ok(Some(found)),
        }
    }
}

pub async fn payments_running(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, offer_id: Option<&str>) -> Result<Vec<Value>, Error> {
    let mut out: Vec<Value> = Vec::new();
    let filter = EntitlementFilter { contact_ids: Some(vec![contact_id.to_owned()]), offer_id: offer_id.map(str::to_owned), ..EntitlementFilter::default() };
    for e in entitlements_of(db, place, &filter).await? {
        let (Some(id), Some(offer_id)) = (e.subscription_id(), &e.offer_id) else { continue };
        let Some(s) = subscription_now(ctx, None, id).await? else { continue };
        let charges = s["status"] != "cancelled" && (s["cancelAtPeriodEnd"] != Value::Bool(true) || s["status"] == "past-due");
        if charges && !out.iter().any(|seen| seen["id"] == s["id"]) {
            let offer = find_object(db, place, "offer", offer_id, Find { lock: false, trash: true }).await?;
            out.push(json!({ "id": s["id"], "contactId": contact_id, "offerId": offer_id, "offerName": offer.map(|o| o.name), "amount": amount_of(&s), "recurring": s["recurring"] }));
        }
    }
    Ok(out)
}

pub async fn cancel_payments(ctx: &Ctx, db: &Db, place: &Place, contacts: &[String], offer_id: Option<&str>, named: &[String]) -> Result<Vec<Value>, Error> {
    let mut running = Vec::new();
    for contact_id in contacts {
        running.extend(payments_running(ctx, db, place, contact_id, offer_id).await?);
    }
    for (i, id) in named.iter().enumerate() {
        if !running.iter().any(|s| s["id"].as_str() == Some(id.as_str())) {
            return Err(invalid(&format!("cancelSubscriptionIds.{i}"), "That is not a recurring payment these Members still make for this portal's Offers; nothing changed.").into());
        }
    }
    let mut out = Vec::new();
    for s in &running {
        let cancelled = named.iter().any(|id| s["id"].as_str() == Some(id.as_str()));
        if cancelled {
            ctx.tools().call("payments.subscriptions.cancel", json!({ "id": s["id"], "at": "now" })).await?.into_result()?;
        }
        out.push(json!({ "id": s["id"], "contactId": s["contactId"], "offerId": s["offerId"], "cancelled": cancelled }));
    }
    Ok(out)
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
        "subscriptionId": e.subscription_id(),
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
    pub subscription_id: Option<String>,
    pub starts_at: Option<i64>,
    pub ends_at: Option<i64>,
    pub make_member: bool,
    pub quiet: bool,
    pub visits: Option<SoldVisits>,
}

pub async fn grant_offer(ctx: &Ctx, db: &Db, place: &Place, offer: &ObjectRow, asked: &str, options: GrantOptions) -> Result<Option<EntitlementRow>, Error> {
    if offer.status != "published" {
        return Err(invalid("offerId", &format!("\"{}\" is a draft: a draft Offer cannot be granted or bought until it is published.", offer.name)).into());
    }
    let contact_id = if options.make_member { signs_in_as(db, place, asked).await? } else { asked.to_owned() };
    let at_ms = ctx.now();
    let d = offer_data(offer);
    let opens = instant_of(d["opensAt"].as_str(), "opensAt")?;
    let starts_at = options.starts_at.unwrap_or(at_ms).max(opens.unwrap_or(i64::MIN));
    let mut ends: Vec<i64> = Vec::new();
    if let Some(end) = options.ends_at {
        ends.push(end);
    }
    if options.subscription_id.is_none() {
        ends.extend(instant_of(d["closesAt"].as_str(), "closesAt")?);
        ends.extend(d["accessDays"].as_f64().map(|days| starts_at + (days * 86_400_000.0) as i64));
    }
    lock_key(db, &["memberships.offer", &contact_id, &offer.id]).await?;
    let bought = options.source == "purchase";
    let same = EntitlementFilter { offer_id: Some(offer.id.clone()), source_ref: options.source_ref.clone(), ..EntitlementFilter::default() };
    if bought && entitlements_of(db, place, &same).await?.iter().any(|e| e.plan_id == options.plan_id && e.subscription_id() == options.subscription_id.as_deref()) {
        return Ok(None);
    }
    let theirs = EntitlementFilter { contact_ids: Some(vec![contact_id.clone()]), offer_id: Some(offer.id.clone()), unended_only: true, ..EntitlementFilter::default() };
    let held: Vec<EntitlementRow> = entitlements_of(db, place, &theirs).await?.into_iter().filter(|e| e.ends_at.is_none_or(|end| end > at_ms)).collect();
    let visits = if bought { options.visits.clone() } else { given_visits(db, place, offer, options.ends_at).await? };
    if !bought && visits.is_none() && held.iter().any(|e| e.paused().is_none()) {
        return Ok(None);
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
    } else if let Some(waiting) = member.as_ref().filter(|m| bought && !options.quiet && m.subject.is_none()) {
        let email = own_email(db, place, &contact_id).await?;
        if email.is_some() && email != waiting.invited_email {
            keep_invited_email(db, place, &contact_id).await?;
            request_link(ctx, db, place, &contact_id, "invite").await?;
        }
    }
    let mut surfaces = json!({});
    if let Some(id) = &options.subscription_id {
        surfaces["subscriptionId"] = json!(id);
    }
    if let Some(visits) = &visits {
        surfaces["visits"] = json!({ "planId": options.plan_id, "terms": visits.terms });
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
            starts_at: held.iter().map(|e| e.starts_at).fold(starts_at, i64::min),
            ends_at: ends.iter().copied().min(),
            surfaces: Some(surfaces),
        },
    )
    .await?;
    log_entitlement(ctx, None, &made);
    if let Some(visits) = &visits {
        let holder = Holder { entitlement_id: &made.id, contact_id: &made.contact_id, plan_id: options.plan_id.clone() };
        grant_sold(ctx, db, place, &holder, visits, at_ms).await?;
    }
    if !held.iter().any(|e| opens_at(e, at_ms)) {
        let course_ids: Vec<Value> = d["items"].as_array().map(|items| items.iter().filter(|i| i["kind"] == "course").map(|i| i["id"].clone()).collect()).unwrap_or_default();
        event(
            ctx,
            ENTITLEMENT_GRANTED,
            Some(("contact", &contact_id)),
            json!({ "contactId": contact_id, "offerId": offer.id, "entitlementId": made.id, "source": options.source, "courseIds": course_ids }),
        );
    }
    Ok(Some(made))
}

pub async fn follow_pause(ctx: &Ctx, db: &Db, place: &Place, subscription: &Value) -> Result<i64, Error> {
    let paused = (subscription["status"] == "paused" && !subscription["paidDaysLeft"].is_null()).then(|| json!({ "until": subscription["resumesOn"], "days": subscription["paidDaysLeft"] }));
    let theirs = EntitlementFilter { subscription_id: subscription["id"].as_str().map(str::to_owned), unended_only: true, ..EntitlementFilter::default() };
    let mut changed = 0;
    for held in entitlements_of(db, place, &theirs).await?.iter().filter(|e| e.paused() != paused.as_ref()) {
        log_entitlement(ctx, Some(held), &pause_entitlement(db, place, &held.id, paused.as_ref()).await?);
        let kept = held.paused().filter(|was| paused.is_none() && was["days"].as_i64().unwrap_or(0) > 0);
        if let Some(until) = kept.and_then(|_| subscription["currentPeriodEnd"].as_str().and_then(date_parse)) {
            move_end(ctx, db, place, &held.contact_id, &held.id, until).await?;
            if paid_through(held) {
                keep_paid_until(db, place, &held.id, until).await?;
            }
        }
        changed += 1;
    }
    Ok(changed)
}

pub async fn close(ctx: &Ctx, db: &Db, place: &Place, rows: &[EntitlementRow], reason: &str) -> Result<Vec<EntitlementRow>, Error> {
    let mut ended: Vec<EntitlementRow> = Vec::new();
    for held in rows {
        let Some(after) = end_entitlement(db, place, &held.id, ctx.now(), reason).await? else { continue };
        log_entitlement(ctx, Some(held), &after);
        ended.push(after);
    }
    for (i, e) in ended.iter().enumerate() {
        let theirs = EntitlementFilter { contact_ids: Some(vec![e.contact_id.clone()]), offer_id: e.offer_id.clone(), unended_only: true, ..EntitlementFilter::default() };
        let told = e.offer_id.is_some() && ended[..i].iter().any(|b| b.contact_id == e.contact_id && b.offer_id == e.offer_id);
        if !told && (e.offer_id.is_none() || !entitlements_of(db, place, &theirs).await?.iter().any(|o| opens_at(o, ctx.now()))) {
            event(ctx, ENTITLEMENT_ENDED, Some(("contact", &e.contact_id)), json!({ "contactId": e.contact_id, "offerId": e.offer_id, "entitlementId": e.id, "reason": reason }));
        }
    }
    Ok(ended)
}

pub async fn close_all(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, offer_id: Option<&str>, reason: &str) -> Result<Vec<EntitlementRow>, Error> {
    let theirs = EntitlementFilter { contact_ids: Some(vec![contact_id.to_owned()]), offer_id: offer_id.map(str::to_owned), unended_only: true, ..EntitlementFilter::default() };
    close(ctx, db, place, &entitlements_of(db, place, &theirs).await?, reason).await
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
        ended.extend(close_all(&ctx, db, &place, contact_id, Some(&offer.id), "revoked").await?);
    }
    let subscriptions = cancel_payments(&ctx, db, &place, &contacts, Some(&offer.id), &unique(&ids_of(&input, "cancelSubscriptionIds"))).await?;
    let shown = OfferShown { name: offer.name.clone(), paid: false };
    let answer = json!({ "entitlements": ended.iter().map(|e| entitlement_out(e, ctx.now(), Some(&shown))).collect::<Vec<_>>(), "subscriptions": subscriptions });
    Ok(if ctx.activity.recorded() { answer } else { kept(&ctx, answer) })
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
        .filter(|e| seen.contains(&e.contact_id) && (include_ended || (e.ended_at.is_none() && (e.ends_at.is_none() || held_at(e, at_ms) || e.starts_at > at_ms))))
        .collect();
    let offer_ids = unique(&shown.iter().filter_map(|e| e.offer_id.clone()).collect::<Vec<_>>());
    let mut offers: BTreeMap<String, OfferShown> = BTreeMap::new();
    for id in &offer_ids {
        if let Ok(o) = get_object(db, &place, "offer", id, Find { lock: false, trash: true }).await {
            let paid = is_paid(&plans_of(db, &place, std::slice::from_ref(id)).await?);
            offers.insert(id.clone(), OfferShown { name: o.name, paid });
        }
    }
    let mut answer = json!({ "entitlements": shown.iter().map(|e| entitlement_out(e, at_ms, e.offer_id.as_ref().and_then(|id| offers.get(id)))).collect::<Vec<_>>() });
    if let (Some([contact_id]), Some(Value::Bool(true))) = (contact_ids.as_deref(), input.get("includePayments")) {
        for (i, e) in shown.iter().enumerate().filter(|(_, e)| e.ends_at.is_none() && opens_at(e, at_ms)) {
            let Some(id) = e.subscription_id() else { continue };
            if let Some(s) = subscription_now(&ctx, None, id).await?.filter(|s| s["cancelAtPeriodEnd"] == Value::Bool(true)) {
                answer["entitlements"][i]["endsAt"] = s["currentPeriodEnd"].clone();
            }
        }
        let mut payments = payments_running(&ctx, db, &place, contact_id, filter.offer_id.as_deref()).await?;
        if ctx.tenant.principal.kind != PrincipalKind::Member && !ctx.services.may_do("payments", RoleAction::View).await? {
            payments = payments.iter().map(|p| json!({ "id": p["id"], "contactId": p["contactId"], "offerId": p["offerId"], "offerName": p["offerName"] })).collect();
        }
        answer["subscriptions"] = json!(payments);
    }
    Ok(answer)
}

pub fn tools() -> Vec<Tool> {
    let grant_tool = record_tool(Tool {
        name: "memberships.entitlements.grant",
        title: "Grant an Offer",
        description: "Grants a published Offer to Contacts, by hand or from a workflow or an Import: each gets one entitlement recording its source, who granted it and its dates (until endsAt, the Offer's close or its days of access, whichever comes first). A Contact who is not a Member yet becomes one and gets their sign-in invite (an Import sends nothing), unless another Member signs in with their email: that Member gets the entitlement instead, since the portal's sign-in knows a person by their email. Refused for a draft Offer; a Contact who already holds it keeps it (alreadyHeld), with no second entitlement. An Offer whose plan grants visits gives them each time, for one of the plan's periods.",
        input: z::object([("offerId", ID.clone()), ("contactIds", z::array(ID.clone()).min(1).max(1000)), ("endsAt", instant().optional()), ("startedAt", instant().optional())]),
        output: z::object([("entitlements", z::array(entitlement_out_schema())), ("alreadyHeld", z::array(ID.clone())), ("message", z::string().nullable())]),
        tables: vec!["membership_entitlements", "membership_members", "membership_visits"],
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
        description: "Revokes an Offer from Members: each one's entitlement ends at once, on the web and in the member apps, and what it opened closes. The answer lists the recurring payments for the Offer that still run (subscriptions), also those of Members whose access had already ended; those named in cancelSubscriptionIds are cancelled at once; the rest are not charged again either, and end when their next payment comes due. Revoking it from more than 20 Members at once needs a person's approval for an internal agent. Undo puts each entitlement back with its original source and dates, unless the revoke cancelled payments, which can only be corrected.",
        input: z::object([("offerId", ID.clone()), ("contactIds", z::array(ID.clone()).min(1).max(5000)), ("cancelSubscriptionIds", z::array(ID.clone()).max(5000).optional())]),
        output: z::object([("entitlements", z::array(entitlement_out_schema())), ("subscriptions", payments_ended_schema())]),
        tables: vec!["membership_entitlements", "payments.subscriptions"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: permission(RoleAction::Edit),
        sensitive: Some(Sensitivity { applies_to: Some(Arc::new(|input: &Value| unique(&ids_of(input, "contactIds")).len() > 20)), ..Sensitivity::always(SensitiveKind::BulkDelete) }),
        includes: vec![PAYMENT_READ, "payments.subscriptions.cancel"],
        copy: member_data(),
        examples: vec![json!({ "offerId": EXAMPLE_ID, "contactIds": [EXAMPLE_ID] })],
        handler: handler(revoke),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.entitlements.list",
        title: "List entitlements",
        description: "Entitlements with their source, who granted them, their dates and whether each is active, scheduled, expired or ended: a Member's (contactId), an Offer's holders (offerId), or every one. With contactId and includePayments, subscriptions lists the Member's recurring payments for these Offers that still run, with what each comes to and how often (left out for a Role that may not view Payments), also where the access they paid for has ended, and access whose recurring payment is set to end carries that end (endsAt). A Member reads only their own.",
        input: z::object([("contactId", ID.clone().optional()), ("offerId", ID.clone().optional()), ("includeEnded", z::boolean().optional()), ("includePayments", z::boolean().optional())]),
        output: z::object([("entitlements", z::array(entitlement_out_schema())), ("subscriptions", z::array(payment_out_schema()).optional())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Member]].concat(),
        includes: vec![PAYMENT_READ],
        copy: member_data(),
        examples: vec![json!({}), json!({ "contactId": EXAMPLE_ID })],
        handler: handler(list),
        ..Tool::default()
    });
    vec![grant_tool, revoke_tool, list_tool]
}

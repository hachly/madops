// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::record::country::place_zone;
use madops_base::record::{Place, db_of, place_of, record_tool};
use madops_base::shared::wall_clock::date_of;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::common::{money, recurring};
use super::offers::{closed, is_paid, offer_data, opens_later, plan_out, plans_of, product_id, trial_days};
use super::portal::{member_part, portal_visitor};
use super::visits::plan_visits;
use crate::access::{EntitlementFilter, EntitlementRow, entitlements_of, item, member_here, offer_items, opened_for_each};
use crate::store::{ListOptions, MEMBERSHIPS, ObjectRow, list_objects, member_data};
use crate::visits::grants_of;

const TRIALS_USED: &str = "payments.trials.used";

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
        ("paused", z::object([("until", z::string().nullable())]).nullable().describe("Theirs, but closed while the subscription that pays for it is paused: until when, if a day is planned.")),
        ("paid", z::boolean()),
        ("plans", z::array(z::object([("id", z::uuid()), ("name", z::string()), ("amount", money()), ("recurring", recurring().nullable()), ("trialDays", z::number().int()), ("visits", plan_visits().nullable()), ("canBuy", z::boolean())]))),
        ("canBuy", z::boolean()),
        ("opensOn", z::string().nullable()),
    ])
}

pub async fn used_up(db: &Db, place: &Place, contact_id: &str, offers: &[ObjectRow], theirs: &[EntitlementRow], at_ms: i64) -> Result<BTreeSet<String>, Error> {
    let only_visits: Vec<&ObjectRow> =
        offers.iter().filter(|o| offer_items(&o.data).is_empty() && !theirs.iter().any(|e| e.offer_id.as_ref() == Some(&o.id) && e.ended_at.is_none() && e.subscription_id().is_some())).collect();
    if only_visits.is_empty() {
        return Ok(BTreeSet::new());
    }
    let grants = grants_of(db, place, &[contact_id.to_owned()]).await?;
    let of = |o: &ObjectRow| grants.iter().filter(|g| g.offer_id.as_ref() == Some(&o.id)).collect::<Vec<_>>();
    Ok(only_visits.into_iter().filter(|o| !of(o).is_empty() && of(o).iter().all(|g| !g.unused() || !g.lasts(at_ms))).map(|o| o.id.clone()).collect())
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "catalogue").await?;
    let contact_ids = match ctx.tenant.principal.kind {
        PrincipalKind::Visitor => Vec::new(),
        _ => vec![member_here(&ctx, db, &place).await?],
    };
    let surface = input.get("surface").and_then(Value::as_str).unwrap_or("web");
    let opened = opened_for_each(db, &place, &contact_ids, ctx.now()).await?.into_values().next().unwrap_or_default();
    let offers: Vec<ObjectRow> = list_objects(db, &place, "offer", ListOptions::status("published"))
        .await?
        .into_iter()
        .filter(|o| (offer_data(o)["hidden"] != Value::Bool(true) && !closed(o, ctx.now())) || opened.offers.contains(&o.id) || opened.paused.contains_key(&o.id))
        .collect();
    let plans = plans_of(db, &place, &offers.iter().map(|o| o.id.clone()).collect::<Vec<_>>()).await?;
    let with_trial = offers.iter().filter(|o| plans.iter().any(|p| p.parent_id.as_deref() == Some(o.id.as_str()) && trial_days(p) > 0)).filter_map(product_id).collect::<Vec<_>>();
    let had = match contact_ids.first().filter(|_| !with_trial.is_empty()) {
        Some(contact_id) => ctx.tools().call(TRIALS_USED, json!({ "contactId": contact_id, "productIds": with_trial })).await?.into_result()?["productIds"].clone(),
        None => Value::Null,
    };
    let theirs = entitlements_of(db, &place, &EntitlementFilter { contact_ids: Some(contact_ids.clone()), ..EntitlementFilter::default() }).await?;
    let zone = place_zone(db, &place).await?;
    let used = match contact_ids.first() {
        Some(contact_id) => used_up(db, &place, contact_id, &offers, &theirs, ctx.now()).await?,
        None => BTreeSet::new(),
    };
    let mut hidden_paid = false;
    let mut out = Vec::new();
    for offer in &offers {
        let d = offer_data(offer);
        let own: Vec<ObjectRow> = plans.iter().filter(|p| p.parent_id.as_deref() == Some(offer.id.as_str()) && p.status != "withdrawn").cloned().collect();
        let paid = is_paid(&own);
        let held = (opened.offers.contains(&offer.id) && !used.contains(&offer.id)) || theirs.iter().any(|e| e.offer_id.as_ref() == Some(&offer.id) && e.ended_at.is_none() && e.starts_at > ctx.now());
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
        let had_it = product_id(offer).is_some_and(|id| had.as_array().is_some_and(|had| had.contains(&json!(id))));
        let access: Vec<&EntitlementRow> = theirs.iter().filter(|e| e.offer_id.as_ref() == Some(&offer.id)).collect();
        let subscribed = access.iter().any(|e| e.ended_at.is_none() && e.subscription_id().is_some());
        let bought = d["oncePerPerson"] == true && (held || access.iter().any(|e| e.source == "purchase" && e.ended_reason.as_deref() != Some("refunded")));
        if bought && !held && (used.contains(&offer.id) || access.iter().all(|e| e.ended_at.is_some())) {
            continue;
        }
        let buys = |p: &ObjectRow| !bought && !opened.paused.contains_key(&offer.id) && (!held || (p.data["visits"].is_object() && !(subscribed && p.data["recurring"].is_object())));
        let sells = surface == "web" || (surface == "ios-branded" && !ios.is_null()) || (surface == "android-branded" && !android.is_null());
        let shown_plans: Vec<Value> = if sells {
            own.iter()
                .map(|row| {
                    let p = plan_out(row);
                    json!({ "id": p["id"], "name": p["name"], "amount": p["amount"], "recurring": p["recurring"], "trialDays": if had_it { json!(0) } else { p["trialDays"].clone() }, "visits": p["visits"], "canBuy": buys(row) })
                })
                .collect()
        } else {
            Vec::new()
        };
        out.push(json!({
            "id": offer.id,
            "name": offer.name,
            "description": d["description"],
            "items": d["items"],
            "held": held,
            "paused": opened.paused.get(&offer.id).map(|until| json!({ "until": until })),
            "paid": paid,
            "plans": shown_plans,
            "canBuy": sells && paid && own.iter().any(buys),
            "opensOn": opens_later(offer, ctx.now()).map(|at| date_of(at, &zone).into_string()),
        }));
    }
    Ok(json!({ "offers": out, "someOnTheWeb": hidden_paid }))
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "memberships.catalogue.list",
        title: "Browse the portal's Offers",
        description: "A Member's catalogue, which anyone reads too with the portal's address: the Sub-account's published Offers that are not hidden, with what each opens, which the Member holds (paused: closed while its subscription is), and, where the surface allows, prices and checkout. In the neutral iOS app paid digital Offers do not appear at all (at most a plain line that some items are on the web); the neutral Android app shows Offers but sells none; a branded app sells only what is on its store. The catalogue part turned off is not found.",
        input: z::object([("portal", z::string().min(1).max(100).optional()), ("surface", surface().optional())]),
        output: z::object([("offers", z::array(entry())), ("someOnTheWeb", z::boolean())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        principals: vec![PrincipalKind::Member, PrincipalKind::Visitor],
        visitor: Some(portal_visitor()),
        copy: member_data(),
        includes: vec![TRIALS_USED],
        examples: vec![json!({}), json!({ "surface": "ios-neutral" })],
        handler: handler(list),
        ..Tool::default()
    })]
}

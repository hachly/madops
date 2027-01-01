// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, OutsideOptions, OutsideWork, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::kit::list_query::Page;
use madops_base::record::country::place_country;
use madops_base::record::schemas::ID;
use madops_base::record::state::AfterProvider;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::seams::Seams;
use madops_base::seams::networks::pause;
use madops_base::tool::{ActionClass, CopyRule, CostEstimate, Permission, RoleAction, SensitiveKind, Sensitivity, Spends, Tool, UndoRule, handler};
use madops_base::z::{self, value_string};
use serde_json::{Map, Value, json};

use crate::marketing::ads::asked_change::{Ask, ad_to_approve, ad_to_approve_schema, ad_version, approval_shown, approved_changes, ask_clients, asked_change, asked_change_out, changed, may_undo, not_lost, reopen};
use crate::marketing::ads::common::{
    AD, AD_ACCOUNT, AdNets, Connection, Levels, ad_account_here, ad_content_of, ad_networks_in, ad_networks_of, ad_row, check_ad, problem, claim_on_account, claim_row, closed_to_caller, connection, hold_ad_agents, sent_creatives,
    lead_form_of, makes_ads_of, read_whole_next, refuse_read_only, refused_by, spec_of, status_of_delivery,
};
use crate::marketing::ads::google_lead_webhook::{google_lead_delivery, hook_base_of};
use crate::marketing::ads::leads::{LeadAd, ensure_lead_form};
use crate::marketing::ads::levels::{
    AD_CAMPAIGN, AD_SET, AdLevels, Level, LevelPlan, NewCampaign, NewSet, Period, ad_set_here, ask_person_to_spend, at_network_row, audience_of_account, refuse_fixed, settled, conflict_of, copy_ad, days_of, decide_level, delivery_of, effective_content,
    ensure_levels, figures_by, figures_of, insert_ad_campaign, insert_ad_set, levels_of_ad, net_of, plan_level, planned_levels, record_level, runs_while_paused, send_level, stand, standing_is, stopped_while_paused, str_or_null, switch_back, switched_off, targeting_of, tell_held, unique_values,
};
use crate::marketing::ads::publish_intent::{Note, PublishIntent, Raise, intent_of, keep_intent, step_words, unsure_key, unsure_of, write_intent};
use crate::marketing::approval_state::{approval_request, approval_request_of, ask_again};
use crate::marketing::common::{CAMPAIGN, MARKETING, approval_state, instant};
use crate::objects::{ObjectUndo, Row, UndoHooks, ask_before_sending, change_row, field, id_of, insert_row, iso_or_null, js_slice, load_row, log_change, number, obj, principal_of, rows_of, same_stored, text, undo_target_with};
use crate::outside::{again, outside};
use crate::providers::Net;

const LAG_RECHECKS: usize = 2;
const LAG_WAIT_MS: u64 = 3_000;

fn found_at(step: &str, found: &Value) -> bool {
    if !found["lost"].is_null() {
        return true;
    }
    match step {
        "creative" => true,
        "ad-set" => found["setThere"].as_bool() == Some(true),
        "campaign" => found["campaignThere"].as_bool() == Some(true) || found["setThere"].as_bool() == Some(true),
        _ => false,
    }
}

pub fn ad_out(campaign: &Row, ad: Option<&Row>, account: Option<&Row>, levels: Option<&AdLevels>, figures: Value) -> Value {
    let c = effective_content(campaign, levels);
    let mut conflicts: Vec<Value> = Vec::new();
    for row in [ad, levels.map(|l| &l.campaign), levels.map(|l| &l.set)] {
        if let Value::Array(list) = conflict_of(row) {
            conflicts.extend(list);
        }
    }
    let ad_account_id = match text(&c["adAccountId"]) {
        id if !id.is_empty() => id,
        _ => ad.map(|a| text(field(a, "ad_account_id"))).unwrap_or_default(),
    };
    let mut out = Map::new();
    out.insert("id".into(), json!(id_of(campaign)));
    out.insert("name".into(), json!(text(field(campaign, "name"))));
    out.insert("adAccountId".into(), json!(ad_account_id));
    out.insert("adCampaignId".into(), levels.map_or(Value::Null, |l| json!(id_of(&l.campaign))));
    out.insert("adSetId".into(), levels.map_or(Value::Null, |l| json!(id_of(&l.set))));
    out.insert("network".into(), json!(account.map(|a| text(field(a, "network"))).unwrap_or_default()));
    out.insert("currency".into(), json!(account.map(|a| text(field(a, "currency"))).unwrap_or_default()));
    out.insert("objective".into(), c["objective"].clone());
    out.insert("pageRef".into(), c["pageRef"].clone());
    out.insert("budget".into(), c["budget"].clone());
    out.insert("startsAt".into(), json!(match levels {
        Some(l) => iso_or_null(field(&l.set, "starts_at")),
        None => iso_or_null(field(campaign, "scheduled_at")),
    }));
    out.insert("endsAt".into(), json!(match levels {
        Some(l) => iso_or_null(field(&l.set, "ends_at")),
        None => iso_or_null(field(campaign, "ends_at")),
    }));
    out.insert("creatives".into(), c["creatives"].clone());
    out.insert("leadForm".into(), c["leadForm"].clone());
    out.insert("leadFormRef".into(), c.get("leadFormRef").cloned().unwrap_or(Value::Null));
    let stands = ad.filter(|a| a.get("own_delivery").is_some_and(|own| own != field(a, "delivery")));
    out.insert("status".into(), stands.map_or_else(|| field(campaign, "status").clone(), |a| json!(status_of_delivery(&delivery_of(Some(a))))));
    out.insert("delivery".into(), json!(delivery_of(ad)));
    out.insert("paused".into(), json!(switched_off(ad)));
    out.insert("deliveryReason".into(), ad.map_or(Value::Null, |a| str_or_null(field(a, "delivery_reason"))));
    out.insert("approval".into(), approval_shown(campaign, ad, levels));
    out.insert("askedChange".into(), asked_change_out(ad));
    out.insert("contentVersion".into(), json!(ad_version(campaign, ad, levels)));
    out.insert("outside".into(), json!(field(campaign, "outside").as_bool() == Some(true)));
    out.insert("figures".into(), figures);
    out.insert("conflict".into(), Value::Array(conflicts));
    out.insert("notes".into(), json!(text(field(campaign, "notes"))));
    out.insert("syncedAt".into(), json!(ad.and_then(|a| iso_or_null(field(a, "synced_at")))));
    Value::Object(out)
}

pub struct AdHere {
    pub campaign: Row,
    pub ad: Row,
    pub account: Row,
    pub levels: Option<AdLevels>,
}

pub async fn ad_here(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, id: &str, lock: bool) -> Result<AdHere, Error> {
    let campaign = load_row(db, place, &CAMPAIGN, id, lock).await?;
    let Some(campaign) = campaign.filter(|c| field(c, "type").as_str() == Some("ad") && field(c, "deleted_at").is_null()) else { return Err(not_found().into()) };
    let Some(ad) = ad_row(db, place, id, lock).await? else { return Err(not_found().into()) };
    let account = ad_account_here(ctx, db, place, nets, &value_string(field(&ad, "ad_account_id")), lock).await?;
    let levels = levels_of_ad(db, place, Some(&ad), lock).await?;
    Ok(AdHere { campaign, ad, account, levels })
}

fn reason_or(reason: &Value) -> String {
    reason.as_str().unwrap_or("The network gave no reason.").to_owned()
}

pub fn tell_delivery(ctx: &Ctx, event: &'static str, label: &str, campaign: &Row, account: &Row, delivery: &Value, reason: &Value) {
    let id = id_of(campaign);
    let key = rejected_key(&id);
    let mut data = obj(vec![("campaignId", json!(id)), ("adAccountId", json!(id_of(account))), ("delivery", delivery.clone()), ("reason", reason.clone())]);
    if delivery.as_str() == Some("rejected") {
        data.insert(
            "attention".into(),
            json!({
                "key": key,
                "kind": "ad-rejected",
                "title": format!("{label} rejected the ad \"{}\"", text(field(campaign, "name"))),
                "detail": format!("{} Change its creative; saving the change sends it for review again.", reason_or(reason)),
                "about": { "kind": CAMPAIGN.kind, "id": id },
                "fix": { "label": "Edit the ad", "tool": "ads.update", "input": { "id": id }, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &format!("marketing/ads/{id}")) },
                "right": { "module": MARKETING, "action": "edit" },
            }),
        );
    } else {
        data.insert("attentionResolved".into(), json!(key));
    }
    ctx.activity.event(BusinessEventInput::new(event, data));
}

pub fn rejected_key(id: &str) -> String {
    format!("ad-rejected:ad:{id}")
}

async fn shown_ad(db: &Db, place: &Place, campaign: &Row, ad: &Row, account: &Row, levels: Option<&AdLevels>, period: &Period) -> Result<Value, Error> {
    let id = id_of(ad);
    let mut ad = ad.clone();
    stand(db, place, Level::Ad, std::slice::from_mut(&mut ad)).await?;
    let figures = figures_by(db, place, Level::Ad, std::slice::from_ref(&id), period).await?.remove(&id).unwrap_or_else(|| figures_of(None));
    Ok(ad_out(campaign, Some(&ad), Some(account), levels, figures))
}

async fn audience_ref_of(db: &Db, place: &Place, audience_id: &Value) -> Result<Option<String>, Error> {
    let Some(audience_id) = audience_id.as_str() else { return Ok(None) };
    let found = rows_of(
        &db.query(
            "SELECT external_ref FROM ad_audiences WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(audience_id)],
        )
        .await?,
    );
    match found.first().and_then(|f| field(f, "external_ref").as_str()) {
        Some(r) => Ok(Some(r.to_owned())),
        None => Err(invalid("audienceId", "The audience has not reached the network yet; sync it with ad-audiences.sync first.").into()),
    }
}

fn money(micros: f64, currency: &str) -> String {
    madops_base::shared::money::display(micros.round() as i128, currency)
}

pub fn creatives_of(given: &Value) -> Value {
    let mut out = Map::new();
    for (k, v) in given.as_object().cloned().unwrap_or_default() {
        let mut one = Map::new();
        one.insert("headline".into(), v["headline"].clone());
        one.insert("text".into(), v["text"].clone());
        one.insert("mediaUrl".into(), v.get("mediaUrl").cloned().unwrap_or(Value::Null));
        one.insert("link".into(), v.get("link").cloned().unwrap_or(Value::Null));
        one.insert("callToAction".into(), v.get("callToAction").cloned().unwrap_or(Value::Null));
        for key in ["moreHeadlines", "moreTexts", "descriptions"] {
            if let Some(list) = v.get(key) {
                one.insert(key.into(), list.clone());
            }
        }
        if let Some(cards) = v.get("cards").and_then(Value::as_array) {
            let cards: Vec<Value> = cards
                .iter()
                .map(|k| json!({ "mediaUrl": k.get("mediaUrl").cloned().unwrap_or(Value::Null), "headline": k["headline"], "description": k.get("description").cloned().unwrap_or(Value::Null), "link": k.get("link").cloned().unwrap_or(Value::Null) }))
                .collect();
            one.insert("cards".into(), Value::Array(cards));
        }
        out.insert(k, Value::Object(one));
    }
    Value::Object(out)
}

fn is_meta(network: &Net) -> bool {
    network.fact("rules")["needsCountries"].as_bool() == Some(true)
}

fn changed_creatives(network: &Net, content: &Value, to: &Value) -> Result<Value, Error> {
    let mut out = to.clone();
    let form = content["leadForm"].is_object() || content["leadFormRef"].is_string();
    for (placement, was) in content["creatives"].as_object().into_iter().flatten() {
        let Some(now) = out.get_mut(placement) else { continue };
        let cards = now["cards"].as_array().is_some_and(|c| !c.is_empty());
        let (old_cards, moved) = (was["cards"].as_array().cloned().unwrap_or_default(), was["link"] != now["link"]);
        let to = now["link"].clone();
        if is_meta(network)
            && let Some(cards) = now.get_mut("cards").and_then(Value::as_array_mut)
        {
            let same = cards.len() == old_cards.len();
            for (i, card) in cards.iter_mut().enumerate() {
                let kept = same && card["link"] == old_cards[i]["link"];
                if form && card["link"].is_string() && !old_cards.iter().any(|old| old["link"] == card["link"]) {
                    return Err(invalid(&format!("creatives.{placement}.cards"), format!("Its lead form at {} opens from every card: a card's own link cannot be added or changed.", network.label())).into());
                }
                if card["link"].is_null() && (moved || !kept) {
                    card["link"] = to.clone();
                } else if kept {
                    card["link"] = Value::Null;
                }
            }
        }
        for (key, what) in [("mediaUrl", "picture"), ("link", "link"), ("callToAction", "button")] {
            let refuse = |why: String| Err(invalid(&format!("creatives.{placement}.{key}"), why).into());
            if was[key].is_string() && !now[key].is_string() && !(cards && key != "callToAction") {
                return refuse(format!("{} would go on showing the old {what}: choose another one, or draft a new ad without it.", network.label()));
            }
            if is_meta(network) && was[key] == now[key] {
                now[key] = Value::Null;
            } else if is_meta(network) && form && key == "link" {
                return refuse(format!("Its lead form at {} keeps the link it was made with: draft a new ad to change it.", network.label()));
            }
        }
    }
    Ok(out)
}

fn refuse_problems(content: &Value, rules: &Value, starts: Option<&str>, ends: Option<&str>, now: i64) -> Result<(), Error> {
    let problems = check_ad(content, rules, starts, ends, now, None);
    match problems.iter().find(|p| p["path"].as_str() != Some("startsAt") && p["path"].as_str() != Some("endsAt")) {
        Some(problem) => Err(invalid(&value_string(&problem["path"]), value_string(&problem["message"])).into()),
        None => Ok(()),
    }
}

enum Back {
    Change(Value),
    Delivery(String),
}

async fn send_back(network: &Net, token: &str, ref_: &str, external_ref: &str, back: Back) -> Result<(), Error> {
    match back {
        Back::Change(change) => {
            let answer = network.call("update", vec![json!(token), json!(ref_), json!(external_ref), change]).await.map_err(Error::from)?;
            if answer["ok"].as_bool() != Some(true) {
                return Err(invalid("id", format!("{} refused to take the earlier version back: {}", network.label(), value_string(&answer["reason"]))).into());
            }
        }
        Back::Delivery(delivery) => {
            let answer = network.call("setStatus", vec![json!(token), json!(ref_), json!(external_ref), json!(delivery)]).await.map_err(Error::from)?;
            if answer["ok"].as_bool() != Some(true) {
                let verb = if delivery == "active" { "resume" } else { "pause" };
                return Err(invalid("id", format!("{} refused to {verb} the ad again: {}", network.label(), value_string(&answer["reason"]))).into());
            }
        }
    }
    Ok(())
}

struct AtNetwork {
    ad: Row,
    link: Connection,
    external_ref: String,
}

async fn at_network(db: &Db, place: &Place, nets: &AdNets, id: &str) -> Result<Option<AtNetwork>, Error> {
    let Some(ad) = ad_row(db, place, id, false).await? else { return Ok(None) };
    let Some(external_ref) = field(&ad, "external_ref").as_str().map(str::to_owned) else { return Ok(None) };
    if field(&ad, "delivery").as_str() == Some("draft") {
        return Ok(None);
    }
    let Some(account) = load_row(db, place, &AD_ACCOUNT, &value_string(field(&ad, "ad_account_id")), false).await? else { return Ok(None) };
    let link = connection(None, db, nets, &account, false).await?;
    Ok(Some(AtNetwork { ad, link, external_ref }))
}

pub async fn ad_undo_hold(ctx: &Ctx, place: &Place, id: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let ad = ad_row(db, place, id, false).await?;
    let account = match &ad {
        Some(ad) => load_row(db, place, &AD_ACCOUNT, &value_string(field(ad, "ad_account_id")), false).await?,
        None => None,
    };
    if let Some(account) = account {
        hold_ad_agents(ctx, &ad_networks_of(ctx).await?, &account)?;
    }
    Ok(())
}

pub struct AdUndo {
    pub seams: Seams,
}

#[async_trait]
impl UndoHooks for AdUndo {
    async fn may_undo(&self, ctx: &Ctx, place: &Place, id: &str) -> Result<(), Error> {
        ad_undo_hold(ctx, place, id).await
    }

    async fn provider(&self, db: &Db, place: &Place, id: &str, state: &Value, _ctx: Option<&Ctx>) -> Result<Option<AfterProvider>, Error> {
        let nets = ad_networks_in(&self.seams).await?;
        let Some(there) = at_network(db, place, &nets, id).await? else { return Ok(None) };
        let Some(back) = state.as_object().and_then(|was| switch_back(was, &there.ad)) else { return Ok(None) };
        Ok(Some(Box::new(move || Box::pin(async move { send_back(&there.link.network, &there.link.token, &there.link.ref_, &there.external_ref, Back::Delivery(back)).await }))))
    }

    fn has_provider(&self) -> bool {
        true
    }
}

pub fn ad_undo(seams: Seams) -> ObjectUndo {
    undo_target_with(&AD, Arc::new(AdUndo { seams }))
}

pub async fn ad_campaign_undo_provider(seams: &Seams, db: &Db, place: &Place, id: &str, state: &Value, ctx: Option<&Ctx>) -> Result<Option<AfterProvider>, Error> {
    let Some(now) = load_row(db, place, &CAMPAIGN, id, false).await? else { return Ok(None) };
    let Some(was) = state.as_object() else { return Ok(None) };
    if field(&now, "type").as_str() != Some("ad") {
        return Ok(None);
    }
    let mut merged = now.clone();
    merged.extend(was.clone());
    merged.insert("id".into(), json!(id));
    let was_content = ad_content_of(&merged);
    let now_content = ad_content_of(&now);
    let was_name = match was.get("name") {
        None | Some(Value::Null) => field(&now, "name").clone(),
        Some(name) => name.clone(),
    };
    let same_creatives = same_stored(&was_content["creatives"], &now_content["creatives"]);
    let same_name = same_stored(&was_name, field(&now, "name"));
    if same_creatives && same_name {
        return Ok(None);
    }
    let nets = ad_networks_in(seams).await?;
    let Some(there) = at_network(db, place, &nets, id).await? else { return Ok(None) };
    let mut change = Map::new();
    if !same_name {
        change.insert("name".into(), json!(text(&was_name)));
    }
    if !same_creatives {
        may_undo(db, place, &[Ask::new(id, "ads.update", id, obj(vec![("creatives", was_content["creatives"].clone())]))]).await?;
        let Some(ctx) = ctx else { return Err(Error::other("an ad goes back at its network for whoever undoes it")) };
        let back = changed_creatives(&there.link.network, &now_content, &was_content["creatives"])?;
        change.insert("creatives".into(), sent_creatives(ctx, &back, &there.link.network, id).await?);
    }
    Ok(Some(Box::new(move || Box::pin(async move { send_back(&there.link.network, &there.link.token, &there.link.ref_, &there.external_ref, Back::Change(Value::Object(change))).await }))))
}

async fn ads_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let levels: AdLevels;
    let account: Row;
    if let Some(set_id) = input.get("adSetId").and_then(Value::as_str) {
        for level in ["objective", "budget", "startsAt", "endsAt", "pageRef", "audienceId"] {
            if input.get(level).is_some() {
                let tool = if level == "objective" || level == "budget" { "ad-campaigns.update" } else { "ad-sets.update" };
                return Err(invalid(level, format!("This is its Ad set's or Ad campaign's: change it with {tool}.")).into());
            }
        }
        let (row, campaign, found_account) = ad_set_here(&ctx, db, &place, &nets, set_id, false).await?;
        if let Some(asked) = input.get("adAccountId").and_then(Value::as_str)
            && asked != id_of(&found_account)
        {
            return Err(invalid("adAccountId", "The Ad set is on another ad account.").into());
        }
        levels = AdLevels { set: row, campaign };
        account = found_account;
    } else {
        let Some(ad_account_id) = input.get("adAccountId").and_then(Value::as_str) else {
            return Err(invalid("adAccountId", "Give the Ad set it goes in (adSetId), or the ad account with its goal, budget and dates.").into());
        };
        if input.get("objective").is_none() {
            return Err(invalid("objective", "An ad on its own needs its goal (objective).").into());
        }
        if input.get("budget").is_none() {
            return Err(invalid("budget", "An ad on its own needs its budget.").into());
        }
        if input.get("startsAt").is_none() {
            return Err(invalid("startsAt", "An ad on its own needs its start.").into());
        }
        account = ad_account_here(&ctx, db, &place, &nets, ad_account_id, false).await?;
        if let Some(audience) = input.get("audienceId").and_then(Value::as_str) {
            audience_of_account(db, &place, audience, &id_of(&account)).await?;
        }
        let name = text(&input["name"]);
        let campaign = insert_ad_campaign(
            &ctx,
            db,
            &place,
            NewCampaign { ad_account_id: id_of(&account), name: name.clone(), objective: text(&input["objective"]), budget: input["budget"].clone(), notes: None, extra: Row::new() },
        )
        .await?;
        let set = insert_ad_set(
            &ctx,
            db,
            &place,
            &campaign,
            NewSet {
                name,
                audience_id: input.get("audienceId").cloned().unwrap_or(Value::Null),
                page_ref: input.get("pageRef").cloned().unwrap_or(Value::Null),
                starts_at: input["startsAt"].clone(),
                ends_at: input.get("endsAt").cloned().unwrap_or(Value::Null),
                targeting: place_country(db, &place).await?.map_or_else(|| json!({}), |country| json!({ "countries": [country.to_uppercase()] })),
                extra: Row::new(),
            },
        )
        .await?;
        levels = AdLevels { set, campaign };
    }
    if input.get("leadForm").is_some_and(|f| !f.is_null()) && input.get("leadFormRef").is_some_and(|f| !f.is_null()) {
        return Err(invalid("leadFormRef", "Give a new lead form or one of the page's, not both.").into());
    }
    let mut content = Map::new();
    content.insert("adAccountId".into(), json!(id_of(&account)));
    content.insert("creatives".into(), creatives_of(input.get("creatives").unwrap_or(&json!({}))));
    content.insert("leadForm".into(), lead_form_of(input.get("leadForm").unwrap_or(&Value::Null)));
    if let Some(form_ref) = input.get("leadFormRef").and_then(Value::as_str).filter(|r| !r.is_empty()) {
        content.insert("leadFormRef".into(), json!(form_ref));
    }
    let id = madops_base::ids::new_id();
    let tags = Value::Array(unique_values(input.get("tags").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])));
    let campaign = insert_row(
        db,
        &place,
        &CAMPAIGN,
        &obj(vec![
            ("id", json!(id)),
            ("type", json!("ad")),
            ("name", input["name"].clone()),
            ("status", json!("draft")),
            ("scheduled_at", field(&levels.set, "starts_at").clone()),
            ("ends_at", field(&levels.set, "ends_at").clone()),
            ("content", Value::Object(content)),
            ("tags", tags),
            ("notes", json!(input.get("notes").and_then(Value::as_str).unwrap_or(""))),
            ("created_by", json!(principal_of(&ctx))),
        ]),
    )
    .await?;
    log_change(&ctx, &CAMPAIGN, None, &campaign);
    let ad = insert_row(db, &place, &AD, &obj(vec![("id", json!(id)), ("ad_account_id", json!(id_of(&account))), ("ad_set_id", json!(id_of(&levels.set))), ("delivery", json!("draft"))])).await?;
    log_change(&ctx, &AD, None, &ad);
    ctx.activity.event(BusinessEventInput::new(
        "marketing.ad.drafted",
        obj(vec![("campaignId", json!(id)), ("adAccountId", json!(id_of(&account))), ("adSetId", json!(id_of(&levels.set))), ("adCampaignId", json!(id_of(&levels.campaign)))]),
    ));
    Ok(ad_out(&campaign, Some(&ad), Some(&account), Some(&levels), figures_of(None)))
}

fn plan_json(p: &LevelPlan) -> Value {
    json!({ "change": p.change, "values": p.values, "conflicts": p.conflicts, "keptBidding": p.kept_bidding })
}

fn take_plan(p: &mut LevelPlan, done: &Value) {
    p.change = done["change"].as_object().cloned().unwrap_or_default();
    p.values = done["values"].as_object().cloned().unwrap_or_default();
    p.conflicts = done["conflicts"].as_array().cloned().unwrap_or_default();
    p.kept_bidding = done.get("keptBidding").filter(|b| !b.is_null()).cloned();
}

async fn ads_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let now_ms = ctx.now();
    let id = text(&input["id"]);
    let first = ad_here(&ctx, db, &place, &nets, &id, true).await?;
    let account = first.account.clone();
    let mut campaign = first.campaign.clone();
    let mut ad = first.ad.clone();
    let levels = first.levels.clone().unwrap_or_else(|| planned_levels(&campaign, &ad, None));
    let published = field(&ad, "external_ref").is_string() && field(&ad, "delivery").as_str() != Some("draft");
    if published {
        for fixed in ["objective", "startsAt", "audienceId", "leadForm", "leadFormRef", "pageRef"] {
            if input.get(fixed).is_some() {
                return Err(invalid(fixed, "This is fixed once the ad is at the network; draft a new ad to change it.").into());
            }
        }
    }
    if let Some(audience) = input.get("audienceId").and_then(Value::as_str) {
        audience_of_account(db, &place, audience, &id_of(&account)).await?;
    }
    let network = nets.get(&value_string(field(&account, "network"))).cloned();
    let currency = value_string(field(&account, "currency"));
    let before = effective_content(&campaign, Some(&levels));
    let mut plans: Vec<LevelPlan> = Vec::new();
    let budget_on_set = field(&levels.campaign, "budget_at").as_str() == Some("ad-set");
    let campaign_budget = if budget_on_set { None } else { input.get("budget").cloned() };
    let set_budget = if budget_on_set { input.get("budget").cloned() } else { None };
    if input.get("objective").is_some() || campaign_budget.is_some() {
        let mut ask = Map::new();
        if let Some(b) = &campaign_budget {
            ask.insert("budget".into(), b.clone());
        }
        let mut local = Map::new();
        if let Some(o) = input.get("objective") {
            local.insert("objective".into(), o.clone());
        }
        plans.push(plan_level(&AD_CAMPAIGN, Level::Campaign, &levels.campaign, ask, local));
    }
    if input.get("startsAt").is_some() || input.get("endsAt").is_some() || input.get("audienceId").is_some() || input.get("pageRef").is_some() || set_budget.is_some() {
        let mut local = Map::new();
        for (key, column) in [("startsAt", "starts_at"), ("audienceId", "audience_id"), ("pageRef", "page_ref")] {
            if let Some(v) = input.get(key) {
                local.insert(column.into(), v.clone());
            }
        }
        if input.get("audienceId").is_some() {
            local.insert("audience_left_out".into(), Value::Null);
        }
        let mut ask = Map::new();
        if let Some(e) = input.get("endsAt") {
            ask.insert("endsAt".into(), e.clone());
        }
        if let Some(b) = &set_budget {
            ask.insert("budget".into(), b.clone());
        }
        plans.push(plan_level(&AD_SET, Level::AdSet, &levels.set, ask, local));
    }
    let own = ad_content_of(&campaign);
    let mut next_own = Map::new();
    next_own.insert("adAccountId".into(), json!(match text(&own["adAccountId"]) {
        a if !a.is_empty() => a,
        _ => id_of(&account),
    }));
    next_own.insert("creatives".into(), match input.get("creatives") {
        Some(c) => creatives_of(c),
        None => own["creatives"].clone(),
    });
    next_own.insert("leadForm".into(), match input.get("leadForm") {
        Some(f) => lead_form_of(f),
        None => own["leadForm"].clone(),
    });
    let own_ref = own.get("leadFormRef").cloned().unwrap_or(Value::Null);
    next_own.insert("leadFormRef".into(), input.get("leadFormRef").cloned().unwrap_or_else(|| own_ref.clone()));
    let own_changed = !same_stored(&next_own["creatives"], &own["creatives"]) || !same_stored(&next_own["leadForm"], &own["leadForm"]) || !same_stored(&next_own["leadFormRef"], &own_ref);
    let mut values = Map::new();
    if let Some(name) = input.get("name") {
        values.insert("name".into(), name.clone());
    }
    if let Some(notes) = input.get("notes") {
        values.insert("notes".into(), notes.clone());
    }
    let mut next = before.as_object().cloned().unwrap_or_default();
    next.extend(next_own.clone());
    if let Some(o) = input.get("objective") {
        next.insert("objective".into(), o.clone());
    }
    if let Some(b) = input.get("budget") {
        next.insert("budget".into(), b.clone());
    }
    let next = Value::Object(next);
    let mut conflicts: Vec<Value> = Vec::new();
    let mut change = Map::new();
    let at = iso_ms(now_ms);
    let theirs: Vec<usize> = plans.iter().enumerate().filter(|(_, p)| at_network_row(&p.row) && p.values.iter().any(|(c, v)| !same_stored(field(&p.row, c), v))).map(|(i, _)| i).collect();
    let set_starts = iso_or_null(field(&levels.set, "starts_at"));
    let set_ends = match input.get("endsAt") {
        Some(e) => e.as_str().map(str::to_owned),
        None => iso_or_null(field(&levels.set, "ends_at")),
    };
    for p in &plans {
        refuse_fixed(p)?;
        settled(db, &place, &p.row, &p.values, now_ms).await?;
    }
    if !published && (own_changed || values.get("name").is_some_and(|n| !same_stored(n, field(&campaign, "name")))) {
        not_lost(db, &place, &id, Some("")).await?;
    }
    if own_changed && !published && let Some(mut intent) = intent_of(field(&ad, "publish_intent")) {
        if intent.made.remove("creativeRef").is_some() {
            write_intent(db, &place, &id, Some(&intent)).await?;
        }
    }
    let network_name = value_string(field(&account, "network"));
    let mut asks: Vec<Ask> = plans.iter().flat_map(|p| Ask::of_level(p.level, &p.row, p.ask.clone(), &network_name)).collect();
    let own_input = input.as_object().into_iter().flatten().filter(|(k, _)| matches!(k.as_str(), "name" | "creatives")).map(|(k, v)| (k.clone(), v.clone())).collect();
    asks.push(Ask::new(&id, "ads.update", &id, own_input));
    if let Some(network) = network.as_ref().filter(|_| published && field(&campaign, "approval").as_str() != Some("none")) {
        changed_creatives(network, &own, &next_own["creatives"])?;
        refuse_problems(&next, network.fact("rules"), set_starts.as_deref(), set_ends.as_deref(), now_ms)?;
    }
    let Some(seen_before) = ask_clients(&ctx, db, &place, &asks).await? else {
        if own_changed && !published {
            return Err(invalid("id", "Its Ad set or Ad campaign runs, and that change waits for a client: change the ad and those one at a time.").into());
        }
        let mut here = ad_here(&ctx, db, &place, &nets, &id, true).await?;
        if let Some(notes) = values.remove("notes") {
            here.campaign = change_row(&ctx, db, &place, &CAMPAIGN, &here.campaign, &obj(vec![("notes", notes)]), false).await?.0;
        }
        let out = shown_ad(db, &place, &here.campaign, &here.ad, &here.account, here.levels.as_ref(), &Period::default()).await?;
        return Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) });
    };
    if published || !theirs.is_empty() {
        if let Some(budget) = input.get("budget")
            && number(&budget["amountMicros"]) > number(&before["budget"]["amountMicros"])
        {
            ask_person_to_spend(
                &ctx,
                format!(
                    "Raising the ad \"{}\" from {} to {} a {} needs a person's approval.",
                    text(field(&campaign, "name")),
                    money(number(&before["budget"]["amountMicros"]), &currency),
                    money(number(&budget["amountMicros"]), &currency),
                    if next["budget"]["kind"].as_str() == Some("daily") { "day" } else { "run" }
                ),
            )?;
        }
        for &i in &theirs {
            ask_before_sending(&ctx, plans[i].kind, &plans[i].row, &plans[i].values)?;
        }
        if published {
            let mut asked = values.clone();
            if own_changed {
                let mut content = field(&campaign, "content").as_object().cloned().unwrap_or_default();
                content.extend(next_own.clone());
                asked.insert("content".into(), Value::Object(content));
                asked.insert("content_version".into(), json!(number(field(&campaign, "content_version")) as i64 + 1));
            }
            ask_before_sending(&ctx, &CAMPAIGN, &campaign, &asked)?;
        }
        let link = connection(Some(&ctx), db, &nets, &account, true).await?;
        let external_ref = value_string(field(&ad, "external_ref"));
        let synced = if field(&ad, "synced").is_null() { json!({}) } else { field(&ad, "synced").clone() };
        let name = text(field(&campaign, "name"));
        let going: Vec<LevelPlan> = theirs.iter().map(|&i| plans[i].clone()).collect();
        let rules = network.as_ref().map(|n| n.fact("rules").clone());
        let (input_name, input_creatives) = (input.get("name").cloned(), input.get("creatives").is_some());
        let (own_creatives, next_creatives) = (own["creatives"].clone(), next_own["creatives"].clone());
        let going_creatives = if input_creatives && published { sent_creatives(&ctx, &changed_creatives(&link.network, &own, &next_creatives)?, &link.network, &id).await? } else { Value::Null };
        let (cur, at_now, mut values_now) = (currency.clone(), at.clone(), values.clone());
        let answer = outside(&ctx, again(OutsideAgain::ChecksFirst), move || async move {
            let mut going = going;
            let mut conflicts: Vec<Value> = Vec::new();
            let mut change = Map::new();
            let read = link.network.call("ads", vec![json!(link.token), json!(link.ref_)]).await.map_err(Error::from)?;
            let done = |refusal: Value, going: &[LevelPlan], change: &Map<String, Value>, conflicts: &[Value], values: &Map<String, Value>| {
                json!({ "refusal": refusal, "plans": going.iter().map(plan_json).collect::<Vec<_>>(), "change": change, "conflicts": conflicts, "values": values })
            };
            if read["ok"].as_bool() != Some(true) {
                return Ok(done(read, &going, &change, &conflicts, &values_now));
            }
            if published {
                let net = read["ads"].as_array().and_then(|a| a.iter().find(|x| x["ref"].as_str() == Some(external_ref.as_str()))).cloned();
                let changed_there = net.as_ref().is_some_and(|n| n.get("updatedAt") != synced.get("updatedAt"));
                if let Some(wanted) = &input_name
                    && wanted.as_str() != Some(name.as_str())
                {
                    let net_name = net.as_ref().and_then(|n| n.get("name"));
                    if changed_there && net_name != synced.get("name") {
                        let there = net_name.cloned().unwrap_or(Value::Null);
                        conflicts.push(json!({ "field": "name", "network": there, "here": wanted, "at": at_now }));
                        values_now.insert("name".into(), there);
                    } else {
                        change.insert("name".into(), wanted.clone());
                    }
                }
                if input_creatives && !same_stored(&next_creatives, &own_creatives) {
                    change.insert("creatives".into(), going_creatives.clone());
                }
                if let Some(rules) = &rules
                    && (!change.is_empty() || !going.is_empty())
                {
                    refuse_problems(&next, rules, set_starts.as_deref(), set_ends.as_deref(), now_ms)?;
                }
            }
            for p in going.iter_mut() {
                let net = net_of(p, &read);
                decide_level(p, net.as_ref(), &cur, &at_now);
            }
            if !change.is_empty() {
                let answer = link.network.call("update", vec![json!(link.token), json!(link.ref_), json!(external_ref), Value::Object(change.clone())]).await.map_err(Error::from)?;
                if answer["ok"].as_bool() != Some(true) {
                    return Ok(done(answer, &going, &change, &conflicts, &values_now));
                }
            }
            for p in going.iter_mut() {
                if let Some(refused) = send_level(&link.network, &link.token, &link.ref_, p).await? {
                    return Ok(done(refused, &going, &change, &conflicts, &values_now));
                }
            }
            Ok(done(Value::Null, &going, &change, &conflicts, &values_now))
        })
        .await?;
        for (n, &i) in theirs.iter().enumerate() {
            take_plan(&mut plans[i], &answer["plans"][n]);
        }
        change = answer["change"].as_object().cloned().unwrap_or_default();
        conflicts = answer["conflicts"].as_array().cloned().unwrap_or_default();
        values = answer["values"].as_object().cloned().unwrap_or_default();
        db = db_of(&ctx)?;
        let again_here = ad_here(&ctx, db, &place, &nets, &id, true).await?;
        campaign = again_here.campaign;
        ad = again_here.ad;
        if !answer["refusal"].is_null() {
            return Err(refused_by(&ctx, &place, &nets, &account, &answer["refusal"], "id"));
        }
        read_whole_next(db, &place, &id_of(&account)).await?;
    }
    if own_changed {
        let mut content = field(&campaign, "content").as_object().cloned().unwrap_or_default();
        content.extend(next_own.clone());
        values.insert("content".into(), Value::Object(content));
        values.insert("content_version".into(), json!(number(field(&campaign, "content_version")) as i64 + 1));
    }
    if first.levels.is_none() {
        ad = ensure_levels(&ctx, db, &place, &ad, &levels).await?.0;
    }
    let reviewed_again = field(&ad, "delivery").as_str() == Some("rejected") && change.contains_key("creatives");
    if reviewed_again {
        values.insert("status".into(), json!(status_of_delivery("in-review")));
        change_row(&ctx, db, &place, &AD, &ad, &obj(vec![("delivery", json!("in-review")), ("delivery_reason", Value::Null)]), false).await?;
    }
    let (row, _) = change_row(&ctx, db, &place, &CAMPAIGN, &campaign, &values, false).await?;
    if reviewed_again {
        tell_delivery(&ctx, "marketing.ad.delivery-changed", "", &row, &account, &json!("in-review"), &Value::Null);
    }
    for p in &plans {
        record_level(&ctx, db, &place, p, &at).await?;
    }
    if published && (!change.is_empty() || !conflicts.is_empty()) {
        let mut here = field(&ad, "changed_here").as_object().cloned().unwrap_or_default();
        for (key, value) in &change {
            here.insert(key.clone(), json!({ "value": value, "at": at }));
        }
        let taken = match change.get("name") {
            Some(name) => json!({ "name": name }),
            None => json!({}),
        };
        db.query(
            "UPDATE ads SET changed_here = $4::jsonb, conflict = coalesce($5::jsonb, conflict), synced = coalesce(synced, '{}'::jsonb) || $6::jsonb
            WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from(id_of(&ad)),
                Param::from(madops_base::json::stringify(&Value::Object(here))),
                if conflicts.is_empty() { Param::Null } else { Param::from(madops_base::json::stringify(&Value::Array(conflicts.clone()))) },
                Param::from(madops_base::json::stringify(&taken)),
            ],
        )
        .await?;
    }
    changed(&ctx, db, &place, seen_before).await?;
    let after = ad_row(db, &place, &id_of(&ad), false).await?.unwrap_or_else(|| ad.clone());
    let shown_campaign = load_row(db, &place, &CAMPAIGN, &id_of(&row), false).await?.unwrap_or_else(|| row.clone());
    let after_levels = levels_of_ad(db, &place, Some(&after), false).await?;
    let out = shown_ad(db, &place, &shown_campaign, &after, &account, after_levels.as_ref(), &Period::default()).await?;
    Ok(if ctx.activity.recorded() || !conflicts.is_empty() || plans.iter().any(|p| !p.conflicts.is_empty()) { out } else { kept(&ctx, out) })
}

fn find_by<'a>(list: &'a Value, key: &str, value: &Value) -> Option<&'a Value> {
    list.as_array().and_then(|a| a.iter().find(|x| x.get(key) == Some(value)))
}

fn look(spec: &Value, there: &Value, campaign_id: &str) -> Value {
    let lost_set = if spec["adSet"]["ref"].is_null() { find_by(&there["adSets"], "key", &spec["adSet"]["key"]).cloned() } else { None };
    let lost_campaign = if spec["campaign"]["ref"].is_null() { find_by(&there["campaigns"], "key", &spec["campaign"]["key"]).cloned() } else { None };
    let lost = there["ads"].as_array().and_then(|a| a.iter().find(|x| x["key"].as_str() == Some(campaign_id))).cloned();
    json!({
        "lost": lost,
        "lostSet": lost_set,
        "lostCampaign": lost_campaign,
        "setThere": !spec["adSet"]["ref"].is_null() || lost_set.is_some(),
        "campaignThere": !spec["campaign"]["ref"].is_null() || lost_campaign.is_some(),
    })
}

#[allow(clippy::too_many_arguments)]
async fn ask_network(network: Net, token: String, ref_: String, spec: Value, campaign_id: String, made: Map<String, Value>, pending: Option<String>, earlier_reason: Option<String>) -> Result<Value, Error> {
    let refused = |refusal: Value, made: &Map<String, Value>, still: Option<&str>| json!({ "kind": "refused", "refusal": refusal, "made": made, "still": still });
    let mut there = network.call("ads", vec![json!(token), json!(ref_)]).await.map_err(Error::from)?;
    if there["ok"].as_bool() != Some(true) {
        return Ok(refused(there, &made, pending.as_deref()));
    }
    let mut found = look(&spec, &there, &campaign_id);
    let mut i = 0;
    while let Some(step) = &pending
        && !found_at(step, &found)
        && i < LAG_RECHECKS
    {
        pause(LAG_WAIT_MS, None).await?;
        let again = network.call("ads", vec![json!(token), json!(ref_)]).await.map_err(Error::from)?;
        if again["ok"].as_bool() != Some(true) {
            return Ok(refused(again, &made, pending.as_deref()));
        }
        there = again;
        found = look(&spec, &there, &campaign_id);
        i += 1;
    }
    let mut known = made.clone();
    if !found["lostCampaign"].is_null() {
        known.insert("campaignRef".into(), found["lostCampaign"]["ref"].clone());
    }
    if !found["lostSet"].is_null() {
        known.insert("campaignRef".into(), found["lostSet"]["campaignRef"].clone());
        known.insert("adSetRef".into(), found["lostSet"]["ref"].clone());
    }
    if let Some(step) = &pending
        && !found_at(step, &found)
    {
        let reason = earlier_reason.unwrap_or_else(|| "An earlier publish never said how it ended.".into());
        return Ok(json!({ "kind": "unsure", "step": step, "reason": reason, "made": known, "notFound": true }));
    }
    let campaign_ref = if spec["campaign"]["ref"].is_null() { known.get("campaignRef").cloned().unwrap_or(Value::Null) } else { spec["campaign"]["ref"].clone() };
    let bidding = find_by(&there["campaigns"], "ref", &campaign_ref).map(|c| c["bidding"].clone()).filter(madops_base::js::truthy);
    let lost = found["lost"].clone();
    let published = if lost.is_null() {
        let mut asked = spec.as_object().cloned().unwrap_or_default();
        let mut campaign_level = spec["campaign"].as_object().cloned().unwrap_or_default();
        campaign_level.insert("ref".into(), campaign_ref.clone());
        if let Some(bidding) = bidding {
            campaign_level.insert("bidding".into(), bidding);
        }
        asked.insert("campaign".into(), Value::Object(campaign_level));
        let mut set_level = spec["adSet"].as_object().cloned().unwrap_or_default();
        if spec["adSet"]["ref"].is_null() {
            set_level.insert("ref".into(), known.get("adSetRef").cloned().unwrap_or(Value::Null));
        }
        asked.insert("adSet".into(), Value::Object(set_level));
        if let Some(creative) = known.get("creativeRef") {
            asked.insert("creativeRef".into(), creative.clone());
        }
        if pending.as_deref() == Some("creative") && !known.contains_key("creativeRef") {
            asked.insert("creativeUnsure".into(), json!(true));
        }
        network.call("publish", vec![json!(token), json!(ref_), Value::Object(asked)]).await.map_err(Error::from)?
    } else {
        let campaign_of_set = find_by(&there["adSets"], "ref", &lost["adSetRef"]).map(|s| s["campaignRef"].clone()).filter(|c| !c.is_null());
        let campaign_ref = campaign_of_set.or_else(|| found["lostCampaign"].get("ref").cloned().filter(|c| !c.is_null())).unwrap_or_else(|| json!(""));
        json!({ "ok": true, "ref": lost["ref"], "status": lost["status"], "reason": lost.get("reason").cloned().unwrap_or(Value::Null), "leadFormRef": lost.get("leadFormRef").cloned().unwrap_or(Value::Null), "adSetRef": lost["adSetRef"], "campaignRef": campaign_ref })
    };
    if published["ok"].as_bool() != Some(true) {
        let mut now = known.clone();
        if let Some(more) = published.get("made").and_then(Value::as_object) {
            now.extend(more.clone());
        }
        if let Some(unsure) = published.get("unsure").filter(|u| !u.is_null()) {
            return Ok(json!({ "kind": "unsure", "step": unsure, "reason": published["reason"], "made": now, "notFound": pending.as_deref() == unsure.as_str() }));
        }
        let still = if pending.as_deref() == Some("creative") && !now.contains_key("creativeRef") { Some("creative") } else { None };
        return Ok(refused(published, &now, still));
    }
    let initial = if network.fact("rules")["createsPaused"].as_bool() == Some(true) { "paused" } else { "active" };
    let status_of = |list: &Value, r: &Value| find_by(list, "ref", r).and_then(|x| x.get("status").filter(|s| !s.is_null()).cloned()).unwrap_or_else(|| json!(initial));
    let mut done = published.as_object().cloned().unwrap_or_default();
    done.insert("kind".into(), json!("done"));
    done.insert("campaignStatus".into(), status_of(&there["campaigns"], &published["campaignRef"]));
    done.insert("setStatus".into(), status_of(&there["adSets"], &published["adSetRef"]));
    Ok(Value::Object(done))
}

async fn ads_publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let now_ms = ctx.now();
    let id = text(&input["id"]);
    let first = ad_here(&ctx, db, &place, &nets, &id, true).await?;
    let account = first.account.clone();
    let (mut campaign, mut ad) = (first.campaign.clone(), first.ad.clone());
    if field(&campaign, "approval").as_str() == Some("approved") && approval_shown(&campaign, Some(&ad), first.levels.as_ref()).as_str() == Some("requested") {
        reopen(&ctx, db, &place, &id).await?;
        ctx.activity.event(BusinessEventInput::new("marketing.campaign.approval-needed-again", obj(vec![("campaignId", json!(id))])));
        let here = ad_here(&ctx, db, &place, &nets, &id, false).await?;
        return shown_ad(db, &place, &here.campaign, &here.ad, &here.account, here.levels.as_ref(), &Period::default()).await;
    }
    if field(&ad, "external_ref").is_string() {
        let changes = approved_changes(db, &place, &ad).await?;
        if !changes.is_empty() {
            let work: OutsideWork = Box::new(move |caller| {
                Box::pin(async move {
                    for (key, change) in changes {
                        caller.call(key.split(':').next().unwrap_or_default(), change).await?.answered()?;
                    }
                    Ok(Value::Null)
                })
            });
            ctx.services.outside(work, Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) })).await?;
            let db = db_of(&ctx)?;
            let here = ad_here(&ctx, db, &place, &nets, &id, false).await?;
            return Ok(kept(&ctx, shown_ad(db, &place, &here.campaign, &here.ad, &here.account, here.levels.as_ref(), &Period::default()).await?));
        }
        if field(&ad, "delivery").as_str() == Some("rejected") {
            let why = reason_or(field(&ad, "delivery_reason"));
            return Err(invalid("id", format!("The network rejected this ad: {why} Change its creative; saving the change sends it for review again.")).into());
        }
        return Ok(kept(&ctx, shown_ad(db, &place, &campaign, &ad, &account, first.levels.as_ref(), &Period::default()).await?));
    }
    match field(&campaign, "approval").as_str() {
        Some("requested") => return Err(invalid("id", "This ad is waiting for its client's approval; publish it once it is approved.").into()),
        Some("rejected") => {
            let (row, _) = change_row(&ctx, db, &place, &CAMPAIGN, &campaign, &obj(vec![("approval", json!("requested")), ("approval_comment", Value::Null)]), false).await?;
            ask_again(&ctx, db, &place, &row, None).await?;
            ctx.activity.event(BusinessEventInput::new("marketing.campaign.approval-needed-again", obj(vec![("campaignId", json!(id_of(&row)))])));
            return shown_ad(db, &place, &row, &ad, &account, first.levels.as_ref(), &Period::default()).await;
        }
        _ => {}
    }
    let network_name = value_string(field(&account, "network"));
    let Some(network) = nets.get(&network_name).cloned() else { return Err(invalid("id", format!("{network_name} is not set up here any more.")).into()) };
    let rules = network.fact("rules").clone();
    if madops_base::js::truthy(input.get("pausedOnly").unwrap_or(&Value::Null)) && rules["createsPaused"].as_bool() != Some(true) {
        return Err(invalid("pausedOnly", "This ad account is no longer configured to create paused ads. Review the delivery setting before publishing.").into());
    }
    refuse_read_only(&network, &account, "id")?;
    let earlier = intent_of(field(&ad, "publish_intent"));
    let cleared = input.get("notAtNetwork").and_then(Value::as_bool) == Some(true);
    let pending = if cleared { None } else { unsure_of(earlier.as_ref()) };
    let levels = first.levels.clone().unwrap_or_else(|| planned_levels(&campaign, &ad, earlier.as_ref().and_then(|e| e.planned.clone())));
    let mut content = effective_content(&campaign, Some(&levels));
    let targeting = targeting_of(Some(&levels.set));
    let mut problems = check_ad(&content, &rules, iso_or_null(field(&levels.set, "starts_at")).as_deref(), iso_or_null(field(&levels.set, "ends_at")).as_deref(), now_ms, Some(&targeting));
    if let Some(left) = field(&levels.set, "audience_left_out").as_str() {
        problem(&mut problems, "audienceId".into(), format!("The template was made with the custom audience \"{left}\", which does not come along. Choose one for its Ad set, or none, before it publishes."));
    }
    if let Some(problem) = problems.first() {
        return Err(invalid(&value_string(&problem["path"]), value_string(&problem["message"])).into());
    }
    let audience_ref = audience_ref_of(db, &place, &content["audienceId"]).await?;
    let currency = value_string(field(&account, "currency"));
    content["creatives"] = sent_creatives(&ctx, &content["creatives"], &network, &id_of(&campaign)).await?;
    let budget = number(&content["budget"]["amountMicros"]);
    let audience_words = if content["audienceId"].is_null() { "the network's broad targeting" } else { "its custom audience" };
    let also = if cleared && unsure_of(earlier.as_ref()).is_some() {
        format!(" It also says {} holds nothing an earlier publish of it may have made when its answer was lost, which a person must have checked there.", network.label())
    } else {
        String::new()
    };
    ask_person_to_spend(
        &ctx,
        format!(
            "Publishing the ad \"{}\" on {} spends up to {} {}, shown to {audience_words}; it needs a person's approval.{also}",
            text(field(&campaign, "name")),
            value_string(field(&account, "name")),
            money(budget, &currency),
            if content["budget"]["kind"].as_str() == Some("daily") { "a day" } else { "in all" }
        ),
    )?;
    let link = connection(Some(&ctx), db, &nets, &account, true).await?;
    let mut spec_content = content.clone();
    if spec_content["pageRef"].is_null() {
        spec_content["pageRef"] = str_or_null(field(&account, "default_page_ref"));
    }
    let mut spec = spec_of(&campaign, &spec_content, &currency, audience_ref.as_deref(), &iso_ms(now_ms), Levels { campaign: &levels.campaign, set: &levels.set }, &targeting);
    if network.name() == "google-ads" && madops_base::js::truthy(&spec["leadForm"]) {
        let delivery = google_lead_delivery(db, &place, &account, &hook_base_of(&ctx)).await?;
        spec["leadWebhook"] = json!({ "url": delivery.url, "key": delivery.key });
    }
    let busy = "This ad was sent to its network moments ago; it shows as published once the network answers. Try again in two minutes if it does not.";
    if !claim_row(&ctx, db, &place, "ads", &id_of(&ad)).await? {
        return Err(invalid("id", busy).into());
    }
    for level in [&levels.campaign, &levels.set] {
        if !field(level, "external_ref").is_string() && !claim_on_account(&ctx, db, &place, &id_of(&account), &format!("ad-level:{}", id_of(level))).await? {
            return Err(invalid("id", "Another ad of the same Ad set or Ad campaign is being sent to its network now; try again in two minutes.").into());
        }
    }
    let planned = if first.levels.is_none() { Some((id_of(&levels.campaign), id_of(&levels.set))) } else { None };
    let asked_at = iso_ms(now_ms);
    let made = earlier.as_ref().map(|e| e.made.clone()).unwrap_or_default();
    let earlier_reason = earlier.as_ref().and_then(|e| e.reason.clone());
    let intent = |state: &str, unsure: Option<String>, reason: Option<String>, made: Map<String, Value>| PublishIntent { at: asked_at.clone(), state: state.into(), unsure, reason, made, planned: planned.clone() };
    write_intent(db, &place, &id_of(&ad), Some(&intent("asking", pending.clone(), if cleared { None } else { earlier_reason.clone() }, made.clone()))).await?;
    let answer = {
        let (network, token, ref_, spec, campaign_id, made, pending, earlier_reason) =
            (link.network.clone(), link.token.clone(), link.ref_.clone(), spec.clone(), id_of(&campaign), made.clone(), pending.clone(), earlier_reason.clone());
        outside(&ctx, again(OutsideAgain::ChecksFirst), move || ask_network(network, token, ref_, spec, campaign_id, made, pending, earlier_reason)).await?
    };
    db = db_of(&ctx)?;
    let again_here = ad_here(&ctx, db, &place, &nets, &id, true).await?;
    campaign = again_here.campaign;
    ad = again_here.ad;
    let name = text(field(&campaign, "name"));
    let made_of = |v: &Value| v.as_object().cloned().unwrap_or_default();
    match answer["kind"].as_str() {
        Some("unsure") => {
            let step = value_string(&answer["step"]);
            let what = step_words(&step);
            let reason = value_string(&answer["reason"]);
            let label = network.label();
            let why = if answer["notFound"].as_bool() == Some(true) {
                format!("An earlier publish lost {label}'s answer ({reason}), and {label} does not show its {what} by our key yet.")
            } else {
                reason.clone()
            };
            keep_intent(
                &ctx,
                &place,
                &id_of(&ad),
                Some(intent("unsure", Some(step.clone()), Some(reason), made_of(&answer["made"]))),
                Some(Note::Raise(Raise { name, label: label.clone(), step, reason: why.clone() })),
            );
            return Err(invalid(
                "id",
                format!(
                    "{label} may hold this ad's {what}: {why} Nothing is sent again on its own. Publishing again looks for it there first and takes it as made once found; if {label}'s own ad manager shows no such {what}, publish again with notAtNetwork."
                ),
            )
            .into());
        }
        Some("refused") => {
            let answer_made = made_of(&answer["made"]);
            let still = answer["still"].as_str().map(str::to_owned);
            let refusal_reason = value_string(&answer["refusal"]["reason"]);
            let keep = !answer_made.is_empty() || still.is_some() || planned.is_some();
            let kept_intent = keep.then(|| {
                let reason = if still.is_none() { refusal_reason.clone() } else { earlier_reason.clone().unwrap_or_else(|| refusal_reason.clone()) };
                intent(if still.is_none() { "stopped" } else { "unsure" }, still.clone(), Some(reason), answer_made.clone())
            });
            let note = (still.is_none() && unsure_of(earlier.as_ref()).is_some()).then_some(Note::Resolve);
            keep_intent(&ctx, &place, &id_of(&ad), kept_intent, note);
            return Err(refused_by(&ctx, &place, &nets, &account, &answer["refusal"], "id"));
        }
        _ => {}
    }
    if first.levels.is_none() {
        ad = ensure_levels(&ctx, db, &place, &ad, &levels).await?.0;
    }
    read_whole_next(db, &place, &id_of(&account)).await?;
    let status = value_string(&answer["status"]);
    let reason = answer.get("reason").cloned().unwrap_or(Value::Null);
    let (ad_after, _) = change_row(
        &ctx,
        db,
        &place,
        &AD,
        &ad,
        &obj(vec![("external_ref", answer["ref"].clone()), ("delivery", json!(status)), ("delivery_reason", reason.clone()), ("lead_form_ref", answer.get("leadFormRef").cloned().unwrap_or(Value::Null))]),
        false,
    )
    .await?;
    db.query(
        "UPDATE ads SET synced = $4::jsonb, changed_here = $5::jsonb, conflict = NULL, publish_intent = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id_of(&ad)),
            Param::from(madops_base::json::stringify(&json!({ "name": spec["name"], "status": status, "updatedAt": null }))),
            Param::from("{}"),
        ],
    )
    .await?;
    let level_rows = [
        (&AD_CAMPAIGN, &levels.campaign, answer["campaignRef"].clone(), json!({ "name": spec["campaign"]["name"], "budget": spec["budget"], "status": answer["campaignStatus"], "updatedAt": null })),
        (&AD_SET, &levels.set, answer["adSetRef"].clone(), json!({ "name": spec["adSet"]["name"], "endsAt": spec["endsAt"], "status": answer["setStatus"], "updatedAt": null })),
    ];
    for (kind, row, made, synced) in level_rows {
        let now = load_row(db, &place, kind, &id_of(row), true).await?.unwrap_or_else(|| row.clone());
        if field(&now, "external_ref").is_string() || made.as_str() == Some("") {
            continue;
        }
        change_row(&ctx, db, &place, kind, &now, &obj(vec![("external_ref", made), ("delivery", synced["status"].clone()), ("delivery_reason", Value::Null)]), true).await?;
        db.query(
            &format!("UPDATE {} SET synced = $4::jsonb, changed_here = '{{}}' WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", kind.table),
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id_of(row)), Param::from(madops_base::json::stringify(&synced))],
        )
        .await?;
    }
    let (row, _) = change_row(&ctx, db, &place, &CAMPAIGN, &campaign, &obj(vec![("status", json!(status_of_delivery(&status))), ("published_at", json!(iso_ms(now_ms)))]), false).await?;
    if makes_ads_of(&account) == "unverified"
        && let Some(held) = load_row(db, &place, &AD_ACCOUNT, &id_of(&account), true).await?
        && makes_ads_of(&held) == "unverified"
    {
        change_row(&ctx, db, &place, &AD_ACCOUNT, &held, &obj(vec![("makes_ads", json!("yes"))]), true).await?;
    }
    if let Some(form_ref) = answer.get("leadFormRef").and_then(Value::as_str) {
        let lead_ad = LeadAd { id: Some(id_of(&campaign)), name: field(&campaign, "name").clone(), content: field(&campaign, "content").clone(), lead_form_ref: form_ref.to_owned() };
        ensure_lead_form(&ctx, db, &place, &id_of(&account), lead_ad, json!({})).await?;
    }
    if unsure_of(earlier.as_ref()).is_some() {
        ctx.activity.event(BusinessEventInput::new("marketing.ad.answer-settled", obj(vec![("campaignId", json!(id_of(&campaign))), ("attentionResolved", json!(unsure_key(&id_of(&campaign))))])));
    }
    tell_delivery(&ctx, if status == "rejected" { "marketing.ad.rejected" } else { "marketing.ad.published" }, &network.label(), &campaign, &account, &json!(status), &reason);
    if status == "held" {
        tell_held(&ctx, db, &place, &account, None).await?;
    }
    let shown = ad_row(db, &place, &id_of(&ad), false).await?.unwrap_or_else(|| ad_after.clone());
    let after_levels = levels_of_ad(db, &place, Some(&ad_after), false).await?;
    shown_ad(db, &place, &row, &shown, &account, after_levels.as_ref(), &Period::default()).await
}

async fn ads_pause(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let id = text(&input["id"]);
    let first = ad_here(&ctx, db, &place, &nets, &id, true).await?;
    let account = first.account.clone();
    let (mut campaign, mut ad) = (first.campaign.clone(), first.ad.clone());
    let want = if input.get("paused").and_then(Value::as_bool) == Some(false) { "active" } else { "paused" };
    if field(&ad, "delivery").as_str() == Some(want) && !runs_while_paused(db, &place, &ad, want).await? {
        return Ok(kept(&ctx, shown_ad(db, &place, &campaign, &ad, &account, first.levels.as_ref(), &Period::default()).await?));
    }
    if !field(&ad, "external_ref").is_string() || !matches!(field(&ad, "delivery").as_str(), Some("active" | "paused" | "in-review" | "held")) {
        return Err(invalid("id", format!("Only an ad running at its network can be {}; this one is {}.", if want == "paused" { "paused" } else { "resumed" }, value_string(field(&ad, "delivery")))).into());
    }
    if want == "active" {
        ask_person_to_spend(&ctx, format!("Resuming the ad \"{}\" spends its budget again; it needs a person's approval.", text(field(&campaign, "name"))))?;
    }
    let link = connection(Some(&ctx), db, &nets, &account, true).await?;
    let external_ref = value_string(field(&ad, "external_ref"));
    let answer = outside(&ctx, again(OutsideAgain::ChecksFirst), move || async move {
        link.network.call("setStatus", vec![json!(link.token), json!(link.ref_), json!(external_ref), json!(want)]).await.map_err(Error::from)
    })
    .await?;
    db = db_of(&ctx)?;
    let again_here = ad_here(&ctx, db, &place, &nets, &id, true).await?;
    campaign = again_here.campaign;
    ad = again_here.ad;
    if answer["ok"].as_bool() != Some(true) {
        return Err(refused_by(&ctx, &place, &nets, &account, &answer, "id"));
    }
    read_whole_next(db, &place, &id_of(&account)).await?;
    if field(&ad, "delivery").as_str() == Some(want) {
        stopped_while_paused(db, &place, &AD, &ad, want).await?;
        let levels = levels_of_ad(db, &place, Some(&ad), false).await?;
        return Ok(kept(&ctx, shown_ad(db, &place, &campaign, &ad, &account, levels.as_ref(), &Period::default()).await?));
    }
    let (ad_after, _) = change_row(&ctx, db, &place, &AD, &ad, &obj(vec![("delivery", json!(want)), ("delivery_reason", Value::Null)]), false).await?;
    let (row, _) = change_row(&ctx, db, &place, &CAMPAIGN, &campaign, &obj(vec![("status", json!(status_of_delivery(want)))]), false).await?;
    ctx.activity.event(BusinessEventInput::new(
        if want == "paused" { "marketing.ad.paused" } else { "marketing.ad.resumed" },
        obj(vec![("campaignId", json!(id_of(&campaign))), ("adAccountId", json!(id_of(&account)))]),
    ));
    let levels = levels_of_ad(db, &place, Some(&ad_after), false).await?;
    shown_ad(db, &place, &row, &ad_after, &account, levels.as_ref(), &Period::default()).await
}

async fn ads_usage_find(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let found = rows_of(
        &db.query(
            "SELECT c.id, c.name, to_jsonb(k) AS account FROM campaigns c
           JOIN ads a ON a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id AND a.id = c.id
           JOIN ad_accounts k ON k.sub_account_id = a.sub_account_id AND k.account_id = a.account_id AND k.id = a.ad_account_id
          WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.type = 'ad' AND c.deleted_at IS NULL AND a.delivery IN ('in-review', 'active')
            AND EXISTS (SELECT 1 FROM jsonb_path_query(c.content, '$.creatives.**.link') link, unnest($3::text[]) address
                         WHERE starts_with(regexp_replace(lower(link #>> '{}'), '^https?://|[?#].*$', '', 'g') || '/', rtrim(regexp_replace(lower(address), '^https?://', ''), '/') || '/'))
          ORDER BY c.created_at DESC, c.id LIMIT 50",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&crate::objects::str_list(&input["addresses"]))],
        )
        .await?,
    );
    let ads: Vec<Value> = found
        .iter()
        .map(|r| {
            let closed = field(r, "account").as_object().is_some_and(|account| closed_to_caller(&ctx, &nets, account));
            json!({ "id": id_of(r), "name": if closed { Value::Null } else { field(r, "name").clone() } })
        })
        .collect();
    Ok(json!({ "ads": ads }))
}

async fn ads_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    if let Some(id) = input.get("adAccountId").and_then(Value::as_str) {
        ad_account_here(&ctx, db, &place, &nets, id, false).await?;
    }
    if let Some(id) = input.get("adSetId").and_then(Value::as_str) {
        ad_set_here(&ctx, db, &place, &nets, id, false).await?;
    }
    let page = Page::of(&input, 50);
    let mut found = rows_of(
        &db.query(
            &format!("SELECT c.*, to_jsonb(a) AS ad, to_jsonb(s) AS set, to_jsonb(k) AS level FROM campaigns c
           JOIN ads a ON a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id AND a.id = c.id
           LEFT JOIN ad_sets s ON s.sub_account_id = a.sub_account_id AND s.account_id = a.account_id AND s.id = a.ad_set_id
           LEFT JOIN ad_campaigns k ON k.sub_account_id = s.sub_account_id AND k.account_id = s.account_id AND k.id = s.ad_campaign_id
          WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.type = 'ad' AND c.deleted_at IS NULL AND ($3::uuid IS NULL OR a.ad_account_id = $3) AND {}
            AND ($6::uuid IS NULL OR a.ad_set_id = $6) AND ($7::uuid IS NULL OR s.ad_campaign_id = $7) AND ($9::text IS NULL OR strpos(lower(c.name), lower($9)) > 0)
          ORDER BY coalesce(c.scheduled_at, c.created_at) DESC, c.id DESC LIMIT $5 OFFSET $8", standing_is(Level::Ad, "a.id", "$4")),
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from_value(input.get("adAccountId").unwrap_or(&Value::Null)),
                Param::from_value(input.get("delivery").unwrap_or(&Value::Null)),
                Param::from(page.limit + 1),
                Param::from_value(input.get("adSetId").unwrap_or(&Value::Null)),
                Param::from_value(input.get("adCampaignId").unwrap_or(&Value::Null)),
                Param::from(page.offset),
                Param::from_value(input.get("query").unwrap_or(&Value::Null)),
            ],
        )
        .await?,
    );
    let cursor = page.cursor_after(&mut found);
    let accounts: std::collections::HashMap<String, Row> = rows_of(
        &db.query("SELECT * FROM ad_accounts WHERE sub_account_id = $1 AND account_id = $2", &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]).await?,
    )
    .into_iter()
    .map(|a| (id_of(&a), a))
    .collect();
    let mut shown: Vec<Row> = Vec::new();
    let mut closed: Vec<String> = Vec::new();
    for r in found {
        let Some(account) = accounts.get(&value_string(&field(&r, "ad")["ad_account_id"])) else { continue };
        if closed_to_caller(&ctx, &nets, account) {
            let name = value_string(field(account, "network"));
            let label = nets.get(&name).map_or(name, Net::label);
            if !closed.contains(&label) {
                closed.push(label);
            }
            continue;
        }
        shown.push(r);
    }
    let ids: Vec<String> = shown.iter().map(id_of).collect();
    let mut figures = figures_by(db, &place, Level::Ad, &ids, &Period::of(&input)).await?;
    let mut rows: Vec<Row> = shown.iter().map(|r| field(r, "ad").as_object().cloned().unwrap_or_default()).collect();
    stand(db, &place, Level::Ad, &mut rows).await?;
    let ads: Vec<Value> = shown
        .iter()
        .zip(&rows)
        .map(|(r, ad)| {
            let levels = match (field(r, "set").as_object(), field(r, "level").as_object()) {
                (Some(set), Some(level)) => Some(AdLevels { set: set.clone(), campaign: level.clone() }),
                _ => None,
            };
            let id = id_of(r);
            ad_out(r, Some(ad), accounts.get(&value_string(field(ad, "ad_account_id"))), levels.as_ref(), figures.remove(&id).unwrap_or_else(|| figures_of(None)))
        })
        .collect();
    Ok(json!({ "ads": ads, "closedNetworks": closed, "cursor": cursor }))
}

async fn ads_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let here = ad_here(&ctx, db, &place, &nets, &text(&input["id"]), false).await?;
    let period = Period::of(&input);
    let mut out = shown_ad(db, &place, &here.campaign, &here.ad, &here.account, here.levels.as_ref(), &period).await?;
    out["approvalRequest"] = approval_request_of(&ctx, db, &place, &id_of(&here.campaign)).await?;
    out["toApprove"] = ad_to_approve(db, &place, &here.campaign).await?;
    out["days"] = Value::Array(days_of(db, &place, Level::Ad, &id_of(&here.ad), &period).await?);
    Ok(out)
}

async fn ads_duplicate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let here = ad_here(&ctx, db, &place, &nets, &text(&input["id"]), false).await?;
    let (campaign, account) = (&here.campaign, &here.account);
    let into = if let Some(set_id) = input.get("adSetId").and_then(Value::as_str) {
        let (row, level, found_account) = ad_set_here(&ctx, db, &place, &nets, set_id, false).await?;
        if id_of(&found_account) != id_of(account) {
            return Err(invalid("adSetId", "An ad is copied only into an Ad set of the same ad account.").into());
        }
        AdLevels { set: row, campaign: level }
    } else if let Some(levels) = here.levels.clone() {
        levels
    } else {
        let c = ad_content_of(campaign);
        let name = text(field(campaign, "name"));
        let or = |d: &str| if name.is_empty() { d.to_owned() } else { name.clone() };
        let level = insert_ad_campaign(&ctx, db, &place, NewCampaign { ad_account_id: id_of(account), name: or("Ad campaign"), objective: text(&c["objective"]), budget: c["budget"].clone(), notes: None, extra: Row::new() }).await?;
        let set = insert_ad_set(
            &ctx,
            db,
            &place,
            &level,
            NewSet {
                name: or("Ad set"),
                audience_id: c["audienceId"].clone(),
                page_ref: c["pageRef"].clone(),
                starts_at: json!(iso_or_null(field(campaign, "scheduled_at"))),
                ends_at: json!(iso_or_null(field(campaign, "ends_at"))),
                targeting: json!({}),
                extra: Row::new(),
            },
        )
        .await?;
        AdLevels { set, campaign: level }
    };
    let name = match input.get("name").and_then(Value::as_str) {
        Some(n) => n.to_owned(),
        None if input.get("adSetId").is_none() => js_slice(&format!("{} (copy)", text(field(campaign, "name"))), 0, Some(200)),
        None => text(field(campaign, "name")),
    };
    let (made_campaign, made_ad) = copy_ad(&ctx, db, &place, campaign, &into.set, &name).await?;
    Ok(ad_out(&made_campaign, Some(&made_ad), Some(account), Some(&into), figures_of(None)))
}

pub fn ad_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "ads.create",
            title: "Draft an ad",
            description: "Drafts an ad: in an Ad set (adSetId, from ad-sets.create), its name, a creative for each of the network's placements and a lead form where the goal needs one; or on its own (adAccountId with the objective, budget, start and end, page and custom audience), which makes an Ad campaign and an Ad set of its own for it, shown in the business's country until ad-sets.update says otherwise. It sits on the calendar and is a draft until ads.publish sends it; it can go through client approval first (campaigns.approval.request).",
            input: z::object([("adSetId", ID.clone().optional().describe("The Ad set it goes in; without it, adAccountId and the goal, budget and dates make one for it.")), ("adAccountId", ID.clone().optional()), ("name", z::string().trim().min(1).max(200)), ("objective", z::string().min(1).max(60).describe("What the network optimises for, such as traffic, leads or sales: its Ad campaign's goal.").optional()), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number().int().gt(0).lte(1000000000000000.0).describe("In micros of the ad account's currency: 20,000,000 is 20."))]).optional()), ("startsAt", instant().optional()), ("endsAt", instant().nullable().optional()), ("pageRef", z::string().min(1).max(500).nullable().optional().describe("The page it runs as; the ad account's default when absent.")), ("audienceId", ID.clone().nullable().optional().describe("A custom audience (ad-audiences.create); broad targeting when absent.")), ("creatives", z::record(z::string().min(1).max(60), z::object([("headline", z::string().max(500)), ("text", z::string().max(5000)), ("mediaUrl", z::url().max(2000).nullable().optional()), ("link", z::url().max(2000).nullable().optional()), ("callToAction", z::string().max(60).nullable().optional()), ("moreHeadlines", z::array(z::string().max(500)).max(20).optional().describe("More headlines the network mixes with the first, where its rules take them (Google's search ads need 3 in all).")), ("moreTexts", z::array(z::string().max(5000)).max(10).optional().describe("More texts the network mixes with the first, where its rules take them (Google: 2 to 4 in all).")), ("descriptions", z::array(z::string().max(1000)).max(10).optional().describe("Descriptions beside the headlines (Meta's link description), where its rules take them.")), ("cards", z::array(z::object([("mediaUrl", z::url().max(2000).nullable().optional()), ("headline", z::string().max(500)), ("description", z::string().max(1000).nullable().optional()), ("link", z::url().max(2000).nullable().optional())])).max(10).optional().describe("A carousel: its cards in order, each a picture with its own headline, description and link, where the network's rules take one; a single picture when absent."))])).describe("Each placement's creative (headline, text, media, link, call to action), by the network's placement name.").optional()), ("leadForm", z::object([("name", z::string().trim().min(1).max(200)), ("businessName", z::string().trim().min(1).max(25).optional()), ("callToAction", z::object([("type", z::string().trim().min(1).max(50)), ("description", z::string().trim().min(1).max(30))]).optional()), ("questions", z::array(z::string().trim().min(1).max(200)).min(1).max(20).describe("Such as full_name, email, phone_number, or a question of your own.")), ("consentWording", z::string().max(2000).nullable().optional().describe("Marketing consent wording the form shows; an answer that accepts it is recorded in the consent ledger.")), ("formType", z::enumeration(&["more-volume", "higher-intent"]).optional().describe("higher-intent adds a step where the person reviews their answers before sending.")), ("greeting", z::object([("headline", z::string().trim().min(1).max(60)), ("description", z::string().max(2000))]).nullable().optional()), ("privacyPolicy", z::object([("url", z::url().max(2000)), ("linkText", z::string().trim().max(70).nullable().optional())]).nullable().optional().describe("The business's privacy policy; the ad's link when absent.")), ("thankYou", z::object([("headline", z::string().trim().min(1).max(60)), ("description", z::string().max(2000)), ("callToAction", z::enumeration(&["view-website", "call-business", "download"])), ("buttonText", z::string().trim().min(1).max(60)), ("link", z::string().max(2000).nullable().optional().describe("The website or download address, or the phone number to call."))]).nullable().optional())]).nullable().optional()), ("leadFormRef", z::string().min(1).max(200).nullable().optional().describe("One of the page's lead forms at the network (ad-leads.forms.list), used instead of making one.")), ("notes", z::string().max(10000).optional().describe("Internal, never published.")), ("tags", z::array(z::string().trim().min(1).max(50)).max(20).optional())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("adAccountId", ID.clone()), ("adCampaignId", ID.clone().nullable().describe("The Ad campaign it sits in (its goal and budget).")), ("adSetId", ID.clone().nullable().describe("The Ad set it sits in (its audience and schedule).")), ("network", z::string()), ("currency", z::string()), ("objective", z::string().describe("Its Ad campaign's goal.")), ("pageRef", z::string().nullable()), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).describe("Its Ad campaign's budget.")), ("startsAt", instant().nullable().describe("Its Ad set's start.")), ("endsAt", instant().nullable().describe("Its Ad set's end.")), ("creatives", z::record(z::string(), z::object([("headline", z::string()), ("text", z::string()), ("mediaUrl", z::string().nullable()), ("link", z::string().nullable()), ("callToAction", z::string().nullable()), ("moreHeadlines", z::array(z::string()).optional()), ("moreTexts", z::array(z::string()).optional()), ("descriptions", z::array(z::string()).optional()), ("cards", z::array(z::object([("mediaUrl", z::string().nullable()), ("headline", z::string()), ("description", z::string().nullable()), ("link", z::string().nullable())])).optional())]))), ("leadForm", z::object([("name", z::string()), ("questions", z::array(z::string())), ("businessName", z::string().trim().min(1).max(25).optional()), ("callToAction", z::object([("type", z::string().trim().min(1).max(50)), ("description", z::string().trim().min(1).max(30))]).optional()), ("consentWording", z::string().nullable()), ("formType", z::enumeration(&["more-volume", "higher-intent"]).optional()), ("greeting", z::object([("headline", z::string()), ("description", z::string())]).nullable().optional()), ("privacyPolicy", z::object([("url", z::string()), ("linkText", z::string().nullable())]).nullable().optional()), ("thankYou", z::object([("headline", z::string()), ("description", z::string()), ("callToAction", z::string()), ("buttonText", z::string()), ("link", z::string().nullable())]).nullable().optional())]).nullable()), ("leadFormRef", z::string().nullable().describe("One of the page's lead forms at the network it uses (ad-leads.forms.list), instead of making one.")), ("status", z::enumeration(&["draft", "waiting-approval", "scheduled", "publishing", "published", "partly-published", "failed", "sending", "sent", "paused", "cancelled", "removed"]).describe("Where it is on the calendar: draft, waiting-approval, published (at the network), paused, failed (rejected).")), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).describe("What it does at the network, with its Ad campaign, Ad set and what is in it counted: draft (not sent), in-review, active (running), held (on, but the network shows nothing until what deliveryReason says is settled), paused, rejected or ended.")), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable().describe("Why it is in that state, such as why the network rejected the ad or holds it.")), ("approval", approval_state()), ("askedChange", asked_change()), ("contentVersion", z::number().int()), ("outside", z::boolean().describe("Made in the network's own ad manager and synced here.")), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("notes", z::string()), ("syncedAt", instant().nullable())]),
            tables: vec!["campaigns", "ads", "ad_campaigns", "ad_sets"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID, "name": "Spring offer", "objective": "traffic", "budget": { "kind": "daily", "amountMicros": 20000000 }, "startsAt": "2027-03-01T09:00:00.000Z", "endsAt": "2027-03-08T09:00:00.000Z", "creatives": { "feed": { "headline": "Spring offer", "text": "20% off this week." } } }), json!({ "adSetId": EXAMPLE_ID, "name": "Spring offer, photo 2", "creatives": { "feed": { "headline": "Spring offer", "text": "Book this week." } } })],
            handler: handler(ads_create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ads.update",
            title: "Change an ad",
            description: "Changes an ad: its name, creatives, lead form and notes, and its levels' settings through it (the objective and budget are its Ad campaign's, the start, end, page and audience its Ad set's, changed for every ad in them). Before it is published, anything; once published, its name, creatives, budget and end, which go to the network at once (the objective, start, audience, page and lead form are fixed there: duplicate it to change them). A new creative of a rejected ad sends the same ad for review again. A setting the network changed since the last sync keeps the network's value, and the ad shows both changes. An internal agent's change to an ad at its network (its creatives, link, budget or end) waits for a person, and the ad keeps what it had until then. A change of what a client approved (creatives, budget, bid, dates, audience), here or on its Ad set or Ad campaign, asks for the approval again: a draft changes at once, but for an ad at its network the change waits as askedChange, on every approved ad it touches, and what runs stays as it is until it is approved and ads.publish sends it. A new name keeps the approval. Undo sends the earlier settings back.",
            input: z::object([("id", ID.clone()), ("name", z::string().trim().min(1).max(200).optional()), ("objective", z::string().min(1).max(60).describe("What the network optimises for, such as traffic, leads or sales: its Ad campaign's goal.").optional()), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number().int().gt(0).lte(1000000000000000.0).describe("In micros of the ad account's currency: 20,000,000 is 20."))]).optional()), ("startsAt", instant().optional()), ("endsAt", instant().nullable().optional()), ("pageRef", z::string().min(1).max(500).nullable().optional().describe("The page it runs as; the ad account's default when absent.")), ("audienceId", ID.clone().nullable().optional().describe("A custom audience (ad-audiences.create); broad targeting when absent.")), ("creatives", z::record(z::string().min(1).max(60), z::object([("headline", z::string().max(500)), ("text", z::string().max(5000)), ("mediaUrl", z::url().max(2000).nullable().optional()), ("link", z::url().max(2000).nullable().optional()), ("callToAction", z::string().max(60).nullable().optional()), ("moreHeadlines", z::array(z::string().max(500)).max(20).optional().describe("More headlines the network mixes with the first, where its rules take them (Google's search ads need 3 in all).")), ("moreTexts", z::array(z::string().max(5000)).max(10).optional().describe("More texts the network mixes with the first, where its rules take them (Google: 2 to 4 in all).")), ("descriptions", z::array(z::string().max(1000)).max(10).optional().describe("Descriptions beside the headlines (Meta's link description), where its rules take them.")), ("cards", z::array(z::object([("mediaUrl", z::url().max(2000).nullable().optional()), ("headline", z::string().max(500)), ("description", z::string().max(1000).nullable().optional()), ("link", z::url().max(2000).nullable().optional())])).max(10).optional().describe("A carousel: its cards in order, each a picture with its own headline, description and link, where the network's rules take one; a single picture when absent."))])).describe("Each placement's creative (headline, text, media, link, call to action), by the network's placement name.").optional()), ("leadForm", z::object([("name", z::string().trim().min(1).max(200)), ("businessName", z::string().trim().min(1).max(25).optional()), ("callToAction", z::object([("type", z::string().trim().min(1).max(50)), ("description", z::string().trim().min(1).max(30))]).optional()), ("questions", z::array(z::string().trim().min(1).max(200)).min(1).max(20).describe("Such as full_name, email, phone_number, or a question of your own.")), ("consentWording", z::string().max(2000).nullable().optional().describe("Marketing consent wording the form shows; an answer that accepts it is recorded in the consent ledger.")), ("formType", z::enumeration(&["more-volume", "higher-intent"]).optional().describe("higher-intent adds a step where the person reviews their answers before sending.")), ("greeting", z::object([("headline", z::string().trim().min(1).max(60)), ("description", z::string().max(2000))]).nullable().optional()), ("privacyPolicy", z::object([("url", z::url().max(2000)), ("linkText", z::string().trim().max(70).nullable().optional())]).nullable().optional().describe("The business's privacy policy; the ad's link when absent.")), ("thankYou", z::object([("headline", z::string().trim().min(1).max(60)), ("description", z::string().max(2000)), ("callToAction", z::enumeration(&["view-website", "call-business", "download"])), ("buttonText", z::string().trim().min(1).max(60)), ("link", z::string().max(2000).nullable().optional().describe("The website or download address, or the phone number to call."))]).nullable().optional())]).nullable().optional()), ("leadFormRef", z::string().min(1).max(200).nullable().optional().describe("One of the page's lead forms at the network (ad-leads.forms.list), used instead of making one.")), ("notes", z::string().max(10000).optional().describe("Internal, never published."))]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("adAccountId", ID.clone()), ("adCampaignId", ID.clone().nullable().describe("The Ad campaign it sits in (its goal and budget).")), ("adSetId", ID.clone().nullable().describe("The Ad set it sits in (its audience and schedule).")), ("network", z::string()), ("currency", z::string()), ("objective", z::string().describe("Its Ad campaign's goal.")), ("pageRef", z::string().nullable()), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).describe("Its Ad campaign's budget.")), ("startsAt", instant().nullable().describe("Its Ad set's start.")), ("endsAt", instant().nullable().describe("Its Ad set's end.")), ("creatives", z::record(z::string(), z::object([("headline", z::string()), ("text", z::string()), ("mediaUrl", z::string().nullable()), ("link", z::string().nullable()), ("callToAction", z::string().nullable()), ("moreHeadlines", z::array(z::string()).optional()), ("moreTexts", z::array(z::string()).optional()), ("descriptions", z::array(z::string()).optional()), ("cards", z::array(z::object([("mediaUrl", z::string().nullable()), ("headline", z::string()), ("description", z::string().nullable()), ("link", z::string().nullable())])).optional())]))), ("leadForm", z::object([("name", z::string()), ("questions", z::array(z::string())), ("businessName", z::string().trim().min(1).max(25).optional()), ("callToAction", z::object([("type", z::string().trim().min(1).max(50)), ("description", z::string().trim().min(1).max(30))]).optional()), ("consentWording", z::string().nullable()), ("formType", z::enumeration(&["more-volume", "higher-intent"]).optional()), ("greeting", z::object([("headline", z::string()), ("description", z::string())]).nullable().optional()), ("privacyPolicy", z::object([("url", z::string()), ("linkText", z::string().nullable())]).nullable().optional()), ("thankYou", z::object([("headline", z::string()), ("description", z::string()), ("callToAction", z::string()), ("buttonText", z::string()), ("link", z::string().nullable())]).nullable().optional())]).nullable()), ("leadFormRef", z::string().nullable().describe("One of the page's lead forms at the network it uses (ad-leads.forms.list), instead of making one.")), ("status", z::enumeration(&["draft", "waiting-approval", "scheduled", "publishing", "published", "partly-published", "failed", "sending", "sent", "paused", "cancelled", "removed"]).describe("Where it is on the calendar: draft, waiting-approval, published (at the network), paused, failed (rejected).")), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).describe("What it does at the network, with its Ad campaign, Ad set and what is in it counted: draft (not sent), in-review, active (running), held (on, but the network shows nothing until what deliveryReason says is settled), paused, rejected or ended.")), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable().describe("Why it is in that state, such as why the network rejected the ad or holds it.")), ("approval", approval_state()), ("askedChange", asked_change()), ("contentVersion", z::number().int()), ("outside", z::boolean().describe("Made in the network's own ad manager and synced here.")), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("notes", z::string()), ("syncedAt", instant().nullable())]),
            tables: vec!["campaigns", "ads", "ad_campaigns", "ad_sets"],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::MoneyAboveCap) }),
            permission: Permission { module: "marketing", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "Spring offer, week 2" }), json!({ "id": EXAMPLE_ID, "budget": { "kind": "daily", "amountMicros": 30000000 } })],
            includes: vec!["custom-values.list", "phone-numbers.list"],
            handler: handler(ads_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ads.publish",
            title: "Publish an ad",
            description: "Sends a draft ad to its network, with its Ad set and Ad campaign where they are not there yet, after checking it against the network's rules (each placement needs a creative, and a search ad's Ad set at least one keyword; a check that fails names it and nothing is sent). The network may review it first (in-review, then active) or reject it with a reason, then or later, which shows on the ad with Needs attention and a way to edit it; a rejected ad is not published again: change its creative with ads.update, which sends it for review again. Budgets are spent on the customer's own ad account. An ad waiting for its client's approval is published once approved; one its client rejected goes to the same approvers again, and nothing reaches the network until they approve. For an ad already there, it sends the change its client approved (askedChange). An internal agent's publish waits for a person, naming its budget and audience. When the network's answer is lost (no answer in time, its own failure), it may have made the ad, its creative, Ad set or Ad campaign: nothing is sent again on its own. Publishing again looks for it by our key first (reading again a little later, as the network's lists lag) and takes it as made once found; until then it is refused, and Needs attention asks a person to check the network's own ad manager and, if it is not there, to publish again with notAtNetwork.",
            input: z::object([("id", ID.clone()), ("pausedOnly", z::boolean().optional().describe("Require this network to create the ad paused before any publish call.")), ("notAtNetwork", z::boolean().optional().describe("Only after an earlier publish lost the network's answer: a person checked the network's own ad manager and it holds no such ad (or the Ad campaign, Ad set or creative named). Publishing then goes on, still looking for it by our key first."))]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("adAccountId", ID.clone()), ("adCampaignId", ID.clone().nullable().describe("The Ad campaign it sits in (its goal and budget).")), ("adSetId", ID.clone().nullable().describe("The Ad set it sits in (its audience and schedule).")), ("network", z::string()), ("currency", z::string()), ("objective", z::string().describe("Its Ad campaign's goal.")), ("pageRef", z::string().nullable()), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).describe("Its Ad campaign's budget.")), ("startsAt", instant().nullable().describe("Its Ad set's start.")), ("endsAt", instant().nullable().describe("Its Ad set's end.")), ("creatives", z::record(z::string(), z::object([("headline", z::string()), ("text", z::string()), ("mediaUrl", z::string().nullable()), ("link", z::string().nullable()), ("callToAction", z::string().nullable()), ("moreHeadlines", z::array(z::string()).optional()), ("moreTexts", z::array(z::string()).optional()), ("descriptions", z::array(z::string()).optional()), ("cards", z::array(z::object([("mediaUrl", z::string().nullable()), ("headline", z::string()), ("description", z::string().nullable()), ("link", z::string().nullable())])).optional())]))), ("leadForm", z::object([("name", z::string()), ("questions", z::array(z::string())), ("businessName", z::string().trim().min(1).max(25).optional()), ("callToAction", z::object([("type", z::string().trim().min(1).max(50)), ("description", z::string().trim().min(1).max(30))]).optional()), ("consentWording", z::string().nullable()), ("formType", z::enumeration(&["more-volume", "higher-intent"]).optional()), ("greeting", z::object([("headline", z::string()), ("description", z::string())]).nullable().optional()), ("privacyPolicy", z::object([("url", z::string()), ("linkText", z::string().nullable())]).nullable().optional()), ("thankYou", z::object([("headline", z::string()), ("description", z::string()), ("callToAction", z::string()), ("buttonText", z::string()), ("link", z::string().nullable())]).nullable().optional())]).nullable()), ("leadFormRef", z::string().nullable().describe("One of the page's lead forms at the network it uses (ad-leads.forms.list), instead of making one.")), ("status", z::enumeration(&["draft", "waiting-approval", "scheduled", "publishing", "published", "partly-published", "failed", "sending", "sent", "paused", "cancelled", "removed"]).describe("Where it is on the calendar: draft, waiting-approval, published (at the network), paused, failed (rejected).")), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).describe("What it does at the network, with its Ad campaign, Ad set and what is in it counted: draft (not sent), in-review, active (running), held (on, but the network shows nothing until what deliveryReason says is settled), paused, rejected or ended.")), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable().describe("Why it is in that state, such as why the network rejected the ad or holds it.")), ("approval", approval_state()), ("askedChange", asked_change()), ("contentVersion", z::number().int()), ("outside", z::boolean().describe("Made in the network's own ad manager and synced here.")), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("notes", z::string()), ("syncedAt", instant().nullable())]),
            tables: vec!["campaigns", "ads", "campaign_approvals", "ad_campaigns", "ad_sets"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An ad at its network cannot be taken back; pause it with ads.pause."),
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::MoneyAboveCap) }),
            permission: Permission { module: "marketing", action: RoleAction::Publish },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["custom-values.list", "phone-numbers.list", "ads.update", "ad-sets.update", "ad-campaigns.update"],
            spends: Some(Spends {
                estimate: Arc::new(|_input: &Value, _| CostEstimate { amount_micros: 0, currency: "USD".into(), description: "Spent on the customer's own ad account at the network, not through the Wallet".into() }),
                reserve: None,
                when_refused: None,
                named: None,
            }),
            handler: handler(ads_publish),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ads.pause",
            title: "Pause or resume an ad",
            description: "Pauses an ad at its network (paused true, the default) or resumes it (paused false); logged, and undo sends the earlier state back to the network. An internal agent's resume waits for a person. Its Ad set and Ad campaign pause with ad-sets.pause and ad-campaigns.pause.",
            input: z::object([("id", ID.clone()), ("paused", z::boolean().optional())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("adAccountId", ID.clone()), ("adCampaignId", ID.clone().nullable().describe("The Ad campaign it sits in (its goal and budget).")), ("adSetId", ID.clone().nullable().describe("The Ad set it sits in (its audience and schedule).")), ("network", z::string()), ("currency", z::string()), ("objective", z::string().describe("Its Ad campaign's goal.")), ("pageRef", z::string().nullable()), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).describe("Its Ad campaign's budget.")), ("startsAt", instant().nullable().describe("Its Ad set's start.")), ("endsAt", instant().nullable().describe("Its Ad set's end.")), ("creatives", z::record(z::string(), z::object([("headline", z::string()), ("text", z::string()), ("mediaUrl", z::string().nullable()), ("link", z::string().nullable()), ("callToAction", z::string().nullable()), ("moreHeadlines", z::array(z::string()).optional()), ("moreTexts", z::array(z::string()).optional()), ("descriptions", z::array(z::string()).optional()), ("cards", z::array(z::object([("mediaUrl", z::string().nullable()), ("headline", z::string()), ("description", z::string().nullable()), ("link", z::string().nullable())])).optional())]))), ("leadForm", z::object([("name", z::string()), ("questions", z::array(z::string())), ("businessName", z::string().trim().min(1).max(25).optional()), ("callToAction", z::object([("type", z::string().trim().min(1).max(50)), ("description", z::string().trim().min(1).max(30))]).optional()), ("consentWording", z::string().nullable()), ("formType", z::enumeration(&["more-volume", "higher-intent"]).optional()), ("greeting", z::object([("headline", z::string()), ("description", z::string())]).nullable().optional()), ("privacyPolicy", z::object([("url", z::string()), ("linkText", z::string().nullable())]).nullable().optional()), ("thankYou", z::object([("headline", z::string()), ("description", z::string()), ("callToAction", z::string()), ("buttonText", z::string()), ("link", z::string().nullable())]).nullable().optional())]).nullable()), ("leadFormRef", z::string().nullable().describe("One of the page's lead forms at the network it uses (ad-leads.forms.list), instead of making one.")), ("status", z::enumeration(&["draft", "waiting-approval", "scheduled", "publishing", "published", "partly-published", "failed", "sending", "sent", "paused", "cancelled", "removed"]).describe("Where it is on the calendar: draft, waiting-approval, published (at the network), paused, failed (rejected).")), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).describe("What it does at the network, with its Ad campaign, Ad set and what is in it counted: draft (not sent), in-review, active (running), held (on, but the network shows nothing until what deliveryReason says is settled), paused, rejected or ended.")), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable().describe("Why it is in that state, such as why the network rejected the ad or holds it.")), ("approval", approval_state()), ("askedChange", asked_change()), ("contentVersion", z::number().int()), ("outside", z::boolean().describe("Made in the network's own ad manager and synced here.")), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("notes", z::string()), ("syncedAt", instant().nullable())]),
            tables: vec!["campaigns", "ads"],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::MoneyAboveCap) }),
            permission: Permission { module: "marketing", action: RoleAction::Publish },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "paused": false })],
            handler: handler(ads_pause),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ads.list",
            title: "List ads",
            description: "The Sub-account's ads, made here or in the network's own ad manager, newest first, with their state at the network and their figures over the period (spend, impressions, clicks, CTR, CPC, leads, cost per lead, conversions) as of the last sync. By Ad set, Ad campaign, ad account or delivery. For an outside agent, the ads of networks closed to it are left out and named in closedNetworks; asking for such an ad account is refused.",
            input: z::object([("adSetId", ID.clone().optional()), ("adCampaignId", ID.clone().optional()), ("adAccountId", ID.clone().optional()), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).optional()), ("from", z::bounded_local_date().optional().describe("The first day counted, in the ad account's time zone; from the first day when absent.")), ("to", z::bounded_local_date().optional().describe("The last day counted, in the ad account's time zone; to today when absent.")), ("cursor", z::string().max(100).optional()), ("query", z::string().trim().max(200).optional().describe("Words in the name.")), ("limit", z::coerce_number().int().gte(1).lte(200).optional())]),
            output: z::object([("ads", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("adAccountId", ID.clone()), ("adCampaignId", ID.clone().nullable().describe("The Ad campaign it sits in (its goal and budget).")), ("adSetId", ID.clone().nullable().describe("The Ad set it sits in (its audience and schedule).")), ("network", z::string()), ("currency", z::string()), ("objective", z::string().describe("Its Ad campaign's goal.")), ("pageRef", z::string().nullable()), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).describe("Its Ad campaign's budget.")), ("startsAt", instant().nullable().describe("Its Ad set's start.")), ("endsAt", instant().nullable().describe("Its Ad set's end.")), ("creatives", z::record(z::string(), z::object([("headline", z::string()), ("text", z::string()), ("mediaUrl", z::string().nullable()), ("link", z::string().nullable()), ("callToAction", z::string().nullable()), ("moreHeadlines", z::array(z::string()).optional()), ("moreTexts", z::array(z::string()).optional()), ("descriptions", z::array(z::string()).optional()), ("cards", z::array(z::object([("mediaUrl", z::string().nullable()), ("headline", z::string()), ("description", z::string().nullable()), ("link", z::string().nullable())])).optional())]))), ("leadForm", z::object([("name", z::string()), ("questions", z::array(z::string())), ("businessName", z::string().trim().min(1).max(25).optional()), ("callToAction", z::object([("type", z::string().trim().min(1).max(50)), ("description", z::string().trim().min(1).max(30))]).optional()), ("consentWording", z::string().nullable()), ("formType", z::enumeration(&["more-volume", "higher-intent"]).optional()), ("greeting", z::object([("headline", z::string()), ("description", z::string())]).nullable().optional()), ("privacyPolicy", z::object([("url", z::string()), ("linkText", z::string().nullable())]).nullable().optional()), ("thankYou", z::object([("headline", z::string()), ("description", z::string()), ("callToAction", z::string()), ("buttonText", z::string()), ("link", z::string().nullable())]).nullable().optional())]).nullable()), ("leadFormRef", z::string().nullable().describe("One of the page's lead forms at the network it uses (ad-leads.forms.list), instead of making one.")), ("status", z::enumeration(&["draft", "waiting-approval", "scheduled", "publishing", "published", "partly-published", "failed", "sending", "sent", "paused", "cancelled", "removed"]).describe("Where it is on the calendar: draft, waiting-approval, published (at the network), paused, failed (rejected).")), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).describe("What it does at the network, with its Ad campaign, Ad set and what is in it counted: draft (not sent), in-review, active (running), held (on, but the network shows nothing until what deliveryReason says is settled), paused, rejected or ended.")), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable().describe("Why it is in that state, such as why the network rejected the ad or holds it.")), ("approval", approval_state()), ("askedChange", asked_change()), ("contentVersion", z::number().int()), ("outside", z::boolean().describe("Made in the network's own ad manager and synced here.")), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("notes", z::string()), ("syncedAt", instant().nullable())]))), ("closedNetworks", z::array(z::string()).describe("Networks whose terms close their ad tools to outside agents, whose ads are left out for one.")), ("cursor", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({  }), json!({ "delivery": "active" }), json!({ "adSetId": EXAMPLE_ID })],
            handler: handler(ads_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ads.usage.find",
            title: "Find the running ads that lead to an address",
            description: "The ads running or in review whose link, or a card's link, leads to one of these addresses or a page under it, newest first, up to 50, so a page is not taken away under them (sites.projects.delete and sites.projects.unpublish ask it). An ad of a network closed to an outside agent comes without its name.",
            input: z::object([("addresses", z::array(z::string().min(1).max(500)).min(1).max(200))]),
            output: z::object([("ads", z::array(z::object([("id", ID.clone()), ("name", z::string().nullable())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "addresses": ["https://acme.example/offer"] })],
            handler: handler(ads_usage_find),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ads.get",
            title: "Read an ad",
            description: "One ad: its settings and its levels', creatives, state at the network with its reason, figures over the period in all and day by day, any setting changed on both sides since the last sync, and its open approval request (who may approve it) or else the last one decided.",
            input: z::object([("id", ID.clone()), ("from", z::bounded_local_date().optional().describe("The first day counted, in the ad account's time zone; from the first day when absent.")), ("to", z::bounded_local_date().optional().describe("The last day counted, in the ad account's time zone; to today when absent."))]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("adAccountId", ID.clone()), ("adCampaignId", ID.clone().nullable().describe("The Ad campaign it sits in (its goal and budget).")), ("adSetId", ID.clone().nullable().describe("The Ad set it sits in (its audience and schedule).")), ("network", z::string()), ("currency", z::string()), ("objective", z::string().describe("Its Ad campaign's goal.")), ("pageRef", z::string().nullable()), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).describe("Its Ad campaign's budget.")), ("startsAt", instant().nullable().describe("Its Ad set's start.")), ("endsAt", instant().nullable().describe("Its Ad set's end.")), ("creatives", z::record(z::string(), z::object([("headline", z::string()), ("text", z::string()), ("mediaUrl", z::string().nullable()), ("link", z::string().nullable()), ("callToAction", z::string().nullable()), ("moreHeadlines", z::array(z::string()).optional()), ("moreTexts", z::array(z::string()).optional()), ("descriptions", z::array(z::string()).optional()), ("cards", z::array(z::object([("mediaUrl", z::string().nullable()), ("headline", z::string()), ("description", z::string().nullable()), ("link", z::string().nullable())])).optional())]))), ("leadForm", z::object([("name", z::string()), ("questions", z::array(z::string())), ("businessName", z::string().trim().min(1).max(25).optional()), ("callToAction", z::object([("type", z::string().trim().min(1).max(50)), ("description", z::string().trim().min(1).max(30))]).optional()), ("consentWording", z::string().nullable()), ("formType", z::enumeration(&["more-volume", "higher-intent"]).optional()), ("greeting", z::object([("headline", z::string()), ("description", z::string())]).nullable().optional()), ("privacyPolicy", z::object([("url", z::string()), ("linkText", z::string().nullable())]).nullable().optional()), ("thankYou", z::object([("headline", z::string()), ("description", z::string()), ("callToAction", z::string()), ("buttonText", z::string()), ("link", z::string().nullable())]).nullable().optional())]).nullable()), ("leadFormRef", z::string().nullable().describe("One of the page's lead forms at the network it uses (ad-leads.forms.list), instead of making one.")), ("status", z::enumeration(&["draft", "waiting-approval", "scheduled", "publishing", "published", "partly-published", "failed", "sending", "sent", "paused", "cancelled", "removed"]).describe("Where it is on the calendar: draft, waiting-approval, published (at the network), paused, failed (rejected).")), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).describe("What it does at the network, with its Ad campaign, Ad set and what is in it counted: draft (not sent), in-review, active (running), held (on, but the network shows nothing until what deliveryReason says is settled), paused, rejected or ended.")), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable().describe("Why it is in that state, such as why the network rejected the ad or holds it.")), ("approval", approval_state()), ("askedChange", asked_change()), ("contentVersion", z::number().int()), ("outside", z::boolean().describe("Made in the network's own ad manager and synced here.")), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("notes", z::string()), ("syncedAt", instant().nullable()), ("toApprove", ad_to_approve_schema().describe("The ad as its client is asked to approve it, with the change that waits.")), ("approvalRequest", approval_request()), ("days", z::array(z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions.")), ("day", z::bounded_local_date())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ads_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ads.duplicate",
            title: "Duplicate an ad",
            description: "Copies an ad (its creatives, lead form, tags and notes) as a draft into the same Ad set or another of the same ad account (adSetId), named \"<name> (copy)\" unless name is given.",
            input: z::object([("id", ID.clone()), ("adSetId", ID.clone().optional()), ("name", z::string().trim().min(1).max(200).optional())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("adAccountId", ID.clone()), ("adCampaignId", ID.clone().nullable().describe("The Ad campaign it sits in (its goal and budget).")), ("adSetId", ID.clone().nullable().describe("The Ad set it sits in (its audience and schedule).")), ("network", z::string()), ("currency", z::string()), ("objective", z::string().describe("Its Ad campaign's goal.")), ("pageRef", z::string().nullable()), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).describe("Its Ad campaign's budget.")), ("startsAt", instant().nullable().describe("Its Ad set's start.")), ("endsAt", instant().nullable().describe("Its Ad set's end.")), ("creatives", z::record(z::string(), z::object([("headline", z::string()), ("text", z::string()), ("mediaUrl", z::string().nullable()), ("link", z::string().nullable()), ("callToAction", z::string().nullable()), ("moreHeadlines", z::array(z::string()).optional()), ("moreTexts", z::array(z::string()).optional()), ("descriptions", z::array(z::string()).optional()), ("cards", z::array(z::object([("mediaUrl", z::string().nullable()), ("headline", z::string()), ("description", z::string().nullable()), ("link", z::string().nullable())])).optional())]))), ("leadForm", z::object([("name", z::string()), ("questions", z::array(z::string())), ("businessName", z::string().trim().min(1).max(25).optional()), ("callToAction", z::object([("type", z::string().trim().min(1).max(50)), ("description", z::string().trim().min(1).max(30))]).optional()), ("consentWording", z::string().nullable()), ("formType", z::enumeration(&["more-volume", "higher-intent"]).optional()), ("greeting", z::object([("headline", z::string()), ("description", z::string())]).nullable().optional()), ("privacyPolicy", z::object([("url", z::string()), ("linkText", z::string().nullable())]).nullable().optional()), ("thankYou", z::object([("headline", z::string()), ("description", z::string()), ("callToAction", z::string()), ("buttonText", z::string()), ("link", z::string().nullable())]).nullable().optional())]).nullable()), ("leadFormRef", z::string().nullable().describe("One of the page's lead forms at the network it uses (ad-leads.forms.list), instead of making one.")), ("status", z::enumeration(&["draft", "waiting-approval", "scheduled", "publishing", "published", "partly-published", "failed", "sending", "sent", "paused", "cancelled", "removed"]).describe("Where it is on the calendar: draft, waiting-approval, published (at the network), paused, failed (rejected).")), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).describe("What it does at the network, with its Ad campaign, Ad set and what is in it counted: draft (not sent), in-review, active (running), held (on, but the network shows nothing until what deliveryReason says is settled), paused, rejected or ended.")), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable().describe("Why it is in that state, such as why the network rejected the ad or holds it.")), ("approval", approval_state()), ("askedChange", asked_change()), ("contentVersion", z::number().int()), ("outside", z::boolean().describe("Made in the network's own ad manager and synced here.")), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("notes", z::string()), ("syncedAt", instant().nullable())]),
            tables: vec!["campaigns", "ads", "ad_campaigns", "ad_sets"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ads_duplicate),
            ..Tool::default()
        }),
    ]
}

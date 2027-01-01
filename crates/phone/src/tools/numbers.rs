// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use madops_base::collate::locale_compare;
use madops_base::context::{CallResult, ChangeLine, Ctx, NestedCallOptions, Place as LinePlace};
use madops_base::db::{Db, Param, TxOptions};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::front::erasing::{CLOSED_NUMBERS, Pass, may_erase};
use madops_base::json::JsonObject;
use madops_base::kit::{ConnectionGate, NewProviderConnection, add_provider_connection};
use madops_base::record::access::require_staff;
use madops_base::record::{EXAMPLE_ID, UNDO_TOOL, db_of};
use madops_base::seams::declared::phone::{
    Ability, BuyOptions, CampaignJoined, CarrierGroup, NumberQuery, NumberType, OfferedNumber, OnAccount, OpenAccountOptions, OpenedAccount, RequirementsQuery, RestoreOptions, ReviewKind,
    SubmitOptions, month_price,
};
use madops_base::seams::declared::{Done, Nothing, OrRefused};
use madops_base::seams::engine::DUE_EVENTS;
use madops_base::secrets::PutSecret;
use madops_base::secrets::secrets;
use madops_base::shared::js::trim;
use madops_base::shared::person_name::quote;
use madops_base::shared::phone::phone_country;
use madops_base::tenant::{PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, Calls, CostEstimate, GuidePrice, HeldReservation, ReserveRequest, RoleAction, SensitiveKind, Sensitivity, Spends, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::calls::notice_kept;
use crate::campaigns::{campaign_status, numbers_allowed};
use crate::carrier::{country_of, number_type_of};
use crate::common::{
    Deps, Here, PHONE_VIEW, SETTINGS, ask_of, charge, configuration, event, guide_with, guided_at, here, invalid, js_number_value, kept_price, month_of, not_found, now_iso,
    phone_tool, platform, priced_by, shown_price, user_of,
};
use crate::months::{bought_key, fee_owed_key, fee_released_key, number_billed, plan_transfer, transfer_of};
use crate::numbers::{
    AGENT_GET, CONNECT_NUMBER, DISCONNECT_NUMBER, NUMBER, RECOVER_DAYS, RELEASE_DAYS, add_number, answer, check_answering, connect_channel, default_recording, default_routing, emergency_attention, gone, hand_over, is_whats_app,
    lacks_emergency_address, not_held_here, number_of, number_reader, numbers_of, on_own_carrier, our_carrier_only, release_at_carrier, release_number, steps_of, texting_keys,
};
use crate::places::{KeptTown, Place, SearchBy, area_code_places, contains_pattern, in_town, kept_towns, locality_places, refused_field, search_by, search_problem, toll_free_places};
use crate::prices::{month_item, month_item_word, offered, type_of_word};
use crate::schemas::{self, phone_number_record};
use crate::store::{
    COLUMNS, InsertOptions, LoadOptions, Obj, SaveOptions, Where, bundle_ref_of, by_key, carrier_again, insert, line_kind, list, load, move_number, not_in_trash, number_service, outside, outside_carrier, reach_number, reset_carrier_state,
    same, save, to_obj,
};
use crate::tools::campaigns::FILED;
use crate::tools::own_carrier::OWN_CARRIER;
use madops_base::json::str_in as s;
use madops_base::json::string_of as text;
use crate::common::kept_ok as kept_answer;

pub fn connections() -> ConnectionGate {
    ConnectionGate { add: "public.phone_connection_add".into(), change: "public.phone_connection_change".into() }
}

pub const SOFTPHONE_KEY_PURPOSE: &str = "phone.softphone-key";
pub const CARRIER_OPEN: &str = "phone.carrier-accounts.open";

pub async fn carrier_account_of(db: &Db, where_: &Where, deps: &Deps) -> Result<Option<String>, Error> {
    Ok(by_key(db, where_, "carrier-account", deps.carrier.provider(), false).await?.and_then(|found| found.str("account").map(str::to_owned)))
}

pub async fn keep_carrier_account(ctx: &Ctx, db: &Db, where_: &Where, deps: &Deps, opened: &OpenedAccount, log: Option<bool>) -> Result<String, Error> {
    let provider = deps.carrier.provider().to_owned();
    if by_key(db, where_, "carrier-account", &provider, false).await?.is_none() {
        db.query("SELECT pg_advisory_xact_lock(hashtextextended('phone.carrier-account:' || $1, 0))", &[Param::from(where_.sub_account_id.clone())]).await?;
    }
    if let Some(found) = by_key(db, where_, "carrier-account", &provider, false).await? {
        return Ok(found.str("account").unwrap_or("").to_owned());
    }
    let connection_id = add_provider_connection(db, &NewProviderConnection { id: None, provider: provider.clone(), reference: opened.account.clone(), secrets: vec![opened.secret.clone()] }, Some(&connections())).await?;
    let mut data = JsonObject::new();
    data.insert("account".into(), json!(opened.account));
    data.insert("provider".into(), json!(provider));
    data.insert("connectionId".into(), json!(connection_id));
    if let Some(key) = &opened.softphone_key {
        let softphone_key = match key.secret.as_deref() {
            None | Some("") => json!({ "id": key.id }),
            Some(secret) => {
                let secret_id = secrets::put(db, PutSecret { purpose: SOFTPHONE_KEY_PURPOSE.to_owned(), value: secret.to_owned(), sub_account_id: None }).await?;
                json!({ "id": key.id, "secretId": secret_id })
            }
        };
        data.insert("softphoneKey".into(), softphone_key);
    }
    insert(ctx, db, where_, "carrier-account", &data, InsertOptions { key: Some(provider), no_log: log == Some(false), ..InsertOptions::default() }).await?;
    Ok(opened.account.clone())
}

#[derive(Serialize, Deserialize)]
struct Got {
    opened: Option<OpenedAccount>,
    answer: Value,
}

pub async fn from_carrier_account<F, Fut>(ctx: &Ctx, deps: &Deps, ask: F, group: Option<CarrierGroup>) -> Result<Value, Error>
where
    F: FnOnce(String) -> Fut + Send + 'static,
    Fut: Future<Output = Result<Value, Error>> + Send + 'static,
{
    let place = here(ctx)?;
    let where_ = place.where_.clone();
    let Some(sub_account_id) = where_.sub_account_id.clone() else { return Err(Error::other("a carrier account belongs to a Sub-account")) };
    let known = carrier_account_of(place.db, &where_, deps).await?;
    let carrier = deps.carrier.clone();
    let apart = (ctx.clone(), deps.clone());
    let got: Got = outside(ctx, Some(crate::store::carrier_again()), move |_| async move {
        let opened = match &known {
            None => Some(carrier.open_account(&sub_account_id, Some(&OpenAccountOptions { group, beside: None })).await?),
            Some(_) => None,
        };
        let account = match &opened {
            Some(opened) => keep_apart(&apart.0, &apart.1, &sub_account_id, opened).await?,
            None => known.unwrap_or_default(),
        };
        Ok(Got { answer: ask(account).await?, opened })
    })
    .await?;
    if let Some(opened) = &got.opened {
        keep_carrier_account(ctx, here(ctx)?.db, &where_, deps, opened, None).await?;
    }
    Ok(got.answer)
}

pub async fn keep_apart(ctx: &Ctx, deps: &Deps, sub_account_id: &str, opened: &OpenedAccount) -> Result<String, Error> {
    let mut tenant = ctx.tenant.clone();
    tenant.sub_account_id = Some(sub_account_id.to_owned());
    let where_ = Where::new(tenant.account_id.clone(), Some(sub_account_id.to_owned()));
    let ctx = ctx.clone();
    let database = deps.platform.database.clone();
    let deps = deps.clone();
    let opened = opened.clone();
    database
        .with_tenant(&tenant, &TxOptions::default(), move |tx| async move {
            ctx.services.claim_in(&tx).await?;
            keep_carrier_account(&ctx, &tx, &where_, &deps, &opened, Some(false)).await
        })
        .await
}

fn plan_country(number: &str) -> Option<String> {
    phone_country(number).or_else(|| country_of(number).map(str::to_owned))
}

fn price_of(guide: Option<&GuidePrice>, number: &str) -> i64 {
    let priced = |item: &str| guided_at(guide, item, 1.0).is_some();
    let number_type = number_type_of(number);
    let item = month_item(number_type, plan_country(number).as_deref(), Some(&priced));
    guided_at(guide, &item, 1.0).unwrap_or_else(|| month_price(number_type))
}

pub fn has_ability(data: &JsonObject, ability: &str) -> bool {
    data.get("abilities").and_then(Value::as_array).is_some_and(|a| a.iter().any(|v| v.as_str() == Some(ability)))
}

fn number_record_out() -> Schema {
    phone_number_record()
}

fn number_type_value(word: &str) -> Result<NumberType, Error> {
    type_of_word(word).ok_or_else(|| Error::other(format!("{word} is not a number type")))
}

async fn list_numbers(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let include_released = input.get("includeReleased") == Some(&Value::Bool(true));
    let named = input.get("number").and_then(Value::as_str);
    let mut numbers = numbers_of(db, &where_, named).await?;
    if input.get("includeWhatsApp") == Some(&Value::Bool(true)) {
        numbers.extend(list(db, &where_, NUMBER, false).await?.into_iter().filter(|n| is_whats_app(&n.data) && named.is_none_or(|named| s(&n.data, "number") == Some(named))));
    }
    let numbers: Vec<Obj> = numbers.into_iter().filter(|n| include_released || s(&n.data, "status") == Some("active")).collect();
    if numbers.is_empty() {
        return Ok(json!({ "numbers": [] }));
    }
    let owned = |n: &Obj| s(&n.data, "ownProviderId").is_some_and(|v| !v.is_empty());
    let owners = if numbers.iter().any(owned) { list(db, &where_, OWN_CARRIER, false).await? } else { Vec::new() };
    let telnyx: Vec<String> = owners.iter().filter(|o| s(&o.data, "provider") == Some("telnyx")).filter_map(|o| s(&o.data, "ownProviderId").map(str::to_owned)).collect();
    let mut out = Vec::new();
    let mut read = number_reader(db, &where_, &deps).await?;
    for n in &numbers {
        let record = read.read(n).await?;
        let voice = record.get("abilities").and_then(Value::as_array).is_some_and(|a| a.iter().any(|v| v.as_str() == Some("voice")));
        if owned(n) && telnyx.iter().any(|t| Some(t.as_str()) == s(&n.data, "ownProviderId")) && voice {
            let mut record = record;
            if let Value::Object(map) = &mut record {
                map.insert("voiceMode".into(), json!("telnyx-call-control"));
            }
            out.push(record);
        } else {
            out.push(record);
        }
    }
    Ok(json!({ "numbers": out }))
}

const PLACES_ASK_MS: i64 = 60 * 60 * 1000;
const PLACES_KEPT_MS: i64 = 6 * 60 * 60 * 1000;
const PLACES_MOST: usize = 300;
const PLACES_ASKED: f64 = 1000.0;

static TOWNS: LazyLock<Mutex<HashMap<String, (i64, Vec<KeptTown>)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn listed(kept: &[KeptTown]) -> Value {
    let mut places: Vec<Place> = kept.iter().map(|t| t.place.clone()).collect();
    places.sort_by(|a, b| locale_compare(&a.name, &b.name));
    json!(places)
}

fn not_offered(country: &str, number_type: Option<&str>) -> Result<(), Error> {
    if !offered(country, None) {
        return Err(invalid("country", format!("Numbers in {country} are not offered yet.")).into());
    }
    if let Some(number_type) = number_type
        && !offered(country, Some(number_type))
    {
        return Err(invalid("type", format!("{number_type} numbers in {country} are not offered yet.")).into());
    }
    Ok(())
}

async fn places_of(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let country = text(&input, "country").unwrap_or_default();
    let number_type = text(&input, "type");
    not_offered(&country, number_type.as_deref())?;
    let Some(by) = search_by(&country, number_type.as_deref()) else { return Ok(json!({ "searchBy": null, "places": [] })) };
    if by == SearchBy::AreaCode {
        let places = if number_type.as_deref() == Some("toll-free") { toll_free_places() } else { area_code_places(&country) };
        return Ok(json!({ "searchBy": by.as_str(), "places": places }));
    }
    let key = format!("{country}:{}", number_type.as_deref().unwrap_or("local"));
    let kept = TOWNS.lock().ok().and_then(|towns| towns.get(&key).cloned());
    if let Some((at, towns)) = &kept
        && deps.now() - at < PLACES_ASK_MS
    {
        return Ok(json!({ "searchBy": by.as_str(), "places": listed(towns) }));
    }
    let carrier = deps.carrier.clone();
    let query = NumberQuery {
        country: country.clone(),
        area_code: None,
        locality: None,
        contains: None,
        number_type: Some(number_type_value(number_type.as_deref().unwrap_or("local"))?),
        abilities: None,
        limit: PLACES_ASKED,
    };
    let found: OrRefused<Vec<OfferedNumber>> = outside_carrier(&ctx, move || async move { carrier.search(&query).await }).await?;
    let found = match found {
        OrRefused::Given(found) => found,
        OrRefused::Refused(refused) => return Err(invalid("country", format!("The carrier could not list places in {country}: {}", refused.reason)).into()),
    };
    let now = deps.now();
    let before = kept.map(|(_, towns)| towns).unwrap_or_default();
    let fresh = kept_towns(&before, &locality_places(&found), now, PLACES_KEPT_MS, PLACES_MOST);
    if let Ok(mut towns) = TOWNS.lock() {
        if fresh.is_empty() {
            towns.remove(&key);
        } else {
            towns.insert(key, (now, fresh.clone()));
        }
    }
    Ok(json!({ "searchBy": by.as_str(), "places": listed(&fresh) }))
}

async fn search(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let country = text(&input, "country").unwrap_or_default();
    let number_type = text(&input, "type");
    not_offered(&country, number_type.as_deref())?;
    let area_code = text(&input, "areaCode");
    let locality = text(&input, "locality");
    let contains_raw = text(&input, "contains");
    if let Some(problem) = search_problem(&country, number_type.as_deref(), area_code.as_deref(), locality.as_deref(), contains_raw.as_deref()) {
        return Err(invalid(&problem.field, problem.message).into());
    }
    let contains = contains_raw.as_deref().and_then(contains_pattern);
    let abilities: Option<Vec<Ability>> = match input.get("abilities") {
        Some(list) => Some(serde_json::from_value(list.clone()).map_err(|e| Error::other(e.to_string()))?),
        None => None,
    };
    let query = NumberQuery {
        country: country.clone(),
        area_code: area_code.as_deref().map(|a| trim(a).to_owned()),
        locality: locality.as_deref().map(|l| trim(l).to_owned()),
        contains,
        number_type: match &number_type {
            Some(t) => Some(number_type_value(t)?),
            None => None,
        },
        abilities,
        limit: input.get("limit").and_then(Value::as_f64).unwrap_or(20.0),
    };
    let carrier = deps.carrier.clone();
    let found: OrRefused<Vec<OfferedNumber>> = outside_carrier(&ctx, move || async move { carrier.search(&query).await }).await?;
    let found = match found {
        OrRefused::Given(found) => found,
        OrRefused::Refused(refused) => return Err(invalid(refused_field(&refused.reason), format!("The carrier could not search for that: {}", refused.reason)).into()),
    };
    let offers = match &locality {
        None => found,
        Some(town) => match in_town(&found, town) {
            Some(offers) => offers,
            None => {
                return Err(invalid(
                    "locality",
                    "This carrier cannot search by town. Search without a town, or by digits.",
                )
                .into());
            }
        },
    };
    let mut prices: Vec<(String, Option<Value>)> = Vec::new();
    let mut numbers = Vec::new();
    let priced = priced_by(&deps);
    for n in offers.iter().filter(|f| offered(&f.country, Some(f.number_type.as_str()))) {
        let item = month_item(n.number_type, Some(&n.country), Some(&priced));
        let monthly_price = match prices.iter().find(|(k, _)| *k == item) {
            Some((_, price)) => price.clone(),
            None => shown_price(&deps, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), n.number_type.as_str(), &n.country, n.monthly_price_micros).await?,
        };
        match prices.iter_mut().find(|(k, _)| *k == item) {
            Some(entry) => entry.1 = monthly_price.clone(),
            None => prices.push((item, monthly_price.clone())),
        }
        numbers.push(json!({
            "number": n.number,
            "country": n.country,
            "type": n.number_type.as_str(),
            "abilities": n.abilities,
            "region": n.region,
            "locality": n.locality.clone().flatten(),
            "monthlyPrice": monthly_price,
        }));
    }
    Ok(json!({ "numbers": numbers }))
}

#[derive(Clone, Serialize, Deserialize)]
struct Refusal {
    field: String,
    message: String,
}

#[derive(Serialize, Deserialize)]
struct Bought {
    opened: Option<OpenedAccount>,
    offer: Option<OfferedNumber>,
    bundle_id: Option<String>,
    reference: Option<String>,
    emergency: Option<Done<Nothing>>,
    refused: Option<Refusal>,
}

fn refused_buy(opened: Option<OpenedAccount>, field: &str, message: String) -> Bought {
    Bought { opened, offer: None, bundle_id: None, reference: None, emergency: None, refused: Some(Refusal { field: field.to_owned(), message }) }
}

async fn buy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    let number = text(&input, "number").unwrap_or_default();
    let mut named: Option<Obj> = None;
    if let Some(bundle_id) = text(&input, "bundleId") {
        let Some(found) = load(db, &where_, "bundle", &bundle_id, LoadOptions::default()).await? else { return Err(not_found().into()) };
        let status = s(&found.data, "status").unwrap_or("");
        if status != "approved" {
            let why = if status == "rejected" {
                "the carrier rejected it: regulatory-bundles.get says why, and regulatory-bundles.update corrects it and sends it again"
            } else {
                "the carrier is still reviewing it: regulatory-bundles.get shows its status"
            };
            return Err(invalid("bundleId", format!("That regulatory bundle is not approved yet; {why}. Buy the number once it is approved.")).into());
        }
        named = Some(found);
    }
    let approved: Vec<Obj> = if named.is_none() { list(db, &where_, "bundle", false).await?.into_iter().filter(|b| s(&b.data, "status") == Some("approved")).collect() } else { Vec::new() };
    not_held_here(db, &where_, &number, false).await?;
    let Some(sub_account_id) = where_.sub_account_id.clone() else { return Err(Error::other("a number is bought for a Sub-account")) };
    let known = carrier_account_of(db, &where_, &deps).await?;
    let carrier = deps.carrier.clone();
    let ask = ask_of(&ctx);
    let wanted = number.clone();
    let apart = (ctx.clone(), deps.clone());
    let address = input.get("emergencyAddress").cloned();
    let asked: Bought = outside_carrier(&ctx, move || async move {
        let Some(offer) = carrier.offered(&wanted).await? else {
            return Ok(refused_buy(None, "number", format!("The carrier does not offer {wanted}. Search for numbers it offers with phone-numbers.search.")));
        };
        let offer_type = offer.number_type.as_str();
        if !offered(&offer.country, Some(offer_type)) {
            return Ok(refused_buy(None, "number", format!("{offer_type} numbers in {} are not offered yet.", offer.country)));
        }
        let mut bundle = named.clone();
        if let Some(named) = &named
            && s(&named.data, "country") != Some(offer.country.as_str())
        {
            return Ok(refused_buy(None, "bundleId", format!("That bundle is for {}, not {}.", s(&named.data, "country").unwrap_or(""), offer.country)));
        }
        if named.is_none() && carrier.requirements(&RequirementsQuery { country: offer.country.clone(), number_type: offer.number_type }).await?.is_some() {
            bundle = approved.into_iter().find(|b| s(&b.data, "country") == Some(offer.country.as_str()) && s(&b.data, "numberType") == Some(offer_type));
            if bundle.is_none() {
                return Ok(refused_buy(
                    None,
                    "bundleId",
                    format!("{} needs an approved regulatory bundle for {offer_type} numbers first. Start one with regulatory-bundles.create, then buy the number with its bundleId.", offer.country),
                ));
            }
        }
        let opened = match &known {
            None => Some(carrier.open_account(&sub_account_id, None).await?),
            Some(_) => None,
        };
        let account = match &opened {
            Some(opened) => keep_apart(&apart.0, &apart.1, &sub_account_id, opened).await?,
            None => known.unwrap_or_default(),
        };
        let bundle_ref = bundle.as_ref().and_then(|b| s(&b.data, "ref").map(str::to_owned));
        let bought = carrier.buy(&wanted, &BuyOptions { account, bundle_ref, ask }).await?;
        let reference = match bought {
            Done::Ok(got) => got.reference,
            Done::Not(not) => return Ok(refused_buy(opened, "number", not.reason)),
        };
        let emergency = match &address {
            Some(address) if offer.abilities.contains(&Ability::Voice) => Some(carrier.emergency_address(&reference, address).await?),
            _ => None,
        };
        Ok(Bought { opened, bundle_id: bundle.map(|b| b.id), offer: Some(offer), reference: Some(reference), emergency, refused: None })
    })
    .await?;
    if let Some(opened) = &asked.opened {
        keep_carrier_account(&ctx, db, &where_, &deps, opened, None).await?;
    }
    if let Some(refused) = asked.refused {
        return Err(invalid(&refused.field, refused.message).into());
    }
    let Some(offer) = asked.offer else { return Err(Error::other("the carrier offered nothing")) };
    let emergency = match (&asked.emergency, input.get("emergencyAddress")) {
        (Some(Done::Ok(_)), Some(address)) => json!({ "address": address, "status": "pending", "rejectionReason": null }),
        (Some(Done::Not(refused)), Some(address)) => json!({ "address": address, "status": "rejected", "rejectionReason": refused.reason }),
        _ => Value::Null,
    };
    let first = numbers_of(db, &where_, None).await?.is_empty();
    let offer_type = offer.number_type.as_str();
    let mut data = JsonObject::new();
    data.insert("number".into(), json!(number));
    data.insert("name".into(), json!(text(&input, "name").unwrap_or_else(|| number.clone())));
    data.insert("country".into(), json!(offer.country));
    data.insert("type".into(), json!(offer_type));
    data.insert("abilities".into(), json!(offer.abilities));
    data.insert("source".into(), json!("bought"));
    data.insert("ownProviderId".into(), Value::Null);
    data.insert("status".into(), json!("active"));
    data.insert("releasedAt".into(), Value::Null);
    data.insert("monthlyPriceMicros".into(), js_number_value(kept_price(&deps, &ctx.tenant.account_id, offer_type, &offer.country, offer.monthly_price_micros).await));
    data.insert("emergencyAddress".into(), emergency);
    data.insert("routing".into(), default_routing(user_of(&ctx).as_deref()));
    data.insert("recording".into(), default_recording());
    data.insert("campaignId".into(), Value::Null);
    data.insert("displayName".into(), Value::Null);
    data.insert("userIds".into(), json!([]));
    data.insert("default".into(), json!(first));
    data.insert("region".into(), json!(offer.region));
    data.insert("bundleId".into(), json!(asked.bundle_id));
    data.insert("carrierRef".into(), json!(asked.reference));
    data.insert("tollFree".into(), Value::Null);
    data.insert("lastRang".into(), Value::Null);
    data.insert("monthsFrom".into(), json!(now_iso(&deps)));
    let made = add_number(&ctx, db, &where_, &data, &deps).await?;
    let priced = priced_by(&deps);
    let mut usage = JsonObject::new();
    usage.insert("item".into(), json!(month_item(offer.number_type, Some(&offer.country), Some(&priced))));
    usage.insert("quantity".into(), json!(1));
    usage.insert("serviceLocation".into(), json!(offer.country));
    charge(&ctx, &format!("number-month:{}:{}", made.id, month_of(&deps)), usage, None)?;
    event(
        &ctx,
        "phone.number.bought",
        json!({ "numberId": made.id, "number": number, "serviceLocation": { "country": offer.country, "region": offer.region }, "subAccountId": place.sub_account_id }),
        Some(&made.id),
    );
    answer(db, &made, &deps).await
}

async fn loops_back(db: &Db, where_: &Where, own: &Obj, target: &str) -> Result<bool, Error> {
    let own_number = s(&own.data, "number").unwrap_or("");
    if target == own_number {
        return Ok(true);
    }
    let Some(other) = by_key(db, where_, NUMBER, target, false).await? else { return Ok(false) };
    let routing = other.data.get("routing");
    Ok(ROUTES.iter().filter_map(|key| routing.and_then(|r| r.get(*key))).flat_map(steps_of).any(|step| step.get("number").and_then(Value::as_str) == Some(own_number)))
}

const ROUTES: [&str; 3] = ["ring", "unanswered", "outsideHours"];

fn spread(base: Option<&Value>, over: &Value) -> JsonObject {
    let mut out = match base {
        Some(Value::Object(map)) => map.clone(),
        _ => JsonObject::new(),
    };
    if let Value::Object(over) = over {
        for (k, v) in over {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    let id = text(&input, "id").unwrap_or_default();
    let obj = number_of(db, &where_, &id, true, true).await?;
    let own_number = s(&obj.data, "number").unwrap_or("").to_owned();
    let mut next = obj.data.clone();
    if let Some(name) = input.get("name") {
        next.insert("name".into(), name.clone());
    }
    if let Some(given) = input.get("routing") {
        let mut routing = spread(obj.data.get("routing"), given);
        for key in ROUTES {
            let Some(target) = given.get(key).filter(|t| !t.is_null()) else { continue };
            let path = format!("routing.{key}");
            let target = check_answering(&ctx, db, &place, &where_, target, &path).await?;
            let steps = steps_of(&target);
            for (i, step) in steps.iter().enumerate() {
                if let Some(number) = step.get("number").and_then(Value::as_str)
                    && loops_back(db, &where_, &obj, number).await?
                {
                    let at = if i + 1 < steps.len() { format!("{path}.first.{i}.number") } else { format!("{path}.number") };
                    return Err(invalid(&at, format!("Sending calls to {number} would loop back to {own_number}.")).into());
                }
            }
            routing.insert(key.into(), target);
        }
        next.insert("routing".into(), Value::Object(routing));
        if obj.data.get("forwarding").is_some_and(|f| !f.is_null()) {
            next.insert("forwarding".into(), Value::Null);
        }
    }
    if let Some(given) = input.get("recording") {
        let before = obj.data.get("recording").cloned().unwrap_or(Value::Null);
        let before = Value::Object(spread(Some(&json!({ "noticeWords": notice_kept(&before) })), &before));
        let recording = spread(Some(&before), given);
        next.insert("recording".into(), Value::Object(recording));
    }
    if same(&Value::Object(next.clone()), &Value::Object(obj.data.clone())) {
        ctx.activity.keep();
        return answer(db, &obj, &deps).await;
    }
    let saved = save(&ctx, db, &obj, &next, SaveOptions::default()).await?;
    answer(db, &saved, &deps).await
}

async fn release(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let id = text(&input, "id").unwrap_or_default();
    let obj = number_of(db, &where_, &id, true, false).await?;
    let status = s(&obj.data, "status").unwrap_or("");
    if status == "released" {
        return kept_answer(&ctx, answer(db, &obj, &deps).await?);
    }
    if status != "active" {
        return Err(invalid("id", format!("{} is {status}, so it cannot be released.", s(&obj.data, "name").unwrap_or(""))).into());
    }
    release_at_carrier(&ctx, &deps, std::slice::from_ref(&obj)).await?;
    let now = number_of(db, &where_, &id, true, false).await?;
    if s(&now.data, "status") == Some("released") {
        return kept_answer(&ctx, answer(db, &now, &deps).await?);
    }
    let saved = release_number(&ctx, db, &now, &deps, false).await?;
    let resolved = [vec![fee_owed_key("number", &obj.id)], texting_keys(&obj.id)].concat();
    event(&ctx, "phone.number.released", json!({ "numberId": obj.id, "number": obj.data.get("number"), "attentionResolved": resolved }), Some(&obj.id));
    answer(db, &saved, &deps).await
}

const GIVING_UP: Duration = Duration::from_secs(5);

async fn give_up(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let carrier = deps.carrier.clone();
    let account = [Param::from(ctx.tenant.account_id.as_str())];
    let held = platform()?
        .database
        .system(|db| async move {
            db.query("SELECT 1 FROM accounts WHERE id = $1 AND closed_at <= clock_timestamp() - interval '30 days' FOR SHARE", &account).await?;
            db.query(
                "SELECT 1 FROM sub_accounts WHERE account_id = $1 AND deleted_at <= clock_timestamp() - tenancy.trash_time() AND purged_at IS NULL FOR SHARE",
                &account,
            )
            .await?;
            let rows = db
                .query(
                    &format!(
                        "SELECT {COLUMNS} FROM phone.objects
                          WHERE account_id = $1 AND kind IN ('number', 'campaign', 'port') AND deleted_at IS NULL AND sub_account_id IS NOT NULL
                            AND (EXISTS (SELECT 1 FROM accounts WHERE id = $1 AND closed_at <= clock_timestamp() - interval '30 days')
                              OR sub_account_id IN (SELECT id FROM sub_accounts WHERE account_id = $1 AND deleted_at <= clock_timestamp() - tenancy.trash_time() AND purged_at IS NULL))
                          ORDER BY random()"
                    ),
                    &account,
                )
                .await?;
            let mut held: Vec<(Obj, String, Option<(ReviewKind, String)>)> = Vec::new();
            for found in rows.iter().map(to_obj) {
                if found.kind == NUMBER {
                    if number_billed(Some(&found)) {
                        let reference = found.str("carrierRef").unwrap_or("").to_owned();
                        held.push((found, reference, None));
                    }
                    continue;
                }
                let (kind, open) = match found.kind.as_str() {
                    "port" => (ReviewKind::Port, matches!(found.str("status"), Some("submitted" | "in-progress"))),
                    _ => (ReviewKind::A2pCampaign, FILED.contains(&campaign_status(&found.data).as_str())),
                };
                if open
                    && let Some(reference) = found.str("ref").map(str::to_owned)
                    && deps.carrier.offers("withdraw")
                    && let Some(account) = carrier_account_of(&db, &found.where_(), &deps).await?
                {
                    held.push((found, reference, Some((kind, account))));
                }
            }
            Ok(held)
        })
        .await?;
    let count = held.len();
    let due: Vec<String> = held.iter().map(|(obj, reference, _)| format!("{} {reference}", obj.kind)).collect();
    if due.is_empty() || !may_erase(Pass::Now, CLOSED_NUMBERS, json!({ "account": ctx.tenant.account_id, "atCarrier": due })) {
        return kept_answer(&ctx, json!({ "held": count, "waiting": [], "refusal": null }));
    }
    let (waiting, refusal): (BTreeSet<String>, Option<String>) = outside_carrier(&ctx, move || async move {
        let started = Instant::now();
        let mut waiting = BTreeSet::new();
        let mut refusal = None;
        for (obj, reference, review) in held {
            let place = obj.sub_account_id.unwrap_or_default();
            if started.elapsed() > GIVING_UP {
                waiting.insert(place);
                continue;
            }
            let refused = match review {
                None => carrier.release(&reference).await.err().map(|error| error.to_string()),
                Some((kind, account)) => match carrier.withdraw(kind, &reference, &OnAccount { account }).await {
                    Some(Ok(Done::Not(not))) => Some(not.reason),
                    Some(Err(error)) => Some(error.to_string()),
                    _ => None,
                },
            };
            if let Some(reason) = refused {
                refusal.get_or_insert(format!("{} {} of Sub-account {place}: {reason}", obj.kind, obj.id));
                waiting.insert(place);
            }
        }
        Ok((waiting, refusal))
    })
    .await?;
    kept_answer(&ctx, json!({ "held": count, "waiting": waiting, "refusal": refusal }))
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let id = text(&input, "id").unwrap_or_default();
    let obj = number_of(db, &where_, &id, true, false).await?;
    let name = s(&obj.data, "name").unwrap_or("").to_owned();
    let status = s(&obj.data, "status").unwrap_or("");
    if status == "active" {
        return kept_answer(&ctx, answer(db, &obj, &deps).await?);
    }
    if status != "released" {
        return Err(invalid("id", format!("{name} is not released.")).into());
    }
    if gone(&obj.data, deps.now()) {
        let message = if s(&obj.data, "releasedFor") == Some("unpaid") {
            format!(
                "{name} was released more than {RECOVER_DAYS} days ago, so it can no longer be restored. Buy a new number instead."
            )
        } else {
            format!("{name} was released more than {RELEASE_DAYS} days ago, so it has gone back to the carrier.")
        };
        return Err(invalid("id", message).into());
    }
    let priced = priced_by(&deps);
    let item = month_item_word(s(&obj.data, "type").unwrap_or("local"), s(&obj.data, "country"), Some(&priced));
    let own = on_own_carrier(&obj.data);
    let held = if own { None } else { ctx.services.reserve(ReserveRequest { item: item.clone(), units: 1.0, sub_account_id: None, hold_days: None }).await? };
    if let Some(HeldReservation::Refused { reason, message, .. }) = &held {
        return Err(ToolError::wallet_refused(reason, format!("{name} is bought back from the carrier with a month charged at once, and {message}")).into());
    }
    let reference = s(&obj.data, "carrierRef").unwrap_or("").to_owned();
    let bundle_ref = bundle_ref_of(db, &where_, obj.data.get("bundleId")).await?;
    if !own {
        let carrier = deps.carrier.clone();
        let restored: bool = outside_carrier(&ctx, move || async move { carrier.restore(&reference, Some(&RestoreOptions { bundle_ref })).await }).await?;
        if !restored {
            return Err(invalid("id", "The carrier no longer holds this number for us.").into());
        }
    }
    let now = number_of(db, &where_, &id, true, false).await?;
    if s(&now.data, "status") == Some("active") {
        return kept_answer(&ctx, answer(db, &now, &deps).await?);
    }
    number_service(db, &obj.id, true).await?;
    let now_own = on_own_carrier(&now.data);
    let mut data = if now_own { now.data.clone() } else { reset_carrier_state(&now.data) };
    data.insert("status".into(), json!("active"));
    data.insert("releasedAt".into(), Value::Null);
    data.shift_remove("releasedFor");
    let months_from = now_iso(&deps);
    if !now_own {
        data.insert("monthsFrom".into(), json!(months_from));
    }
    let taken_number = s(&obj.data, "number").unwrap_or("").to_owned();
    let saved = save(
        &ctx,
        db,
        &now,
        &data,
        SaveOptions { taken: Some(Box::new(move || invalid("id", format!("{taken_number} has been bought again since it was released, so this release cannot be restored.")))), ..SaveOptions::default() },
    )
    .await?;
    if let Some(HeldReservation::Reserved { id: hold_id, .. }) = &held {
        let mut usage = JsonObject::new();
        usage.insert("item".into(), json!(item));
        usage.insert("quantity".into(), json!(1));
        usage.insert("reservationId".into(), json!(hold_id));
        usage.insert("serviceLocation".into(), obj.data.get("country").cloned().unwrap_or(Value::Null));
        charge(&ctx, &bought_key(&obj.id, &months_from), usage, None)?;
    }
    connect_channel(&ctx, &saved, None).await?;
    event(&ctx, "phone.number.restored", json!({ "numberId": obj.id, "number": obj.data.get("number"), "attentionResolved": fee_released_key(&obj.id) }), Some(&obj.id));
    answer(db, &saved, &deps).await
}

enum Movable {
    Move(Obj, String),
    Kept(Obj),
}

async fn movable(db: &Db, account_id: &str, id: &str, to: &str) -> Result<Movable, Error> {
    let reached = reach_number(db, account_id, id).await?;
    let Some(reached) = reached.filter(|r| r.deleted_at.is_none() && r.sub_account_id.is_some() && !is_whats_app(&r.data)) else { return Err(not_found().into()) };
    let from = reached.sub_account_id.clone().unwrap_or_default();
    let obj = number_of(db, &Where::new(account_id, Some(from.clone())), id, true, false).await?;
    if to == from {
        return Ok(Movable::Kept(obj));
    }
    if on_own_carrier(&obj.data) {
        return Err(invalid("id", format!("{} is on its Sub-account's own carrier account, so it stays in that Sub-account.", s(&obj.data, "name").unwrap_or(""))).into());
    }
    let reach = db.query("SELECT phone.reaches($1) AS ok", madops_base::params![to]).await?;
    if reach.first().and_then(|r| r.bool("ok")) != Some(true) {
        return Err(not_found().into());
    }
    not_in_trash(db, &from, to).await?;
    let number = s(&obj.data, "number").unwrap_or("");
    let there = db.query("SELECT 1 FROM phone.objects WHERE account_id = tenancy.account_id() AND sub_account_id = $1 AND kind = 'number' AND key = $2 AND deleted_at IS NULL", madops_base::params![to, obj.key.as_deref().unwrap_or("")]).await?;
    if !there.is_empty() {
        return Err(invalid("toSubAccountId", format!("That Sub-account already has {number}.")).into());
    }
    let groups = db.query("SELECT phone.carrier_group($1) AS from, phone.carrier_group($2) AS to", madops_base::params![from.as_str(), to]).await?;
    let from_group = groups.first().and_then(|r| r.str("from"));
    let to_group = groups.first().and_then(|r| r.str("to"));
    if let (Some(a), Some(b)) = (&from_group, &to_group)
        && a != b
    {
        return Err(invalid("toSubAccountId", "That Sub-account is registered with the other carrier group, and the carrier cannot move numbers between groups.").into());
    }
    Ok(Movable::Move(obj, from))
}

#[derive(Serialize, Deserialize)]
struct Carried {
    ok: bool,
    reason: Option<String>,
    next: Option<String>,
}

async fn move_said(input: Value, ctx: Ctx) -> Result<Option<String>, Error> {
    let db = db_of(&ctx)?;
    let (id, to) = (text(&input, "id").unwrap_or_default(), text(&input, "toSubAccountId").unwrap_or_default());
    let Some(number) = reach_number(db, &ctx.tenant.account_id, &id).await?.filter(|n| n.deleted_at.is_none()) else { return Ok(None) };
    let from = number.sub_account_id.clone().unwrap_or_default();
    let found = db.query("SELECT id::text AS id, name FROM sub_accounts WHERE account_id = tenancy.account_id() AND id::text IN ($1, $2) AND id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])", madops_base::params![from.as_str(), to.as_str()]).await?;
    let named = |id: &str| found.iter().find(|r| r.string("id") == id).map(|r| quote(&r.string("name")));
    let Some(target) = named(&to) else { return Ok(None) };
    let left = named(&from).filter(|_| from != to).map_or_else(String::new, |from| format!(" from {from}"));
    Ok(Some(format!("Move {}{left} to {target}", quote(s(&number.data, "name").or(number.key.as_deref()).unwrap_or("a number")))))
}

async fn move_number_tool(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let id = text(&input, "id").unwrap_or_default();
    let to = text(&input, "toSubAccountId").unwrap_or_default();
    let (first, from) = match movable(db, &account_id, &id, &to).await? {
        Movable::Kept(obj) => return kept_answer(&ctx, answer(db, &obj, &deps).await?),
        Movable::Move(obj, from) => (obj, from),
    };
    let transfer = transfer_of(&first);
    let transferring = transfer.is_some();
    let moved_at = now_iso(&deps);
    let moved_at_inner = moved_at.clone();
    let known = db.query("SELECT phone.carrier_account($1, $2) AS account", madops_base::params![to.as_str(), deps.carrier.provider()]).await?.first().and_then(|r| r.str("account"));
    let reference = s(&first.data, "carrierRef").unwrap_or("").to_owned();
    let carrier = deps.carrier.clone();
    let database = deps.platform.database.clone();
    let now = ctx.now();
    let version = first.version;
    let (to_sub, from_sub, account) = (to.clone(), from.clone(), account_id.clone());
    let carried: Carried = outside(&ctx, Some(carrier_again()), move |tools| async move {
        let account_ref = match known {
            Some(account_ref) => account_ref,
            None => {
                let opened = tools
                    .call_with(CARRIER_OPEN, json!({ "besideSubAccountId": from_sub }), NestedCallOptions { sub_account_id: Some(to_sub.clone()), ..NestedCallOptions::default() })
                    .await?;
                match opened {
                    CallResult::Ok { data, .. } => data.get("account").and_then(Value::as_str).unwrap_or("").to_owned(),
                    CallResult::Err(error) => {
                        if error.code != ErrorCode::Forbidden && error.code != ErrorCode::NotFound {
                            return Err(error.into());
                        }
                        return Ok(Carried {
                            ok: false,
                            reason: Some("That Sub-account has no carrier account yet, so the carrier has nowhere to move the number. Buy its first number there, then move this one.".to_owned()),
                            next: Some("Someone who may change phone settings in that Sub-account can open its carrier account (phone.carrier-accounts.open) or buy its first number there; then move this one.".to_owned()),
                        });
                    }
                }
            }
        };
        let moved = carrier.move_to(&reference, &account_ref).await?;
        if let Done::Not(not) = moved {
            return Ok(Carried { ok: false, reason: Some(format!("The carrier could not move the number: {}", not.reason)), next: None });
        }
        if let Some(transfer) = transfer {
            let tenant = TenantContext::new(account, Some(to_sub), DUE_EVENTS.clone(), 1);
            database.with_tenant(&tenant, &TxOptions::default(), move |tx| async move { plan_transfer(now, &tx, &transfer, &moved_at_inner, version).await }).await?;
        }
        Ok(Carried { ok: true, reason: None, next: None })
    })
    .await?;
    if !carried.ok {
        let reason = carried.reason.unwrap_or_default();
        let mut error = ToolError::invalid(reason.clone()).with_field("toSubAccountId", reason);
        if let Some(next) = carried.next {
            error = error.with_next(next);
        }
        return Err(error.into());
    }
    let db = db_of(&ctx)?;
    let (obj, from) = match movable(db, &account_id, &id, &to).await? {
        Movable::Kept(obj) => return kept_answer(&ctx, answer(db, &obj, &deps).await?),
        Movable::Move(obj, from) => (obj, from),
    };
    let mut next = reset_carrier_state(&obj.data);
    next.insert("userIds".into(), json!([]));
    next.insert("default".into(), json!(false));
    if transferring {
        next.insert("monthsFrom".into(), json!(moved_at));
    }
    let number = s(&obj.data, "number").unwrap_or("").to_owned();
    let version = match move_number(db, &obj.id, &to, &Value::Object(next.clone())).await {
        Ok(version) => version,
        Err(error) if error.pg_code() == Some("23505") => return Err(invalid("toSubAccountId", format!("That Sub-account already has {number}.")).into()),
        Err(error) => return Err(error),
    };
    let Some(version) = version else { return Err(not_found().into()) };
    let snapshot_at = |sub: &str, data: &JsonObject| -> JsonObject {
        let mut out = JsonObject::new();
        out.insert("subAccountId".into(), json!(sub));
        out.insert("key".into(), json!(obj.key));
        out.insert("deletedAt".into(), Value::Null);
        out.insert("data".into(), Value::Object(data.clone()));
        out
    };
    let mut line = ChangeLine::new(line_kind(NUMBER), obj.id.clone(), Some(snapshot_at(&from, &obj.data)), Some(snapshot_at(&to, &next)), Some(obj.version), version);
    line.sub_account = LinePlace::of(Some(from.clone()));
    ctx.activity.change(line);
    let moved = Obj { sub_account_id: Some(to.clone()), data: next, version, ..obj.clone() };
    hand_over(&ctx, &moved, &from).await?;
    event(&ctx, "phone.number.moved", json!({ "numberId": obj.id, "number": obj.data.get("number"), "from": from, "to": to }), Some(&obj.id));
    answer(db, &moved, &deps).await
}

async fn open_account(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let Some(sub_account_id) = where_.sub_account_id.clone() else { return Err(Error::other("a carrier account belongs to a Sub-account")) };
    if let Some(known) = carrier_account_of(db, &where_, &deps).await? {
        return kept_answer(&ctx, json!({ "account": known }));
    }
    let beside = match text(&input, "besideSubAccountId") {
        None => None,
        Some(beside) => db.query("SELECT phone.carrier_account($1, $2) AS account", madops_base::params![beside.as_str(), deps.carrier.provider()]).await?.first().and_then(|r| r.str("account")),
    };
    let carrier = deps.carrier.clone();
    let opened: OpenedAccount = outside_carrier(&ctx, move || async move { carrier.open_account(&sub_account_id, Some(&OpenAccountOptions { group: None, beside })).await }).await?;
    let account = keep_carrier_account(&ctx, db, &where_, &deps, &opened, None).await?;
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    Ok(json!({ "account": account }))
}

async fn assign(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    let id = text(&input, "id").unwrap_or_default();
    let obj = number_of(db, &where_, &id, true, true).await?;
    let mut next = obj.data.clone();
    if let Some(user_ids) = input.get("userIds").and_then(Value::as_array) {
        let mut unique: Vec<Value> = Vec::new();
        for (i, user_id) in user_ids.iter().enumerate() {
            require_staff(db, &place, user_id.as_str().unwrap_or(""), &format!("userIds.{i}")).await?;
        }
        for user_id in user_ids {
            if !unique.contains(user_id) {
                unique.push(user_id.clone());
            }
        }
        next.insert("userIds".into(), Value::Array(unique));
    }
    let default = input.get("default").and_then(Value::as_bool);
    if let Some(default) = default {
        next.insert("default".into(), json!(default));
    }
    if same(&Value::Object(next.clone()), &Value::Object(obj.data.clone())) {
        ctx.activity.keep();
        return answer(db, &obj, &deps).await;
    }
    if default == Some(true) {
        for other in numbers_of(db, &where_, None).await? {
            if other.id != obj.id && other.bool("default") {
                let locked = number_of(db, &where_, &other.id, true, false).await?;
                let mut off = other.data.clone();
                off.insert("default".into(), json!(false));
                save(&ctx, db, &locked, &off, SaveOptions::default()).await?;
            }
        }
    }
    let saved = save(&ctx, db, &obj, &next, SaveOptions::default()).await?;
    answer(db, &saved, &deps).await
}

async fn display_name(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let id = text(&input, "id").unwrap_or_default();
    let name = text(&input, "name").unwrap_or_default();
    let obj = number_of(db, &where_, &id, true, false).await?;
    our_carrier_only(&obj, "its business name on calls")?;
    let shown = obj.data.get("displayName").filter(|v| !v.is_null());
    if shown.and_then(|d| d.get("name")).and_then(Value::as_str) == Some(name.as_str()) && shown.and_then(|d| d.get("status")).and_then(Value::as_str) != Some("rejected") {
        ctx.activity.keep();
        return answer(db, &obj, &deps).await;
    }
    let carrier = deps.carrier.clone();
    let number = s(&obj.data, "number").unwrap_or("").to_owned();
    let number_id = obj.id.clone();
    let asked_name = name.clone();
    let review = from_carrier_account(
        &ctx,
        &deps,
        move |account| async move {
            let mut details = Map::new();
            details.insert("name".into(), json!(asked_name));
            details.insert("number".into(), json!(number));
            let answer = carrier.submit(ReviewKind::DisplayName, &number, &details, Some(&SubmitOptions { account: Some(account), id: Some(number_id) })).await?;
            serde_json::to_value(answer).map_err(|e| Error::other(e.to_string()))
        },
        None,
    )
    .await?;
    let status = match review.get("status").and_then(Value::as_str) {
        Some("approved") => "approved",
        Some("rejected") => "rejected",
        _ => "pending",
    };
    let now = number_of(db, &where_, &id, true, false).await?;
    let mut data = now.data.clone();
    data.insert("displayName".into(), json!({ "name": name, "status": status, "ref": review.get("ref").cloned().unwrap_or(Value::Null) }));
    let saved = save(&ctx, db, &now, &data, SaveOptions::default()).await?;
    answer(db, &saved, &deps).await
}

async fn emergency(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let id = text(&input, "id").unwrap_or_default();
    let address = input.get("address").cloned().unwrap_or(Value::Null);
    let obj = number_of(db, &where_, &id, true, false).await?;
    our_carrier_only(&obj, "its emergency address")?;
    if !has_ability(&obj.data, "voice") {
        return Err(invalid("id", format!("{} has no voice, so it needs no emergency address.", s(&obj.data, "name").unwrap_or(""))).into());
    }
    let current = obj.data.get("emergencyAddress").filter(|v| !v.is_null());
    if current.and_then(|e| e.get("status")).and_then(Value::as_str) == Some("approved") && same(current.and_then(|e| e.get("address")).unwrap_or(&Value::Null), &address) {
        ctx.activity.keep();
        return answer(db, &obj, &deps).await;
    }
    let reference = s(&obj.data, "carrierRef").unwrap_or("").to_owned();
    let carrier = deps.carrier.clone();
    let filed = address.clone();
    let saved: Done<Nothing> = outside_carrier(&ctx, move || async move { carrier.emergency_address(&reference, &filed).await }).await?;
    if let Done::Not(refused) = saved {
        return Err(invalid("address", refused.reason).into());
    }
    let now = number_of(db, &where_, &id, true, false).await?;
    let mut data = now.data.clone();
    data.insert("emergencyAddress".into(), json!({ "address": address, "status": "pending", "rejectionReason": null }));
    let saved = save(&ctx, db, &now, &data, SaveOptions::default()).await?;
    if lacks_emergency_address(&now.data) {
        emergency_attention(&ctx, db, &where_).await?;
    }
    answer(db, &saved, &deps).await
}

pub async fn link_campaign(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let id = text(&input, "id").unwrap_or_default();
    let campaign_id = text(&input, "campaignId").unwrap_or_default();
    let obj = number_of(db, &where_, &id, true, false).await?;
    let Some(campaign) = load(db, &where_, "campaign", &campaign_id, LoadOptions::default()).await? else { return Err(not_found().into()) };
    let status = campaign_status(&campaign.data);
    if status != "approved" {
        return Err(invalid(
            "campaignId",
            if status == "suspended" { "The carriers suspended that campaign, so numbers cannot join it." } else { "That campaign is not approved yet, so numbers cannot join it." },
        )
        .into());
    }
    let name = s(&obj.data, "name").unwrap_or("").to_owned();
    if !has_ability(&obj.data, "sms") {
        return Err(invalid("id", format!("{name} cannot text, so it needs no campaign.")).into());
    }
    let registration_of = |data: &JsonObject| data.get("registration").filter(|v| !v.is_null()).cloned();
    let was = registration_of(&obj.data);
    let failed_here = was.as_ref().is_some_and(|r| r.get("campaignId").and_then(Value::as_str) == Some(campaign.id.as_str()) && r.get("status").and_then(Value::as_str) == Some("failed"));
    if s(&obj.data, "campaignId") == Some(campaign.id.as_str()) && !failed_here {
        ctx.activity.keep();
        return answer(db, &obj, &deps).await;
    }
    let brand = load(db, &where_, "brand", s(&campaign.data, "brandId").unwrap_or(""), LoadOptions { trash: true, lock: false }).await?;
    let most = numbers_allowed(brand.as_ref().and_then(|b| s(&b.data, "type")).unwrap_or("standard"));
    let in_it = numbers_of(db, &where_, None).await?.iter().filter(|n| s(&n.data, "campaignId") == Some(campaign.id.as_str()) && n.id != obj.id).count() as i64;
    if let Some(most) = most
        && in_it >= most
    {
        return Err(invalid(
            "campaignId",
            if most == 1 { "That campaign takes one number, and it has one: take that number out of it first, or register another campaign.".to_owned() } else { format!("That campaign takes {most} numbers, and it has {in_it}.") },
        )
        .into());
    }
    let campaign_ref = s(&campaign.data, "ref").map(str::to_owned);
    let number_ref = s(&obj.data, "carrierRef").unwrap_or("").to_owned();
    let mut registered = true;
    if deps.carrier.offers("joinCampaign")
        && let Some(campaign_ref) = campaign_ref
        && !on_own_carrier(&obj.data)
    {
        let carrier = deps.carrier.clone();
        let joined: Done<CampaignJoined> = outside_carrier(&ctx, move || async move {
            match carrier.join_campaign(&number_ref, &campaign_ref).await {
                Some(joined) => joined,
                None => Err(Error::other("joinCampaign is not offered")),
            }
        })
        .await?;
        match joined {
            Done::Ok(joined) => registered = joined.registered != Some(false),
            Done::Not(refused) => return Err(invalid("campaignId", format!("The carrier could not add {name} to the campaign. {}", refused.reason)).into()),
        }
    }
    let now = number_of(db, &where_, &id, true, false).await?;
    let early = registration_of(&now.data).filter(|r| r.get("campaignId").and_then(Value::as_str) == Some(campaign.id.as_str()) && r.get("status").and_then(Value::as_str) == Some("registered"));
    let mut registration = JsonObject::new();
    registration.insert("campaignId".into(), json!(campaign.id));
    registration.insert("status".into(), json!(if registered || early.is_some() { "registered" } else { "pending" }));
    registration.insert("reason".into(), Value::Null);
    if let Some(at) = early.as_ref().and_then(|e| e.get("at")).filter(|v| !v.is_null()) {
        registration.insert("at".into(), at.clone());
    } else {
        registration.insert("since".into(), json!(ctx.now()));
    }
    let mut data = now.data.clone();
    data.insert("campaignId".into(), json!(campaign.id));
    data.insert("registration".into(), Value::Object(registration));
    let saved = save(&ctx, db, &now, &data, SaveOptions::default()).await?;
    let mut resolved = vec![format!("number-not-in-campaign:phone-number:{}", obj.id), format!("brand-cannot-text:phone-number:{}", obj.id)];
    let ended = list(db, &where_, "campaign", false).await?.into_iter().filter(|c| campaign_status(&c.data) == "expired");
    resolved.extend(ended.map(|c| format!("a2p-campaign-ended:campaign:{}", c.id)));
    event(
        &ctx,
        "phone.number.campaign-linked",
        json!({ "numberId": obj.id, "campaignId": campaign.id, "registered": registered, "attentionResolved": resolved }),
        Some(&obj.id),
    );
    if failed_here {
        event(&ctx, "phone.number.registration-retried", json!({ "numberId": obj.id, "attentionResolved": format!("number-registration-failed:phone-number:{}", obj.id) }), Some(&obj.id));
    }
    answer(db, &saved, &deps).await
}

async fn port_out_pin(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let id = text(&input, "id").unwrap_or_default();
    let obj = number_of(db, &where_, &id, false, false).await?;
    our_carrier_only(&obj, "its port-out PIN")?;
    let reference = s(&obj.data, "carrierRef").unwrap_or("").to_owned();
    let carrier = deps.carrier.clone();
    let pin: OrRefused<String> = outside_carrier(&ctx, move || async move { carrier.port_out_pin(&reference).await }).await?;
    match pin {
        OrRefused::Given(pin) => Ok(json!({ "id": obj.id, "pin": pin })),
        OrRefused::Refused(refused) => Err(invalid("id", refused.reason).into()),
    }
}

fn buy_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let guide = guide_with(price);
    let number = input.get("number").and_then(Value::as_str).unwrap_or("");
    CostEstimate { amount_micros: price_of(guide.as_ref(), number), currency: "USD".into(), description: format!("The first month of {number}") }
}

fn buy_reserve(input: &Value) -> Option<ReserveRequest> {
    let guide = guide_with(None);
    let priced = |item: &str| guided_at(guide.as_ref(), item, 1.0).is_some();
    let number = input.get("number").and_then(Value::as_str).unwrap_or("");
    Some(ReserveRequest { item: month_item(number_type_of(number), plan_country(number).as_deref(), Some(&priced)), units: 1.0, sub_account_id: None, hold_days: None })
}

fn restore_estimate(_input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let guide = guide_with(price);
    let amount = guided_at(guide.as_ref(), &month_item(NumberType::Local, None, None), 1.0).unwrap_or_else(|| month_price(NumberType::Local));
    CostEstimate { amount_micros: amount, currency: "USD".into(), description: "A month of the number bought back".into() }
}

fn id_only() -> Schema {
    z::object([("id", schemas::id())])
}

pub fn tools() -> Vec<Tool> {
    vec![
        phone_tool(Tool {
            name: "phone-numbers.list",
            title: "List phone numbers",
            description: "The Sub-account's numbers, oldest first, each with who answers its calls (routing), recording, emergency address, A2P campaign, default Users and what still uses it. Released numbers show with includeReleased, until they go back to the carrier; the numbers of WhatsApp accounts, whose calls are routed the same way, with includeWhatsApp.",
            input: z::object([("includeReleased", z::query_boolean().optional()), ("includeWhatsApp", z::query_boolean().optional()), ("number", schemas::phone_number().optional().describe("Only this E.164 number."))]),
            output: z::object([("numbers", z::array(number_record_out().extend([("voiceMode", z::literal("telnyx-call-control").optional())])))]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            examples: vec![json!({}), json!({ "includeReleased": true })],
            handler: handler(list_numbers),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-numbers.places",
            title: "List places to search numbers in",
            description: "The places phone-numbers.search takes for a country and type, so none is guessed: for US and Canadian numbers, the area codes in service (NANPA) with their cities and state or province, or for toll-free numbers the toll-free prefixes (800, 833...), given as areaCode; elsewhere, the towns and cities the carrier offers local numbers in now, given as locality. searchBy says which; mobile numbers, and toll-free numbers outside the US and Canada, have no place (searchBy null).",
            input: z::object([("country", schemas::country_code()), ("type", schemas::number_type().optional())]),
            output: z::object([
                ("searchBy", z::enumeration(&["areaCode", "locality"]).nullable()),
                ("places", z::array(z::object([("value", z::string()), ("name", z::string())]))),
            ]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: SETTINGS,
            examples: vec![json!({ "country": "US" }), json!({ "country": "GB", "type": "local" }), json!({ "country": "GB", "type": "mobile" })],
            handler: handler(places_of),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-numbers.search",
            title: "Search numbers to buy",
            description: "Numbers the carrier offers, by country, type (local, mobile or toll-free), place (a US or Canadian areaCode, or a locality elsewhere, each from phone-numbers.places; mobile and toll-free numbers take none), digits it contains and abilities (SMS, MMS, voice), each with its monthly price and town.",
            input: z::object([
                ("country", schemas::country_code()),
                ("areaCode", z::string().optional()),
                ("locality", z::string().optional()),
                ("contains", z::string().optional()),
                ("type", schemas::number_type().optional()),
                (
                    "abilities",
                    z::preprocess(
                        |v: Option<Value>, _| match v {
                            None => None,
                            Some(Value::Array(a)) => Some(Value::Array(a)),
                            Some(other) => Some(Value::Array(vec![other])),
                        },
                        z::array(schemas::ability()),
                    )
                    .optional(),
                ),
                ("limit", z::coerce_number().int().min(1).max(100).optional()),
            ]),
            output: z::object([(
                "numbers",
                z::array(z::object([
                    ("number", schemas::phone_number()),
                    ("country", schemas::country_code()),
                    ("type", schemas::number_type()),
                    ("abilities", z::array(schemas::ability())),
                    ("region", z::string().nullable()),
                    ("locality", z::string().nullable()),
                    ("monthlyPrice", z::object([("amountMicros", z::number().int()), ("currency", z::string())]).nullable()),
                ])),
            )]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: SETTINGS,
            examples: vec![
                json!({ "country": "US", "areaCode": "202", "abilities": ["sms", "voice"] }),
                json!({ "country": "US", "type": "toll-free" }),
                json!({ "country": "GB", "type": "local", "locality": "London" }),
                json!({ "country": "US", "contains": "2024" }),
            ],
            handler: handler(search),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-numbers.buy",
            title: "Buy a number",
            description: "Buys a number the carrier offers. It becomes a Channel account at once, and its first month is charged to the Wallet. A voice number calls at once; its emergency address, for calls to emergency services, is saved with the carrier now or later. A country with registration rules needs the Sending business's approved regulatory bundle first.",
            input: z::object([
                ("number", schemas::phone_number()),
                ("name", z::string().trim().min(1).optional()),
                ("emergencyAddress", schemas::postal_address().optional()),
                ("bundleId", schemas::id().optional()),
            ]),
            output: number_record_out(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Compensatable,
            permission: SETTINGS,
            includes: vec![CONNECT_NUMBER],
            spends: Some(Spends { estimate: Arc::new(buy_estimate), reserve: Some(Arc::new(buy_reserve)), when_refused: None, named: None }),
            examples: vec![
                json!({ "number": "+18335550100", "name": "Toll-free line" }),
                json!({ "number": "+12025550123", "name": "Main line", "emergencyAddress": { "lines": ["1 Main Street"], "city": "Washington", "region": "DC", "postalCode": "20001", "country": "US" } }),
                json!({ "number": "+12025550124" }),
                json!({ "number": "+13125550125", "name": "Sales" }),
                json!({ "number": "+14155550126" }),
                json!({ "number": "+16465550127" }),
                json!({ "number": "+17185550128" }),
                json!({ "number": "+12125550129" }),
                json!({ "number": "+13105550130" }),
                json!({ "number": "+16175550131" }),
                json!({ "number": "+12065550132" }),
                json!({ "number": "+15125550133" }),
                json!({ "number": "+13035550134" }),
                json!({ "number": "+14045550135" }),
            ],
            handler: handler(buy),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-numbers.update",
            title: "Change a number",
            description: "A number's name, who answers its calls and its recording; a WhatsApp account's too, for its WhatsApp calls. `routing.ring` is \"Calls go to\", `routing.unanswered` \"If nobody answers\" and `routing.outsideHours` where calls go outside `routing.hours`. Each names a User, a group, a phone menu, another number, voicemail or a hang-up, and `first` lists who is tried before it: a Live AI agent, the caller's own person (the Contact's owner) or a phone menu. An AI agent answers the calls sent to it here and no others; its texts are set on the agent (live-ai-agents.channels.set). A number that would send its calls back here is refused. `recording.noticeWords` is what people hear as a recorded or transcribed call starts, in the business's own words; null, as it is by default, says nothing.",
            input: z::object([
                ("id", schemas::id()),
                ("name", z::string().trim().min(1).optional()),
                ("routing", schemas::routing(madops_base::shared::wall_clock::time_zone()).partial().optional()),
                ("recording", schemas::recording_settings().partial().optional()),
            ]),
            output: number_record_out(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![
                json!({ "id": EXAMPLE_ID, "name": "Front desk" }),
                json!({ "id": EXAMPLE_ID, "recording": { "record": true } }),
                json!({ "id": EXAMPLE_ID, "routing": { "unanswered": { "kind": "number", "number": "+12025550188" } } }),
                json!({ "id": EXAMPLE_ID, "routing": { "ring": { "kind": "users", "userIds": [EXAMPLE_ID], "mode": "all-at-once", "first": [{ "kind": "owner" }] }, "unanswered": { "kind": "voicemail", "first": [{ "kind": "agent", "agentId": EXAMPLE_ID }] } } }),
            ],
            includes: vec![AGENT_GET],
            handler: handler(update),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-numbers.release",
            title: "Release a number",
            description: "Stops a number's calls and texts at once and moves it to the trash for 30 days with its settings kept, so it can be restored; it leaves its A2P campaign, which a number restored is added to again. After 30 days it goes back to the carrier for good. A phone menu, pool or workflow that still uses it stops reaching it until it is restored.",
            input: id_only(),
            output: number_record_out(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            includes: vec![DISCONNECT_NUMBER],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(release),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-numbers.give-up",
            title: "Give up an Account's numbers for good",
            description: "For the platform's timers only: before the data of an Account closed for 30 days (accounts.close.final), or of its Sub-accounts 90 days in the trash (clients.trash.purge), is purged, gives the numbers bought or ported in here back to the carrier, calls off numbers still moving in and ends the A2P campaigns there, so none of it costs anything any more. Nothing else is touched, whoever asks: not a number that can still come back with its Account or Sub-account, nor one on a Sub-account's own carrier account, already released or moved to another carrier. It works for a few seconds a run; waiting names the Sub-accounts the carrier has not ended everything of, which the next run goes on with, and refusal says what the carrier would not end and why.",
            input: z::object([]),
            output: z::object([("held", z::number().int().nonnegative()), ("waiting", z::array(schemas::id())), ("refusal", z::string().nullable())]),
            scope: ToolScope::Account,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A number the carrier took back can go to somebody else."),
            principals: vec![PrincipalKind::System],
            permission: SETTINGS,
            examples: vec![json!({})],
            handler: handler(give_up),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-numbers.restore",
            title: "Restore a released number",
            description: "Brings back a number released in the last 30 days (10 for one released for unpaid carrier fees, as long as the carrier keeps it), with its routing unchanged. The carrier sells it to us again, so a new month of it is held in the Wallet first and charged, and its months count from today; it comes back out of its A2P campaign, which it must be added to again, with its toll-free verification and business name on calls to submit again, and its emergency address, which the release took off it at the carrier, is filed again once it is saved again.",
            input: id_only(),
            output: number_record_out(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            includes: vec![CONNECT_NUMBER],
            spends: Some(Spends { estimate: Arc::new(restore_estimate), reserve: None, when_refused: None, named: None }),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(restore),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-numbers.move",
            title: "Move a number to another Sub-account",
            description: "From the Account, as an agency moves numbers: moves a number to another Sub-account of the Account, when you reach both. It keeps its routing; its past conversations stay where they were. Its Channel account moves with it: the old Sub-account's is disconnected and one with the number's id connects in the new one. Its A2P campaign link, toll-free verification and business name on calls are removed and its emergency address is to be saved again, because the new Sub-account's carrier account files them for its own Sending business. The new Sub-account's carrier account is opened if it has none yet. A move to a Sub-account registered with the other carrier group is refused, and a number on a Sub-account's own carrier account stays there.",
            input: z::object([("id", schemas::id()), ("toSubAccountId", schemas::id())]),
            output: number_record_out(),
            scope: ToolScope::Account,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            undo: UndoRule::by_leaving(UNDO_TOOL, vec!["channel-account"]),
            includes: vec![CONNECT_NUMBER, DISCONNECT_NUMBER],
            calls: Some(Calls::Only(vec![CARRIER_OPEN])),
            examples: vec![json!({ "id": EXAMPLE_ID, "toSubAccountId": EXAMPLE_ID })],
            sentence: Some(Arc::new(|input, ctx| Box::pin(move_said(input, ctx)))),
            handler: handler(move_number_tool),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: CARRIER_OPEN,
            title: "Open the Sub-account's carrier account",
            description: "Opens the Sub-account's account at the phone carrier, where its numbers live, when it has none yet; one it has already stands. besideSubAccountId names another Sub-account you reach whose carrier account's group it takes, so the carrier can move numbers between them. The carrier keeps an account once opened, so this cannot be undone.",
            input: z::object([("besideSubAccountId", schemas::id().optional())]),
            output: z::object([("account", z::string())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            permission: SETTINGS,
            examples: vec![json!({}), json!({ "besideSubAccountId": EXAMPLE_ID })],
            handler: handler(open_account),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-numbers.assign",
            title: "Assign a number",
            description: "Who texts and calls from a number by default (each User must work in the Sub-account), and whether it is the Sub-account's default number.",
            input: z::object([("id", schemas::id()), ("userIds", z::array(schemas::id()).optional()), ("default", z::boolean().optional())]),
            output: number_record_out(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            examples: vec![json!({ "id": EXAMPLE_ID, "default": true }), json!({ "id": EXAMPLE_ID, "userIds": [] })],
            handler: handler(assign),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-numbers.display-name.set",
            title: "Show a business name on calls",
            description: "Registers the Sending business's name, up to 15 characters, to show on outbound calls from a number where carriers support it. It shows as pending until the carrier confirms it.",
            input: z::object([("id", schemas::id()), ("name", z::string().trim().min(1).max(15).message("A business name on calls is at most 15 characters."))]),
            output: number_record_out(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "Acme Plumbing" })],
            handler: handler(display_name),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-numbers.emergency-address.set",
            title: "Save a number's emergency address",
            description: "The address emergency services receive when this number calls them, saved with the carrier, which validates it.",
            input: z::object([("id", schemas::id()), ("address", schemas::postal_address())]),
            output: number_record_out(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            examples: vec![json!({ "id": EXAMPLE_ID, "address": { "lines": ["1 Main Street"], "city": "Washington", "region": "DC", "postalCode": "20001", "country": "US" } })],
            handler: handler(emergency),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-numbers.link-campaign",
            title: "Add a number to an A2P campaign",
            description: "Puts a number in an approved A2P campaign of the Sending business, so it may text US numbers once the carriers registered it there. A number is in one campaign at a time. A sole proprietor's campaign takes one number (a2p-campaigns.get maxNumbers); any other as many as the carrier lets it hold, and the carrier's refusal says when it is full.",
            input: z::object([("id", schemas::id()), ("campaignId", schemas::id())]),
            output: number_record_out(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("The carrier moved the number into the campaign: add it to the campaign it was in to move it back."),
            permission: SETTINGS,
            examples: vec![json!({ "id": EXAMPLE_ID, "campaignId": EXAMPLE_ID })],
            handler: handler(link_campaign),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-numbers.port-out-pin",
            title: "Read a number's port-out PIN",
            description: "The PIN another carrier asks for to port this number out. It lets the number leave, so an agent needs a person's approval.",
            input: id_only(),
            output: z::object([("id", schemas::id()), ("pin", z::string().min(4))]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            bearer: Some((vec!["pin"], RoleAction::ManageSettings)),
            permission: SETTINGS,
            sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(port_out_pin),
            ..Tool::default()
        }),
    ]
}

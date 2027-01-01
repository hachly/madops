// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::{CallResult, Ctx, NestedCallOptions};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::js::date_parse;
use madops_base::json::JsonObject;
use madops_base::kit::fix_page;
use madops_base::record::access::{require_staff, user_in_sub_account};
use madops_base::record::{Place, not_found};
use madops_base::shared::text_segments::text_country_of;
use madops_base::tenant::PrincipalKind;
use serde_json::{Value, json};

use crate::calls::notice_kept;
use crate::common::{Deps, call_tool, event, invalid, now_iso, number_at, platform, settings_right, shown_price};
use crate::store::{InsertOptions, LoadOptions, Obj, SaveOptions, Where, by_key, carrier_again, insert, list, load, number_service, save};
use madops_base::json::str_in as s;

pub const NUMBER: &str = "number";
const A_US_PHONE: &str = "+12025550100";
pub const RELEASE_DAYS: i64 = 30;
pub const RECOVER_DAYS: i64 = 10;

pub const EMERGENCY_ADDRESS_COUNTRIES: [&str; 3] = ["US", "CA", "GB"];
pub const DAY: i64 = 86_400_000;

pub fn default_recording() -> Value {
    json!({ "record": false, "transcribe": false, "notice": true, "noticeWords": null })
}

pub fn default_routing(user_id: Option<&str>) -> Value {
    json!({
        "ring": match user_id {
            None => json!({ "kind": "voicemail" }),
            Some(id) => json!({ "kind": "users", "userIds": [id], "mode": "all-at-once" }),
        },
        "ringSeconds": 20,
        "unanswered": { "kind": "voicemail" },
        "hours": null,
        "outsideHours": null,
    })
}

pub fn restore_days(data: &JsonObject) -> i64 {
    if s(data, "releasedFor") == Some("unpaid") { RECOVER_DAYS } else { RELEASE_DAYS }
}

pub fn gone(data: &JsonObject, now: i64) -> bool {
    if s(data, "status") != Some("released") {
        return false;
    }
    let Some(at) = s(data, "releasedAt") else { return false };
    match date_parse(at) {
        Some(ms) => (now - ms) as f64 > (restore_days(data) * DAY) as f64,
        None => false,
    }
}

pub fn can_call(data: &JsonObject, now: i64) -> bool {
    s(data, "status") == Some("active")
        && !gone(data, now)
        && data.get("abilities").and_then(Value::as_array).is_some_and(|a| a.iter().any(|v| v.as_str() == Some("voice")))
        && !s(data, "carrierRef").unwrap_or("").starts_with("sip:")
}

pub async fn calling_number(db: &Db, where_: &Where, id: &str, deps: &Deps, path: &str) -> Result<Obj, Error> {
    let chosen = number_of(db, where_, id, false, false).await?;
    let now = deps.now();
    if !can_call(&chosen.data, now) {
        let status = chosen.str("status").unwrap_or("").to_owned();
        let why = if status != "active" || gone(&chosen.data, now) {
            status
        } else if chosen.str("carrierRef").unwrap_or("").starts_with("sip:") {
            "on a SIP carrier, which only sends its calls in".to_owned()
        } else {
            "not a voice number".to_owned()
        };
        return Err(ToolError { setup: Some(true), ..invalid(path, format!("{} cannot place calls: it is {why}.", chosen.str("name").unwrap_or(""))) }.into());
    }
    Ok(chosen)
}

pub fn texting_keys(number_id: &str) -> Vec<String> {
    ["no-texting-route", "toll-free-unverified", "brand-cannot-text", "number-registration-failed", "number-registering", "number-not-in-campaign"]
        .iter()
        .map(|kind| format!("{kind}:phone-number:{number_id}"))
        .collect()
}

pub fn lacks_emergency_address(data: &JsonObject) -> bool {
    s(data, "status") == Some("active")
        && matches!(s(data, "source"), Some("bought" | "ported"))
        && !is_whats_app(data)
        && s(data, "country").is_some_and(|c| EMERGENCY_ADDRESS_COUNTRIES.contains(&c))
        && data.get("abilities").and_then(Value::as_array).is_some_and(|a| a.iter().any(|v| v.as_str() == Some("voice")))
        && !matches!(data.get("emergencyAddress").and_then(|e| e.get("status")).and_then(Value::as_str), Some("pending" | "approved"))
}

pub async fn emergency_attention(ctx: &Ctx, db: &Db, where_: &Where) -> Result<(), Error> {
    let key = "emergency-address-missing";
    let open: Vec<Obj> = list(db, where_, NUMBER, false).await?.into_iter().filter(|n| lacks_emergency_address(&n.data)).collect();
    let Some(first) = open.first() else {
        event(ctx, "phone.emergency.addresses", json!({ "attentionResolved": key }), None);
        return Ok(());
    };
    let name = s(&first.data, "name").unwrap_or("");
    let (title, whose) = match open.len() - 1 {
        0 => (format!("{name} has no confirmed emergency address"), "it".to_owned()),
        1 => (format!("{name} and 1 other number have no confirmed emergency address"), "them".to_owned()),
        more => (format!("{name} and {more} other numbers have no confirmed emergency address"), "them".to_owned()),
    };
    let attention = json!({
        "key": key,
        "kind": key,
        "title": title,
        "detail": format!("If someone calls 911 from {whose}, help may not find them"),
        "about": { "kind": "phone-number", "id": first.id },
        "fix": { "label": "Add the address", "tool": null, "input": null, "url": fix_page(where_.sub_account_id.as_deref(), "settings/phone-numbers") },
        "deadline": null,
        "right": settings_right(),
    });
    event(ctx, "phone.emergency.addresses", json!({ "numberIds": open.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), "attention": attention }), None);
    Ok(())
}

const NOTICE_LOST_MS: i64 = 14 * 86_400_000;

const SINCE_KEPT_MS: i64 = 1_798_761_600_000;

fn registering_since(registration: &Value) -> i64 {
    ["at", "since"].iter().filter_map(|key| registration.get(*key)?.as_f64()).map(|ms| ms as i64).max().unwrap_or(SINCE_KEPT_MS)
}

pub async fn text_stop(db: &Db, where_: &Where, number: &Obj, to: &str) -> Result<Option<Value>, Error> {
    let d = &number.data;
    let name = s(d, "name").unwrap_or("");
    let own_number = s(d, "number").unwrap_or("");
    let destination = text_country_of(to);
    let dest = destination.as_deref();
    let sub = where_.sub_account_id.as_deref();
    if (dest == Some("US") || dest == Some("CA")) && !own_number.starts_with("+1") {
        let reason = format!("Not sent: US and Canadian phones only take texts from a US or Canadian number, which {name} is not. Text from a US or Canadian number.");
        let place = if dest == Some("US") { "the US" } else { "Canada" };
        return Ok(Some(json!({
            "reason": reason,
            "attention": {
                "kind": "no-texting-route",
                "title": format!("{name} cannot text {place}"),
                "detail": "US and Canadian phones only take texts from a US or Canadian number",
                "about": { "kind": "phone-number", "id": number.id },
                "fix": { "label": format!("Buy a number in {place}"), "tool": null, "input": null, "url": fix_page(sub, "settings/phone-numbers") },
                "right": settings_right(),
            },
        })));
    }
    let toll_free = s(d, "type") == Some("toll-free");
    let applies = if toll_free { s(d, "country") == Some("US") && (dest == Some("US") || dest == Some("CA")) } else { own_number.starts_with("+1") && dest == Some("US") };
    if s(d, "source") == Some("own-provider") || !applies {
        return Ok(None);
    }
    let about = json!({ "kind": "phone-number", "id": number.id });
    if toll_free {
        let verification = d.get("tollFree").filter(|v| !v.is_null());
        if verification.and_then(|t| t.get("status")).and_then(Value::as_str) == Some("verified") {
            return Ok(None);
        }
        let state = match verification {
            None => "has not been submitted for",
            Some(t) if t.get("status").and_then(Value::as_str) == Some("pending") => "is still waiting for",
            Some(_) => "failed",
        };
        return Ok(Some(json!({
            "reason": format!("Not sent: {name} {state} the carrier's toll-free verification, and US carriers refuse texts from an unverified toll-free number. Submit its verification; texts go once it is verified."),
            "attention": {
                "kind": "toll-free-unverified",
                "title": format!("{name} needs toll-free verification to text"),
                "detail": "Its texts to US numbers stop until the carrier verifies it",
                "about": about,
                "fix": { "label": format!("Verify {name}"), "tool": "toll-free.verify", "input": { "id": number.id }, "url": fix_page(sub, "settings/phone-registration") },
                "right": settings_right(),
            },
        })));
    }
    let campaign = match s(d, "campaignId") {
        None => None,
        Some(id) => load(db, where_, "campaign", id, LoadOptions::default()).await?,
    };
    if let Some(campaign) = campaign.filter(|c| c.str("status") == Some("approved")) {
        let brand = match campaign.str("brandId") {
            None => None,
            Some(id) => load(db, where_, "brand", id, LoadOptions::default()).await?,
        };
        if let Some(brand) = brand.filter(|b| matches!(b.str("status"), Some("suspended") | Some("deleted"))) {
            let suspended = brand.str("status") == Some("suspended");
            let legal_name = brand.str("legalName").unwrap_or("");
            let did = if suspended { "suspended" } else { "deleted" };
            let then = if suspended { "Only the carriers' support can lift a suspension: contact support." } else { "Register the business for texting again in texting registration." };
            return Ok(Some(json!({
                "reason": format!("Not sent: the US carriers {did} {legal_name}'s texting registration, so its numbers cannot text US phones. {then}"),
                "attention": {
                    "kind": "brand-cannot-text",
                    "title": format!("{legal_name} cannot text US numbers"),
                    "detail": format!("The US carriers {did} its texting registration"),
                    "about": about,
                    "fix": { "label": "Open texting registration", "tool": null, "input": {}, "url": fix_page(sub, "settings/phone-registration") },
                    "right": settings_right(),
                },
            })));
        }
        let Some(r) = d.get("registration").filter(|r| !r.is_null()) else { return Ok(None) };
        let same_campaign = r.get("campaignId").and_then(Value::as_str) == Some(campaign.id.as_str());
        let r_status = r.get("status").and_then(Value::as_str);
        if same_campaign && r_status == Some("registered") {
            return Ok(None);
        }
        let failed = same_campaign && r_status == Some("failed");
        if same_campaign && !failed && Deps::of_platform(platform()?).await?.now() - registering_since(r) > NOTICE_LOST_MS {
            return Ok(None);
        }
        let reason_text = match r.get("reason").and_then(Value::as_str) {
            None => String::new(),
            Some(why) => format!(" ({why})"),
        };
        return Ok(Some(json!({
            "reason": if failed {
                format!("Not sent: the carriers did not register {name} for texting US phones{reason_text}. Add it to the texting registration again.")
            } else {
                format!("Not sent: the carriers are still registering {name} for texting US phones, which usually takes minutes and can take a day or two. Its texts go once they have.")
            },
            "attention": {
                "kind": if failed { "number-registration-failed" } else { "number-registering" },
                "title": if failed { format!("The carriers did not register {name} for texting US phones") } else { format!("{name} is waiting for the carriers to register it for texting") },
                "detail": if failed { "Its texts to US phones stop until it is registered" } else { "Its texts to US phones wait until then" },
                "about": about,
                "fix": if failed {
                    json!({ "label": format!("Add {name} to the texting registration again"), "tool": "phone-numbers.link-campaign", "input": { "id": number.id, "campaignId": campaign.id }, "url": null })
                } else {
                    json!({ "label": "Open texting registration", "tool": null, "input": null, "url": fix_page(sub, "settings/phone-registration") })
                },
                "right": settings_right(),
            },
        })));
    }
    let approved = list(db, where_, "campaign", false).await?.into_iter().find(|c| c.str("status") == Some("approved"));
    Ok(Some(json!({
        "reason": if approved.is_some() {
            format!("Not sent: {name} isn't in your texting registration yet")
        } else {
            format!("Not sent: {name} isn't registered for texting US numbers")
        },
        "attention": {
            "kind": "number-not-in-campaign",
            "title": format!("Register {name} for texting US phones"),
            "detail": "Its texts to US phones stop until it is in the approved texting registration",
            "about": about,
            "fix": match &approved {
                Some(c) => json!({ "label": format!("Add {name} to the texting registration"), "tool": "phone-numbers.link-campaign", "input": { "id": number.id, "campaignId": c.id }, "url": null }),
                None => json!({ "label": "Register for texting", "tool": "a2p-campaigns.create", "input": {}, "url": fix_page(sub, "settings/phone-registration") }),
            },
            "right": settings_right(),
        },
    })))
}

async fn cannot_text(db: &Db, obj: &Obj, now: i64) -> Result<Value, Error> {
    let d = &obj.data;
    let texts = d.get("abilities").and_then(Value::as_array).is_some_and(|a| a.iter().any(|v| v == "sms"));
    if !texts || is_whats_app(d) || s(d, "status") != Some("active") || gone(d, now) || !s(d, "number").is_some_and(|n| n.starts_with("+1")) {
        return Ok(Value::Null);
    }
    let Some(stop) = text_stop(db, &obj.where_(), obj, A_US_PHONE).await? else { return Ok(Value::Null) };
    let attention = &stop["attention"];
    Ok(json!({ "title": attention["title"], "detail": attention["detail"], "fix": attention["fix"] }))
}

pub fn number_out(obj: &Obj, uses: Vec<Value>, now: i64, monthly_price: Option<Value>, cannot_text: Value) -> Value {
    let d = &obj.data;
    let get = |k: &str| d.get(k).cloned().unwrap_or(Value::Null);
    json!({
        "id": obj.id,
        "number": get("number"),
        "name": get("name"),
        "country": get("country"),
        "type": get("type"),
        "abilities": get("abilities"),
        "source": get("source"),
        "ownProviderId": get("ownProviderId"),
        "status": if gone(d, now) { json!("gone") } else { get("status") },
        "releasedAt": get("releasedAt"),
        "monthlyPrice": monthly_price.unwrap_or(Value::Null),
        "emergencyAddress": get("emergencyAddress"),
        "channel": if is_whats_app(d) { "whatsapp" } else { "call" },
        "canCall": can_call(d, now),
        "cannotText": cannot_text,
        "routing": get("routing"),
        "recording": { "record": get("recording")["record"], "transcribe": get("recording")["transcribe"], "noticeWords": notice_kept(&get("recording")) },
        "campaignId": get("campaignId"),
        "displayName": match d.get("displayName").filter(|v| !v.is_null()) {
            None => Value::Null,
            Some(dn) => json!({ "name": dn.get("name").cloned().unwrap_or(Value::Null), "status": dn.get("status").cloned().unwrap_or(Value::Null) }),
        },
        "userIds": get("userIds"),
        "default": get("default"),
        "usedBy": uses,
        "serviceLocation": { "country": get("country"), "region": get("region") },
        "tollFree": match d.get("tollFree").filter(|v| !v.is_null()) {
            None => Value::Null,
            Some(t) => json!({
                "status": t.get("status").cloned().unwrap_or(Value::Null),
                "rejectionReason": t.get("rejectionReason").cloned().unwrap_or(Value::Null),
                "rejectedField": t.get("rejectedField").cloned().unwrap_or(Value::Null),
            }),
        },
    })
}

async fn monthly_price_of(obj: &Obj, deps: &Deps, prices: &mut HashMap<String, Option<Value>>) -> Result<Option<Value>, Error> {
    let d = &obj.data;
    let source = s(d, "source");
    if (source != Some("bought") && source != Some("ported")) || is_whats_app(d) {
        return Ok(Some(money_of(d.get("monthlyPriceMicros"))));
    }
    let number_type = s(d, "type").unwrap_or("");
    let country = s(d, "country").unwrap_or("");
    let key = format!("{number_type}:{country}");
    if let Some(price) = prices.get(&key) {
        return Ok(price.clone());
    }
    let micros = d.get("monthlyPriceMicros").and_then(Value::as_f64).unwrap_or(0.0);
    let price = shown_price(deps, &obj.account_id, obj.sub_account_id.as_deref(), number_type, country, micros).await?;
    prices.insert(key, price.clone());
    Ok(price)
}

fn money_of(micros: Option<&Value>) -> Value {
    json!({ "amountMicros": micros.cloned().unwrap_or(Value::Null), "currency": crate::common::USD })
}

pub struct NumberReader<'a> {
    db: &'a Db,
    uses: HashMap<String, Vec<Value>>,
    prices: HashMap<String, Option<Value>>,
    deps: Deps,
}

impl NumberReader<'_> {
    pub async fn read(&mut self, obj: &Obj) -> Result<Value, Error> {
        let price = monthly_price_of(obj, &self.deps, &mut self.prices).await?;
        let cannot_text = cannot_text(self.db, obj, self.deps.now()).await?;
        Ok(number_out(obj, self.uses.get(&obj.id).cloned().unwrap_or_default(), self.deps.now(), price, cannot_text))
    }
}

pub async fn number_reader<'a>(db: &'a Db, where_: &Where, deps: &Deps) -> Result<NumberReader<'a>, Error> {
    let mut uses: HashMap<String, Vec<Value>> = HashMap::new();
    for ivr in list(db, where_, "ivr", false).await? {
        let number_id = ivr.str("numberId").unwrap_or("").to_owned();
        uses.entry(number_id).or_default().push(json!({ "kind": "ivr", "id": ivr.id, "name": ivr.get("name").cloned().unwrap_or(Value::Null) }));
    }
    for pool in list(db, where_, "pool", false).await? {
        let mut seen: Vec<String> = Vec::new();
        for id in pool.data.get("numberIds").and_then(Value::as_array).cloned().unwrap_or_default() {
            let Some(id) = id.as_str().map(str::to_owned) else { continue };
            if seen.contains(&id) {
                continue;
            }
            seen.push(id.clone());
            uses.entry(id).or_default().push(json!({ "kind": "pool", "id": pool.id, "name": pool.get("name").cloned().unwrap_or(Value::Null) }));
        }
    }
    Ok(NumberReader { db, uses, prices: HashMap::new(), deps: deps.clone() })
}

pub async fn answer(db: &Db, obj: &Obj, deps: &Deps) -> Result<Value, Error> {
    let mut reader = number_reader(db, &obj.where_(), deps).await?;
    reader.read(obj).await
}

pub async fn number_of(db: &Db, where_: &Where, id: &str, lock: bool, whats_app: bool) -> Result<Obj, Error> {
    let found = load(db, where_, NUMBER, id, LoadOptions { lock, trash: false }).await?;
    match found {
        Some(found) if !is_whats_app(&found.data) || whats_app => Ok(found),
        _ => Err(not_found().into()),
    }
}

pub fn is_whats_app(data: &JsonObject) -> bool {
    s(data, "channel") == Some("whatsapp")
}

pub fn on_own_carrier(data: &JsonObject) -> bool {
    s(data, "source") == Some("own-provider") && data.get("ownProviderId").is_some_and(|v| !v.is_null()) && !is_whats_app(data)
}

pub fn our_carrier_only(number: &Obj, what: &str) -> Result<(), Error> {
    if on_own_carrier(&number.data) {
        return Err(invalid("id", format!("{} is on your own carrier account, so {what} is done there, not here.", number.str("name").unwrap_or(""))).into());
    }
    Ok(())
}

pub async fn numbers_of(db: &Db, where_: &Where, number: Option<&str>) -> Result<Vec<Obj>, Error> {
    let found: Vec<Obj> = match number {
        None => list(db, where_, NUMBER, false).await?,
        Some(n) => by_key(db, where_, NUMBER, n, false).await?.into_iter().collect(),
    };
    Ok(found.into_iter().filter(|n| !is_whats_app(&n.data)).collect())
}

pub async fn check_target(db: &Db, place: &Place, where_: &Where, target: &Value, path: &str) -> Result<Value, Error> {
    match target.get("kind").and_then(Value::as_str) {
        Some("user") => {
            require_staff(db, place, target.get("userId").and_then(Value::as_str).unwrap_or(""), &format!("{path}.userId")).await?;
            Ok(target.clone())
        }
        Some("users") => {
            for (i, user_id) in target.get("userIds").and_then(Value::as_array).cloned().unwrap_or_default().iter().enumerate() {
                require_staff(db, place, user_id.as_str().unwrap_or(""), &format!("{path}.userIds.{i}")).await?;
            }
            Ok(target.clone())
        }
        Some("number") => {
            let number = number_at(db, place, &format!("{path}.number"), target.get("number").and_then(Value::as_str).unwrap_or("")).await?;
            Ok(json!({ "kind": "number", "number": number }))
        }
        Some("menu") => {
            let ivr_id = target.get("ivrId").and_then(Value::as_str).unwrap_or("");
            if load(db, where_, "ivr", ivr_id, LoadOptions::default()).await?.is_none() {
                return Err(invalid(&format!("{path}.ivrId"), "That phone menu no longer exists. Choose another.").into());
            }
            Ok(target.clone())
        }
        _ => Ok(target.clone()),
    }
}

pub const AGENT_GET: &str = "live-ai-agents.get";

pub fn steps_of(target: &Value) -> Vec<Value> {
    let mut last = target.as_object().cloned().unwrap_or_default();
    let mut steps = last.remove("first").and_then(|first| first.as_array().cloned()).unwrap_or_default();
    steps.push(Value::Object(last));
    steps
}

pub fn with_first(target: &Value, first: Vec<Value>) -> Value {
    let mut out = target.as_object().cloned().unwrap_or_default();
    out.remove("first");
    if !first.is_empty() {
        out.insert("first".into(), Value::Array(first));
    }
    Value::Object(out)
}

pub fn kind_of(step: &Value) -> &str {
    step.get("kind").and_then(Value::as_str).unwrap_or("")
}

pub async fn check_answering(ctx: &Ctx, db: &Db, place: &Place, where_: &Where, target: &Value, path: &str) -> Result<Value, Error> {
    let mut first = steps_of(target);
    first.pop();
    for (i, step) in first.iter_mut().enumerate() {
        let at = format!("{path}.first.{i}");
        match kind_of(step) {
            "owner" => {}
            "agent" => match call_tool(ctx, AGENT_GET, json!({ "id": step.get("agentId") }), None).await? {
                CallResult::Ok { .. } => {}
                CallResult::Err(error) if error.code == ErrorCode::NotFound => return Err(invalid(&format!("{at}.agentId"), "That AI agent no longer exists. Choose another.").into()),
                CallResult::Err(error) => return Err(error.into()),
            },
            _ => *step = check_target(db, place, where_, step, &at).await?,
        }
    }
    let mut checked = check_target(db, place, where_, target, path).await?;
    if let (Some(told), Some(checked)) = (target.get("told").and_then(Value::as_array), checked.as_object_mut()) {
        let mut here = Vec::new();
        for user_id in told {
            if user_in_sub_account(db, place, user_id.as_str().unwrap_or("")).await?.ok {
                here.push(user_id.clone());
            }
        }
        checked.insert("told".into(), Value::Array(here));
    }
    Ok(with_first(&checked, first))
}

pub async fn not_held_here(db: &Db, where_: &Where, number: &str, lock: bool) -> Result<Option<Obj>, Error> {
    let found = by_key(db, where_, NUMBER, number, lock).await?;
    if found.as_ref().is_some_and(|f| f.str("status") == Some("active")) {
        return Err(invalid("number", format!("{number} is already one of this Sub-account's numbers.")).into());
    }
    Ok(found)
}

pub async fn add_number(ctx: &Ctx, db: &Db, where_: &Where, data: &JsonObject, deps: &Deps) -> Result<Obj, Error> {
    let number = s(data, "number").unwrap_or("").to_owned();
    if let Some(released) = not_held_here(db, where_, &number, true).await? {
        let mut closed = released.data.clone();
        closed.insert("status".into(), json!("closed"));
        save(ctx, db, &released, &closed, SaveOptions { deleted_at: Some(Some(now_iso(deps))), ..SaveOptions::default() }).await?;
    }
    let taken_number = number.clone();
    let made = insert(
        ctx,
        db,
        where_,
        NUMBER,
        data,
        InsertOptions {
            key: Some(number),
            taken: Some(Box::new(move || invalid("number", format!("{taken_number} is already held by another number.")))),
            ..InsertOptions::default()
        },
    )
    .await?;
    connect_channel(ctx, &made, None).await?;
    Ok(made)
}

pub const CONNECT_NUMBER: &str = "channel-accounts.connect";
pub const DISCONNECT_NUMBER: &str = "channel-accounts.disconnect";
pub const DISCONNECT_UNPAID: &str = "channel-accounts.numbers.disconnect";

pub async fn hand_over(ctx: &Ctx, number: &Obj, from: &str) -> Result<(), Error> {
    let left = ctx.tools().call_with(DISCONNECT_NUMBER, json!({ "id": number.id }), NestedCallOptions { sub_account_id: Some(from.to_owned()), ..NestedCallOptions::default() }).await?;
    match left {
        CallResult::Err(error) if error.code != ErrorCode::UnknownTool && error.code != ErrorCode::NotFound => Err(error.into()),
        _ => connect_channel(ctx, number, number.sub_account_id.clone()).await,
    }
}

pub async fn connect_channel(ctx: &Ctx, number: &Obj, sub_account_id: Option<String>) -> Result<(), Error> {
    let abilities: Vec<String> = number.data.get("abilities").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let connected = if ctx.tenant.principal.kind == PrincipalKind::Provider {
        call_tool(
            ctx,
            "channel-accounts.numbers.connect",
            json!({ "numberId": number.id, "number": number.get("number"), "name": number.get("name"), "abilities": number.data.get("abilities").cloned().unwrap_or(Value::Null) }),
            None,
        )
        .await?
    } else {
        let mut credentials = serde_json::Map::new();
        credentials.insert("numberId".into(), json!(number.id));
        credentials.insert("number".into(), number.data.get("number").cloned().unwrap_or(Value::Null));
        credentials.insert("abilities".into(), json!(abilities.join(",")));
        if on_own_carrier(&number.data) {
            credentials.insert("ownAccount".into(), json!("true"));
        }
        let input = json!({ "channel": "sms", "name": number.data.get("name").cloned().unwrap_or(Value::Null), "credentials": credentials });
        ctx.tools().call_with(CONNECT_NUMBER, input, NestedCallOptions { sub_account_id, ..NestedCallOptions::default() }).await?
    };
    match connected {
        CallResult::Err(error) if error.code != ErrorCode::UnknownTool => Err(error.into()),
        _ => Ok(()),
    }
}

pub async fn close_channel(ctx: &Ctx, number: &Obj) -> Result<(), Error> {
    let closed = call_tool(
        ctx,
        "channel-accounts.numbers.close",
        json!({ "id": number.id, "reason": format!("{} was ported out to another carrier.", number.str("number").unwrap_or("")) }),
        None,
    )
    .await?;
    match closed {
        CallResult::Err(error) if error.code != ErrorCode::UnknownTool && error.code != ErrorCode::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

pub async fn release_at_carrier(ctx: &Ctx, deps: &Deps, numbers: &[Obj]) -> Result<(), Error> {
    let refs: Vec<String> = numbers.iter().filter(|n| !on_own_carrier(&n.data)).map(|n| n.str("carrierRef").unwrap_or("").to_owned()).collect();
    if refs.is_empty() {
        return Ok(());
    }
    let carrier = deps.carrier.clone();
    ctx.services
        .outside(
            Box::new(move |_| {
                Box::pin(async move {
                    for reference in refs {
                        carrier.release(&reference).await?;
                    }
                    Ok(Value::Null)
                })
            }),
            Some(carrier_again()),
        )
        .await?;
    Ok(())
}

pub async fn release_number(ctx: &Ctx, db: &Db, number: &Obj, deps: &Deps, unpaid: bool) -> Result<Obj, Error> {
    let mut data = number.data.clone();
    if !on_own_carrier(&number.data) {
        data.insert("campaignId".into(), Value::Null);
        data.shift_remove("registration");
    }
    data.shift_remove("releasedFor");
    data.insert("status".into(), json!("released"));
    data.insert("releasedAt".into(), json!(now_iso(deps)));
    if unpaid {
        data.insert("releasedFor".into(), json!("unpaid"));
    }
    let saved = save(ctx, db, number, &data, SaveOptions::default()).await?;
    if lacks_emergency_address(&number.data) {
        emergency_attention(ctx, db, &number.where_()).await?;
    }
    number_service(db, &number.id, false).await?;
    let disconnected = call_tool(ctx, if unpaid { DISCONNECT_UNPAID } else { DISCONNECT_NUMBER }, json!({ "id": number.id }), None).await?;
    match disconnected {
        CallResult::Err(error) if error.code != ErrorCode::UnknownTool && error.code != ErrorCode::NotFound => Err(error.into()),
        _ => Ok(saved),
    }
}

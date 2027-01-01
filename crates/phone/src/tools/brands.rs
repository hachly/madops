// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::runtime::operations::operation_token;
use madops_base::context::{Ctx, kept};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::json::{JsonObject, iso_ms, js_number};
use madops_base::record::{PRINCIPALS, forbidden};
use madops_base::seams::declared::phone::{BrandAnswer, BrandAnswered, BrandAsk, BrandFacts, BrandOptions, SoleProprietorConfirms};
use madops_base::seams::engine::{OpenDuty, close_duty, open_duty};
use madops_base::shared::js::{len16, number, parts, slice};
use madops_base::tenant::{PrincipalKind, operator_on_duty};
use madops_base::tool::{
    ActionClass, CostEstimate, GuidePrice, HeldReservation, Permission, ReserveRequest, RoleAction, Spends, TakesAway, Tool, ToolScope, UndoRule, handler,
};
use madops_base::z;
use serde_json::{Value, json};

use crate::brands::{
    CODE_HOURS, IDENTITY_APPEAL_DAYS, SCORE_APPEAL_DAYS, appeal_waiting, appealable, apply_facts, brand_out, filed_of, identity_appeal_closed, limits_of,
};
use crate::campaigns::campaign_status;
use crate::common::{Deps, Here, charge, event, guide_fee, guide_with, guided_at, held_reservation, here, invalid, money, not_found, phone_tool, release_held, retry_key, shown_to, unanswered};
use crate::schemas;
use crate::store::{Forget, LoadOptions, Obj, SaveOptions, forget_ask, list, load, mark_asking, save, settle_ask};
use crate::tools::numbers::from_carrier_account;

pub const DECIDE: &str = "a2p-brands.requests.decide";

pub const ASKING_MS: f64 = 10.0 * 60_000.0;

pub fn tools() -> Vec<Tool> {
    vec![
        a2p_brands_types_tool(),
        a2p_brands_upgrade_tool(),
        a2p_brands_code_resend_tool(),
        a2p_brands_authentication_retry_tool(),
        a2p_brands_appeal_tool(),
        a2p_brands_delete_tool(),
        a2p_brands_requests_decide_tool(),
    ]
}

pub fn confirms_by(deps: &Deps) -> &'static str {
    match deps.carrier.sole_proprietor_confirms() {
        Some(SoleProprietorConfirms::Reply) => "reply",
        _ => "code",
    }
}

pub fn asking_of(brand: &Obj) -> Option<(String, f64)> {
    let Some(Value::String(mark)) = brand.data.get("asking") else { return None };
    match mark.rfind('@') {
        Some(cut) => Some((mark[..cut].to_owned(), number(&mark[cut + 1..]))),
        None => Some((slice(mark, 0, Some(-1)), number(mark))),
    }
}

pub fn ask_free(ctx: &Ctx, deps: &Deps, brand: &Obj) -> Result<(), Error> {
    let Some((by, at)) = asking_of(brand) else { return Ok(()) };
    let mine = retry_key(ctx);
    if mine.as_deref() == Some(by.as_str()) || !((deps.now() as f64) - at < ASKING_MS) {
        return Ok(());
    }
    let mut busy = ToolError::new(ErrorCode::OperationInProgress, "Another change to this registration is with the carrier now. Try again once it is done.");
    busy.retry_after_seconds = Some(5);
    Err(busy.into())
}

pub async fn mark_ask(ctx: &Ctx, deps: &Deps, brand: &Obj) -> Result<String, Error> {
    let place = here(ctx)?;
    let mark = format!("{}@{}", retry_key(ctx).unwrap_or_else(new_id), deps.now());
    mark_asking(place.db, brand, Some(&mark)).await?;
    forget_ask(ctx, &place.where_, &brand.id, Forget::Mark(Some(mark.clone())));
    Ok(mark)
}

const NO_ASKS: [&str; 4] = ["vettings", "authentications", "appeals", "resubmissions"];

fn decoded<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Error> {
    serde_json::from_value(value).map_err(|e| Error::other(e.to_string()))
}

fn encoded<T: serde::Serialize>(value: &T) -> Result<Value, Error> {
    serde_json::to_value(value).map_err(|e| Error::other(e.to_string()))
}

fn js_text(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn brand_now(deps: &Deps, b: &Obj) -> Value {
    brand_out(b, confirms_by(deps), deps.now())
}

fn now_iso(deps: &Deps) -> String {
    iso_ms(deps.now())
}

fn fee(deps: &Deps, item: &str) -> Option<Value> {
    guide_fee(deps, item).map(money)
}

fn estimate_of(item: &'static str, description: &'static str) -> Arc<dyn Fn(&Value, Option<&GuidePrice>) -> CostEstimate + Send + Sync> {
    Arc::new(move |_input: &Value, _guide: Option<&GuidePrice>| {
        let guide = guide_with(None);
        CostEstimate {
            amount_micros: guided_at(guide.as_ref(), item, 1.0).unwrap_or(0),
            currency: "USD".into(),
            description: format!("{description}: the carrier's current fee, settled at what it bills"),
        }
    })
}

fn reserve_of(item: &'static str) -> Arc<dyn Fn(&Value) -> Option<ReserveRequest> + Send + Sync> {
    Arc::new(move |_input: &Value| Some(ReserveRequest { item: item.into(), units: 1.0, sub_account_id: None, hold_days: None }))
}

async fn brand_of(ctx: &Ctx, id: &str) -> Result<Obj, Error> {
    let Here { db, where_, .. } = here(ctx)?;
    load(db, &where_, "brand", id, LoadOptions { lock: true, trash: false }).await?.ok_or_else(|| not_found().into())
}

async fn ask(ctx: &Ctx, deps: &Deps, brand: &Obj, what: BrandAsk, attempt: Option<String>) -> Result<BrandAnswer, Error> {
    let reference = match brand.str("ref") {
        Some(reference) if !reference.starts_with("refused:") => reference.to_owned(),
        _ => return Err(invalid("id", "The carriers never registered this brand, so there is nothing to ask of them about it.").into()),
    };
    let key = attempt.or_else(|| retry_key(ctx));
    let carrier = deps.carrier.clone();
    let answer = from_carrier_account(
        ctx,
        deps,
        move |account| async move {
            match carrier.brand(&reference, &what, &BrandOptions { account, ask: key }).await {
                Ok(answer) => encoded(&answer),
                Err(error) => Ok(unanswered(&error)),
            }
        },
        None,
    )
    .await?;
    decoded(answer)
}

async fn save_asked(ctx: &Ctx, now: &Obj, next: &JsonObject, mark: &str) -> Result<Obj, Error> {
    let Here { db, where_, .. } = here(ctx)?;
    let saved = save(ctx, db, now, next, SaveOptions::default()).await?;
    settle_ask(db, &where_, &now.id, Some(mark)).await?;
    Ok(saved)
}

fn asks_of(d: &JsonObject) -> JsonObject {
    let mut asks = JsonObject::new();
    for key in NO_ASKS {
        asks.insert(key.into(), json!(0));
    }
    if let Some(Value::Object(given)) = d.get("asks") {
        for (key, value) in given {
            asks.insert(key.clone(), value.clone());
        }
    }
    asks
}

fn counted_now(now: &Obj, what: &str, asks: &JsonObject) -> JsonObject {
    let mut out = asks_of(&now.data);
    out.insert(what.into(), asks.get(what).cloned().unwrap_or(Value::Null));
    out
}

fn already_asked(ctx: &Ctx, deps: &Deps, brand: &Obj, key: &str) -> Result<Value, Error> {
    let held = held_reservation(ctx);
    release_held(ctx, &format!("{key}:{}", ctx.operation_id.as_deref().map_or_else(new_id, |id| operation_token(&ctx.tenant, id))))?;
    let out = brand_now(deps, brand);
    Ok(if held.is_none() { kept(ctx, out) } else { out })
}

fn recorded(now: &Obj, what: &str, asks: &JsonObject) -> bool {
    let had = asks_of(&now.data).get(what).and_then(Value::as_f64);
    let asked = asks.get(what).and_then(Value::as_f64);
    matches!((had, asked), (Some(had), Some(asked)) if had >= asked)
}

fn counted(brand: &Obj, what: &str) -> (JsonObject, String) {
    let mut asks = asks_of(&brand.data);
    let n = asks.get(what).and_then(Value::as_f64).unwrap_or(f64::NAN) + 1.0;
    asks.insert(what.into(), crate::common::js_number_value(n));
    let one = what.strip_suffix('s').unwrap_or(what);
    let key = format!("a2p-brand:{}:{one}:{}", brand.id, js_number(n));
    (asks, key)
}

fn refused(answer: &BrandAnswer, field: &str) -> Result<(), Error> {
    if let BrandAnswer::Not(not) = answer
        && not.unknown != Some(true)
    {
        return Err(invalid(field, format!("The carrier did not take it: {}", not.reason)).into());
    }
    Ok(())
}

fn given_back(ctx: &Ctx, next: JsonObject) -> Result<JsonObject, Error> {
    let hold = next.get("feeHold").and_then(Value::as_object).cloned();
    let (Some(hold), true) = (hold, next.get("status").and_then(Value::as_str) == Some("deleted")) else { return Ok(next) };
    if let Some(reservation_id) = hold.get("reservationId").filter(|r| !r.is_null()) {
        let mut usage = JsonObject::new();
        usage.insert("item".into(), hold.get("item").cloned().unwrap_or(Value::Null));
        usage.insert("quantity".into(), json!(0));
        usage.insert("reservationId".into(), reservation_id.clone());
        charge(ctx, &js_text(hold.get("key")), usage, None)?;
    }
    let mut out = next;
    out.insert("feeHold".into(), Value::Null);
    out.insert("feeCharged".into(), json!(false));
    Ok(out)
}

fn one_at_a_time(brand: &Obj) -> Result<(), Error> {
    let Some(open) = brand.data.get("request").and_then(Value::as_object) else { return Ok(()) };
    if open.get("status").and_then(Value::as_str) == Some("with-support") {
        let what = match open.get("kind").and_then(Value::as_str) {
            Some("vet") => "its upgrade",
            Some("appeal") => "its appeal",
            Some("delete") => "its deletion",
            _ => "undefined",
        };
        return Err(invalid("id", format!("The carrier's support has {what} already; ask again once they answered.")).into());
    }
    Ok(())
}

fn said(text: &str, room: i64) -> String {
    if len16(text) as i64 <= room { text.to_owned() } else { format!("{}…", slice(text, 0, Some((room - 1).max(0)))) }
}

async fn with_support(ctx: &Ctx, deps: &Deps, brand: &Obj, next: JsonObject, kind: &str, answer: &BrandAnswer) -> Result<JsonObject, Error> {
    let BrandAnswer::Ok(BrandAnswered { by_hand: Some(true), .. }) = answer else { return Ok(next) };
    let reference = match brand.data.get("ref").filter(|r| !r.is_null()) {
        Some(reference) => js_text(Some(reference)),
        None => brand.id.clone(),
    };
    let named = format!("brand {reference} ({})", js_text(brand.data.get("legalName")));
    let title = match kind {
        "vet" => format!("Ask Twilio's support to run secondary vetting on {named}, then do this duty once it is vetted"),
        "appeal" => {
            let a = next.get("appeal").and_then(Value::as_object);
            let revet = a.and_then(|a| a.get("revet")) == Some(&Value::Bool(true));
            let head = if revet {
                format!("Ask Twilio's support for a new vetting of {named} (its score is over {SCORE_APPEAL_DAYS} days old)")
            } else {
                let category = a.and_then(|a| a.get("category")).filter(|c| !c.is_null()).map_or("other".to_owned(), |c| js_text(Some(c)));
                format!("Appeal {named} with Twilio's support ({category})")
            };
            let tail = if revet { ", then do this duty once it is vetted" } else { ", then do this duty once Twilio accepts it" };
            match a {
                None => format!("{head}{tail}"),
                Some(a) => {
                    let room = 300 - len16(&head) as i64 - len16(tail) as i64 - 4;
                    format!("{head}: “{}”{tail}", said(&js_text(a.get("explanation")), room))
                }
            }
        }
        _ => format!("Ask Twilio's support to delete {named}, then do this duty once it is deleted"),
    };
    let mut input = JsonObject::new();
    input.insert("id".into(), json!(brand.id));
    input.insert("outcome".into(), json!("done"));
    open_duty(here(ctx)?.db, &OpenDuty { tool: DECIDE.into(), object_id: brand.id.clone(), input, title: slice(&title, 0, Some(300)), opens_at_ms: deps.now() }).await?;
    let mut out = next;
    out.insert("request".into(), json!({ "kind": kind, "status": "with-support", "reason": null, "requestedAt": now_iso(deps), "decidedAt": null }));
    Ok(out)
}

fn facts_of(answer: &BrandAnswer) -> Option<&BrandFacts> {
    match answer {
        BrandAnswer::Ok(answered) => answered.facts.as_ref(),
        BrandAnswer::Not(_) => None,
    }
}

fn by_hand(answer: &BrandAnswer) -> bool {
    matches!(answer, BrandAnswer::Ok(BrandAnswered { by_hand: Some(true), .. }))
}

fn input_id(input: &Value) -> &str {
    input.get("id").and_then(Value::as_str).unwrap_or("")
}

async fn a2p_brands_types(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let items = ["a2p.brand.low-volume", "a2p.brand.standard", "a2p.brand.sole-proprietor", "a2p.brand.vetting", "a2p.brand.appeal", "a2p.brand.authentication-retry"];
    let asks: Vec<(String, f64)> = items.iter().map(|item| ((*item).to_owned(), 1.0)).collect();
    let shown = shown_to(&deps, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), &asks, items.iter().map(|item| fee(&deps, item)).collect()).await;
    let fee_of = |item: &str| items.iter().position(|i| *i == item).and_then(|i| shown.get(i).cloned().flatten()).unwrap_or(Value::Null);
    let low = limits_of("low-volume", None, false);
    let standard = limits_of("standard", Some(100.0), false);
    let sole = limits_of("sole-proprietor", None, false);
    Ok(json!({
        "types": [
            { "type": "low-volume", "suggested": true, "fee": fee_of("a2p.brand.low-volume"), "suits": "Most small businesses with a tax id, texting fewer than about 6,000 messages a day.", "taxId": true, "countries": null, "vetted": false, "perDay": low["perDay"], "campaigns": low["campaigns"] },
            { "type": "standard", "suggested": false, "fee": fee_of("a2p.brand.standard"), "suits": "Businesses texting more than about 6,000 messages a day, or needing campaigns of several kinds.", "taxId": true, "countries": null, "vetted": true, "perDay": standard["perDay"], "campaigns": standard["campaigns"] },
            { "type": "sole-proprietor", "suggested": false, "fee": fee_of("a2p.brand.sole-proprietor"), "suits": "A person trading on their own in the US or Canada, with no tax id; an owner with an EIN registers a standard or low-volume brand, even as a sole proprietorship.", "taxId": false, "countries": "US and Canada", "vetted": false, "perDay": sole["perDay"], "campaigns": sole["campaigns"] },
        ],
        "later": { "vetting": fee_of("a2p.brand.vetting"), "appeal": fee_of("a2p.brand.appeal"), "authenticationRetry": fee_of("a2p.brand.authentication-retry"), "resubmission": money(0) },
    }))
}

async fn a2p_brands_upgrade(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let brand = brand_of(&ctx, input_id(&input)).await?;
    ask_free(&ctx, &deps, &brand)?;
    let vetting = brand.data.get("vetting").and_then(|v| v.get("status")).and_then(Value::as_str);
    let type_ = brand.str("type");
    if vetting == Some("pending") || (type_ == Some("standard") && vetting == Some("vetted")) {
        return already_asked(&ctx, &deps, &brand, &format!("a2p-brand:{}:vetting:kept", brand.id));
    }
    if type_ != Some("low-volume") {
        let what = if type_ == Some("standard") { "standard brand, vetted already" } else { "sole proprietor brand, which cannot be vetted: a business with a tax id registers a new standard brand" };
        return Err(invalid("id", format!("This is a {what}.")).into());
    }
    if brand.str("status") != Some("approved") {
        return Err(invalid("id", format!("The brand is {}; only an approved low-volume brand is upgraded.", js_text(brand.data.get("status")))).into());
    }
    one_at_a_time(&brand)?;
    let (asks, key) = counted(&brand, "vettings");
    let mark = mark_ask(&ctx, &deps, &brand).await?;
    let answer = ask(&ctx, &deps, &brand, BrandAsk::Vet, Some(key.clone())).await?;
    refused(&answer, "id")?;
    let now = brand_of(&ctx, &brand.id).await?;
    if recorded(&now, "vettings", &asks) {
        return already_asked(&ctx, &deps, &now, &format!("{key}:kept"));
    }
    let mut next = now.data.clone();
    next.insert("asks".into(), Value::Object(counted_now(&now, "vettings", &asks)));
    next.insert("vetting".into(), json!({ "status": "pending", "requestedAt": now_iso(&deps) }));
    let mut next = with_support(&ctx, &deps, &now, next, "vet", &answer).await?;
    if let Some(facts) = facts_of(&answer) {
        next = apply_facts(&next, facts, &now_iso(&deps), confirms_by(&deps), None, None);
    }
    let mut usage = JsonObject::new();
    usage.insert("item".into(), json!("a2p.brand.vetting"));
    usage.insert("quantity".into(), json!(1));
    charge(&ctx, &key, usage, None)?;
    event(&ctx, "phone.brand.upgrade-requested", json!({ "brandId": brand.id, "byHand": by_hand(&answer) }), Some(&brand.id));
    Ok(brand_now(&deps, &save_asked(&ctx, &now, &next, &mark).await?))
}

async fn a2p_brands_code_resend(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let brand = brand_of(&ctx, input_id(&input)).await?;
    ask_free(&ctx, &deps, &brand)?;
    if brand.str("type") != Some("sole-proprietor") {
        return Err(invalid("id", "Only a sole proprietor brand is confirmed by a text to their mobile.").into());
    }
    if brand.str("status") != Some("awaiting-code") {
        return Err(invalid("id", format!("The brand is {}, not waiting for its confirmation.", js_text(brand.data.get("status")))).into());
    }
    let mark = mark_ask(&ctx, &deps, &brand).await?;
    let answer = ask(&ctx, &deps, &brand, BrandAsk::ResendCode, None).await?;
    refused(&answer, "id")?;
    let now = brand_of(&ctx, &brand.id).await?;
    let at = deps.now();
    let resends = now.data.get("code").and_then(|c| c.get("resends")).and_then(Value::as_f64).unwrap_or(0.0) + 1.0;
    let phone = now.data.get("contact").and_then(|c| c.get("phone")).cloned().unwrap_or(Value::Null);
    let code = json!({ "phone": phone, "sentAt": iso_ms(at), "expiresAt": iso_ms(at + CODE_HOURS * 3_600_000), "resends": crate::common::js_number_value(resends) });
    event(&ctx, "phone.brand.code-sent", json!({ "brandId": brand.id }), Some(&brand.id));
    let mut next = now.data.clone();
    next.insert("code".into(), code);
    Ok(brand_now(&deps, &save_asked(&ctx, &now, &next, &mark).await?))
}

async fn a2p_brands_authentication_retry(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let brand = brand_of(&ctx, input_id(&input)).await?;
    ask_free(&ctx, &deps, &brand)?;
    if !brand.data.contains_key("stock") {
        return Err(invalid("id", "Authentication+ is for a public company, a brand registered with its stock listing.").into());
    }
    let status = brand.data.get("authentication").and_then(|a| a.get("status")).and_then(Value::as_str);
    if status == Some("pending") || status == Some("verified") {
        return already_asked(&ctx, &deps, &brand, &format!("a2p-brand:{}:authentication:kept", brand.id));
    }
    let (asks, key) = counted(&brand, "authentications");
    let mark = mark_ask(&ctx, &deps, &brand).await?;
    let email = js_text(brand.data.get("contact").and_then(|c| c.get("email")));
    let answer = ask(&ctx, &deps, &brand, BrandAsk::RetryAuthentication { email }, Some(key.clone())).await?;
    refused(&answer, "id")?;
    let now = brand_of(&ctx, &brand.id).await?;
    if recorded(&now, "authentications", &asks) {
        return already_asked(&ctx, &deps, &now, &format!("{key}:kept"));
    }
    let retries = now.data.get("authentication").and_then(|a| a.get("retries")).and_then(Value::as_f64).unwrap_or(0.0) + 1.0;
    let mut next = now.data.clone();
    next.insert("asks".into(), Value::Object(counted_now(&now, "authentications", &asks)));
    let email = now.data.get("contact").and_then(|c| c.get("email")).cloned().unwrap_or(Value::Null);
    next.insert("authentication".into(), json!({ "status": "pending", "email": email, "retries": crate::common::js_number_value(retries) }));
    if let Some(facts) = facts_of(&answer) {
        next = apply_facts(&next, facts, &now_iso(&deps), confirms_by(&deps), None, None);
    }
    let mut usage = JsonObject::new();
    usage.insert("item".into(), json!("a2p.brand.authentication-retry"));
    usage.insert("quantity".into(), json!(1));
    charge(&ctx, &key, usage, None)?;
    event(&ctx, "phone.brand.authentication-sent", json!({ "brandId": brand.id }), Some(&brand.id));
    Ok(brand_now(&deps, &save_asked(&ctx, &now, &next, &mark).await?))
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn day_in_words(at: &str) -> String {
    match date_parse(at) {
        None => "Invalid Date".into(),
        Some(at) => {
            let p = parts(at);
            format!("{} {} {}", p.day, MONTHS[(p.month - 1).clamp(0, 11) as usize], p.year)
        }
    }
}

async fn a2p_brands_appeal(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let brand = brand_of(&ctx, input_id(&input)).await?;
    ask_free(&ctx, &deps, &brand)?;
    if appeal_waiting(&brand.data) {
        return Ok(kept(&ctx, brand_now(&deps, &brand)));
    }
    let category = input.get("category").and_then(Value::as_str).unwrap_or("").to_owned();
    let explanation = input.get("explanation").and_then(Value::as_str).unwrap_or("").to_owned();
    let as_filed = filed_of(&brand);
    if category != "score" && identity_appeal_closed(&as_filed, deps.now()) {
        let on = day_in_words(as_filed.get("filedAt").and_then(Value::as_str).unwrap_or(""));
        let instead = if brand.str("status") == Some("rejected") { " Correct its details and resubmit it instead." } else { "" };
        return Err(invalid(
            "category",
            format!("This brand was registered on {on}, more than {IDENTITY_APPEAL_DAYS} days ago, so its identity can no longer be appealed.{instead}"),
        )
        .into());
    }
    let Some(what) = appealable(&as_filed, deps.now()) else {
        return Err(invalid("id", "There is nothing to appeal: a brand is appealed when the carriers could not verify the business, or for a standard brand’s vetting score.").into());
    };
    if !what.categories.contains(&category.as_str()) {
        return Err(invalid("category", format!("This brand's appeal can ask the carriers to look again at: {}.", what.categories.join(", "))).into());
    }
    let revet = category == "score" && what.revet;
    one_at_a_time(&brand)?;
    let item = if revet { "a2p.brand.vetting" } else { "a2p.brand.appeal" };
    let (asks, key) = counted(&brand, "appeals");
    let held = ctx.services.reserve(ReserveRequest { item: item.into(), units: 1.0, sub_account_id: None, hold_days: None }).await?;
    if let Some(HeldReservation::Refused { reason, message, .. }) = &held {
        let what = if revet { "new vetting of the score" } else { "appeal" };
        return Err(ToolError::wallet_refused(reason, format!("The Wallet cannot cover the {what}. {message}")).into());
    }
    let reservation_id = match &held {
        Some(HeldReservation::Reserved { id, .. }) => Some(id.clone()),
        _ => None,
    };
    let mark = mark_ask(&ctx, &deps, &brand).await?;
    let answer = ask(&ctx, &deps, &brand, BrandAsk::Appeal { category: category.clone(), explanation: explanation.clone() }, Some(key.clone())).await?;
    refused(&answer, "id")?;
    let now = brand_of(&ctx, &brand.id).await?;
    if recorded(&now, "appeals", &asks) {
        if let Some(reservation_id) = &reservation_id {
            let mut usage = JsonObject::new();
            usage.insert("item".into(), json!(item));
            usage.insert("quantity".into(), json!(0));
            usage.insert("reservationId".into(), json!(reservation_id));
            charge(&ctx, &format!("{key}:kept:{}", ctx.operation_id.as_deref().map_or_else(new_id, |id| operation_token(&ctx.tenant, id))), usage, None)?;
        }
        return Ok(brand_now(&deps, &now));
    }
    let mut filed = JsonObject::new();
    filed.insert("status".into(), json!("requested"));
    filed.insert("category".into(), json!(category));
    filed.insert("filedAt".into(), json!(now_iso(&deps)));
    filed.insert("explanation".into(), json!(explanation));
    if revet {
        filed.insert("revet".into(), json!(true));
    }
    let mut next = now.data.clone();
    next.insert("asks".into(), Value::Object(counted_now(&now, "appeals", &asks)));
    next.insert("appeal".into(), Value::Object(filed));
    let next = with_support(&ctx, &deps, &now, next, "appeal", &answer).await?;
    let mut usage = JsonObject::new();
    usage.insert("item".into(), json!(item));
    usage.insert("quantity".into(), json!(1));
    if let Some(reservation_id) = &reservation_id {
        usage.insert("reservationId".into(), json!(reservation_id));
    }
    charge(&ctx, &key, usage, None)?;
    event(&ctx, "phone.brand.appealed", json!({ "brandId": brand.id, "category": category, "byHand": by_hand(&answer) }), Some(&brand.id));
    Ok(brand_now(&deps, &save_asked(&ctx, &now, &next, &mark).await?))
}

async fn a2p_brands_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let brand = brand_of(&ctx, input_id(&input)).await?;
    ask_free(&ctx, &deps, &brand)?;
    let status = brand.str("status");
    if status == Some("deleting") || status == Some("deleted") {
        return Ok(kept(&ctx, brand_now(&deps, &brand)));
    }
    let Here { db, where_, .. } = here(&ctx)?;
    if status == Some("draft") {
        let gone = || SaveOptions { deleted_at: Some(Some(now_iso(&deps))), ..SaveOptions::default() };
        for campaign in list(db, &where_, "campaign", false).await?.iter().filter(|c| c.str("brandId") == Some(brand.id.as_str())) {
            save(&ctx, db, campaign, &campaign.data, gone()).await?;
        }
        let mut next = brand.data.clone();
        next.insert("status".into(), json!("deleted"));
        return Ok(brand_now(&deps, &save(&ctx, db, &brand, &next, gone()).await?));
    }
    let held = |reference: Option<&Value>| matches!(reference, Some(Value::String(r)) if !r.is_empty() && !r.starts_with("refused:"));
    let live = list(db, &where_, "campaign", false)
        .await?
        .into_iter()
        .filter(|c| c.str("brandId") == Some(brand.id.as_str()) && campaign_status(&c.data) != "expired" && held(c.data.get("ref")))
        .count();
    if live > 0 {
        let many = if live == 1 { "one is".to_owned() } else { format!("{live} are") };
        return Err(invalid("id", format!("Delete what you text about first: {many} still registered.")).into());
    }
    one_at_a_time(&brand)?;
    let filed = brand.str("ref").is_some_and(|r| !r.starts_with("refused:"));
    let mark = mark_ask(&ctx, &deps, &brand).await?;
    let answer = if filed {
        ask(&ctx, &deps, &brand, BrandAsk::Delete, None).await?
    } else {
        BrandAnswer::Ok(BrandAnswered { facts: Some(decoded(json!({ "status": "deleted" }))?), by_hand: None })
    };
    refused(&answer, "id")?;
    let now = brand_of(&ctx, &brand.id).await?;
    let mut next = now.data.clone();
    next.insert("before".into(), now.data.get("status").cloned().unwrap_or(Value::Null));
    next.insert("status".into(), json!("deleting"));
    let mut next = with_support(&ctx, &deps, &now, next, "delete", &answer).await?;
    if let Some(facts) = facts_of(&answer) {
        next = apply_facts(&next, facts, &now_iso(&deps), confirms_by(&deps), None, None);
    }
    let next = given_back(&ctx, next)?;
    event(&ctx, "phone.brand.deletion-requested", json!({ "brandId": brand.id, "byHand": by_hand(&answer) }), Some(&brand.id));
    Ok(brand_now(&deps, &save_asked(&ctx, &now, &next, &mark).await?))
}

async fn a2p_brands_requests_decide(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let principal = &ctx.tenant.principal;
    let operator = principal.kind == PrincipalKind::Operator || operator_on_duty(principal).is_some();
    if !operator {
        return Err(forbidden("Only our Operators say how an ask to the carrier's support ended: Twilio's support answers them, never the business.", None).into());
    }
    let deps = Deps::of(&ctx).await?;
    let brand = brand_of(&ctx, input_id(&input)).await?;
    let open = brand.data.get("request").and_then(Value::as_object).cloned();
    let done = input.get("outcome").and_then(Value::as_str) == Some("done");
    let outcome = if done { "done" } else { "declined" };
    let reason = if done { Value::Null } else { input.get("reason").cloned().unwrap_or(Value::Null) };
    if let Some(open) = &open
        && open.get("status").and_then(Value::as_str) == Some(outcome)
        && open.get("reason") == Some(&reason)
    {
        return Ok(kept(&ctx, brand_now(&deps, &brand)));
    }
    let Some(open) = open.filter(|o| o.get("status").and_then(Value::as_str) == Some("with-support")) else {
        return Err(invalid("id", "This brand has no ask with the carrier's support.").into());
    };
    if !done && reason.is_null() {
        return Err(invalid("reason", "Say why Twilio's support declined it, as they said: the business reads it.").into());
    }
    let d = &brand.data;
    let mut request = open.clone();
    request.insert("status".into(), json!(outcome));
    request.insert("reason".into(), reason);
    request.insert("decidedAt".into(), json!(now_iso(&deps)));
    let mut next = d.clone();
    next.insert("request".into(), Value::Object(request));
    let kind = open.get("kind").and_then(Value::as_str);
    let was = d.get("vetting").and_then(|v| v.get("status")).and_then(Value::as_str);
    if kind == Some("vet") {
        let requested_at = d.get("vetting").and_then(|v| v.get("requestedAt")).filter(|r| !r.is_null()).or_else(|| open.get("requestedAt")).cloned();
        let status = if done { if was == Some("failed") { "failed" } else { "vetted" } } else { "declined" };
        let mut vetting = JsonObject::new();
        if let Some(requested_at) = requested_at {
            vetting.insert("requestedAt".into(), requested_at);
        }
        vetting.insert("status".into(), json!(status));
        next.insert("vetting".into(), Value::Object(vetting));
        if done && status == "vetted" && brand.str("type") == Some("low-volume") {
            next.insert("type".into(), json!("standard"));
        }
        if done && status == "vetted" && was != Some("vetted") {
            next.insert("scoredAt".into(), json!(now_iso(&deps)));
        }
    }
    if kind == Some("appeal")
        && let Some(appeal) = d.get("appeal").and_then(Value::as_object)
    {
        let mut answered = appeal.clone();
        answered.insert("status".into(), json!(if done { "accepted" } else { "declined" }));
        next.insert("appeal".into(), Value::Object(answered));
    }
    if kind == Some("appeal") && d.get("appeal").and_then(|a| a.get("revet")) == Some(&Value::Bool(true)) && done {
        next.insert("scoredAt".into(), json!(now_iso(&deps)));
    }
    if kind == Some("delete") {
        let status = if done { json!("deleted") } else { d.get("before").filter(|b| !b.is_null()).cloned().unwrap_or_else(|| json!("approved")) };
        next.insert("status".into(), status);
        next.insert("before".into(), Value::Null);
    }
    let db = here(&ctx)?.db;
    close_duty(db, DECIDE, &brand.id).await?;
    event(&ctx, "phone.brand.request-decided", json!({ "brandId": brand.id, "kind": open.get("kind"), "outcome": outcome }), Some(&brand.id));
    let next = given_back(&ctx, next)?;
    Ok(brand_now(&deps, &save(&ctx, db, &brand, &next, SaveOptions::default()).await?))
}

fn limited_to_id(input: Value, _ctx: Ctx) -> futures::future::BoxFuture<'static, Result<Option<String>, Error>> {
    Box::pin(async move { Ok(input.get("id").and_then(Value::as_str).map(str::to_owned)) })
}

fn a2p_brands_types_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-brands.types",
        title: "Kinds of A2P brand",
        description: "The three kinds of A2P brand a business can register, each with its fee (the carrier's current fee, as the Wallet's price book has it), who it suits, its daily limit to T-Mobile customers and the campaigns it is eligible for: low-volume standard (suggested for most small businesses: a tax id, under about 6,000 texts a day, no vetting), standard (vetted; its score sets its limits, up to 200,000 a day to T-Mobile) and sole proprietor (a person in the US or Canada without a tax id: one campaign, one number). Also the later fees: a secondary vetting (a low-volume brand upgraded, or a score appealed after 45 days), an appeal, and Authentication+ sent again. Resubmitting a rejected brand adds no fee of its own; a brand whose registration fee was not charged yet (its first filing never reached The Campaign Registry) has that fee held, and charged once it reaches the Registry.",
        input: z::object([]),
        output: z::object([
            (
                "types",
                z::array(z::object([
                    ("type", schemas::brand_type()),
                    ("suggested", z::boolean()),
                    (
                        "fee",
                        schemas::money().nullable().describe(
                            "The carrier's current fee, as the Wallet's price book has it (an estimate, settled at what the carrier bills); null where there is no Wallet, or to a Sub-account its Account rebills, but not numbers.",
                        ),
                    ),
                    ("suits", z::string()),
                    ("taxId", z::boolean().describe("Whether it needs a tax id.")),
                    ("countries", z::string().nullable().describe("Where the business must be, or null for anywhere.")),
                    ("vetted", z::boolean().describe("Whether the carriers vet it, which sets its limits by score.")),
                    (
                        "perDay",
                        z::number().int().nullable().describe("About how many segments a day it may send to T-Mobile customers; for a standard brand, the most its best score allows."),
                    ),
                    ("campaigns", z::string()),
                ])),
            ),
            (
                "later",
                z::object([
                    ("vetting", schemas::money().nullable()),
                    ("appeal", schemas::money().nullable()),
                    ("authenticationRetry", schemas::money().nullable()),
                    ("resubmission", schemas::money()),
                ])
                .describe("The later fees, each the carrier's current fee as the Wallet's price book has it."),
            ),
        ]),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "phone", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(a2p_brands_types),
        ..Tool::default()
    })
}

fn a2p_brands_upgrade_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-brands.upgrade",
        title: "Upgrade a low-volume brand to standard",
        description: "Asks the carriers to vet an approved low-volume standard brand (secondary vetting), which makes it a standard brand: its score then sets its daily limits (up to 200,000 texts a day to T-Mobile customers), and the carriers' list of use cases for it says which campaigns it may then register. Its campaigns stay as they are, each with its own limits: to send more, register a campaign of a use case the carriers list for it. Its carrier group stays as it is. Twilio vets a brand again only through its support team, so it can take some days; the brand's status says when it is done. Charged the carrier's current vetting fee once asked.",
        input: z::object([("id", schemas::id())]),
        output: schemas::brand(),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects", "operator_duties"],
        action_class: ActionClass::Compensatable,
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        spends: Some(Spends { estimate: estimate_of("a2p.brand.vetting", "The secondary vetting fee"), reserve: Some(reserve_of("a2p.brand.vetting")), when_refused: None, named: None }),
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        handler: handler(a2p_brands_upgrade),
        ..Tool::default()
    })
}

fn a2p_brands_code_resend_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-brands.code.resend",
        title: "Text a sole proprietor's confirmation again",
        description: "Has the carrier text a sole proprietor's brand confirmation to their mobile again, as when the first expired (it is valid for 24 hours, and the brand must be confirmed within 30 days of registering). With Twilio the person replies YES to the text; elsewhere they enter its code (a2p-brands.update with code). Costs nothing.",
        input: z::object([("id", schemas::id())]),
        output: schemas::brand(),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A text the carrier sent cannot be taken back."),
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        handler: handler(a2p_brands_code_resend),
        ..Tool::default()
    })
}

fn a2p_brands_authentication_retry_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-brands.authentication.retry",
        title: "Send Authentication+ again",
        description: "Has the carriers email a public company's contact again to confirm the business (Authentication+), when the last email expired unanswered (it is valid for 7 days) or the check failed. Correct the contact's email first with a2p-brands.update where it was wrong: the retry gives the carrier the email the brand has now. Charged the carriers' fee for each retry.",
        input: z::object([("id", schemas::id())]),
        output: schemas::brand(),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects"],
        action_class: ActionClass::Compensatable,
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        spends: Some(Spends {
            estimate: estimate_of("a2p.brand.authentication-retry", "The Authentication+ retry fee"),
            reserve: Some(reserve_of("a2p.brand.authentication-retry")),
            when_refused: None,
            named: None,
        }),
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        handler: handler(a2p_brands_authentication_retry),
        ..Tool::default()
    })
}

fn a2p_brands_appeal_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-brands.appeal",
        title: "Appeal an A2P brand",
        description: "Appeals what the carriers found: the identity check of a brand they could not verify (rejected, or unverified; within 45 days of the brand's creation, as The Campaign Registry takes it), or a standard brand's vetting score. Say what to look at (category) and why it is wrong (explanation); the carrier's team may ask for documents, such as the tax authority's letter. Twilio takes appeals only through its support team, usually in 5 to 7 business days; an accepted appeal shows as the brand verified or scored again, a declined one leaves it as it was; another is filed only once the first is answered. Charged the appeal fee, or a new vetting's for a score older than 45 days.",
        input: z::object([
            ("id", schemas::id()),
            (
                "category",
                schemas::brand_appeal_category()
                    .describe("What to look at again: the tax id, the stock listing, the non-profit or government status, the vetting score, or something else."),
            ),
            ("explanation", z::string().trim().min(20).max(2000).describe("Why the finding is wrong, in a few sentences, as the carrier’s team will read it.")),
        ]),
        output: schemas::brand(),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects", "operator_duties"],
        action_class: ActionClass::Compensatable,
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        spends: Some(Spends {
            estimate: estimate_of("a2p.brand.appeal", "The appeal fee (a score older than 45 days is vetted again, at the vetting fee)"),
            reserve: None,
            when_refused: None,
            named: None,
        }),
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "category": "tax-id", "explanation": "The legal name and EIN match the IRS CP575 letter exactly; please verify them again."})],
        handler: handler(a2p_brands_appeal),
        ..Tool::default()
    })
}

fn a2p_brands_delete_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-brands.delete",
        title: "Delete an A2P brand",
        description: "Takes the brand off the carriers' registry, once it has no campaign under review or approved (the carriers delete those first). Its fee is not refunded, and a business that texts US numbers again registers a new brand. Twilio deletes a brand only through its support team, so it shows as deleting until it is done; a suspended brand that still has campaigns is deleted only after its suspension ends.",
        input: z::object([("id", schemas::id())]),
        output: schemas::brand(),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects", "operator_duties"],
        action_class: ActionClass::Irreversible,
        takes_away: TakesAway::Yes,
        undo: UndoRule::none("The carriers keep no deleted brand: register a new one."),
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        handler: handler(a2p_brands_delete),
        ..Tool::default()
    })
}

fn a2p_brands_requests_decide_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-brands.requests.decide",
        title: "Record how a brand's ask to the carrier's support ended",
        description: "Our Operators only, once Twilio's support answered what they filed by hand for a brand (a vetting, an appeal, a deletion): done, and the brand moves on (vetted and standard, its appeal accepted, deleted); declined, with the support team's reason, which the business sees, and the brand stays as it was, free to ask again. Done as a duty of our operations queue (operations.duties.do) it is done; a decline is said here by an Operator the business let in. Nothing is refunded here. Decided already the same way, nothing changes.",
        input: z::object([
            ("id", schemas::id()),
            ("outcome", z::enumeration(&["done", "declined"])),
            ("reason", z::string().trim().min(1).max(500).optional().describe("Why Twilio's support declined it, as they said: the business reads it.")),
        ]),
        output: schemas::brand(),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects", "operator_duties"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Twilio's support answer stands; a declined ask is made again."),
        permission: Permission { module: "phone", action: RoleAction::Edit },
        principals: PRINCIPALS.iter().copied().chain([PrincipalKind::Operator]).collect(),
        limited_object: Some(Arc::new(limited_to_id)),
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "outcome": "done"}), json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "outcome": "declined", "reason": "The brand is not eligible for secondary vetting until its identity is verified."})],
        handler: handler(a2p_brands_requests_decide),
        ..Tool::default()
    })
}

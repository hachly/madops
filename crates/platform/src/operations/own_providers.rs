// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

use madops_base::context::{CallResult, Ctx, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Param, database_now};
use madops_base::error::{Error, ErrorCode};
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::kit::{event_job_input, not_a_guess, secrets, uuidv7};
use madops_base::record::util::{ACCOUNT_PLAN_LIMIT, AccountPlanLimit, account_plan_limit, account_plan_refusal};
use madops_base::record::{db_of, invalid, not_found};
use madops_base::seams::declared::Done;
use madops_base::seams::declared::platform::{CarrierNumber, Goes, OwnProviderKind, OwnProviderService, OwnProviderVerdict, own_provider_service};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::secrets::PutSecret;
use madops_base::shared::phone::display_phone;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule, handler, WhenPaused};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::store::{NewObject, PlatformObject, create, find_here, list, save, save_scheduled_provider_health};
use crate::util::{EXAMPLE_ID, defaults, hash, id, instant, js_trim, platform_of, platform_tool, require_user};
use madops_base::json::strings;
use madops_base::json::text_of as text;

pub const OWN_PROVIDER: &str = "own-provider";
const KEYS_PURPOSE: &str = "platform.own-provider-keys";
const NUMBERS_ADD: &str = "phone.own-numbers.add";
const NUMBERS_REMOVE: &str = "phone.own-numbers.remove";
const PROVIDER_NAMES: [&str; 6] = ["twilio", "telnyx", "sip", "amazon-ses", "mailgun", "sendgrid"];

fn providers_of(kind: &str) -> &'static [&'static str] {
    if kind == "email" { &["amazon-ses", "mailgun", "sendgrid"] } else { &["twilio", "telnyx", "sip"] }
}

fn title_of(provider: &str) -> &'static str {
    match provider {
        "twilio" => "Twilio",
        "telnyx" => "Telnyx",
        "sip" => "SIP carrier",
        "amazon-ses" => "Amazon SES",
        "mailgun" => "Mailgun",
        _ => "SendGrid",
    }
}

fn needed(provider: &str) -> &'static [&'static str] {
    match provider {
        "twilio" => &["accountSid", "authToken"],
        "telnyx" | "mailgun" | "sendgrid" => &["apiKey"],
        "sip" => &["numbers"],
        _ => &["accessKeyId", "secretAccessKey"],
    }
}

fn own_provider() -> z::Schema {
    z::object([
        ("id", id()),
        ("kind", z::enumeration(&["email", "phone"])),
        ("provider", z::enumeration(&PROVIDER_NAMES)),
        ("lastFour", z::string()),
        ("domainIds", z::array(id())),
        ("numbers", z::array(z::string())),
        ("status", z::enumeration(&["healthy", "failing", "disconnected"])),
        ("accepted", z::object([("by", id()), ("at", instant()), ("wordingVersion", z::string())])),
        ("host", z::string().optional()),
    ])
}

fn place() -> z::Schema {
    z::object([("goes", z::enumeration(&["here", "nowhere", "elsewhere"])), ("to", z::string().nullable())]).nullable()
}

fn checked_provider() -> z::Schema {
    own_provider().extend([("checkedAt", instant()), ("problem", z::string().nullable())])
}

fn field(p: &PlatformObject, key: &str) -> Value {
    p.get(key).cloned().unwrap_or(Value::Null)
}

fn provider_out(p: &PlatformObject) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("id".into(), json!(p.id));
    out.insert("kind".into(), field(p, "kind"));
    out.insert("provider".into(), field(p, "provider"));
    out.insert("lastFour".into(), field(p, "lastFour"));
    out.insert("domainIds".into(), field(p, "domainIds"));
    out.insert("numbers".into(), p.get("numbers").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!([])));
    out.insert("status".into(), field(p, "status"));
    out.insert("accepted".into(), field(p, "accepted"));
    if let Some(host) = p.get("host") {
        out.insert("host".into(), host.clone());
    }
    out
}

fn checked_out(p: &PlatformObject, checked_at: Value, problem: Value) -> Value {
    let mut out = provider_out(p);
    out.insert("checkedAt".into(), checked_at);
    out.insert("problem".into(), problem);
    Value::Object(out)
}

fn account_hash(account: Option<&str>) -> Option<String> {
    account.filter(|a| !a.is_empty()).map(hash)
}

fn account_named_by(provider: &str, keys: &BTreeMap<String, String>) -> Option<String> {
    if provider == "twilio" { account_hash(Some(js_trim(keys.get("accountSid").map_or("", String::as_str)))) } else { None }
}

fn keys_of(value: Option<&Value>) -> BTreeMap<String, String> {
    value.and_then(Value::as_object).into_iter().flatten().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_owned()))).collect()
}

fn kind_of(kind: &str) -> OwnProviderKind {
    if kind == "email" { OwnProviderKind::Email } else { OwnProviderKind::Phone }
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn last_four(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    String::from_utf16_lossy(&units[units.len().saturating_sub(4)..])
}

pub async fn live_own_providers(ctx: &Ctx) -> Result<Vec<PlatformObject>, Error> {
    let all = list(db_of(ctx)?, OWN_PROVIDER, "o.data->>'status' <> 'disconnected'", &[]).await?;
    Ok(all.into_iter().filter(|p| p.sub_account_id == ctx.tenant.sub_account_id).collect())
}

fn service(ctx: &Ctx) -> Result<Arc<dyn OwnProviderService>, Error> {
    Ok(own_provider_service(&platform_of(ctx)?.seams))
}

fn sip_accounts(ctx: &Ctx) -> Result<Vec<String>, Error> {
    let platform = platform_of(ctx)?;
    Ok(madops_base::front::config::list(platform.env.get("MADOS_SIP_CARRIER_ACCOUNTS").map(String::as_str)).into_iter().map(|a| a.to_lowercase()).collect())
}

async fn carrier_limit(ctx: &Ctx, provider: &str) -> Result<AccountPlanLimit, Error> {
    if provider == "sip" && sip_accounts(ctx)?.contains(&ctx.tenant.account_id) {
        return Ok(AccountPlanLimit { limit: None, message: String::new() });
    }
    account_plan_limit(ctx, "own-carrier").await
}

async fn outside<F, Fut>(ctx: &Ctx, work: F) -> Result<Value, Error>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<Value, Error>> + Send + 'static,
{
    ctx.services.outside(Box::new(move |_| Box::pin(work())), Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::Reads) })).await
}

fn verdict_json(verdict: &OwnProviderVerdict) -> Value {
    serde_json::to_value(verdict).unwrap_or(Value::Null)
}

fn verdict_of(value: Value) -> Result<OwnProviderVerdict, Error> {
    serde_json::from_value(value).map_err(|e| Error::other(e.to_string()))
}

async fn verify_outside(ctx: &Ctx, kind: &str, provider: &str, keys: &BTreeMap<String, String>) -> Result<OwnProviderVerdict, Error> {
    let svc = service(ctx)?;
    let (kind, provider, keys, sub) = (kind_of(kind), provider.to_owned(), keys.clone(), ctx.tenant.sub_account_id.clone());
    let got = outside(ctx, move || async move { Ok(verdict_json(&svc.verify(kind, &provider, &keys, sub.as_deref()).await?)) }).await?;
    verdict_of(got)
}

fn goes_words(what: &str, number: &str, goes: &Goes) -> Option<String> {
    let number = display_phone(number, None);
    match goes {
        Goes::Here => None,
        Goes::Nowhere => Some(format!("{what} to {number} go nowhere: the carrier has no address for them.")),
        Goes::To(place) => Some(format!("{what} to {number} go to {place}, not here.")),
    }
}

fn away_words(n: &CarrierNumber) -> Vec<String> {
    match (&n.calls, &n.texts) {
        (Some(calls), Some(texts)) if calls == texts => goes_words("Calls and texts", &n.number, calls).into_iter().collect(),
        (calls, texts) => [("Calls", calls), ("Texts", texts)].into_iter().filter_map(|(what, goes)| goes_words(what, &n.number, goes.as_ref()?)).collect(),
    }
}

async fn away(ctx: &Ctx, p: &PlatformObject, held: &[CarrierNumber]) -> Result<Option<String>, Error> {
    let said: Vec<(&str, Vec<String>)> = held.iter().map(|n| (n.number.as_str(), away_words(n))).filter(|(_, words)| !words.is_empty()).collect();
    if said.is_empty() {
        return Ok(None);
    }
    let used = used_here(ctx, p).await?;
    let said: Vec<Vec<String>> = said.into_iter().filter(|(number, _)| used.iter().any(|u| u == number)).map(|(_, words)| words).collect();
    if said.is_empty() {
        return Ok(None);
    }
    let more = said.len().saturating_sub(3);
    let mut words = said.into_iter().take(3).flatten().collect::<Vec<_>>().join(" ");
    if more > 0 {
        words.push_str(&format!(" The same goes for {more} more."));
    }
    Ok(Some(words))
}

fn reason_of(verdict: &OwnProviderVerdict) -> &str {
    match verdict {
        Done::Not(refused) => &refused.reason,
        Done::Ok(_) => "",
    }
}

fn events_account(verdict: &OwnProviderVerdict) -> Option<&str> {
    match verdict {
        Done::Ok(checked) => checked.events.as_ref().map(|e| e.account.as_str()),
        Done::Not(_) => None,
    }
}

async fn connected(ctx: &Ctx, kind: &str, provider: &str) -> Result<Option<PlatformObject>, Error> {
    let existing = live_own_providers(ctx).await?.into_iter().find(|p| p.text("kind") == Some(kind) && p.text("provider") == Some(provider));
    match existing {
        None => Ok(None),
        Some(existing) => find_here(ctx, OWN_PROVIDER, &existing.id, true, false).await,
    }
}

enum PutBack {
    Forget(Option<String>),
    Verify(String, BTreeMap<String, String>, Option<String>),
}

async fn put_back(ctx: &Ctx, back: PutBack) {
    let Ok(svc) = service(ctx) else { return };
    let _ = match back {
        PutBack::Forget(sub) => svc.forget("sip", sub.as_deref()).await,
        PutBack::Verify(kind, keys, sub) => svc.verify(kind_of(&kind), "sip", &keys, sub.as_deref()).await.map(|_| ()),
    };
}

async fn connect_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut trunk: Option<PutBack> = None;
    let done = connect_kept(&input, &ctx, &mut trunk).await;
    if done.is_err() {
        if let Some(back) = trunk {
            put_back(&ctx, back).await;
        }
    }
    done
}

async fn connect_kept(input: &Value, ctx: &Ctx, trunk: &mut Option<PutBack>) -> Result<Value, Error> {
    let kind = text(input, "kind").to_owned();
    let provider = text(input, "provider").to_owned();
    let keys = keys_of(input.get("keys"));
    let title = title_of(&provider);
    if !providers_of(&kind).contains(&provider.as_str()) {
        return Err(invalid("provider", format!("{title} is not a {kind} provider.")).into());
    }
    let missing: Vec<&str> = needed(&provider).iter().copied().filter(|name| utf16_len(js_trim(keys.get(*name).map_or("", String::as_str))) < 8).collect();
    if !missing.is_empty() {
        let verb = if missing.len() == 1 { "is" } else { "are" };
        return Err(invalid("keys", format!("{title} rejected the keys: {} {verb} missing or too short.", missing.join(", "))).into());
    }
    let domain_ids = input.get("domainIds").cloned().unwrap_or_else(|| json!([]));
    let db = db_of(ctx)?;
    let held = connected(ctx, &kind, &provider).await?;
    let sealed = match held.as_ref().and_then(|h| h.text("secretId").filter(|s| !s.is_empty()).map(str::to_owned)) {
        Some(secret_id) => secrets::get(db, &secret_id, KEYS_PURPOSE).await?,
        None => None,
    };
    let held_keys: Option<BTreeMap<String, String>> = match &sealed {
        Some(sealed) => Some(keys_of(Some(&serde_json::from_str::<Value>(sealed).map_err(|e| Error::other(e.to_string()))?))),
        None => None,
    };
    if let (Some(held), Some(held_keys_value)) = (&held, &held_keys) {
        if same_value(&json!(held_keys_value), input.get("keys").unwrap_or(&Value::Null)) && same_value(&field(held, "domainIds"), &domain_ids) {
            if provider == "sip" {
                let again = verify_outside(ctx, &kind, &provider, &keys).await?;
                if let Done::Not(refused) = &again {
                    return Err(invalid("keys", format!("{title} rejected the keys: {}", refused.reason)).into());
                }
            }
            return Ok(kept(ctx, Value::Object(provider_out(held))));
        }
    }
    let carrier = if kind == "phone" { Some(carrier_limit(ctx, &provider).await?) } else { None };
    let limited = carrier.as_ref().is_some_and(|c| c.limit.is_some());
    let carrier_message = carrier.as_ref().map(|c| c.message.clone()).unwrap_or_default();
    let mut held_account: Option<String> = match &held {
        None => None,
        Some(h) => match h.text("accountHash") {
            Some(hash) => Some(hash.to_owned()),
            None => held_keys.as_ref().and_then(|k| account_named_by(h.text("provider").unwrap_or(""), k)),
        },
    };
    let named = account_named_by(&provider, &keys);
    if limited && (held.is_none() || (named.is_some() && named != held_account)) {
        return Err(account_plan_refusal("provider", &carrier_message).into());
    }
    let old_keys = if limited && held_account.is_none() { held_keys.clone() } else { None };
    let sub = ctx.tenant.sub_account_id.clone();
    if provider == "sip" {
        *trunk = match (&held, &held_keys) {
            (None, _) => Some(PutBack::Forget(sub.clone())),
            (Some(_), None) => None,
            (Some(_), Some(k)) => Some(PutBack::Verify(kind.clone(), k.clone(), sub.clone())),
        };
    }
    let svc = service(ctx)?;
    let (k1, p1, keys1, old1, sub1) = (kind_of(&kind), provider.clone(), keys.clone(), old_keys.clone(), sub.clone());
    let both = outside(ctx, move || async move {
        let verdict = svc.verify(k1, &p1, &keys1, sub1.as_deref());
        let old = async {
            match &old1 {
                None => Ok(None),
                Some(old) => svc.verify(k1, &p1, old, sub1.as_deref()).await.map(Some),
            }
        };
        let (verdict, old) = futures::future::join(verdict, old).await;
        Ok(json!([verdict_json(&verdict?), old?.as_ref().map_or(Value::Null, verdict_json)]))
    })
    .await?;
    let verdict = verdict_of(both.get(0).cloned().unwrap_or(Value::Null))?;
    let old = match both.get(1) {
        None | Some(Value::Null) => None,
        Some(value) => Some(verdict_of(value.clone())?),
    };
    if let Some(old) = &old {
        held_account = match old {
            Done::Ok(_) => account_hash(events_account(old)),
            Done::Not(_) => None,
        };
    }
    let checked = match &verdict {
        Done::Not(_) => return Err(invalid("keys", format!("{title} rejected the keys: {}", reason_of(&verdict))).into()),
        Done::Ok(checked) => checked.clone(),
    };
    let account = if kind == "phone" { account_hash(events_account(&verdict)).or_else(|| named.clone()) } else { None };
    let before = connected(ctx, &kind, &provider).await?;
    if limited && (before.as_ref().map(|b| &b.id) != held.as_ref().map(|h| &h.id) || account.is_none() || account != held_account) {
        return Err(account_plan_refusal("provider", &carrier_message).into());
    }
    let secret_id = secrets::put(db, PutSecret { purpose: KEYS_PURPOSE.into(), value: stringify(input.get("keys").unwrap_or(&Value::Null)), sub_account_id: None }).await?;
    let id = before.as_ref().map_or_else(uuidv7, |b| b.id.clone());
    let numbers: Vec<String> = if kind == "phone" { checked.numbers.clone() } else { Vec::new() };
    let before_numbers = before.as_ref().map(|b| strings(b.get("numbers"))).unwrap_or_default();
    let mut channel_account_ids: Vec<String> = if checked.lines.is_none() { before.as_ref().map(|b| strings(b.get("channelAccountIds"))).unwrap_or_default() } else { Vec::new() };
    if kind == "phone" {
        let mut add = Map::new();
        add.insert("ownProviderId".into(), json!(id));
        add.insert("provider".into(), json!(provider));
        add.insert("numbers".into(), json!(numbers));
        if let Some(lines) = &checked.lines {
            add.insert("lines".into(), serde_json::to_value(lines).unwrap_or(Value::Null));
        }
        if let Some(events) = &checked.events {
            add.insert("events".into(), serde_json::to_value(events).unwrap_or(Value::Null));
        }
        let tools = ctx.tools();
        match tools.call(NUMBERS_ADD, Value::Object(add)).await? {
            CallResult::Ok { data, .. } => {
                for n in data.get("numbers").and_then(Value::as_array).into_iter().flatten() {
                    let nid = n.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                    if !channel_account_ids.contains(&nid) {
                        channel_account_ids.push(nid);
                    }
                }
            }
            CallResult::Err(error) if error.code == ErrorCode::UnknownTool => {
                for number in numbers.iter().filter(|n| !before_numbers.contains(n)) {
                    let input = json!({ "channel": "sms", "name": number, "credentials": { "number": number, "abilities": "sms,mms,voice" } });
                    let made = tools.call("channel-accounts.connect", input).await?.into_result()?;
                    if let Some(first) = made.get("connected").and_then(Value::as_array).and_then(|c| c.first()).and_then(|c| c.get("id")).and_then(Value::as_str) {
                        channel_account_ids.push(first.to_owned());
                    }
                }
            }
            CallResult::Err(error) => return Err(error.into()),
        }
    }
    let all: String = needed(&provider).iter().map(|key| keys.get(*key).cloned().unwrap_or_default()).collect();
    let now = iso_ms(ctx.now());
    let checked_at = iso_ms(database_now(db).await?);
    let accepted = json!({ "by": require_user(&ctx.tenant)?, "at": now, "wordingVersion": input.get("accepted").and_then(|a| a.get("wordingVersion")).cloned().unwrap_or(json!("")) });
    if let Some(before) = before {
        let mut data = before.data_map();
        data.insert("lastFour".into(), json!(last_four(&all)));
        data.insert("secretId".into(), json!(secret_id));
        data.insert("domainIds".into(), domain_ids);
        let shown_numbers: Vec<String> = if checked.lines.is_none() {
            let mut merged = before_numbers.clone();
            for n in &numbers {
                if !merged.contains(n) {
                    merged.push(n.clone());
                }
            }
            merged
        } else {
            numbers.clone()
        };
        data.insert("numbers".into(), json!(shown_numbers));
        data.insert("channelAccountIds".into(), json!(channel_account_ids));
        data.insert("status".into(), json!("healthy"));
        data.insert("problem".into(), json!(away(ctx, &before, &checked.held).await?));
        data.insert("accepted".into(), accepted);
        data.insert("checkedAt".into(), json!(checked_at));
        data.insert("accountHash".into(), json!(account));
        if let Some(host) = &checked.host {
            data.insert("host".into(), json!(host));
        }
        return Ok(Value::Object(provider_out(&save(ctx, &before, Value::Object(data)).await?)));
    }
    let mut data = Map::new();
    data.insert("kind".into(), json!(kind));
    data.insert("provider".into(), json!(provider));
    data.insert("lastFour".into(), json!(last_four(&all)));
    data.insert("secretId".into(), json!(secret_id));
    data.insert("domainIds".into(), domain_ids);
    data.insert("numbers".into(), json!(numbers));
    data.insert("channelAccountIds".into(), json!(channel_account_ids));
    data.insert("status".into(), json!("healthy"));
    data.insert("problem".into(), Value::Null);
    data.insert("accepted".into(), accepted);
    data.insert("checkedAt".into(), json!(checked_at));
    data.insert("accountHash".into(), json!(account));
    if let Some(host) = &checked.host {
        data.insert("host".into(), json!(host));
    }
    Ok(Value::Object(provider_out(&create(ctx, NewObject::new(OWN_PROVIDER, Value::Object(data)).with_id(id)).await?)))
}

async fn keys_held(ctx: &Ctx, p: &PlatformObject) -> Result<BTreeMap<String, String>, Error> {
    match secrets::get(db_of(ctx)?, p.text("secretId").unwrap_or(""), KEYS_PURPOSE).await? {
        Some(sealed) => Ok(keys_of(Some(&serde_json::from_str::<Value>(&sealed).map_err(|e| Error::other(e.to_string()))?))),
        None => Ok(BTreeMap::new()),
    }
}

async fn chosen_from(ctx: &Ctx, id: &str, lock: bool) -> Result<PlatformObject, Error> {
    let p = find_here(ctx, OWN_PROVIDER, id, lock, false).await?.filter(|p| p.text("status") != Some("disconnected") && p.text("secretId").is_some());
    let Some(p) = p else { return Err(not_found().into()) };
    if p.text("provider") != Some("twilio") {
        return Err(invalid("id", format!("Numbers are chosen in a Twilio account; {}'s are all used here.", title_of(p.text("provider").unwrap_or("")))).into());
    }
    Ok(p)
}

fn says(p: &PlatformObject, verdict: &OwnProviderVerdict) -> Error {
    invalid("id", format!("{} says: {}", title_of(p.text("provider").unwrap_or("")), reason_of(verdict))).into()
}

async fn used_here(ctx: &Ctx, p: &PlatformObject) -> Result<Vec<String>, Error> {
    let ids = strings(p.get("channelAccountIds"));
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let listed = ctx.tools().call("channel-accounts.list", json!({ "channel": "sms" })).await?.into_result()?;
    let ours = |c: &&Value| c["id"].as_str().is_some_and(|id| ids.iter().any(|i| i == id));
    Ok(listed["channelAccounts"].as_array().into_iter().flatten().filter(ours).filter_map(|c| c["address"].as_str().map(str::to_owned)).collect())
}

async fn numbers_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let p = chosen_from(&ctx, text(&input, "id"), false).await?;
    let used = used_here(&ctx, &p).await?;
    let verdict = verify_outside(&ctx, "phone", "twilio", &keys_held(&ctx, &p).await?).await?;
    let Done::Ok(checked) = &verdict else { return Err(says(&p, &verdict)) };
    let place = |goes: &Option<Goes>| match goes {
        None => Value::Null,
        Some(Goes::Here) => json!({ "goes": "here", "to": null }),
        Some(Goes::Nowhere) => json!({ "goes": "nowhere", "to": null }),
        Some(Goes::To(to)) => json!({ "goes": "elsewhere", "to": to }),
    };
    let numbers: Vec<Value> =
        checked.held.iter().map(|n| json!({ "number": n.number, "used": used.contains(&n.number), "calls": place(&n.calls), "texts": place(&n.texts), "moves": n.moves })).collect();
    Ok(json!({ "numbers": numbers }))
}

async fn choose_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let first = chosen_from(&ctx, text(&input, "id"), false).await?;
    let chosen = strings(input.get("numbers"));
    let (keys, used) = (keys_held(&ctx, &first).await?, used_here(&ctx, &first).await?);
    let (svc, sub, chosen_too) = (service(&ctx)?, ctx.tenant.sub_account_id.clone(), chosen.clone());
    let verdict = outside(&ctx, move || async move {
        let mut verdict = svc.verify(OwnProviderKind::Phone, "twilio", &keys, sub.as_deref()).await?;
        if let Done::Ok(checked) = &mut verdict
            && chosen_too.iter().all(|number| checked.held.iter().any(|n| n.number == *number))
        {
            let to_point: Vec<String> = checked.held.iter().filter(|n| chosen_too.contains(&n.number) && !(used.contains(&n.number) && away_words(n).is_empty())).map(|n| n.number.clone()).collect();
            if !to_point.is_empty() {
                if let Err(error) = svc.point_here("twilio", &keys, &to_point).await {
                    madops_base::front::log::report_error("platform.own-provider-numbers", &error.to_string());
                    return Ok(verdict_json(&Done::refused("not every number could be set. Choose them again to finish.")));
                }
            }
            checked.numbers = to_point;
        }
        Ok(verdict_json(&verdict))
    })
    .await?;
    let verdict = verdict_of(verdict)?;
    let Done::Ok(checked) = &verdict else { return Err(says(&first, &verdict)) };
    if let Some(number) = chosen.iter().find(|number| !checked.held.iter().any(|n| n.number == **number)) {
        return Err(invalid("numbers", format!("{} is not in this Twilio account.", display_phone(number, None))).into());
    }
    let p = chosen_from(&ctx, &first.id, true).await?;
    if p.text("secretId") != first.text("secretId") {
        return Err(invalid("id", "Its keys were changed meanwhile; choose the numbers again.").into());
    }
    if checked.numbers.is_empty() {
        return Ok(kept(&ctx, Value::Object(provider_out(&p))));
    }
    let mut add = Map::new();
    add.insert("ownProviderId".into(), json!(p.id));
    add.insert("provider".into(), json!("twilio"));
    add.insert("numbers".into(), json!(checked.numbers));
    if let Some(events) = &checked.events {
        add.insert("events".into(), serde_json::to_value(events).unwrap_or(Value::Null));
    }
    let added = ctx.tools().call(NUMBERS_ADD, Value::Object(add)).await?.into_result()?;
    let mut data = p.data_map();
    let mut with = |key: &str, more: Vec<String>| {
        let mut all = strings(p.get(key));
        all.extend(more.into_iter().filter(|m| !strings(p.get(key)).contains(m)));
        data.insert(key.into(), json!(all));
    };
    with("numbers", checked.numbers.clone());
    with("channelAccountIds", added["numbers"].as_array().into_iter().flatten().filter_map(|n| n["id"].as_str().map(str::to_owned)).collect());
    let still: Vec<CarrierNumber> = checked.held.iter().filter(|n| !checked.numbers.contains(&n.number)).cloned().collect();
    data.insert("status".into(), json!("healthy"));
    data.insert("problem".into(), json!(away(&ctx, &p, &still).await?));
    Ok(Value::Object(provider_out(&save(&ctx, &p, Value::Object(data)).await?)))
}

async fn check_health(ctx: &Ctx, id: &str) -> Result<Value, Error> {
    let Some(first) = find_here(ctx, OWN_PROVIDER, id, false, false).await? else { return Err(not_found().into()) };
    let first_secret = first.text("secretId").map(str::to_owned);
    if first.text("status") == Some("disconnected") || first_secret.is_none() {
        return Ok(kept(ctx, checked_out(&first, field(&first, "checkedAt"), field(&first, "problem"))));
    }
    let keys = keys_held(ctx, &first).await?;
    let verdict = verify_outside(ctx, first.text("kind").unwrap_or(""), first.text("provider").unwrap_or(""), &keys).await?;
    let Some(p) = find_here(ctx, OWN_PROVIDER, id, true, false).await? else { return Err(not_found().into()) };
    if p.text("status") == Some("disconnected") || p.text("secretId").map(str::to_owned) != first_secret {
        return Ok(kept(ctx, checked_out(&p, field(&p, "checkedAt"), field(&p, "problem"))));
    }
    let observation = db_of(ctx)?.query("SELECT platform_note_own_provider_check($1) AS checked_at", &[Param::from(id)]).await?;
    let Some(now) = observation.first().and_then(|r| r.ms("checked_at")).map(iso_ms) else { return Err(not_found().into()) };
    let healthy = matches!(verdict, Done::Ok(_));
    let status = if healthy { "healthy" } else { "failing" };
    let problem = match &verdict {
        Done::Ok(checked) => away(ctx, &p, &checked.held).await?,
        Done::Not(_) => Some(format!("{} says: {}", title_of(p.text("provider").unwrap_or("")), reason_of(&verdict))),
    };
    let problem_value = problem.as_ref().map_or(Value::Null, |p| json!(p));
    if p.text("status") == Some(status) && field(&p, "problem") == problem_value {
        return Ok(kept(ctx, checked_out(&p, json!(now), problem_value)));
    }
    let tools = ctx.tools();
    let told = if healthy && p.text("status") == Some(status) { Vec::new() } else { strings(p.get("channelAccountIds")) };
    for channel_account_id in told {
        let mut report = Map::new();
        report.insert("channelAccountId".into(), json!(channel_account_id));
        report.insert("status".into(), json!(status));
        if let Some(problem) = problem.as_ref().filter(|_| !healthy) {
            report.insert("reason".into(), json!(problem));
        }
        if let CallResult::Err(error) = tools.call("channel-accounts.health.report", Value::Object(report)).await? {
            if error.code != ErrorCode::NotFound && error.code != ErrorCode::InvalidInput {
                return Err(error.into());
            }
        }
    }
    let saved = if ctx.tenant.principal.kind == PrincipalKind::System {
        save_scheduled_provider_health(ctx, &p, status, problem.as_deref()).await?
    } else {
        let mut data = p.data_map();
        data.insert("status".into(), json!(status));
        data.insert("problem".into(), problem_value.clone());
        data.insert("checkedAt".into(), json!(now));
        save(ctx, &p, Value::Object(data)).await?
    };
    Ok(checked_out(&saved, json!(now), problem_value))
}

async fn check_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    check_health(&ctx, text(&input, "id")).await
}

async fn next_check(ctx: &Ctx, id: &str, in_ms: i64, tool: &str) -> Result<(), Error> {
    let mut event = ScheduledEventInput::new(format!("own-provider-health:{id}"), "own-providers.health-due", EventAt::Ms(ctx.now() + in_ms));
    event.record_kind = Some(OWN_PROVIDER.into());
    event.record_id = Some(id.to_owned());
    event.data = Some(Map::new());
    event.now = Some(ctx.now());
    event.tool = Some(tool.into());
    schedule_event(db_of(ctx)?, &event).await?;
    Ok(())
}

async fn recheck(input: Value, ctx: Ctx, tool: &'static str) -> Result<Value, Error> {
    let id = input.get("recordId").and_then(Value::as_str).map(str::to_owned);
    let db = db_of(&ctx)?;
    let due = input.get("type").and_then(Value::as_str) == Some("own-providers.health-due") && input.get("recordKind").and_then(Value::as_str) == Some(OWN_PROVIDER);
    let Some(id) = id.filter(|_| due) else { return Ok(kept(&ctx, json!({ "checked": false }))) };
    if !take_due(db, text(&input, "eventId")).await? {
        return Ok(kept(&ctx, json!({ "checked": false })));
    }
    let p = find_here(&ctx, OWN_PROVIDER, &id, false, false).await?;
    let Some(_) = p.filter(|p| p.sub_account_id == ctx.tenant.sub_account_id && p.text("status") != Some("disconnected") && p.text("secretId").is_some_and(|s| !s.is_empty())) else {
        return Ok(kept(&ctx, json!({ "checked": false })));
    };
    next_check(&ctx, &id, 15 * 60_000, tool).await?;
    check_health(&ctx, &id).await?;
    next_check(&ctx, &id, 24 * 60 * 60_000, tool).await?;
    Ok(json!({ "checked": true }))
}

async fn recheck_sub(input: Value, ctx: Ctx) -> Result<Value, Error> {
    recheck(input, ctx, "own-providers.recheck").await
}

async fn recheck_account(input: Value, ctx: Ctx) -> Result<Value, Error> {
    recheck(input, ctx, "own-providers.account-recheck").await
}

async fn failure_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input.get("recordId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let Some(id) = id.filter(|_| input.get("type").and_then(Value::as_str) == Some("provider.credentials-refused")) else { return Ok(kept(&ctx, json!({ "queued": false }))) };
    let record_kind = input.get("recordKind").and_then(Value::as_str);
    let p = live_own_providers(&ctx).await?.into_iter().find(|provider| {
        if record_kind == Some(OWN_PROVIDER) {
            provider.id == id
        } else {
            record_kind == Some("channel-account") && provider.text("kind") == Some("phone") && strings(provider.get("channelAccountIds")).contains(&id)
        }
    });
    let Some(p) = p else { return Ok(kept(&ctx, json!({ "queued": false }))) };
    let mut event = ScheduledEventInput::new(format!("own-provider-failure:{}", p.id), "own-providers.health-due", EventAt::Ms(ctx.now()));
    event.record_kind = Some(OWN_PROVIDER.into());
    event.record_id = Some(p.id.clone());
    event.data = Some(Map::new());
    event.now = Some(ctx.now());
    event.tool = Some("own-providers.recheck".into());
    schedule_event(db_of(&ctx)?, &event).await?;
    Ok(kept(&ctx, json!({ "queued": true })))
}

async fn disconnect_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(p) = find_here(&ctx, OWN_PROVIDER, text(&input, "id"), true, false).await? else { return Err(not_found().into()) };
    if p.text("status") == Some("disconnected") {
        return Ok(kept(&ctx, Value::Object(provider_out(&p))));
    }
    if p.text("provider") == Some("sip") {
        let svc = service(&ctx)?;
        let sub = ctx.tenant.sub_account_id.clone();
        outside(&ctx, move || async move {
            svc.forget("sip", sub.as_deref()).await?;
            Ok(Value::Null)
        })
        .await?;
    }
    if let Some(secret_id) = p.text("secretId") {
        secrets::delete(db_of(&ctx)?, secret_id).await?;
    }
    let tools = ctx.tools();
    let removed = if p.text("kind") == Some("phone") { Some(tools.call(NUMBERS_REMOVE, json!({ "ownProviderId": p.id })).await?) } else { None };
    if let Some(CallResult::Err(error)) = &removed {
        if error.code != ErrorCode::UnknownTool {
            return Err(error.clone().into());
        }
    }
    if !removed.as_ref().is_some_and(CallResult::ok) {
        for channel in strings(p.get("channelAccountIds")) {
            if let CallResult::Err(error) = tools.call("channel-accounts.disconnect", json!({ "id": channel })).await? {
                if error.code != ErrorCode::NotFound && error.code != ErrorCode::UnknownTool {
                    return Err(error.into());
                }
            }
        }
    }
    let mut data = p.data_map();
    data.insert("status".into(), json!("disconnected"));
    data.insert("secretId".into(), Value::Null);
    let saved = save(&ctx, &p, Value::Object(data)).await?;
    Ok(Value::Object(provider_out(&saved)))
}

fn allowed(limit: &AccountPlanLimit) -> Value {
    if limit.limit.is_none() { json!({ "allowed": true, "message": null }) } else { json!({ "allowed": false, "message": limit.message }) }
}

async fn list_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let all: Vec<PlatformObject> = list(db, OWN_PROVIDER, "true", &[]).await?.into_iter().filter(|p| p.sub_account_id == ctx.tenant.sub_account_id).collect();
    let kind = input.get("kind").and_then(Value::as_str);
    let with_disconnected = input.get("includeDisconnected") == Some(&Value::Bool(true));
    let shown: Vec<&PlatformObject> = all.iter().filter(|p| (kind.is_none() || p.text("kind") == kind) && (with_disconnected || p.text("status") != Some("disconnected"))).collect();
    let mut last: BTreeMap<String, String> = BTreeMap::new();
    if !shown.is_empty() {
        let ids: Vec<String> = shown.iter().map(|p| p.id.clone()).collect();
        let seen = db
            .query("SELECT provider_id, checked_at FROM platform_own_provider_observations WHERE provider_id = ANY($1::uuid[]) AND account_id = $2", &[Param::from(ids), Param::from(ctx.tenant.account_id.as_str())])
            .await?;
        for row in &seen {
            if let Some(ms) = row.ms("checked_at") {
                last.insert(row.string("provider_id"), iso_ms(ms));
            }
        }
    }
    let carrier = account_plan_limit(&ctx, "own-carrier").await?;
    let sip = carrier_limit(&ctx, "sip").await?;
    let providers: Vec<Value> = shown
        .iter()
        .map(|p| {
            let recorded = p.text("checkedAt").unwrap_or("");
            let checked_at = match last.get(&p.id) {
                Some(observed) if !observed.is_empty() && observed.as_str() > recorded => json!(observed),
                _ => field(p, "checkedAt"),
            };
            checked_out(p, checked_at, field(p, "problem"))
        })
        .collect();
    Ok(json!({ "providers": providers, "ownCarrier": allowed(&carrier), "sipCarrier": allowed(&sip) }))
}

fn recheck_tool(scope: ToolScope) -> Tool {
    let account = scope == ToolScope::Account;
    platform_tool(Tool {
        name: if account { "own-providers.account-recheck" } else { "own-providers.recheck" },
        scope,
        title: if account { "Recheck the Account's own provider" } else { "Recheck a business's own provider" },
        description: "Use this to check a business's connected provider after a failure or when its regular health check is due.",
        input: due_event(),
        output: z::object([("checked", z::boolean())]),
        tables: vec!["platform_objects"],
        principals: vec![PrincipalKind::System],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("The provider's current health is observed again at the next check."),
        permission: Permission { module: "settings", action: RoleAction::View },
        platform_calls: if account { vec![] } else { vec!["channel-accounts.health.report", "channel-accounts.list"] },
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "own-providers.health-due", "recordKind": OWN_PROVIDER, "recordId": EXAMPLE_ID, "data": {}, "activityId": null, "occurredAt": "2026-11-24T00:00:00.000Z" })],
        handler: if account { handler(recheck_account) } else { handler(recheck_sub) },
        ..defaults()
    })
}

pub fn tools() -> Vec<Tool> {
    let keys_sensitive = || Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments));
    vec![
        platform_tool(Tool {
            name: "own-providers.connect",
            title: "Connect the Account's own provider",
            description: "Connects your own email or phone provider by its keys. The provider checks the keys first; they are kept sealed and only their last four characters are ever shown again. A Telnyx account's and a SIP carrier's numbers become Channel accounts here. A Twilio account is only read: choose its numbers next, with own-providers.numbers.list and own-providers.numbers.choose. A SIP carrier (provider sip) takes keys carrier, one of those we take calls from (zadarma, didww, flynumber, twilio-sip; we add others on request), numbers (E.164, by commas), and for didww, which signs its calls, username and password (12 characters at least) set at the carrier too; calls are taken only from that carrier's own addresses. The answer's host is where the carrier sends each number's calls, as sip:<number>@<host>, and an AI agent put on a number answers them (calls come in only). Your own carrier (Twilio, Telnyx or a SIP carrier) is an Agency Plan feature, and a SIP carrier also for an Account the install lists: on a Plan without it (Free, Studio) a new one is refused, naming the Plan that has it, and texts and calls go through ours, paid from the Wallet; one already connected here keeps working and takes new keys for the same carrier account (its Twilio account SID, its Telnyx organization). Connecting a provider already connected here with the same keys changes nothing; with other keys it updates its credentials. Keys are a Sensitive action for an internal agent.",
            input: z::object([
                ("kind", z::enumeration(&["email", "phone"])),
                ("provider", z::enumeration(&PROVIDER_NAMES)),
                ("keys", not_a_guess(z::record(z::string(), z::string()))),
                ("accepted", z::object([("wordingVersion", z::string().min(1))]).optional().describe("No longer needed.")),
                ("domainIds", z::array(id()).optional()),
            ]),
            output: own_provider(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            sensitive: keys_sensitive(),
            permission: Permission { module: "settings", action: RoleAction::ManageSettings },
            includes: vec![NUMBERS_ADD, "channel-accounts.connect", "channel-accounts.list", ACCOUNT_PLAN_LIMIT],
            examples: vec![json!({ "kind": "email", "provider": "mailgun", "keys": { "apiKey": "key-0123456789abcdef" } })],
            handler: handler(connect_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "own-providers.numbers.list",
            title: "List what an own Twilio account holds",
            description: "Every number of your own connected Twilio account: whether it is used here, and where its calls and its texts go now (here, nowhere, or elsewhere with the address or tool), null for what the number can't do. moves names other numbers whose texts would also go elsewhere if you used this one here, because they share a Messaging Service at Twilio. It changes nothing.",
            input: z::object([("id", id())]),
            output: z::object([(
                "numbers",
                z::array(z::object([("number", z::string()), ("used", z::boolean()), ("calls", place()), ("texts", place()), ("moves", z::array(z::string()))])),
            )]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "settings", action: RoleAction::View },
            includes: vec!["channel-accounts.list"],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(numbers_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "own-providers.numbers.choose",
            title: "Use an own Twilio account's numbers here",
            description: "Has the calls and texts of these numbers of your own connected Twilio account come here, and makes each a number here. Only the numbers you name change, and those own-providers.numbers.list names under moves. A number another tool answers stops reaching that tool, so read the list first. Numbers already used here stay used.",
            input: z::object([("id", id()), ("numbers", z::array(z::string().regex(r"^\+[1-9][0-9]{6,14}$", None)).min(1).max(1000))]),
            output: own_provider(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("Twilio sends the numbers here now: change a number's addresses at Twilio to send it elsewhere again."),
            permission: Permission { module: "settings", action: RoleAction::ManageSettings },
            includes: vec![NUMBERS_ADD, "channel-accounts.list"],
            examples: vec![json!({ "id": EXAMPLE_ID, "numbers": ["+12025550190"] })],
            handler: handler(choose_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "own-providers.check",
            title: "Check an own provider's health",
            description: "Asks your own provider again whether its keys work, and answers whether it is healthy, when it was checked and what is wrong when it is not. What the provider answers stands: a failing provider's numbers stop sending with its reason until it is healthy again. It changes nothing at the provider: a number whose calls or texts go elsewhere is named, and left there.",
            input: z::object([("id", id())]),
            output: checked_provider(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("A provider's health is what it answered; the next check changes it."),
            permission: Permission { module: "settings", action: RoleAction::View },
            includes: vec!["channel-accounts.health.report", "channel-accounts.list"],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(check_handler),
            ..defaults()
        }),
        recheck_tool(ToolScope::SubAccount),
        recheck_tool(ToolScope::Account),
        platform_tool(Tool {
            name: "own-providers.failure.check",
            title: "Check rejected provider credentials",
            description: "Use this to queue a credential check after an own provider rejects authentication for a delivery.",
            scope: ToolScope::SubAccount,
            input: event_job_input(),
            output: z::object([("queued", z::boolean())]),
            principals: vec![PrincipalKind::System],
            on_events: vec!["provider.credentials-refused"],
            when_paused: Some(WhenPaused::Hold),
            permission: Permission { module: "settings", action: RoleAction::View },
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("The next health check observes the provider again."),
            tables: vec!["platform_objects"],
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "provider.credentials-refused", "recordKind": OWN_PROVIDER, "recordId": EXAMPLE_ID })],
            handler: handler(failure_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "own-providers.disconnect",
            title: "Disconnect an own provider",
            description: "Disconnects your own provider and deletes its keys; messages go through ours again, and an own carrier's numbers are closed here, their conversations kept. Connect it again with its keys to bring them back.",
            input: z::object([("id", id())]),
            output: own_provider(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            sensitive: keys_sensitive(),
            permission: Permission { module: "settings", action: RoleAction::ManageSettings },
            includes: vec![NUMBERS_REMOVE, "channel-accounts.disconnect"],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(disconnect_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "own-providers.list",
            title: "List the Account's own providers",
            description: "The own email and phone providers connected here, healthy or not (disconnected ones too with includeDisconnected): which provider, the domains or numbers it serves, its health and who accepted it. Never their keys. Email from a domain an own email provider serves goes through it. With them, whether a new own carrier (Twilio or Telnyx) may be connected here: the Account's Plan has it (Agency), or nothing limits it; when not, the refusal naming the Plan that has it. sipCarrier says the same for a SIP carrier, which an Account the install lists may connect on any Plan.",
            input: z::object([("kind", z::enumeration(&["email", "phone"]).optional()), ("includeDisconnected", z::boolean().optional())]),
            output: z::object([
                ("providers", z::array(checked_provider())),
                ("ownCarrier", z::object([("allowed", z::boolean()), ("message", z::string().nullable())])),
                ("sipCarrier", z::object([("allowed", z::boolean()), ("message", z::string().nullable())])),
            ]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "settings", action: RoleAction::View },
            includes: vec![ACCOUNT_PLAN_LIMIT],
            examples: vec![json!({}), json!({ "kind": "email" })],
            handler: handler(list_handler),
            ..defaults()
        }),
    ]
}

pub fn wire_service(platform: &madops_base::Platform) {
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        madops_base::seams::declared::platform::put_own_provider_service(&platform.seams, Arc::new(madops_base::seams::declared::platform::bridged::BridgedOwnProviders::new(bridge, &platform.seams)));
    }
    #[cfg(not(feature = "harness"))]
    let _ = platform;
}

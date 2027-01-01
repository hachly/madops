// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::seams::engine;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, CostEstimate, GuidePrice, Permission, RoleAction, Spends, Tool, ToolScope, UndoRule, handler, WhenPaused};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};
use madops_base::context::{BusinessEventInput, CallResult, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::kit::{UsageWhere, not_a_guess, record_usage};
use madops_base::record::{Place, acting_user, db_of, invalid, not_found, one, place_of, read_phones, typed_phone};
use madops_base::runtime::CallOptions;
use madops_base::seams::engine::{EnqueueSend, enqueue_send};
use madops_base::shared::js::byte_of_unit;
use madops_base::shared::phone::{is_e164, normalise_phone};
use madops_base::shared::text_segments::{TEXT_ITEM, text_charge, text_item};
use madops_base::shared::wallet_refusal::{UNPRICED, wallet_not_sent};
use madops_base::tenant::TenantContext;
use madops_base::tool::{HeldReservation, ReserveRequest, Surface};
use sha2::{Digest, Sha256};
use crate::assistant::agent::{assistant_tenant, grant_for};
use crate::assistant::shapes::DISPATCH_CODE_TRIES;
use crate::gateway::hex;
use crate::items::{AiPlace, Item, NewItem, SaveOptions, create_item, find_item, list_items, save_item, secret_of};
use crate::refusals::js_len;
use crate::shapes::js_trim;
use crate::agents::store::ids_of as strings_of;

const CODE_TTL_MS: i64 = 10 * 60 * 1000;
const PURPOSE: &str = "informational:assistant";
const TEXT_KIND: &str = "dispatch-text";
const TEXT_LIMIT: usize = 1_600;
const HANDLED_KEPT: usize = 50;
const SEND_TOOL: &str = "assistant.messages.send";
const LINKED_GRACE_MS: i64 = 5_000;
const SMS_ESTIMATE: &str = "phone.sms.estimate";
const NO_NUMBER: &str = "This Sub-account has no number that texts your phone in a way you can text back to, so no code can reach you; buy one that does first.";

#[derive(Clone)]
struct Address {
    channel: &'static str,
    address: String,
    own_account: Option<bool>,
}

impl Address {
    fn value(&self) -> Value {
        let mut out = serde_json::Map::new();
        out.insert("channel".into(), json!(self.channel));
        out.insert("address".into(), json!(self.address));
        if let Some(own) = self.own_account {
            out.insert("ownAccount".into(), json!(own));
        }
        Value::Object(out)
    }
}

fn hash_of(salt: &str, code: &str) -> String {
    hex(&Sha256::digest(format!("{salt}:{}", js_trim(code)).as_bytes()))
}

fn aiplace(place: &Place) -> AiPlace {
    AiPlace::from(place)
}

fn phone_of(raw: &str) -> String {
    normalise_phone(raw, None).unwrap_or_else(|| raw.to_owned())
}

async fn texting_from(ctx: &Ctx, phone: &str) -> Result<Result<Address, String>, Error> {
    let picked = ctx.tools().call(SMS_ESTIMATE, json!({ "body": "", "to": phone, "replies": true })).await?;
    match picked {
        CallResult::Ok { data, .. } => {
            let from = &data["from"];
            let (Some(number), Some(account)) = (from.get("number").and_then(Value::as_str), from.get("channelAccountId").and_then(Value::as_str)) else {
                return Ok(Err(NO_NUMBER.into()));
            };
            let checked = ctx.tools().call(SMS_ESTIMATE, json!({ "body": "", "to": phone, "channelAccountId": account, "replies": true })).await?;
            let verdict = match checked {
                CallResult::Ok { data, .. } => data,
                CallResult::Err(error) => return Ok(Err(error.message)),
            };
            let why = verdict["stop"].get("reason").and_then(Value::as_str).or_else(|| verdict.get("refuse").and_then(Value::as_str));
            Ok(match why {
                None => Ok(Address { channel: "sms", address: number.to_owned(), own_account: Some(from.get("ownAccount") == Some(&Value::Bool(true))) }),
                Some(why) => Err(why.to_owned()),
            })
        }
        CallResult::Err(error) if error.code != ErrorCode::UnknownTool => Ok(Err(NO_NUMBER.into())),
        CallResult::Err(_) => {
            let CallResult::Ok { data, .. } = ctx.tools().call("channel-accounts.list", json!({ "channel": "sms" })).await? else { return Ok(Err(NO_NUMBER.into())) };
            let healthy = data["channelAccounts"].as_array().into_iter().flatten().find(|a| {
                a["status"] == "healthy"
                    && a["address"].as_str().is_some_and(is_e164)
                    && a.get("abilities").and_then(Value::as_array).map_or(true, |list| list.iter().any(|x| x == "sms"))
            });
            Ok(match healthy.and_then(|a| a["address"].as_str()).filter(|a| !a.is_empty()) {
                Some(address) => Ok(Address { channel: "sms", address: address.to_owned(), own_account: None }),
                None => Err(NO_NUMBER.into()),
            })
        }
    }
}

async fn addresses_of(ctx: &Ctx, sms: &Result<Address, String>) -> Result<Vec<Address>, Error> {
    let mut out = Vec::new();
    if let Ok(sms) = sms {
        out.push(sms.clone());
    }
    if let CallResult::Ok { data, .. } = ctx.tools().call("channel-accounts.list", json!({ "channel": "whatsapp" })).await? {
        let healthy = data["channelAccounts"].as_array().into_iter().flatten().find(|a| a["status"] == "healthy" && !a["address"].is_null());
        if let Some(address) = healthy.and_then(|a| a["address"].as_str()).filter(|a| !a.is_empty()) {
            out.push(Address { channel: "whatsapp", address: address.to_owned(), own_account: None });
        }
    }
    Ok(out)
}

async fn link_of(db: &madops_base::db::Db, place: &Place, user_id: &str, phone: &str) -> Result<Option<Item>, Error> {
    let found = one(
        db,
        "SELECT id::text FROM ai_items WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'dispatch-link' AND user_id = $3 AND data->>'phone' = $4 ORDER BY created_at DESC LIMIT 1",
        madops_base::params![&place.sub_account_id, &place.account_id, user_id, phone],
    )
    .await?;
    match found {
        Some(row) => find_item(db, &aiplace(place), "dispatch-link", &row.string("id"), true, true).await,
        None => Ok(None),
    }
}

async fn text_user(ctx: &Ctx, to: &str, from: &Address, body: &str, rest: &[Value]) -> Result<(), Error> {
    let charge = text_charge(body, Some(to), Some(&from.address));
    let own = from.own_account == Some(true);
    let held = if own { None } else { ctx.services.reserve(ReserveRequest { item: charge.item.clone(), units: charge.units as f64, sub_account_id: None, hold_days: None }).await? };
    if let Some(HeldReservation::Refused { reason, .. }) = &held {
        return Err(if reason == UNPRICED {
            ToolError::new(ErrorCode::InvalidInput, wallet_not_sent(reason, None))
        } else {
            ToolError::wallet_refused(reason, wallet_not_sent(reason, Some("try again")))
        }
        .into());
    }
    let reservation_id = match &held {
        Some(HeldReservation::Reserved { id, .. }) => Some(id.clone()),
        _ => None,
    };
    let mut data = madops_base::record::util::json_object(&json!({
        "to": to, "from": from.address, "account": from.address, "body": body, "status": "queued", "reservationId": reservation_id, "units": charge.units, "rest": rest,
    }));
    if own {
        data.insert("ownAccount".into(), json!(true));
    }
    let made = create_item(ctx, NewItem { kind: TEXT_KIND, data: Value::Object(data), ..NewItem::default() }, true).await?;
    enqueue_send(
        db_of(ctx)?,
        &EnqueueSend { id: made.id, module: "ai".into(), channel: "sms".into(), purpose: PURPOSE.into(), reservation_id, ..EnqueueSend::default() },
    )
    .await?;
    Ok(())
}

fn texted(text: &Value, waiting: bool) -> String {
    format!("{}{}", text.as_str().unwrap_or_default(), if waiting { " Check the change waiting in your app and confirm it there." } else { "" })
}

async fn text_answer(ctx: &Ctx, phone: &str, text: &str) -> Result<(), Error> {
    if text.is_empty() {
        return Ok(());
    }
    if let Ok(sms) = texting_from(ctx, phone).await? {
        if let [first, rest @ ..] = in_texts(text).as_slice() {
            text_user(ctx, phone, &sms, first.as_str().unwrap_or_default(), rest).await?;
        }
    }
    Ok(())
}

pub async fn text_later_answer(ctx: &Ctx, grant_id: &str, text: &Value, waiting: bool) -> Result<(), Error> {
    let links = list_items(db_of(ctx)?, &aiplace(&place_of(&ctx.tenant)?), "dispatch-link", "data->>'status' = 'linked' AND data->>'grantId' = $4", &[Param::from(grant_id)]).await?;
    match links.last().and_then(|link| link.data["phone"].as_str()) {
        Some(phone) => text_answer(ctx, phone, &texted(text, waiting)).await,
        None => Ok(()),
    }
}

fn in_texts(answer: &str) -> Vec<Value> {
    let mut parts = Vec::new();
    let mut rest = js_trim(answer);
    while js_len(rest) > TEXT_LIMIT {
        let most = &rest[..byte_of_unit(rest, TEXT_LIMIT)];
        let end = ["\n\n", "\n", ". ", " "].iter().find_map(|at| most.rfind(at).filter(|i| *i > most.len() / 2).map(|i| i + at.len())).unwrap_or(most.len());
        parts.push(json!(js_trim(&rest[..end])));
        rest = js_trim(&rest[end..]);
    }
    parts.push(json!(rest));
    parts
}

async fn assistant_dispatch_link(mut input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    read_phones(db, &place, &mut input, "phone").await?;
    let Some(user_id) = acting_user(&ctx.tenant) else { return Err(not_found().into()) };
    let given = input["phone"].as_str().unwrap_or_default();
    let phone = phone_of(given);
    let sms = texting_from(&ctx, &phone).await?;
    let addresses: Vec<Value> = addresses_of(&ctx, &sms).await?.iter().map(Address::value).collect();
    let before = link_of(db, &place, &user_id, &phone).await?;
    let out = |l: &Value| json!({ "phone": l["phone"], "status": l["status"], "triesLeft": l["triesLeft"], "assistantAddresses": addresses });

    let Some(code_given) = input.get("code").and_then(Value::as_str) else {
        let sms = match sms {
            Ok(sms) => sms,
            Err(refused) => return Err(invalid("phone", refused).into()),
        };
        let code = format!("{:06}", rand::random_range(0..1_000_000u32));
        let mut salt_bytes = [0u8; 16];
        rand::fill(&mut salt_bytes[..]);
        let salt = hex(&salt_bytes);
        let data = json!({
            "phone": phone,
            "status": "code-sent",
            "triesLeft": DISPATCH_CODE_TRIES,
            "codeExpiresAt": madops_base::json::iso_ms(ctx.now() + CODE_TTL_MS),
            "grantId": before.as_ref().map_or(Value::Null, |b| b.data.get("grantId").cloned().unwrap_or(Value::Null)),
            "chatId": before.as_ref().map_or(Value::Null, |b| b.data.get("chatId").cloned().unwrap_or(Value::Null)),
            "linkedAt": null,
            "handled": before.as_ref().map_or(json!([]), |b| b.data.get("handled").cloned().unwrap_or(json!([]))),
        });
        let secret_hash = format!("{salt}:{}", hash_of(&salt, &code));
        let saved = match &before {
            Some(before) => save_item(&ctx, before, data, SaveOptions { deleted: Some(false), secret_hash: Some(Some(secret_hash)), ..SaveOptions::default() }).await?,
            None => create_item(&ctx, NewItem { kind: "dispatch-link", user_id: Some(user_id.clone()), data, secret_hash: Some(secret_hash), ..NewItem::default() }, false).await?,
        };
        text_user(&ctx, &phone, &sms, &format!("Your code to text the assistant is {code}. It works for 10 minutes. If you did not ask for it, ignore this text."), &[]).await?;
        return Ok(out(&saved.data));
    };

    let new_code = "Ask for a new code: this one no longer works.";
    let Some(before) = before.filter(|b| {
        b.deleted_at.is_none() && b.data["phone"].as_str() == Some(phone.as_str()) && b.data["status"] == "code-sent" && b.data["triesLeft"].as_f64().unwrap_or(0.0) > 0.0
    }) else {
        return Err(invalid("code", new_code).into());
    };
    let expired = match before.data["codeExpiresAt"].as_str() {
        None => true,
        Some(at) => madops_base::js::date_parse(at).is_some_and(|at| at <= ctx.now()),
    };
    if expired {
        return Err(invalid("code", new_code).into());
    }
    let kept_hash = secret_of(db, &aiplace(&place), &before.id).await?.unwrap_or_default();
    let mut parts = kept_hash.split(':');
    let salt = parts.next().unwrap_or_default();
    let hash = parts.next().unwrap_or_default();
    if hash_of(salt, code_given) != hash {
        let left = before.data["triesLeft"].as_f64().unwrap_or(0.0) as i64 - 1;
        let (sub, account, id) = (place.sub_account_id.clone(), place.account_id.clone(), before.id.clone());
        ctx.keep(Box::new(move |own| {
            Box::pin(async move {
                own.query(
                    "UPDATE ai_items SET data = jsonb_set(jsonb_set(data, '{triesLeft}', to_jsonb($4::int)), '{status}', to_jsonb($5::text)), version = version + 1
              WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND (data->>'triesLeft')::int > $4",
                    madops_base::params![&sub, &account, &id, left.to_string(), if left == 0 { "failed" } else { "code-sent" }],
                )
                .await?;
                Ok(())
            })
        }));
        let said = if left > 0 { format!("That code is wrong; {left} {} left.", if left == 1 { "try" } else { "tries" }) } else { format!("That code is wrong. {new_code}") };
        return Err(invalid("code", said).into());
    }
    let taken = one(
        db,
        "SELECT user_id::text FROM ai_items WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'dispatch-link' AND deleted_at IS NULL AND data->>'status' = 'linked' AND data->>'phone' = $3 AND id <> $4",
        madops_base::params![&place.sub_account_id, &place.account_id, &phone, &before.id],
    )
    .await?;
    if taken.is_some() {
        return Err(invalid("phone", "That number texts the assistant for another User here; they must unlink it first.").into());
    }
    let grant_id = grant_for(&ctx.tools(), &user_id, Some(place.sub_account_id.as_str()), mode_of(db, &place.account_id, &user_id).await? == "ask").await?;
    let mut data = madops_base::record::util::json_object(&before.data);
    data.insert("status".into(), json!("linked"));
    data.insert("codeExpiresAt".into(), Value::Null);
    data.insert("grantId".into(), json!(grant_id));
    data.insert("linkedAt".into(), json!(madops_base::json::iso_ms(ctx.now())));
    let saved = save_item(&ctx, &before, Value::Object(data), SaveOptions { secret_hash: Some(None), ..SaveOptions::default() }).await?;
    Ok(out(&saved.data))
}

fn assistant_dispatch_link_estimate(_input: &Value, _price: Option<&GuidePrice>) -> CostEstimate {
    CostEstimate { amount_micros: 20_000, currency: "USD".into(), description: "One text to your own number".into() }
}

async fn mode_of(db: &Db, account_id: &str, user_id: &str) -> Result<String, Error> {
    let last = one(
        db,
        "SELECT coalesce(data->>'mode', 'ask') AS mode FROM ai_items WHERE account_id = $1 AND user_id = $2 AND kind = 'chat-message' AND data->>'role' = 'user'
            AND data->>'mode' IS DISTINCT FROM 'text' ORDER BY created_at DESC LIMIT 1",
        madops_base::params![account_id, user_id],
    )
    .await?;
    Ok(last.map_or_else(|| "auto".to_owned(), |row| row.string("mode")))
}

async fn assistant_dispatch_unlink(mut input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(user_id) = acting_user(&ctx.tenant) else { return Err(not_found().into()) };
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    read_phones(db, &place, &mut input, "phone").await?;
    let place = aiplace(&place);
    let wanted = input.get("phone").and_then(Value::as_str).map(phone_of);
    let mut mine: Vec<Item> = list_items(db, &place, "dispatch-link", "user_id = $4", &[Param::from(user_id.as_str())])
        .await?
        .into_iter()
        .filter(|l| wanted.as_deref().is_none_or(|p| l.data["phone"].as_str() == Some(p)))
        .collect();
    mine.sort_by(|a, b| if madops_base::json::js_cmp(&a.updated_at, &b.updated_at).is_lt() { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Less });
    let before = match mine.first() {
        Some(last) => find_item(db, &place, "dispatch-link", &last.id, true, false).await?,
        None => None,
    };
    let Some(before) = before else { return Ok(kept(&ctx, json!({ "phone": null }))) };
    save_item(&ctx, &before, before.data.clone(), SaveOptions { deleted: Some(true), ..SaveOptions::default() }).await?;
    Ok(json!({ "phone": before.data["phone"] }))
}

struct Turn {
    link: Item,
    message: Value,
    tenant: TenantContext,
}

async fn assistant_dispatch_receive(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let nothing = || kept(&ctx, json!({ "answered": 0 }));
    let record_id = input.get("recordId").and_then(Value::as_str).filter(|_| input["recordKind"] == "contact");
    let Some(record_id) = record_id else { return Ok(nothing()) };
    let db = db_of(&ctx)?;
    let place = aiplace(&place_of(&ctx.tenant)?);
    let links = list_items(db, &place, "dispatch-link", "data->>'status' = 'linked'", &[]).await?;
    if links.is_empty() {
        return Ok(nothing());
    }
    let owner_of = |phone: &str| links.iter().rev().find(|l| l.data["phone"].as_str() == Some(phone));

    let CallResult::Ok { data: listed, .. } = ctx.tools().call("conversations.list", json!({ "filter": { "contactId": record_id }, "limit": 10 })).await? else {
        return Ok(nothing());
    };
    let mut asks: Vec<(Item, Value)> = Vec::new();
    for c in listed["conversations"].as_array().into_iter().flatten().filter(|c| c["channel"] == "sms" || c["channel"] == "whatsapp") {
        let CallResult::Ok { data: messages, .. } = ctx.tools().call("conversations.messages.list", json!({ "conversationId": c["id"], "sort": "newest", "limit": 20 })).await? else { continue };
        for m in messages["messages"].as_array().into_iter().flatten() {
            let from = m["from"].as_str().map(phone_of);
            let Some(owner) = from.as_deref().and_then(owner_of) else { continue };
            if m["direction"] != "inbound" || strings_of(&owner.data["handled"]).iter().any(|h| m["id"].as_str() == Some(h.as_str())) || js_trim(m["body"].as_str().unwrap_or_default()).is_empty() {
                continue;
            }
            let Some(linked_at) = owner.data["linkedAt"].as_str() else { continue };
            let at = madops_base::js::date_parse(m["at"].as_str().unwrap_or_default());
            let linked = madops_base::js::date_parse(linked_at);
            if let (Some(at), Some(linked)) = (at, linked) {
                if at < linked - LINKED_GRACE_MS {
                    continue;
                }
            }
            asks.push((owner.clone(), m.clone()));
        }
    }
    if asks.is_empty() {
        return Ok(nothing());
    }
    asks.sort_by(|a, b| madops_base::json::js_cmp(a.1["at"].as_str().unwrap_or_default(), b.1["at"].as_str().unwrap_or_default()));

    let mut turns: Vec<Turn> = Vec::new();
    for (link, message) in asks {
        let Some(locked) = find_item(db, &place, "dispatch-link", &link.id, true, false).await? else { continue };
        let handled = strings_of(&locked.data["handled"]);
        let message_id = message["id"].as_str().unwrap_or_default().to_owned();
        let grant_id = locked.data["grantId"].as_str().map(str::to_owned);
        let (Some(grant_id), Some(user_id)) = (grant_id, locked.user_id.clone()) else { continue };
        if locked.data["status"] != "linked" || handled.contains(&message_id) {
            continue;
        }
        let version = one(db, "SELECT permission_version::text AS v FROM users WHERE account_id = $1 AND id = $2 AND deactivated_at IS NULL", madops_base::params![&place.account_id, &user_id]).await?;
        let Some(version) = version else { continue };
        let mut next_handled = handled.clone();
        next_handled.push(message_id);
        let skip = next_handled.len().saturating_sub(HANDLED_KEPT);
        let mut data = madops_base::record::util::json_object(&locked.data);
        data.insert("handled".into(), json!(next_handled[skip..].to_vec()));
        save_item(&ctx, &locked, Value::Object(data), SaveOptions { quiet: true, ..SaveOptions::default() }).await?;
        let tenant = assistant_tenant(&ctx.tenant, &grant_id, &user_id, Some(madops_base::shared::js::number(&version.string("v")) as i64));
        turns.push(Turn { link: locked, message, tenant });
    }
    if turns.is_empty() {
        return Ok(nothing());
    }

    let runtime = crate::state::ai_of(&ctx)?.platform.runtime().clone();
    let mut modes = Vec::new();
    for t in &turns {
        modes.push(mode_of(db, &place.account_id, t.link.user_id.as_deref().unwrap_or_default()).await?);
    }
    let asked: Vec<(String, String, Option<String>, String, String, TenantContext)> = turns
        .iter()
        .zip(modes)
        .map(|(t, mode)| {
            (
                t.link.id.clone(),
                t.message["body"].as_str().unwrap_or_default().to_owned(),
                t.link.data["chatId"].as_str().map(str::to_owned),
                if t.message["channel"] == "whatsapp" { "whatsapp".to_owned() } else { "sms".to_owned() },
                mode,
                t.tenant.clone(),
            )
        })
        .collect();
    let answered = ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let mut out = Vec::new();
                    for (link_id, body, chat_id, via, mode, tenant) in asked {
                        let ask = |with_chat: bool| {
                            let mut args = serde_json::Map::new();
                            args.insert("text".into(), json!(body));
                            args.insert("via".into(), json!(via));
                            args.insert("mode".into(), json!(mode));
                            if let (true, Some(chat_id)) = (with_chat, &chat_id) {
                                args.insert("chatId".into(), json!(chat_id));
                            }
                            let mut call = CallOptions::new(tenant.clone(), Surface::InAppAssistant);
                            call.operation_id = Some(json!(new_id()));
                            runtime.run(SEND_TOOL, Value::Object(args), call)
                        };
                        let mut answer = ask(true).await;
                        if let (CallResult::Err(error), Some(_)) = (&answer, &chat_id) {
                            if error.code == ErrorCode::NotFound {
                                answer = ask(false).await;
                            }
                        }
                        match answer {
                            CallResult::Err(error) => {
                                let text = if error.code == ErrorCode::QuotaExceeded { "The assistant is paused until the Wallet is funded." } else { "The assistant could not answer that just now; try again in the app." };
                                out.push(json!({ "linkId": link_id, "text": text, "chatId": chat_id }));
                            }
                            CallResult::Ok { data, .. } => {
                                let message = &data["message"];
                                let text = if message["status"] == "working" { String::new() } else { texted(&message["text"], message["previews"].as_array().is_some_and(|p| !p.is_empty())) };
                                out.push(json!({ "linkId": link_id, "text": text, "chatId": data["chat"]["id"] }));
                            }
                        }
                    }
                    Ok(Value::Array(out))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::ChecksFirst) }),
        )
        .await?;
    let answers = answered.as_array().cloned().unwrap_or_default();

    for answer in &answers {
        let link_id = answer["linkId"].as_str().unwrap_or_default();
        let phone = turns.iter().find(|t| t.link.id == link_id).and_then(|t| t.link.data["phone"].as_str()).unwrap_or_default().to_owned();
        let now = find_item(db_of(&ctx)?, &place, "dispatch-link", link_id, true, false).await?;
        if let Some(now) = now.filter(|n| answer["chatId"] != n.data["chatId"]) {
            let mut data = madops_base::record::util::json_object(&now.data);
            data.insert("chatId".into(), answer["chatId"].clone());
            save_item(&ctx, &now, Value::Object(data), SaveOptions { quiet: true, ..SaveOptions::default() }).await?;
        }
        text_answer(&ctx, &phone, answer["text"].as_str().unwrap_or_default()).await?;
    }
    let mut data = serde_json::Map::new();
    data.insert("answered".into(), json!(answers.len()));
    ctx.activity.event(BusinessEventInput::new("ai.assistant.texted", data));
    Ok(json!({ "answered": answers.len() }))
}

async fn ai_dispatch_prepare(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let text = find_item(db_of(&ctx)?, &aiplace(&place_of(&ctx.tenant)?), TEXT_KIND, input["id"].as_str().unwrap_or_default(), false, false).await?;
    let Some(text) = text else { return Ok(json!({ "dispatch": { "gone": { "reason": "The text is gone." } } })) };
    let d = &text.data;
    if d["status"] != "queued" {
        return Ok(json!({ "dispatch": { "gone": { "reason": format!("The text is {}.", d["status"].as_str().unwrap_or_default()) } } }));
    }
    let send = json!({ "channel": "sms", "to": d["to"], "body": d["body"], "from": d["from"], "account": d["account"] });
    let charge = if d.get("ownAccount") == Some(&Value::Bool(true)) {
        json!({ "none": "sent over the Sub-account's own carrier account" })
    } else {
        let units = d.get("units").filter(|u| !u.is_null()).cloned().unwrap_or_else(|| json!(text_charge(d["body"].as_str().unwrap_or_default(), d["to"].as_str(), d["from"].as_str()).units));
        json!({ "item": text_item(d["to"].as_str(), TEXT_ITEM), "units": units })
    };
    Ok(json!({ "dispatch": { "send": send, "consent": { "none": "a text to the Sub-account's own User, a code or an answer they asked for" }, "charge": charge } }))
}

async fn ai_dispatch_settle(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input["id"].as_str().unwrap_or_default();
    let text = find_item(db_of(&ctx)?, &aiplace(&place_of(&ctx.tenant)?), TEXT_KIND, id, true, false).await?;
    let Some(text) = text else { return Ok(kept(&ctx, json!({ "id": id, "status": "gone" }))) };
    let outcome = input["outcome"].as_str().unwrap_or_default();
    let status = match outcome {
        "sent" => "sent",
        "unknown" => "unknown",
        "stopped" if input.get("status").and_then(Value::as_str) == Some("blocked") => "blocked",
        _ => "failed",
    };
    let d = &text.data;
    let units = d.get("units").filter(|u| !u.is_null()).cloned().unwrap_or_else(|| json!(text_charge(d["body"].as_str().unwrap_or_default(), d["to"].as_str(), d["from"].as_str()).units));
    let mut data = madops_base::record::util::json_object(d);
    data.insert("status".into(), json!(status));
    data.insert("body".into(), json!(""));
    data.shift_remove("rest");
    save_item(&ctx, &text, Value::Object(data), SaveOptions { quiet: true, ..SaveOptions::default() }).await?;
    let sent = outcome == "sent";
    let reservation_id = input.get("reservationId").and_then(Value::as_str).or_else(|| d["reservationId"].as_str()).map(str::to_owned);
    if sent || (reservation_id.is_some() && outcome != "unknown") {
        let mut usage = serde_json::Map::new();
        usage.insert("key".into(), json!(format!("ai:text:{}", text.id)));
        usage.insert("item".into(), json!(text_item(d["to"].as_str(), TEXT_ITEM)));
        usage.insert("quantity".into(), if sent { units } else { json!(0) });
        if let Some(reservation_id) = &reservation_id {
            usage.insert("reservationId".into(), json!(reservation_id));
        }
        if let Some(provider) = input.get("providerId").filter(|p| !p.is_null()) {
            usage.insert("providerRef".into(), provider.clone());
        }
        if d.get("ownAccount") == Some(&Value::Bool(true)) {
            usage.insert("ownAccount".into(), json!(true));
        }
        record_usage(&ctx.activity, &Value::Object(usage), UsageWhere::default())?;
    } else {
        let mut data = serde_json::Map::new();
        data.insert("textId".into(), json!(text.id));
        data.insert("status".into(), json!(status));
        ctx.activity.event(BusinessEventInput::new("ai.assistant.text.status", data));
    }
    if let (true, Some([next, rest @ ..])) = (sent, d["rest"].as_array().map(Vec::as_slice)) {
        let from = Address { channel: "sms", address: d["from"].as_str().unwrap_or_default().to_owned(), own_account: d["ownAccount"].as_bool() };
        match text_user(&ctx, d["to"].as_str().unwrap_or_default(), &from, next.as_str().unwrap_or_default(), rest).await {
            Err(error) if error.as_tool().is_none() => return Err(error),
            _ => {}
        }
    }
    Ok(json!({ "id": text.id, "status": status }))
}

fn assistant_dispatch_link_input() -> Schema {
    z::object([("phone", typed_phone()), ("code", not_a_guess(z::string().trim().min(1).max(20)).optional())])
}

fn assistant_dispatch_link_output() -> Schema {
    z::object([
        ("phone", z::string()),
        ("status", z::enumeration(&["code-sent", "linked", "failed"])),
        ("triesLeft", z::int().gte(0)),
        ("assistantAddresses", z::array(z::object([("channel", z::enumeration(&["sms", "whatsapp"])), ("address", z::string())]))),
    ])
}

fn assistant_dispatch_link_tool() -> Tool {
    Tool {
        name: "assistant.dispatch.link",
        title: "Link your phone to text the assistant",
        description: "Without a code, texts a code to your own mobile number. With it, links that number to you, so you can text or WhatsApp this Sub-account's assistant numbers; answers go only to it, and changes wait as preview cards in your signed-in app. After 3 wrong codes, ask for a new one.",
        input: assistant_dispatch_link_input(),
        output: assistant_dispatch_link_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A code texted cannot be taken back; unlink the number instead."),
        spends: Some(Spends { estimate: Arc::new(assistant_dispatch_link_estimate), reserve: None, when_refused: None, named: None }),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "phone": "+14155550100" }), json!({ "phone": "+14155550100", "code": "123456" })],
        includes: vec!["channel-accounts.list", "phone.sms.estimate", "grants.list", "grants.create"],
        handler: handler(assistant_dispatch_link),
        ..Tool::default()
    }
}

fn assistant_dispatch_unlink_input() -> Schema {
    z::object([("phone", typed_phone().optional())])
}

fn assistant_dispatch_unlink_output() -> Schema {
    z::object([("phone", z::string().nullable())])
}

fn assistant_dispatch_unlink_tool() -> Tool {
    Tool {
        name: "assistant.dispatch.unlink",
        title: "Unlink your phone from the assistant",
        description: "Stops the assistant answering texts from one of your numbers here: the one named, or the one you linked last. Link it again with a new code.",
        input: assistant_dispatch_unlink_input(),
        output: assistant_dispatch_unlink_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::User],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({})],
        handler: handler(assistant_dispatch_unlink),
        ..Tool::default()
    }
}

fn assistant_dispatch_receive_input() -> Schema {
    event_job_input()
}

fn assistant_dispatch_receive_output() -> Schema {
    z::object([("answered", z::int())])
}

fn assistant_dispatch_receive_tool() -> Tool {
    Tool {
        name: "assistant.dispatch.receive",
        title: "Answer a text to the assistant",
        description: "The platform's own job: when a message comes in on SMS or WhatsApp from a number a User linked, the assistant answers it as that User's in-app assistant, every change waiting as a preview card in their app, and texts the answer to that number only. A message from any other number gets no answer.",
        input: assistant_dispatch_receive_input(),
        output: assistant_dispatch_receive_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An answer texted cannot be taken back."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![
            json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": "conversations.message.received", "recordKind": "contact", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" }),
        ],
        platform_calls: vec!["conversations.list", "conversations.messages.list", "channel-accounts.list", "phone.sms.estimate"],
        on_events: vec!["conversations.message.received"],
        when_paused: Some(WhenPaused::Drop),
        handler: handler(assistant_dispatch_receive),
        ..Tool::default()
    }
}

fn ai_dispatch_prepare_input() -> Schema {
    z::object([("id", z::uuid())])
}

fn ai_dispatch_prepare_output() -> Schema {
    engine::dispatch_prepared()
}

fn ai_dispatch_prepare_tool() -> Tool {
    Tool {
        name: "ai.dispatch.prepare",
        title: "Prepare the assistant's text to go",
        description: "For the dispatcher only: a code or an answer the assistant texts a User, as it leaves for the carrier.",
        input: ai_dispatch_prepare_input(),
        output: ai_dispatch_prepare_output(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(ai_dispatch_prepare),
        ..Tool::default()
    }
}

fn ai_dispatch_settle_input() -> Schema {
    engine::dispatch_settlement()
}

fn ai_dispatch_settle_output() -> Schema {
    z::object([("id", z::uuid()), ("status", z::string())])
}

fn ai_dispatch_settle_tool() -> Tool {
    Tool {
        name: "ai.dispatch.settle",
        title: "Record what became of the assistant's text",
        description: "For the dispatcher only: what the carrier answered for a text the assistant sent a User, charged to the Wallet once sent. Its words are not kept once it went.",
        input: ai_dispatch_settle_input(),
        output: ai_dispatch_settle_output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_items"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What a carrier answered stays what it answered."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("AI usage and keys are the Sub-account's own, not setup a Snapshot copies.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "outcome": "sent", "providerId": "SM0001" })],
        handler: handler(ai_dispatch_settle),
        ..Tool::default()
    }
}

pub fn dispatch_tools() -> Vec<Tool> {
    vec![assistant_dispatch_link_tool(), assistant_dispatch_unlink_tool(), assistant_dispatch_receive_tool(), ai_dispatch_prepare_tool(), ai_dispatch_settle_tool()]
}

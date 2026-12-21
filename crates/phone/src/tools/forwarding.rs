// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::collate::locale_compare;
use madops_base::context::{CallResult, Ctx};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::js::date_parse;
use madops_base::json::{JsonObject, iso_ms, stringify};
use madops_base::kit::{UsageWhere, record_usage};
use madops_base::visibility::RecordVisibility;
use madops_base::record::access::require_staff;
use madops_base::record::fields::{LoadFields, hidden_keys, load_fields};
use madops_base::record::state::{Taken, hold_records, take_again};
use madops_base::record::{EXAMPLE_ID, Place};
use madops_base::seams::engine::{EnqueueSend, dispatch_prepared, dispatch_ref, dispatch_settlement, enqueue_send};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::shared::email::{EmailsInText, replace_emails};
use madops_base::shared::js::{is_space, len16, to_lower, trim};
use madops_base::shared::text_segments::{TEXT_ITEM, text_charge, text_item};
use madops_base::shared::wallet_refusal::wallet_not_sent;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, HeldReservation, Permission, ReserveRequest, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Value, json};

use crate::common::{Here, call_tool, contact_named, contact_seen_by, e164, event, here, invalid, phone_tool};
use crate::numbers::NUMBER;
use crate::routes::{Sender, own_carrier_sender, route_to, send_stop, sender_ref};
use crate::schemas;
use crate::store::{InsertOptions, LoadOptions, Obj, SaveOptions, Where, by_key, insert, list, list_where, load, save};

pub const TEXT_FORWARD: &str = "text-forward";
pub const TEXT_REPLY: &str = "text-reply";
pub const REPLY_RECEIVED: &str = "phone.text.reply-received";
const PURPOSE: &str = "informational:notification";
const SEND: &str = "conversations.send";
pub const CODE_MASK: &str = "******";
const CODE_SECRET: &str = "phone.forwarding-code";

const ASK_WITHIN_MS: i64 = 30 * 60_000;
const ANSWER_MAX: usize = 20;
const CHOICE_FILLER: [&str; 11] = ["please", "pls", "plz", "thanks", "thank", "you", "thx", "ty", "number", "no", "option"];

static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new("[0-9]+").expect("digits"));
static NOT_LETTERS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}]+").expect("not letters"));
static PHONE_LIKE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\+?[0-9][0-9 ().-]{5,}[0-9]").expect("phone like"));

const CONVERSATIONS_EDIT: Permission = Permission { module: "conversations", action: RoleAction::Edit };
const CONVERSATIONS_VIEW: Permission = Permission { module: "conversations", action: RoleAction::View };

pub enum Choice {
    TooLong,
    Pick(Option<f64>),
}

pub fn choice_of(body: &str) -> Choice {
    if len16(trim(body)) > ANSWER_MAX {
        return Choice::TooLong;
    }
    let numbers: Vec<&str> = DIGITS.find_iter(body).map(|m| m.as_str()).collect();
    let lowered = to_lower(body);
    let spaced = DIGITS.replace_all(&lowered, " ");
    let words: Vec<&str> = NOT_LETTERS.split(&spaced).filter(|w| !w.is_empty()).collect();
    Choice::Pick(if numbers.len() == 1 && words.iter().all(|w| CHOICE_FILLER.contains(w)) { numbers[0].parse::<f64>().ok() } else { None })
}

async fn take_reply(db: &Db, place: &Place, where_: &Where, id: &str) -> Result<Option<Obj>, Error> {
    take_again(
        db,
        "The recipient of this reply is changing. Try again.",
        || async move {
            let before = load(db, where_, TEXT_REPLY, id, LoadOptions::default()).await?;
            let Some(contact_id) = before.as_ref().filter(|b| b.str("status") == Some("received")).map(|b| b.str("contactId").unwrap_or("").to_owned()) else {
                return Ok(Taken::Done(before));
            };
            hold_records(db, place, std::slice::from_ref(&contact_id)).await?;
            let reply = load(db, where_, TEXT_REPLY, id, LoadOptions { lock: true, trash: false }).await?;
            if let Some(reply) = &reply
                && reply.str("status") == Some("received")
                && reply.str("contactId") != Some(contact_id.as_str())
            {
                return Ok(Taken::MovedSince);
            }
            Ok(Taken::Done(reply))
        },
        None,
    )
    .await
}

struct Forwarding {
    user_id: String,
    mobile: String,
}

async fn forwarding(db: &Db, where_: &Where) -> Result<Vec<Forwarding>, Error> {
    let mut out = Vec::new();
    for s in list(db, where_, "user-settings", false).await? {
        let to = s.str("forwardTextsTo").filter(|t| !t.is_empty());
        if let Some(to) = to
            && s.data.get("verifiedMobile").and_then(Value::as_str) == Some(to)
        {
            out.push(Forwarding { user_id: s.str("userId").unwrap_or("").to_owned(), mobile: to.to_owned() });
        }
    }
    Ok(out)
}

pub async fn forwarding_user(db: &Db, where_: &Where, phone: &str) -> Result<Option<String>, Error> {
    Ok(forwarding(db, where_).await?.into_iter().find(|f| f.mobile == phone).map(|f| f.user_id))
}

struct Via {
    from: String,
    account: String,
    from_id: Option<String>,
    own_account: bool,
}

pub async fn text_mobile(ctx: &Ctx, db: &Db, where_: &Where, number: &Obj, data: JsonObject, key: Option<String>, code: Option<String>) -> Result<Obj, Error> {
    let own = Sender::Number(number.clone());
    let to = data.get("to").and_then(Value::as_str).unwrap_or("").to_owned();
    let user_id = data.get("userId").and_then(Value::as_str).map(str::to_owned);
    let stop = send_stop(db, where_, &own, &to).await?;
    let route = if stop.is_none() { None } else { route_to(db, where_, Some(&to), user_id.as_deref(), false).await? };
    let other = match route {
        Some(route) if route.channel_account_id != number.id && send_stop(db, where_, &route.sender, &to).await?.is_none() => Some(route),
        _ => None,
    };
    let own_number = number.str("number").unwrap_or("").to_owned();
    let via = if stop.is_none() {
        Some(Via { from: own_number.clone(), account: own_number.clone(), from_id: None, own_account: own_carrier_sender(&own) })
    } else {
        other.map(|other| Via {
            from: other.number.clone(),
            account: if other.how == "sender-name" { sender_ref(&other.channel_account_id) } else { other.number.clone() },
            from_id: Some(other.channel_account_id.clone()),
            own_account: own_carrier_sender(&other.sender),
        })
    };
    let body = data.get("body").and_then(Value::as_str).unwrap_or("").to_owned();
    let charge = text_charge(&body, Some(&to), via.as_ref().map(|v| v.from.as_str()));
    let held = match &via {
        Some(via) if !via.own_account => ctx.services.reserve(ReserveRequest { item: charge.item.clone(), units: charge.units as f64, sub_account_id: None, hold_days: None }).await?,
        _ => None,
    };
    let refused = match &held {
        Some(HeldReservation::Refused { reason, .. }) => Some(reason.clone()),
        _ => None,
    };
    let mut made = data;
    match &via {
        Some(via) => {
            made.insert("from".into(), json!(via.from));
            made.insert("account".into(), json!(via.account));
            if let Some(from_id) = &via.from_id {
                made.insert("fromId".into(), json!(from_id));
            }
            made.insert("ownAccount".into(), json!(via.own_account));
        }
        None => {
            made.insert("from".into(), json!(own_number));
        }
    }
    made.insert("numberId".into(), json!(number.id));
    made.insert("status".into(), json!(if via.is_none() || refused.is_some() { "blocked" } else { "queued" }));
    let detail = match (&via, &refused) {
        (None, _) => stop.as_ref().and_then(|s| s.get("reason")).cloned().unwrap_or(Value::Null),
        (Some(_), Some(reason)) => json!(wallet_not_sent(reason, None)),
        _ => Value::Null,
    };
    made.insert("detail".into(), detail);
    made.insert("providerId".into(), Value::Null);
    made.insert(
        "reservationId".into(),
        match &held {
            Some(HeldReservation::Reserved { id, .. }) => json!(id),
            _ => Value::Null,
        },
    );
    made.insert("units".into(), json!(charge.units));
    if let Some(code) = code {
        made.insert("codeId".into(), json!(secrets::put(db, PutSecret { purpose: CODE_SECRET.to_owned(), value: code, sub_account_id: None }).await?));
    }
    let made = insert(ctx, db, where_, TEXT_FORWARD, &made, InsertOptions { key, ..InsertOptions::default() }).await?;
    if made.str("status") == Some("queued") {
        enqueue_send(
            db,
            &EnqueueSend {
                id: made.id.clone(),
                module: "phone".into(),
                channel: "sms".into(),
                purpose: PURPOSE.into(),
                after_seconds: None,
                reservation_id: made.str("reservationId").map(str::to_owned),
                sender: None,
                contact_id: None,
            },
        )
        .await?;
    }
    Ok(made)
}

const READ: &str = "conversations.get";

async fn contact_name_for(db: &Db, place: &Place, contact_id: &str, visibility: &RecordVisibility) -> Result<String, Error> {
    Ok(contact_named(db, place, contact_id, visibility).await?.unwrap_or_else(|| "A Contact".to_owned()))
}

fn address_stop(c: char) -> bool {
    is_space(c) || matches!(c, '<' | '>' | '(' | ')' | '"' | '\'' | ',' | ';')
}

async fn without_hidden_addresses(db: &Db, place: &Place, words: &str, visibility: &RecordVisibility) -> Result<String, Error> {
    let hidden = hidden_keys(&load_fields(db, place, Some("contact"), LoadFields::default()).await?, visibility);
    let mut out = words.to_owned();
    if hidden.contains("email") || hidden.contains("emails") {
        out = replace_emails(&out, "[hidden]", &EmailsInText { stops: Some(&address_stop), dotted: false });
    }
    if hidden.contains("phone") || hidden.contains("phones") {
        out = PHONE_LIKE.replace_all(&out, "[hidden]").into_owned();
    }
    Ok(out)
}

fn kept(ctx: &Ctx, value: Value) -> Result<Value, Error> {
    ctx.activity.keep();
    Ok(value)
}

fn text(input: &Value, key: &str) -> String {
    input.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn has_sms(obj: &Obj) -> bool {
    obj.data.get("abilities").and_then(Value::as_array).is_some_and(|a| a.iter().any(|x| x.as_str() == Some("sms")))
}

fn mobile_text(user_id: &str, to: &str, contact_id: Option<&str>, body: String) -> JsonObject {
    let mut data = JsonObject::new();
    data.insert("userId".into(), json!(user_id));
    data.insert("to".into(), json!(to));
    data.insert("contactId".into(), json!(contact_id));
    data.insert("body".into(), json!(body));
    data
}

async fn forward(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, place, where_ } = here(&ctx)?;
    let number = load(db, &where_, NUMBER, &text(&input, "channelAccountId"), LoadOptions::default()).await?;
    let Some(number) = number.filter(|n| n.str("status") == Some("active") && has_sms(n)) else { return kept(&ctx, json!({ "forwarded": 0 })) };
    let assigned: Vec<String> = number.data.get("userIds").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let to: Vec<Forwarding> = forwarding(db, &where_).await?.into_iter().filter(|f| assigned.is_empty() || assigned.contains(&f.user_id)).collect();
    let message_id = text(&input, "messageId");
    let contact_id = text(&input, "contactId");
    let body = text(&input, "body");
    let mut forwarded = 0;
    for f in to {
        let key = format!("{message_id}:{}", f.user_id);
        if by_key(db, &where_, TEXT_FORWARD, &key, false).await?.is_some() {
            continue;
        }
        let Some(sight) = contact_seen_by(&ctx, db, &place, &f.user_id, &contact_id, READ).await? else { continue };
        let name = contact_name_for(db, &place, &contact_id, &sight).await?;
        let mut data = JsonObject::new();
        data.insert("userId".into(), json!(f.user_id));
        data.insert("to".into(), json!(f.mobile));
        data.insert("contactId".into(), json!(contact_id));
        data.insert("contactName".into(), json!(name));
        data.insert("body".into(), json!(format!("{name}: {body}")));
        text_mobile(&ctx, db, &where_, &number, data, Some(key), None).await?;
        forwarded += 1;
    }
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    Ok(json!({ "forwarded": forwarded }))
}

fn choices_text(shown: &[Value]) -> String {
    shown.iter().enumerate().map(|(i, c)| format!("{} for {}", i + 1, c.get("name").and_then(Value::as_str).unwrap_or(""))).collect::<Vec<_>>().join(", ")
}

async fn reply(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let mobile = e164(&text(&input, "from"), None);
    let number = load(db, &where_, NUMBER, &text(&input, "channelAccountId"), LoadOptions::default()).await?;
    let user_id = match &mobile {
        None => None,
        Some(mobile) => forwarding_user(db, &where_, mobile).await?,
    };
    let (Some(number), Some(mobile), Some(user_id)) = (number, mobile, user_id) else {
        return Err(invalid("from", "That phone forwards no User's texts here.").into());
    };
    let body = text(&input, "body");
    let mut copies: Vec<Obj> = list_where(db, &where_, TEXT_FORWARD, "to", &mobile)
        .await?
        .into_iter()
        .filter(|f| f.str("fromId").or(f.str("numberId")) == Some(number.id.as_str()) && f.data.get("contactId").is_some_and(|c| !c.is_null()) && f.str("status") == Some("sent"))
        .collect();
    copies.sort_by(|a, b| locale_compare(a.str("sentAt").unwrap_or(""), b.str("sentAt").unwrap_or("")));
    let last = copies.last().cloned();
    let now = ctx.now();
    let mut replies: Vec<Obj> =
        list_where(db, &where_, TEXT_REPLY, "mobile", &mobile).await?.into_iter().filter(|r| r.str("userId") == Some(user_id.as_str()) && r.str("via").or(r.str("numberId")) == Some(number.id.as_str())).collect();
    replies.sort_by(|a, b| locale_compare(&a.created_at, &b.created_at));
    let answered_at = replies.last().and_then(|r| date_parse(&r.created_at)).filter(|ms| *ms != 0).unwrap_or(0);
    let asked = replies.iter().rfind(|r| r.str("status") == Some("asked") && date_parse(r.str("askedAt").unwrap_or("")).is_some_and(|at| now - at <= ASK_WITHIN_MS)).cloned();
    let answer = if asked.is_none() { None } else { Some(choice_of(&body)) };
    if let (Some(asked), Some(Choice::Pick(pick))) = (&asked, &answer) {
        let choices: Vec<Value> = asked.data.get("choices").and_then(Value::as_array).cloned().unwrap_or_default();
        let chosen = pick.filter(|p| p.fract() == 0.0 && *p >= 1.0 && *p - 1.0 < choices.len() as f64).map(|p| choices[(p - 1.0) as usize].clone());
        if let Some(chosen) = chosen {
            let mut data = asked.data.clone();
            data.insert("status".into(), json!("received"));
            data.insert("contactId".into(), chosen.get("contactId").cloned().unwrap_or(Value::Null));
            data.insert("numberId".into(), chosen.get("numberId").cloned().unwrap_or(Value::Null));
            data.insert("name".into(), chosen.get("name").cloned().unwrap_or(Value::Null));
            save(&ctx, db, asked, &data, SaveOptions::default()).await?;
            event(&ctx, REPLY_RECEIVED, json!({ "replyId": asked.id }), Some(&asked.id));
            return Ok(json!({ "userId": user_id, "contactId": chosen.get("contactId").cloned().unwrap_or(Value::Null) }));
        }
        let said = format!("Not sent: that is not one of the choices. Who is it for? Reply {}.", choices_text(&choices));
        text_mobile(&ctx, db, &where_, &number, mobile_text(&user_id, &mobile, None, said), None, None).await?;
        return Ok(json!({ "userId": user_id, "contactId": null }));
    }
    let Some(last) = last.filter(|l| l.str("contactId").is_some_and(|c| !c.is_empty())) else {
        text_mobile(&ctx, db, &where_, &number, mobile_text(&user_id, &mobile, None, "Not sent: no text from a Contact has come to you from this number yet, so there is no one to reply to.".into()), None, None).await?;
        return Ok(json!({ "userId": user_id, "contactId": null }));
    };
    let mut choices: Vec<Value> = Vec::new();
    for f in copies.iter().rev() {
        let at = date_parse(f.str("sentAt").unwrap_or(""));
        let Some(contact_id) = f.str("contactId") else { continue };
        let Some(at) = at else { continue };
        if at <= answered_at || now - at > ASK_WITHIN_MS || choices.iter().any(|c| c.get("contactId").and_then(Value::as_str) == Some(contact_id)) {
            continue;
        }
        choices.push(json!({ "contactId": contact_id, "name": f.str("contactName").unwrap_or("a Contact"), "numberId": f.data.get("numberId").cloned().unwrap_or(Value::Null) }));
    }
    if choices.len() > 1 {
        let shown: Vec<Value> = choices.into_iter().take(9).collect();
        let mut data = JsonObject::new();
        data.insert("userId".into(), json!(user_id));
        data.insert("mobile".into(), json!(mobile));
        data.insert("numberId".into(), last.data.get("numberId").cloned().unwrap_or(Value::Null));
        data.insert("contactId".into(), last.data.get("contactId").cloned().unwrap_or(Value::Null));
        data.insert("body".into(), json!(body));
        data.insert("status".into(), json!("asked"));
        data.insert("messageId".into(), Value::Null);
        data.insert("choices".into(), Value::Array(shown.clone()));
        data.insert("askedAt".into(), json!(iso_ms(now)));
        data.insert("via".into(), json!(number.id));
        insert(&ctx, db, &where_, TEXT_REPLY, &data, InsertOptions::default()).await?;
        let said = format!("Not sent yet: texts from more than one Contact came to you. Who is it for? Reply {}.", choices_text(&shown));
        text_mobile(&ctx, db, &where_, &number, mobile_text(&user_id, &mobile, None, said), None, None).await?;
        return Ok(json!({ "userId": user_id, "contactId": null }));
    }
    let mut data = JsonObject::new();
    data.insert("userId".into(), json!(user_id));
    data.insert("mobile".into(), json!(mobile));
    data.insert("numberId".into(), last.data.get("numberId").cloned().unwrap_or(Value::Null));
    data.insert("contactId".into(), last.data.get("contactId").cloned().unwrap_or(Value::Null));
    data.insert("body".into(), json!(body));
    data.insert("status".into(), json!("received"));
    data.insert("messageId".into(), Value::Null);
    data.insert("via".into(), json!(number.id));
    if let Some(name) = last.data.get("contactName") {
        data.insert("name".into(), name.clone());
    }
    let made = insert(&ctx, db, &where_, TEXT_REPLY, &data, InsertOptions::default()).await?;
    event(&ctx, REPLY_RECEIVED, json!({ "replyId": made.id }), Some(&made.id));
    Ok(json!({ "userId": user_id, "contactId": last.data.get("contactId").cloned().unwrap_or(Value::Null) }))
}

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, place, where_ } = here(&ctx)?;
    let reply = match input.get("recordId").and_then(Value::as_str) {
        None => None,
        Some(id) => take_reply(db, &place, &where_, id).await?,
    };
    let Some(reply) = reply.filter(|r| r.str("status") == Some("received")) else {
        return kept(&ctx, json!({ "sent": false, "reason": "The reply is gone or was sent already." }));
    };
    let user_id = reply.str("userId").unwrap_or("").to_owned();
    let contact_id = reply.str("contactId").unwrap_or("").to_owned();
    let number = load(db, &where_, NUMBER, reply.str("numberId").unwrap_or(""), LoadOptions::default()).await?;
    let staff = require_staff(db, &place, &user_id, "userId").await.is_ok();
    let sight = if staff { contact_seen_by(&ctx, db, &place, &user_id, &contact_id, SEND).await? } else { None };
    let sent = match &sight {
        None => None,
        Some(_) => Some(
            call_tool(
                &ctx,
                SEND,
                json!({ "contactId": contact_id, "channel": "sms", "channelAccountId": reply.data.get("numberId").cloned().unwrap_or(Value::Null), "body": reply.data.get("body").cloned().unwrap_or(Value::Null), "asUser": user_id }),
                None,
            )
            .await?,
        ),
    };
    let message = match &sent {
        Some(CallResult::Ok { data, .. }) => Some(data.clone()),
        _ => None,
    };
    let why: Option<String> = if !staff {
        Some("You no longer work in this Sub-account.".into())
    } else {
        match &sent {
            None => Some("Your Role no longer lets you send messages to this Contact.".into()),
            Some(CallResult::Err(error)) => Some(error.message.clone()),
            Some(CallResult::Ok { .. }) => {
                if message.as_ref().and_then(|m| m.get("status")).and_then(Value::as_str) == Some("blocked") {
                    Some(message.as_ref().and_then(|m| m.get("statusDetail")).and_then(Value::as_str).unwrap_or("The send was stopped.").to_owned())
                } else {
                    None
                }
            }
        }
    };
    let mut data = reply.data.clone();
    data.insert("status".into(), json!(if why.is_none() { "sent" } else { "blocked" }));
    data.insert("messageId".into(), message.as_ref().and_then(|m| m.get("id")).cloned().unwrap_or(Value::Null));
    save(&ctx, db, &reply, &data, SaveOptions::default()).await?;
    if let Some(number) = number {
        let told = match (&why, &sight) {
            (Some(why), Some(sight)) => Some(without_hidden_addresses(db, &place, why, sight).await?),
            (why, _) => why.clone(),
        };
        let said = match told {
            None => format!("Sent to {}.", reply.str("name").unwrap_or("the Contact")),
            Some(told) => format!("Your reply was not sent. {told}"),
        };
        text_mobile(&ctx, db, &where_, &number, mobile_text(&user_id, reply.str("mobile").unwrap_or(""), None, said), None, None).await?;
    }
    Ok(json!({ "sent": why.is_none(), "reason": why }))
}

fn gone(reason: String) -> Value {
    json!({ "dispatch": { "gone": { "reason": reason } } })
}

async fn prepare(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let Some(text_obj) = load(db, &where_, TEXT_FORWARD, &text(&input, "id"), LoadOptions::default()).await? else { return Ok(gone("The text is gone.".into())) };
    if text_obj.str("status") != Some("queued") {
        return Ok(gone(format!("The text is {}.", text_obj.str("status").unwrap_or("undefined"))));
    }
    let code_id = text_obj.str("codeId").map(str::to_owned);
    let code = match &code_id {
        None => None,
        Some(code_id) => secrets::get(db, code_id, CODE_SECRET).await?,
    };
    if code_id.is_some() && code.is_none() {
        return Ok(gone("The code is gone.".into()));
    }
    let body = text_obj.str("body").unwrap_or("");
    let body_out = match &code {
        None => body.to_owned(),
        Some(code) => body.replacen(CODE_MASK, code, 1),
    };
    let to = text_obj.str("to").unwrap_or("");
    let from = text_obj.str("from").unwrap_or("");
    let send = json!({ "channel": "sms", "to": to, "body": body_out, "from": from, "account": text_obj.str("account").unwrap_or(from) });
    let charge = if text_obj.data.get("ownAccount").and_then(Value::as_bool) == Some(true) {
        json!({ "none": "sent over the Sub-account's own carrier account" })
    } else {
        let charge = text_charge(body, Some(to), Some(from));
        json!({ "item": charge.item, "units": charge.units })
    };
    let consent = if code.is_none() {
        json!({ "none": "a text to the Sub-account's own User's mobile, about their work" })
    } else {
        json!({ "channel": "sms", "purpose": "informational:verification", "checks": [{ "destination": { "phone": to } }] })
    };
    Ok(json!({ "dispatch": { "send": send, "consent": consent, "charge": charge } }))
}

async fn settle(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let id = text(&input, "id");
    let Some(text_obj) = load(db, &where_, TEXT_FORWARD, &id, LoadOptions { lock: true, trash: false }).await? else { return Ok(json!({ "id": id, "status": "gone" })) };
    let outcome = text(&input, "outcome");
    let status = match outcome.as_str() {
        "sent" => "sent",
        "unknown" => "unknown",
        "stopped" if input.get("status").and_then(Value::as_str) == Some("blocked") => "blocked",
        _ => "failed",
    };
    let detail = if outcome == "sent" {
        Value::Null
    } else {
        match input.get("reason") {
            Some(reason) => reason.clone(),
            None => json!(if outcome == "unknown" { "We cannot tell whether it reached the carrier, so it is not sent again." } else { "Not sent: it could not be handed to the carrier." }),
        }
    };
    let mut next = text_obj.data.clone();
    next.insert("status".into(), json!(status));
    next.insert("detail".into(), detail);
    next.insert("providerId".into(), input.get("providerId").cloned().unwrap_or_else(|| text_obj.data.get("providerId").cloned().unwrap_or(Value::Null)));
    if outcome == "sent" {
        next.insert("sentAt".into(), text_obj.data.get("sentAt").cloned().unwrap_or_else(|| json!(iso_ms(ctx.now()))));
    }
    if stringify(&Value::Object(next.clone())) != stringify(&Value::Object(text_obj.data.clone())) {
        save(&ctx, db, &text_obj, &next, SaveOptions::default()).await?;
    } else {
        ctx.activity.keep();
    }
    if let Some(code_id) = text_obj.str("codeId") {
        secrets::delete(db, code_id).await?;
    }
    let sent = outcome == "sent";
    let reservation_id = input.get("reservationId").and_then(Value::as_str).or(text_obj.str("reservationId")).map(str::to_owned);
    if sent || (reservation_id.is_some() && outcome != "unknown") {
        let to = text_obj.str("to").unwrap_or("");
        let quantity = if sent {
            match text_obj.data.get("units").filter(|u| !u.is_null()) {
                Some(units) => units.clone(),
                None => json!(text_charge(text_obj.str("body").unwrap_or(""), Some(to), text_obj.str("from")).units),
            }
        } else {
            json!(0)
        };
        let mut usage = JsonObject::new();
        usage.insert("key".into(), json!(format!("phone:text:{}", text_obj.id)));
        usage.insert("item".into(), json!(text_item(Some(to), TEXT_ITEM)));
        usage.insert("quantity".into(), quantity);
        if let Some(reservation_id) = &reservation_id {
            usage.insert("reservationId".into(), json!(reservation_id));
        }
        if let Some(provider_id) = input.get("providerId") {
            usage.insert("providerRef".into(), provider_id.clone());
        }
        if text_obj.data.get("ownAccount").and_then(Value::as_bool) == Some(true) {
            usage.insert("ownAccount".into(), json!(true));
        }
        record_usage(&ctx.activity, &Value::Object(usage), UsageWhere::default())?;
    }
    Ok(json!({ "id": text_obj.id, "status": status }))
}

pub fn tools() -> Vec<Tool> {
    vec![
        phone_tool(Tool {
            name: "phone.texts.forward",
            title: "Copy a Contact's text to Users' mobiles",
            description: "For Conversations, as the carrier's signed event brings a Contact's text to one of our numbers: copies it, from that number, to the mobile of each User who forwards texts (users.phone-settings.update), gets the number's texts (its own Users, or all who forward when it has none) and may read that Contact's conversation, named as that User sees the Contact (contactName is not shown). Each copy holds its price in the Wallet.",
            input: z::object([("channelAccountId", schemas::id()), ("messageId", schemas::id()), ("contactId", schemas::id()), ("contactName", z::string()), ("body", z::string())]),
            output: z::object([("forwarded", z::number().int().nonnegative())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            permission: CONVERSATIONS_EDIT,
            principals: vec![PrincipalKind::Provider],
            examples: vec![json!({ "channelAccountId": EXAMPLE_ID, "messageId": EXAMPLE_ID, "contactId": EXAMPLE_ID, "contactName": "Ada Lovelace", "body": "Is my order ready?" })],
            handler: handler(forward),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone.texts.reply",
            title: "Take a User's reply from their mobile",
            description: "For Conversations, as the carrier's signed event brings a text to one of our numbers from a mobile a User forwards texts to: it is that User's reply to the Contact whose text the carrier took there last from the number. It is kept, and the platform's own job sends it to the Contact as that User, through the same consent check, and tells the mobile whom it went to. When texts from more than one Contact reached the mobile in the last 30 minutes, since the User last replied from it, it is not guessed: the mobile is asked whom it is for, and the number it texts back picks the Contact. With no text to answer, the mobile is told so.",
            input: z::object([("channelAccountId", schemas::id()), ("from", z::string().min(1)), ("body", z::string())]),
            output: z::object([("userId", schemas::id().nullable()), ("contactId", schemas::id().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            permission: CONVERSATIONS_EDIT,
            principals: vec![PrincipalKind::Provider],
            examples: vec![json!({ "channelAccountId": EXAMPLE_ID, "from": "+12025550188", "body": "Yes, come by at 5" })],
            handler: handler(reply),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone.texts.reply.send",
            title: "Send a User's reply from their mobile",
            description: "The platform's own job: sends a reply a User texted from the mobile their texts are forwarded to, to the Contact it answers, from the number, as that User, through conversations.send and its checks, only while that User's own rights let them send to that Contact, and tells the mobile whom it went to. A reply stopped is explained to the mobile, with no address their Role hides.",
            input: event_job_input(),
            output: z::object([("sent", z::boolean()), ("reason", z::string().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects", "messages", "message_dispatches"],
            action_class: ActionClass::Irreversible,
            permission: CONVERSATIONS_VIEW,
            principals: vec![PrincipalKind::System],
            on_events: vec![REPLY_RECEIVED],
            platform_calls: vec![SEND],
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": REPLY_RECEIVED, "recordKind": "text", "recordId": EXAMPLE_ID })],
            handler: handler(send),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone.dispatch.prepare",
            title: "Prepare a text to a User's mobile to go",
            description: "For the dispatcher only: a text queued to a User's mobile (a Contact's text forwarded there, or a notice), as it leaves for the carrier. One no longer queued says so instead.",
            input: dispatch_ref(),
            output: dispatch_prepared(),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: CONVERSATIONS_VIEW,
            principals: vec![PrincipalKind::System],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(prepare),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone.dispatch.settle",
            title: "Record what became of a text to a User's mobile",
            description: "For the dispatcher only: what the carrier answered when a text to a User's mobile was handed over, recorded on it and charged to the Wallet once sent.",
            input: dispatch_settlement(),
            output: z::object([("id", z::uuid()), ("status", z::string())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            permission: CONVERSATIONS_VIEW,
            principals: vec![PrincipalKind::System],
            examples: vec![json!({ "id": EXAMPLE_ID, "outcome": "sent", "providerId": "SM0001" })],
            handler: handler(settle),
            ..Tool::default()
        }),
    ]
}

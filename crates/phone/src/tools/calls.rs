// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use madops_base::collate::locale_compare;
use madops_base::context::{BusinessEventInput, CallResult, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::js::{date_parse, truthy};
use madops_base::front::erasing::{CALL_RECORDINGS, is_on};
use madops_base::json::{JsonObject, iso_ms};
use madops_base::ids::is_uuid;
use madops_base::kit::{event_job_input, fix_page, hide_secrets, kept, sign_claims, uuidv7};
use madops_base::record::util::maker_of;
use madops_base::visibility::RecordVisibility;
use madops_base::record::{EXAMPLE_ID, Place, contact_sight, hold_records, place_of, reads_contacts, require_right, require_staff, user_in_sub_account};
use madops_base::seams::declared::phone::{CallChannel, CallControl, CallLegKind, CallLegRequest, CallRequest, OwnNumberRef, RingApart, RoomRing};
use madops_base::seams::engine::{SEND_LIMIT_CHECK, due_event, hold_outside_send_limit, take_due};
use madops_base::shared::email_layout::{EmailBlock, FileTile};
use madops_base::shared::hidden_addresses::{hides_any, unseen_addresses_of};
use madops_base::shared::js::{SPACE_CLASS, is_space, number_string, stringify as js_stringify, to_lower, trim};
use madops_base::shared::phone::{dialable_phone, display_phone};
use madops_base::shared::wall_clock::{Clock, offset_at, short_zone_name, time_in_words};
use madops_base::shared::words::words;
use madops_base::shared::{HIDDEN_ADDRESS, UNPRICED, hidden_addresses, wallet_cause, wallet_stop, wallet_stopped};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CostEstimate, GuidePrice, HeldReservation, Permission, ReserveRequest, RoleAction, Spends, TakesAway, Tool, ToolNeed, ToolScope, UndoRule, WhenRefused, handler, WhenPaused};
use madops_base::z;
use regex::Regex;
use serde_json::{Value, json};

use crate::calls::{CALLS_ADD, BLOCK_TOOL, CALL, UNCONFIRMED_MS, UNPRICED_CALL, agents_ring, block_guide_with, block_item, by_ai_agent, call_in_conversation, call_of, call_out, call_out_item, call_out_item_with,
    covered_until, end_patch, ended_event, high_risk_off, left_by, left_words, metered, new_call, notice_twiml, only_agent_on, others_on, pay_transcript, placed_legs, plan_block, recording_out, settings_of, settle_minutes, transcript_at_end, transcription_out, waits_until,
    with_audio, with_routes,
};
use crate::common::{
    ADDRESSES, CONVERSATIONS_EDIT, CONVERSATIONS_VIEW, Deps, HOLDERS, PRICE_CALL_BLOCK_MINUTES, SEND, SENDERS, SETTINGS, account_where, ask_of, call_seen_by, call_tool, charge, configuration, consent_for,
    contact_named, contact_of, dialable, event, guide_with, held_reservation, here, hold_outside_leg, holder_of_number, invalid, is_agent, must_call, not_found, now_iso, number_at, phone_to_reach,
    phone_tool, release_held, retry_key, sees_call, sees_contact, sender_contact, takes_part, unanswered, user_of,
};
use crate::numbers::{NUMBER, calling_number, can_call, numbers_of, on_own_carrier};
use crate::schemas;
use crate::store::{Forget, InsertOptions, LoadOptions, Obj, SaveOptions, Where, by_key, forget_ask, insert, line_kind, list, list_where, load, mark_asking, mark_leaving, mark_ringing, marked_by, newest_calls, newest_each, outside_carrier, same, save, settle_ask, where_of};
use crate::tools::own_carrier::{OwnCarrierAccount, own_carrier_account};
use crate::tools::whatsapp::whats_app_line;
use madops_base::json::object_of as object;
use madops_base::json::str_in as s;

const NATIVE_DIAL: &str = "phone.call.native-dial-ready";
const PHONE_SEND: Permission = Permission { module: "phone", action: RoleAction::Send };
const LEAVING_MS: f64 = 10_000.0;
const ROOM_PLACERS: [&str; 2] = ["live-ai-agents.outbound.start", "live-ai-agents.test"];
const BLOCK_UNITS: f64 = PRICE_CALL_BLOCK_MINUTES as f64;

fn is_null(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Null))
}

fn nn(v: Option<&Value>) -> Option<&Value> {
    v.filter(|v| !v.is_null())
}

fn on(d: &JsonObject, k: &str) -> bool {
    d.get(k).is_some_and(truthy)
}

fn ok(v: &Value) -> bool {
    v.get("ok") == Some(&Value::Bool(true))
}

fn text(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => number_string(n.as_f64().unwrap_or(f64::NAN)),
        Some(other) => js_stringify(other),
    }
}

fn num(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(f64::NAN)
}

fn js_value(n: f64) -> Value {
    crate::common::js_number_value(n)
}

fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b) }
}

fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

fn parse_ms(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_str).and_then(date_parse).map(|ms| ms as f64).unwrap_or(f64::NAN)
}

fn spread(out: &mut JsonObject, from: JsonObject) {
    for (k, v) in from {
        out.insert(k, v);
    }
}

fn put(out: &mut JsonObject, k: &str, v: Option<&Value>) {
    if let Some(v) = v {
        out.insert(k.into(), v.clone());
    }
}

fn usage(pairs: Vec<(&str, Value)>) -> JsonObject {
    let mut out = JsonObject::new();
    for (k, v) in pairs {
        out.insert(k.into(), v);
    }
    out
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, Error> {
    serde_json::to_value(value).map_err(|e| Error::other(e.to_string()))
}

fn state_of<'a>(d: &'a JsonObject, k: &str) -> &'a str {
    d.get(k).and_then(|v| v.get("state")).and_then(Value::as_str).unwrap_or("")
}

fn legs_of(d: &JsonObject) -> Vec<Value> {
    d.get("legs").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn own_number_ref(own: &OwnCarrierAccount) -> Option<OwnNumberRef> {
    own.own_number.as_ref().map(|o| OwnNumberRef { account_id: o.account_id.clone(), sub_account_id: o.sub_account_id.clone(), number_id: o.number_id.clone() })
}

fn channel_of(v: Option<&Value>) -> Option<CallChannel> {
    match v.and_then(Value::as_str) {
        Some("call") => Some(CallChannel::Call),
        Some("whatsapp") => Some(CallChannel::Whatsapp),
        _ => None,
    }
}

fn spoken_at(at: &str, time_zone: &str, clock: &str) -> Result<String, Error> {
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let at = date_parse(at).ok_or_else(|| Error::other("Invalid time value"))?;
    let locale = if clock == "24h" { "en-GB" } else { "en-US" };
    let (zone, name) = match short_zone_name(at, time_zone, locale) {
        Some(name) => (time_zone, name),
        None => ("UTC", "UTC".to_owned()),
    };
    let p = madops_base::shared::js::parts(at + offset_at(at, zone));
    let weekday = DAYS[p.weekday as usize];
    let month = MONTHS[p.month as usize - 1];
    if clock == "24h" {
        Ok(format!("{weekday}, {} {month} {} at {:02}:{:02} {name}", p.day, p.year, p.hour, p.minute))
    } else {
        let hour = (p.hour + 11) % 12 + 1;
        let period = if p.hour < 12 { "AM" } else { "PM" };
        Ok(format!("{weekday}, {month} {}, {} at {hour}:{:02} {period} {name}", p.day, p.year, p.minute))
    }
}

fn space_inner() -> &'static str {
    &SPACE_CLASS[1..SPACE_CLASS.len() - 1]
}

static PHONE_WRITTEN: LazyLock<Regex> = LazyLock::new(|| {
    let set = format!(r"[+\x{{FF0B}}\p{{Nd}}\p{{Zs}}{}().\p{{Pd}}/]", space_inner());
    Regex::new(&format!(r"^{set}*\p{{Nd}}{set}*$")).expect("phone written pattern")
});

static HOLDS_PHONE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"\p{{Nd}}(?:[\p{{Zs}}{}().\p{{Pd}}/]*\p{{Nd}}){{5,}}", space_inner())).expect("holds phone pattern"));

fn dials_emergency(to: Option<&str>) -> bool {
    to.is_some_and(|to| to.chars().filter(char::is_ascii_digit).collect::<String>() == "911")
}

fn sip_address(address: &str) -> bool {
    address.strip_prefix("sip:").is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| !is_space(c) && c != '<' && c != '>' && c != '"'))
}

async fn pick_number(ctx: &Ctx, db: &Db, where_: &Where, deps: &Deps, to: &str, contact_id: Option<&str>, picked: Option<&str>) -> Result<Option<Obj>, Error> {
    if let Some(picked) = picked {
        return Ok(Some(calling_number(db, where_, picked, deps, "channelAccountId").await?));
    }
    let now = deps.now();
    let usable: Vec<Obj> = numbers_of(db, where_, None).await?.into_iter().filter(|n| can_call(&n.data, now)).collect();
    if let Some(contact_id) = contact_id {
        let past = list_where(db, where_, CALL, "contactId", contact_id).await?.into_iter().filter(|c| !on(&c.data, "logged") && !is_null(c.data.get("channelAccountId"))).last();
        if let Some(past) = past
            && let Some(last) = usable.iter().find(|n| past.data.get("channelAccountId").and_then(Value::as_str) == Some(n.id.as_str()))
        {
            return Ok(Some(last.clone()));
        }
    }
    let me = user_of(ctx);
    if let Some(me) = &me
        && let Some(mine) = usable.iter().find(|n| n.data.get("userIds").and_then(Value::as_array).is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(me.as_str()))))
    {
        return Ok(Some(mine.clone()));
    }
    let settings = settings_of(db, where_).await?;
    if on(&settings, "localPresence") && to.starts_with("+1") {
        let area: String = to.chars().skip(2).take(3).collect();
        if let Some(local) = usable.iter().find(|n| {
            let number = s(&n.data, "number").unwrap_or("");
            number.starts_with("+1") && number.chars().skip(2).take(3).collect::<String>() == area
        }) {
            return Ok(Some(local.clone()));
        }
    }
    Ok(usable.iter().find(|n| on(&n.data, "default")).or(usable.first()).cloned())
}

fn recording_link(secret: &str, origin: &str, call_id: &str, expires: i64) -> String {
    format!("{origin}/phone/recordings/{call_id}?token={}", sign_claims(secret.as_bytes(), &json!({ "c": call_id, "e": expires })))
}

fn not_confirmed(reason: &str) -> String {
    format!(
        "The carrier did not confirm the call ({reason}), so it is not dialled again. It goes on if the carrier reports it within {} hours; after that it is marked failed.",
        UNCONFIRMED_MS / 3_600_000
    )
}

async fn answer_retried(ctx: &Ctx, db: &Db, earlier: Obj) -> Result<Value, Error> {
    let d = &earlier.data;
    if !sees_call(ctx, &Value::Object(d.clone())).await? {
        return Err(not_found().into());
    }
    let waiting = s(d, "status") == Some("queued") && is_null(d.get("carrierRef")) && is_null(d.get("statusDetail"));
    let asked = if is_null(d.get("endedAt")) && d.contains_key("item") && nn(d.get("reservationId")).is_some() {
        ctx.services.reserve(ReserveRequest { item: text(d.get("item")), units: BLOCK_UNITS, sub_account_id: None, hold_days: None }).await?
    } else {
        None
    };
    let anew = match asked {
        Some(HeldReservation::Reserved { id, item, .. }) if d.get("reservationId").and_then(Value::as_str) != Some(id.as_str()) => Some((id, item)),
        _ => None,
    };
    if let Some((id, item)) = &anew {
        charge(ctx, &format!("call-retry:{}", earlier.id), usage(vec![("item", json!(item)), ("quantity", json!(0)), ("reservationId", json!(id))]), None)?;
    }
    let shown_as = contact_sight(ctx, &place_of(&ctx.tenant)?).await?;
    if !waiting {
        let answer = call_out(db, &earlier, &shown_as).await?;
        return Ok(if anew.is_none() { kept(ctx, answer) } else { answer });
    }
    let mut data = d.clone();
    data.insert("statusDetail".into(), json!(not_confirmed("no answer")));
    let saved = save(ctx, db, &earlier, &data, SaveOptions { made: true, ..SaveOptions::default() }).await?;
    call_out(db, &saved, &shown_as).await
}

async fn live_call(db: &Db, where_: &Where, id: &str) -> Result<Obj, Error> {
    call_of(db, where_, id, true).await
}

async fn call_shown(ctx: &Ctx, db: &Db, call: &Obj) -> Result<Value, Error> {
    call_shown_as(ctx, db, call, &contact_sight(ctx, &place_of(&ctx.tenant)?).await?).await
}

async fn call_shown_as(ctx: &Ctx, db: &Db, call: &Obj, shown_as: &RecordVisibility) -> Result<Value, Error> {
    let mut out = call_out(db, call, shown_as).await?;
    let Some(contact_id) = s(&call.data, "contactId") else { return Ok(out) };
    if !sees_contact(ctx, contact_id).await? {
        out["contactName"] = json!(contact_named(db, &place_of(&ctx.tenant)?, contact_id, shown_as).await?);
        out["contactId"] = Value::Null;
        out["conversationId"] = Value::Null;
    }
    Ok(out)
}

async fn visible_call(ctx: &Ctx, db: &Db, where_: &Where, id: &str, lock: bool) -> Result<Obj, Error> {
    let call = call_of(db, where_, id, lock).await?;
    if !sees_call(ctx, &Value::Object(call.data.clone())).await? {
        return Err(not_found().into());
    }
    Ok(call)
}

fn ended(call: &JsonObject) -> bool {
    !is_null(call.get("endedAt"))
        || matches!(s(call, "status"), Some("blocked" | "completed" | "missed" | "voicemail" | "forwarded" | "rejected" | "failed" | "busy"))
}

async fn on_call(ctx: &Ctx, call: &JsonObject, what: &str) -> Result<(), Error> {
    if ended(call) {
        return Err(invalid("id", "The call has ended.").into());
    }
    if s(call, "status") != Some("in-progress") {
        return Err(invalid("id", format!("The call has not been answered yet, so there is nobody on it to {what}.")).into());
    }
    if let Some(me) = user_of(ctx)
        && legs_of(call).iter().any(|leg| leg.get("userId").and_then(Value::as_str) == Some(me.as_str()) && leg.get("state").and_then(Value::as_str) == Some("connected"))
    {
        return Ok(());
    }
    require_right(ctx, &place_of(&ctx.tenant)?, SETTINGS.module, SETTINGS.action, "taking control of a call you are not on").await
}

async fn not_ringing(ctx: &Ctx, call: &JsonObject) -> Result<(), Error> {
    let Some(rung) = agents_ring(call, ctx.now()) else { return Ok(()) };
    let who = match nn(rung.get("userId")) {
        Some(user) => user_in_sub_account(here(ctx)?.db, &place_of(&ctx.tenant)?, &text(Some(user))).await?.name,
        None => text(rung.get("to")),
    };
    Err(invalid("id", format!("The AI agent is ringing {who}. Try again once that is over.")).into())
}

async fn emergency_notice(ctx: &Ctx, db: &Db, call: &Obj, number: &Obj) -> Result<(), Error> {
    let contacts = by_key(db, &account_where(ctx), "emergency-contacts", "account", false).await?;
    let chosen: Vec<String> = contacts.as_ref().and_then(|c| nn(c.data.get("userIds"))).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    if chosen.is_empty() {
        return Ok(());
    }
    let place = place_of(&ctx.tenant)?;
    let mut user_ids: Vec<String> = Vec::new();
    let mut unreachable: Vec<String> = Vec::new();
    for id in &chosen {
        let found = user_in_sub_account(db, &place, id).await?;
        if found.ok {
            user_ids.push(id.clone());
        } else {
            unreachable.push(found.name);
        }
    }
    let user_param = match call.data.get("userId").and_then(Value::as_str) {
        Some(id) => Param::from(id),
        None => Param::Null,
    };
    let rows = db.query("SELECT name FROM users WHERE account_id = $1 AND id = $2", &[Param::from(ctx.tenant.account_id.as_str()), user_param]).await?;
    let caller = rows.first().and_then(|row| row.str("name")).unwrap_or_else(|| "Someone".to_owned());
    let address = number.data.get("emergencyAddress").and_then(|e| e.get("address")).filter(|a| truthy(a));
    let where_text = match address {
        Some(address) => {
            let mut parts: Vec<Value> = address.get("lines").and_then(Value::as_array).cloned().unwrap_or_default();
            for k in ["city", "region", "postalCode", "country"] {
                parts.push(address.get(k).cloned().unwrap_or(Value::Null));
            }
            parts.iter().filter(|p| truthy(p)).map(|p| text(Some(p))).collect::<Vec<_>>().join(", ")
        }
        None => "no saved address".to_owned(),
    };
    let number_text = text(number.data.get("number"));
    let started = text(call.data.get("startedAt"));
    if !unreachable.is_empty() {
        let place_name = db
            .query("SELECT name FROM sub_accounts WHERE account_id = $1 AND id = $2", &[Param::from(place.account_id.as_str()), Param::from(place.sub_account_id.as_str())])
            .await?
            .first()
            .and_then(|row| row.str("name"))
            .unwrap_or_else(|| "this Sub-account".to_owned());
        let missed = unreachable.join(", ");
        let reached = if user_ids.is_empty() { "nobody got it".to_owned() } else { "the other 911 email contacts got it".to_owned() };
        event(
            ctx,
            "phone.emergency.contacts-unreachable",
            json!({
                "callId": call.id,
                "number": number_text,
                "attention": {
                    "key": format!("emergency-unreachable:{}", call.id),
                    "kind": "emergency-contact-unreachable",
                    "title": format!("{missed} did not get the 911 email for a call from {number_text}"),
                    "detail": format!("{caller} called 911 from {number_text} at {started}. {missed} cannot open {place_name}, so the email about it did not go to them; {reached}. Give them access to {place_name} in Staff, or choose other 911 email contacts."),
                    "about": { "kind": "call", "id": call.id },
                    "fix": { "label": "Open Staff", "tool": null, "input": null, "url": "/agency/settings/staff" },
                    "news": true,
                    "right": { "module": "phone", "action": "manage-settings" },
                },
            }),
            Some(&call.id),
        );
    }
    if user_ids.is_empty() {
        return Ok(());
    }
    let sent = call_tool(
        ctx,
        "notifications.send",
        json!({
            "userIds": user_ids,
            "kind": "emergency-call",
            "title": format!("911 call from {number_text}"),
            "body": format!("{caller} called 911 from {number_text} at {started}. Emergency address: {where_text}."),
            "recordId": call.id,
        }),
        None,
    )
    .await?;
    if let CallResult::Err(error) = sent {
        event(
            ctx,
            "phone.emergency.notice-failed",
            json!({
                "callId": call.id,
                "number": number_text,
                "reason": error.message,
                "fix": "Check the 911 email contacts and the email provider.",
                "attention": {
                    "key": format!("emergency-notice:{}", call.id),
                    "kind": "emergency-notice-failed",
                    "title": format!("The 911 email for a call from {number_text} could not be sent"),
                    "detail": format!("{caller} called 911 from {number_text} at {started}, and the email to the 911 contacts failed: {}", error.message),
                    "about": { "kind": "call", "id": call.id },
                    "fix": { "label": "Check the 911 email contacts", "tool": null, "input": null, "url": null },
                    "news": true,
                    "right": { "module": "phone", "action": "manage-settings" },
                },
            }),
            Some(&call.id),
        );
    }
    Ok(())
}

fn guide_item(to: Option<&str>) -> String {
    match to.and_then(|to| dialable_phone(to, None)) {
        None => "voice.out".to_owned(),
        Some(e164) => with_routes(|prices| call_out_item_with(prices, &e164, None)),
    }
}

fn estimate(amount: f64, description: String) -> CostEstimate {
    CostEstimate { amount_micros: amount as i64, currency: "USD".into(), description }
}

fn start_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let to = input.get("to").and_then(Value::as_str);
    let amount = if dials_emergency(to) {
        0.0
    } else {
        let item = if input.get("channel").and_then(Value::as_str) == Some("whatsapp") { "voice.out".to_owned() } else { guide_item(to) };
        block_guide_with(guide_with(price).as_ref(), &item)
    };
    estimate(amount, format!("The first {PRICE_CALL_BLOCK_MINUTES} minutes of the call"))
}

fn transfer_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let number = input.get("to").and_then(|to| to.get("number"));
    let amount = match number {
        Some(number) => block_guide_with(guide_with(price).as_ref(), &guide_item(number.as_str())),
        None => 0.0,
    };
    estimate(amount, "The first minutes of a transfer to an outside number".to_owned())
}

fn participant_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let number = input.get("number");
    let amount = match number {
        Some(number) if input.get("userId").is_none() => block_guide_with(guide_with(price).as_ref(), &guide_item(number.as_str())),
        _ => 0.0,
    };
    estimate(amount, "The first minutes of the added leg".to_owned())
}

fn block_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let item = block_item(input.get("data").and_then(|d| d.get("item")).unwrap_or(&Value::Null));
    estimate(block_guide_with(guide_with(price).as_ref(), &item), "A call's next minutes".to_owned())
}

fn block_reserve(input: &Value) -> Option<ReserveRequest> {
    let data = input.get("data");
    let phase = data.and_then(|d| d.get("phase")).and_then(Value::as_str);
    if phase == Some("end") || phase == Some("give-up") {
        return None;
    }
    Some(ReserveRequest { item: block_item(data.and_then(|d| d.get("item")).unwrap_or(&Value::Null)), units: BLOCK_UNITS, sub_account_id: None, hold_days: None })
}

fn new_fields(pairs: Vec<(&str, Value)>) -> JsonObject {
    usage(pairs)
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let here_ = here(&ctx)?;
    let (db, place, where_) = (here_.db, here_.place, here_.where_);
    if let Some(key) = retry_key(&ctx)
        && let Some(earlier) = by_key(db, &where_, CALL, &key, true).await?
    {
        return answer_retried(&ctx, db, earlier).await;
    }
    let input_to = input.get("to").and_then(Value::as_str);
    let emergency = dials_emergency(input_to);
    let channel = input.get("channel").and_then(Value::as_str).unwrap_or("call").to_owned();
    let call_type = input.get("callType").and_then(Value::as_str).unwrap_or("live").to_owned();
    let room = input.get("room").cloned();
    if emergency && (is_agent(&ctx) || ctx.tenant.principal.kind == PrincipalKind::App) {
        return Err(ToolError::new(ErrorCode::Forbidden, "911 is never placed by an agent, a workflow or an App.").into());
    }
    if channel == "whatsapp" && emergency {
        return Err(invalid("channel", "911 is called from a number, never over WhatsApp.").into());
    }
    if let Some(room) = &room {
        if call_type != "ai" || channel != "call" || emergency || input.get("ringFirst").is_some() {
            return Err(invalid("room", "Only a Live AI agent's phone call (callType ai) goes to its voice room first.").into());
        }
        if !sip_address(room.get("address").and_then(Value::as_str).unwrap_or("")) {
            return Err(invalid("room.address", "The voice room's address is not a SIP address.").into());
        }
    }
    let contact_in = input.get("contactId").and_then(Value::as_str);
    let mut contact: Option<Value> = match contact_in {
        None => None,
        Some(id) => Some(contact_of(&ctx, id).await?),
    };
    let reached = match &contact {
        Some(contact) if !emergency && input_to.is_none() => phone_to_reach(&ctx, &text(contact.get("id"))).await?,
        _ => None,
    };
    let to: String = if emergency {
        "911".to_owned()
    } else if let Some(input_to) = input_to {
        number_at(db, &place, "to", input_to).await?
    } else if let Some(reached) = reached {
        if !dialable(&reached) {
            return Err(invalid(
                "contactId",
                "The Contact's phone number cannot be called as it is: it is not a complete number with its country code. Correct it on the Contact, then call again.",
            )
            .into());
        }
        reached
    } else {
        return Err(match contact_in {
            None => invalid("to", "Say who to call: a Contact or a number."),
            Some(_) => invalid("contactId", "The Contact has no phone number to call."),
        }
        .into());
    };
    let mut shared = false;
    if contact.is_none() && !emergency {
        if let Some(holder) = holder_of_number(&ctx, &to).await? {
            contact = Some(contact_of(&ctx, &holder).await?);
        } else if let Some(holder) = sender_contact(&ctx, &to).await? {
            contact = Some(contact_of(&ctx, &holder).await?);
            shared = true;
        }
    }
    if let Some(id) = &ctx.operation_id
        && let Some(earlier) = by_key(db, &where_, CALL, &format!("operation:{id}"), true).await?
    {
        let principal = &ctx.tenant.principal;
        let maker = maker_of(db, &place, &line_kind(CALL), &earlier.id).await?;
        if maker != json!({ "kind": principal.kind.as_str(), "id": principal.id })
            || earlier.str("to") != Some(to.as_str())
            || earlier.str("contactId") != contact.as_ref().and_then(|c| c["id"].as_str())
            || earlier.str("channel") != Some(channel.as_str())
            || earlier.str("callType") != Some(call_type.as_str())
            || earlier.str("purpose") != input["purpose"].as_str()
            || input["channelAccountId"].as_str().is_some_and(|id| earlier.str("channelAccountId") != Some(id))
            || earlier.get("ringFirst").is_some() || earlier.bool("roomFirst")
            || ["room", "ringFirst", "verifiedNumberId", "transcribe", "record", "detectVoicemail", "requestPermission"].iter().any(|k| input.get(*k).is_some())
        {
            return Err(ToolError::new(ErrorCode::OperationConflict, "This operation id was already used with a different tool or input. Use a new operation id.").into());
        }
        return answer_retried(&ctx, db, earlier).await;
    }
    if !emergency {
        hold_outside_send_limit(&ctx, std::slice::from_ref(&to), None).await?;
    }
    let settings = settings_of(db, &where_).await?;
    let hides_phone = hidden_addresses(&contact_sight(&ctx, &place_of(&ctx.tenant)?).await?.hidden_fields).phone;
    let called = if input_to.is_some() || !hides_phone { to.clone() } else { "this Contact".to_owned() };
    if !emergency && let Some(risky) = high_risk_off(&to, &settings) {
        return Err(invalid("to", format!("Calls to {called} go to a high-risk destination ({risky}), which is off for this Sub-account. An Admin can turn it on in phone settings.")).into());
    }
    let contact_id: Option<String> = contact.as_ref().map(|c| text(c.get("id")));
    let channel_account = input.get("channelAccountId").and_then(Value::as_str);
    let picked = if channel == "whatsapp" {
        Some(whats_app_line(&ctx, db, &where_, channel_account).await?)
    } else {
        pick_number(&ctx, db, &where_, &deps, &to, contact_id.as_deref(), channel_account).await?
    };
    let me = user_of(&ctx);
    let Some(number) = picked else {
        let failed = insert(
            &ctx,
            db,
            &where_,
            CALL,
            &new_call(
                &deps,
                new_fields(vec![
                    ("contactId", json!(contact_id)),
                    ("direction", json!("outbound")),
                    ("from", json!("")),
                    ("to", json!(to)),
                    ("callerId", json!("")),
                    ("status", json!("failed")),
                    ("userId", json!(me)),
                    ("emergency", json!(emergency)),
                    ("endedAt", json!(now_iso(&deps))),
                    ("statusDetail", json!("This Sub-account has no number that can place calls. Buy a voice number.")),
                ]),
            ),
            InsertOptions::default(),
        )
        .await?;
        event(&ctx, "phone.call.failed", json!({ "callId": failed.id, "reason": "no-number", "fix": "Buy a voice number." }), Some(&failed.id));
        return call_shown(&ctx, db, &failed).await;
    };
    let own = on_own_carrier(&number.data);
    if !emergency
        && on(&settings, "outcomeRequired")
        && let Some(me) = &me
    {
        let mine = list_where(db, &where_, CALL, "userId", me)
            .await?
            .into_iter()
            .filter(|c| s(&c.data, "direction") == Some("outbound") && !on(&c.data, "logged") && !on(&c.data, "emergency") && s(&c.data, "status") != Some("blocked"))
            .last();
        if let Some(mine) = mine
            && is_null(mine.data.get("outcomeId"))
            && is_null(mine.data.get("outcome"))
            && (is_null(mine.data.get("contactId")) || takes_part(&ctx, &Value::Object(mine.data.clone())) || reads_contacts(&ctx, &place).await?)
            && !list(db, &where_, "outcome", false).await?.is_empty()
        {
            return Err(invalid("outcomeId", "Choose an outcome for your last call before you dial again.").into());
        }
    }
    let number_text = text(number.data.get("number"));
    let mut caller_id = number_text.clone();
    if let Some(verified_id) = input.get("verifiedNumberId").and_then(Value::as_str) {
        let Some(verified) = load(db, &where_, "verified-number", verified_id, LoadOptions::default()).await? else { return Err(not_found().into()) };
        if s(&verified.data, "status") != Some("verified") {
            return Err(invalid("verifiedNumberId", format!("{} is not verified yet.", text(verified.data.get("number")))).into());
        }
        caller_id = text(verified.data.get("number"));
    }
    let recording_settings = number.data.get("recording");
    let records = recording_settings.and_then(|r| r.get("record")).is_some_and(truthy);
    let transcribes = recording_settings.and_then(|r| r.get("transcribe")).is_some_and(truthy);
    let words = crate::calls::notice_words(&number.data);
    let recording = match input.get("record").and_then(Value::as_bool) {
        Some(asked) if call_type == "ai" => json!({ "state": if asked { "recording" } else { "off" }, "noticePlayed": false }),
        _ => json!({ "state": if records { "recording" } else { "off" }, "noticePlayed": !words.is_null() }),
    };
    let transcribing = if call_type == "ai" {
        match nn(input.get("transcribe")) {
            Some(asked) => truthy(asked),
            None => transcribes,
        }
    } else {
        transcribes
    };
    let mut asked_fields = new_fields(vec![
        ("contactId", json!(contact_id)),
        ("channel", json!(channel)),
        ("channelAccountId", json!(number.id)),
        ("direction", json!("outbound")),
        ("from", json!(number_text)),
        ("to", json!(to)),
        ("callerId", json!(caller_id)),
        ("status", json!("queued")),
        ("userId", json!(me)),
        ("emergency", json!(emergency)),
        ("purpose", input.get("purpose").cloned().unwrap_or(Value::Null)),
        ("callType", json!(call_type)),
        ("recording", recording),
        ("noticeWords", words),
        ("transcription", json!({ "state": if transcribing { "pending" } else { "off" }, "reason": null })),
        ("ownCarrier", json!(own)),
    ]);
    put(&mut asked_fields, "fromChatId", input.get("fromChatId"));
    if room.is_some() {
        asked_fields.insert("roomFirst".into(), json!(true));
    }
    if let Some(agent) = input.get("aiAgent") {
        asked_fields.insert("aiAgentId".into(), agent["id"].clone());
        asked_fields.insert("aiAgentName".into(), agent["name"].clone());
    }
    if !emergency {
        let item = if channel == "whatsapp" { "voice.out".to_owned() } else { call_out_item(&deps, &to, Some(&caller_id)) };
        asked_fields.insert("item".into(), json!(item));
    }
    let fields = new_call(&deps, asked_fields);
    let item: Option<String> = if emergency || own { None } else { s(&fields, "item").map(str::to_owned) };
    let held = match &item {
        None => None,
        Some(item) => ctx.services.reserve(ReserveRequest { item: item.clone(), units: BLOCK_UNITS, sub_account_id: None, hold_days: None }).await?,
    };
    let hold_id = match &held {
        Some(HeldReservation::Reserved { id, .. }) => Some(id.clone()),
        _ => None,
    };
    let refused_reason = match &held {
        Some(HeldReservation::Refused { reason, .. }) => Some(reason.clone()),
        _ => None,
    };
    let give_back = |key: String| -> Result<(), Error> {
        match (&item, &hold_id) {
            (Some(item), Some(hold)) => charge(&ctx, &key, usage(vec![("item", json!(item)), ("quantity", json!(0)), ("reservationId", json!(hold))]), None),
            _ => Ok(()),
        }
    };
    if let Some(item) = &item
        && (item == UNPRICED_CALL || refused_reason.as_deref() == Some(UNPRICED))
    {
        let mut data = fields.clone();
        data.insert("status".into(), json!("blocked"));
        data.insert("blockedReason".into(), json!("unpriced"));
        data.insert("statusDetail".into(), json!(format!("Not dialled: calls to {called} have no price here yet, so they are not placed.")));
        let blocked = insert(&ctx, db, &where_, CALL, &data, InsertOptions::default()).await?;
        event(&ctx, "phone.call.blocked", json!({ "callId": blocked.id, "contactId": blocked.data.get("contactId"), "reason": "unpriced" }), Some(&blocked.id));
        return call_shown(&ctx, db, &blocked).await;
    }
    if let Some(reason) = &refused_reason {
        let blocked_reason = wallet_stop(reason);
        let mut data = fields.clone();
        data.insert("status".into(), json!("blocked"));
        data.insert("blockedReason".into(), json!(blocked_reason));
        data.insert("statusDetail".into(), json!(wallet_stopped("Not dialled", reason, Some("call again"))));
        let blocked = insert(&ctx, db, &where_, CALL, &data, InsertOptions::default()).await?;
        event(&ctx, "phone.call.blocked", json!({ "callId": blocked.id, "contactId": blocked.data.get("contactId"), "reason": blocked_reason }), Some(&blocked.id));
        return call_shown(&ctx, db, &blocked).await;
    }
    if !emergency {
        let purpose = input.get("purpose").and_then(Value::as_str).unwrap_or("informational:conversation");
        let number_alone = if shared { Some(consent_for(&ctx, None, &to, purpose).await?) } else { None };
        let unattached = number_alone.as_ref().is_some_and(|alone| !alone.allowed);
        let decision = match number_alone {
            Some(alone) if !alone.allowed => alone,
            _ => consent_for(&ctx, contact_id.as_deref(), &to, purpose).await?,
        };
        if !decision.allowed {
            let mut data = fields.clone();
            if unattached {
                data.insert("contactId".into(), Value::Null);
            }
            data.insert("status".into(), json!("blocked"));
            data.insert("blockedReason".into(), json!(decision.refusal.clone().unwrap_or_else(|| "consent-unavailable".to_owned())));
            data.insert("statusDetail".into(), json!(if decision.message.is_empty() { "The consent check did not allow this call.".to_owned() } else { decision.message.clone() }));
            let blocked = insert(&ctx, db, &where_, CALL, &data, InsertOptions::default()).await?;
            event(&ctx, "phone.call.blocked", json!({ "callId": blocked.id, "contactId": blocked.data.get("contactId"), "reason": blocked.data.get("blockedReason") }), Some(&blocked.id));
            give_back(format!("call:{}", blocked.id))?;
            return call_shown(&ctx, db, &blocked).await;
        }
    }
    let display = number.data.get("displayName");
    let caller_name: Option<String> =
        if display.and_then(|d| d.get("status")).and_then(Value::as_str) == Some("approved") { display.and_then(|d| d.get("name")).and_then(Value::as_str).map(str::to_owned) } else { None };
    let ring_first: Option<String> = if !emergency && channel == "call" { input.get("ringFirst").and_then(Value::as_str).map(str::to_owned) } else { None };
    let mut ring_name = String::new();
    if let Some(ring) = &ring_first {
        let user = user_in_sub_account(db, &place, ring).await?;
        if !user.ok {
            return Err(invalid("ringFirst", format!("{} cannot take this Sub-account's calls.", user.name)).into());
        }
        ring_name = user.name;
    }
    let own_account = if own { own_carrier_account(db, &where_, &number).await? } else { OwnCarrierAccount::default() };
    let own_number = own_number_ref(&own_account);
    let via = if caller_id != number_text { Some(number_text.clone()) } else { None };
    let live = ring_first.is_none()
        && me.is_some()
        && call_type != "ai"
        && !emergency
        && channel == "call"
        && room.is_none()
        && own_number.is_none()
        && state_of(&fields, "transcription") == "pending";
    let request = match &ring_first {
        Some(ring) => CallRequest {
            from: caller_id.clone(),
            to: format!("user:{ring}"),
            caller_name: caller_name.clone(),
            emergency: false,
            emergency_address: Value::Null,
            ring_user: None,
            record: false,
            notice: false,
            transcribe: None,
            channel: Some(CallChannel::Call),
            detect_machine: None,
            detect_machine_later: None,
            account: own_account.account.clone(),
            own_number: own_number.clone(),
            via: via.clone(),
            ask: None,
            call_id: None,
            room: None,
        },
        None => CallRequest {
            from: caller_id.clone(),
            to: to.clone(),
            caller_name: caller_name.clone(),
            emergency,
            emergency_address: if emergency { number.data.get("emergencyAddress").and_then(|e| nn(e.get("address"))).cloned().unwrap_or(Value::Null) } else { Value::Null },
            ring_user: if call_type == "ai" { None } else { me.clone() },
            record: state_of(&fields, "recording") == "recording",
            notice: fields.get("recording").and_then(|r| r.get("noticePlayed")).is_some_and(truthy),
            transcribe: live.then_some(true),
            channel: channel_of(Some(&json!(channel))),
            detect_machine: None,
            detect_machine_later: (own_number.is_some() && call_type == "ai" && room.is_some()).then_some(true),
            account: own_account.account.clone(),
            own_number: own_number.clone(),
            via: via.clone(),
            ask: None,
            call_id: None,
            room: room.as_ref().map(|r| RoomRing { address: text(r.get("address")), ring_seconds: num(r.get("ringSeconds")) }),
        },
    };
    let id = uuidv7();
    let detect_voicemail = nn(input.get("detectVoicemail")).cloned().unwrap_or(json!(true));
    let mut asking = fields.clone();
    if let Some(ring) = &ring_first {
        asking.insert("contactLeg".into(), json!("participant"));
        asking.insert("detectionAsked".into(), detect_voicemail.clone());
        asking.insert("placedBy".into(), json!(me));
        asking.insert("userId".into(), json!(ring));
        asking.insert("ringFirst".into(), json!({ "userId": ring, "detectVoicemail": detect_voicemail }));
        asking.insert("contactRef".into(), Value::Null);
    } else {
        let child = room.is_some() || (call_type != "ai" && me.is_some());
        asking.insert("contactLeg".into(), json!(if child { "child" } else { "self" }));
        asking.insert("detectionAsked".into(), json!(room.is_some()));
        if live {
            asking.insert("liveTranscript".into(), json!(now_iso(&deps)));
        }
    }
    let own_provider = nn(number.data.get("ownProviderId")).filter(|p| truthy(p)).cloned();
    if call_type == "ai" && room.is_none() && own_number.is_some() && own_provider.is_some() && ctx.via.iter().any(|tool| ROOM_PLACERS.contains(&tool.as_str())) {
        let mut data = asking.clone();
        data.insert("nativePhoneFirst".into(), json!(true));
        data.insert("detectionAsked".into(), json!(true));
        data.insert("statusDetail".into(), json!("Waiting to place the call."));
        data.insert("awaitsUntil".into(), json!(iso_ms(deps.now() + UNCONFIRMED_MS)));
        data.insert("pendingNativeDial".into(), json!({ "ownProviderId": own_provider, "callerName": caller_name }));
        let made = insert(&ctx, db, &where_, CALL, &data, InsertOptions { id: Some(id.clone()), key: retry_key(&ctx), taken: None, no_log: false }).await?;
        event(&ctx, NATIVE_DIAL, json!({ "callId": id }), Some(&id));
        event(
            &ctx,
            "phone.call.started",
            json!({ "callId": id, "contactId": made.data.get("contactId"), "from": made.data.get("from"), "to": to, "direction": "outbound", "userId": me }),
            Some(&id),
        );
        return call_shown(&ctx, db, &made).await;
    }
    let awaits = iso_ms(deps.now() + UNCONFIRMED_MS);
    let mut waiting_data = asking.clone();
    waiting_data.insert("awaitsUntil".into(), json!(awaits));
    waiting_data.insert("reservationId".into(), json!(hold_id));
    insert(&ctx, db, &where_, CALL, &waiting_data, InsertOptions { id: Some(id.clone()), key: retry_key(&ctx), taken: None, no_log: true }).await?;
    let whats_app = channel == "whatsapp";
    let carrier = deps.carrier.clone();
    let mut placing = request.clone();
    placing.call_id = Some(id.clone());
    placing.ask = ask_of(&ctx);
    let (user_phone, business) = (to.clone(), number_text.clone());
    let request_permission = input.get("requestPermission") == Some(&Value::Bool(true));
    let asked: Value = match outside_carrier(&ctx, move || async move {
        if whats_app && !carrier.whats_app_call_permission(&user_phone, &business).await? {
            if !request_permission {
                return Ok(json!({ "permission": "missing" }));
            }
            let sent = carrier.request_whats_app_call_permission(&user_phone, &business).await?;
            return Ok(json!({ "permission": "requested", "sent": to_value(sent)? }));
        }
        let placed = carrier.call(&placing).await?;
        Ok(json!({ "permission": "given", "placed": to_value(placed)? }))
    })
    .await
    {
        Ok(asked) => asked,
        Err(error) => json!({ "permission": "given", "placed": unanswered(&error) }),
    };
    let after = here(&ctx)?.db;
    let Some(queued) = load(after, &where_, CALL, &id, LoadOptions { lock: true, trash: false }).await? else {
        return Err(Error::other("a queued call went missing while the carrier was asked"));
    };
    let permission = asked.get("permission").and_then(Value::as_str).unwrap_or("");
    if permission != "given" {
        let names: Vec<String> = contact
            .as_ref()
            .map(|c| [c.get("firstName"), c.get("lastName")].into_iter().flatten().filter(|v| truthy(v)).map(|v| text(Some(v))).collect())
            .unwrap_or_default();
        let who = if names.is_empty() || names.join(" ").is_empty() { called } else { names.join(" ") };
        let sent = asked.get("sent").cloned().unwrap_or(Value::Null);
        let number_name = text(number.data.get("name"));
        if permission == "missing" || !ok(&sent) {
            forget_ask(&ctx, &where_, &id, Forget::Trash);
            if permission == "requested" && !ok(&sent) {
                return Err(invalid("channelAccountId", format!("WhatsApp did not send the call permission request: {}", text(sent.get("reason")))).into());
            }
            return Err(invalid(
                "channelAccountId",
                format!(
                    "Not called: {who} has not allowed WhatsApp calls from {number_name} yet. Send a call permission request first (requestPermission: true)."
                ),
            )
            .into());
        }
        let mut data = fields.clone();
        data.insert("status".into(), json!("blocked"));
        data.insert("blockedReason".into(), json!("call-permission"));
        data.insert(
            "statusDetail".into(),
            json!(format!(
                "Not called: {who} has not allowed WhatsApp calls from {number_name} yet. WhatsApp's call permission request was sent; call again once they allow it."
            )),
        );
        let waiting = save(&ctx, after, &queued, &data, SaveOptions { made: true, ..SaveOptions::default() }).await?;
        give_back(format!("call:{}", waiting.id))?;
        return call_shown(&ctx, after, &waiting).await;
    }
    let placed = asked.get("placed").cloned().unwrap_or(Value::Null);
    let placed_ok = ok(&placed);
    if !placed_ok
        && placed.get("credentialsRefused").is_some_and(truthy)
        && own_number.is_some()
        && let Some(provider) = &own_provider
    {
        let mut refused = BusinessEventInput::new("provider.credentials-refused", JsonObject::new());
        refused.record_kind = Some("own-provider".into());
        refused.record_id = Some(text(Some(provider)));
        ctx.activity.event(refused);
    }
    let reported = !is_null(queued.data.get("carrierRef"));
    let unknown = !placed_ok && placed.get("unknown").is_some();
    let refused = !reported && !placed_ok && !unknown;
    let reason = text(placed.get("reason"));
    let settle = |data: &JsonObject, failure: &str, legs: Vec<Value>| -> JsonObject {
        let mut out = data.clone();
        if placed_ok {
            out.insert("status".into(), json!("ringing"));
            out.insert("carrierRef".into(), placed.get("ref").cloned().unwrap_or(Value::Null));
            out.insert("legs".into(), Value::Array(placed_legs(data)));
            out.insert("reservationId".into(), json!(hold_id));
        } else if unknown {
            out.insert("awaitsUntil".into(), json!(awaits));
            out.insert("reservationId".into(), json!(hold_id));
            out.insert("statusDetail".into(), json!(not_confirmed(&reason)));
        } else {
            out.insert("status".into(), json!("failed"));
            out.insert("statusDetail".into(), json!(format!("{failure}: {reason}")));
            out.insert("legs".into(), Value::Array(legs));
            out.insert("endedAt".into(), json!(now_iso(&deps)));
        }
        out
    };
    if let Some(ring) = &ring_first {
        let mut data = settle(&asking, &format!("The carrier could not ring {ring_name}"), Vec::new());
        if !reported {
            let conversation = call_in_conversation(&ctx, &id, &data).await?;
            data.insert("conversationId".into(), json!(conversation));
        }
        let made = if reported { queued } else { save(&ctx, after, &queued, &data, SaveOptions { made: true, ..SaveOptions::default() }).await? };
        if refused {
            give_back(format!("call-unplaced:{}", made.id))?;
        }
        event(
            &ctx,
            "phone.call.started",
            json!({ "callId": made.id, "contactId": made.data.get("contactId"), "from": made.data.get("from"), "to": to, "direction": "outbound", "userId": ring }),
            Some(&made.id),
        );
        return call_shown(&ctx, after, &made).await;
    }
    let made = if reported {
        queued
    } else {
        let legs: Vec<Value> = placed_legs(&asking)
            .into_iter()
            .map(|leg| {
                if !is_null(leg.get("userId")) {
                    return leg;
                }
                let mut l = object(leg);
                l.insert("state".into(), json!("failed"));
                Value::Object(l)
            })
            .collect();
        save(&ctx, after, &queued, &settle(&asking, "The carrier could not place the call", legs), SaveOptions { made: true, ..SaveOptions::default() }).await?
    };
    if refused {
        give_back(format!("call-unplaced:{}", made.id))?;
    }
    event(
        &ctx,
        if emergency { "phone.emergency.call" } else { "phone.call.started" },
        json!({ "callId": made.id, "contactId": made.data.get("contactId"), "from": made.data.get("from"), "to": to, "direction": "outbound", "userId": me }),
        Some(&made.id),
    );
    if emergency {
        emergency_notice(&ctx, after, &made, &number).await?;
    }
    call_shown(&ctx, after, &made).await
}

async fn close_call(ctx: &Ctx, deps: &Deps, db: &Db, row: &Obj, detail: &str, reason: Option<&str>) -> Result<Value, Error> {
    let mut data = row.data.clone();
    spread(&mut data, end_patch(&row.data, &now_iso(deps), 0.0));
    data.insert("pendingNativeDial".into(), Value::Null);
    data.insert("awaitsUntil".into(), Value::Null);
    let blocking = reason.is_some_and(|r| !r.is_empty());
    let status = if blocking { "blocked" } else { "failed" };
    data.insert("status".into(), json!(status));
    data.insert("blockedReason".into(), json!(reason));
    data.insert("statusDetail".into(), json!(detail));
    if blocking {
        event(ctx, "phone.call.blocked", json!({ "callId": row.id, "contactId": data.get("contactId"), "reason": reason }), Some(&row.id));
    }
    ended_event(ctx, &row.id, &data, status, 0.0);
    save(ctx, db, row, &data, SaveOptions::default()).await?;
    Ok(json!({ "callId": row.id, "status": status }))
}

async fn dial_committed(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let here_ = here(&ctx)?;
    let (db, place, where_) = (here_.db, here_.place, here_.where_);
    let id = input.get("recordId").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned);
    let (true, true, Some(id)) = (input.get("type").and_then(Value::as_str) == Some(NATIVE_DIAL), input.get("recordKind").and_then(Value::as_str) == Some(CALL), id) else {
        return Ok(kept(&ctx, json!({ "callId": null, "status": "skipped" })));
    };
    let skipped = || kept(&ctx, json!({ "callId": id, "status": "skipped" }));
    let before = load(db, &where_, CALL, &id, LoadOptions::default()).await?;
    let Some(before) = before.filter(|b| on(&b.data, "pendingNativeDial") && s(&b.data, "status") == Some("queued") && !on(&b.data, "endedAt")) else { return Ok(skipped()) };
    if on(&before.data, "contactId") {
        hold_records(db, &place, &[text(before.data.get("contactId"))]).await?;
    }
    let call = live_call(db, &where_, &id).await?;
    let Some(draft) = call.data.get("pendingNativeDial").filter(|d| truthy(d)).cloned() else { return Ok(skipped()) };
    if s(&call.data, "status") != Some("queued") || on(&call.data, "endedAt") {
        return Ok(skipped());
    }
    let data = &call.data;
    let now = deps.now();
    if on(data, "awaitsUntil") && date_parse(&text(data.get("awaitsUntil"))).is_some_and(|at| at <= now) {
        return close_call(&ctx, &deps, db, &call, "The time to place this call has expired.", None).await;
    }
    let line = if on(data, "channelAccountId") { load(db, &where_, NUMBER, &text(data.get("channelAccountId")), LoadOptions::default()).await? } else { None };
    let own = match &line {
        Some(line) if s(&line.data, "status") == Some("active") && can_call(&line.data, now) && line.data.get("ownProviderId") == draft.get("ownProviderId") => {
            Some(own_carrier_account(db, &where_, line).await?)
        }
        _ => None,
    };
    let mut unavailable = match (&line, &own) {
        (Some(line), Some(own)) => {
            own.own_number.is_none()
                || line.data.get("number") != data.get("from")
                || on(data, "emergency")
                || s(data, "channel") != Some("call")
                || s(data, "callType") != Some("ai")
        }
        _ => true,
    };
    if !unavailable {
        unavailable = high_risk_off(&text(data.get("to")), &settings_of(db, &where_).await?).is_some();
    }
    if unavailable {
        return close_call(&ctx, &deps, db, &call, "The original own carrier number or permitted destination is no longer available.", None).await;
    }
    let read = if on(data, "contactId") && data.get("contactId") == before.data.get("contactId") {
        Some(call_tool(&ctx, ADDRESSES, json!({ "id": data.get("contactId") }), None).await?)
    } else {
        None
    };
    let reachable = matches!(&read, Some(CallResult::Ok { data: found, .. }) if found.get("phone") == data.get("to"));
    if !reachable {
        return close_call(&ctx, &deps, db, &call, "The Contact\u{2019}s original phone number is no longer available.", None).await;
    }
    let to = text(data.get("to"));
    hold_outside_send_limit(&ctx, std::slice::from_ref(&to), None).await?;
    let purpose = data.get("purpose").and_then(Value::as_str).unwrap_or("informational:conversation");
    let consent = consent_for(&ctx, s(data, "contactId"), &to, purpose).await?;
    if !consent.allowed {
        let detail = if consent.message.is_empty() { "The consent check did not allow this call.".to_owned() } else { consent.message.clone() };
        return close_call(&ctx, &deps, db, &call, &detail, Some(consent.refusal.as_deref().unwrap_or("consent-unavailable"))).await;
    }
    let mut ready_input = JsonObject::new();
    ready_input.insert("callId".into(), json!(id));
    put(&mut ready_input, "contactId", data.get("contactId"));
    let room = must_call(&ctx, "live-ai-agents.calls.dial-ready", Value::Object(ready_input), None).await?;
    if !room.get("ready").is_some_and(truthy) {
        return close_call(&ctx, &deps, db, &call, "The voice agent is no longer waiting for this call.", None).await;
    }
    let own = own.unwrap_or_default();
    let from = text(data.get("from"));
    let caller_id = text(data.get("callerId"));
    let request = CallRequest {
        from: caller_id.clone(),
        to: to.clone(),
        caller_name: draft.get("callerName").and_then(Value::as_str).map(str::to_owned),
        emergency: false,
        emergency_address: Value::Null,
        ring_user: None,
        record: false,
        notice: false,
        transcribe: None,
        channel: Some(CallChannel::Call),
        detect_machine: None,
        detect_machine_later: Some(true),
        account: own.account.clone(),
        own_number: own_number_ref(&own),
        via: if from != caller_id { Some(from) } else { None },
        ask: None,
        call_id: Some(id.clone()),
        room: None,
    };
    let carrier = deps.carrier.clone();
    let result: Value = match outside_carrier(&ctx, move || async move { to_value(carrier.call(&request).await?) }).await {
        Ok(result) => result,
        Err(error) => unanswered(&error),
    };
    let after = here(&ctx)?.db;
    let latest = live_call(after, &where_, &id).await?;
    let placed = ok(&result);
    if s(&latest.data, "status") != Some("queued") || on(&latest.data, "endedAt") || (!on(&latest.data, "pendingNativeDial") && !placed) {
        return Ok(kept(&ctx, json!({ "callId": id, "status": latest.data.get("status") })));
    }
    if !placed && result.get("unknown").is_none() {
        return close_call(&ctx, &deps, after, &latest, &text(result.get("reason")), None).await;
    }
    let mut next = latest.data.clone();
    next.insert("pendingNativeDial".into(), Value::Null);
    if placed {
        next.insert("awaitsUntil".into(), Value::Null);
        next.insert("status".into(), json!("ringing"));
        next.insert("carrierRef".into(), result.get("ref").cloned().unwrap_or(Value::Null));
        next.insert("statusDetail".into(), Value::Null);
        next.insert("legs".into(), Value::Array(placed_legs(&latest.data)));
    } else {
        next.insert("statusDetail".into(), json!(not_confirmed(&text(result.get("reason")))));
    }
    save(&ctx, after, &latest, &next, SaveOptions::default()).await?;
    Ok(json!({ "callId": id, "status": next.get("status") }))
}

async fn answer_at_carrier(ctx: &Ctx, deps: &Deps, db: &Db, where_: &Where, call: &Obj, connect_to: String, leaving: Vec<String>, dialling: bool) -> Result<Value, Error> {
    let d = &call.data;
    let mut gate = Value::Null;
    let mut request: Option<CallRequest> = None;
    if dialling {
        let to = text(d.get("to"));
        hold_outside_send_limit(ctx, std::slice::from_ref(&to), None).await?;
        let purpose = d.get("purpose").and_then(Value::as_str).unwrap_or("informational:conversation");
        let decision = consent_for(ctx, s(d, "contactId"), &to, purpose).await?;
        gate = if decision.allowed { json!({ "allowed": true }) } else { json!({ "allowed": false, "refusal": decision.refusal, "message": decision.message }) };
        if decision.allowed {
            let number = if d.get("ownCarrier") == Some(&Value::Bool(true)) && !is_null(d.get("channelAccountId")) {
                load(db, where_, NUMBER, &text(d.get("channelAccountId")), LoadOptions::default()).await?
            } else {
                None
            };
            let ring_first = d.get("ringFirst");
            let (detect_machine, detect_machine_later) = if ring_first.is_none() && s(d, "callType") == Some("ai") {
                (None, Some(true))
            } else {
                (Some(ring_first.and_then(|r| nn(r.get("detectVoicemail"))).map(truthy).unwrap_or(true)), None)
            };
            let own = match &number {
                Some(number) => own_carrier_account(db, where_, number).await?,
                None => OwnCarrierAccount::default(),
            };
            let caller_id = text(d.get("callerId"));
            let from = text(d.get("from"));
            request = Some(CallRequest {
                from: caller_id.clone(),
                to,
                caller_name: None,
                emergency: false,
                emergency_address: Value::Null,
                ring_user: None,
                record: state_of(d, "recording") == "recording",
                notice: d.get("recording").and_then(|r| r.get("noticePlayed")).is_some_and(truthy),
                transcribe: None,
                channel: channel_of(d.get("channel")),
                detect_machine,
                detect_machine_later,
                account: own.account.clone(),
                own_number: own_number_ref(&own),
                via: if caller_id != from { Some(from) } else { None },
                ask: None,
                call_id: None,
                room: None,
            });
        }
    }
    let key = retry_key(ctx);
    if marked_by(call, key.as_deref()) {
        return Ok(json!({ "refused": null, "gate": gate, "placed": null }));
    }
    mark_asking(db, call, key.as_deref()).await?;
    let softphone = nn(d.get("carrierRef")).map(|r| text(Some(r)));
    let carrier = deps.carrier.clone();
    let ask = ask_of(ctx);
    let call_id = call.id.clone();
    outside_carrier(ctx, move || async move {
        if let Some(softphone) = &softphone {
            let connected = to_value(carrier.control(softphone, &CallControl::Connect { to: connect_to.clone() }).await?)?;
            if !ok(&connected) {
                return Ok(json!({ "refused": format!("The call could not be connected: {}", text(connected.get("reason"))), "gate": gate, "placed": null }));
            }
            for to in &leaving {
                let left = to_value(carrier.control(softphone, &CallControl::Leave { to: to.clone() }).await?)?;
                if !ok(&left) {
                    return Ok(json!({ "refused": format!("The call could not be handed over: {}", text(left.get("reason"))), "gate": gate, "placed": null }));
                }
            }
        }
        if gate.is_null() {
            return Ok(json!({ "refused": null, "gate": gate, "placed": null }));
        }
        let placed = match request {
            None => None,
            Some(mut request) => {
                request.call_id = Some(call_id);
                request.ask = ask;
                Some(match carrier.call(&request).await {
                    Ok(placed) => to_value(placed)?,
                    Err(error) => unanswered(&error),
                })
            }
        };
        let failed = match &placed {
            None => true,
            Some(placed) => !ok(placed) && placed.get("unknown").is_none(),
        };
        if failed && let Some(softphone) = &softphone {
            carrier.control(softphone, &CallControl::Hangup).await?;
        }
        Ok(json!({ "refused": null, "gate": gate, "placed": placed.unwrap_or_else(|| json!({ "ok": false, "reason": "not dialled" })) }))
    })
    .await
}

fn keep_conference(ctx: &Ctx, deps: &Deps, id: &str) -> Result<(), Error> {
    let where_ = where_of(&place_of(&ctx.tenant)?);
    let at = now_iso(deps);
    let id = id.to_owned();
    ctx.keep(Box::new(move |db: Db| {
        Box::pin(async move {
            db.query(
                "UPDATE phone.objects SET data = jsonb_set(data, '{conferenceAt}', to_jsonb($3::text)) WHERE account_id = $1 AND id = $2 AND coalesce(data ->> 'conferenceAt', '') = ''",
                &[Param::from(where_.account_id.as_str()), Param::from(id.as_str()), Param::from(at.as_str())],
            )
            .await?;
            Ok(())
        })
    }));
    Ok(())
}

fn leg_item(deps: &Deps, d: &JsonObject, to: &str) -> String {
    call_out_item(deps, to, if s(d, "direction") == Some("inbound") { s(d, "to") } else { s(d, "callerId") })
}

pub(crate) async fn hold_leg(ctx: &Ctx, deps: &Deps, call: &Obj, to: &str) -> Result<JsonObject, Error> {
    let d = &call.data;
    let item = leg_item(deps, d, to);
    let at = now_iso(deps);
    if d.get("ownCarrier") == Some(&Value::Bool(true)) {
        return Ok(usage(vec![("item", json!(item)), ("reservationId", Value::Null), ("at", json!(at))]));
    }
    let held = ctx.services.reserve(ReserveRequest { item: item.clone(), units: BLOCK_UNITS, sub_account_id: None, hold_days: None }).await?;
    let reservation = match held {
        Some(HeldReservation::Refused { reason, message, .. }) => return Err(ToolError::wallet_refused(reason, format!("{to} was not dialled. {message}")).into()),
        Some(HeldReservation::Reserved { id, .. }) => json!(id),
        None => Value::Null,
    };
    Ok(usage(vec![("item", json!(item)), ("reservationId", reservation), ("at", json!(at))]))
}

async fn leg_at_carrier(ctx: &Ctx, deps: &Deps, db: &Db, call: &Obj, leg: CallLegRequest, outside_number: Option<&str>) -> Result<Option<String>, Error> {
    if let Some(number) = outside_number {
        hold_outside_leg(ctx, number, leg.apart.is_some()).await?;
    }
    let key = retry_key(ctx);
    let reference = match nn(call.data.get("carrierRef")) {
        Some(reference) if !marked_by(call, key.as_deref()) => text(Some(reference)),
        _ => return Ok(None),
    };
    mark_asking(db, call, key.as_deref()).await?;
    let carrier = deps.carrier.clone();
    let done: Value = match outside_carrier(ctx, move || async move { to_value(carrier.control(&reference, &CallControl::Leg { leg }).await?) }).await {
        Ok(done) => done,
        Err(error) => unanswered(&error),
    };
    let unknown = done.get("unknown").is_some();
    if !ok(&done) && !unknown {
        forget_ask(ctx, &where_of(&place_of(&ctx.tenant)?), &call.id, Forget::Mark(key.clone()));
        if done.get("moved") == Some(&Value::Bool(true)) {
            keep_conference(ctx, deps, &call.id)?;
        }
    }
    Ok(if ok(&done) || unknown { None } else { Some(text(done.get("reason"))) })
}

async fn contact_called(ctx: &Ctx, deps: &Deps, db: &Db, call: &Obj, legs: Vec<Value>, gate: &Value, placed: &Value) -> Result<Obj, Error> {
    if gate.get("allowed") != Some(&Value::Bool(true)) {
        let mut blocked = call.data.clone();
        blocked.insert("legs".into(), Value::Array(legs));
        blocked.insert("status".into(), json!("blocked"));
        blocked.insert("blockedReason".into(), nn(gate.get("refusal")).cloned().unwrap_or_else(|| json!("consent-unavailable")));
        blocked.insert("statusDetail".into(), gate.get("message").filter(|m| truthy(m)).cloned().unwrap_or_else(|| json!("The consent check did not allow this call.")));
        blocked.insert("endedAt".into(), json!(now_iso(deps)));
        let conversation = call_in_conversation(ctx, &call.id, &blocked).await?;
        blocked.insert("conversationId".into(), json!(conversation));
        settle_minutes(ctx, &call.id, &mut blocked)?;
        event(ctx, "phone.call.blocked", json!({ "callId": call.id, "contactId": call.data.get("contactId"), "reason": blocked.get("blockedReason") }), Some(&call.id));
        return save(ctx, db, call, &blocked, SaveOptions::default()).await;
    }
    if placed.is_null() || (!ok(placed) && placed.get("unknown").is_some()) {
        let mut data = call.data.clone();
        data.insert("legs".into(), Value::Array(legs));
        let reason = nn(placed.get("reason")).map(|r| text(Some(r))).unwrap_or_else(|| "no answer".to_owned());
        data.insert("statusDetail".into(), json!(not_confirmed(&reason)));
        data.insert("awaitsUntil".into(), json!(iso_ms(deps.now() + UNCONFIRMED_MS)));
        return save(ctx, db, call, &data, SaveOptions::default()).await;
    }
    if !ok(placed) {
        let mut failed = call.data.clone();
        failed.insert("legs".into(), Value::Array(legs));
        failed.insert("status".into(), json!("failed"));
        failed.insert("statusDetail".into(), json!(format!("The carrier could not call the Contact: {}", text(placed.get("reason")))));
        failed.insert("endedAt".into(), json!(now_iso(deps)));
        let conversation = call_in_conversation(ctx, &call.id, &failed).await?;
        failed.insert("conversationId".into(), json!(conversation));
        settle_minutes(ctx, &call.id, &mut failed)?;
        return save(ctx, db, call, &failed, SaveOptions::default()).await;
    }
    let mut data = call.data.clone();
    let mut legs = legs;
    legs.push(json!({ "to": call.data.get("to"), "userId": null, "state": "ringing", "kind": "original" }));
    data.insert("legs".into(), Value::Array(legs));
    data.insert("contactRef".into(), placed.get("ref").cloned().unwrap_or(Value::Null));
    save(ctx, db, call, &data, SaveOptions::default()).await
}

fn parse_int(text: &str) -> Option<f64> {
    let rest = text.trim_start_matches(is_space);
    let (negative, rest) = match rest.chars().next() {
        Some('-') => (true, &rest[1..]),
        Some('+') => (false, &rest[1..]),
        _ => (false, rest),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    let value: f64 = digits.parse().ok()?;
    Some(if negative { -value } else { value })
}

async fn contacts_seen(ctx: &Ctx, sight: &mut HashMap<String, bool>, calls: &[&Obj]) -> Result<(), Error> {
    let mut ids: Vec<String> = Vec::new();
    for call in calls {
        if is_null(call.data.get("contactId")) {
            continue;
        }
        let id = text(call.data.get("contactId"));
        if is_uuid(&id) && !sight.contains_key(&id) && !ids.contains(&id) {
            ids.push(id);
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    let seen: Vec<String> = match call_tool(ctx, "contacts.list", json!({ "ids": ids, "count": false }), None).await? {
        CallResult::Ok { data, .. } => data.get("contacts").and_then(Value::as_array).into_iter().flatten().filter_map(|c| c.get("id").and_then(Value::as_str)).map(str::to_owned).collect(),
        CallResult::Err(_) => Vec::new(),
    };
    let named = ctx.visibility.record_ids.clone().unwrap_or_default();
    for id in ids {
        let known = seen.contains(&id) || (named.contains(&id) && sees_call(ctx, &json!({ "contactId": id })).await?);
        sight.insert(id, known);
    }
    Ok(())
}

async fn sees_cached(ctx: &Ctx, sight: &mut HashMap<String, bool>, call: &JsonObject) -> Result<bool, Error> {
    let whole = Value::Object(call.clone());
    if is_null(call.get("contactId")) || takes_part(ctx, &whole) {
        return sees_call(ctx, &whole).await;
    }
    let key = text(call.get("contactId"));
    if let Some(known) = sight.get(&key) {
        return Ok(*known);
    }
    let seen = sees_call(ctx, &whole).await?;
    sight.insert(key, seen);
    Ok(seen)
}

async fn list_calls(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let here_ = here(&ctx)?;
    let (db, where_) = (here_.db, here_.where_);
    let limit = input.get("limit").and_then(Value::as_f64).map(|l| l as i64).unwrap_or(50);
    let offset = match input.get("cursor").and_then(Value::as_str) {
        None => Some(0.0),
        Some(cursor) => parse_int(cursor),
    };
    let offset = match offset {
        Some(offset) if offset.is_finite() && offset.fract() == 0.0 && offset >= 0.0 => offset as i64,
        _ => return Err(invalid("cursor", "This cursor is not valid; ask for the first page again.").into()),
    };
    if let Some(id) = input.get("id").and_then(Value::as_str) {
        let call = call_of(db, &where_, id, false).await?;
        let rang = |me: String| is_null(call.data.get("endedAt")) && legs_of(&call.data).iter().any(|leg| leg["userId"] == me.as_str());
        if !sees_call(&ctx, &Value::Object(call.data.clone())).await? && !user_of(&ctx).is_some_and(rang) {
            return Err(not_found().into());
        }
        return Ok(json!({ "calls": [call_shown(&ctx, db, &call).await?], "cursor": null }));
    }
    let me = user_of(&ctx);
    let mut sight: HashMap<String, bool> = HashMap::new();
    let mut calls: Vec<Value> = Vec::new();
    if input.get("ringing") == Some(&Value::Bool(true)) {
        let Some(me) = &me else { return Ok(json!({ "calls": calls, "cursor": null })) };
        let (ringing, live): (Vec<Obj>, Vec<Obj>) = newest_each(db, &where_, CALL, 20, "status", &["ringing", "in-progress"]).await?.into_iter().partition(|c| s(&c.data, "status") == Some("ringing"));
        let mine_leg = |leg: &Value| leg.get("userId").and_then(Value::as_str) == Some(me.as_str()) && leg.get("state").and_then(Value::as_str) == Some("ringing");
        let mine: Vec<Obj> = ringing
            .into_iter()
            .filter(|c| legs_of(&c.data).iter().any(mine_leg))
            .chain(live.into_iter().filter(|c| legs_of(&c.data).iter().any(|leg| mine_leg(leg) && matches!(leg.get("kind").and_then(Value::as_str), Some("transfer" | "participant")))))
            .collect();
        contacts_seen(&ctx, &mut sight, &mine.iter().collect::<Vec<_>>()).await?;
        for c in &mine {
            if sees_cached(&ctx, &mut sight, &c.data).await? {
                calls.push(call_shown(&ctx, db, c).await?);
            }
        }
        return Ok(json!({ "calls": calls, "cursor": null }));
    }
    let asked = |key: &str| input.get(key).and_then(Value::as_str).map(str::to_owned);
    let moment = |key: &str| asked(key).and_then(|at| date_parse(&at)).map(madops_base::json::iso_ms);
    let like: Vec<(&str, &str, String)> = [("contactId", "=", asked("contactId")), ("direction", "=", asked("direction")), ("startedAt", ">=", moment("from")), ("startedAt", "<=", moment("to"))]
        .into_iter()
        .filter_map(|(field, is, value)| value.map(|value| (field, is, value)))
        .collect();
    let page = newest_calls(db, &where_, limit + 1, offset, &like).await?;
    let shown: Vec<&Obj> = page.iter().take(limit.max(0) as usize).collect();
    contacts_seen(&ctx, &mut sight, &shown).await?;
    let shown_as = contact_sight(&ctx, &here_.place).await?;
    for c in shown {
        if sees_cached(&ctx, &mut sight, &c.data).await? {
            calls.push(if takes_part(&ctx, &Value::Object(c.data.clone())) { call_shown_as(&ctx, db, c, &shown_as).await? } else { call_out(db, c, &shown_as).await? });
        }
    }
    let cursor = if page.len() as i64 > limit { json!((offset + limit).to_string()) } else { Value::Null };
    Ok(json!({ "calls": calls, "cursor": cursor }))
}

struct CallMail<'a> {
    what: &'a str,
    who: Option<&'a str>,
    number: Option<&'a str>,
    line: &'a str,
    call: &'a JsonObject,
    hides: bool,
    input: &'a Value,
}

impl CallMail<'_> {
    async fn laid(&self, ctx: &Ctx, place: &Place) -> Result<Value, Error> {
        let asked = |key: &str| self.input[key].as_str().unwrap_or_default();
        let say = |key: &str, values: &[(&str, &str)]| words(asked("language"), &format!("server.notice.{key}"), values);
        let voicemail = self.what == "voicemail";
        let someone = words(asked("language"), "server.message.someone", &[]);
        let started = self.call.get("startedAt").and_then(Value::as_str).and_then(date_parse).unwrap_or_else(|| ctx.now());
        let picture = call_tool(ctx, "conversations.notification.picture", json!({ "userId": asked("userId"), "callId": asked("id") }), None).await?.into_result().ok().and_then(|found| found["picture"].as_str().map(str::to_owned));
        let source = [Some(say(self.what, &[])), self.number.filter(|n| Some(*n) != self.who).map(str::to_owned)].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let mut blocks = vec![EmailBlock::Sender { name: self.who.unwrap_or(&someone).to_owned(), at: time_in_words(started, asked("timeZone"), if asked("clock") == "24h" { Clock::H24 } else { Clock::H12 }), source, picture, mark: None }];
        let mut said = String::new();
        if voicemail {
            let seconds = nn(self.call.get("voicemail")).and_then(|v| v["seconds"].as_f64()).unwrap_or(0.0);
            blocks.push(EmailBlock::File { tile: FileTile::Play, label: say("voicemail", &[]), detail: length_said(seconds), url: None });
            said = hide_secrets(&left_words(self.call));
            if self.hides {
                said = unseen_addresses_of(&said, &["from", "to"].map(|key| text(self.call.get(key))));
            }
            if !said.is_empty() {
                blocks.push(EmailBlock::Message { text: said.clone(), label: None, quote: None, title: None });
            }
        } else {
            blocks.push(EmailBlock::Text { text: say("nobodyAnswered", &[]) });
        }
        if !trim(self.line).is_empty() {
            blocks.push(EmailBlock::Note { text: say("called", &[("account", self.line)]) });
        }
        let about = match self.who {
            Some(who) => say(if voicemail { "voicemailFrom" } else { "missedFrom" }, &[("name", who)]),
            None => say(self.what, &[]),
        };
        let one_line = said.split_whitespace().collect::<Vec<_>>().join(" ");
        let short = |most: usize| if one_line.chars().count() > most { format!("{}…", one_line.chars().take(most).collect::<String>().trim_end()) } else { one_line.clone() };
        let conversation = self.call.get("conversationId").and_then(Value::as_str);
        Ok(json!({
            "seen": true,
            "title": if one_line.is_empty() { about } else { say("with", &[("about", &about), ("text", &short(80))]) },
            "lead": if one_line.is_empty() { say("called", &[("account", self.line)]) } else { short(160) },
            "rows": [],
            "blocks": serde_json::to_value(&blocks)?,
            "page": fix_page(Some(place.sub_account_id.as_str()), &conversation.map_or_else(|| "conversations/calls".to_owned(), |id| format!("conversations/{id}"))),
            "action": if conversation.is_some() { words(asked("language"), "server.message.open", &[]) } else { say("openCalls", &[]) },
        }))
    }
}

fn length_said(seconds: f64) -> String {
    let all = seconds.round().max(0.0) as u64;
    format!("{}:{:02}", all / 60, all % 60)
}

async fn notification_describe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let here_ = here(&ctx)?;
    let (db, place, where_) = (here_.db, here_.place, here_.where_);
    let title = text(input.get("title"));
    let unseen = json!({ "seen": false, "title": title, "rows": [], "page": null });
    let Some(call) = load(db, &where_, CALL, &text(input.get("id")), LoadOptions::default()).await? else { return Ok(unseen) };
    let Some(sight) = call_seen_by(&ctx, db, &place, &text(input.get("userId")), &Value::Object(call.data.clone())).await? else { return Ok(unseen) };
    let shown = object(call_out(db, &call, &sight).await?);
    let inbound = s(&shown, "direction") == Some("inbound");
    let theirs = text(if inbound { shown.get("from") } else { shown.get("to") });
    let ours = text(if inbound { shown.get("to") } else { shown.get("callerId") });
    let line = if is_null(call.data.get("channelAccountId")) {
        None
    } else {
        load(db, &where_, NUMBER, &text(call.data.get("channelAccountId")), LoadOptions { lock: false, trash: true }).await?
    };
    let country = line.as_ref().filter(|_| input["what"].is_null()).and_then(|l| nn(l.data.get("country"))).map(|c| text(Some(c)));
    let written = |phone: &str| display_phone(phone, country.as_deref());
    let named = match shown.get("contactId") {
        Some(Value::Null) => None,
        other => contact_named(db, &place, &text(other), &sight).await?,
    };
    let number = if theirs == HIDDEN_ADDRESS || theirs.is_empty() { None } else { Some(written(&theirs)) };
    let hides_phone = theirs == HIDDEN_ADDRESS;
    let number_of_who = number.clone();
    let who = match named {
        Some(named) if !PHONE_WRITTEN.is_match(trim(&named)) && !(hides_phone && HOLDS_PHONE.is_match(&named)) => Some(named),
        _ => number,
    };
    let line_number = written(&line.as_ref().and_then(|l| nn(l.data.get("number"))).map(|n| text(Some(n))).unwrap_or(ours));
    let line_name = line.as_ref().map(|l| trim(&text(l.data.get("name"))).to_owned()).unwrap_or_default();
    let to_value_text = if line_name.is_empty() || Some(line_name.as_str()) == line.as_ref().and_then(|l| s(&l.data, "number")) { line_number } else { format!("{line_name}, {line_number}") };
    let from_value = who.clone().unwrap_or_else(|| "Someone whose number is hidden from you".to_owned());
    if let Some(what) = input["what"].as_str() {
        let known = |name: &Option<String>| name.clone().filter(|n| number_of_who.as_ref() != Some(n) || n.chars().any(|c| c.is_ascii_digit()));
        let (caller, number) = (known(&who), known(&number_of_who));
        let told = CallMail { what, who: caller.as_deref(), number: number.as_deref(), line: &to_value_text, call: &call.data, hides: hides_any(&hidden_addresses(&sight.hidden_fields)), input: &input };
        return told.laid(&ctx, &place).await;
    }
    let when = spoken_at(&text(shown.get("startedAt")), &text(input.get("timeZone")), &text(input.get("clock")))?;
    let page = match shown.get("conversationId") {
        Some(Value::Null) => "conversations/calls".to_owned(),
        other => format!("conversations/{}", text(other)),
    };
    let mut rows = vec![json!({ "label": "To", "value": to_value_text }), json!({ "label": "When", "value": when })];
    if who.is_none() {
        rows.insert(0, json!({ "label": "From", "value": from_value }));
    }
    Ok(json!({
        "seen": true,
        "title": match &who { None => title, Some(who) => format!("{title} from {who}") },
        "rows": rows,
        "page": fix_page(Some(place.sub_account_id.as_str()), &page),
    }))
}

async fn answer(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let here_ = here(&ctx)?;
    let (db, where_) = (here_.db, here_.where_);
    let id = text(input.get("id"));
    let call = live_call(db, &where_, &id).await?;
    let me = user_of(&ctx);
    let legs = legs_of(&call.data);
    let me_is = |leg: &Value| me.is_some() && leg.get("userId").and_then(Value::as_str) == me.as_deref();
    if !ended(&call.data) && legs.iter().any(|leg| me_is(leg) && leg.get("state").and_then(Value::as_str) == Some("connected")) {
        return Ok(kept(&ctx, call_shown(&ctx, db, &call).await?));
    }
    let mine_at = legs.iter().position(|leg| me_is(leg) && leg.get("state").and_then(Value::as_str) == Some("ringing"));
    let mine = mine_at.map(|n| legs[n].clone());
    let mine_kind: Option<String> = mine.as_ref().and_then(|m| m.get("kind")).and_then(Value::as_str).map(str::to_owned);
    let mine_kind = mine_kind.as_deref();
    let transfer = mine_kind == Some("transfer") && !ended(&call.data);
    let joining = transfer || (mine_kind == Some("participant") && !ended(&call.data));
    let dialling = call.data.get("ringFirst").and_then(|r| r.get("userId")).is_some_and(|u| me.is_some() && u.as_str() == me.as_deref())
        && nn(call.data.get("contactRef")).is_none()
        && s(&call.data, "status") == Some("ringing");
    let (Some(mine_at), Some(mine)) = (mine_at, mine) else { return Err(invalid("id", "This call is no longer ringing for you.").into()) };
    if mine.get("ringsUntil").is_some() && agents_ring(&call.data, ctx.now()).is_none_or(|leg| leg.get("to") != mine.get("to")) {
        return Err(invalid("id", "This call is no longer ringing for you.").into());
    }
    if !joining && !dialling && (s(&call.data, "status") != Some("ringing") || s(&call.data, "direction") != Some("inbound")) {
        return Err(invalid("id", "This call is no longer ringing for you.").into());
    }
    let by = nn(mine.get("by"));
    let leaving: Vec<Value> = if transfer && !mine.get("warm").is_some_and(truthy) {
        legs.iter()
            .enumerate()
            .filter(|(i, leg)| {
                *i != mine_at
                    && !is_null(leg.get("userId"))
                    && leg.get("state").and_then(Value::as_str) == Some("connected")
                    && by.map_or(leg.get("kind").and_then(Value::as_str) != Some("participant"), |by| leg.get("userId") == Some(by))
            })
            .map(|(_, leg)| leg.clone())
            .collect()
    } else {
        Vec::new()
    };
    let mine_to = mine.get("to").cloned().unwrap_or(Value::Null);
    let asked = answer_at_carrier(&ctx, &deps, db, &where_, &call, text(Some(&mine_to)), leaving.iter().map(|leg| text(leg.get("to"))).collect(), dialling).await?;
    let after = here(&ctx)?.db;
    let now = live_call(after, &where_, &id).await?;
    if let Some(refused) = nn(asked.get("refused")) {
        forget_ask(&ctx, &where_, &now.id, Forget::Mark(retry_key(&ctx)));
        return Err(invalid("id", text(Some(refused))).into());
    }
    if joining && !ended(&now.data) && !legs_of(&now.data).iter().any(|leg| leg.get("to") == Some(&mine_to) && (state_is(leg, "ringing") || state_is(leg, "connected"))) {
        forget_ask(&ctx, &where_, &now.id, Forget::Mark(retry_key(&ctx)));
        return Err(invalid("id", "This call is no longer ringing for you.").into());
    }
    settle_ask(after, &where_, &now.id, retry_key(&ctx).as_deref()).await?;
    let gate = asked.get("gate").cloned().unwrap_or(Value::Null);
    if ended(&now.data) && !ended(&call.data) && gate.is_null() {
        return Ok(kept(&ctx, call_shown(&ctx, after, &now).await?));
    }
    let legs: Vec<Value> = legs_of(&now.data)
        .into_iter()
        .map(|leg| {
            let state = leg.get("state").cloned();
            let with_state = |leg: Value, to: &str| {
                let mut l = object(leg);
                l.insert("state".into(), json!(to));
                Value::Object(l)
            };
            if leg.get("to") == Some(&mine_to) && state.as_ref().and_then(Value::as_str) == Some("ringing") {
                with_state(leg, "connected")
            } else if leaving.iter().any(|l| l.get("to") == leg.get("to") && l.get("state") == state.as_ref()) {
                with_state(leg, "ended")
            } else if mine_kind != Some("participant") && leg.get("kind").and_then(Value::as_str) != Some("participant") && !is_null(leg.get("userId")) && state.as_ref().and_then(Value::as_str) == Some("ringing") {
                with_state(leg, "cancelled")
            } else {
                leg
            }
        })
        .collect();
    if joining {
        let mut data = leaving.iter().filter_map(|l| s(l.as_object()?, "to")).fold(now.data.clone(), |data, to| left_by(&data, to, &now_iso(&deps)));
        data.insert("legs".into(), Value::Array(legs));
        let saved = save(&ctx, after, &now, &data, SaveOptions::default()).await?;
        return call_shown(&ctx, after, &saved).await;
    }
    if !gate.is_null() {
        let placed = asked.get("placed").cloned().unwrap_or(Value::Null);
        let called = contact_called(&ctx, &deps, after, &now, legs, &gate, &placed).await?;
        return call_shown(&ctx, after, &called).await;
    }
    let mut next = now.data.clone();
    next.insert("status".into(), json!("in-progress"));
    next.insert("answeredBy".into(), json!(me));
    next.insert("answeredAt".into(), json!(now_iso(&deps)));
    next.insert("legs".into(), Value::Array(legs));
    let conversation = call_in_conversation(&ctx, &call.id, &next).await?;
    next.insert("conversationId".into(), json!(conversation));
    let saved = save(&ctx, after, &now, &next, SaveOptions::default()).await?;
    event(&ctx, "phone.call.answered", json!({ "callId": call.id, "answeredBy": me, "contactId": call.data.get("contactId") }), Some(&call.id));
    call_shown(&ctx, after, &saved).await
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let here_ = here(&ctx)?;
    let (db, where_) = (here_.db, here_.where_);
    let id = text(input.get("id"));
    let first = visible_call(&ctx, db, &where_, &id, true).await?;
    let mut changes: Vec<CallControl> = Vec::new();
    if let Some(digits) = input.get("digits").and_then(Value::as_str) {
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit() || c == '*' || c == '#') {
            return Err(invalid("digits", "Keypad keys are 0 to 9, * and #.").into());
        }
        on_call(&ctx, &first.data, "press keys for").await?;
        changes.push(CallControl::Digits { digits: digits.to_owned() });
    }
    let users: Vec<Value> = legs_of(&first.data).into_iter().filter(|leg| nn(leg.get("userId")).is_some() && state_is(leg, "connected")).collect();
    let line = users.iter().find(|leg| leg.get("userId").and_then(Value::as_str) == user_of(&ctx).as_deref()).or(users.first());
    let own = line.filter(|_| legs_of(&first.data).iter().any(|leg| leg.get("muted").is_some()));
    if let Some(muted) = input.get("muted").and_then(Value::as_bool)
        && own.map_or(first.data.get("muted"), |leg| leg.get("muted")).is_some_and(truthy) != muted
    {
        on_call(&ctx, &first.data, "mute").await?;
        not_ringing(&ctx, &first.data).await?;
        changes.push(CallControl::Mute { on: muted, to: line.map(|leg| text(leg.get("to"))) });
    }
    if let Some(on_hold) = input.get("onHold").and_then(Value::as_bool)
        && first.data.get("onHold") != Some(&Value::Bool(on_hold))
    {
        on_call(&ctx, &first.data, "hold").await?;
        not_ringing(&ctx, &first.data).await?;
        changes.push(CallControl::Hold { on: on_hold });
    }
    let reference = nn(first.data.get("carrierRef")).map(|r| text(Some(r)));
    if let Some(reference) = &reference
        && !changes.is_empty()
    {
        let carrier = deps.carrier.clone();
        let asks = changes.clone();
        let reference = reference.clone();
        let refused: Value = outside_carrier(&ctx, move || async move {
            for change in &asks {
                let done = to_value(carrier.control(&reference, change).await?)?;
                if !ok(&done) {
                    return Ok(done);
                }
            }
            Ok(Value::Null)
        })
        .await?;
        if !refused.is_null() {
            if refused.get("moved") == Some(&Value::Bool(true)) {
                keep_conference(&ctx, &deps, &first.id)?;
            }
            return Err(invalid("id", format!("The carrier could not change the call: {}", text(refused.get("reason")))).into());
        }
    }
    let after = here(&ctx)?.db;
    let call = if changes.is_empty() { first } else { visible_call(&ctx, after, &where_, &id, true).await? };
    let mut next = call.data.clone();
    for change in &changes {
        match change {
            CallControl::Mute { on, to } => {
                let mut legs = legs_of(&next);
                for leg in legs.iter_mut().filter(|leg| to.is_some() && leg.get("to").and_then(Value::as_str) == to.as_deref() && state_is(leg, "connected")) {
                    leg["muted"] = json!(on);
                }
                let anyone = *on || legs.iter().any(|leg| state_is(leg, "connected") && leg.get("muted").is_some_and(truthy));
                next.insert("muted".into(), json!(anyone));
                next.insert("legs".into(), Value::Array(legs));
            }
            CallControl::Hold { on } => {
                next.insert("onHold".into(), json!(on));
            }
            _ => {}
        }
        if matches!(change, CallControl::Mute { .. } | CallControl::Hold { .. }) && reference.is_some() {
            next.insert("conferenceAt".into(), nn(call.data.get("conferenceAt")).cloned().unwrap_or_else(|| json!(now_iso(&deps))));
        }
    }
    match input.get("outcomeId") {
        None => {}
        Some(Value::Null) => {
            next.insert("outcomeId".into(), Value::Null);
            next.insert("outcome".into(), Value::Null);
        }
        Some(outcome_id) => {
            let Some(outcome) = load(after, &where_, "outcome", &text(Some(outcome_id)), LoadOptions::default()).await? else {
                return Err(invalid("outcomeId", "There is no such call outcome here.").into());
            };
            next.insert("outcomeId".into(), json!(outcome.id));
            next.insert("outcome".into(), outcome.data.get("name").cloned().unwrap_or(Value::Null));
        }
    }
    if let Some(notes) = input.get("notes") {
        next.insert("notes".into(), notes.clone());
    }
    if same(&Value::Object(next.clone()), &Value::Object(call.data.clone())) {
        ctx.activity.keep();
        return call_shown(&ctx, after, &call).await;
    }
    let outcome_changed = next.get("outcomeId") != call.data.get("outcomeId");
    let notes_changed = next.get("notes") != call.data.get("notes");
    if (outcome_changed || notes_changed) && !is_null(call.data.get("conversationId")) {
        let conversation = call_in_conversation(&ctx, &call.id, &next).await?;
        next.insert("conversationId".into(), json!(conversation));
    }
    let saved = save(&ctx, after, &call, &next, SaveOptions::default()).await?;
    if outcome_changed {
        event(
            &ctx,
            "phone.call.outcome",
            json!({ "callId": call.id, "contactId": call.data.get("contactId"), "outcomeId": next.get("outcomeId"), "outcome": next.get("outcome") }),
            Some(&call.id),
        );
    }
    call_shown(&ctx, after, &saved).await
}

fn conference_at(call: &Obj, now: &Obj, deps: &Deps) -> Value {
    match nn(now.data.get("conferenceAt")) {
        Some(at) => at.clone(),
        None if is_null(call.data.get("carrierRef")) => Value::Null,
        None => json!(now_iso(deps)),
    }
}

fn notice_to_joining(call: &JsonObject) -> Option<String> {
    let runs = state_of(call, "recording") == "recording" || state_of(call, "transcription") == "pending";
    let told = call.get("recording").and_then(|r| r.get("noticePlayed")).is_some_and(truthy);
    let before = !call.contains_key("noticeWords") && !call.contains_key("agentNotice");
    let words = nn(call.get("noticeWords")).or_else(|| nn(call.get("agentNotice"))).cloned().unwrap_or(json!(before));
    notice_twiml(Some(&words)).filter(|_| runs && told)
}

async fn person_leg(ctx: &Ctx, db: &Db, target: &Value) -> Result<Option<JsonObject>, Error> {
    let place = place_of(&ctx.tenant)?;
    if let Some(user_id) = target.get("userId") {
        let user_id = text(Some(user_id));
        let user = user_in_sub_account(db, &place, &user_id).await?;
        if !user.ok {
            return Err(invalid("to", format!("{} cannot take this Sub-account's calls.", user.name)).into());
        }
        return Ok(Some(usage(vec![("to", json!(format!("user:{user_id}"))), ("userId", json!(user_id))])));
    }
    let Some(number) = target.get("number") else { return Ok(None) };
    let number = number_at(db, &place, "to", &text(Some(number))).await?;
    if let Some(risky) = high_risk_off(&number, &settings_of(db, &where_of(&place)).await?) {
        return Err(invalid("to", format!("{number} is a high-risk destination ({risky}) that is off for this Sub-account.")).into());
    }
    Ok(Some(usage(vec![("to", json!(number)), ("userId", Value::Null)])))
}

async fn transfer(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let here_ = here(&ctx)?;
    let (db, place, where_) = (here_.db, here_.place, here_.where_);
    let id = text(input.get("id"));
    let call = visible_call(&ctx, db, &where_, &id, true).await?;
    on_call(&ctx, &call.data, "transfer").await?;
    not_ringing(&ctx, &call.data).await?;
    let target = input.get("to").cloned().unwrap_or(Value::Null);
    let outside_number = target.get("number").is_some();
    let leg = if let Some(mut leg) = person_leg(&ctx, db, &target).await? {
        if outside_number {
            let number = text(leg.get("to"));
            spread(&mut leg, hold_leg(&ctx, &deps, &call, &number).await?);
        }
        leg
    } else {
        let ivr = load(db, &where_, "ivr", &text(target.get("ivrId")), LoadOptions::default()).await?;
        let option = text(target.get("option"));
        let live = ivr
            .as_ref()
            .and_then(|i| nn(i.data.get("live")))
            .and_then(|l| l.get("options"))
            .and_then(Value::as_array)
            .is_some_and(|options| options.iter().any(|o| o.get("key").and_then(Value::as_str) == Some(option.as_str())));
        let (Some(ivr), true) = (ivr, live) else { return Err(invalid("to", format!("That phone menu has no live option {option}.")).into()) };
        usage(vec![("to", json!(format!("ivr:{}:{option}", ivr.id))), ("userId", Value::Null)])
    };
    let leg_to = text(leg.get("to"));
    let dialled = leg_at_carrier(&ctx, &deps, db, &call, CallLegRequest { to: leg_to.clone(), kind: CallLegKind::Transfer, call_id: Some(call.id.clone()), notice: notice_to_joining(&call.data), apart: None }, if outside_number { Some(leg_to.as_str()) } else { None }).await?;
    if let Some(reason) = dialled {
        return Err(invalid("to", format!("The carrier could not transfer the call: {reason}")).into());
    }
    let after = here(&ctx)?.db;
    let now = visible_call(&ctx, after, &where_, &id, true).await?;
    settle_ask(after, &where_, &now.id, retry_key(&ctx).as_deref()).await?;
    let mut data = now.data.clone();
    data.insert("conferenceAt".into(), conference_at(&call, &now, &deps));
    let mut legs = legs_of(&now.data);
    let mut added = leg.clone();
    added.insert("state".into(), json!("ringing"));
    added.insert("kind".into(), json!("transfer"));
    if input.get("warm").is_some_and(truthy) {
        added.insert("warm".into(), json!(true));
    }
    if let Some(me) = user_of(&ctx).filter(|me| legs_of(&call.data).iter().any(|leg| leg.get("userId").and_then(Value::as_str) == Some(me) && state_is(leg, "connected"))) {
        added.insert("by".into(), json!(me));
    }
    legs.push(Value::Object(added));
    data.insert("legs".into(), Value::Array(legs));
    let saved = save(&ctx, after, &now, &data, SaveOptions::default()).await?;
    event(&ctx, "phone.call.transferred", json!({ "callId": call.id, "to": leg_to, "warm": input.get("warm"), "by": user_of(&ctx) }), Some(&call.id));
    call_shown(&ctx, after, &saved).await
}

const RING_MS: i64 = 45_000;

async fn agent_transfer(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let here_ = here(&ctx)?;
    let (db, where_) = (here_.db, here_.where_);
    let id = text(input.get("id"));
    let call = call_of(db, &where_, &id, true).await?;
    let d = &call.data;
    let key = retry_key(&ctx);
    let own = legs_of(d).into_iter().rfind(|leg| leg.get("ringsUntil").is_some() && marked_by(&call, key.as_deref()));
    let agent_on = legs_of(d).iter().any(|leg| crate::calls::is_agent_leg(leg) && state_is(leg, "connected"));
    if own.is_none() {
        if s(d, "status") != Some("in-progress") || !agent_on || s(d, "aiAgentId") != Some(ctx.tenant.principal.id.as_str()) {
            return Err(invalid("id", "You are not on this call.").into());
        }
        not_ringing(&ctx, d).await?;
        if on(d, "asking") || nn(d.get("conferenceAt")).is_some() {
            return Err(invalid("id", "Somebody else is on this call or being called for it, so it can't be transferred now.").into());
        }
    }
    let line = nn(d.get("personRef")).or(nn(d.get("carrierRef")).filter(|_| d.get("roomFirst") != Some(&json!(true)))).map(|line| text(Some(line)));
    let Some(line) = line.filter(|_| !crate::tools::events::off_softphone(d)) else { return Err(invalid("id", "This call can't be transferred.").into()) };
    let target = input.get("to").cloned().unwrap_or(Value::Null);
    let Some(mut leg) = person_leg(&ctx, db, &target).await? else { return Err(invalid("to", "Say who takes the call: a User or a number.").into()) };
    let until = own.as_ref().map_or(deps.now() + RING_MS, |own| parse_ms(own.get("ringsUntil")) as i64);
    spread(&mut leg, object(json!({ "state": "ringing", "kind": "transfer", "ringsUntil": iso_ms(until) })));
    let to = text(leg.get("to"));
    if target.get("number").is_some() {
        let item = leg_item(&deps, d, &to);
        if item == UNPRICED_CALL && d.get("ownCarrier") != Some(&json!(true)) {
            return Err(invalid("to", format!("Calls to {to} have no price here yet, so they are not placed.")).into());
        }
        leg.insert("item".into(), json!(item));
    }
    if own.is_none() {
        mark_ringing(db, &call, &leg).await?;
    }
    let request = CallLegRequest { to: to.clone(), kind: CallLegKind::Transfer, call_id: Some(call.id.clone()), notice: notice_to_joining(d), apart: Some(RingApart { until, line }) };
    if let Some(reason) = leg_at_carrier(&ctx, &deps, db, &call, request, target.get("number").is_some().then_some(to.as_str())).await? {
        forget_ask(&ctx, &where_, &call.id, Forget::Ring(iso_ms(until)));
        return Err(invalid("to", format!("The carrier could not call them: {reason}")).into());
    }
    let after = here(&ctx)?.db;
    let mut now = call_of(after, &where_, &id, true).await?;
    settle_ask(after, &where_, &now.id, key.as_deref()).await?;
    let data = now.data.clone();
    now.data.insert("legs".into(), legs_of(&data).into_iter().filter(|leg| parse_ms(leg.get("ringsUntil")) as i64 != until).collect());
    save(&ctx, after, &now, &data, SaveOptions::default()).await?;
    event(&ctx, "phone.call.transferred", json!({ "callId": call.id, "to": to, "warm": false, "by": Value::Null }), Some(&call.id));
    Ok(json!({ "id": call.id }))
}

async fn add_participant(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let here_ = here(&ctx)?;
    let (db, place, where_) = (here_.db, here_.place, here_.where_);
    let id = text(input.get("id"));
    let call = visible_call(&ctx, db, &where_, &id, true).await?;
    on_call(&ctx, &call.data, "add a person to").await?;
    not_ringing(&ctx, &call.data).await?;
    let user_id = input.get("userId").and_then(Value::as_str);
    let mut leg: JsonObject;
    if let Some(user_id) = user_id {
        require_staff(db, &place, user_id, "userId").await?;
        leg = usage(vec![("to", json!(format!("user:{user_id}"))), ("userId", json!(user_id))]);
    } else if let Some(number) = input.get("number").and_then(Value::as_str) {
        let number = number_at(db, &place, "number", number).await?;
        if let Some(risky) = high_risk_off(&number, &settings_of(db, &where_).await?) {
            return Err(invalid("number", format!("{number} is a high-risk destination ({risky}) that is off for this Sub-account.")).into());
        }
        leg = usage(vec![("to", json!(number)), ("userId", Value::Null)]);
        spread(&mut leg, hold_leg(&ctx, &deps, &call, &number).await?);
    } else {
        return Err(invalid("number", "Say who to add: a number or a User.").into());
    }
    let leg_to = text(leg.get("to"));
    let dialled = leg_at_carrier(&ctx, &deps, db, &call, CallLegRequest { to: leg_to.clone(), kind: CallLegKind::Participant, call_id: Some(call.id.clone()), notice: notice_to_joining(&call.data), apart: None }, if user_id.is_none() { Some(leg_to.as_str()) } else { None }).await?;
    if let Some(reason) = dialled {
        return Err(invalid("number", format!("The carrier could not add them: {reason}")).into());
    }
    let after = here(&ctx)?.db;
    let now = visible_call(&ctx, after, &where_, &id, true).await?;
    settle_ask(after, &where_, &now.id, retry_key(&ctx).as_deref()).await?;
    let mut data = now.data.clone();
    data.insert("conferenceAt".into(), conference_at(&call, &now, &deps));
    let mut legs = legs_of(&now.data);
    let mut added = leg.clone();
    added.insert("state".into(), json!("ringing"));
    added.insert("kind".into(), json!("participant"));
    legs.push(Value::Object(added));
    data.insert("legs".into(), Value::Array(legs));
    let saved = save(&ctx, after, &now, &data, SaveOptions::default()).await?;
    event(&ctx, "phone.call.participant-added", json!({ "callId": call.id, "to": leg_to }), Some(&call.id));
    call_shown(&ctx, after, &saved).await
}

fn state_is(leg: &Value, state: &str) -> bool {
    leg.get("state").and_then(Value::as_str) == Some(state)
}

fn without_leaving(call: &JsonObject, now: i64) -> JsonObject {
    let mut next = call.clone();
    if let Some(legs) = next.get_mut("legs").and_then(Value::as_array_mut) {
        legs.retain(|leg| leg.get("leaving").is_none_or(|at| now as f64 - num(Some(at)) > LEAVING_MS));
    }
    next
}

async fn hangup(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let here_ = here(&ctx)?;
    let (db, where_) = (here_.db, here_.where_);
    let id = text(input.get("id"));
    let first = visible_call(&ctx, db, &where_, &id, true).await?;
    if ended(&first.data) {
        return Ok(kept(&ctx, call_shown(&ctx, db, &first).await?));
    }
    if s(&first.data, "direction") == Some("inbound") && s(&first.data, "status") == Some("ringing") {
        return Err(invalid("id", "This call is still ringing; answer it first, or leave it to ring through to voicemail.").into());
    }
    let me = user_of(&ctx);
    let own: Vec<Value> = legs_of(&first.data).into_iter().filter(|leg| me.is_some() && leg.get("userId").and_then(Value::as_str) == me.as_deref()).collect();
    let mine = own.iter().rfind(|leg| state_is(leg, "connected")).or(own.last()).cloned();
    if mine.as_ref().is_some_and(|leg| state_is(leg, "ended")) {
        return Ok(kept(&ctx, call_shown(&ctx, db, &first).await?));
    }
    let staying = without_leaving(&first.data, deps.now());
    let placed_by_me = me.is_some() && s(&first.data, "placedBy").or(s(&first.data, "userId")) == me.as_deref() && (s(&first.data, "status") != Some("in-progress") || only_agent_on(&staying));
    if !mine.as_ref().is_some_and(|leg| state_is(leg, "connected")) && !placed_by_me && others_on(&staying, None) {
        require_right(&ctx, &place_of(&ctx.tenant)?, SETTINGS.module, SETTINGS.action, "hanging up a call you are not on").await?;
    }
    let mut leaving = mine.filter(|leg| state_is(leg, "connected")).map(|leg| text(leg.get("to"))).filter(|to| others_on(&staying, Some(to)));
    let reference = nn(first.data.get("carrierRef")).map(|r| text(Some(r)));
    if let Some(reference) = &reference {
        if let Some(to) = &leaving {
            mark_leaving(db, &first, to, deps.now()).await?;
        }
        let carrier = deps.carrier.clone();
        let reference = reference.clone();
        let asked = leaving.clone();
        let done: Value = outside_carrier(&ctx, move || async move {
            let change = asked.clone().map_or(CallControl::Hangup, |to| CallControl::Leave { to });
            Ok(json!({ "answer": to_value(carrier.control(&reference, &change).await?)?, "left": asked }))
        })
        .await?;
        if !ok(&done["answer"]) {
            return Err(invalid("id", format!("The carrier could not hang up: {}", text(done["answer"].get("reason")))).into());
        }
        leaving = done["left"].as_str().map(str::to_owned);
    }
    let after = here(&ctx)?.db;
    let call = visible_call(&ctx, after, &where_, &id, true).await?;
    if ended(&call.data) && !ended(&first.data) {
        return Ok(kept(&ctx, call_shown(&ctx, after, &call).await?));
    }
    let now = now_iso(&deps);
    if let Some(to) = &leaving {
        let saved = save(&ctx, after, &call, &left_by(&call.data, to, &now), SaveOptions::default()).await?;
        return call_shown(&ctx, after, &saved).await;
    }
    let since_answer = if is_null(call.data.get("answeredAt")) { 0.0 } else { js_max(0.0, js_round((deps.now() as f64 - parse_ms(call.data.get("answeredAt"))) / 1000.0)) };
    let mut ending = call.data.clone();
    spread(&mut ending, end_patch(&call.data, &now, js_max(num(call.data.get("talkedSeconds")), since_answer)));
    ending.insert("instruction".into(), Value::Null);
    let mut next = pay_transcript(&ctx, &call.id, &call.data, ending).await?;
    if reference.is_none() {
        settle_minutes(&ctx, &call.id, &mut next)?;
    }
    ended_event(&ctx, &call.id, &call.data, &text(next.get("status")), num(next.get("talkedSeconds")));
    let conversation = call_in_conversation(&ctx, &call.id, &next).await?;
    next.insert("conversationId".into(), json!(conversation));
    let saved = save(&ctx, after, &call, &next, SaveOptions::default()).await?;
    call_shown(&ctx, after, &saved).await
}

fn recording_ended(call: &JsonObject) -> bool {
    if s(call, "direction") == Some("inbound") && s(call, "status") == Some("forwarded") { !is_null(call.get("endedAt")) } else { ended(call) }
}

async fn contact_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let here_ = here(&ctx)?;
    let call = call_of(here_.db, &here_.where_, &text(input.get("id")), true).await?;
    if !is_null(call.data.get("contactId")) && call.data.get("contactId") != input.get("contactId") {
        return Err(invalid("id", "This call already has its Contact.").into());
    }
    let mut next = call.data.clone();
    put(&mut next, "contactId", input.get("contactId"));
    let conversation = call_in_conversation(&ctx, &call.id, &next).await?;
    next.insert("conversationId".into(), json!(conversation));
    save(&ctx, here_.db, &call, &next, SaveOptions::default()).await?;
    Ok(json!({ "conversationId": conversation }))
}

async fn recording_stop(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let here_ = here(&ctx)?;
    let (db, where_) = (here_.db, here_.where_);
    let id = text(input.get("id"));
    let first = visible_call(&ctx, db, &where_, &id, true).await?;
    let recording = state_of(&first.data, "recording") == "recording";
    let transcribing = state_of(&first.data, "transcription") == "pending";
    if (!recording && !transcribing) || recording_ended(&first.data) {
        return Ok(kept(&ctx, call_shown(&ctx, db, &first).await?));
    }
    if let Some(reference) = nn(first.data.get("carrierRef")).map(|r| text(Some(r)))
        && (recording || s(&first.data, "callType") != Some("ai"))
    {
        let carrier = deps.carrier.clone();
        let change = CallControl::StopRecording { transcript: first.data.contains_key("liveTranscript").then_some(true) };
        let contact = nn(first.data.get("contactRef")).map(|r| text(Some(r)));
        let done: Value = outside_carrier(&ctx, move || async move {
            let done = to_value(carrier.control(&reference, &change).await?)?;
            match contact {
                Some(contact) if ok(&done) => to_value(carrier.control(&contact, &change).await?),
                _ => Ok(done),
            }
        })
        .await?;
        if !ok(&done) {
            return Err(invalid("id", format!("The carrier could not stop the recording: {}", text(done.get("reason")))).into());
        }
    }
    let after = here(&ctx)?.db;
    let call = visible_call(&ctx, after, &where_, &id, true).await?;
    if recording_ended(&call.data) && !recording_ended(&first.data) {
        return Ok(kept(&ctx, call_shown(&ctx, after, &call).await?));
    }
    let talked = num(call.data.get("talkedSeconds"));
    let answered = if is_null(call.data.get("answeredAt")) { None } else { Some(parse_ms(call.data.get("answeredAt"))) };
    let at_second = match answered {
        Some(answered) if !(talked > 0.0) => js_value(js_max(0.0, js_round((deps.now() as f64 - answered) / 1000.0))),
        _ => call.data.get("talkedSeconds").cloned().unwrap_or(Value::Null),
    };
    let mut data = call.data.clone();
    if recording {
        let mut r = object(call.data.get("recording").cloned().unwrap_or(Value::Null));
        r.insert("state".into(), json!("stopped"));
        data.insert("recording".into(), Value::Object(r));
    }
    if transcribing {
        data.insert("transcription".into(), json!({ "state": "stopped", "reason": "Recording was stopped during the call." }));
    }
    data.insert("recordingStoppedAt".into(), at_second.clone());
    if on(&call.data, "nativeTranscript") && !by_ai_agent(&call.data) {
        let mut native = object(call.data.get("nativeTranscript").cloned().unwrap_or(Value::Null));
        native.insert("stoppedAt".into(), json!(iso_ms(deps.now())));
        data.insert("nativeTranscript".into(), Value::Object(native));
    }
    let saved = save(&ctx, after, &call, &data, SaveOptions::default()).await?;
    event(&ctx, "phone.call.recording-stopped", json!({ "callId": call.id, "atSecond": at_second }), Some(&call.id));
    call_shown(&ctx, after, &saved).await
}

async fn imported_recording(ctx: &Ctx, db: &Db, where_: &Where, call_id: &str) -> Result<Option<Value>, Error> {
    let sql = "SELECT f.id, coalesce((h.call ->> 'durationSeconds')::int, 0) AS seconds FROM conversation_history h
       JOIN owned_files f ON f.sub_account_id = h.sub_account_id AND f.account_id = h.account_id AND f.owner_kind = 'imported-call' AND f.owner_id = h.id AND f.deleted_at IS NULL
      WHERE h.sub_account_id = $1 AND h.account_id = $2 AND h.id = $3 AND (h.call ->> 'recordingState' = 'kept' OR $4)";
    let found = db.query(sql, &[Param::from(where_.sub_account_id.clone()), Param::from(where_.account_id.as_str()), Param::from(call_id), Param::from(is_on(CALL_RECORDINGS))]).await?;
    let Some(file) = found.first() else { return Ok(None) };
    let link = ctx.tools().call("records.files.link", json!({ "fileId": file.string("id") })).await?.into_result()?;
    Ok(Some(json!({ "callId": call_id, "url": link["url"], "expiresAt": link["expiresAt"], "ready": true, "durationSeconds": file.value("seconds"), "startsWithNotice": false, "stoppedAtSecond": null })))
}

async fn recording_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let here_ = here(&ctx)?;
    let (db, where_) = (here_.db, here_.where_);
    if let Some(imported) = imported_recording(&ctx, db, &where_, &text(input.get("callId"))).await? {
        return Ok(imported);
    }
    let call = visible_call(&ctx, db, &where_, &text(input.get("callId")), false).await?;
    let d = &with_audio(db, &where_, &call.data).await?;
    let keeps = matches!(recording_out(d)["state"].as_str(), Some("recording" | "stopped" | "failed"));
    let voicemail_seconds = nn(d.get("voicemail")).and_then(|v| nn(v.get("seconds"))).cloned().unwrap_or(json!(0));
    let voicemail = s(d, "status") == Some("voicemail") && num(Some(&voicemail_seconds)) > 0.0 && state_of(d, "recording") != "expired";
    let file_id = nn(d.get("recordingFileId")).cloned();
    let unavailable = recording_out(d).get("unavailable").is_some_and(truthy);
    if !unavailable && !voicemail && (!keeps || (file_id.is_none() && num(d.get("talkedSeconds")) == 0.0)) {
        return Err(not_found().into());
    }
    if unavailable {
        return Err(ToolError::new(ErrorCode::NotFound, "The carrier could not save this recording. No audio file is available.").into());
    }
    let expires = deps.now() + 10 * 60_000;
    let seconds = if voicemail {
        voicemail_seconds
    } else {
        nn(d.get("recordingFileSeconds")).or(nn(d.get("recordingStoppedAt"))).or(d.get("talkedSeconds")).cloned().unwrap_or(Value::Null)
    };
    let link = match &file_id {
        None => None,
        Some(file_id) => match ctx.tools().call("records.files.link", json!({ "fileId": file_id })).await? {
            CallResult::Ok { data, .. } => Some(data),
            CallResult::Err(error) => return Err(error.into()),
        },
    };
    let url = match link.as_ref().and_then(|l| nn(l.get("url"))) {
        Some(url) => url.clone(),
        None => json!(recording_link(&deps.recording_secret(), &deps.recording_origin(), &call.id, expires)),
    };
    let expires_at = match link.as_ref().and_then(|l| nn(l.get("expiresAt"))) {
        Some(at) => at.clone(),
        None => json!(iso_ms(expires)),
    };
    let starts_with_notice = !voicemail && d.get("recording").and_then(|r| r.get("noticePlayed")).is_some_and(truthy);
    Ok(json!({
        "callId": call.id,
        "url": url,
        "expiresAt": expires_at,
        "ready": link.is_some(),
        "durationSeconds": seconds,
        "startsWithNotice": starts_with_notice,
        "stoppedAtSecond": if voicemail { Value::Null } else { d.get("recordingStoppedAt").cloned().unwrap_or(Value::Null) },
    }))
}

async fn transcript_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let here_ = here(&ctx)?;
    let (db, where_) = (here_.db, here_.where_);
    let call = visible_call(&ctx, db, &where_, &text(input.get("callId")), false).await?;
    let d = &call.data;
    let t = transcription_out(d);
    let state = t.get("state").and_then(Value::as_str).unwrap_or("");
    if state == "off" {
        return Err(not_found().into());
    }
    let until = d.get("recordingStoppedAt").cloned();
    let segments: Vec<Value> = d
        .get("segments")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|segment| is_null(until.as_ref()) || num(segment.get("atSecond")) <= num(until.as_ref()))
        .collect();
    let reason = t.get("reason").cloned().unwrap_or(Value::Null);
    if state == "skipped" {
        return Ok(json!({ "callId": call.id, "status": "skipped", "reason": reason, "segments": [], "summary": null, "coversUntilSecond": null, "agentLeftAtSecond": null }));
    }
    let ready = state == "ready" || (state == "stopped" && ended(d) && !(on(d, "nativeTranscript") && !by_ai_agent(d)));
    let agent_left = crate::calls::agent_left_second(d).filter(|left| ready && nn(until.as_ref()).is_none_or(|stopped| num(Some(stopped)) > *left)).map(js_value);
    Ok(json!({
        "callId": call.id,
        "status": if ready { "ready" } else { "pending" },
        "reason": reason,
        "segments": if ready { segments } else { Vec::new() },
        "summary": if ready { d.get("summary").cloned().unwrap_or(Value::Null) } else { Value::Null },
        "coversUntilSecond": agent_left.clone().or(until),
        "agentLeftAtSecond": agent_left,
    }))
}

async fn agent_join(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let here_ = here(&ctx)?;
    let (db, where_) = (here_.db, here_.where_);
    let call = call_of(db, &where_, &text(input.get("id")), true).await?;
    let mut legs = legs_of(&call.data);
    let leg = legs.iter_mut().find(|leg| crate::calls::agent_leg(leg) && matches!(leg["state"].as_str(), Some("ringing" | "connected")));
    let Some(leg) = leg.filter(|_| !ended(&call.data) && s(&call.data, "direction") == Some("inbound") && call.data.get("aiAgentId") == input.get("agentId")) else {
        return Ok(kept(&ctx, json!({ "id": call.id, "joined": false })));
    };
    if !is_null(call.data.get("answeredAt")) {
        return Ok(kept(&ctx, json!({ "id": call.id, "joined": true })));
    }
    leg["state"] = json!("connected");
    let mut next = call.data.clone();
    next.insert("status".into(), json!("in-progress"));
    next.insert("answeredAt".into(), json!(now_iso(&deps)));
    next.insert("legs".into(), Value::Array(legs));
    let conversation = call_in_conversation(&ctx, &call.id, &next).await?;
    next.insert("conversationId".into(), json!(conversation));
    save(&ctx, db, &call, &next, SaveOptions::default()).await?;
    Ok(json!({ "id": call.id, "joined": true }))
}

async fn held(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let here_ = here(&ctx)?;
    let call = call_of(here_.db, &here_.where_, &text(input.get("id")), false).await?;
    Ok(json!({
        "held": !ended(&call.data) && call.data.get("onHold") == Some(&Value::Bool(true)),
        "ringing": agents_ring(&call.data, ctx.now()).is_some() || legs_of(&call.data).iter().any(|leg| leg.get("ringsUntil").is_some() && leg.get("at").is_some() && state_is(leg, "connected")),
        "transfers": !crate::tools::events::off_softphone(&call.data),
    }))
}

async fn transcript_add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let here_ = here(&ctx)?;
    let (db, where_) = (here_.db, here_.where_);
    let call = call_of(db, &where_, &text(input.get("id")), true).await?;
    let over = !is_null(call.data.get("endedAt"));
    let keeping = state_of(&call.data, "recording") == "recording"
        || state_of(&call.data, "transcription") == "pending"
        || (over && state_of(&call.data, "transcription") == "ready" && is_null(call.data.get("recordingStoppedAt")));
    if !keeping || on(&call.data, "voicemailWords") || (ended(&call.data) && !over) {
        return Ok(kept(&ctx, json!({ "id": call.id, "kept": 0 })));
    }
    let now = deps.now() as f64;
    let answered = if is_null(call.data.get("answeredAt")) { now } else { parse_ms(call.data.get("answeredAt")) };
    let until = if over { parse_ms(call.data.get("endedAt")) } else { now };
    let at_second = js_value(js_max(0.0, js_round((until - answered) / 1000.0)));
    let had: Vec<Value> = call.data.get("segments").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut segments = had.clone();
    for segment in input.get("segments").and_then(Value::as_array).cloned().unwrap_or_default() {
        let said = trim(segment.get("text").and_then(Value::as_str).unwrap_or(""));
        if said.is_empty() {
            continue;
        }
        segments.push(json!({ "speaker": segment.get("speaker"), "userId": null, "text": said, "atSecond": at_second }));
    }
    if segments.len() == had.len() {
        return Ok(kept(&ctx, json!({ "id": call.id, "kept": 0 })));
    }
    let added = segments.len() - had.len();
    let mut data = call.data.clone();
    data.insert("segments".into(), Value::Array(segments));
    if over {
        for (key, value) in transcript_at_end(&data) {
            data.insert(key, value);
        }
    }
    save(&ctx, db, &call, &data, SaveOptions::default()).await?;
    Ok(json!({ "id": call.id, "kept": added }))
}

async fn log(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let here_ = here(&ctx)?;
    let (db, place, where_) = (here_.db, here_.place, here_.where_);
    let duration = num(input.get("durationSeconds"));
    if duration < 0.0 {
        return Err(invalid("durationSeconds", "A call cannot last less than no time.").into());
    }
    let contact = contact_of(&ctx, &text(input.get("contactId"))).await?;
    let contact_id = contact.get("id").cloned().unwrap_or(Value::Null);
    let other = match input.get("number").and_then(Value::as_str) {
        None => nn(contact.get("phone")).map(|p| text(Some(p))).unwrap_or_default(),
        Some(number) => number_at(db, &place, "number", number).await?,
    };
    let me = user_of(&ctx);
    let at = text(input.get("at"));
    let direction = text(input.get("direction"));
    let inbound = direction == "inbound";
    let outbound = direction == "outbound";
    let Some(started) = date_parse(&at) else { return Err(Error::other("Invalid time value")) };
    let ends = iso_ms(started + (duration * 1000.0) as i64);
    let asked_outcome = input.get("outcome").and_then(Value::as_str);
    let outcome = match asked_outcome {
        None => None,
        Some(asked) => list(db, &where_, "outcome", false).await?.into_iter().find(|o| to_lower(&text(o.data.get("name"))) == to_lower(asked)),
    };
    let duration_value = input.get("durationSeconds").cloned().unwrap_or(Value::Null);
    let made = insert(
        &ctx,
        db,
        &where_,
        CALL,
        &new_call(
            &deps,
            new_fields(vec![
                ("contactId", contact_id.clone()),
                ("direction", json!(direction)),
                ("from", json!(if inbound { other.clone() } else { String::new() })),
                ("to", json!(if outbound { other.clone() } else { String::new() })),
                ("callerId", json!("")),
                ("status", json!("completed")),
                ("userId", json!(me)),
                ("answeredBy", if inbound { json!(me) } else { Value::Null }),
                ("startedAt", json!(at)),
                ("answeredAt", json!(at)),
                ("endedAt", json!(ends)),
                ("durationSeconds", duration_value.clone()),
                ("logged", json!(true)),
                ("outcomeId", outcome.as_ref().map(|o| json!(o.id)).unwrap_or(Value::Null)),
                (
                    "outcome",
                    outcome.as_ref().and_then(|o| nn(o.data.get("name")).cloned()).or_else(|| asked_outcome.map(|o| json!(o))).unwrap_or(Value::Null),
                ),
                ("notes", input.get("note").cloned().unwrap_or(Value::Null)),
                ("talkedSeconds", duration_value.clone()),
            ]),
        ),
        InsertOptions::default(),
    )
    .await?;
    let shown_other = if other.is_empty() { "unknown".to_owned() } else { other.clone() };
    let shown = call_tool(
        &ctx,
        "conversations.calls.add",
        json!({
            "contactId": contact_id,
            "from": if inbound { shown_other.clone() } else { "logged by hand".to_owned() },
            "to": if outbound { shown_other.clone() } else { "logged by hand".to_owned() },
            "at": at,
            "call": {
                "callId": made.id,
                "direction": direction,
                "result": nn(made.data.get("outcome")).cloned().unwrap_or_else(|| json!("answered")),
                "durationSeconds": duration_value,
                "answeredBy": if inbound { json!(me) } else { Value::Null },
                "placedBy": if outbound { json!(me) } else { Value::Null },
                "logged": true,
            },
        }),
        None,
    )
    .await?;
    if let CallResult::Err(error) = shown {
        return Err(error.into());
    }
    event(
        &ctx,
        "phone.call.logged",
        json!({ "callId": made.id, "contactId": contact_id, "direction": direction, "durationSeconds": input.get("durationSeconds"), "outcome": made.data.get("outcome") }),
        Some(&made.id),
    );
    let conversation = call_in_conversation(&ctx, &made.id, &made.data).await?;
    let shown_call = match conversation {
        None => made,
        Some(conversation) => {
            let mut data = made.data.clone();
            data.insert("conversationId".into(), json!(conversation));
            save(&ctx, db, &made, &data, SaveOptions::default()).await?
        }
    };
    call_shown(&ctx, db, &shown_call).await
}

fn outcome_out(o: &Obj) -> Value {
    json!({ "id": o.id, "name": o.data.get("name").cloned().unwrap_or(Value::Null), "deletedAt": o.deleted_at })
}

fn taken(name: &str) -> crate::store::Taken {
    let name = name.to_owned();
    Box::new(move || invalid("name", format!("The name \"{name}\" is taken by another call outcome.")))
}

async fn outcome_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let here_ = here(&ctx)?;
    let (db, where_) = (here_.db, here_.where_);
    let all = list(db, &where_, "outcome", true).await?;
    let include_deleted = input.get("includeDeleted") == Some(&Value::Bool(true));
    let mut shown: Vec<Value> = all.iter().filter(|o| include_deleted || o.deleted_at.is_none()).map(outcome_out).collect();
    shown.sort_by(|a, b| locale_compare(&text(a.get("name")), &text(b.get("name"))));
    Ok(json!({ "outcomes": shown }))
}

async fn outcome_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let here_ = here(&ctx)?;
    let (db, where_) = (here_.db, here_.where_);
    let name = text(input.get("name"));
    let made = insert(&ctx, db, &where_, "outcome", &usage(vec![("name", json!(name))]), InsertOptions { id: None, key: Some(to_lower(&name)), taken: Some(taken(&name)), no_log: false }).await?;
    Ok(outcome_out(&made))
}

async fn outcome_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let here_ = here(&ctx)?;
    let (db, where_) = (here_.db, here_.where_);
    let name = text(input.get("name"));
    let Some(found) = load(db, &where_, "outcome", &text(input.get("id")), LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    if s(&found.data, "name") == Some(name.as_str()) {
        ctx.activity.keep();
        return Ok(outcome_out(&found));
    }
    let saved = save(&ctx, db, &found, &usage(vec![("name", json!(name))]), SaveOptions { key: Some(Some(to_lower(&name))), taken: Some(taken(&name)), ..SaveOptions::default() }).await?;
    Ok(outcome_out(&saved))
}

async fn outcome_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let here_ = here(&ctx)?;
    let (db, where_) = (here_.db, here_.where_);
    let Some(found) = load(db, &where_, "outcome", &text(input.get("id")), LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    let saved = save(&ctx, db, &found, &found.data, SaveOptions { deleted_at: Some(Some(now_iso(&deps))), ..SaveOptions::default() }).await?;
    Ok(outcome_out(&saved))
}

async fn blocks_next(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let here_ = here(&ctx)?;
    let (db, where_) = (here_.db, here_.where_);
    let event_id = text(input.get("eventId"));
    let data = &input["data"];
    let none = |call_id: Value| -> Result<Value, Error> {
        release_held(&ctx, &format!("call-block:{event_id}"))?;
        Ok(kept(&ctx, json!({ "callId": call_id, "outcome": "none" })))
    };
    let call_id = data.get("callId").filter(|v| schemas::id().parse(v).is_ok()).and_then(Value::as_str);
    let leg: Option<usize> = data.get("leg").and_then(|v| z::number().int().nonnegative().parse(v).ok()).and_then(|v| v.as_f64()).map(|n| n as usize);
    let live = |c: &Obj| match leg {
        None => metered(&c.data, None) && !ended(&c.data) && !is_null(c.data.get("answeredAt")),
        Some(n) => metered(&c.data, Some(n)) && is_null(c.data.get("endedAt")),
    };
    let phase = data.get("phase").and_then(Value::as_str);
    let give_up = phase == Some("give-up");
    let held = held_reservation(&ctx);
    let first = match call_id {
        Some(id) if give_up || phase == Some("end") || held.is_none() => load(db, &where_, CALL, id, LoadOptions::default()).await?,
        _ => None,
    };
    let now = ctx.now();
    let warning = |c: &Obj| -> Option<String> {
        let at = nn(c.data.get("walletEndsAt"))?;
        let at = text(Some(at));
        date_parse(&at).is_some_and(|ms| ms > now).then_some(at)
    };
    let waiting = |c: &Obj| waits_until(&c.data).is_some();
    let ask: Option<&str> = if give_up {
        if first.as_ref().is_some_and(waiting) { Some("hangup") } else { None }
    } else {
        match &first {
            Some(f) if live(f) && !is_null(f.data.get("carrierRef")) => {
                if phase == Some("end") {
                    Some("hangup")
                } else if warning(f).is_none() {
                    Some("tone")
                } else {
                    None
                }
            }
            _ => None,
        }
    };
    let mut toned = false;
    if let (Some(ask), Some(first)) = (ask, &first)
        && !is_null(first.data.get("carrierRef"))
    {
        let reference = text(first.data.get("carrierRef"));
        let change = if ask == "hangup" { CallControl::Hangup } else { CallControl::Tone { tone: "warning".into() } };
        let carrier = Deps::of(&ctx).await?.carrier;
        let done: Value = outside_carrier(&ctx, move || async move { to_value(carrier.control(&reference, &change).await?) }).await?;
        toned = ask == "tone" && (ok(&done) || done.get("moved") == Some(&Value::Bool(true)));
    }
    let after = here(&ctx)?.db;
    if !take_due(after, &event_id).await? {
        return none(Value::Null);
    }
    let Some(call_id) = call_id else { return none(Value::Null) };
    let call = load(after, &where_, CALL, call_id, LoadOptions { lock: true, trash: false }).await?;
    if give_up {
        let Some(call) = call.filter(waiting) else { return none(json!(call_id)) };
        let mut failed = call.data.clone();
        spread(&mut failed, end_patch(&call.data, &iso_ms(ctx.now()), 0.0));
        failed.insert("status".into(), json!("failed"));
        failed.insert("statusDetail".into(), json!("The carrier never confirmed the call, so it was marked failed."));
        failed.insert("awaitsUntil".into(), Value::Null);
        failed.insert("instruction".into(), Value::Null);
        if failed.contains_key("ringFirst") {
            let conversation = call_in_conversation(&ctx, &call.id, &failed).await?;
            failed.insert("conversationId".into(), json!(conversation));
        }
        settle_minutes(&ctx, &call.id, &mut failed)?;
        save(&ctx, after, &call, &failed, SaveOptions::default()).await?;
        return Ok(json!({ "callId": call.id, "outcome": "ended" }));
    }
    let Some(call) = call.filter(|c| live(c)) else { return none(json!(call_id)) };
    let Some(covered) = covered_until(&call.data, leg) else { return none(json!(call_id)) };
    if phase == Some("end") {
        let detail = "The call ended: the Wallet could not cover more minutes.";
        if leg.is_some() {
            let mut data = call.data.clone();
            data.insert("statusDetail".into(), json!(detail));
            save(&ctx, after, &call, &data, SaveOptions::default()).await?;
            return Ok(json!({ "callId": call.id, "outcome": "ended" }));
        }
        let now = iso_ms(ctx.now());
        let talked = js_max(num(call.data.get("talkedSeconds")), (covered - parse_ms(call.data.get("answeredAt"))) / 1000.0);
        let mut done = call.data.clone();
        spread(&mut done, end_patch(&call.data, &now, talked));
        done.insert("statusDetail".into(), json!(detail));
        done.insert("instruction".into(), Value::Null);
        let mut next = pay_transcript(&ctx, &call.id, &call.data, done).await?;
        settle_minutes(&ctx, &call.id, &mut next)?;
        ended_event(&ctx, &call.id, &call.data, &text(next.get("status")), num(next.get("talkedSeconds")));
        let conversation = call_in_conversation(&ctx, &call.id, &next).await?;
        next.insert("conversationId".into(), json!(conversation));
        save(&ctx, after, &call, &next, SaveOptions::default()).await?;
        return Ok(json!({ "callId": call.id, "outcome": "ended" }));
    }
    if let Some(held) = held {
        let mut next = call.data.clone();
        let target = match leg {
            None => &mut next,
            Some(n) => next.get_mut("legs").and_then(|legs| legs.get_mut(n)).and_then(Value::as_object_mut).ok_or_else(not_found)?,
        };
        if let Some(Value::Array(holds)) = target.get_mut("blockHolds") {
            holds.push(Value::String(held.id));
        } else {
            target.insert("blockHolds".into(), json!([held.id]));
        }
        save(&ctx, after, &call, &next, SaveOptions::default()).await?;
        plan_block(&ctx, after, &call.id, &next, "reserve", leg).await?;
        return Ok(json!({ "callId": call.id, "outcome": "held" }));
    }
    if !covered.is_finite() {
        return Err(Error::other("Invalid time value"));
    }
    let ends = iso_ms(covered as i64);
    let warned = warning(&call);
    let ends_at = match &warned {
        Some(warned) if warned.as_str() < ends.as_str() => warned.clone(),
        _ => ends,
    };
    let reason = match &ctx.reservation {
        Some(HeldReservation::Refused { reason, .. }) => reason.clone(),
        _ => "wallet_empty".to_owned(),
    };
    let mut next = call.data.clone();
    next.insert("walletEndsAt".into(), json!(ends_at));
    next.insert("statusDetail".into(), json!(format!("The call ends at {ends_at}: {}.", wallet_cause(&reason))));
    if toned {
        next.insert("conferenceAt".into(), nn(call.data.get("conferenceAt")).cloned().unwrap_or_else(|| json!(iso_ms(ctx.now()))));
    }
    save(&ctx, after, &call, &next, SaveOptions::default()).await?;
    if warned.is_none() {
        event(
            &ctx,
            "phone.call.wallet-low",
            json!({ "callId": call.id, "contactId": call.data.get("contactId"), "endsAt": ends_at, "reason": wallet_stop(&reason) }),
            Some(&call.id),
        );
    }
    plan_block(&ctx, after, &call.id, &next, "end", leg).await?;
    Ok(json!({ "callId": call.id, "outcome": "warned" }))
}

fn id_only() -> z::Schema {
    z::object([("id", schemas::id())])
}

pub fn tools() -> Vec<Tool> {
    vec![
        phone_tool(Tool {
            name: "calls.list",
            title: "List calls",
            description: "The Sub-account's calls, newest first, as the softphone's call log shows them: optionally one call (id), only those ringing for you now (ringing), one Contact's, one direction, or those that started in a time span (from, to). Only calls whose Contact you see, as everywhere else, and those that ring you or you answered: of a Contact you don't see, such a call gives the name alone (contactName). At most 100 a page.",
            input: z::object([
                ("id", schemas::id().optional()),
                ("ringing", z::query_boolean().optional()),
                ("contactId", schemas::id().optional()),
                ("direction", z::enumeration(&["inbound", "outbound"]).optional()),
                ("from", schemas::instant().optional()),
                ("to", schemas::instant().optional()),
                ("cursor", z::string().optional()),
                ("limit", z::coerce_number().int().min(1).max(100).optional()),
            ]),
            output: z::object([("calls", z::array(schemas::call())), ("cursor", z::string().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: CONVERSATIONS_VIEW,
            examples: vec![json!({}), json!({ "ringing": true }), json!({ "contactId": EXAMPLE_ID, "limit": 20 })],
            handler: handler(list_calls),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.notification.describe",
            title: "Describe a call for a Notification's email",
            description: "For the Notifications mailer only: a call a Notification is about, as the User it goes to may see it now (their Role's sight of calls here, as calls.list shows them): who called (the Contact's name, else their number, which a Role that hides phone numbers never shows), the number they called with its name, and when, in the time zone and clock given; and the page that opens it. With what, a missed call or a voicemail is laid out in full, with the caller's picture, the length and the words left. A call they do not see is answered as not seen, with its title alone.",
            input: z::object([
                ("userId", schemas::id()),
                ("id", schemas::id()),
                ("title", z::string().max(500)),
                ("timeZone", z::string().min(1).max(100)),
                ("clock", z::enumeration(&["12h", "24h"])),
                ("what", z::enumeration(&["missed", "voicemail"]).optional()),
                ("language", z::string().max(20).optional()),
            ]),
            output: z::object([
                ("seen", z::boolean()),
                ("title", z::string()),
                ("rows", z::array(z::object([("label", z::string()), ("value", z::string())]))),
                ("page", z::string().nullable()),
                ("lead", z::string().optional()),
                ("blocks", z::array(z::unknown()).optional()),
                ("action", z::string().optional()),
            ]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: CONVERSATIONS_VIEW,
            principals: vec![PrincipalKind::System],
            examples: vec![json!({ "userId": EXAMPLE_ID, "id": EXAMPLE_ID, "title": "Missed call", "timeZone": "America/New_York", "clock": "12h" })],
            handler: handler(notification_describe),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.log",
            title: "Log a call made elsewhere",
            description: "Records a call made outside our phone system, such as on a personal phone, with its direction, number, time, duration, outcome and a note. It shows in the conversation marked as logged and charges nothing.",
            input: z::object([
                ("contactId", schemas::id()),
                ("direction", z::enumeration(&["inbound", "outbound"])),
                ("number", z::string().optional()),
                ("at", schemas::instant()),
                ("durationSeconds", z::whole_number_in(Some(0.0), None)),
                ("outcome", z::string().optional()),
                ("note", z::string().optional()),
            ]),
            output: schemas::call(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: CONVERSATIONS_EDIT,
            examples: vec![json!({ "contactId": EXAMPLE_ID, "direction": "outbound", "at": "2026-11-01T10:00:00.000Z", "durationSeconds": 300, "outcome": "Booked" })],
            handler: handler(log),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.start",
            title: "Start a call",
            description: "Calls a Contact or any number from the softphone, a workflow or an agent, from the number picked or by the sending-number order. The Wallet reserves the first minutes and the consent check runs right before dialling: a call either one stops comes back blocked, with the reason, and nothing is dialled. 911 goes straight through the carrier from the number's emergency address, and never from an agent.",
            input: z::object([
                ("contactId", schemas::id().optional()),
                ("to", z::string().optional()),
                ("fromChatId", schemas::id().optional().describe("The website chat it is placed from: once the Contact is reached, that chat counts as answered.")),
                ("channelAccountId", schemas::id().optional()),
                ("channel", z::enumeration(&["call", "whatsapp"]).default("call")),
                ("purpose", schemas::purpose().optional()),
                ("callType", schemas::call_type().default("live")),
                ("requestPermission", z::boolean().optional()),
                ("verifiedNumberId", schemas::id().optional()),
                ("ringFirst", schemas::id().optional().describe("A User whose softphone rings first; the Contact is called only once they answer (a workflow's call step).")),
                ("detectVoicemail", z::boolean().optional().describe("With ringFirst: an answering machine that picks up ends the call without connecting (default true).")),
                ("record", z::boolean().optional().describe("A Live AI agent's call (callType ai): recorded, both sides apart, as the agent's settings say; its room says its own notices.")),
                ("transcribe", z::boolean().optional().describe("Use the Live AI agent's transcript setting for its outbound call.")),
                (
                    "room",
                    z::internal_field(
                        z::object([("address", z::string().max(300)), ("ringSeconds", z::number().int().min(5).max(120))]).describe(
                            "A Live AI agent's call (callType ai) placed room first: its voice room's SIP address, which the carrier connects before it dials the person, so the agent hears them from their first word, and how long the person's phone then rings.",
                        ),
                        &ROOM_PLACERS,
                    )
                    .optional(),
                ),
                ("aiAgent", z::internal_field(z::object([("id", schemas::id()), ("name", z::string().max(200))]), &ROOM_PLACERS).optional()),
            ]),
            output: schemas::call(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            permission: PHONE_SEND,
            needs: vec![ToolNeed {
                action: SEND.action,
                module: Some(SEND.module),
                for_: "placing calls",
                when: Some(Arc::new(|input: &Value| !dials_emergency(input.get("to").and_then(Value::as_str)))),
            }],
            consent: true,
            includes: vec!["consent.check", SEND_LIMIT_CHECK, ADDRESSES, HOLDERS, SENDERS, "contacts.get"],
            spends: Some(Spends { estimate: Arc::new(start_estimate), reserve: None, when_refused: None, named: None }),
            examples: vec![json!({ "to": "+12025550143" }), json!({ "contactId": EXAMPLE_ID }), json!({ "to": "+12025550143", "purpose": "informational:appointment" })],
            handler: handler(start),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.native-dial.place",
            title: "Place a committed phone-first voice-agent call",
            description: "For the platform's event worker: once the agent and Phone call commit, check their own carrier number, current Contact destination and consent, then place the queued call once.",
            input: event_job_input(),
            output: z::object([("callId", schemas::id().nullable()), ("status", z::string())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            permission: PHONE_SEND,
            principals: vec![PrincipalKind::System],
            platform_calls: vec!["consent.check", SEND_LIMIT_CHECK, ADDRESSES],
            on_events: vec![NATIVE_DIAL],
            when_paused: Some(WhenPaused::Drop),
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": NATIVE_DIAL, "recordKind": CALL, "recordId": EXAMPLE_ID })],
            handler: handler(dial_committed),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.answer",
            title: "Answer a call",
            description: "Connects your softphone to a call ringing for you; the other softphones stop ringing.",
            input: id_only(),
            output: schemas::call(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            permission: SEND,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(answer),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.hangup",
            title: "Hang up a call",
            description: "Hangs up your side of a live call. While someone else besides the Contact is still on it, such as a colleague you transferred it to, only you leave and they stay connected; otherwise the call ends, and is kept with its length, charge, recording and transcript, and shows in the Contact's conversation. A call that has ended, or that you have left, stays as it is. Only a Role that manages phone settings hangs up a call others are on without being on it, which ends it for everyone; whoever placed a call can also end it until it is answered, or while only its AI agent is on it.",
            input: id_only(),
            output: schemas::call(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            permission: SEND,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(hangup),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.update",
            title: "Change a call",
            description: "Mutes or holds a live call, sends keypad keys, or sets the outcome and notes after it. The outcome travels with the call event for workflows and counts in call reports. Mute, hold and keys are for someone on the call, or a Role that manages phone settings.",
            input: z::object([
                ("id", schemas::id()),
                ("muted", z::boolean().optional()),
                ("onHold", z::boolean().optional()),
                ("digits", z::string().optional()),
                ("outcomeId", schemas::id().nullable().optional()),
                ("notes", z::string().optional()),
            ]),
            output: schemas::call(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SEND,
            includes: vec![CALLS_ADD],
            examples: vec![json!({ "id": EXAMPLE_ID, "notes": "Wants a quote" }), json!({ "id": EXAMPLE_ID, "outcomeId": null })],
            handler: handler(update),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.transfer",
            title: "Transfer a call",
            description: "Sends a live call to another User, an outside number or a phone menu option, at once or after speaking to them first (warm: you stay on the call with them until you hang up). A transfer nobody answers comes back to you. Only someone on the call, or a Role that manages phone settings, transfers it; an outside number also needs the right to make calls.",
            input: z::object([
                ("id", schemas::id()),
                (
                    "to",
                    z::union(vec![
                        z::object([("userId", schemas::id())]),
                        z::object([("number", z::string())]),
                        z::object([("ivrId", schemas::id()), ("option", z::string())]),
                    ]),
                ),
                ("warm", z::boolean().default(false)),
            ]),
            output: schemas::call(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            permission: SEND,
            needs: vec![ToolNeed {
                action: PHONE_SEND.action,
                module: Some(PHONE_SEND.module),
                for_: "dialling an outside number",
                when: Some(Arc::new(|input: &Value| input.get("to").and_then(|to| to.get("number")).is_some())),
            }],
            consent: true,
            includes: vec!["consent.check", SEND_LIMIT_CHECK, HOLDERS],
            spends: Some(Spends { estimate: Arc::new(transfer_estimate), reserve: None, when_refused: None, named: None }),
            examples: vec![json!({ "id": EXAMPLE_ID, "to": { "number": "+12025550188" } })],
            handler: handler(transfer),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.add-participant",
            title: "Add a third person to a call",
            description: "Adds an outside number or another User to a live call; all hear each other. If the call has a recording notice, they hear it as they join, and the Wallet is charged for the added leg. Only someone on the call, or a Role that manages phone settings, adds to it; an outside number also needs the right to make calls.",
            input: z::object([("id", schemas::id()), ("number", z::string().optional()), ("userId", schemas::id().optional())]),
            output: schemas::call(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            permission: SEND,
            needs: vec![ToolNeed {
                action: PHONE_SEND.action,
                module: Some(PHONE_SEND.module),
                for_: "dialling an outside number",
                when: Some(Arc::new(|input: &Value| input.get("userId").is_none() && input.get("number").is_some())),
            }],
            consent: true,
            includes: vec!["consent.check", SEND_LIMIT_CHECK, HOLDERS],
            spends: Some(Spends { estimate: Arc::new(participant_estimate), reserve: None, when_refused: None, named: None }),
            examples: vec![json!({ "id": EXAMPLE_ID, "number": "+12025550199" })],
            handler: handler(add_participant),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.contact.set",
            title: "Say whose call it is",
            description: "For an AI agent's call only (live-ai-agents.voice.turn, and live-ai-agents.turns.run once it is over): a call from someone nobody was on file for gets its Contact, once they have said who they are, and shows in that Contact's conversation.",
            input: z::object([("id", schemas::id()), ("contactId", schemas::id())]),
            output: z::object([("conversationId", schemas::id().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Whose call it was stays as they said on it."),
            principals: vec![PrincipalKind::LiveAiAgent],
            permission: Permission { module: "phone", action: RoleAction::Edit },
            nested_in: Some(vec!["live-ai-agents.voice.turn", "live-ai-agents.turns.run"]),
            includes: vec![CALLS_ADD],
            examples: vec![json!({ "id": EXAMPLE_ID, "contactId": EXAMPLE_ID })],
            handler: handler(contact_set),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.recording.stop",
            title: "Stop recording a call",
            description: "Stops recording and transcription for the rest of the call, as anyone on it may ask. The saved recording and transcript end there.",
            input: id_only(),
            output: schemas::call(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            permission: SEND,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(recording_stop),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.recording.get",
            title: "Play a call's recording",
            description: "A short-lived link to a call's recording, or to a voicemail's; ready is false until the carrier has sent the audio. It follows the Contact's visibility and the Sub-account's retention period.",
            input: z::object([("callId", schemas::id())]),
            output: schemas::recording_out(),
            scope: ToolScope::SubAccount,
            tables: vec![],
            includes: vec!["records.files.link"],
            action_class: ActionClass::Read,
            permission: CONVERSATIONS_VIEW,
            examples: vec![json!({ "callId": EXAMPLE_ID })],
            handler: handler(recording_get),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.transcript.get",
            title: "Read a call's transcript",
            description: "A recorded call's or voicemail's transcript with speakers and a short summary. It stops where recording was stopped, or where the AI agent that wrote it left a call others stayed on (agentLeftAtSecond), and follows the Contact's visibility.",
            input: z::object([("callId", schemas::id())]),
            output: schemas::transcript_out(),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: CONVERSATIONS_VIEW,
            examples: vec![json!({ "callId": EXAMPLE_ID })],
            handler: handler(transcript_get),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.agent.join",
            title: "Say an AI agent is on a call",
            description: "For an AI agent's call in its voice room only (live-ai-agents.voice.turn): the agent has come to a call in, which counts as answered from now. joined is false when the call has ended or gone on to somebody else.",
            input: z::object([("id", schemas::id()), ("agentId", schemas::id())]),
            output: z::object([("id", schemas::id()), ("joined", z::boolean())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A call that was answered cannot be made unanswered."),
            principals: vec![PrincipalKind::LiveAiAgent],
            permission: Permission { module: "phone", action: RoleAction::Edit },
            examples: vec![json!({ "id": EXAMPLE_ID, "agentId": EXAMPLE_ID })],
            includes: vec![CALLS_ADD],
            handler: handler(agent_join),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.agent.transfer",
            title: "Transfer an AI agent's call to a person",
            description: "For an AI agent's call in its voice room only (live-ai-agents.voice.turn): rings the User or number the agent is set up to transfer to, while the caller stays with the agent. Whoever answers has the call and the agent is off it; when nobody does, the agent carries on. An outside number is charged as in calls.transfer.",
            input: z::object([("id", schemas::id()), ("to", z::union(vec![z::object([("userId", schemas::id())]), z::object([("number", z::string())])]))]),
            output: z::object([("id", schemas::id())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A phone that rang cannot be made not to have."),
            principals: vec![PrincipalKind::LiveAiAgent],
            nested_in: Some(vec!["live-ai-agents.voice.turn"]),
            permission: Permission { module: "phone", action: RoleAction::Edit },
            consent: true,
            includes: vec!["consent.check", HOLDERS],
            spends: Some(Spends { estimate: Arc::new(transfer_estimate), reserve: None, when_refused: None, named: None }),
            examples: vec![json!({ "id": EXAMPLE_ID, "to": { "number": "+12025550188" } })],
            handler: handler(agent_transfer),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.held",
            title: "Read whether a call is on hold",
            description: "For an AI agent's voice room only (live-ai-agents.rooms.receive, live-ai-agents.voice.turn): whether the call is on hold now, whether somebody is being rung to take it from the agent, and whether its carrier can hand it over at all, and nothing else of it.",
            input: z::object([("id", schemas::id())]),
            output: z::object([("held", z::boolean()), ("ringing", z::boolean()), ("transfers", z::boolean())]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::Provider, PrincipalKind::LiveAiAgent],
            permission: Permission { module: "phone", action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(held),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "calls.transcript.add",
            title: "Add to a call's transcript",
            description: "For an AI agent's call in its voice room only (live-ai-agents.voice.turn): what the caller and the agent said, kept in the call's transcript while the call is recorded or transcribed, as the carrier's own speech reports are. Last words that arrive just after the call ends are kept too; once recording is stopped, nothing more is.",
            input: z::object([
                ("id", schemas::id()),
                ("segments", z::array(z::object([("speaker", z::enumeration(&["contact", "other"])), ("text", z::string().max(10_000))])).min(1).max(20)),
            ]),
            output: z::object([("id", schemas::id()), ("kept", z::number().int().nonnegative())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What was said on a call cannot be taken back."),
            principals: vec![PrincipalKind::LiveAiAgent],
            permission: Permission { module: "phone", action: RoleAction::Edit },
            examples: vec![json!({ "id": EXAMPLE_ID, "segments": [{ "speaker": "contact", "text": "Do you clean carpets?" }] })],
            handler: handler(transcript_add),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "call-outcomes.list",
            title: "List call outcomes",
            description: r#"The outcomes Users pick after a call, such as "Booked", by name; deleted ones only when asked, since past calls keep showing them."#,
            input: z::object([("includeDeleted", z::query_boolean().optional())]),
            output: z::object([("outcomes", z::array(schemas::outcome()))]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: CONVERSATIONS_VIEW,
            examples: vec![json!({})],
            handler: handler(outcome_list),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "call-outcomes.create",
            title: "Add a call outcome",
            description: r#"Adds an outcome Users pick after a call, such as "Booked". Names are unique in the Sub-account."#,
            input: z::object([("name", z::string().trim().min(1))]),
            output: schemas::outcome(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "name": "Booked" }), json!({ "name": "Left voicemail" })],
            handler: handler(outcome_create),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "call-outcomes.update",
            title: "Rename a call outcome",
            description: "Renames an outcome; past calls stay linked to it and show the new name.",
            input: z::object([("id", schemas::id()), ("name", z::string().trim().min(1))]),
            output: schemas::outcome(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "Booked a visit" })],
            handler: handler(outcome_update),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "call-outcomes.delete",
            title: "Delete a call outcome",
            description: "Takes an outcome off the list Users pick from; past calls keep showing it.",
            input: id_only(),
            output: schemas::outcome(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            takes_away: TakesAway::Yes,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(outcome_delete),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: BLOCK_TOOL,
            title: "Hold a call's next minutes",
            description: "For the platform's timers only: as the minutes an outbound call, or a number dialled on a call (a forward, a transfer, a person added), holds in the Wallet run out, holds its next block. When the Wallet cannot cover it, a warning tone plays on the call, and the call ends as its held minutes run out. A call the carrier never confirmed is marked failed once its wait is over, and the minutes it held go back.",
            input: due_event(),
            output: z::object([("callId", schemas::id().nullable()), ("outcome", z::enumeration(&["held", "warned", "ended", "none"]))]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Minutes held for a call, or a call ended for want of them, cannot be taken back."),
            principals: vec![PrincipalKind::System],
            permission: SEND,
            spends: Some(Spends { estimate: Arc::new(block_estimate), reserve: Some(Arc::new(block_reserve)), when_refused: Some(WhenRefused::Handler), named: None }),
            examples: vec![json!({
                "eventId": EXAMPLE_ID,
                "type": "phone.call-block",
                "recordKind": CALL,
                "recordId": EXAMPLE_ID,
                "data": { "callId": EXAMPLE_ID, "phase": "reserve" },
                "activityId": null,
                "occurredAt": "2026-11-09T09:00:00.000Z",
            })],
            handler: handler(blocks_next),
            ..Tool::default()
        }),
    ]
}

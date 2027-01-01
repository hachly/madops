// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use madops_base::runtime::operations::operation_token;
use madops_base::context::{CallResult, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::ids::new_id;
use madops_base::js::{date_parse, node_base64, truthy};
use madops_base::json::{JsonObject, iso_ms};
use madops_base::kit::{AttemptRule, CODE_MASK, Counted, define_attempt_limit, not_a_guess};
use madops_base::record::access::{require_right, require_staff};
use madops_base::record::attachments::{CreatedBy, OwnedFile, add_owned_file};
use madops_base::record::util::contact_display_name;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, phone_country, place_language, read_phones, typed_phone};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::seams::declared::phone::{DropRequest, VerificationCall, VerificationFlow, VerificationOptions};
use madops_base::seams::declared::records::FilePlace;
use madops_base::seams::declared::{Done, Nothing};
use madops_base::seams::engine::hold_outside_send_limit;
use madops_base::shared::calling_hours::outside_calling_hours;
use madops_base::shared::js::trim;
use madops_base::shared::regions::region_name_or_code;
use madops_base::shared::text_segments::{TEXT_ITEM, text_country_of, text_item, text_segments};
use madops_base::shared::wallet_refusal::{UNPRICED, wallet_not_sent, wallet_stop};
use madops_base::shared::words::{language_of, words};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, AttemptLimit, CostEstimate, GuidePrice, HeldReservation, Permission, ReserveRequest, RoleAction, Spends, TakesAway, Tool, ToolNeed, ToolScope, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::calls::{CALLS_ADD, DETECTION, DropEntry, UNPRICED_CALL, block_guide_with, call_out_item, drop_in_conversation, quote, quote_with, settings_of};
use crate::common::{
    ADDRESSES, CONVERSATIONS_EDIT, CONVERSATIONS_VIEW, DROP_FILE, Deps, GREETING_FILE, HOLDERS, Here, LOOKUP_ITEM, PHONE_VIEW, PRICE_CALL_BLOCK_MINUTES, PRICE_LOOKUP, SEND, SETTINGS, USD, ask_of, call_tool,
    charge, configuration, consent_for, contact_of, e164, event, guide_with, guided_at, here, hold_outside_leg, invalid, money_f, not_found, now_iso, number_at, phone_to_reach, phone_tool, playable_type, priced_for, retry_key,
    sending_business_of, shown_to, unanswered, user_of,
};
use crate::numbers::{NUMBER, calling_number, can_call, is_whats_app, number_of, numbers_of, on_own_carrier};
use crate::routes::{SENDER_NAME, Sender, country_name, own_carrier_sender, route_to, send_stop, takes_replies};
use crate::schemas;
use crate::store::{Forget, InsertOptions, LoadOptions, Obj, SaveOptions, Where, answer_kept, by_key, data_by_keys, forget_ask, insert, keep_answer, list, load, mark_asking, newest_page, outside_carrier, same, save, settle_ask};
use crate::tools::brands::{ASKING_MS, asking_of};
use crate::tools::forwarding::{forwarding_user, text_mobile};
use crate::tools::numbers::from_carrier_account;

const PHONE_EDIT: Permission = Permission { module: "phone", action: RoleAction::Edit };
const CONTACTS_EDIT: Permission = Permission { module: "contacts", action: RoleAction::Edit };
const CONTACTS_VIEW: Permission = Permission { module: "contacts", action: RoleAction::View };

fn s<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn d<'a>(data: &'a JsonObject, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Value::as_str)
}

fn field(data: &JsonObject, key: &str) -> Value {
    data.get(key).cloned().unwrap_or(Value::Null)
}

fn object(value: Value) -> JsonObject {
    match value {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    }
}

async fn sender_of(db: &Db, where_: &Where, id: &str) -> Result<Sender, Error> {
    if let Some(number) = load(db, where_, NUMBER, id, LoadOptions::default()).await?
        && !is_whats_app(&number.data)
    {
        return Ok(Sender::Number(number));
    }
    if let Some(named) = load(db, where_, SENDER_NAME, id, LoadOptions::default()).await?
        && named.str("status") == Some("active")
    {
        return Ok(Sender::SenderName(named));
    }
    Err(not_found().into())
}

const LOOKUP_DAYS: i64 = 30;

async fn fresh_lookups(db: &Db, where_: &Where, phones: &[String], now: i64) -> Result<Vec<(String, JsonObject)>, Error> {
    let found = data_by_keys(db, where_, "lookup", phones).await?;
    Ok(found
        .into_iter()
        .filter(|(_, lookup)| match d(lookup, "checkedAt").and_then(date_parse) {
            Some(at) => now - at <= LOOKUP_DAYS * 86_400_000,
            None => false,
        })
        .collect())
}

const JS_SPACE: &str = r"[\t\n\x0B\x0C\r \x{a0}\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}\x{feff}]";

static SAYS_HOW_TO_OPT_OUT: LazyLock<Regex> = LazyLock::new(|| {
    let quote = r#"["'\x{201c}\x{2018}\x{ab}\x{201e}]?"#;
    let english = "reply|text|send|respond";
    let others = "responde|responda|contesta|conteste|escribe|escriba|env[ií]a|env[ií]e|escreva|rispondi|risponda|invia|scrivi|antworte|antworten sie|sende|senden sie|mit|répondez|réponds|envoyez|envoie|antwoord|stuur|надішліть|напишіть|відповідайте|ответьте|отправьте|напишите|أرسل|اكتب";
    Regex::new(&format!(r"\b(?:(?i:{english}){JS_SPACE}+(?i:with{JS_SPACE}+)?{quote}(?i:stop)|(?i:{others}){JS_SPACE}+(?:(?i:con|com|mit|par|avec|met){JS_SPACE}+)?{quote}STOP)\b")).expect("opt-out wording")
});

async fn business_name(ctx: &Ctx) -> Result<String, Error> {
    let Here { db, place, .. } = here(ctx)?;
    if let Some(found) = sending_business_of(ctx, &place).await? {
        return Ok(s(&found, "name").unwrap_or_default().to_owned());
    }
    let rows = db.query("SELECT name FROM sub_accounts WHERE account_id = $1 AND id = $2", &[Param::from(place.account_id.as_str()), Param::from(place.sub_account_id.as_str())]).await?;
    Ok(rows.first().and_then(|r| r.str("name")).unwrap_or_else(|| "this business".to_owned()))
}

const CODE_MS: f64 = 10.0 * 60_000.0;
const NEW_CODE_MS: f64 = 60_000.0;

pub fn verified(d: &JsonObject) -> bool {
    let to = d.get("forwardTextsTo");
    to != Some(&Value::Null) && d.get("verifiedMobile") == to
}

fn user_out(d: &JsonObject) -> Value {
    json!({ "userId": field(d, "userId"), "forwardCalls": field(d, "forwardCalls"), "forwardTextsTo": field(d, "forwardTextsTo"), "forwardTextsVerified": verified(d) })
}

pub async fn mobile_free(db: &Db, where_: &Where, user_id: &str, mobile: &str, path: &str) -> Result<(), Error> {
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('phone.forwarding-mobile:' || $1 || ':' || $2, 0))", &[Param::from(where_.sub_account_id.clone()), Param::from(mobile)]).await?;
    let taken = list(db, where_, "user-settings", false).await?.iter().any(|s| d(&s.data, "userId") != Some(user_id) && d(&s.data, "forwardTextsTo") == Some(mobile) && verified(&s.data));
    if taken {
        return Err(invalid(path, format!("Another User here already gets texts forwarded to {mobile}, so it cannot get yours too.")).into());
    }
    Ok(())
}

fn calls_of(d: &JsonObject) -> i64 {
    match d.get("calls").and_then(Value::as_i64) {
        Some(calls) => calls,
        None => i64::from(d.get("ref").and_then(Value::as_str) != Some("")),
    }
}

fn after_call(d: &JsonObject, reference: &str, flow: &str) -> JsonObject {
    let mut out = JsonObject::new();
    out.insert("number".into(), field(d, "number"));
    out.insert("status".into(), json!("pending"));
    out.insert("ref".into(), json!(reference));
    out.insert("calls".into(), json!(calls_of(d) + 1));
    if flow == "keypad" {
        out.insert("flow".into(), json!("keypad"));
        out.insert("reason".into(), Value::Null);
    }
    out
}

const KEYPAD_CODE: &str = "phone.keypad-code";

const NOT_CONFIRMED: &str = "The carrier's answer to this verification call never reached us, so the number is not called again. Start again with verified-numbers.create for a new call.";

fn hash(salt: &str, code: &str) -> String {
    Sha256::digest(format!("{salt}:{}", trim(code)).as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

const TRIES: i64 = 3;
const NO_TRIES_LEFT: &str = "No tries are left for this code. Start again with verified-numbers.create for a new call and code.";
const VERIFY_CODES: &str = "verified-numbers.code";

fn verify_codes() -> AttemptLimit {
    define_attempt_limit(VERIFY_CODES, "place", AttemptRule { slow_after: None, pause_after: TRIES, pause_ms: 30 * 86_400_000, quiet_ms: 30 * 86_400_000 }, "refuse", "reset", NO_TRIES_LEFT)
}

async fn wrong_so_far(db: &Db, where_: &Where, id: &str, reference: &str) -> Result<i64, Error> {
    let rows = db
        .query(
            "SELECT wrong FROM phone.verification_attempts WHERE sub_account_id = $1 AND account_id = $2 AND verification_id = $3 AND ref = $4",
            &[Param::from(where_.sub_account_id.clone()), Param::from(where_.account_id.as_str()), Param::from(id), Param::from(reference)],
        )
        .await?;
    Ok(rows.first().and_then(|r| r.i64("wrong")).unwrap_or(0))
}

async fn keep_code(db: &Db, where_: &Where, id: &str, reference: &str, code: &str) -> Result<(), Error> {
    let mut bytes = [0u8; 16];
    rand::fill(&mut bytes[..]);
    let salt: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    db.query(
        "INSERT INTO phone.verification_attempts (sub_account_id, account_id, verification_id, ref, wrong, salt, code_hash) VALUES ($1, $2, $3, $4, 0, $5, $6)
       ON CONFLICT (sub_account_id, account_id, verification_id, ref) DO UPDATE SET wrong = 0, salt = EXCLUDED.salt, code_hash = EXCLUDED.code_hash, updated_at = now()",
        &[
            Param::from(where_.sub_account_id.clone()),
            Param::from(where_.account_id.as_str()),
            Param::from(id),
            Param::from(reference),
            Param::from(salt.as_str()),
            Param::from(hash(&salt, code)),
        ],
    )
    .await?;
    Ok(())
}

async fn code_matches(db: &Db, where_: &Where, id: &str, reference: &str, code: &str) -> Result<bool, Error> {
    let rows = db
        .query(
            "SELECT salt, code_hash FROM phone.verification_attempts WHERE sub_account_id = $1 AND account_id = $2 AND verification_id = $3 AND ref = $4",
            &[Param::from(where_.sub_account_id.clone()), Param::from(where_.account_id.as_str()), Param::from(id), Param::from(reference)],
        )
        .await?;
    let Some(kept) = rows.first() else { return Ok(false) };
    let (Some(salt), Some(expected)) = (kept.str("salt").filter(|v| !v.is_empty()), kept.str("code_hash").filter(|v| !v.is_empty())) else { return Ok(false) };
    let given = hash(&salt, code);
    Ok(given.len() == expected.len() && given.bytes().zip(expected.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0)
}

fn show_tries(ctx: &Ctx, where_: &Where, id: &str, reference: &str, tried: i64) {
    let where_ = where_.clone();
    let id = id.to_owned();
    let reference = reference.to_owned();
    ctx.keep(Box::new(move |db: Db| {
        Box::pin(async move {
            db.query(
                "INSERT INTO phone.verification_attempts (sub_account_id, account_id, verification_id, ref, wrong) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (sub_account_id, account_id, verification_id, ref) DO UPDATE SET wrong = greatest(phone.verification_attempts.wrong, EXCLUDED.wrong), updated_at = now()",
                &[Param::from(where_.sub_account_id.clone()), Param::from(where_.account_id.as_str()), Param::from(id.as_str()), Param::from(reference.as_str()), Param::from(tried)],
            )
            .await?;
            Ok(())
        })
    }));
}

#[allow(clippy::too_many_arguments)]
async fn try_code(ctx: &Ctx, db: &Db, where_: &Where, id: &str, reference: &str, code: &str, path: &str, again: &str) -> Result<(), Error> {
    let key = format!("{id}:{reference}");
    let counted = match ctx.services.count_attempt(VERIFY_CODES, &key).await {
        Ok(counted) => counted,
        Err(error) if error.as_tool().is_some_and(|e| e.code == ErrorCode::QuotaExceeded) => return Err(invalid(path, format!("No tries are left for this code. {again}")).into()),
        Err(error) => return Err(error),
    };
    let tried = match Counted::from_value(&counted) {
        Some(Counted::N(n)) => n,
        _ => TRIES,
    };
    if !code_matches(db, where_, id, reference, code).await? {
        show_tries(ctx, where_, id, reference, tried);
        let left = TRIES - tried;
        let message = if left > 0 { format!("That code is wrong; {left} {} left.", if left == 1 { "try is" } else { "tries are" }) } else { format!("That code is wrong, and no tries are left. {again}") };
        return Err(invalid(path, message).into());
    }
    ctx.services.passed_attempt(VERIFY_CODES, &key).await
}

fn kept(ctx: &Ctx, value: Value) -> Result<Value, Error> {
    ctx.activity.keep();
    Ok(value)
}

fn sorted_unique(value: Option<&Value>) -> Vec<String> {
    let set: BTreeSet<String> = value.and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    set.into_iter().collect()
}

async fn settings_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let current = settings_of(db, &where_).await?;
    let mut next = current.clone();
    for (k, v) in object(input.clone()) {
        if k != "recordingRetentionDays" {
            next.insert(k, v);
        }
    }
    if input.get("highRiskCountries").is_some() {
        next.insert("highRiskCountries".into(), json!(sorted_unique(input.get("highRiskCountries"))));
    }
    if truthy(&field(&next, "localPresence")) && !truthy(&field(&current, "localPresence")) {
        let voice = numbers_of(db, &where_, None)
            .await?
            .into_iter()
            .filter(|n| n.str("status") == Some("active") && n.data.get("abilities").and_then(Value::as_array).is_some_and(|a| a.iter().any(|v| v.as_str() == Some("voice"))))
            .count();
        if voice < 2 {
            return Err(invalid("localPresence", format!("Local presence picks between numbers, so it needs at least two voice numbers; this Sub-account has {voice}.")).into());
        }
    }
    let stored = by_key(db, &where_, "settings", "settings", true).await?;
    if same(&Value::Object(next.clone()), &Value::Object(current)) {
        return kept(&ctx, Value::Object(next));
    }
    match stored {
        Some(stored) => {
            save(&ctx, db, &stored, &next, SaveOptions::default()).await?;
        }
        None => {
            insert(&ctx, db, &where_, "settings", &next, InsertOptions { key: Some("settings".into()), ..InsertOptions::default() }).await?;
        }
    }
    Ok(Value::Object(next))
}

async fn call_countries_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let current = settings_of(db, &where_).await?;
    let countries = sorted_unique(input.get("countries"));
    if same(&json!(countries), &field(&current, "callCountries")) {
        return kept(&ctx, json!({ "callCountries": countries, "warning": null }));
    }
    let had: Vec<String> = current.get("callCountries").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let added: Vec<String> = countries.iter().filter(|c| !had.contains(c)).cloned().collect();
    if deps.carrier.offers("callCountries") {
        let carrier = deps.carrier.clone();
        let asked = countries.clone();
        let done = from_carrier_account(
            &ctx,
            &deps,
            move |account| async move {
                let answer = match carrier.call_countries(&account, &asked).await {
                    Some(answer) => answer?,
                    None => Done::Ok(Nothing {}),
                };
                serde_json::to_value(answer).map_err(|e| Error::other(e.to_string()))
            },
            None,
        )
        .await?;
        if done.get("ok") != Some(&Value::Bool(true)) {
            return Err(invalid("countries", format!("The carrier did not change the countries: {}", s(&done, "reason").unwrap_or("undefined"))).into());
        }
    }
    let after = here(&ctx)?.db;
    let stored = by_key(after, &where_, "settings", "settings", true).await?;
    let mut next = settings_of(after, &where_).await?;
    next.insert("callCountries".into(), json!(countries));
    match stored {
        Some(stored) => {
            save(&ctx, after, &stored, &next, SaveOptions::default()).await?;
        }
        None => {
            insert(&ctx, after, &where_, "settings", &next, InsertOptions { key: Some("settings".into()), ..InsertOptions::default() }).await?;
        }
    }
    let names = added.iter().map(|c| region_name_or_code(c).ok_or_else(|| Error::other("invalid_argument"))).collect::<Result<Vec<_>, _>>()?;
    let warning = if added.is_empty() {
        Value::Null
    } else {
        json!(format!(
            "Calls to {} are now on. International calls are where toll fraud happens: someone who gets into an account can run up large bills calling premium numbers there. Keep the Wallet's spending caps on, and switch a country off when it is no longer needed.",
            names.join(", ")
        ))
    };
    Ok(json!({ "callCountries": countries, "warning": warning }))
}

fn user_settings_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let texting = input.get("forwardTextsCode").is_none() && (input.get("forwardTextsTo").is_some_and(Value::is_string) || input.get("forwardTextsNewCode") == Some(&Value::Bool(true)));
    let amount = if texting { guided_at(guide_with(price).as_ref(), &text_item(s(input, "forwardTextsTo"), TEXT_ITEM), 1.0).unwrap_or(0) } else { 0 };
    CostEstimate { amount_micros: amount, currency: USD.into(), description: "One text with the code to the mobile".into() }
}

async fn user_settings(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, place, where_ } = here(&ctx)?;
    let me = user_of(&ctx);
    let Some(user_id) = s(&input, "userId").map(str::to_owned).or_else(|| me.clone()) else {
        return Err(invalid("userId", "Say whose settings these are.").into());
    };
    if Some(&user_id) != me.as_ref() {
        require_right(&ctx, &place, SETTINGS.module, SETTINGS.action, "changing another User's phone settings").await?;
    }
    if me.is_none() || Some(&user_id) != me.as_ref() {
        require_staff(db, &place, &user_id, "userId").await?;
    }
    let new_code = input.get("forwardTextsNewCode") == Some(&Value::Bool(true));
    let code_given = s(&input, "forwardTextsCode");
    if code_given.is_some() && (input.get("forwardTextsTo").is_some() || new_code) {
        return Err(invalid("forwardTextsCode", "Enter the code on its own, once the mobile is saved.").into());
    }
    let found = by_key(db, &where_, "user-settings", &user_id, true).await?;
    let current: JsonObject = match &found {
        Some(found) => found.data.clone(),
        None => object(json!({ "userId": user_id, "forwardCalls": null, "forwardTextsTo": null })),
    };
    let mut next = current.clone();
    if let Some(to) = input.get("forwardTextsTo") {
        let value = match to.as_str() {
            None => Value::Null,
            Some(to) => json!(number_at(db, &place, "forwardTextsTo", to).await?),
        };
        next.insert("forwardTextsTo".into(), value);
    }
    if next.get("forwardTextsTo") != current.get("forwardTextsTo") {
        next.insert("verifiedMobile".into(), Value::Null);
        next.insert("forwardTextsCode".into(), Value::Null);
        next.insert("forwardTextsCodeAt".into(), Value::Null);
    }
    if let Some(forward) = input.get("forwardCalls") {
        if forward.is_null() {
            next.insert("forwardCalls".into(), Value::Null);
        } else {
            let mut merged = match current.get("forwardCalls") {
                Some(Value::Object(had)) => had.clone(),
                Some(other) if !other.is_null() => JsonObject::new(),
                _ => object(json!({ "when": "unanswered" })),
            };
            for (k, v) in object(forward.clone()) {
                merged.insert(k, v);
            }
            let Some(to) = merged.get("to") else { return Err(invalid("forwardCalls.to", "Say where calls forward to.").into()) };
            let to = to.as_str().unwrap_or_default().to_owned();
            let when = match merged.get("when") {
                Some(when) if !when.is_null() => when.clone(),
                _ => json!("unanswered"),
            };
            let to = number_at(db, &place, "forwardCalls.to", &to).await?;
            if by_key(db, &where_, NUMBER, &to, false).await?.is_some() {
                return Err(invalid("forwardCalls.to", format!("{to} is one of your own numbers. Forward calls to an outside phone.")).into());
            }
            next.insert("forwardCalls".into(), json!({ "to": to, "when": when }));
        }
    }
    let mobile = d(&next, "forwardTextsTo").map(str::to_owned);
    let now = ctx.now();
    let age = match d(&next, "forwardTextsCodeAt").filter(|v| !v.is_empty()) {
        Some(at) => date_parse(at).map_or(f64::NAN, |at| (now - at) as f64),
        None => f64::INFINITY,
    };
    if let Some(code) = code_given
        && !verified(&current)
    {
        let reference = d(&current, "forwardTextsCode").filter(|v| !v.is_empty()).map(str::to_owned);
        let (Some(mobile), Some(found), Some(reference)) = (mobile.as_deref(), found.as_ref(), reference) else {
            return Err(invalid("forwardTextsCode", "No code was texted for a forwarding mobile. Save the mobile to get one.").into());
        };
        if !(age <= CODE_MS) {
            return Err(invalid("forwardTextsCode", "That code ran out after 10 minutes. Ask for a new code (forwardTextsNewCode).").into());
        }
        mobile_free(db, &where_, &user_id, mobile, "forwardTextsCode").await?;
        try_code(&ctx, db, &where_, &found.id, &reference, code, "forwardTextsCode", "Ask for a new code (forwardTextsNewCode).").await?;
        next.insert("verifiedMobile".into(), json!(mobile));
    }
    if new_code && (mobile.is_none() || verified(&next)) {
        return Err(invalid("forwardTextsNewCode", "There is no forwarding mobile waiting for its code.").into());
    }
    if new_code && age < NEW_CODE_MS {
        return Err(invalid("forwardTextsNewCode", "A code was texted less than a minute ago. Wait a minute, then ask again.").into());
    }
    let texting = mobile.is_some() && !verified(&next) && (new_code || (input.get("forwardTextsTo").is_some() && !(age <= CODE_MS)));
    if texting && let Some(mobile) = mobile.as_deref() {
        mobile_free(db, &where_, &user_id, mobile, "forwardTextsTo").await?;
        hold_outside_send_limit(&ctx, &[mobile.to_owned()], None).await?;
        let consent = call_tool(&ctx, "consent.check", json!({ "destination": { "phone": mobile }, "channel": "sms", "purpose": "informational:verification" }), None).await?;
        let decision = match &consent {
            CallResult::Ok { data, .. } => Some(data.clone()),
            CallResult::Err(_) => None,
        };
        if decision.as_ref().and_then(|d| d.get("allowed")) != Some(&Value::Bool(true)) {
            let message = decision.as_ref().and_then(|d| s(d, "message")).filter(|m| !m.is_empty()).unwrap_or("the consent check could not run.").to_owned();
            return Err(invalid("forwardTextsTo", format!("No code can be texted to {mobile}: {message}")).into());
        }
        next.insert("forwardTextsCode".into(), json!(new_id()));
        next.insert("forwardTextsCodeAt".into(), json!(iso_ms(now)));
    }
    if same(&Value::Object(next.clone()), &Value::Object(current.clone())) {
        return kept(&ctx, user_out(&next));
    }
    let saved = match &found {
        Some(found) => save(&ctx, db, found, &next, SaveOptions::default()).await?,
        None => insert(&ctx, db, &where_, "user-settings", &next, InsertOptions { key: Some(user_id.clone()), ..InsertOptions::default() }).await?,
    };
    if texting
        && let Some(mobile) = mobile.as_deref()
        && let Some(reference) = d(&next, "forwardTextsCode").filter(|v| !v.is_empty())
    {
        let code = format!("{:06}", rand::random_range(0..1_000_000u32));
        keep_code(db, &where_, &saved.id, reference, &code).await?;
        let texts: Vec<Obj> = numbers_of(db, &where_, None)
            .await?
            .into_iter()
            .filter(|n| n.str("status") == Some("active") && n.data.get("abilities").and_then(Value::as_array).is_some_and(|a| a.iter().any(|v| v.as_str() == Some("sms"))))
            .collect();
        let Some(from) = texts.iter().find(|n| truthy(&field(&n.data, "default"))).or_else(|| texts.first()) else {
            return Err(invalid("forwardTextsTo", "This Sub-account has no number that texts, so no code can be texted to the mobile.").into());
        };
        let body = format!("{CODE_MASK} is your code to get {}'s texts on this phone. Enter it in your phone settings. If you did not ask for it, ignore this text.", business_name(&ctx).await?);
        let mut data = JsonObject::new();
        data.insert("userId".into(), json!(user_id));
        data.insert("to".into(), json!(mobile));
        data.insert("contactId".into(), Value::Null);
        data.insert("body".into(), json!(body));
        let sent = text_mobile(&ctx, db, &where_, from, data, None, Some(code)).await?;
        if sent.str("status") == Some("blocked") {
            let detail = d(&sent.data, "detail").unwrap_or("the send check stopped it.").to_owned();
            return Err(invalid("forwardTextsTo", format!("No code can be texted to {mobile}: {detail}")).into());
        }
    }
    Ok(user_out(&saved.data))
}

fn greeting_out(owner: &Value, data: &JsonObject) -> Value {
    json!({ "owner": owner, "kind": field(data, "kind"), "text": field(data, "text"), "contentType": field(data, "contentType") })
}

async fn greeting(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    let (owner_kind, owner_id) = match s(&input, "numberId") {
        Some(number_id) => ("number", number_of(db, &where_, number_id, false, false).await?.id),
        None => match user_of(&ctx) {
            Some(me) => ("user", me),
            None => return Err(invalid("numberId", "Say which number the greeting is for.").into()),
        },
    };
    let owner = json!({ "kind": owner_kind, "id": owner_id });
    let key = format!("{owner_kind}:{owner_id}");
    let found = by_key(db, &where_, "greeting", &key, true).await?;
    let audio = input.get("audio");
    if audio.is_none() && input.get("text").is_some_and(Value::is_null) {
        let none = greeting_out(&owner, &JsonObject::new());
        let Some(found) = found else { return kept(&ctx, none) };
        save(&ctx, db, &found, &found.data, SaveOptions { deleted_at: Some(Some(now_iso(&deps))), ..SaveOptions::default() }).await?;
        return Ok(none);
    }
    if let Some(audio) = audio
        && playable_type(&node_base64(s(audio, "contentBase64").unwrap_or(""))).is_none()
    {
        return Err(invalid("audio.contentType", "A greeting recording must be MP3 or WAV.").into());
    }
    let text = s(&input, "text");
    if audio.is_none() && text.is_none_or(|t| trim(t).is_empty()) {
        return Err(invalid("text", "Give the greeting as text or as a recording.").into());
    }
    let mut data = JsonObject::new();
    data.insert("owner".into(), owner.clone());
    match audio {
        Some(audio) => {
            data.insert("kind".into(), json!("recording"));
            data.insert("text".into(), json!(text));
            data.insert("contentType".into(), field(&object(audio.clone()), "contentType"));
            data.insert("fileName".into(), field(&object(audio.clone()), "fileName"));
            data.insert("contentBase64".into(), field(&object(audio.clone()), "contentBase64"));
        }
        None => {
            data.insert("kind".into(), json!("text"));
            data.insert("text".into(), json!(text));
            data.insert("contentType".into(), Value::Null);
            data.insert("fileName".into(), Value::Null);
            data.insert("contentBase64".into(), Value::Null);
        }
    }
    let out = greeting_out(&owner, &data);
    let files = deps.file_put();
    if let Some(found) = &found {
        let had = found.data.get("fileId").filter(|v| !v.is_null());
        let mut was = found.data.clone();
        was.insert("fileId".into(), Value::Null);
        let mut now = data.clone();
        now.insert("fileId".into(), Value::Null);
        if same(&Value::Object(was), &Value::Object(now)) && (d(&data, "kind") == Some("text") || had.is_some() || files.is_none()) {
            return kept(&ctx, out);
        }
    }
    let file_id = match (audio, files) {
        (Some(audio), Some(files)) => {
            let principal = &ctx.tenant.principal;
            let bytes = node_base64(s(audio, "contentBase64").unwrap_or(""));
            let mp3 = playable_type(&bytes) == Some("audio/mpeg");
            let stored = add_owned_file(
                db,
                &place,
                files.as_ref(),
                OwnedFile {
                    owner_kind: GREETING_FILE,
                    owner_id: &owner_id,
                    name: if mp3 { "greeting.mp3" } else { "greeting.wav" },
                    content_type: if mp3 { "audio/mpeg" } else { "audio/wav" },
                    content: &bytes,
                    created_by: CreatedBy { kind: principal.kind.as_str().to_owned(), id: principal.id.clone() },
                },
            )
            .await?;
            json!(stored.id)
        }
        _ => Value::Null,
    };
    data.insert("fileId".into(), file_id);
    match &found {
        Some(found) => {
            save(&ctx, db, found, &data, SaveOptions::default()).await?;
        }
        None => {
            insert(&ctx, db, &where_, "greeting", &data, InsertOptions { key: Some(key), ..InsertOptions::default() }).await?;
        }
    }
    Ok(out)
}

async fn drop_recording(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    let id = new_id();
    let mut data = JsonObject::new();
    data.insert("name".into(), field(&object(input.clone()), "name"));
    data.insert("script".into(), field(&object(input.clone()), "script"));
    data.insert("hasAudio".into(), json!(input.get("audio").is_some()));
    if let Some(audio) = input.get("audio") {
        let bytes = node_base64(s(audio, "contentBase64").unwrap_or(""));
        if bytes.is_empty() {
            return Err(invalid("audio.contentBase64", "This recording is empty.").into());
        }
        let Some(content_type) = playable_type(&bytes) else {
            return Err(invalid("audio.contentType", "A voicemail drop recording must be MP3 or WAV.").into());
        };
        if let Some(files) = deps.file_put() {
            let mp3 = content_type == "audio/mpeg";
            let principal = &ctx.tenant.principal;
            let stored = add_owned_file(
                db,
                &place,
                files.as_ref(),
                OwnedFile {
                    owner_kind: DROP_FILE,
                    owner_id: &id,
                    name: if mp3 { "voicemail-drop.mp3" } else { "voicemail-drop.wav" },
                    content_type,
                    content: &bytes,
                    created_by: CreatedBy { kind: principal.kind.as_str().to_owned(), id: principal.id.clone() },
                },
            )
            .await?;
            data.insert("fileId".into(), json!(stored.id));
        }
    }
    let made = insert(&ctx, db, &where_, "drop-recording", &data, InsertOptions { id: Some(id), ..InsertOptions::default() }).await?;
    Ok(json!({ "id": made.id, "name": field(&made.data, "name"), "script": field(&made.data, "script") }))
}

async fn drop_recordings(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let page = newest_page(db, &where_, "drop-recording", &input, None).await?;
    Ok(json!({
        "recordings": page.items.iter().map(|r| json!({ "id": r.id, "name": field(&r.data, "name"), "script": field(&r.data, "script") })).collect::<Vec<_>>(),
        "cursor": page.cursor,
    }))
}

fn drop_out(made: &Obj) -> Value {
    json!({
        "id": made.id,
        "contactId": field(&made.data, "contactId"),
        "recordingId": field(&made.data, "recordingId"),
        "status": field(&made.data, "status"),
        "statusDetail": field(&made.data, "statusDetail"),
        "blockedReason": field(&made.data, "blockedReason"),
        "messageId": field(&made.data, "messageId"),
        "awaitingReport": made.str("status") == Some("queued") && !field(&made.data, "carrierRef").is_null(),
    })
}

struct Hold {
    key: &'static str,
    item: String,
    id: String,
}

fn release_holds(ctx: &Ctx, holds: &[Hold], made: &Obj) -> Result<Value, Error> {
    for hold in holds {
        let mut usage = JsonObject::new();
        usage.insert("item".into(), json!(hold.item));
        usage.insert("quantity".into(), json!(0));
        usage.insert("reservationId".into(), json!(hold.id));
        charge(ctx, &format!("drop:{}{}", made.id, hold.key), usage, None)?;
    }
    Ok(drop_out(made))
}

fn with(base: &JsonObject, more: Value) -> JsonObject {
    let mut out = base.clone();
    for (k, v) in object(more) {
        out.insert(k, v);
    }
    out
}

fn drop_estimate(_input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let guide = guide_with(price);
    let amount = block_guide_with(guide.as_ref(), "voice.out") + quote_with(guide.as_ref(), DETECTION, 1.0, 0.0);
    CostEstimate { amount_micros: amount as i64, currency: USD.into(), description: "One voicemail drop: its first minutes, as a call out, and answering machine detection".into() }
}

async fn drop_file(deps: &Deps, db: &Db, place: &Place, recording: &Obj) -> Result<Option<String>, Error> {
    let (Some(id), Some(files), Some(links)) = (recording.str("fileId"), deps.files(), deps.links()) else { return Ok(None) };
    let rows = db
        .query(
            "SELECT storage_key FROM owned_files WHERE account_id = $1 AND sub_account_id = $2 AND id = $3 AND deleted_at IS NULL",
            madops_base::params![place.account_id.as_str(), place.sub_account_id.as_str(), id],
        )
        .await?;
    let Some(key) = rows.first().and_then(|row| row.str("storage_key")) else { return Ok(None) };
    let at = FilePlace { account_id: place.account_id.clone(), sub_account_id: place.sub_account_id.clone() };
    if !matches!(files.size(&at, &key).await, Ok(Some(_))) {
        return Ok(None);
    }
    Ok(Some(links.public_url(&at, id).await?))
}

async fn drop_send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    let mut holds: Vec<Hold> = Vec::new();
    let contact = contact_of(&ctx, s(&input, "contactId").unwrap_or("")).await?;
    let contact_id = s(&contact, "id").unwrap_or("").to_owned();
    let Some(recording) = load(db, &where_, "drop-recording", s(&input, "recordingId").unwrap_or(""), LoadOptions::default()).await? else { return Err(not_found().into()) };
    let number = match s(&input, "channelAccountId") {
        Some(id) => Some(calling_number(db, &where_, id, &deps, "channelAccountId").await?),
        None => {
            let now = deps.now();
            let all = numbers_of(db, &where_, None).await?;
            all.iter().find(|n| truthy(&field(&n.data, "default")) && can_call(&n.data, now)).or_else(|| all.iter().find(|n| can_call(&n.data, now))).cloned()
        }
    };
    let Some(number) = number else {
        let base0 = object(json!({ "contactId": contact_id, "recordingId": recording.id, "messageId": null, "at": now_iso(&deps), "blockedReason": null, "carrierRef": null }));
        let data = with(&base0, json!({ "channelAccountId": null, "status": "failed", "statusDetail": "This Sub-account has no number that can place calls. Buy a voice number." }));
        let made = insert(&ctx, db, &where_, "drop", &data, InsertOptions::default()).await?;
        event(&ctx, "phone.drop.failed", json!({ "dropId": made.id, "reason": "no-number", "fix": "Buy a voice number." }), Some(&made.id));
        return release_holds(&ctx, &holds, &made);
    };
    let from_number = number.str("number").unwrap_or("").to_owned();
    let base = object(json!({ "contactId": contact_id, "recordingId": recording.id, "channelAccountId": number.id, "messageId": null, "at": now_iso(&deps) }));
    let at = d(&base, "at").unwrap_or("").to_owned();
    let Some(to) = phone_to_reach(&ctx, &contact_id).await?.filter(|to| !to.is_empty()) else {
        let data = with(&base, json!({ "status": "failed", "statusDetail": "This Contact has no phone number.", "blockedReason": null, "carrierRef": null }));
        let made = insert(&ctx, db, &where_, "drop", &data, InsertOptions::default()).await?;
        return release_holds(&ctx, &holds, &made);
    };
    hold_outside_send_limit(&ctx, &[to.clone()], None).await?;
    let item = call_out_item(&deps, &to, Some(&from_number));
    let own = on_own_carrier(&number.data);
    let minutes = if own || item == UNPRICED_CALL {
        None
    } else {
        ctx.services.reserve(ReserveRequest { item: item.clone(), units: PRICE_CALL_BLOCK_MINUTES as f64, sub_account_id: None, hold_days: None }).await?
    };
    if let Some(HeldReservation::Reserved { id, .. }) = &minutes {
        holds.push(Hold { key: "", item: item.clone(), id: id.clone() });
    }
    let minutes_refused = matches!(minutes, Some(HeldReservation::Refused { .. }));
    let detection = if own || item == UNPRICED_CALL || minutes_refused {
        None
    } else {
        ctx.services.reserve(ReserveRequest { item: DETECTION.into(), units: 1.0, sub_account_id: None, hold_days: None }).await?
    };
    if let Some(HeldReservation::Reserved { id, .. }) = &detection {
        holds.push(Hold { key: ":amd", item: DETECTION.into(), id: id.clone() });
    }
    let held = if minutes_refused { minutes } else { detection };
    let refused = match &held {
        Some(HeldReservation::Refused { reason, .. }) => Some(reason.clone()),
        _ => None,
    };
    if (!own && item == UNPRICED_CALL) || refused.as_deref() == Some(UNPRICED) {
        let data = with(&base, json!({ "status": "blocked", "statusDetail": "Not left: drops to this phone have no price here yet, so none is left there.", "blockedReason": "unpriced", "carrierRef": null }));
        let made = insert(&ctx, db, &where_, "drop", &data, InsertOptions::default()).await?;
        event(&ctx, "phone.drop.blocked", json!({ "dropId": made.id, "contactId": contact_id, "reason": "unpriced" }), Some(&made.id));
        return release_holds(&ctx, &holds, &made);
    }
    if let Some(reason) = &refused {
        let blocked = wallet_stop(reason);
        let data = with(&base, json!({ "status": "blocked", "statusDetail": wallet_not_sent(reason, None), "blockedReason": blocked, "carrierRef": null }));
        let made = insert(&ctx, db, &where_, "drop", &data, InsertOptions::default()).await?;
        event(&ctx, "phone.drop.blocked", json!({ "dropId": made.id, "contactId": contact_id, "reason": blocked }), Some(&made.id));
        return release_holds(&ctx, &holds, &made);
    }
    let decision = consent_for(&ctx, Some(&contact_id), &to, s(&input, "purpose").unwrap_or("marketing")).await?;
    if !decision.allowed {
        let detail = if decision.message.is_empty() { "The consent check did not allow this drop.".to_owned() } else { decision.message.clone() };
        let data = with(&base, json!({ "status": "blocked", "statusDetail": detail, "blockedReason": decision.refusal.clone().unwrap_or_else(|| "consent-unavailable".to_owned()), "carrierRef": null }));
        let made = insert(&ctx, db, &where_, "drop", &data, InsertOptions::default()).await?;
        event(&ctx, "phone.drop.blocked", json!({ "dropId": made.id, "contactId": contact_id, "reason": field(&made.data, "blockedReason") }), Some(&made.id));
        return release_holds(&ctx, &holds, &made);
    }
    let key = retry_key(&ctx);
    let earlier = match &key {
        Some(key) => by_key(db, &where_, "drop", key, true).await?,
        None => None,
    };
    let outside = outside_calling_hours(&contact, ctx.now()).map_err(|e| Error::other(e.to_string()))?;
    if let Some(outside) = outside.filter(|_| earlier.is_none()) {
        let data = with(&base, json!({ "status": "blocked", "statusDetail": outside.words("Voicemail drops go"), "blockedReason": "outside-hours", "carrierRef": null }));
        let made = insert(&ctx, db, &where_, "drop", &data, InsertOptions::default()).await?;
        event(&ctx, "phone.drop.blocked", json!({ "dropId": made.id, "contactId": contact_id, "reason": "outside-hours" }), Some(&made.id));
        return release_holds(&ctx, &holds, &made);
    }
    let id = earlier.as_ref().map(|e| e.id.clone()).unwrap_or_else(new_id);
    let placed_by = user_of(&ctx);
    let pending = with(&base, json!({ "messageId": null, "status": "queued", "statusDetail": null, "blockedReason": null, "carrierRef": null, "from": from_number, "to": to, "placedBy": placed_by, "reservationId": null }));
    if earlier.is_none() {
        insert(&ctx, db, &where_, "drop", &pending, InsertOptions { id: Some(id.clone()), key: key.clone(), taken: None, no_log: true }).await?;
    }
    let sent = if earlier.is_some() {
        None
    } else {
        let carrier = deps.carrier.clone();
        let play = drop_file(&deps, db, &place, &recording).await?;
        let ask = DropRequest { from: from_number.clone(), to: to.clone(), script: d(&recording.data, "script").unwrap_or("").to_owned(), play, ask: ask_of(&ctx) };
        Some(match outside_carrier(&ctx, move || async move { carrier.drop_message(&ask).await }).await {
            Ok(answer) => serde_json::to_value(answer).map_err(|e| Error::other(e.to_string()))?,
            Err(error) => unanswered(&error),
        })
    };
    let after = here(&ctx)?.db;
    let Some(kept_drop) = load(after, &where_, "drop", &id, LoadOptions { lock: true, trash: false }).await? else {
        return Err(Error::other("a kept drop went missing while the carrier was asked"));
    };
    let ok = sent.as_ref().is_some_and(|sent| sent.get("ok") == Some(&Value::Bool(true)));
    let unknown = match &sent {
        None => true,
        Some(sent) => !ok && sent.get("unknown").is_some(),
    };
    if unknown {
        let status_detail = "The carrier did not answer, so whether it was left is not known; it is not sent again.";
        let message_id = drop_in_conversation(
            &ctx,
            &DropEntry { id: &id, contact_id: &contact_id, channel_account_id: Some(&number.id), from: &from_number, to: &to, at: &at, status: "queued", status_detail: Some(status_detail), placed_by: placed_by.as_deref() },
        )
        .await?;
        let data = with(&pending, json!({ "messageId": message_id, "statusDetail": status_detail }));
        let made = save(&ctx, after, &kept_drop, &data, SaveOptions { made: true, ..SaveOptions::default() }).await?;
        event(&ctx, "phone.drop.sent", json!({ "dropId": made.id, "contactId": contact_id, "status": field(&made.data, "status") }), Some(&made.id));
        return release_holds(&ctx, &holds, &made);
    }
    let sent = sent.unwrap_or(Value::Null);
    let status = if ok { "queued" } else { "failed" };
    let status_detail = if ok { "Waiting for the carrier to confirm delivery.".to_owned() } else { format!("The carrier could not leave it: {}", s(&sent, "reason").unwrap_or("undefined")) };
    let message_id = drop_in_conversation(
        &ctx,
        &DropEntry { id: &id, contact_id: &contact_id, channel_account_id: Some(&number.id), from: &from_number, to: &to, at: &at, status, status_detail: Some(&status_detail), placed_by: placed_by.as_deref() },
    )
    .await?;
    let held_as = |key: &str| if ok { holds.iter().find(|h| h.key == key).map(|h| json!(h.id)).unwrap_or(Value::Null) } else { Value::Null };
    let mut data = with(
        &pending,
        json!({
            "messageId": message_id,
            "status": status,
            "statusDetail": status_detail,
            "carrierRef": if ok { field(&object(sent.clone()), "ref") } else { Value::Null },
            "reservationId": held_as(""),
            "amdReservationId": held_as(":amd"),
            "item": item,
        }),
    );
    if own {
        data.insert("ownCarrier".into(), json!(true));
    }
    let made = save(&ctx, after, &kept_drop, &data, SaveOptions { made: true, ..SaveOptions::default() }).await?;
    event(&ctx, "phone.drop.sent", json!({ "dropId": made.id, "contactId": contact_id, "status": field(&made.data, "status") }), Some(&made.id));
    if ok { Ok(drop_out(&made)) } else { release_holds(&ctx, &holds, &made) }
}

fn block_out(obj: &Obj, number: &str) -> Value {
    json!({ "id": obj.id, "number": number, "createdAt": obj.created_at })
}

async fn block_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, place, where_ } = here(&ctx)?;
    let number = number_at(db, &place, "number", s(&input, "number").unwrap_or("")).await?;
    if by_key(db, &where_, NUMBER, &number, false).await?.is_some() {
        return Err(invalid("number", format!("{number} is one of this Sub-account's own numbers, and a Sub-account cannot block its own number.")).into());
    }
    if let Some(found) = by_key(db, &where_, "block", &number, false).await? {
        return kept(&ctx, block_out(&found, &number));
    }
    let made = insert(&ctx, db, &where_, "block", &object(json!({ "number": number })), InsertOptions { key: Some(number.clone()), ..InsertOptions::default() }).await?;
    Ok(block_out(&made, &number))
}

async fn block_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let Some(found) = load(db, &where_, "block", s(&input, "id").unwrap_or(""), LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    save(&ctx, db, &found, &found.data, SaveOptions { deleted_at: Some(Some(now_iso(&deps))), ..SaveOptions::default() }).await?;
    Ok(json!({ "id": found.id, "number": field(&found.data, "number"), "createdAt": found.created_at }))
}

async fn shown_price(ctx: &Ctx, item: &str, units: f64, ours: f64) -> Result<Value, Error> {
    let fallback = money_f(ours);
    match ctx.services.shown_prices(&[(item.to_owned(), units)], vec![Some((ours as i64, USD.to_owned()))]).await? {
        None => Ok(fallback),
        Some(shown) => Ok(shown.into_iter().next().flatten().map(|(amount, currency)| json!({ "amountMicros": amount, "currency": currency })).unwrap_or(Value::Null)),
    }
}

fn lookup_estimate(_input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    CostEstimate { amount_micros: quote_with(guide_with(price).as_ref(), LOOKUP_ITEM, 1.0, PRICE_LOOKUP as f64) as i64, currency: USD.into(), description: "One carrier lookup".into() }
}

fn lookup_reserve(_input: &Value) -> Option<ReserveRequest> {
    Some(ReserveRequest { item: LOOKUP_ITEM.into(), units: 1.0, sub_account_id: None, hold_days: None })
}

async fn lookup(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    let contact = contact_of(&ctx, s(&input, "contactId").unwrap_or("")).await?;
    let contact_id = s(&contact, "id").unwrap_or("").to_owned();
    let raw = match input.get("phone").filter(|v| !v.is_null()) {
        Some(phone) => phone.as_str().unwrap_or("").to_owned(),
        None => s(&contact, "phone").unwrap_or("").to_owned(),
    };
    if raw.is_empty() {
        let named = contact_display_name(&contact);
        return Err(invalid("phone", format!("{} has no phone number to look up.", if named.is_empty() { "This Contact" } else { named.as_str() })).into());
    }
    let country = phone_country(db, &place).await?;
    let Some(phone) = e164(&raw, Some(&country)) else { return Err(invalid("phone", format!("{raw} is not a phone number.")).into()) };
    let carrier = deps.carrier.clone();
    let asked = phone.clone();
    let found = outside_carrier(&ctx, move || async move { carrier.lookup(&asked).await }).await?;
    let after = here(&ctx)?.db;
    let cost = priced_for(&deps, &ctx.tenant.account_id, &[(LOOKUP_ITEM.to_owned(), 1.0)]).await.into_iter().next().flatten();
    let line_type = serde_json::to_value(&found.line_type).map_err(|e| Error::other(e.to_string()))?;
    let cost_micros = cost.unwrap_or_else(|| quote(&deps, LOOKUP_ITEM, 1.0, PRICE_LOOKUP as f64));
    let checked_at = now_iso(&deps);
    let mut data = JsonObject::new();
    data.insert("phone".into(), json!(phone));
    data.insert("contactId".into(), json!(contact_id));
    data.insert("lineType".into(), line_type.clone());
    data.insert("carrier".into(), json!(found.carrier));
    data.insert("checkedAt".into(), json!(checked_at));
    data.insert("costMicros".into(), crate::common::js_number_value(cost_micros));
    match by_key(after, &where_, "lookup", &phone, true).await? {
        Some(existing) => {
            save(&ctx, after, &existing, &data, SaveOptions::default()).await?;
        }
        None => {
            insert(&ctx, after, &where_, "lookup", &data, InsertOptions { key: Some(phone.clone()), ..InsertOptions::default() }).await?;
        }
    }
    let mut usage = JsonObject::new();
    usage.insert("quantity".into(), json!(1));
    charge(&ctx, &format!("lookup:{}", ctx.operation_id.as_deref().map_or_else(new_id, |id| operation_token(&ctx.tenant, id))), usage, None)?;
    event(&ctx, "phone.lookup.run", json!({ "contactId": contact_id, "phone": phone, "lineType": line_type }), Some(&contact_id));
    let cost = shown_price(&ctx, LOOKUP_ITEM, 1.0, cost_micros).await?;
    Ok(json!({ "phone": phone, "lineType": line_type, "carrier": found.carrier, "checkedAt": checked_at, "cost": cost }))
}

async fn verified_out(db: &Db, where_: &Where, found: &Obj, code: Option<String>) -> Result<Value, Error> {
    let (id, d) = (found.id.as_str(), &found.data);
    let flow = field(d, "flow");
    let attempts_left = if d.get("status").and_then(Value::as_str) == Some("pending") && flow.as_str() != Some("keypad") {
        (TRIES - wrong_so_far(db, where_, id, d.get("ref").and_then(Value::as_str).unwrap_or("")).await?).max(0)
    } else {
        0
    };
    Ok(json!({
        "id": id,
        "number": field(d, "number"),
        "status": field(d, "status"),
        "attemptsLeft": attempts_left,
        "calls": calls_of(d),
        "version": found.version,
        "flow": if flow.is_null() { json!("spoken") } else { flow },
        "code": code,
        "reason": field(d, "reason"),
    }))
}

async fn verification_retried(ctx: &Ctx, db: &Db, where_: &Where, found: &Obj) -> Result<Value, Error> {
    let asked = answer_kept(found);
    let made = found.str("ref") == Some("");
    settle_ask(db, where_, &found.id, found.str("asking")).await?;
    let Some(asked) = asked else {
        let mut data = found.data.clone();
        data.insert("status".into(), json!("failed"));
        data.insert("calls".into(), json!(calls_of(&found.data) + 1));
        data.insert("reason".into(), json!(NOT_CONFIRMED));
        let failed = save(ctx, db, found, &data, SaveOptions { made, ..SaveOptions::default() }).await?;
        return verified_out(db, where_, &failed, None).await;
    };
    let mut data = after_call(&found.data, s(&asked, "ref").unwrap_or(""), s(&asked, "flow").unwrap_or(""));
    data.insert("codeId".into(), asked["codeId"].clone());
    data.insert("calledAt".into(), json!(asking_of(found).map(|(_, at)| at)));
    let saved = save(ctx, db, found, &data, SaveOptions { made, ..SaveOptions::default() }).await?;
    let code = kept_code(ctx, db, &saved).await?;
    verified_out(db, where_, &saved, code).await
}

fn lately(ctx: &Ctx, at: f64) -> bool {
    (ctx.now() as f64) - at < ASKING_MS
}

async fn kept_code(ctx: &Ctx, db: &Db, found: &Obj) -> Result<Option<String>, Error> {
    let running = found.str("status") == Some("pending") && found.get("calledAt").and_then(Value::as_f64).is_some_and(|at| lately(ctx, at));
    match found.str("codeId").filter(|_| running) {
        Some(id) => secrets::get(db, id, KEYPAD_CODE).await,
        None => Ok(None),
    }
}

async fn verified_create(mut input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    read_phones(db, &place, &mut input, "number").await?;
    let number = s(&input, "number").unwrap_or("").to_owned();
    if by_key(db, &where_, NUMBER, &number, false).await?.is_some() {
        return Err(invalid("number", format!("{number} is already one of our numbers, so it needs no verifying.")).into());
    }
    let by = retry_key(&ctx).unwrap_or_else(new_id);
    let key = Some(format!("{by}@{}", ctx.now()));
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('phone.verified-number:' || $1 || ':' || $2, 0))", &[Param::from(where_.sub_account_id.clone()), Param::from(number.as_str())]).await?;
    let found = by_key(db, &where_, "verified-number", &number, true).await?;
    let asking = found.as_ref().and_then(asking_of);
    let asks = asking.as_ref().is_some_and(|(_, at)| lately(&ctx, *at));
    let retried = asking.is_some_and(|(asked_by, _)| asked_by == by) || (asks && found.as_ref().is_some_and(|f| answer_kept(f).is_some()));
    if let Some(found) = found.as_ref().filter(|_| !retried) {
        let code = kept_code(&ctx, db, found).await?;
        if code.is_some() || asks {
            let mut under_way = found.clone();
            under_way.data.insert("status".into(), json!("pending"));
            under_way.data.insert("reason".into(), Value::Null);
            let out = verified_out(db, &where_, &under_way, code).await?;
            return kept(&ctx, out);
        }
    }
    hold_outside_leg(&ctx, &number, false).await?;
    if let Some(found) = &found
        && retried
    {
        return verification_retried(&ctx, db, &where_, found).await;
    }
    let kept_number = match &found {
        Some(found) => found.clone(),
        None => {
            let mut data = object(json!({ "number": number, "status": "pending", "ref": "" }));
            if let Some(key) = &key {
                data.insert("asking".into(), json!(key));
            }
            insert(&ctx, db, &where_, "verified-number", &data, InsertOptions { key: Some(number.clone()), no_log: true, ..InsertOptions::default() }).await?
        }
    };
    if let Some(found) = &found {
        for old in [found.get("codeId"), found.get("asked").and_then(|asked| asked.get("codeId"))].into_iter().flatten().filter_map(Value::as_str) {
            secrets::delete(db, old).await?;
        }
        mark_asking(db, found, key.as_deref()).await?;
    }
    let carrier = deps.carrier.clone();
    let ask = ask_of(&ctx);
    let called = number.clone();
    let answer = from_carrier_account(
        &ctx,
        &deps,
        move |account| async move {
            let call = carrier.verification_call(&called, Some(&VerificationOptions { account: Some(account), ask })).await?;
            serde_json::to_value(call).map_err(|e| Error::other(e.to_string()))
        },
        None,
    )
    .await;
    let answer = match answer {
        Ok(answer) => answer,
        Err(error) => {
            forget_ask(&ctx, &where_, &kept_number.id, if found.is_some() { Forget::Mark(key.clone()) } else { Forget::Trash });
            return Err(error);
        }
    };
    let call: VerificationCall = serde_json::from_value(answer).map_err(|e| Error::other(e.to_string()))?;
    let keypad = call.flow == Some(VerificationFlow::Keypad);
    let flow = if keypad { "keypad" } else { "spoken" };
    {
        let where_ = where_.clone();
        let id = kept_number.id.clone();
        let call = call.clone();
        keep_answer(
            &ctx,
            &where_.clone(),
            &kept_number.id,
            key.as_deref(),
            Box::new(move |on: Db| {
                Box::pin(async move {
                    if !keypad {
                        keep_code(&on, &where_, &id, &call.reference, &call.code).await?;
                    }
                    let code_id = if keypad { Some(secrets::put(&on, PutSecret { purpose: KEYPAD_CODE.to_owned(), value: call.code.clone(), sub_account_id: None }).await?) } else { None };
                    Ok(json!({ "ref": call.reference, "flow": flow, "codeId": code_id }))
                })
            }),
        );
    }
    let after = here(&ctx)?.db;
    let Some(now) = load(after, &where_, "verified-number", &kept_number.id, LoadOptions { lock: true, trash: false }).await? else {
        return Err(Error::other("a kept verified number went missing while the carrier was asked"));
    };
    settle_ask(after, &where_, &now.id, key.as_deref()).await?;
    let mut data = after_call(&now.data, &call.reference, flow);
    if keypad {
        data.insert("calledAt".into(), json!(ctx.now()));
        data.insert("codeId".into(), json!(secrets::put(after, PutSecret { purpose: KEYPAD_CODE.to_owned(), value: call.code.clone(), sub_account_id: None }).await?));
    }
    let saved = save(&ctx, after, &now, &data, SaveOptions { made: found.is_none(), ..SaveOptions::default() }).await?;
    if !keypad {
        keep_code(after, &where_, &saved.id, &call.reference, &call.code).await?;
    }
    verified_out(after, &where_, &saved, if keypad { Some(call.code.clone()) } else { None }).await
}

async fn verified_verify(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let Some(found) = load(db, &where_, "verified-number", s(&input, "id").unwrap_or(""), LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    if found.str("status") == Some("verified") {
        let out = verified_out(db, &where_, &found, None).await?;
        return kept(&ctx, out);
    }
    if found.str("flow") == Some("keypad") {
        return Err(invalid("code", "This number is verified by typing the code on the phone's keypad when the carrier calls, not here. If the call was missed, start again with verified-numbers.create.").into());
    }
    try_code(&ctx, db, &where_, &found.id, found.str("ref").unwrap_or(""), s(&input, "code").unwrap_or(""), "code", "Start again with verified-numbers.create for a new call and code.").await?;
    let mut data = found.data.clone();
    data.insert("status".into(), json!("verified"));
    let saved = save(&ctx, db, &found, &data, SaveOptions::default()).await?;
    verified_out(db, &where_, &saved, None).await
}

async fn estimate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, place, .. } = here(&ctx)?;
    if let Some(id) = s(&input, "channelAccountId")
        && load(db, &where_, "verified-number", id, LoadOptions::default()).await?.is_some()
    {
        return Err(invalid("channelAccountId", "That is a verified number, which shows on calls only and cannot send texts. Text from one of your numbers.").into());
    }
    let sender = match s(&input, "channelAccountId") {
        Some(id) => Some(sender_of(db, &where_, id).await?),
        None => None,
    };
    let contact = match s(&input, "contactId").filter(|_| s(&input, "to").is_none()) {
        Some(id) => Some(contact_of(&ctx, id).await?),
        None => None,
    };
    let to: Option<String> = s(&input, "to").map(str::to_owned).or_else(|| contact.as_ref().and_then(|c| s(c, "phone")).map(str::to_owned));
    let replies = input.get("replies") == Some(&Value::Bool(true));
    let mms = input.get("mms") == Some(&Value::Bool(true));
    let route = match &sender {
        None => route_to(db, &where_, to.as_deref(), user_of(&ctx).as_deref(), replies).await?,
        Some(_) => None,
    };
    let body = s(&input, "body").unwrap_or("");
    let from_number = match &sender {
        Some(Sender::Number(obj)) => obj.str("number").map(str::to_owned),
        Some(Sender::SenderName(_)) => None,
        None => route.as_ref().map(|r| r.number.clone()),
    };
    let counted = text_segments(body, from_number.as_deref());
    let segments = counted.segments;
    let settings = settings_of(db, &where_).await?;
    let one_way = match (&sender, &to) {
        (None, _) => route.as_ref().is_some_and(|r| !r.replies),
        (Some(sender), None) => matches!(sender, Sender::SenderName(_)),
        (Some(sender), Some(to)) => !takes_replies(sender, to),
    };
    let footed = s(&input, "contactId").is_some() && !SAYS_HOW_TO_OPT_OUT.is_match(body);
    let language = match s(&input, "lang") {
        Some(lang) => language_of(Some(lang)),
        None => place_language(db, &place).await?,
    };
    let footer = if !footed {
        Value::Null
    } else if one_way {
        json!(words(language, "server.text.oneWay", &[("business", &business_name(&ctx).await?)]))
    } else if truthy(&field(&settings, "optOutFooter")) {
        json!(words(language, "server.text.optOut", &[]))
    } else {
        Value::Null
    };
    let stop = match (&sender, &to) {
        (Some(sender), Some(to)) => send_stop(db, &where_, sender, to).await?,
        _ => None,
    };
    let looked = match &to {
        None => None,
        Some(to) => fresh_lookups(db, &where_, std::slice::from_ref(to), deps.now()).await?.into_iter().find(|(k, _)| k == to).map(|(_, v)| v),
    };
    let lookup_needed = sender.is_some() && to.is_some() && looked.is_none() && truthy(&field(&settings, "automaticLookups"));
    let base = if mms { "mms.out" } else { TEXT_ITEM };
    let item = text_item(to.as_deref(), base);
    let units = if mms { 1.0 } else { segments.max(1) as f64 };
    let priced = priced_for(&deps, &ctx.tenant.account_id, &[(item.clone(), units)]).await.into_iter().next().flatten();
    let charged = !sender.as_ref().is_some_and(own_carrier_sender);
    let unpriced = charged && item != base && priced.is_none();
    let country = to.as_deref().and_then(text_country_of);
    let no_reply = replies && matches!((&sender, &to), (Some(sender), Some(to)) if !takes_replies(sender, to));
    let to_text = to.clone().unwrap_or_default();
    let line_type = looked.as_ref().and_then(|l| d(l, "lineType"));
    let refuse = if line_type == Some("landline") {
        json!(format!("{to_text} is a landline, which cannot receive texts. Call it instead."))
    } else if line_type == Some("invalid") {
        json!(format!("{to_text} is not a valid phone number, as the carrier's lookup found. Check the number."))
    } else if unpriced {
        json!(format!("Not sent: texts to {} have no price here yet, so they are not sent.", country.as_deref().map_or_else(|| "this country".to_owned(), country_name)))
    } else if no_reply && let Some(Sender::SenderName(named)) = &sender {
        json!(format!("Not sent: this text asks for a reply, and nobody can reply to {}, a sender name. It needs a number people there can text back to.", named.str("name").unwrap_or("")))
    } else if no_reply {
        let there = country.as_deref().map_or_else(|| "there".to_owned(), |c| format!("in {}", country_name(c)));
        let sender_number = match &sender {
            Some(Sender::Number(obj)) => obj.str("number").unwrap_or("").to_owned(),
            _ => "this sender".to_owned(),
        };
        json!(format!("Not sent: this text asks for a reply, and carriers {there} bring no replies back to {sender_number}. It needs a number people there can text back to."))
    } else {
        Value::Null
    };
    let nothing = segments == 0 && !mms;
    let cost = if nothing { 0.0 } else { priced.unwrap_or(0.0) };
    let from = route.as_ref().map(|r| json!({ "channelAccountId": r.channel_account_id, "name": r.name, "number": r.number, "ownAccount": own_carrier_sender(&r.sender) }));
    let shown = shown_price(&ctx, &item, if priced.is_none() || nothing { 0.0 } else { units }, cost).await?;
    Ok(json!({
        "segments": segments,
        "encoding": counted.encoding,
        "cost": shown,
        "footer": footer,
        "stop": stop,
        "from": from,
        "lookup": if lookup_needed { json!("needed") } else { Value::Null },
        "refuse": refuse,
    }))
}

async fn lookups(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let mut phones: Vec<String> = Vec::new();
    for phone in input.get("phones").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        if !phones.iter().any(|p| p == phone) {
            phones.push(phone.to_owned());
        }
    }
    let found = fresh_lookups(db, &where_, &phones, deps.now()).await?;
    let mut out: Vec<JsonObject> = Vec::new();
    for phone in &phones {
        if let Some((_, lookup)) = found.iter().find(|(k, _)| k == phone) {
            out.push(object(json!({
                "phone": phone,
                "lineType": field(lookup, "lineType"),
                "carrier": field(lookup, "carrier"),
                "checkedAt": field(lookup, "checkedAt"),
                "cost": money_f(lookup.get("costMicros").and_then(Value::as_f64).unwrap_or(f64::NAN)),
            })));
        }
    }
    let asks: Vec<(String, f64)> = out.iter().map(|_| (LOOKUP_ITEM.to_owned(), 1.0)).collect();
    let costs = shown_to(&deps, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), &asks, out.iter().map(|l| l.get("cost").cloned()).collect()).await;
    let lookups: Vec<Value> = out
        .into_iter()
        .enumerate()
        .map(|(i, mut l)| {
            l.insert("cost".into(), costs.get(i).cloned().flatten().unwrap_or(Value::Null));
            Value::Object(l)
        })
        .collect();
    Ok(json!({ "lookups": lookups }))
}

async fn inbound(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let none = json!({ "blocked": false, "fromUser": null });
    if load(db, &where_, NUMBER, s(&input, "channelAccountId").unwrap_or(""), LoadOptions::default()).await?.is_none() {
        return Ok(none);
    }
    let Some(from) = e164(s(&input, "from").unwrap_or(""), None) else { return Ok(none) };
    let blocked = by_key(db, &where_, "block", &from, false).await?.is_some();
    Ok(json!({ "blocked": blocked, "fromUser": forwarding_user(db, &where_, &from).await? }))
}

async fn settings_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let me = user_of(&ctx);
    let own = match s(&input, "numberId").map(|id| format!("number:{id}")).or_else(|| me.as_ref().map(|me| format!("user:{me}"))) {
        Some(owner) => by_key(db, &where_, "greeting", &owner, false).await?,
        None => None,
    };
    let mine = match &me {
        Some(me) => by_key(db, &where_, "user-settings", me, false).await?,
        None => None,
    };
    let mut out = settings_of(db, &where_).await?;
    out.insert("greeting".into(), own.as_ref().map_or(Value::Null, |own| greeting_out(&field(&own.data, "owner"), &own.data)));
    out.insert("forwardTextsTo".into(), mine.as_ref().map_or(Value::Null, |m| field(&m.data, "forwardTextsTo")));
    out.insert("forwardTextsVerified".into(), json!(mine.as_ref().is_some_and(|m| verified(&m.data))));
    Ok(Value::Object(out))
}

async fn mobiles(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let user_ids: Vec<String> = input.get("userIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let found = data_by_keys(db, &where_, "user-settings", &user_ids).await?;
    let confirmed = found.iter().filter(|(_, d)| verified(d)).filter_map(|(user_id, d)| Some(json!({ "userId": user_id, "mobile": d.get("forwardTextsTo")?.as_str()? })));
    Ok(json!({ "mobiles": confirmed.collect::<Vec<Value>>() }))
}

async fn block_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let page = newest_page(db, &where_, "block", &input, None).await?;
    Ok(json!({
        "blocks": page.items.iter().map(|b| json!({ "id": b.id, "number": field(&b.data, "number"), "createdAt": b.created_at })).collect::<Vec<_>>(),
        "cursor": page.cursor,
    }))
}

async fn verified_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let page = newest_page(db, &where_, "verified-number", &input, None).await?;
    let mut verified_numbers = Vec::new();
    for v in &page.items {
        verified_numbers.push(verified_out(db, &where_, &v, None).await?);
    }
    Ok(json!({ "verifiedNumbers": verified_numbers, "cursor": page.cursor }))
}

pub fn tools() -> Vec<Tool> {
    let mut with_provider = PRINCIPALS.to_vec();
    with_provider.push(PrincipalKind::Provider);
    vec![
        phone_tool(Tool {
            name: "phone-settings.update",
            title: "Change phone settings",
            description: "The Sub-account's phone settings: local presence (calls go from the number nearest the person called), what happens to calls marked likely spam (likelySpam; only Telnyx marks them, on the business's own Telnyx numbers whose Inbound Call Screening is set to Flag Calls), whether an outcome is required after outbound calls, automatic lookups before a first text, whether the first text to each Contact from a number ends with \"Reply STOP to opt out.\" (optOutFooter, on by default: US carriers expect opt-out wording in a first message; a sender nobody can reply to keeps its line saying to contact the business either way), and high-risk destinations turned on. How long recordings are kept is chosen with retention.set.",
            input: schemas::phone_settings().omit(&["callCountries"]).partial().extend([("recordingRetentionDays", z::number().int().positive().optional().describe("No longer used: retention.set chooses how long recordings are kept."))]),
            output: schemas::phone_settings(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "likelySpam": "voicemail" }), json!({ "outcomeRequired": true }), json!({ "automaticLookups": false }), json!({ "optOutFooter": false })],
            handler: handler(settings_update),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-settings.call-countries.set",
            title: "Switch countries on for calls",
            description: "The countries this Sub-account may call beyond the carrier's own list (two-letter codes, the whole list each time; empty goes back to the carrier's list). Adding a country answers a warning about toll fraud and switches it on at once.",
            input: z::object([("countries", z::array(z::string().trim().to_upper_case().pipe(schemas::country_code())).max(250))]),
            output: z::object([("callCountries", z::array(schemas::country_code())), ("warning", z::string().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Compensatable,
            permission: SETTINGS,
            examples: vec![json!({ "countries": ["GE"] }), json!({ "countries": [] })],
            handler: handler(call_countries_set),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-settings.get",
            title: "Read phone settings",
            description: "The Sub-account's phone settings as phone-settings.update sets them, your own voicemail greeting or, with numberId, that number's (null until one is set), and the mobile your texts are forwarded to with whether you verified it (users.phone-settings.update).",
            input: z::object([("numberId", schemas::id().optional())]),
            output: schemas::phone_settings().extend([("greeting", schemas::greeting().nullable()), ("forwardTextsTo", schemas::phone_number().nullable()), ("forwardTextsVerified", z::boolean())]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            examples: vec![json!({})],
            handler: handler(settings_get),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "users.phone-settings.update",
            title: "Change a User's phone settings",
            description: "Where a User's calls forward, and the mobile their inbound texts are copied to (replies from it reach the Contact from the business number, through the same consent check). It is no list of what a User is texted about: that is notifications.preferences.set and their workflows. A User with no phone in their profile gets those texts on this mobile too. A mobile saved is texted a code, charged as a text, and nothing is copied there, nor replies from it taken, until the code is entered (forwardTextsCode), within 10 minutes and 3 tries; forwardTextsNewCode texts a new one, at most one a minute, and a changed mobile needs its own. Your own by default; another User's needs the right to manage phone settings.",
            input: z::object([
                ("userId", schemas::id().optional()),
                ("forwardCalls", schemas::forwarding().nullable().optional()),
                ("forwardTextsTo", z::string().nullable().optional()),
                ("forwardTextsCode", not_a_guess(z::string().meta(json!({ "writeOnly": true }))).optional()),
                ("forwardTextsNewCode", z::boolean().optional()),
            ]),
            output: schemas::user_phone_settings(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: PHONE_VIEW,
            consent: true,
            includes: vec!["consent.check", madops_base::seams::engine::SEND_LIMIT_CHECK],
            spends: Some(Spends { estimate: Arc::new(user_settings_estimate), reserve: None, when_refused: None, named: None }),
            attempt_limits: vec![verify_codes()],
            examples: vec![json!({ "forwardTextsTo": "+12025550188" }), json!({ "forwardTextsTo": null }), json!({ "forwardCalls": { "to": "+12025550188", "when": "unanswered" } })],
            handler: handler(user_settings),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "users.phone-settings.mobiles",
            title: "Read the mobiles Users confirmed",
            description: "The mobile each of these Users confirmed with a code (users.phone-settings.update). notifications.send asks it for Users with no phone in their profile; it runs only inside that tool.",
            input: z::object([("userIds", z::array(schemas::id()).min(1))]),
            output: z::object([("mobiles", z::array(z::object([("userId", schemas::id()), ("mobile", schemas::phone_number())])))]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            nested_in: Some(vec!["notifications.send"]),
            examples: vec![json!({ "userIds": [EXAMPLE_ID] })],
            handler: handler(mobiles),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "voicemail.greeting.set",
            title: "Set a voicemail greeting",
            description: "A number's voicemail greeting (numberId, which needs the right to manage phone settings) or your own: text read aloud, or an MP3 or WAV recording. text null removes it, and callers hear the standard greeting.",
            input: z::object([("numberId", schemas::id().optional()), ("text", z::string().nullable().optional()), ("audio", schemas::upload().optional())]),
            output: schemas::greeting().extend([("kind", z::enumeration(&["text", "recording"]).nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects", "owned_files"],
            action_class: ActionClass::Reversible,
            permission: PHONE_VIEW,
            needs: vec![ToolNeed { action: SETTINGS.action, module: Some(SETTINGS.module), for_: "changing a number's greeting", when: Some(Arc::new(|input: &Value| input.get("numberId").is_some())) }],
            examples: vec![json!({ "text": "You have reached Sam. Leave a message." }), json!({ "numberId": EXAMPLE_ID, "text": "You have reached Acme." })],
            handler: handler(greeting),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "voicemail-drops.recordings.create",
            title: "Save a voicemail drop recording",
            description: "A recorded message to leave in voicemail boxes: an MP3 or WAV file, or without one its script read aloud. The script is what it says, kept as the written record and read aloud when the file cannot be played.",
            input: z::object([("name", z::string().trim().min(1)), ("script", z::string().min(1)), ("audio", schemas::upload().optional())]),
            output: schemas::drop_recording(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects", "owned_files"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "name": "Spring offer", "script": "Hi, this is Acme with our spring offer. Call us back to book." })],
            handler: handler(drop_recording),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "voicemail-drops.recordings.list",
            title: "List voicemail drop recordings",
            description: "The recorded messages to leave in voicemail boxes, newest first, each with its script. At most 200 a page.",
            input: z::object(schemas::list_page()),
            output: z::object([("recordings", z::array(schemas::drop_recording())), ("cursor", z::string().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            examples: vec![json!({})],
            handler: handler(drop_recordings),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "voicemail-drops.send",
            title: "Leave a recording in a Contact's voicemail",
            description: "Calls the Contact and leaves a saved recording if voicemail picks up; if a person answers, it says nothing and hangs up. Their phone rings, so a drop goes only between 8 am and 9 pm where the Contact is. The consent check runs first; a refused drop comes back blocked with the reason. An answered call is charged, by a person too.",
            input: z::object([("contactId", schemas::id()), ("recordingId", schemas::id()), ("channelAccountId", schemas::id().optional()), ("purpose", schemas::purpose().default("marketing"))]),
            output: schemas::drop(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            permission: SEND,
            needs: vec![ToolNeed { action: RoleAction::Send, module: Some("phone"), for_: "leaving a recording in a voicemail", when: None }],
            consent: true,
            spends: Some(Spends { estimate: Arc::new(drop_estimate), reserve: None, when_refused: None, named: None }),
            includes: vec![CALLS_ADD, "consent.check", madops_base::seams::engine::SEND_LIMIT_CHECK, ADDRESSES],
            examples: vec![json!({ "contactId": EXAMPLE_ID, "recordingId": EXAMPLE_ID })],
            handler: handler(drop_send),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-blocks.create",
            title: "Block a number",
            description: "Rejects calls from a number and keeps its texts out of the inbox, with no Notification, inbound event or AI reply. It is not a consent withdrawal, and it can be lifted.",
            input: z::object([("number", z::string())]),
            output: schemas::block(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: CONVERSATIONS_EDIT,
            examples: vec![json!({ "number": "+12025550166" }), json!({ "number": "+12025550167" }), json!({ "number": "+13125550168" }), json!({ "number": "+14155550169" })],
            handler: handler(block_create),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-blocks.delete",
            title: "Lift a block",
            description: "Lifts a number's block: its calls ring and its texts arrive again.",
            input: z::object([("id", schemas::id())]),
            output: schemas::block(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            takes_away: TakesAway::Yes,
            permission: CONVERSATIONS_EDIT,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(block_delete),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-blocks.list",
            title: "List blocked numbers",
            description: "The numbers whose calls are rejected and whose texts are kept out of the inbox, newest first. At most 200 a page.",
            input: z::object(schemas::list_page()),
            output: z::object([("blocks", z::array(schemas::block())), ("cursor", z::string().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            examples: vec![json!({})],
            handler: handler(block_list),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-lookups.run",
            title: "Look up a Contact's phone",
            description: "Asks the carrier for a phone's line type (mobile, landline or internet), carrier and validity, charged to the Wallet. The result is kept for 30 days; texts to a landline or an invalid number are refused before sending.",
            input: z::object([("contactId", schemas::id()), ("phone", z::string().optional())]),
            output: schemas::lookup(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            permission: CONTACTS_EDIT,
            spends: Some(Spends { estimate: Arc::new(lookup_estimate), reserve: Some(Arc::new(lookup_reserve)), when_refused: None, named: None }),
            examples: vec![json!({ "contactId": EXAMPLE_ID }), json!({ "contactId": EXAMPLE_ID, "phone": "+12025550199" })],
            handler: handler(lookup),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "verified-numbers.create",
            title: "Verify a number for caller ID",
            description: "Starts verifying a number the business already has elsewhere, such as an office line: the carrier calls it and speaks a code. Once verified it can show on outbound calls, never on texts.",
            input: z::object([("number", typed_phone())]),
            output: schemas::verified_number(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: PHONE_EDIT,
            consent: true,
            includes: vec!["consent.check", madops_base::seams::engine::SEND_LIMIT_CHECK, HOLDERS],
            examples: vec![json!({ "number": "+12025550155" })],
            handler: handler(verified_create),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "verified-numbers.verify",
            title: "Enter the verification code",
            description: "Enters the code the carrier spoke in its call. Three wrong codes need a new call (verified-numbers.create again).",
            input: z::object([("id", schemas::id()), ("code", not_a_guess(z::string()))]),
            output: schemas::verified_number(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: PHONE_EDIT,
            attempt_limits: vec![verify_codes()],
            examples: vec![json!({ "id": EXAMPLE_ID, "code": "123456" })],
            handler: handler(verified_verify),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "verified-numbers.list",
            title: "List verified caller IDs",
            description: "The numbers the business verified (or is verifying) to show on outbound calls, newest first, with tries left for one still pending. At most 200 a page.",
            input: z::object(schemas::list_page()),
            output: z::object([("verifiedNumbers", z::array(schemas::verified_number())), ("cursor", z::string().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            examples: vec![json!({})],
            handler: handler(verified_list),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone.sms.estimate",
            title: "Estimate a text's segments and cost",
            description: "How many segments a text needs and what it costs before sending, at the price of a segment to the Contact's phone (or to): a text to the UK, a country of the European Union or Georgia costs that country's price. Characters outside the GSM alphabet, such as emoji, shorten each segment. footer is the line the first text to a Contact from a number ends with (conversations.send adds it after the words and an empty line; segments and cost count the words alone), in lang, or else in the business's language: in English \"Reply STOP to opt out.\", or null when the text already says how to opt out or the Sub-account turned that line off (phone-settings.update's optOutFooter); from a sender the person cannot text back to (a sender name, or a number whose replies do not come back from their country), it names the Sending business and says to contact it instead, whatever the setting. stop says why a text from channelAccountId to the Contact's phone (or to) would stop before the carrier, such as a local number in no approved A2P campaign, a number of another country where the carriers take none, or a sender name waiting for its registration there, with the Needs attention item that offers the fix; conversations.send stops it so. replies: the text asks the person to reply (a double opt-in request, a code to answer), so it goes only from a sender they can text back to: from never names a sender name, and refuse says why channelAccountId cannot take their reply. mms: it goes as an MMS, priced as one (mms.out), so a country's text line without a price does not refuse it; nor does it refuse a text from a number on the Sub-account's own carrier account, whose bill has it.",
            input: z::object([
                ("body", z::string()),
                ("contactId", schemas::id().optional()),
                ("channelAccountId", schemas::id().optional()),
                ("to", z::string().optional()),
                ("replies", z::boolean().optional()),
                ("mms", z::boolean().optional()),
                ("lang", z::string().max(35).optional().describe("The language body is written in, such as es.")),
            ]),
            output: z::object([
                ("segments", z::number().int().nonnegative()),
                ("encoding", z::enumeration(&["gsm-7", "ucs-2"])),
                ("cost", z::object([("amountMicros", z::number().int()), ("currency", z::string())]).nullable().describe("As the caller reads prices: none in a Sub-account its Account rebills, but not texts.")),
                ("footer", z::string().nullable()),
                (
                    "stop",
                    z::object([
                        ("reason", z::string()),
                        (
                            "attention",
                            z::object([
                                ("kind", z::string()),
                                ("title", z::string()),
                                ("detail", z::string()),
                                ("about", z::object([("kind", z::string()), ("id", z::string())])),
                                ("fix", z::object([("label", z::string()), ("tool", z::string().nullable()), ("input", z::unknown()), ("url", z::string().nullable())])),
                                ("right", z::object([("module", z::string()), ("action", z::string())]).optional()),
                            ]),
                        ),
                    ])
                    .nullable(),
                ),
                ("from", z::object([("channelAccountId", schemas::id()), ("name", z::string()), ("number", z::string()), ("ownAccount", z::boolean())]).nullable()),
                ("lookup", z::enumeration(&["needed"]).nullable()),
                ("refuse", z::string().nullable()),
            ]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: CONVERSATIONS_VIEW,
            examples: vec![json!({ "body": "Your appointment is tomorrow at 10:00." }), json!({ "body": "See you soon 😀" })],
            handler: handler(estimate),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone-lookups.list",
            title: "Read the lookups of phones",
            description: "The carrier's lookups of these phones from the last 30 days (line type, carrier, when), which a Contact's phones show: contacts.get reads them. A phone with none is not checked.",
            input: z::object([("phones", z::array(z::string()).max(20).default(json!([])))]),
            output: z::object([("lookups", z::array(schemas::lookup()))]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: CONTACTS_VIEW,
            principals: with_provider.clone(),
            examples: vec![json!({ "phones": ["+12025550199"] })],
            handler: handler(lookups),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "phone.sms.inbound",
            title: "Screen a text that came to a number",
            description: "What becomes of a text someone sent to one of the Sub-account's numbers, which Conversations asks as the carrier's event brings it: blocked when its sender's number is blocked here (phone-blocks.create), so it is kept out of the inbox with no Notification, inbound event or AI reply; fromUser when it comes from the mobile a User forwards texts to and verified, so it is that User's reply (phone.texts.reply), not a Contact's text. A channelAccountId that is not one of our numbers blocks nothing.",
            input: z::object([("channelAccountId", schemas::id()), ("from", z::string().min(1))]),
            output: z::object([("blocked", z::boolean()), ("fromUser", schemas::id().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: CONVERSATIONS_VIEW,
            principals: with_provider,
            examples: vec![json!({ "channelAccountId": EXAMPLE_ID, "from": "+12025550166" })],
            handler: handler(inbound),
            ..Tool::default()
        }),
    ]
}

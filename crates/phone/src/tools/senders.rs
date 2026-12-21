// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::collate::locale_compare;
use madops_base::context::{CallResult, Ctx};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::ids::new_id;
use madops_base::json::JsonObject;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, forbidden};
use madops_base::seams::declared::Done;
use madops_base::seams::declared::phone::{CarrierResult, SenderNameOptions};
use madops_base::seams::declared::wallet::ClientUnitsAsk;
use madops_base::seams::engine::{OpenDuty, close_duty, open_duty};
use madops_base::shared::js::to_lower;
use madops_base::tenant::{PrincipalKind, operator_on_duty};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::common::{Deps, Here, PHONE_VIEW, SETTINGS, call_tool, event, here, invalid, missing_tool, money_f, not_found, now_iso, phone_tool, priced_for, settings_right, shown_to};
use crate::numbers::{CONNECT_NUMBER, DISCONNECT_NUMBER};
use crate::prices::offered;
use crate::routes::{GENERIC_NAMES, REGISTRATION, SENDER_NAME, SENDER_NAME_FORM, SENDER_NAME_KEY, country_name, fix_for, registrations_of, route_to, sender_name_of, sender_ref, texting_numbers};
use crate::schemas;
use crate::store::{InsertOptions, LoadOptions, Obj, SaveOptions, Where, by_key, insert, list, load, save};
use crate::texting_countries::{TEXTING_COUNTRIES, TEXTING_RULE, texting_country};
use crate::tools::numbers::from_carrier_account;

const PHONE_EDIT: Permission = Permission { module: "phone", action: RoleAction::Edit };

pub const DECIDE: &str = "sender-names.registrations.decide";

fn registration() -> z::Schema {
    z::object([
        ("id", schemas::id()),
        ("name", z::string()),
        ("country", schemas::country_code()),
        ("status", z::enumeration(&["pending", "approved", "rejected"])),
        ("reason", z::string().nullable()),
        ("requestedAt", schemas::instant()),
        ("decidedAt", schemas::instant().nullable()),
    ])
}

fn sender_name_out() -> z::Schema {
    z::object([
        ("senderName", z::object([("id", schemas::id()), ("name", z::string()), ("channelAccountId", schemas::id())]).nullable()),
        ("registrations", z::array(registration())),
    ])
}

fn field(obj: &Obj, key: &str) -> Value {
    obj.data.get(key).cloned().unwrap_or(Value::Null)
}

fn registration_out(r: &Obj) -> Value {
    json!({
        "id": r.id,
        "name": field(r, "name"),
        "country": field(r, "country"),
        "status": field(r, "status"),
        "reason": field(r, "reason"),
        "requestedAt": field(r, "requestedAt"),
        "decidedAt": field(r, "decidedAt"),
    })
}

fn none_named() -> Value {
    json!({ "senderName": null, "registrations": [] })
}

async fn sender_name_answer(db: &Db, where_: &Where) -> Result<Value, Error> {
    let Some(named) = sender_name_of(db, where_, false).await? else { return Ok(none_named()) };
    let mut registrations: Vec<Obj> = registrations_of(db, where_, named.str("name").unwrap_or("")).await?.into_values().collect();
    registrations.sort_by(|a, b| locale_compare(a.str("country").unwrap_or(""), b.str("country").unwrap_or("")));
    Ok(json!({
        "senderName": { "id": named.id, "name": field(&named, "name"), "channelAccountId": named.id },
        "registrations": registrations.iter().map(registration_out).collect::<Vec<_>>(),
    }))
}

async fn end_registrations(ctx: &Ctx, db: &Db, where_: &Where, at: &str) -> Result<(), Error> {
    for r in list(db, where_, REGISTRATION, false).await? {
        close_duty(db, DECIDE, &r.id).await?;
        save(ctx, db, &r, &r.data, SaveOptions { deleted_at: Some(Some(at.to_owned())), ..SaveOptions::default() }).await?;
    }
    Ok(())
}

async fn connect_sender_name(ctx: &Ctx, named: &Obj) -> Result<(), Error> {
    let name = named.str("name").unwrap_or("");
    let connected = call_tool(ctx, CONNECT_NUMBER, json!({ "channel": "sms", "name": name, "credentials": { "senderNameId": named.id, "senderName": name } }), None).await?;
    if let CallResult::Err(error) = &connected
        && !missing_tool(&connected)
    {
        return Err(error.clone().into());
    }
    Ok(())
}

fn kept(ctx: &Ctx, value: Value) -> Result<Value, Error> {
    ctx.activity.keep();
    Ok(value)
}

async fn get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    sender_name_answer(db, &where_).await
}

fn active_named(obj: &Obj, name: &str) -> bool {
    obj.str("status") == Some("active") && obj.str("name") == Some(name) && obj.deleted_at.is_none()
}

async fn ask_sender_name(ctx: &Ctx, deps: &Deps, name: Option<String>, reference: String, keep_first: bool) -> Result<CarrierResult, Error> {
    let carrier = deps.carrier.clone();
    let asked = from_carrier_account(
        ctx,
        deps,
        move |account| async move {
            let answer = match carrier.sender_name(&account, name.as_deref(), &SenderNameOptions { reference }).await {
                Some(answer) => answer?,
                None => return Err(Error::other("senderName is not offered")),
            };
            serde_json::to_value(answer).map_err(|e| Error::other(e.to_string()))
        },
        None,
        keep_first,
    )
    .await?;
    serde_json::from_value(asked).map_err(|e| Error::other(e.to_string()))
}

async fn set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let name = input.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
    if GENERIC_NAMES.contains(&name.to_uppercase().as_str()) {
        return Err(invalid("name", format!("Carriers block generic sender names such as {name}. Use your business's own name.")).into());
    }
    let found = by_key(db, &where_, SENDER_NAME, SENDER_NAME_KEY, false).await?;
    if let Some(found) = &found
        && active_named(found, &name)
    {
        return kept(&ctx, sender_name_answer(db, &where_).await?);
    }
    if !deps.carrier.offers("senderName") {
        return Err(invalid("name", "Sender names are not offered on this carrier.").into());
    }
    let id = found.as_ref().map(|f| f.id.clone()).unwrap_or_else(new_id);
    let asked = ask_sender_name(&ctx, &deps, Some(name.clone()), sender_ref(&id), true).await?;
    let reference = match asked {
        Done::Ok(got) => got.reference,
        Done::Not(not) => return Err(invalid("name", format!("The carrier did not take {name}: {}", not.reason)).into()),
    };
    let now = by_key(db, &where_, SENDER_NAME, SENDER_NAME_KEY, true).await?;
    let mut data = JsonObject::new();
    data.insert("name".into(), json!(name));
    data.insert("status".into(), json!("active"));
    data.insert("carrierRef".into(), json!(reference));
    let saved = match &now {
        None => {
            insert(
                &ctx,
                db,
                &where_,
                SENDER_NAME,
                &data,
                InsertOptions {
                    id: Some(id),
                    key: Some(SENDER_NAME_KEY.into()),
                    taken: Some(Box::new(|| invalid("name", "Another change to the sender name went first. Read it again (sender-names.get) and set it again if you still want to."))),
                    ..InsertOptions::default()
                },
            )
            .await?
        }
        Some(now) => save(&ctx, db, now, &data, SaveOptions { deleted_at: Some(None), ..SaveOptions::default() }).await?,
    };
    if let Some(now) = &now
        && !active_named(now, &name)
    {
        end_registrations(&ctx, db, &where_, &now_iso(&deps)).await?;
    }
    connect_sender_name(&ctx, &saved).await?;
    event(&ctx, "phone.sender-name.set", json!({ "senderNameId": saved.id, "name": name }), Some(&saved.id));
    for n in texting_numbers(db, &where_).await? {
        event(&ctx, "phone.sender-name.route", json!({ "senderNameId": saved.id, "attentionResolved": format!("no-texting-route:phone-number:{}", n.id) }), Some(&saved.id));
    }
    sender_name_answer(db, &where_).await
}

async fn remove(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let Some(found) = sender_name_of(db, &where_, false).await? else { return kept(&ctx, none_named()) };
    if deps.carrier.offers("senderName") {
        let asked = ask_sender_name(&ctx, &deps, None, sender_ref(&found.id), false).await?;
        if let Done::Not(not) = asked {
            return Err(invalid("id", format!("The carrier did not let go of {}: {}", found.str("name").unwrap_or(""), not.reason)).into());
        }
    }
    let Some(now) = sender_name_of(db, &where_, true).await? else { return kept(&ctx, none_named()) };
    let mut data = now.data.clone();
    data.insert("status".into(), json!("removed"));
    data.insert("carrierRef".into(), Value::Null);
    save(&ctx, db, &now, &data, SaveOptions::default()).await?;
    end_registrations(&ctx, db, &where_, &now_iso(&deps)).await?;
    let disconnected = call_tool(&ctx, DISCONNECT_NUMBER, json!({ "id": now.id }), None).await?;
    if let CallResult::Err(error) = &disconnected
        && !missing_tool(&disconnected)
        && error.code != ErrorCode::NotFound
    {
        return Err(error.clone().into());
    }
    event(&ctx, "phone.sender-name.removed", json!({ "senderNameId": now.id, "name": field(&now, "name") }), Some(&now.id));
    Ok(none_named())
}

async fn request(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let country = input.get("country").and_then(Value::as_str).unwrap_or("").to_owned();
    let rules = texting_country(Some(&country));
    if rules.is_none_or(|r| r.sender_name != "registered") {
        let message = if rules.is_none_or(|r| r.sender_name == "none") {
            format!("{} takes no registration of sender names here.", country_name(&country))
        } else {
            format!("{} takes sender names without registering them.", country_name(&country))
        };
        return Err(invalid("country", message).into());
    }
    let Some(named) = sender_name_of(db, &where_, true).await? else {
        return Err(invalid("country", "There is no sender name to register: set one with sender-names.set first.").into());
    };
    let named_name = named.str("name").unwrap_or("").to_owned();
    let found = by_key(db, &where_, REGISTRATION, &country, true).await?;
    if let Some(found) = &found
        && found.str("name") == Some(named_name.as_str())
        && found.str("status") != Some("rejected")
    {
        return kept(&ctx, registration_out(found));
    }
    if let Some(found) = &found {
        close_duty(db, DECIDE, &found.id).await?;
        save(&ctx, db, found, &found.data, SaveOptions { deleted_at: Some(Some(now_iso(&deps))), ..SaveOptions::default() }).await?;
    }
    let mut data = JsonObject::new();
    data.insert("name".into(), json!(named_name));
    data.insert("country".into(), json!(country));
    data.insert("status".into(), json!("pending"));
    data.insert("reason".into(), Value::Null);
    data.insert("requestedAt".into(), json!(now_iso(&deps)));
    data.insert("decidedAt".into(), Value::Null);
    let saved = insert(&ctx, db, &where_, REGISTRATION, &data, InsertOptions { key: Some(country.clone()), ..InsertOptions::default() }).await?;
    let mut duty_input = JsonObject::new();
    duty_input.insert("id".into(), json!(saved.id));
    duty_input.insert("outcome".into(), json!("approved"));
    open_duty(
        db,
        &OpenDuty {
            tool: DECIDE.into(),
            object_id: saved.id.clone(),
            input: duty_input,
            title: format!("Register the sender name {named_name} in {} with the carrier (its Console form), and once it is approved do this duty", country_name(&country)),
            opens_at_ms: deps.now(),
        },
    )
    .await?;
    event(
        &ctx,
        "phone.sender-name.registration-requested",
        json!({ "registrationId": saved.id, "senderNameId": named.id, "country": country, "attentionResolved": format!("sender-name-cannot-text:sender-name:{}", named.id) }),
        Some(&saved.id),
    );
    Ok(registration_out(&saved))
}

async fn decide(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let principal = &ctx.tenant.principal;
    let operator = principal.kind == PrincipalKind::Operator || operator_on_duty(principal).is_some();
    if !operator {
        return Err(forbidden("Only our Operators say how a registration ended: the carrier answers them, never the business.", None).into());
    }
    let Here { db, where_, .. } = here(&ctx)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    let Some(found) = load(db, &where_, REGISTRATION, &id, LoadOptions { lock: true, trash: true }).await? else { return Err(not_found().into()) };
    let found_name = found.str("name").unwrap_or("").to_owned();
    let found_country = found.str("country").unwrap_or("").to_owned();
    if found.deleted_at.is_some() {
        return Err(invalid(
            "id",
            format!("This request to register {found_name} in {} has ended (asked again, or the sender name was changed or given back): nothing changed.", country_name(&found_country)),
        )
        .into());
    }
    let current = sender_name_of(db, &where_, false).await?;
    if current.as_ref().and_then(|c| c.str("name")) != Some(found_name.as_str()) {
        return Err(invalid("id", format!("This registration was asked for {found_name}, which is no longer the sender name: nothing changed.")).into());
    }
    let outcome = input.get("outcome").and_then(Value::as_str).unwrap_or("").to_owned();
    let given_reason = input.get("reason").and_then(Value::as_str).map(str::to_owned);
    let reason: Option<String> = if outcome == "rejected" { Some(given_reason.clone().unwrap_or_else(|| "The carrier gave no reason.".into())) } else { None };
    if found.str("status") == Some(outcome.as_str()) && found.data.get("reason").cloned().unwrap_or(Value::Null) == json!(reason) {
        return kept(&ctx, registration_out(&found));
    }
    if outcome == "rejected" && given_reason.is_none() {
        return Err(invalid("reason", "Say why the carrier refused it, as it said: the business fixes it from that.").into());
    }
    let mut data = found.data.clone();
    data.insert("status".into(), json!(outcome));
    data.insert("reason".into(), json!(reason));
    data.insert("decidedAt".into(), json!(now_iso(&deps)));
    let saved = save(&ctx, db, &found, &data, SaveOptions::default()).await?;
    close_duty(db, DECIDE, &found.id).await?;
    let mut said = JsonObject::new();
    said.insert("registrationId".into(), json!(found.id));
    said.insert("country".into(), json!(found_country));
    said.insert("outcome".into(), json!(outcome));
    if let Some(named) = &current {
        if outcome == "approved" {
            said.insert("attentionResolved".into(), json!(format!("sender-name-pending:sender-name:{}", named.id)));
        }
        if outcome == "rejected" {
            said.insert(
                "attention".into(),
                json!({
                    "key": format!("sender-name-cannot-text:sender-name:{}", named.id),
                    "kind": "sender-name-cannot-text",
                    "title": format!("{found_name} was not registered in {}", country_name(&found_country)),
                    "detail": format!("The carrier refused the registration: {}", reason.clone().unwrap_or_default()),
                    "about": { "kind": "sender-name", "id": named.id },
                    "fix": fix_for(&where_, &found_country, Some(named)),
                    "deadline": null,
                    "right": settings_right(),
                }),
            );
        }
    }
    event(&ctx, "phone.sender-name.registration-decided", Value::Object(said), Some(&found.id));
    Ok(registration_out(&saved))
}

const EXAMPLE_PHONES: [(&str, &str); 29] = [
    ("AT", "+436641234567"),
    ("BE", "+32470123456"),
    ("BG", "+359881234567"),
    ("CY", "+35796123456"),
    ("CZ", "+420601123456"),
    ("DE", "+4915123456789"),
    ("DK", "+4520123456"),
    ("EE", "+3725123456"),
    ("ES", "+34612345678"),
    ("FI", "+358412345678"),
    ("FR", "+33612345678"),
    ("GB", "+447400123456"),
    ("GE", "+995555123456"),
    ("GR", "+306912345678"),
    ("HR", "+385921234567"),
    ("HU", "+36201234567"),
    ("IE", "+353851234567"),
    ("IT", "+393123456789"),
    ("LT", "+37061234567"),
    ("LU", "+352628123456"),
    ("LV", "+37121234567"),
    ("MT", "+35699123456"),
    ("NL", "+31612345678"),
    ("PL", "+48512345678"),
    ("PT", "+351912345678"),
    ("RO", "+40712345678"),
    ("SE", "+46701234567"),
    ("SI", "+38631234567"),
    ("SK", "+421912123456"),
];

async fn countries(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let named = sender_name_of(db, &where_, false).await?;
    let mut registrations = match &named {
        None => Default::default(),
        Some(named) => registrations_of(db, &where_, named.str("name").unwrap_or("")).await?,
    };
    let asks: Vec<(String, f64)> = TEXTING_COUNTRIES.iter().map(|(country, _)| (format!("sms.out.{}", to_lower(country)), 1.0)).collect();
    let account_id = ctx.tenant.account_id.clone();
    let sub = ctx.tenant.sub_account_id.clone();
    let prices = priced_for(&deps, &account_id, &asks).await;
    let shown = shown_to(&deps, &account_id, sub.as_deref(), &asks, prices.iter().map(|p| p.map(money_f)).collect()).await;
    let unrebilled = match (&sub, deps.pricing()) {
        (Some(sub), Some(pricing)) => matches!(pricing.client(&account_id, sub, &[ClientUnitsAsk { item: "sms.out".into(), units: 0.0, units_out: None }]).await, Ok(Some(found)) if matches!(found.first(), Some(None))),
        _ => false,
    };
    let mut out: Vec<Value> = Vec::new();
    for (i, (country, rules)) in TEXTING_COUNTRIES.iter().enumerate() {
        let priced = prices.get(i).copied().flatten();
        let route = match priced {
            None => None,
            Some(_) => route_to(db, &where_, EXAMPLE_PHONES.iter().find(|(c, _)| c == country).map(|(_, p)| *p), None, false).await?,
        };
        let registration = registrations.remove(*country);
        let numbers_offered = rules.own_numbers && (offered(country, Some("mobile")) || offered(country, Some("local")));
        let missing = if route.is_some() {
            Value::Null
        } else {
            let reason = if priced.is_none() {
                "Texts here have no price yet, so none are sent.".to_owned()
            } else if *country == "GE" {
                "Only a sender name reaches Georgian phones.".to_owned()
            } else if registration.as_ref().and_then(|r| r.str("status")) == Some("pending") {
                format!("{} is waiting for its registration here.", registration.as_ref().and_then(|r| r.str("name")).unwrap_or(""))
            } else {
                format!("Nothing of yours texts {} yet.", country_name(country))
            };
            json!({ "reason": reason, "fix": fix_for(&where_, country, named.as_ref()) })
        };
        let price = match shown.get(i).cloned().flatten() {
            Some(price) => price,
            None => match priced {
                Some(priced) if unrebilled => money_f(priced),
                _ => Value::Null,
            },
        };
        out.push(json!({
            "country": country,
            "price": price,
            "route": route.map(|r| json!({ "how": r.how, "channelAccountId": r.channel_account_id, "name": r.name, "replies": r.replies, "shownAsIs": r.shown_as_is })),
            "missing": missing,
            "twoWay": rules.two_way,
            "numbersOffered": numbers_offered,
            "senderNames": rules.sender_name,
            "registration": registration.as_ref().map(registration_out),
            "registrationWeeks": rules.registration_weeks.flatten(),
            "marketingHours": rules.marketing_hours,
            "rules": rules.rules,
        }));
    }
    Ok(json!({
        "senderName": named.as_ref().map(|n| json!({ "id": n.id, "name": field(n, "name") })),
        "rule": TEXTING_RULE,
        "countries": out,
    }))
}

fn limited_to_id(input: Value, _ctx: Ctx) -> futures::future::BoxFuture<'static, Result<Option<String>, Error>> {
    Box::pin(async move { Ok(input.get("id").and_then(Value::as_str).map(str::to_owned)) })
}

pub fn tools() -> Vec<Tool> {
    let mut operators = PRINCIPALS.to_vec();
    operators.push(PrincipalKind::Operator);
    vec![
        phone_tool(Tool {
            name: "sender-names.get",
            title: "Read the sender name",
            description: "The Sub-account's sender name (an alphanumeric sender ID, such as HACHLY), which texts countries that take one in place of a number, and its registrations in countries that ask one (pending until the carrier approved it). Nobody can reply to a sender name. Null when there is none: sender-names.set makes one.",
            input: z::object([]),
            output: sender_name_out(),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            examples: vec![json!({})],
            handler: handler(get),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "sender-names.set",
            title: "Set the sender name",
            description: "Sets the name texts show as their sender in countries that take one, in place of a number: 1 to 11 letters and digits with at least one letter, such as HACHLY, never a generic word such as INFO. Nobody can reply to it. The carrier attaches it at once and it becomes an SMS Channel account that sends only; a text to a country goes from it when the business has no number there (texting-countries.list says where). Countries that ask a registration (Spain, Austria, Ireland, France and others) take it only once registered there (sender-names.registrations.request). A new name replaces the one before, and its registrations start again.",
            input: z::object([(
                "name",
                z::string().trim().min(1).max(11).regex(SENDER_NAME_FORM.as_str(), Some("A sender name is 1 to 11 letters and digits, with at least one letter, such as HACHLY.")),
            )]),
            output: sender_name_out(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("Change it again with sender-names.set, or give it back with sender-names.remove."),
            permission: SETTINGS,
            includes: vec![CONNECT_NUMBER],
            examples: vec![json!({ "name": "HACHLY" }), json!({ "name": "AcmeDental" })],
            handler: handler(set),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "sender-names.remove",
            title: "Remove the sender name",
            description: "Gives the sender name back to the carrier: texts go from it no more, its Channel account is disconnected and its registrations end. Its conversations stay. Removed already, nothing changes.",
            input: z::object([]),
            output: sender_name_out(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("Set it again with sender-names.set; a country that asks a registration asks it again."),
            permission: SETTINGS,
            includes: vec![DISCONNECT_NUMBER],
            examples: vec![json!({})],
            handler: handler(remove),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "sender-names.registrations.request",
            title: "Register the sender name in a country",
            description: "Asks for the sender name to be registered in a country whose carriers take sender names only once registered (texting-countries.list says which: Spain, Austria, Ireland, France, Finland, the Czech Republic, Romania). The carrier has no API for it: our Operators file it with the carrier and its regulator, which takes weeks, and the registration stays pending until they say how it ended. Texts there from the sender name stop, saying so, until it is approved; each can then be sent again (conversations.messages.retry). Asked again while pending or approved, nothing changes; after a refusal, it is asked again as a new registration (a new id), which ends the refused one. A registration ends with its name: renamed or given back, the name is registered nowhere until asked again.",
            input: z::object([("country", schemas::country_code())]),
            output: registration(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects", "operator_duties"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("A registration our Operators file stays filed; set another sender name to start again."),
            permission: SETTINGS,
            examples: vec![json!({ "country": "ES" }), json!({ "country": "AT" })],
            handler: handler(request),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: DECIDE,
            title: "Record how a sender name's registration ended",
            description: "Our Operators only, once the carrier answered a registration they filed by hand: approved, the sender name texts the country from now; refused, with the carrier's reason, which the business sees in Needs attention. Done as a duty of our operations queue (operations.duties.do) it approves; a refusal is said here by an Operator the business let in. It decides only the request it names: one that ended (asked again, or its name renamed or given back) is decided no more. Decided already the same way, nothing changes.",
            input: z::object([("id", schemas::id()), ("outcome", z::enumeration(&["approved", "rejected"])), ("reason", z::string().trim().min(1).max(500).optional())]),
            output: registration(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects", "operator_duties"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("The carrier's decision stands; a refused one is asked again with sender-names.registrations.request."),
            permission: PHONE_EDIT,
            principals: operators,
            limited_object: Some(Arc::new(limited_to_id)),
            examples: vec![json!({ "id": EXAMPLE_ID, "outcome": "approved" }), json!({ "id": EXAMPLE_ID, "outcome": "rejected", "reason": "The letter of authorisation was not signed." })],
            handler: handler(decide),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "texting-countries.list",
            title: "Where you can text",
            description: "Every country beyond North America that texts are priced for on their own line (the UK, every country of the European Union and Georgia): what one segment there costs, how a text there goes now and from what (a number of the country, the sender name, or a number of another country), whether people can reply, and what is missing where nothing reaches it, with the fix. Also each country's rules: whether a sender name needs a registration there (and how long it takes), when marketing texts may go, and what else its carriers ask. A text to the US or Canada keeps the US rules (A2P registration). Reach also needs the country enabled in the carrier account's SMS geographic permissions, which only the carrier's console sets: a country off there refuses every text (Twilio's 21408).",
            input: z::object([]),
            output: z::object([
                ("senderName", z::object([("id", schemas::id()), ("name", z::string())]).nullable()),
                ("rule", z::string()),
                (
                    "countries",
                    z::array(z::object([
                        ("country", schemas::country_code()),
                        ("price", schemas::money().nullable()),
                        (
                            "route",
                            z::object([
                                ("how", z::enumeration(&["own-number", "sender-name", "number-abroad"])),
                                ("channelAccountId", schemas::id()),
                                ("name", z::string()),
                                ("replies", z::boolean()),
                                ("shownAsIs", z::boolean()),
                            ])
                            .nullable(),
                        ),
                        (
                            "missing",
                            z::object([("reason", z::string()), ("fix", z::object([("label", z::string()), ("tool", z::string().nullable()), ("input", z::unknown()), ("url", z::string().nullable())]))]).nullable(),
                        ),
                        ("twoWay", z::boolean()),
                        ("numbersOffered", z::boolean()),
                        ("senderNames", z::enumeration(&["free", "registered", "replaced", "none"])),
                        ("registration", registration().nullable()),
                        ("registrationWeeks", z::number().int().nullable()),
                        ("marketingHours", z::string().nullable()),
                        ("rules", z::array(z::string())),
                    ])),
                ),
            ]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            examples: vec![json!({})],
            handler: handler(countries),
            ..Tool::default()
        }),
    ]
}

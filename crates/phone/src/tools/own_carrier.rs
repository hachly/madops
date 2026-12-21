// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::ids::new_id;
use madops_base::json::JsonObject;
use madops_base::kit::{NewProviderConnection, add_provider_connection, find_provider_connection, revoke_provider_connection, rotate_provider_secrets, secrets_with};
use madops_base::record::EXAMPLE_ID;
use madops_base::secrets::{PutSecret, secrets};
use madops_base::tool::{ActionClass, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::carrier::{country_of, number_type_of};
use crate::common::{Here, SETTINGS, call_data, call_tool, here, invalid, phone_tool, user_of, Deps};
use crate::numbers::{CONNECT_NUMBER, DISCONNECT_NUMBER, NUMBER, add_number, answer, connect_channel, default_recording, default_routing, number_of, numbers_of, on_own_carrier};
use crate::schemas;
use crate::store::{InsertOptions, Obj, SaveOptions, Where, by_key, insert, list, number_service, same, save};
use crate::tools::numbers::connections;

pub const OWN_NUMBERS_ADD: &str = "phone.own-numbers.add";
pub const OWN_NUMBERS_REMOVE: &str = "phone.own-numbers.remove";

pub const OWN_CARRIER: &str = "own-carrier";
const ACCOUNT_PURPOSE: &str = "phone.own-carrier-account";

pub const OWN_CARRIER_PROVIDERS: [&str; 3] = ["twilio", "telnyx", "sip"];

#[derive(Clone, Debug, Default)]
pub struct OwnNumber {
    pub account_id: String,
    pub sub_account_id: String,
    pub number_id: String,
}

#[derive(Clone, Debug, Default)]
pub struct OwnCarrierAccount {
    pub account: Option<String>,
    pub own_number: Option<OwnNumber>,
}

pub async fn own_carrier_account(db: &Db, where_: &Where, number: &Obj) -> Result<OwnCarrierAccount, Error> {
    let Some(own_provider_id) = number.str("ownProviderId") else { return Ok(OwnCarrierAccount::default()) };
    let own = by_key(db, where_, OWN_CARRIER, own_provider_id, false).await?;
    let account = match own.as_ref().and_then(|o| o.str("accountSecretId")).filter(|s| !s.is_empty()) {
        Some(secret_id) => secrets::get(db, secret_id, ACCOUNT_PURPOSE).await?,
        None => None,
    };
    let Some(account) = account.filter(|a| !a.is_empty()) else { return Ok(OwnCarrierAccount::default()) };
    match (&where_.sub_account_id, own.as_ref().and_then(|o| o.str("provider"))) {
        (Some(sub), Some("telnyx")) => Ok(OwnCarrierAccount {
            account: Some(account),
            own_number: Some(OwnNumber { account_id: where_.account_id.clone(), sub_account_id: sub.clone(), number_id: number.id.clone() }),
        }),
        _ => Ok(OwnCarrierAccount { account: Some(account), own_number: None }),
    }
}


fn events() -> z::Schema {
    z::object([("provider", z::string().min(1).max(64)), ("account", z::string().min(1).max(200)), ("secret", z::string().min(8).max(500))])
}

fn s<'a>(data: &'a JsonObject, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Value::as_str)
}

async fn keep_account(ctx: &Ctx, db: &Db, where_: &Where, input: &Value) -> Result<bool, Error> {
    let own_provider_id = input.get("ownProviderId").and_then(Value::as_str).unwrap_or("").to_owned();
    let provider = input.get("provider").and_then(Value::as_str).unwrap_or("").to_owned();
    let held = by_key(db, where_, OWN_CARRIER, &own_provider_id, true).await?;
    let id = held.as_ref().map(|h| h.id.clone()).unwrap_or_else(new_id);
    let mut connection_id: Option<String> = match &held {
        Some(h) if s(&h.data, "status") == Some("connected") => s(&h.data, "connectionId").map(str::to_owned),
        _ => None,
    };
    let events = input.get("events");
    if let Some(events) = events {
        let provider_of = events.get("provider").and_then(Value::as_str).unwrap_or("");
        let account = events.get("account").and_then(Value::as_str).unwrap_or("");
        let secret = events.get("secret").and_then(Value::as_str).unwrap_or("");
        let live = find_provider_connection(db, provider_of, account).await?;
        if let Some(live) = &live
            && (live.sub_account_id != where_.sub_account_id || live.account_id != where_.account_id)
        {
            return Err(invalid("keys", "This carrier account is already connected in another Sub-account; disconnect it there first.").into());
        }
        match live {
            Some(live) => {
                if live.secrets.first().map(String::as_str) != Some(secret) {
                    rotate_provider_secrets(db, &live.id, &secrets_with(secret, &live.secrets), Some(&connections())).await?;
                }
                connection_id = Some(live.id);
            }
            None => {
                let made = add_provider_connection(
                    db,
                    &NewProviderConnection { id: if held.is_some() { None } else { Some(id.clone()) }, provider: provider_of.to_owned(), reference: account.to_owned(), secrets: vec![secret.to_owned()] },
                    Some(&connections()),
                )
                .await?;
                connection_id = Some(made);
            }
        }
    }
    if provider == "telnyx" && input.get("lines").is_some() && events.is_none() {
        connection_id = None;
    }
    if let Some(held) = &held
        && let Some(old) = s(&held.data, "connectionId").filter(|c| !c.is_empty())
        && Some(old) != connection_id.as_deref()
    {
        revoke_provider_connection(db, old, Some(&connections())).await?;
    }
    let mut account_secret_id: Option<String> = if connection_id.as_deref().is_some_and(|c| !c.is_empty()) { held.as_ref().and_then(|h| s(&h.data, "accountSecretId")).map(str::to_owned) } else { None };
    if let Some(events) = events {
        let account = events.get("account").and_then(Value::as_str).unwrap_or("");
        let same_account = match &account_secret_id {
            None => false,
            Some(secret_id) => secrets::get(db, secret_id, ACCOUNT_PURPOSE).await?.as_deref() == Some(account),
        };
        if !same_account {
            account_secret_id = Some(secrets::put(db, PutSecret { purpose: ACCOUNT_PURPOSE.to_owned(), value: account.to_owned(), sub_account_id: None }).await?);
        }
    }
    let mut data = JsonObject::new();
    data.insert("ownProviderId".into(), json!(own_provider_id));
    data.insert("provider".into(), json!(provider));
    data.insert("accountSecretId".into(), json!(account_secret_id));
    data.insert("connectionId".into(), json!(connection_id));
    data.insert("status".into(), json!("connected"));
    let Some(held) = held else {
        insert(ctx, db, where_, OWN_CARRIER, &data, InsertOptions { id: Some(id), key: Some(own_provider_id), ..InsertOptions::default() }).await?;
        return Ok(true);
    };
    if same(&Value::Object(held.data.clone()), &Value::Object(data.clone())) {
        return Ok(false);
    }
    save(ctx, db, &held, &data, SaveOptions::default()).await?;
    Ok(true)
}

async fn close_own_numbers(ctx: &Ctx, own_provider_id: &str, keep: &[String]) -> Result<Vec<Obj>, Error> {
    let Here { db, where_, .. } = here(ctx)?;
    let mut closed = Vec::new();
    for n in list(db, &where_, NUMBER, false).await? {
        let number = s(&n.data, "number").unwrap_or("");
        if !on_own_carrier(&n.data) || s(&n.data, "ownProviderId") != Some(own_provider_id) || s(&n.data, "status") == Some("closed") || keep.iter().any(|k| k == number) {
            continue;
        }
        let locked = number_of(db, &where_, &n.id, true, false).await?;
        if s(&locked.data, "ownProviderId") != Some(own_provider_id) || s(&locked.data, "status") == Some("closed") {
            continue;
        }
        let mut data = locked.data.clone();
        data.insert("status".into(), json!("closed"));
        data.insert("default".into(), json!(false));
        let saved = save(ctx, db, &locked, &data, SaveOptions::default()).await?;
        number_service(db, &n.id, false).await?;
        let disconnected = call_tool(ctx, DISCONNECT_NUMBER, json!({ "id": n.id }), None).await?;
        if let CallResult::Err(error) = disconnected
            && error.code != ErrorCode::UnknownTool
            && error.code != ErrorCode::NotFound
        {
            return Err(error.into());
        }
        closed.push(saved);
    }
    Ok(closed)
}

async fn add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let own_provider_id = input.get("ownProviderId").and_then(Value::as_str).unwrap_or("").to_owned();
    let provider = input.get("provider").and_then(Value::as_str).unwrap_or("").to_owned();
    let numbers: Vec<String> = input.get("numbers").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let lines = input.get("lines").and_then(Value::as_array).cloned();
    let mut changed = keep_account(&ctx, db, &where_, &input).await?;
    if lines.is_some() {
        let retired = close_own_numbers(&ctx, &own_provider_id, &numbers).await?;
        if !retired.is_empty() {
            changed = true;
        }
    }
    let mut first = !numbers_of(db, &where_, None).await?.iter().any(|n| s(&n.data, "status") == Some("active"));
    let mut out: Vec<Obj> = Vec::new();
    let line_of = |number: &str| -> Option<Value> { lines.as_ref().and_then(|lines| lines.iter().rev().find(|l| l.get("number").and_then(Value::as_str) == Some(number)).cloned()) };
    let mut unique: Vec<String> = Vec::new();
    for number in &numbers {
        if !unique.contains(number) {
            unique.push(number.clone());
        }
    }
    for number in unique {
        let line = line_of(&number);
        let mut details = JsonObject::new();
        if let Some(line) = &line {
            details.insert("abilities".into(), line.get("abilities").cloned().unwrap_or(Value::Null));
            for key in ["messagingProfileId", "voiceConnectionId"] {
                if let Some(v) = line.get(key).filter(|v| v.as_str().is_some_and(|t| !t.is_empty())) {
                    details.insert(key.into(), v.clone());
                }
            }
        }
        let carrier_ref = if provider == "sip" { format!("sip:{number}") } else { number.clone() };
        let held = by_key(db, &where_, NUMBER, &number, true).await?;
        if let Some(held) = held.filter(|h| on_own_carrier(&h.data)) {
            let unchanged = match &line {
                None => true,
                Some(line) => {
                    same(held.data.get("abilities").unwrap_or(&Value::Null), line.get("abilities").unwrap_or(&Value::Null))
                        && held.data.get("messagingProfileId") == line.get("messagingProfileId")
                        && held.data.get("voiceConnectionId") == line.get("voiceConnectionId")
                }
            };
            if s(&held.data, "status") == Some("active") && s(&held.data, "ownProviderId") == Some(own_provider_id.as_str()) && unchanged {
                out.push(held);
                continue;
            }
            if s(&held.data, "status") != Some("active") {
                number_service(db, &held.id, true).await?;
            }
            let mut current = held.data.clone();
            if line.is_some() {
                current.shift_remove("messagingProfileId");
                current.shift_remove("voiceConnectionId");
            }
            for (k, v) in &details {
                current.insert(k.clone(), v.clone());
            }
            if s(&held.data, "source") == Some("own-provider") {
                current.insert("carrierRef".into(), json!(carrier_ref));
            }
            current.insert("ownProviderId".into(), json!(own_provider_id));
            current.insert("status".into(), json!("active"));
            current.insert("releasedAt".into(), Value::Null);
            let back = save(&ctx, db, &held, &current, SaveOptions::default()).await?;
            connect_channel(&ctx, &back, None).await?;
            out.push(back);
            changed = true;
            continue;
        }
        let mut data = JsonObject::new();
        data.insert("number".into(), json!(number));
        data.insert("name".into(), json!(number));
        data.insert("country".into(), json!(country_of(&number).unwrap_or("US")));
        data.insert("type".into(), json!(number_type_of(&number).as_str()));
        data.insert("abilities".into(), json!(["sms", "mms", "voice"]));
        for (k, v) in &details {
            data.insert(k.clone(), v.clone());
        }
        data.insert("source".into(), json!("own-provider"));
        data.insert("ownProviderId".into(), json!(own_provider_id));
        data.insert("status".into(), json!("active"));
        data.insert("releasedAt".into(), Value::Null);
        data.insert("monthlyPriceMicros".into(), json!(0));
        data.insert("emergencyAddress".into(), Value::Null);
        data.insert("routing".into(), default_routing(user_of(&ctx).as_deref()));
        data.insert("forwarding".into(), Value::Null);
        data.insert("recording".into(), default_recording());
        data.insert("campaignId".into(), Value::Null);
        data.insert("displayName".into(), Value::Null);
        data.insert("userIds".into(), json!([]));
        data.insert("default".into(), json!(first));
        data.insert("region".into(), Value::Null);
        data.insert("bundleId".into(), Value::Null);
        data.insert("carrierRef".into(), json!(carrier_ref));
        data.insert("tollFree".into(), Value::Null);
        data.insert("lastRang".into(), Value::Null);
        let made = add_number(&ctx, db, &where_, &data, &deps).await?;
        first = false;
        out.push(made);
        changed = true;
    }
    let mut answered = Vec::new();
    for n in &out {
        answered.push(answer(db, n, &deps).await?);
    }
    if !changed {
        ctx.activity.keep();
    }
    Ok(json!({ "numbers": answered }))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let own_provider_id = input.get("ownProviderId").and_then(Value::as_str).unwrap_or("").to_owned();
    let closed = close_own_numbers(&ctx, &own_provider_id, &[]).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let own = by_key(db, &where_, OWN_CARRIER, &own_provider_id, true).await?;
    let mut changed = !closed.is_empty();
    if let Some(own) = own.filter(|o| s(&o.data, "status") == Some("connected")) {
        if let Some(connection_id) = s(&own.data, "connectionId") {
            revoke_provider_connection(db, connection_id, Some(&connections())).await?;
        }
        let mut data = own.data.clone();
        data.insert("connectionId".into(), Value::Null);
        data.insert("status".into(), json!("disconnected"));
        save(&ctx, db, &own, &data, SaveOptions::default()).await?;
        changed = true;
    }
    let mut answered = Vec::new();
    for n in &closed {
        answered.push(answer(db, n, &deps).await?);
    }
    if !changed {
        ctx.activity.keep();
    }
    Ok(json!({ "numbers": answered }))
}

pub fn tools() -> Vec<Tool> {
    vec![
        phone_tool(Tool {
            name: OWN_NUMBERS_ADD,
            title: "Add an own carrier account's numbers",
            description: "Adds the numbers of the Sub-account's own carrier account (Twilio, Telnyx or a SIP carrier) to the phone system: each becomes a number like any other, with its Channel account, routing, forwarding, phone menu, Live AI agent and voicemail, marked as on that account, whose own bill carries its calls and texts. A number connected before comes back with its Channel account. Only own-providers.connect calls it, as part of connecting the account.",
            input: z::object([
                ("ownProviderId", schemas::id()),
                ("provider", z::enumeration(&["twilio", "telnyx", "sip"])),
                ("numbers", z::array(schemas::phone_number()).max(1000)),
                (
                    "lines",
                    z::array(z::object([
                        ("number", schemas::phone_number()),
                        ("abilities", z::array(schemas::ability()).min(1)),
                        ("messagingProfileId", z::string().min(1).optional()),
                        ("voiceConnectionId", z::string().min(1).optional()),
                    ]))
                    .max(1000)
                    .optional(),
                ),
                ("events", events().optional()),
            ]),
            output: z::object([("numbers", z::array(schemas::phone_number_record()))]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            nested_in: Some(vec!["own-providers.connect"]),
            includes: vec![CONNECT_NUMBER, DISCONNECT_NUMBER],
            copy: call_data(),
            examples: vec![json!({ "ownProviderId": EXAMPLE_ID, "provider": "twilio", "numbers": ["+12025550190"] })],
            handler: handler(add),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: OWN_NUMBERS_REMOVE,
            title: "Close an own carrier account's numbers",
            description: "Closes the numbers of an own carrier account being disconnected: their calls and texts stop here, their Channel accounts are disconnected with their conversations kept, and the account's events are refused from now on. The numbers stay in that account; connecting it again brings them back. Only own-providers.disconnect calls it, as part of disconnecting the account.",
            input: z::object([("ownProviderId", schemas::id())]),
            output: z::object([("numbers", z::array(schemas::phone_number_record()))]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Connect the own carrier account again to bring its numbers back."),
            permission: SETTINGS,
            nested_in: Some(vec!["own-providers.disconnect"]),
            includes: vec![DISCONNECT_NUMBER],
            copy: call_data(),
            examples: vec![json!({ "ownProviderId": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
    ]
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::{BusinessEventInput, Ctx, NestedCallOptions, kept};
use madops_base::db::Param;
use madops_base::error::{Error, ToolError};
use madops_base::js::{date_parse, node_base64};
use madops_base::json::{iso_ms, js_number};
use madops_base::record::{acting_user, db_of, invalid, not_found, place_of, place_zone, rows};
use madops_base::seams::engine::{IMPORT_EVENTS, IMPORT_TOOL};
use madops_base::shared::js::is_space;
use madops_base::shared::wall_clock::date_of;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::from_source::{REMOVE_CALLS, RUN_CALLS, remove_from_source, run_from_source};
use super::history::{IMPORT_FINISHED, IMPORT_KIND, REMOVABLE_MS, read_history_file};
use super::out::{import_out, import_schema};
use crate::sources::sources_of;
use crate::store::{NewObject, PlatformObject, create, find_here, list, list_all, save};
use crate::util::{EXAMPLE_ID, defaults, id, platform_of, platform_tool};
use madops_base::json::str_of as text;

const BATCH: i64 = 50;
const REMOVE_CHUNK: usize = 500;
const WRITERS: [&str; 10] = [
    "contacts.list",
    "contacts.upsert",
    "channel-accounts.list",
    "calendars.list",
    "conversations.inbound.add",
    "conversations.calls.add",
    "calendars.history.add",
    "payments.history.add",
    "payments.orders.history.add",
    "consent.withdraw",
];
const EXAMPLE_FILE: &str = "eyJmb3JtYXQiOiJoaXN0b3J5IiwidmVyc2lvbiI6MSwic291cmNlIjoiQW5vdGhlciBDUk0iLCJtZXNzYWdlcyI6W3siY29udGFjdCI6eyJlbWFpbCI6ImFkYUBleGFtcGxlLmNvbSIsIm5hbWUiOiJBZGEgTG92ZWxhY2UifSwiY2hhbm5lbCI6ImVtYWlsIiwiZGlyZWN0aW9uIjoiaW5ib3VuZCIsInN1YmplY3QiOiJRdW90ZSIsImJvZHkiOiJDb3VsZCB5b3Ugc2VuZCBtZSBhIHF1b3RlPyIsImF0IjoiMjAyNi0wMy0wNFQxMDowMDowMFoifV19";

fn import_event(ending: &str) -> &'static str {
    IMPORT_EVENTS.iter().copied().find(|t| t.ends_with(ending)).unwrap_or("")
}

fn remover(kind: &str) -> Option<&'static str> {
    match kind {
        "message" | "call" => Some("conversations.history.remove"),
        "booking" => Some("calendars.history.remove"),
        "payment" | "order" => Some("payments.history.remove"),
        _ => None,
    }
}

fn unique(lists: &[&[&'static str]]) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for name in lists.iter().flat_map(|l| l.iter()) {
        if !out.contains(name) {
            out.push(name);
        }
    }
    out
}

enum RowError {
    Skip(String),
    Other(Error),
}

impl From<Error> for RowError {
    fn from(error: Error) -> Self {
        RowError::Other(error)
    }
}

type RowResult<T> = Result<T, RowError>;

pub fn why_refused(error: &ToolError) -> String {
    let field = error.fields.iter().flatten().next().filter(|_| error.message.starts_with("The input for "));
    field.map_or_else(|| error.message.clone(), |f| format!("{}: {}", f.path, f.message))
}

async fn called(ctx: &Ctx, name: &str, input: Value, key: String) -> RowResult<Map<String, Value>> {
    let result = ctx.tools().call_with(name, input, NestedCallOptions { key: Some(key), ..NestedCallOptions::default() }).await?;
    match result.into_result() {
        Ok(Value::Object(data)) => Ok(data),
        Ok(_) => Ok(Map::new()),
        Err(error) => Err(RowError::Skip(why_refused(&error))),
    }
}

fn row_uuid(import_id: &str, position: i64) -> String {
    let h: String = Sha256::digest(format!("{import_id}:{position}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-8{}-a{}-{}", &h[0..8], &h[8..12], &h[13..16], &h[17..20], &h[20..32])
}

#[derive(Clone)]
struct FoundContact {
    id: String,
    email: Option<String>,
    phone: Option<String>,
}

#[derive(Default)]
struct RunMemo {
    contacts: HashMap<String, FoundContact>,
    accounts: HashMap<String, Option<String>>,
    calendars: Option<Vec<(String, String)>>,
    left_out: Option<String>,
}

fn found(value: Option<&Value>) -> Option<FoundContact> {
    let c = value?;
    let id = c.get("id").and_then(Value::as_str)?;
    let text = |key: &str| c.get(key).and_then(Value::as_str).map(str::to_owned);
    Some(FoundContact { id: id.to_owned(), email: text("email"), phone: text("phone") })
}

fn first_of(listed: &Map<String, Value>, key: &str) -> Option<Value> {
    listed.get(key).and_then(Value::as_array).and_then(|list| list.first().cloned())
}

fn filled<'a>(data: &'a Value, key: &str) -> Option<&'a str> {
    text(data, key).filter(|s| !s.is_empty())
}

async fn contact_of(ctx: &Ctx, memo: &mut RunMemo, contact: &Value, key: &str) -> RowResult<FoundContact> {
    let email = text(contact, "email").map(str::to_lowercase);
    let phone = text(contact, "phone");
    let memo_key = format!("{}|{}", email.as_deref().unwrap_or(""), phone.unwrap_or(""));
    if let Some(known) = memo.contacts.get(&memo_key) {
        return Ok(known.clone());
    }
    let mut any = Vec::new();
    if let Some(email) = email.as_deref().filter(|e| !e.is_empty()) {
        any.push(json!({ "field": "email", "op": "is", "value": email }));
    }
    if let Some(phone) = phone.filter(|p| !p.is_empty()) {
        any.push(json!({ "field": "phone", "op": "is", "value": phone }));
    }
    let listed = called(ctx, "contacts.list", json!({ "filter": { "any": any }, "limit": 1, "count": false }), format!("find-{key}")).await?;
    let mut who = found(first_of(&listed, "contacts").as_ref());
    if who.is_none() {
        let name = text(contact, "name").unwrap_or("");
        let words: Vec<&str> = name.split(is_space).filter(|w| !w.is_empty()).collect();
        let mut input = Map::new();
        if let Some(email) = email.as_deref().filter(|e| !e.is_empty()) {
            input.insert("email".into(), json!(email));
        }
        if let Some(phone) = phone.filter(|p| !p.is_empty()) {
            input.insert("phone".into(), json!(phone));
        }
        if let Some(first) = words.first() {
            input.insert("firstName".into(), json!(first));
        }
        if words.len() > 1 {
            input.insert("lastName".into(), json!(words[1..].join(" ")));
        }
        input.insert("attribution".into(), json!({ "via": "import" }));
        let mut made = called(ctx, "contacts.upsert", json!(input), format!("contact-{key}")).await;
        if let Err(RowError::Skip(why)) = &made
            && input.contains_key("email")
            && input.contains_key("phone")
        {
            let why = why.clone();
            for (bad, name) in [("phone", "phone"), ("email", "email")] {
                let mut rest = input.clone();
                rest.remove(bad);
                if let Ok(kept) = called(ctx, "contacts.upsert", json!(rest), format!("contact-{key}-without-{bad}")).await {
                    memo.left_out = Some(format!("Imported without the Contact's {name}: {why}"));
                    made = Ok(kept);
                    break;
                }
            }
        }
        who = found(made?.get("contact"));
    }
    let Some(who) = who else { return Err(RowError::Skip("The Contact could not be found or added.".into())) };
    memo.contacts.insert(memo_key, who.clone());
    Ok(who)
}

async fn account_of(ctx: &Ctx, memo: &mut RunMemo, channel: &str) -> RowResult<Option<String>> {
    if let Some(known) = memo.accounts.get(channel) {
        return Ok(known.clone());
    }
    let listed = called(ctx, "channel-accounts.list", json!({ "channel": channel }), format!("accounts-{channel}")).await?;
    let id = first_of(&listed, "channelAccounts").and_then(|first| first.get("id").and_then(Value::as_str).map(str::to_owned));
    memo.accounts.insert(channel.to_owned(), id.clone());
    Ok(id)
}

fn status_of(status: Option<&str>) -> Option<&'static str> {
    let lower = status.unwrap_or("").to_lowercase();
    let mut word = String::new();
    let mut gap = false;
    for c in lower.chars() {
        if is_space(c) || c == '_' {
            if !gap {
                word.push('-');
            }
            gap = true;
        } else {
            word.push(c);
            gap = false;
        }
    }
    Some(match word.as_str() {
        "booked" | "scheduled" => "booked",
        "confirmed" => "confirmed",
        "showed" | "showed-up" | "attended" | "completed" => "showed",
        "no-show" | "noshow" => "no-show",
        "cancelled" | "canceled" => "cancelled",
        _ => return None,
    })
}

fn utf16_slice(text: &str, units: usize) -> String {
    String::from_utf16_lossy(&text.encode_utf16().take(units).collect::<Vec<u16>>())
}

fn micros(amount: f64) -> Value {
    z::number_value((amount * 1_000_000.0 + 0.5).floor())
}

fn or_null(data: &Map<String, Value>, keys: &[&str]) -> Value {
    keys.iter().find_map(|k| data.get(*k).filter(|v| !v.is_null()).cloned()).unwrap_or(Value::Null)
}

async fn write_row(ctx: &Ctx, memo: &mut RunMemo, imp: &PlatformObject, position: i64, kind: &str, data: &Value) -> RowResult<Value> {
    let key = position.to_string();
    let external_id = |id: Option<&Value>| match id.and_then(Value::as_str) {
        Some(id) => format!("import:{}:{id}", imp.id),
        None => format!("import:{}:{position}", imp.id),
    };
    let source = imp.data.get("source");
    let from = match source {
        Some(Value::Null) => "Imported".to_owned(),
        Some(Value::String(s)) => format!("Imported from {s}"),
        _ => "Imported from undefined".to_owned(),
    };
    let contact = data.get("contact").cloned().unwrap_or(Value::Null);
    match kind {
        "message" => {
            let channel = text(data, "channel").unwrap_or("");
            let email = channel == "email";
            if contact.get(if email { "email" } else { "phone" }).is_none() {
                return Err(RowError::Skip(if email { "An email needs the Contact's email.".into() } else { format!("A {channel} message needs the Contact's phone.") }));
            }
            let channel_account_id = if email { None } else { account_of(ctx, memo, channel).await? };
            if !email && channel_account_id.is_none() {
                return Err(RowError::Skip(format!("There is no {channel} Channel account here to file it under.")));
            }
            let who = contact_of(ctx, memo, &contact, &key).await?;
            let mine = if email { who.email.clone() } else { who.phone.clone() };
            let address = mine.or_else(|| text(&contact, if email { "email" } else { "phone" }).map(str::to_owned)).unwrap_or_default();
            let mut input = Map::new();
            match channel_account_id {
                None => input.insert("channel".into(), json!("email")),
                Some(id) => input.insert("channelAccountId".into(), json!(id)),
            };
            if text(data, "direction") == Some("outbound") {
                input.insert("direction".into(), json!("outbound"));
                input.insert("to".into(), json!([address]));
                input.insert("from".into(), json!("business"));
            } else {
                input.insert("from".into(), json!(address));
            }
            if let Some(subject) = filled(data, "subject") {
                input.insert("subject".into(), json!(subject));
            }
            input.insert("body".into(), data.get("body").cloned().unwrap_or(Value::Null));
            input.insert("externalId".into(), json!(external_id(data.get("id"))));
            input.insert("at".into(), data.get("at").cloned().unwrap_or(Value::Null));
            let written = called(ctx, "conversations.inbound.add", Value::Object(input), format!("message-{key}")).await?;
            Ok(json!({ "messageId": or_null(&written, &["id"]) }))
        }
        "call" => {
            let contact_id = contact_of(ctx, memo, &contact, &key).await?.id;
            let them = text(&contact, "phone").unwrap_or("unknown").to_owned();
            let inbound = text(data, "direction") == Some("inbound");
            let written = called(
                ctx,
                "conversations.calls.add",
                json!({
                    "contactId": contact_id,
                    "from": text(data, "from").map_or_else(|| if inbound { them.clone() } else { "business".into() }, str::to_owned),
                    "to": text(data, "to").map_or_else(|| if inbound { "business".into() } else { them.clone() }, str::to_owned),
                    "at": data.get("at"),
                    "statusDetail": from,
                    "call": {
                        "callId": row_uuid(&imp.id, position),
                        "direction": data.get("direction"),
                        "result": text(data, "outcome").unwrap_or("answered"),
                        "durationSeconds": data.get("seconds").cloned().unwrap_or(Value::Null),
                    },
                }),
                format!("call-{key}"),
            )
            .await?;
            Ok(json!({ "messageId": or_null(&written, &["id"]) }))
        }
        "booking" => {
            if memo.calendars.is_none() {
                let listed = called(ctx, "calendars.list", json!({}), "calendars".into()).await?;
                let calendars = listed
                    .get("calendars")
                    .and_then(Value::as_array)
                    .map(|list| list.iter().filter_map(|c| Some((c.get("id")?.as_str()?.to_owned(), c.get("name")?.as_str()?.to_owned()))).collect())
                    .unwrap_or_default();
                memo.calendars = Some(calendars);
            }
            let wanted_text = text(data, "calendar").unwrap_or("");
            let wanted = wanted_text.to_lowercase();
            let calendar = memo.calendars.as_ref().and_then(|list| list.iter().find(|(id, name)| id == wanted_text || name.to_lowercase() == wanted)).map(|(id, _)| id.clone());
            let Some(calendar_id) = calendar else { return Err(RowError::Skip(format!("There is no calendar named \"{wanted_text}\" here."))) };
            let contact_id = contact_of(ctx, memo, &contact, &key).await?.id;
            let mut input = Map::new();
            input.insert("calendarId".into(), json!(calendar_id));
            input.insert("contactId".into(), json!(contact_id));
            input.insert("startsAt".into(), data.get("startsAt").cloned().unwrap_or(Value::Null));
            if let Some(ends) = filled(data, "endsAt") {
                input.insert("endsAt".into(), json!(ends));
            }
            if let Some(title) = filled(data, "title") {
                input.insert("title".into(), json!(utf16_slice(title, 200)));
            }
            if let Some(status) = status_of(text(data, "status")) {
                input.insert("status".into(), json!(status));
            }
            input.insert("externalId".into(), json!(external_id(data.get("id"))));
            let written = called(ctx, "calendars.history.add", Value::Object(input), format!("booking-{key}")).await?;
            Ok(json!({ "bookingId": or_null(&written, &["id"]) }))
        }
        "payment" => {
            let contact_id = contact_of(ctx, memo, &contact, &key).await?.id;
            let mut input = Map::new();
            input.insert("contactId".into(), json!(contact_id));
            input.insert("amountMicros".into(), micros(data.get("amount").and_then(Value::as_f64).unwrap_or(f64::NAN)));
            input.insert("currency".into(), data.get("currency").cloned().unwrap_or(Value::Null));
            input.insert("paidAt".into(), data.get("paidAt").cloned().unwrap_or(Value::Null));
            if let Some(description) = filled(data, "description") {
                input.insert("description".into(), json!(description));
            }
            if let Some(number) = filled(data, "number") {
                input.insert("number".into(), json!(number));
            }
            input.insert("externalId".into(), json!(external_id(data.get("id"))));
            let written = called(ctx, "payments.history.add", Value::Object(input), format!("payment-{key}")).await?;
            Ok(json!({ "paymentId": or_null(&written, &["paymentId", "id"]), "invoiceId": or_null(&written, &["invoiceId"]) }))
        }
        "order" => {
            let contact_id = contact_of(ctx, memo, &contact, &key).await?.id;
            let lines: Vec<Value> = data
                .get("lines")
                .and_then(Value::as_array)
                .map(|lines| lines.iter().map(|l| json!({ "name": l.get("name"), "quantity": l.get("quantity"), "unitAmountMicros": micros(l.get("amount").and_then(Value::as_f64).unwrap_or(f64::NAN)) })).collect())
                .unwrap_or_default();
            let mut input = Map::new();
            input.insert("contactId".into(), json!(contact_id));
            input.insert("placedAt".into(), data.get("placedAt").cloned().unwrap_or(Value::Null));
            input.insert("currency".into(), data.get("currency").cloned().unwrap_or(Value::Null));
            input.insert("lines".into(), json!(lines));
            if let Some(number) = filled(data, "number") {
                input.insert("number".into(), json!(number));
            }
            input.insert("source".into(), source.filter(|s| !s.is_null()).cloned().unwrap_or_else(|| json!("import")));
            input.insert("externalId".into(), json!(format!("order:{}", external_id(data.get("id")))));
            let written = called(ctx, "payments.orders.history.add", Value::Object(input), format!("order-{key}")).await?;
            Ok(json!({ "paymentId": or_null(&written, &["paymentId"]), "orderId": or_null(&written, &["orderId"]) }))
        }
        _ => {
            let channel = text(data, "channel");
            let (mut kept, mut why) = (None, None);
            for way in [Some("phone").filter(|_| channel != Some("email")), Some("email").filter(|_| channel.is_none_or(|c| c == "email"))].into_iter().flatten() {
                let Some(address) = text(&contact, way) else { continue };
                match opt_out(ctx, data, &from, channel, way, address, &key).await {
                    Ok(out) => kept = Some(out),
                    Err(RowError::Skip(reason)) => why = Some(reason),
                    Err(other) => return Err(other),
                }
            }
            let missing = if channel == Some("email") { "An email opt-out needs the email." } else { "This opt-out needs the phone it was for." };
            let Some(kept) = kept else { return Err(RowError::Skip(why.unwrap_or_else(|| missing.into()))) };
            memo.left_out = why.map(|why| format!("One of its two addresses could not be kept: {why}"));
            Ok(kept)
        }
    }
}

async fn opt_out(ctx: &Ctx, data: &Value, from: &str, channel: Option<&str>, way: &str, address: &str, key: &str) -> RowResult<Value> {
    let value = if way == "email" { address.to_lowercase() } else { address.to_owned() };
    let holder = called(ctx, "contacts.list", json!({ "filter": { "field": way, "op": "is", "value": value }, "limit": 1, "count": false }), format!("holder-{key}-{way}")).await?;
    let contact_id = found(first_of(&holder, "contacts").as_ref()).map(|c| c.id).filter(|id| !id.is_empty());
    let mut input = Map::new();
    input.insert("destination".into(), json!({ way: address }));
    if let Some(contact_id) = contact_id {
        input.insert("contactId".into(), json!(contact_id));
    }
    if let Some(channel) = channel.filter(|c| !c.is_empty()) {
        input.insert("channel".into(), json!(channel));
    }
    input.insert("method".into(), json!("import"));
    input.insert("note".into(), json!(filled(data, "note").map_or_else(|| from.to_owned(), |note| format!("{from}: {note}"))));
    if let Some(at) = filled(data, "at") {
        input.insert("at".into(), json!(at));
    }
    let written = called(ctx, "consent.withdraw", Value::Object(input), format!("opt-out-{key}-{way}")).await?;
    Ok(json!({ "entryId": written.get("entry").and_then(|e| e.get("id")).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null) }))
}

fn event(kind: &'static str, imp_id: &str, data: Map<String, Value>) -> BusinessEventInput {
    let mut event = BusinessEventInput::new(kind, data);
    event.record_kind = Some(IMPORT_KIND.into());
    event.record_id = Some(imp_id.to_owned());
    event
}

fn import_id_data(id: &str) -> Map<String, Value> {
    let mut data = Map::new();
    data.insert("importId".into(), json!(id));
    data
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let file = &input["file"];
    let name = file["name"].as_str().unwrap_or("");
    let base64: String = file["contentBase64"].as_str().unwrap_or("").chars().filter(|c| !is_space(*c)).collect();
    let body = base64.trim_end_matches('=');
    let pad = base64.len() - body.len();
    if pad > 2 || !body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/') {
        return Err(invalid("file.contentBase64", "The file is not base64.").into());
    }
    let content = node_base64(&base64);
    let db = db_of(&ctx)?;
    let read = read_history_file(name, &content, &place_zone(db, &place_of(&ctx.tenant)?).await?)?;
    let file_sha256: String = Sha256::digest(&content).iter().map(|b| format!("{b:02x}")).collect();
    let again = list(db, IMPORT_KIND, "o.sub_account_id = $2 AND o.data->>'fileSha256' = $3 AND o.data->>'status' <> 'removed'", &[Param::from(ctx.tenant.sub_account_id.clone()), Param::from(file_sha256.as_str())]).await?;
    if let Some(first) = again.first() {
        return Ok(kept(&ctx, import_out(&ctx, first).await?));
    }
    let skipped = read.rows.iter().filter(|r| r.problem.is_some()).count();
    let now = iso_ms(ctx.now());
    let done = skipped == read.rows.len();
    let source = match input.get("source").and_then(Value::as_str) {
        Some(given) => json!(given),
        None => json!(read.source),
    };
    let imp = create(
        &ctx,
        NewObject::new(
            IMPORT_KIND,
            json!({
                "status": if done { "finished" } else { "running" },
                "source": source,
                "fileName": name,
                "fileSha256": file_sha256,
                "format": read.format,
                "total": read.rows.len(),
                "written": 0,
                "skipped": skipped,
                "byKind": {},
                "startedBy": acting_user(&ctx.tenant),
                "startedAt": now,
                "finishedAt": if done { json!(now) } else { Value::Null },
                "removedAt": null,
            }),
        ),
    )
    .await?;
    let all: Vec<Value> = read
        .rows
        .iter()
        .enumerate()
        .map(|(position, r)| {
            json!({
                "position": position,
                "line": r.line,
                "kind": r.kind,
                "data": r.data,
                "outcome": if r.problem.is_none() { Value::Null } else { json!("skipped") },
                "reason": r.problem,
            })
        })
        .collect();
    db.query(
        "INSERT INTO platform_import_rows (sub_account_id, account_id, import_id, position, line, kind, data, outcome, reason)
         SELECT $1, tenancy.account_id(), $2, r.position, r.line, r.kind, r.data, r.outcome, r.reason
           FROM jsonb_to_recordset($3::jsonb) AS r(position integer, line integer, kind text, data jsonb, outcome text, reason text)",
        &[Param::from(imp.sub_account_id.clone()), Param::from(imp.id.as_str()), Param::json(&json!(all))],
    )
    .await?;
    if !done {
        ctx.activity.event(event(import_event(".started"), &imp.id, import_id_data(&imp.id)));
    }
    import_out(&ctx, &imp).await
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(imp) = find_here(&ctx, IMPORT_KIND, input["id"].as_str().unwrap_or(""), false, false).await? else { return Err(not_found().into()) };
    import_out(&ctx, &imp).await
}

async fn run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let record_id = match input.get("recordId").and_then(Value::as_str) {
        Some(id) if id == ctx.tenant.principal.id => id.to_owned(),
        _ => return Err(not_found().into()),
    };
    let db = db_of(&ctx)?;
    let read = find_here(&ctx, IMPORT_KIND, &record_id, false, false).await?;
    if let Some(read) = read.as_ref().filter(|r| r.data.get("api").is_some()) {
        let platform = platform_of(&ctx)?;
        return run_from_source(&ctx, &read.id, &sources_of(&platform)).await;
    }
    let Some(imp) = find_here(&ctx, IMPORT_KIND, &record_id, true, false).await? else { return Err(not_found().into()) };
    if imp.data.get("status").and_then(Value::as_str) != Some("running") {
        return Ok(kept(&ctx, import_out(&ctx, &imp).await?));
    }
    let waiting = rows(
        db,
        "SELECT position, kind, data FROM platform_import_rows
          WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND import_id = $2 AND outcome IS NULL ORDER BY position LIMIT $3",
        &[Param::from(imp.sub_account_id.clone()), Param::from(imp.id.as_str()), Param::from(BATCH)],
    )
    .await?;
    let opt_outs = waiting.first().is_some_and(|r| r.str("kind").as_deref() == Some("opt-out"));
    let batch: Vec<_> = waiting.iter().take_while(|r| (r.str("kind").as_deref() == Some("opt-out")) == opt_outs).collect();
    let mut memo = RunMemo::default();
    let mut by_kind = imp.data.get("byKind").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut written = 0_i64;
    let mut skipped = 0_i64;
    let changes = || ctx.activity.held().lines.len();
    for row in batch {
        let before = changes();
        let position = row.i64("position").unwrap_or(0);
        let kind = row.string("kind");
        let data = row.value("data");
        let outcome = if data.is_null() {
            Err("This row could not be read.".to_owned())
        } else {
            match write_row(&ctx, &mut memo, &imp, position, &kind, &data).await {
                Ok(_) if changes() == before => Err("It is here already.".to_owned()),
                Ok(out) => Ok(out),
                Err(RowError::Skip(reason)) => Err(utf16_slice(&reason, 1000)),
                Err(RowError::Other(error)) => return Err(error),
            }
        };
        let left_out = memo.left_out.take();
        match &outcome {
            Ok(_) => {
                written += 1;
                let now = by_kind.get(&kind).and_then(Value::as_f64).unwrap_or(0.0);
                by_kind.insert(kind.clone(), z::number_value(now + 1.0));
            }
            Err(_) => skipped += 1,
        }
        let (word, reason, out) = match &outcome {
            Ok(out) => ("written", left_out, Some(madops_base::json::stringify(out))),
            Err(reason) => ("skipped", Some(reason.clone()), None),
        };
        db.query(
            "UPDATE platform_import_rows SET outcome = $4, reason = $5, written = $6::jsonb, data = NULL
            WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND import_id = $2 AND position = $3",
            &[Param::from(imp.sub_account_id.clone()), Param::from(imp.id.as_str()), Param::from(position), Param::from(word), Param::from(reason), Param::from(out)],
        )
        .await?;
    }
    let more = rows(
        db,
        "SELECT EXISTS (SELECT 1 FROM platform_import_rows WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND import_id = $2 AND outcome IS NULL) AS more",
        &[Param::from(imp.sub_account_id.clone()), Param::from(imp.id.as_str())],
    )
    .await?;
    let finished = more.first().and_then(|r| r.bool("more")) != Some(true);
    let now = iso_ms(ctx.now());
    let mut data = imp.data.as_object().cloned().unwrap_or_default();
    let number = |key: &str| data.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let total_written = number("written") + written as f64;
    let total_skipped = number("skipped") + skipped as f64;
    data.insert("written".into(), z::number_value(total_written));
    data.insert("skipped".into(), z::number_value(total_skipped));
    data.insert("byKind".into(), Value::Object(by_kind));
    if finished {
        data.insert("status".into(), json!("finished"));
        data.insert("finishedAt".into(), json!(now));
    }
    let saved = save(&ctx, &imp, Value::Object(data)).await?;
    if !finished {
        ctx.activity.event(event(import_event(".continued"), &imp.id, import_id_data(&imp.id)));
    } else {
        let d = &saved.data;
        let mut data = import_id_data(&imp.id);
        if let Some(by) = match d.get("startedBy") {
            Some(Value::Null) => None,
            given => Some(given.cloned().unwrap_or(Value::Null)),
        } {
            let show = |key: &str| d.get(key).map_or_else(|| "undefined".to_owned(), |v| match v {
                Value::Number(n) => js_number(n.as_f64().unwrap_or(f64::NAN)),
                Value::String(s) => s.clone(),
                other => other.to_string(),
            });
            data.insert(
                "notify".into(),
                json!({
                    "userIds": [by],
                    "title": "Your history import finished",
                    "recordId": imp.id,
                    "recordKind": "import",
                    "body": format!("{} of {} rows from {} were imported; {} were skipped.", show("written"), show("total"), show("fileName"), show("skipped")),
                }),
            );
        }
        ctx.activity.event(event(IMPORT_FINISHED, &imp.id, data));
    }
    import_out(&ctx, &saved).await
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(imp) = find_here(&ctx, IMPORT_KIND, input["id"].as_str().unwrap_or(""), true, false).await? else { return Err(not_found().into()) };
    let status = imp.data.get("status").and_then(Value::as_str).unwrap_or("").to_owned();
    if status == "removed" {
        return Ok(kept(&ctx, import_out(&ctx, &imp).await?));
    }
    let api = imp.data.get("api").is_some();
    let now = ctx.now();
    let past = |at: &str| date_parse(at).is_some_and(|at| now > at + REMOVABLE_MS);
    let zone = place_zone(db_of(&ctx)?, &place_of(&ctx.tenant)?).await?;
    let day = |at: &str| date_parse(at).map(|at| date_of(at, &zone).into_string()).unwrap_or_default();
    if api && status == "stopped" {
        let started = imp.data.get("startedAt").and_then(Value::as_str).unwrap_or("");
        if past(started) {
            return Err(invalid("id", format!("An import can be removed as one batch only within 30 days; this one started on {}.", day(started))).into());
        }
        return remove_from_source(&ctx, &imp).await;
    }
    let finished_at = imp.data.get("finishedAt").and_then(Value::as_str);
    let Some(finished_at) = finished_at.filter(|_| status != "running") else {
        return Err(invalid("id", "This import is still running; remove it once it has finished.").into());
    };
    if past(finished_at) {
        return Err(invalid("id", format!("An import can be removed as one batch only within 30 days of finishing; this one finished on {}.", day(finished_at))).into());
    }
    if api {
        return remove_from_source(&ctx, &imp).await;
    }
    let written = rows(
        db_of(&ctx)?,
        "SELECT kind, written FROM platform_import_rows
          WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND import_id = $2 AND outcome = 'written' AND kind <> 'opt-out' ORDER BY position",
        &[Param::from(imp.sub_account_id.clone()), Param::from(imp.id.as_str())],
    )
    .await?;
    let mut ids: Vec<(&'static str, Vec<String>)> = Vec::new();
    for row in &written {
        let out = row.value("written");
        let Some(tool) = remover(&row.string("kind")) else { continue };
        let id = ["messageId", "bookingId", "paymentId"].iter().find_map(|k| out.get(*k).filter(|v| !v.is_null()));
        let Some(id) = id.and_then(Value::as_str) else { continue };
        match ids.iter_mut().find(|(t, _)| *t == tool) {
            Some((_, list)) => list.push(id.to_owned()),
            None => ids.push((tool, vec![id.to_owned()])),
        }
    }
    for (tool, all) in &ids {
        for (n, chunk) in all.chunks(REMOVE_CHUNK).enumerate() {
            let result = ctx
                .tools()
                .call_with(tool, json!({ "ids": chunk }), NestedCallOptions { key: Some(format!("{tool}-{}", n * REMOVE_CHUNK)), ..NestedCallOptions::default() })
                .await?;
            if let Err(error) = result.into_result() {
                let message = format!("Nothing was removed: {}", error.message);
                return Err(ToolError { message, ..error }.into());
            }
        }
    }
    let mut data = imp.data.as_object().cloned().unwrap_or_default();
    data.insert("status".into(), json!("removed"));
    data.insert("removedAt".into(), json!(iso_ms(ctx.now())));
    let saved = save(&ctx, &imp, Value::Object(data)).await?;
    import_out(&ctx, &saved).await
}

fn js_slice_index(at: f64, len: usize) -> usize {
    let at = if at.is_nan() { 0.0 } else { at.trunc() };
    if at < 0.0 { (len as f64 + at).max(0.0) as usize } else { at.min(len as f64) as usize }
}

async fn list_imports(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let here = ctx.tenant.sub_account_id.clone();
    let mut all: Vec<PlatformObject> = list_all(db_of(&ctx)?, IMPORT_KIND).await?.into_iter().filter(|i| i.sub_account_id == here).collect();
    all.reverse();
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(20.0);
    let offset = match input.get("cursor").and_then(Value::as_str) {
        None => 0.0,
        Some(cursor) => z::string_to_number(cursor),
    };
    let offset = if offset.is_nan() || offset == 0.0 { 0.0 } else { offset };
    let start = js_slice_index(offset, all.len());
    let end = js_slice_index(offset + limit, all.len());
    let mut imports = Vec::new();
    for imp in all.iter().take(end).skip(start) {
        imports.push(import_out(&ctx, imp).await?);
    }
    let next = offset + limit;
    Ok(json!({ "imports": imports, "cursor": if next < all.len() as f64 { json!(js_number(next)) } else { Value::Null } }))
}

pub fn tools() -> Vec<Tool> {
    let run_calls = unique(&[&WRITERS, &RUN_CALLS]);
    let removers = ["conversations.history.remove", "conversations.history.remove", "calendars.history.remove", "payments.history.remove", "payments.history.remove"];
    let remove_calls = unique(&[&removers, &REMOVE_CALLS]);
    vec![
        platform_tool(Tool {
            name: "imports.start",
            title: "Start importing history",
            description: "Brings another platform's history into this Sub-account: past messages, calls, appointments, payments, orders and opt-outs, each with its own date. The file is JSON (format \"history\", version 1: messages, calls, bookings, payments, orders and optOuts lists) or CSV with a type column. Rows are written in the background as the Import, which sends, charges and books nothing and starts no workflow; imports.get shows the progress and the rows skipped, with why. Imported opt-outs hold at once. The same file again answers the import it started, until that is removed. A finished import can be removed as one batch within 30 days (imports.remove).",
            input: z::object([
                ("file", z::object([("name", z::string().trim().min(1).max(255)), ("contentBase64", z::string().min(1))])),
                ("source", z::string().trim().min(1).max(200).optional()),
            ]),
            output: import_schema(),
            scope: ToolScope::SubAccount,
            tables: vec!["platform_objects", "platform_import_rows"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("Remove a finished import with imports.remove: what it wrote goes to the trash."),
            permission: Permission { module: "settings", action: RoleAction::ManageSettings },
            examples: vec![json!({ "file": { "name": "history.json", "contentBase64": EXAMPLE_FILE } })],
            handler: handler(start),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "imports.get",
            title: "Read an import of history",
            description: "An import of history: whether it is running, finished or removed, how many rows it wrote of each kind, the first rows it skipped with why, and until when it can be removed.",
            input: z::object([("id", id())]),
            output: import_schema(),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "settings", action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(get),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "imports.list",
            title: "List imports of history",
            description: "The imports of history in this Sub-account, newest first, each as imports.get reads it: running, finished or removed, what it wrote and skipped, and until when it can be removed.",
            input: z::object([("cursor", z::string().max(20).optional()), ("limit", z::coerce_number().int().min(1).max(50).optional())]),
            output: z::object([("imports", z::array(import_schema())), ("cursor", z::string().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "settings", action: RoleAction::View },
            examples: vec![json!({})],
            handler: handler(list_imports),
            ..defaults()
        }),
        platform_tool(Tool {
            name: IMPORT_TOOL,
            title: "Write the next rows of an import",
            description: "The Import's own work, which the engine hands it: writes the next rows of its file through the modules that keep each kind, as the Import (history only), skipping a row a module refuses with its reason, and goes on until none waits.",
            input: z::object([("eventId", z::uuid()), ("type", z::string().min(1)), ("recordKind", z::string().min(1).nullable()), ("recordId", z::uuid().nullable())]),
            output: import_schema(),
            scope: ToolScope::SubAccount,
            tables: vec!["platform_objects", "platform_import_rows", "platform_import_links"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("Remove the finished import with imports.remove: what it wrote goes to the trash."),
            principals: vec![PrincipalKind::Import],
            history: true,
            permission: Permission { module: "settings", action: RoleAction::Create },
            calls: Some(Calls::Only(run_calls)),
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": import_event(".continued"), "recordKind": IMPORT_KIND, "recordId": EXAMPLE_ID })],
            handler: handler(run),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "imports.remove",
            title: "Remove an imported batch",
            description: "Takes back a finished import as one batch, within 30 days of its finish: the messages, calls, appointments, payments and orders it wrote go to their modules' trash, and nothing is sent. Opt-outs it recorded stay, as a withdrawal is only ever lifted by the person; Contacts a history file added stay too. An import from another CRM (imports.sources.start) takes back everything it added: its Contacts, Companies, Opportunities, notes, tasks and appointments go to the trash, and the past messages and calls it brought, with their recordings, and the pipelines, calendars, custom fields and custom values it made are deleted; what it only updated keeps the update, which the Activity log can undo.",
            input: z::object([("id", id())]),
            output: import_schema(),
            scope: ToolScope::SubAccount,
            tables: vec!["platform_objects", "platform_import_links"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("What was removed can be brought back from each module's trash."),
            permission: Permission { module: "settings", action: RoleAction::ManageSettings },
            calls: Some(Calls::Only(remove_calls)),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(remove),
            ..defaults()
        }),
    ]
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::context::{CallResult, Ctx, NestedCallOptions};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::record::not_found;
use madops_base::shared::phone::is_e164;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::util::{Row, str_of};

pub async fn call_tool(
    ctx: &Ctx,
    name: &str,
    input: Value,
    key: Option<&str>,
) -> Result<CallResult, Error> {
    match key {
        None => ctx.tools().call(name, input).await,
        Some(key) => {
            ctx.tools()
                .call_with(
                    name,
                    input,
                    NestedCallOptions {
                        key: Some(key.to_owned()),
                        ..NestedCallOptions::default()
                    },
                )
                .await
        }
    }
}

pub async fn must_call(ctx: &Ctx, name: &str, input: Value) -> Result<Value, Error> {
    Ok(call_tool(ctx, name, input, None).await?.into_result()?)
}

pub fn code_of(result: &CallResult) -> Option<ErrorCode> {
    match result {
        CallResult::Err(e) => Some(e.code),
        CallResult::Ok { .. } => None,
    }
}

pub fn data_of(result: &CallResult) -> Value {
    result.data().cloned().unwrap_or(Value::Null)
}

pub const WHATSAPP_CALLS: &str = "phone.whatsapp-numbers.add";

pub async fn take_whatsapp_calls(
    ctx: &Ctx,
    id: &str,
    number: &str,
    name: &str,
) -> Result<(), Error> {
    call_tool(
        ctx,
        WHATSAPP_CALLS,
        json!({ "channelAccountId": id, "number": number, "name": name }),
        None,
    )
    .await?;
    Ok(())
}

pub const SMS_ESTIMATE: &str = "phone.sms.estimate";

#[derive(Clone, Debug, Default)]
pub struct SmsVerdict {
    pub footer: Option<String>,
    pub lookup: Option<String>,
    pub refuse: Option<String>,
    pub stop: Option<Value>,
}

fn opt_string(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn present(value: Option<&Value>) -> Option<Value> {
    value.filter(|v| !v.is_null()).cloned()
}

pub async fn sms_verdict(ctx: &Ctx, input: Value) -> Result<SmsVerdict, Error> {
    let result = call_tool(ctx, SMS_ESTIMATE, input, None).await?;
    let Some(data) = result.data() else {
        return Ok(SmsVerdict::default());
    };
    let footer = opt_string(data.get("footer"));
    Ok(SmsVerdict {
        footer: footer.filter(|f| !madops_base::shared::js::trim(f).is_empty()),
        stop: present(data.get("stop")),
        lookup: opt_string(data.get("lookup")),
        refuse: opt_string(data.get("refuse")),
    })
}

pub async fn calls_only(ctx: &Ctx, channel_account_id: &str) -> Result<(), Error> {
    let result = call_tool(
        ctx,
        SMS_ESTIMATE,
        json!({ "body": "", "channelAccountId": channel_account_id }),
        None,
    )
    .await?;
    if let CallResult::Err(e) = result {
        if e.code == ErrorCode::InvalidInput {
            return Err(e.into());
        }
    }
    Ok(())
}

pub const PHONE_LOOKUP: &str = "phone-lookups.run";
pub const EMAIL_RETRY: &str = "email.retry";

pub async fn look_up_phone(ctx: &Ctx, contact_id: &str, phone: &str) -> Result<bool, Error> {
    Ok(call_tool(
        ctx,
        PHONE_LOOKUP,
        json!({ "contactId": contact_id, "phone": phone }),
        None,
    )
    .await?
    .ok())
}

pub async fn texting_number(
    ctx: &Ctx,
    contact_id: &str,
    to: Option<&str>,
    replies: bool,
) -> Result<Option<String>, Error> {
    let mut input = Map::new();
    input.insert("body".into(), json!(""));
    input.insert("contactId".into(), json!(contact_id));
    if let Some(to) = to {
        input.insert("to".into(), json!(to));
    }
    if replies {
        input.insert("replies".into(), json!(true));
    }
    let result = call_tool(ctx, SMS_ESTIMATE, Value::Object(input), None).await?;
    let Some(data) = result.data() else {
        return Ok(None);
    };
    Ok(data
        .get("from")
        .and_then(|f| f.get("channelAccountId"))
        .and_then(Value::as_str)
        .map(str::to_owned))
}

pub const SMS_INBOUND: &str = "phone.sms.inbound";

pub async fn text_screen(
    ctx: &Ctx,
    channel_account_id: &str,
    from: &str,
) -> Result<(bool, Option<String>), Error> {
    let result = call_tool(
        ctx,
        SMS_INBOUND,
        json!({ "channelAccountId": channel_account_id, "from": from }),
        None,
    )
    .await?;
    let Some(data) = result.data() else {
        return Ok((false, None));
    };
    Ok((
        data.get("blocked") == Some(&Value::Bool(true)),
        opt_string(data.get("fromUser")),
    ))
}

fn unless_unknown(result: CallResult) -> Result<(), Error> {
    match result {
        CallResult::Err(e) if e.code != ErrorCode::UnknownTool => Err(e.into()),
        _ => Ok(()),
    }
}

pub async fn forwarded_reply(
    ctx: &Ctx,
    channel_account_id: &str,
    from: &str,
    body: &str,
) -> Result<(), Error> {
    unless_unknown(
        call_tool(
            ctx,
            "phone.texts.reply",
            json!({ "channelAccountId": channel_account_id, "from": from, "body": body }),
            None,
        )
        .await?,
    )
}

pub async fn forward_text(ctx: &Ctx, input: Value) -> Result<(), Error> {
    unless_unknown(call_tool(ctx, "phone.texts.forward", input, None).await?)
}

pub type ContactInfo = Row;

pub async fn contact_of(ctx: &Ctx, id: &str) -> Result<Option<ContactInfo>, Error> {
    match call_tool(ctx, "contacts.get", json!({ "id": id }), None).await? {
        CallResult::Ok {
            data: Value::Object(map),
            ..
        } => Ok(Some(map)),
        CallResult::Ok { .. } => Ok(Some(Map::new())),
        CallResult::Err(e) if e.code == ErrorCode::NotFound => Ok(None),
        CallResult::Err(e) => Err(e.into()),
    }
}

pub struct ContactLooks {
    pub version: Value,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub photo_file_id: Option<String>,
}

pub async fn contact_looks_of(ctx: &Ctx, id: &str) -> Result<Option<ContactLooks>, Error> {
    let data = match call_tool(ctx, "contacts.get", json!({ "id": id }), None).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(e) if e.code == ErrorCode::NotFound => return Ok(None),
        CallResult::Err(e) => return Err(e.into()),
    };
    Ok(Some(ContactLooks {
        version: data.get("version").cloned().unwrap_or(Value::Null),
        first_name: opt_string(data.get("firstName")),
        last_name: opt_string(data.get("lastName")),
        photo_file_id: opt_string(data.get("photoFileId")),
    }))
}

pub async fn name_contact(
    ctx: &Ctx,
    id: &str,
    version: &Value,
    first_name: Option<&str>,
    last_name: Option<&str>,
    purpose: &str,
) -> Result<Option<Value>, Error> {
    let input = json!({ "id": id, "version": version, "firstName": first_name.unwrap_or(""), "lastName": last_name });
    let result = call_tool(ctx, "contacts.update", input, Some(purpose)).await?;
    Ok(result
        .data()
        .map(|d| d.get("version").cloned().unwrap_or(Value::Null)))
}

pub async fn picture_contact(
    ctx: &Ctx,
    id: &str,
    version: &Value,
    file_name: &str,
    content_type: &str,
    content_base64: &str,
) -> Result<bool, Error> {
    let filed = call_tool(
        ctx,
        "records.files.upload",
        json!({ "recordId": id, "name": file_name, "contentType": content_type, "contentBase64": content_base64 }),
        Some("network-picture-file"),
    )
    .await?;
    let Some(file) = filed.data() else {
        return Ok(false);
    };
    let set = call_tool(
        ctx,
        "contacts.update",
        json!({ "id": id, "version": version, "photoFileId": file.get("id") }),
        Some("network-picture"),
    )
    .await?;
    if set.ok() {
        return Ok(true);
    }
    let mut error = ToolError::new(
        ErrorCode::OperationInProgress,
        "The Contact changed while the network's picture of them was filed. Retry.",
    );
    error.retry_after_seconds = Some(1);
    Err(error.into())
}

pub const ADDRESSES: &str = "contacts.addresses.get";

pub async fn reach_of(ctx: &Ctx, contact: &ContactInfo) -> Result<ContactInfo, Error> {
    let id = contact.get("id").cloned().unwrap_or(Value::Null);
    let all = match call_tool(ctx, ADDRESSES, json!({ "id": id }), None).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(e) if e.code == ErrorCode::NotFound => return Err(not_found().into()),
        CallResult::Err(e) => return Err(e.into()),
    };
    let mut out = contact.clone();
    let field = |key: &str| all.get(key).cloned();
    out.insert("email".into(), field("email").unwrap_or(Value::Null));
    out.insert("phone".into(), field("phone").unwrap_or(Value::Null));
    for key in ["emails", "phones", "handles"] {
        out.insert(
            key.into(),
            field(key)
                .filter(|v| !v.is_null())
                .unwrap_or_else(|| json!([])),
        );
    }
    out.insert(
        "timeZone".into(),
        field("timeZone")
            .filter(|v| !v.is_null())
            .unwrap_or(Value::Null),
    );
    Ok(out)
}

pub const PERSONALIZE: &str = "links.personalize";

pub async fn personalized(ctx: &Ctx, text: &str, contact_id: &str) -> Result<String, Error> {
    if !text.contains("/go/") {
        return Ok(text.to_owned());
    }
    let result = call_tool(
        ctx,
        PERSONALIZE,
        json!({ "text": text, "contactId": contact_id }),
        None,
    )
    .await?;
    Ok(result
        .data()
        .and_then(|d| d.get("text"))
        .and_then(Value::as_str)
        .map_or_else(|| text.to_owned(), str::to_owned))
}

pub const USER_GET: &str = "users.get";
pub const EMAIL_TEST: &str = "email.tests.send";

pub async fn own_address(ctx: &Ctx, user_id: &str) -> Result<Option<String>, Error> {
    let result = call_tool(ctx, USER_GET, json!({ "id": user_id }), None).await?;
    Ok(result
        .data()
        .and_then(|d| d.get("email"))
        .and_then(Value::as_str)
        .filter(|e| !e.is_empty())
        .map(str::to_owned))
}

pub async fn send_test_email(ctx: &Ctx, to: &str, subject: &str, text: &str) -> Result<(), Error> {
    call_tool(
        ctx,
        EMAIL_TEST,
        json!({ "to": [to], "subject": subject, "text": text }),
        None,
    )
    .await?
    .into_result()?;
    Ok(())
}

pub const USERS_HELD: &str = "users.addresses.held";

pub async fn users_own(ctx: &Ctx, address: &str) -> Result<bool, Error> {
    let result = call_tool(ctx, USERS_HELD, json!({ "address": address }), None).await?;
    Ok(result.data().and_then(|d| d.get("held")) == Some(&Value::Bool(true)))
}

pub fn users_own_address() -> ToolError {
    ToolError::not_found(
        "That address is one of this Sub-account's own Users', so no Contact is made from what it sent.",
    )
}

pub fn own_number() -> ToolError {
    ToolError::not_found("That number is one of this Sub-account's own, so no Contact or conversation is made from what it sent.")
}

pub async fn contacts_with(ctx: &Ctx, field: &str, value: &str) -> Result<Vec<ContactInfo>, Error> {
    let data = call_tool(ctx, "contacts.list", json!({ "filter": { "field": field, "op": "is", "value": value }, "limit": 20, "count": false }), None).await?.into_result()?;
    Ok(match data.get("contacts") {
        Some(Value::Array(items)) => items
            .iter()
            .map(|c| match c {
                Value::Object(m) => m.clone(),
                _ => Map::new(),
            })
            .collect(),
        _ => Vec::new(),
    })
}

fn normal_address(address: &str) -> String {
    madops_base::shared::js::to_lower(madops_base::shared::js::trim(address))
}

pub fn is_own_address(contact: &ContactInfo, address: &str) -> bool {
    let mut all: Vec<&Value> = vec![
        contact.get("email").unwrap_or(&Value::Null),
        contact.get("phone").unwrap_or(&Value::Null),
    ];
    for (list, key) in [
        ("emails", "value"),
        ("phones", "value"),
        ("handles", "value"),
    ] {
        if let Some(Value::Array(items)) = contact.get(list) {
            all.extend(items.iter().map(|i| i.get(key).unwrap_or(&Value::Null)));
        }
    }
    let wanted = normal_address(address);
    all.iter()
        .any(|own| matches!(own, Value::String(s) if !s.is_empty() && normal_address(s) == wanted))
}

#[derive(Clone, Debug)]
pub struct ConsentDecision {
    pub allowed: bool,
    pub message: String,
    pub fix: Option<String>,
}

pub async fn consent_for(
    ctx: &Ctx,
    contact_id: Option<&str>,
    destination: Option<&Value>,
    channel: &str,
    purpose: &str,
) -> Result<ConsentDecision, Error> {
    let mut input = Map::new();
    if let Some(id) = contact_id {
        input.insert("contactId".into(), json!(id));
    }
    if let Some(d) = destination {
        input.insert("destination".into(), d.clone());
    }
    input.insert("channel".into(), json!(channel));
    input.insert("purpose".into(), json!(purpose));
    match call_tool(ctx, "consent.check", Value::Object(input), None).await? {
        CallResult::Err(e) => Ok(ConsentDecision {
            allowed: false,
            message: format!(
                "Not sent: the consent check could not run ({}), and nothing is sent without it.",
                e.message
            ),
            fix: None,
        }),
        CallResult::Ok { data, .. } => Ok(ConsentDecision {
            allowed: data.get("allowed") == Some(&Value::Bool(true)),
            message: data
                .get("message")
                .filter(|v| !v.is_null())
                .map(str_of)
                .unwrap_or_default(),
            fix: opt_string(data.get("fix")),
        }),
    }
}

const PHONE_REACH: [&str; 4] = ["sms", "mms", "whatsapp", "call"];

pub fn consent_channel(channel: &str) -> &str {
    if channel == "mms" { "sms" } else { channel }
}

static EMAIL_LIKE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[^\s@]+@[^\s@]+$").expect("pattern"));

pub fn destination_for(channel: &str, address: &str) -> Value {
    if PHONE_REACH.contains(&channel) {
        return json!({ "phone": address });
    }
    if channel == "email" {
        return json!({ "email": madops_base::shared::js::to_lower(address) });
    }
    if is_e164(address) {
        return json!({ "phone": address });
    }
    if EMAIL_LIKE.is_match(address) {
        return json!({ "email": madops_base::shared::js::to_lower(address) });
    }
    json!({ "handle": { "channel": consent_channel(channel), "value": address } })
}

pub const MAY_OPT_OUT: &str = "It starts with an opt-out word but says more, so nothing was opted out. If they want no more messages, turn on Do Not Disturb.";

#[derive(Clone, Debug)]
pub struct ConsentReading {
    pub who: Map<String, Value>,
    pub words: String,
    pub reply: Value,
}

pub async fn consent_read(
    ctx: &Ctx,
    contact_id: &str,
    channel: &str,
    from: &str,
    body: &str,
    at: &str,
    carrier: Option<&str>,
) -> Result<Option<ConsentReading>, Error> {
    let words = madops_base::shared::js::trim(body).to_owned();
    if words.is_empty() && carrier.is_none() {
        return Ok(None);
    }
    let destination = destination_for(channel, from);
    let channel = consent_channel(channel);
    let reply_text = if words.is_empty() {
        carrier.unwrap_or("").to_owned()
    } else {
        words.clone()
    };
    let mut input = Map::new();
    input.insert("contactId".into(), json!(contact_id));
    input.insert("destination".into(), destination.clone());
    input.insert("channel".into(), json!(channel));
    input.insert(
        "reply".into(),
        json!(madops_base::shared::js::slice(&reply_text, 0, Some(2000))),
    );
    if let Some(carrier) = carrier {
        input.insert(
            "carrier".into(),
            json!(if carrier == "STOP" {
                "opt-out"
            } else {
                "opt-in"
            }),
        );
    }
    let read = call_tool(ctx, "consent.replies.read", Value::Object(input), None).await?;
    let CallResult::Ok { data, .. } = read else {
        return Ok(None);
    };
    let mut who = Map::new();
    who.insert("contactId".into(), json!(contact_id));
    who.insert("destination".into(), destination);
    who.insert("channel".into(), json!(channel));
    who.insert("at".into(), json!(at));
    Ok(Some(ConsentReading {
        who,
        words,
        reply: data,
    }))
}

pub const PRIVATE_REPLY_WORDS: &str = "An email reply in a private mailbox";

fn with(base: &Map<String, Value>, more: &[(&str, Value)], said: Option<&str>) -> Value {
    let mut out = base.clone();
    for (k, v) in more {
        out.insert((*k).to_owned(), v.clone());
    }
    if let Some(words) = said {
        out.insert("words".into(), json!(words));
    }
    Value::Object(out)
}

pub async fn consent_apply(
    ctx: &Ctx,
    reading: &ConsentReading,
    private_mail: bool,
) -> Result<(), Error> {
    let who = &reading.who;
    let reply = &reading.reply;
    let words = if private_mail {
        None
    } else {
        Some(reading.words.as_str())
    };
    let meaning = reply.get("meaning").and_then(Value::as_str).unwrap_or("");
    if meaning == "opt-out" {
        if let Some(Value::Array(purposes)) = reply.get("withdraws") {
            for purpose in purposes {
                call_tool(
                    ctx,
                    "consent.withdraw",
                    with(
                        who,
                        &[
                            ("kind", json!("opt-out")),
                            ("purpose", purpose.clone()),
                            ("method", json!("keyword")),
                        ],
                        words,
                    ),
                    None,
                )
                .await?;
            }
        }
        if reply.get("everyPurpose") == Some(&Value::Bool(true)) {
            call_tool(
                ctx,
                "consent.withdraw",
                with(
                    who,
                    &[
                        ("kind", json!("opt-out")),
                        ("everyPurpose", json!(true)),
                        ("method", json!("keyword")),
                    ],
                    words,
                ),
                None,
            )
            .await?;
        }
        if reply.get("blocksTexts") == Some(&Value::Bool(true)) {
            call_tool(
                ctx,
                "consent.withdraw",
                with(
                    who,
                    &[
                        ("kind", json!("carrier-block")),
                        ("method", json!("keyword")),
                    ],
                    words,
                ),
                None,
            )
            .await?;
        }
    } else if meaning == "opt-in" {
        if madops_base::js::truthy(reply.get("carrierBlocked").unwrap_or(&Value::Null)) {
            call_tool(
                ctx,
                "consent.record",
                with(
                    who,
                    &[
                        ("kind", json!("carrier-unblock")),
                        ("source", json!("keyword")),
                    ],
                    words,
                ),
                None,
            )
            .await?;
        }
        call_tool(
            ctx,
            "consent.confirm",
            with(
                who,
                &[("reply", json!(words.unwrap_or(PRIVATE_REPLY_WORDS)))],
                None,
            ),
            None,
        )
        .await?;
    }
    Ok(())
}

pub const MEDIA_FILE: &str = "media.files.get";
pub const MEDIA_CONTENT: &str = "media.files.content";

pub struct LibraryFile {
    pub file_name: String,
    pub content_type: String,
    pub content: Vec<u8>,
}

pub async fn library_file(
    ctx: &Ctx,
    id: &str,
    path: &str,
    check: &(dyn Fn(&str, usize) -> Result<(), Error> + Sync),
) -> Result<LibraryFile, Error> {
    let gone = || -> Error {
        ToolError::invalid("There is no such file in the media library.")
            .with_field(path, "Not in the media library.")
            .setup_problem()
            .into()
    };
    let file = match call_tool(ctx, MEDIA_FILE, json!({ "id": id }), None).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(e) if e.code == ErrorCode::NotFound => return Err(gone()),
        CallResult::Err(e) => return Err(e.into()),
    };
    let size = file
        .get("size")
        .and_then(Value::as_f64)
        .map_or(0, |n| n as usize);
    check(
        file.get("contentType")
            .and_then(Value::as_str)
            .unwrap_or(""),
        size,
    )?;
    let data = match call_tool(ctx, MEDIA_CONTENT, json!({ "id": id }), None).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(e) if e.code == ErrorCode::NotFound => return Err(gone()),
        CallResult::Err(e) => return Err(e.into()),
    };
    let content = madops_base::js::node_base64(
        data.get("contentBase64")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let content_type = str_of(data.get("contentType").unwrap_or(&Value::Null));
    check(&content_type, content.len())?;
    Ok(LibraryFile {
        file_name: str_of(data.get("name").unwrap_or(&Value::Null)),
        content_type,
        content,
    })
}

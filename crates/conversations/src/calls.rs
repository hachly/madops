// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::context::{CallResult, Ctx, NestedCallOptions};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::record::{HEARD_NAME, not_found};
use madops_base::shared::is_email_shaped;
use madops_base::shared::js::trim;
use madops_base::shared::person_name::SplitName;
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

pub async fn call_with_heard_name(ctx: &Ctx, name: &str, input: Value, key: Option<&str>) -> Result<CallResult, Error> {
    let options = NestedCallOptions { key: key.map(str::to_owned), visitor_field_keys: Some(vec![HEARD_NAME.to_owned()]), ..NestedCallOptions::default() };
    ctx.tools().call_with(name, input, options).await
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
    let Some(data) = call_tool(ctx, SMS_ESTIMATE, input, None).await?.answered()? else {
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
pub const EMAIL_SENDER: &str = "email-senders.pick";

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
    .await?
    .answered()?;
    let Some(data) = result else {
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
    contact_in(ctx, id, false).await
}

pub async fn contact_in(ctx: &Ctx, id: &str, trashed: bool) -> Result<Option<ContactInfo>, Error> {
    match call_tool(ctx, "contacts.get", json!({ "id": id, "trashed": trashed }), None).await? {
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
    pub handles: Vec<Value>,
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
        handles: data.get("handles").and_then(Value::as_array).cloned().unwrap_or_default(),
    }))
}

pub async fn name_contact(ctx: &Ctx, id: &str, version: &Value, name: &Value) -> Result<Option<Value>, Error> {
    let mut input = json!({ "id": id, "version": version });
    for (key, value) in name.as_object().into_iter().flatten() {
        input[key] = value.clone();
    }
    let key = if name["handle"].is_object() && name.get("firstName").is_none() { format!("network-username:{version}") } else { format!("network-name:{id}") };
    let result = call_with_heard_name(ctx, "contacts.update", input, Some(&key)).await?;
    Ok(result.data().map(|d| d.get("version").cloned().unwrap_or(Value::Null)))
}

pub fn nameless(first_name: Option<&str>, last_name: Option<&str>) -> bool {
    [first_name, last_name].iter().all(|name| name.is_none_or(|name| trim(name).is_empty()))
}

pub async fn nameless_contact(ctx: &Ctx, id: &str) -> Result<Option<ContactInfo>, Error> {
    let read = call_tool(ctx, "contacts.get", json!({ "id": id }), None).await?;
    let blank = |contact: &&ContactInfo| {
        let held = |key: &str| contact.get(key).and_then(Value::as_str);
        nameless(held("firstName"), held("lastName"))
    };
    Ok(read.data().and_then(Value::as_object).filter(blank).cloned())
}

pub async fn name_nameless(ctx: &Ctx, id: &str, name: &SplitName, from: Option<&str>) -> Result<(), Error> {
    let Some(contact) = nameless_contact(ctx, id).await? else { return Ok(()) };
    if from.is_none_or(|from| is_own_address(&contact, from)) {
        name_contact(ctx, id, contact.get("version").unwrap_or(&Value::Null), &json!(name)).await?;
    }
    Ok(())
}

pub async fn keep_own_phone(ctx: &Ctx, id: &str, phone: &str) -> Result<(), Error> {
    if !contacts_with(ctx, "phone", phone).await?.is_empty() {
        return Ok(());
    }
    let read = call_tool(ctx, "contacts.get", json!({ "id": id }), None).await?;
    let Some(contact) = read.data() else { return Ok(()) };
    let mut phones: Vec<Value> = contact["phones"].as_array().into_iter().flatten().map(|p| json!({ "value": p["value"], "primary": p["primary"] })).collect();
    phones.push(json!({ "value": phone }));
    call_tool(ctx, "contacts.update", json!({ "id": id, "phones": phones }), Some("own-phone")).await?;
    Ok(())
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

pub async fn reach_of(ctx: &Ctx, contact: &ContactInfo, trashed: bool) -> Result<ContactInfo, Error> {
    let id = contact.get("id").cloned().unwrap_or(Value::Null);
    let all = match call_tool(ctx, ADDRESSES, json!({ "id": id, "trashed": trashed }), None).await? {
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
    if !text.contains("/go/") && !text.contains("/links/") {
        return Ok(text.to_owned());
    }
    let result = call_tool(
        ctx,
        PERSONALIZE,
        json!({ "text": text, "contactId": contact_id }),
        None,
    )
    .await?
    .answered()?;
    Ok(result
        .as_ref()
        .and_then(|d| d.get("text"))
        .and_then(Value::as_str)
        .map_or_else(|| text.to_owned(), str::to_owned))
}

pub const VERIFY_NEEDED: &str = "live-ai-agents.verify.needed";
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
    let held = call_tool(ctx, USERS_HELD, json!({ "address": address }), None).await?.answered_or(&[ErrorCode::Forbidden])?;
    Ok(held.as_ref().and_then(|d| d.get("held")) == Some(&Value::Bool(true)))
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

pub fn normal_address(address: &str) -> String {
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

pub fn reached_at(contact: &ContactInfo, to: &str) -> ContactInfo {
    let mut out = contact.clone();
    if !is_own_address(contact, to) && (is_e164(to) || is_email_shaped(to)) {
        out.insert("timeZone".into(), Value::Null);
        out.insert("address".into(), Value::Null);
        out.insert("phone".into(), if is_e164(to) { json!(to) } else { Value::Null });
    }
    out
}

#[derive(Clone, Debug)]
pub struct ConsentDecision {
    pub allowed: bool,
    pub message: String,
    pub fix: Option<String>,
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(transparent)]
pub struct SentTo<'a> {
    pub id: &'a str,
    #[serde(skip)]
    pub trashed: bool,
}

pub async fn consent_for(
    ctx: &Ctx,
    contact: Option<SentTo<'_>>,
    destination: Option<&Value>,
    channel: &str,
    purpose: &str,
) -> Result<ConsentDecision, Error> {
    let mut input = Map::new();
    if let Some(contact) = contact {
        input.insert("contactId".into(), json!(contact.id));
        input.insert("trashed".into(), json!(contact.trashed));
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
    if channel == "live-chat" || (channel == "whatsapp" && crate::tools::messages::is_bsuid(address)) {
        return json!({ "handle": { "channel": channel, "value": address } });
    }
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

pub const MAY_OPT_OUT: &str = "It may be an opt-out, but it was not recorded as one. If they want no more messages, turn on Do Not Disturb.";

#[derive(Clone, Debug)]
pub struct ConsentReading {
    pub who: Map<String, Value>,
    pub words: String,
    pub method: &'static str,
    pub reply: Value,
    refused: bool,
}

impl ConsentReading {
    pub fn opts_out(&self) -> bool {
        self.reply.get("meaning").and_then(Value::as_str) == Some("opt-out")
    }

    pub fn about_consent(&self) -> bool {
        self.refused || self.opts_out() || self.may_opt_out() || ["resumes", "unblocksTexts", "confirms"].iter().any(|key| self.reply.get(*key) == Some(&Value::Bool(true)))
    }

    pub fn may_opt_out(&self) -> bool {
        self.reply.get("startsWithOptOut") == Some(&Value::Bool(true)) || (self.refused && self.opts_out())
    }
}

pub async fn consent_read(
    ctx: &Ctx,
    contact_id: Option<&str>,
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
    let mut who = Map::new();
    if let Some(contact_id) = contact_id {
        who.insert("contactId".into(), json!(contact_id));
    }
    who.insert("destination".into(), destination);
    who.insert("channel".into(), json!(channel));
    let mut input = who.clone();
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
    let mut read = consent_call(ctx, "consent.replies.read", Value::Object(input.clone())).await?;
    let refused = read.is_none();
    if refused {
        input.remove("contactId");
        input.insert("destination".into(), json!({ "handle": { "channel": channel, "value": from } }));
        read = consent_call(ctx, "consent.replies.read", Value::Object(input)).await?;
    }
    who.insert("at".into(), json!(at));
    Ok(read.map(|reply| ConsentReading { who, words, method: "keyword", reply, refused }))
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

async fn consent_call(ctx: &Ctx, name: &str, input: Value) -> Result<Option<Value>, Error> {
    match call_tool(ctx, name, input, None).await? {
        CallResult::Ok { data, .. } => Ok(Some(data)),
        CallResult::Err(e) if matches!(e.code, ErrorCode::Internal | ErrorCode::OperationInProgress) => Err(e.into()),
        CallResult::Err(e) => {
            ctx.services.report(&format!("{name} refused an inbound message, which was kept: {}", e.message));
            Ok(None)
        }
    }
}

pub async fn consent_apply(
    ctx: &Ctx,
    reading: &ConsentReading,
    private_mail: bool,
) -> Result<bool, Error> {
    if reading.refused {
        return Ok(true);
    }
    let mut kept = true;
    let who = &reading.who;
    let reply = &reading.reply;
    let words = if private_mail {
        None
    } else {
        Some(reading.words.as_str())
    };
    if reading.opts_out() {
        if let Some(Value::Array(purposes)) = reply.get("withdraws") {
            for purpose in purposes {
                kept &= consent_call(
                    ctx,
                    "consent.withdraw",
                    with(
                        who,
                        &[
                            ("kind", json!("opt-out")),
                            ("purpose", purpose.clone()),
                            ("method", json!(reading.method)),
                        ],
                        words,
                    ),
                )
                .await?
                .is_some();
            }
        }
        if reply.get("everyPurpose") == Some(&Value::Bool(true)) {
            kept &= consent_call(
                ctx,
                "consent.withdraw",
                with(
                    who,
                    &[
                        ("kind", json!("opt-out")),
                        ("everyPurpose", json!(true)),
                        ("method", json!(reading.method)),
                    ],
                    words,
                ),
            )
            .await?
            .is_some();
        }
        if reply.get("blocksTexts") == Some(&Value::Bool(true)) {
            kept &= consent_call(
                ctx,
                "consent.withdraw",
                with(
                    who,
                    &[
                        ("kind", json!("carrier-block")),
                        ("method", json!(reading.method)),
                    ],
                    words,
                ),
            )
            .await?
            .is_some();
        }
    } else if reply.get("meaning").and_then(Value::as_str) == Some("opt-in") {
        if reply.get("unblocksTexts") == Some(&Value::Bool(true)) {
            consent_call(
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
            )
            .await?;
        }
        if reply.get("resumes") == Some(&Value::Bool(true)) {
            consent_call(
                ctx,
                "consent.record",
                with(
                    who,
                    &[
                        ("purpose", json!("informational:conversation")),
                        ("source", json!("keyword")),
                        ("wording", json!("START")),
                        ("doubleOptIn", json!(false)),
                    ],
                    words,
                ),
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
    Ok(kept)
}

pub const MEDIA_FILE: &str = "media.files.get";
pub const MEDIA_CONTENT: &str = "media.files.content";

pub type FileSource = Option<(String, String)>;

pub struct LibraryFile {
    pub file_name: String,
    pub content_type: String,
    pub content: Vec<u8>,
    pub source: FileSource,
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
        source: None,
    })
}

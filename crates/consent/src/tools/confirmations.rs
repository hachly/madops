// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::context::{CallResult, Ctx, NestedCallOptions, kept};
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::js::encode_uri_component;
use madops_base::json::iso_ms;
use madops_base::kit::{LinkOutcome, RecipientLink, account_now, bearer_text, read_claims, sign_claims};
use madops_base::record::invalid;
use madops_base::runtime::CallOptions;
use madops_base::shared::links::{LinkPlace, link_origin};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Surface, Tool, ToolScope, UndoRule, handler, WhenPaused};
use madops_base::z;
use serde_json::{Value, json};

use crate::businesses::find_business;
use crate::contacts::Dest;
use crate::deps::{Deps, deps_of};
use crate::ledger::{Asked, CONFIRMATION_REQUESTED, ENTRY_KIND, EntryRow, Match, confirm_entry, confirmation_subject, entries_for, load_entry, standing_withdrawal};
use crate::schemas::id;
use crate::scope::{db_of, sub_of};
use crate::tools::ledger::informational_span;

pub const SEND_TOOL: &str = "consent.confirmation.send";
pub const CONFIRM_TOOL: &str = "consent.confirmation.confirm";
pub const CONFIRM_PATH: &str = "/consent/confirm";
const LINK_TTL_MS: f64 = 7.0 * 86_400_000.0;
const PURPOSE: &str = "informational:consent-confirmation";
const NOT_VALID: &str = "This confirmation link is not valid.";
const EXPIRED: &str = "This confirmation link has expired; sign up again to get a new one.";

struct Claims {
    sub_account_id: String,
    entry_id: String,
    at: f64,
}

fn claims_of(key: &[u8], token: &str) -> Option<Claims> {
    let claims = read_claims(key, token)?;
    let parts = claims.as_array()?;
    if parts.len() != 5 || parts[0].as_str() != Some("consent-confirm") {
        return None;
    }
    Some(Claims {
        sub_account_id: parts[2].as_str()?.to_owned(),
        entry_id: parts[3].as_str()?.to_owned(),
        at: parts[4].as_f64()?,
    })
}

async fn confirm_link(deps: &Deps, account_id: &str, sub_account_id: &str, entry_id: &str, at: i64) -> String {
    let host = deps.link_host();
    let place = LinkPlace { account_id: account_id.to_owned(), sub_account_id: Some(sub_account_id.to_owned()), brand_id: None };
    let origin = link_origin(host.as_deref(), &place, &deps.link_origin).await;
    let token = sign_claims(&deps.link_key, &json!(["consent-confirm", account_id, sub_account_id, entry_id, at]));
    format!("{origin}{CONFIRM_PATH}?token={}", encode_uri_component(&token))
}

fn match_of(entry: &EntryRow) -> Option<Value> {
    let from = json!({ "via": "form" });
    match entry.dest()? {
        Dest::Phone(phone) => Some(json!({ "phone": phone, "attribution": from })),
        Dest::Email(email) => Some(json!({ "email": email, "attribution": from })),
        Dest::Handle { .. } => Some(json!({ "attribution": from, "handle": entry.destination.as_ref().and_then(|d| d.get("handle")).cloned().unwrap_or(Value::Null) })),
    }
}

fn not_now(entry: Option<&EntryRow>) -> Option<&'static str> {
    let Some(entry) = entry else { return Some("The entry is gone.") };
    if entry.kind != "consent" || entry.recorded_by_kind != "visitor" {
        return Some("Only a visitor's consent box asks for confirmation this way.");
    }
    if !entry.awaiting_confirmation {
        return Some("The consent no longer waits for confirmation.");
    }
    if entry.erased {
        return Some("The person was erased.");
    }
    if entry.channel.is_none() || entry.destination.is_none() {
        return Some("The entry names no destination to ask.");
    }
    None
}

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = sub_of(&ctx.tenant)?;
    let entry_id = if input.get("recordKind").and_then(Value::as_str) == Some(ENTRY_KIND) { input.get("recordId").and_then(Value::as_str).map(str::to_owned) } else { None };
    let nothing = |skipped: String| Ok(kept(&ctx, json!({ "entryId": entry_id, "sent": false, "skipped": skipped })));
    let Some(entry_id) = entry_id.clone() else { return nothing("The event names no entry.".to_owned()) };
    let entry = load_entry(db, &place.account_id, &entry_id).await.ok().flatten();
    let why = not_now(entry.as_ref());
    let found = entry.as_ref().and_then(match_of);
    let (Some(entry), None, Some(found)) = (entry.as_ref().filter(|e| e.channel.is_some()), why, found) else {
        return nothing(why.unwrap_or("The entry names no destination to ask.").to_owned());
    };
    let channel = entry.channel.clone().unwrap_or_default();
    let wording = entry.evidence.get("confirmation").and_then(|c| c.get("requestWording")).filter(|w| madops_base::js::truthy(w)).cloned();
    let Some(wording) = wording else { return nothing("The entry keeps no request wording.".to_owned()) };
    let wording = match wording {
        Value::String(text) => text,
        other => other.to_string(),
    };
    let upserted = ctx.tools().call_with("contacts.upsert", found, NestedCallOptions { key: Some("contact".to_owned()), ..NestedCallOptions::default() }).await?;
    let contact_id = match upserted {
        CallResult::Ok { data, .. } => data.get("contact").and_then(|c| c.get("id")).cloned().unwrap_or(Value::Null),
        CallResult::Err(error) => return nothing(format!("No Contact holds the destination: {}", error.message)),
    };
    let email = channel == "email";
    let link = if email { Some(confirm_link(&deps, &place.account_id, &place.sub_account_id, &entry.id, ctx.now()).await) } else { None };
    let business = find_business(db, &place.account_id, &entry.sending_business_id, false).await?;
    let body = match &link {
        Some(link) => format!("{wording}\n\nOr confirm here: {link}"),
        None => wording,
    };
    let mut message = serde_json::Map::new();
    message.insert("contactId".to_owned(), contact_id);
    message.insert("channel".to_owned(), Value::String(channel.clone()));
    match entry.dest() {
        Some(Dest::Phone(phone)) => {
            message.insert("to".to_owned(), Value::String(phone));
        }
        Some(Dest::Email(address)) => {
            message.insert("to".to_owned(), Value::String(address));
        }
        _ => {}
    }
    if email {
        message.insert("subject".to_owned(), Value::String(confirmation_subject(business.as_ref().map_or("Please", |b| b.state.name.as_str()))));
        message.insert("system".to_owned(), link.as_ref().map_or_else(|| json!({}), |link| json!({ "action": { "label": "Confirm", "url": link } })));
    }
    message.insert("body".to_owned(), Value::String(body));
    message.insert("purpose".to_owned(), Value::String(PURPOSE.to_owned()));
    let sent = ctx
        .tools()
        .call_with("conversations.send", Value::Object(message), NestedCallOptions { key: Some(format!("request-{}", entry.id)), ..NestedCallOptions::default() })
        .await?;
    if let CallResult::Err(error) = sent {
        return nothing(error.message);
    }
    Ok(json!({ "entryId": entry_id, "sent": true, "skipped": null }))
}

async fn confirm(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = sub_of(&ctx.tenant)?;
    let token = input.get("token").and_then(Value::as_str).unwrap_or_default();
    let not_valid = || -> Error { invalid("token", NOT_VALID).into() };
    let Some(claims) = claims_of(&deps.link_key, token).filter(|c| c.sub_account_id == place.sub_account_id) else {
        return Err(not_valid());
    };
    let entry = load_entry(db, &place.account_id, &claims.entry_id).await.ok().flatten();
    let Some(entry) = entry.filter(|e| e.kind == "consent" && e.channel.is_some()) else { return Err(not_valid()) };
    let channel = entry.channel.clone().unwrap_or_default();
    let entries = entries_for(db, &place.account_id, &entry.sending_business_id, &Match { hashes: vec![entry.destination_hash.clone()], ..Match::default() }, None).await?;
    let asked = Asked { sub_account_id: &place.sub_account_id, channel: &channel, purpose: entry.purpose.as_deref().unwrap_or_default(), informational_span: informational_span(db, &place).await? };
    if standing_withdrawal(&entries, &asked).is_some_and(|stop| stop.at >= entry.at) {
        return Err(invalid("token", EXPIRED).into());
    }
    let confirmed_at = entry.evidence.get("confirmation").and_then(|c| c.get("confirmedAt")).filter(|c| madops_base::js::truthy(c)).cloned();
    if !entry.awaiting_confirmation {
        return match confirmed_at {
            Some(confirmed_at) => Ok(kept(&ctx, json!({ "entryId": entry.id, "confirmedAt": confirmed_at }))),
            None => Err(not_valid()),
        };
    }
    let now = ctx.now();
    if claims.at + LINK_TTL_MS <= now as f64 {
        return Err(invalid("token", EXPIRED).into());
    }
    let at = iso_ms(now);
    confirm_entry(&ctx, db, &place.account_id, &entry, &channel, "Confirmation link", &at).await?;
    Ok(json!({ "entryId": entry.id, "confirmedAt": at }))
}

pub fn confirm_recipient_link(platform: Platform, deps: Arc<Deps>) -> RecipientLink {
    RecipientLink {
        path: CONFIRM_PATH.into(),
        ask: "Confirm your sign-up".into(),
        choices: vec![("confirm".into(), "Confirm".into())],
        one_click: false,
        describe: None,
        act: Arc::new(move |_request, token, _choice| {
            let (platform, claims) = (platform.clone(), claims_of(&deps.link_key, &token));
            Box::pin(async move {
                let Some(claims) = claims else { return LinkOutcome { ok: false, said: NOT_VALID.into(), language: "en" } };
                let principal = Principal::new(PrincipalKind::System, "consent.confirmations");
                let Ok(Some(account_id)) = account_now(&platform.database, &claims.sub_account_id).await else { return LinkOutcome { ok: false, said: NOT_VALID.into(), language: "en" } };
                let tenant = TenantContext::new(account_id, Some(claims.sub_account_id), principal, 1);
                match platform.runtime().run(CONFIRM_TOOL, json!({ "token": token }), CallOptions::new(tenant, Surface::Rest)).await {
                    CallResult::Ok { .. } => LinkOutcome { ok: true, said: "You're confirmed".into(), language: "en" },
                    CallResult::Err(error) => LinkOutcome { ok: false, said: error.message, language: "en" },
                }
            })
        }),
    }
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: SEND_TOOL,
            title: "Send a visitor's double opt-in request",
            description: "The platform's own job: once a visitor's consent box records consent that waits for confirmation, sends the Sending business's request to the destination they typed, as the Sub-account, through conversations.send and its checks; an email's request carries a link that confirms it. Once per entry.",
            input: event_job_input(),
            output: z::object([("entryId", id().nullable()), ("sent", z::boolean()), ("skipped", z::string().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec!["messages", "message_dispatches"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A request sent cannot be taken back."),
            permission: Permission { module: "contacts", action: RoleAction::Edit },
            principals: vec![PrincipalKind::System],
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("It sends messages, which are never copied.") },
            on_events: vec![CONFIRMATION_REQUESTED],
            when_paused: Some(WhenPaused::Drop),
            platform_calls: vec!["contacts.upsert", "conversations.send"],
            examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": CONFIRMATION_REQUESTED, "recordKind": ENTRY_KIND, "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c" })],
            handler: handler(send),
            ..Tool::default()
        },
        Tool {
            name: CONFIRM_TOOL,
            title: "Confirm a double opt-in from its link",
            description: "For the link in a double opt-in request only (its signed token, served by the link host): the person's consent that waits for confirmation counts from now, with the link as their answer. The link lasts 7 days.",
            input: z::object([("token", bearer_text(z::string().min(1)))]),
            output: z::object([("entryId", id()), ("confirmedAt", z::string())]),
            scope: ToolScope::SubAccount,
            tables: vec!["consent_confirmations"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("The ledger is append-only: record a withdrawal with consent.withdraw instead."),
            permission: Permission { module: "contacts", action: RoleAction::Edit },
            principals: vec![PrincipalKind::System],
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("It records a person's own answer, which is never copied.") },
            examples: vec![json!({ "token": "not-a-real-token" })],
            handler: handler(confirm),
            ..Tool::default()
        },
    ]
}

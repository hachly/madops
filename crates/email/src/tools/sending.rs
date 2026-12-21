// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::attention::mask_app_links;
use madops_base::context::{CallResult, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, parse_instant_ms};
use madops_base::kit::db::{NewPublicToken, add_public_token};
use madops_base::kit::errors::setup_problem;
use madops_base::kit::signed::claims_part;
use madops_base::kit::usage::{UsageWhere, record_usage};
use madops_base::params;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, db_of, invalid, kept, not_found, one, place_of, record_tool, rows};
use madops_base::seams::engine::{EnqueueSend, SEND_LIMIT_CHECK, enqueue_send, hold_outside_send_limit, scheduled_by, withdraw_sends};
use madops_base::seams::pages::html_text;
use madops_base::shared::email::{AUTO_GENERATED, normalise_email};
use madops_base::shared::hidden_addresses::{CopyRole, copy_stopped};
use madops_base::shared::html::escape_html;
use madops_base::shared::js;
use madops_base::shared::links::{LinkPlace, link_origin};
use madops_base::shared::still_due::STILL_DUE_TOOLS;
use madops_base::shared::wallet_refusal::{wallet_not_sent, wallet_refused};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CostEstimate, GuidePrice, HeldReservation, Permission, ReserveRequest, RoleAction, Spends, Tool, UndoRule, WhenRefused, estimate_at, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::common::{address_at, address_key, call_tool, contact_of, pass_up, sees_contact, sender_name, sub_account_name, user_of};
use crate::document::is_plain;
use crate::objects::{EMAIL, load_row, log_change_json};
use crate::providers::email;
use crate::schemas::{ONE_LINE, attachment, email_record, header_text, id, instant, purpose, template_values};
use crate::system_email::{FramedEmail, SystemFrame, frame_system_email, system_allowed, system_email};
use crate::tokens::{LINK_TOKEN_KIND, LinkClaims, link_expiry, link_url, sign_link};
use crate::tools::domains::{can_send, connect_sending, default_sender, live_domain, sender_by_address, verified_reply_to, warm_up_place};
use crate::tools::settings::{Checked, check_address, validation_settings};
use crate::tools::templates::{RenderOptions, at_version, live_template, render_template};

pub const EMAIL_ITEM: &str = "email.out";
const EMAIL_GUIDE_MICROS: i64 = 100;
const MAX_RECIPIENTS: usize = 50;
const CAP_RETRY_SECONDS: u64 = 15 * 60;
const BY_MACHINE: [PrincipalKind; 3] = [PrincipalKind::System, PrincipalKind::Workflow, PrincipalKind::LiveAiAgent];
pub const EMAIL_TRACKING: &str = "tracking.email.get";
const ADDRESSES: &str = "contacts.addresses.get";
const PERSONALIZE: &str = "links.personalize";
const BRAND_THEME: &str = "brands.theme.get";
const MAX_ATTACHMENT_BYTES: usize = 25 * 1024 * 1024;
const MASKED: &str = "••••";
pub const CANCELLED_DETAIL: &str = "Not sent: its send was cancelled before it went.";

static ONE_LINE_TEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(ONE_LINE).expect("a fixed pattern"));

fn text_of(row: &Value, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn s<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

pub fn recipients_of(row: &Value) -> usize {
    strings(row.get("to_addresses")).len() + strings(row.get("cc_addresses")).len() + strings(row.get("bcc_addresses")).len()
}

fn iso_from(value: Option<&Value>) -> Value {
    match value.and_then(Value::as_str).and_then(madops_base::js::date_parse) {
        Some(ms) => json!(iso_ms(ms as i64)),
        None => Value::Null,
    }
}

pub fn email_out(row: &Value) -> Value {
    let bounce = match row.get("bounce") {
        Some(b) if b.is_object() => json!({ "kind": b.get("kind"), "at": iso_from(b.get("at")) }),
        _ => Value::Null,
    };
    let validation = match row.get("validation") {
        Some(v) if v.is_object() => json!({ "result": v.get("result"), "checkedAt": iso_from(v.get("checkedAt")) }),
        _ => Value::Null,
    };
    let field = |key: &str| row.get(key).cloned().unwrap_or(Value::Null);
    json!({
        "id": field("id"),
        "messageId": field("message_id"),
        "contactId": field("contact_id"),
        "from": field("from_address"),
        "to": field("to_addresses"),
        "subject": field("subject"),
        "purpose": field("purpose"),
        "topic": field("topic"),
        "status": field("status"),
        "blockReason": field("block_reason"),
        "statusDetail": field("status_detail"),
        "notSentTo": row.get("copies_not_sent").filter(|v| !v.is_null()).cloned().unwrap_or(json!([])),
        "replyTo": field("reply_to"),
        "providerId": field("provider_id"),
        "mailboxId": field("mailbox_id"),
        "via": field("via"),
        "test": field("test"),
        "sentAt": field("sent_at"),
        "dueAt": field("due_at"),
        "deliveredAt": field("delivered_at"),
        "openedAt": field("opened_at"),
        "clickedAt": field("clicked_at"),
        "bounce": bounce,
        "validation": validation,
    })
}

#[derive(Clone, Debug, Default)]
pub struct NewEmail {
    pub id: Option<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub contact_id: Option<String>,
    pub message_id: Option<String>,
    pub mailbox_id: Option<String>,
    pub template_id: Option<String>,
    pub from: String,
    pub from_name: Option<String>,
    pub subject: String,
    pub html: Option<String>,
    pub text: Option<String>,
    pub attachments: Vec<Value>,
    pub headers: Map<String, Value>,
    pub purpose: String,
    pub topic: Option<String>,
    pub status: String,
    pub block_reason: Option<String>,
    pub status_detail: Option<String>,
    pub reply_to: Option<String>,
    pub via: String,
    pub own_provider: Option<(String, String)>,
    pub test: bool,
    pub due_at: Option<String>,
    pub reply_thread: Option<Value>,
    pub validation: Option<Value>,
    pub still_due: Option<Value>,
    pub bulk_job_id: Option<String>,
    pub charged: bool,
    pub reservation_id: Option<String>,
    pub tracking: Option<(bool, bool)>,
}

async fn tracking_of(ctx: &Ctx, purpose: &str, countries: Vec<Option<String>>) -> Result<(bool, bool), Error> {
    let (mut opens, mut clicks) = (true, true);
    let mut seen: Vec<Option<String>> = Vec::new();
    for country in countries {
        if !seen.contains(&country) {
            seen.push(country);
        }
    }
    for country in seen {
        let mut input = json!({ "purpose": purpose });
        if let Some(c) = &country {
            input["country"] = json!(c);
        }
        match call_tool(ctx, EMAIL_TRACKING, input, Some(format!("tracking:{}", country.as_deref().unwrap_or("unknown")))).await? {
            CallResult::Err(error) if error.code == ErrorCode::UnknownTool => break,
            CallResult::Err(error) => return Err(pass_up(error)),
            CallResult::Ok { data, .. } => {
                opens = opens && data.get("opens") == Some(&Value::Bool(true));
                clicks = clicks && data.get("clicks") == Some(&Value::Bool(true));
            }
        }
    }
    Ok((opens, clicks))
}

pub fn dispatch_channel(via: &str, own_provider: Option<&str>) -> String {
    if via == "own-provider" {
        if let Some(provider) = own_provider {
            return format!("email:{provider}");
        }
    }
    if via == "mailbox" { "mailbox".into() } else { "email".into() }
}

async fn own_provider_for(ctx: &Ctx, domain_id: &str) -> Result<Option<(String, String)>, Error> {
    let listed = ctx.tools().call("own-providers.list", json!({ "kind": "email" })).await?;
    let CallResult::Ok { data, .. } = listed else { return Ok(None) };
    let found = data.get("providers").and_then(Value::as_array).and_then(|list| {
        list.iter().find(|p| s(p, "status") != "disconnected" && strings(p.get("domainIds")).iter().any(|d| d == domain_id)).cloned()
    });
    Ok(found.map(|p| (s(&p, "id").to_owned(), s(&p, "provider").to_owned())))
}

pub async fn insert_email(ctx: &Ctx, db: &Db, place: &Place, e: NewEmail) -> Result<Value, Error> {
    insert_for_domain(ctx, db, place, e, None).await
}

async fn insert_for_domain(ctx: &Ctx, db: &Db, place: &Place, mut e: NewEmail, warming: Option<(&madops_base::db::Row, i64)>) -> Result<Value, Error> {
    let id = e.id.clone().unwrap_or_else(new_id);
    if !ONE_LINE_TEXT.is_match(&e.subject) {
        return Err(invalid("subject", "The subject must be one line: no line breaks or other control characters.").into());
    }
    if e.from_name.as_deref().is_some_and(|name| !ONE_LINE_TEXT.is_match(name)) {
        return Err(invalid("fromName", "The sender's name must be one line: no line breaks or other control characters.").into());
    }
    let gate = gate_of(ctx, db, place, &e.status, GateInput { to: &e.to, cc: &e.cc, bcc: &e.bcc, contact_id: e.contact_id.as_deref(), purpose: &e.purpose, topic: e.topic.as_deref(), leaving: false }).await?;
    let warm_up = match warming {
        Some((domain, now)) if gate.stop.is_none() && e.status == "queued" && e.purpose == "marketing" => warm_up_stop(db, place, domain, now).await?,
        _ => None,
    };
    if let Some(stop) = gate.stop.as_ref().or(warm_up.as_ref()) {
        e.status = stop.status.to_owned();
        e.block_reason = Some(stop.reason.to_owned());
        e.status_detail = Some(stop.detail.clone());
        e.due_at = stop.due_at.clone();
    }
    let not_sent_to = if gate.stop.is_some() { Vec::new() } else { not_sent_of(&gate.dropped) };
    if !not_sent_to.is_empty() {
        let (cc, bcc) = without_dropped(&e.cc, &e.bcc, &gate.dropped);
        e.cc = cc;
        e.bcc = bcc;
    }
    let queued = e.status == "queued" || (e.status == "held" && e.due_at.is_some());
    let keeps = queued || (e.status == "blocked" && e.block_reason.as_deref() == Some("wallet-empty"));
    let html = e.html.as_deref().map(mask_app_links);
    let text = e.text.as_deref().map(mask_app_links);
    let send_html = if keeps && html != e.html { e.html.clone() } else { None };
    let send_text = if keeps && text != e.text { e.text.clone() } else { None };
    let now = ctx.now();
    let opt_json = |v: &Option<Value>| v.as_ref().map_or(Param::Null, Param::json);
    db.query(
        "INSERT INTO email_messages (sub_account_id, account_id, id, message_id, contact_id, mailbox_id, template_id, from_address, from_name, to_addresses, cc_addresses,
       subject, html, text, attachments, headers, purpose, topic, status, block_reason, status_detail, reply_to, via, test, due_at, created_by_kind, created_by_id, created_at, bcc_addresses,
       own_provider, own_provider_id, reply_thread, validation, charged, track_opens, track_clicks, still_due, bulk_job_id, send_html, send_text, copies_not_sent)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28, $29, $30, $31, $32, $33::jsonb, $34, $35, $36, $37::jsonb, $38, $39, $40, $41::jsonb)",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id.as_str()),
            Param::from(e.message_id.clone()),
            Param::from(e.contact_id.clone()),
            Param::from(e.mailbox_id.clone()),
            Param::from(e.template_id.clone()),
            Param::from(e.from.as_str()),
            Param::from(e.from_name.clone()),
            Param::array(&e.to),
            Param::array(&e.cc),
            Param::from(e.subject.as_str()),
            Param::from(html.clone()),
            Param::from(text.clone()),
            Param::json(&Value::Array(e.attachments.clone())),
            Param::json(&Value::Object(e.headers.clone())),
            Param::from(e.purpose.as_str()),
            Param::from(e.topic.clone()),
            Param::from(e.status.as_str()),
            Param::from(e.block_reason.clone()),
            Param::from(e.status_detail.clone()),
            Param::from(e.reply_to.clone()),
            Param::from(e.via.as_str()),
            Param::from(e.test),
            Param::from(e.due_at.clone()),
            Param::from(ctx.tenant.principal.kind.as_str()),
            Param::from(ctx.tenant.principal.id.as_str()),
            Param::from(iso_ms(now)),
            Param::array(&e.bcc),
            Param::from(e.own_provider.as_ref().map(|(_, provider)| provider.clone())),
            Param::from(e.own_provider.as_ref().map(|(id, _)| id.clone())),
            opt_json(&e.reply_thread),
            opt_json(&e.validation),
            Param::from(e.charged),
            Param::from(e.tracking.is_some_and(|(opens, _)| opens)),
            Param::from(e.tracking.is_some_and(|(_, clicks)| clicks)),
            opt_json(&e.still_due),
            Param::from(e.bulk_job_id.clone()),
            Param::from(send_html),
            Param::from(send_text),
            Param::json(&Value::Array(not_sent_to)),
        ],
    )
    .await?;
    let row = load_row(db, place, &EMAIL, &id, false).await?.ok_or_else(|| Error::other("the new email is missing"))?.to_json();
    log_change_json(ctx, &EMAIL, None, &row);
    if queued {
        queue_email(
            ctx,
            db,
            Queue {
                id: &id,
                status: &e.status,
                due_at: e.due_at.as_deref(),
                via: &e.via,
                own_provider: e.own_provider.as_ref().map(|(_, p)| p.as_str()),
                purpose: &e.purpose,
                reservation_id: e.reservation_id.as_deref(),
                contact_id: e.contact_id.as_deref(),
            },
        )
        .await?;
    }
    Ok(row)
}

async fn gate_of(ctx: &Ctx, db: &Db, place: &Place, status: &str, input: GateInput<'_>) -> Result<Gate, Error> {
    if status != "queued" && status != "held" {
        return Ok(Gate { stop: None, dropped: Vec::new() });
    }
    let mut all: Vec<String> = input.to.to_vec();
    all.extend(input.cc.iter().cloned());
    all.extend(input.bcc.iter().cloned());
    hold_outside_send_limit(ctx, &all, None).await?;
    send_gate(ctx, db, place, input).await
}

struct Queue<'a> {
    id: &'a str,
    status: &'a str,
    due_at: Option<&'a str>,
    via: &'a str,
    own_provider: Option<&'a str>,
    purpose: &'a str,
    reservation_id: Option<&'a str>,
    contact_id: Option<&'a str>,
}

async fn queue_email(ctx: &Ctx, db: &Db, e: Queue<'_>) -> Result<(), Error> {
    let waits = e.status == "held" && e.due_at.is_some();
    let after_seconds = if waits { e.due_at.and_then(parse_instant_ms).map(|due| (due - ctx.now()) as f64 / 1000.0) } else { None };
    enqueue_send(
        db,
        &EnqueueSend {
            id: e.id.to_owned(),
            module: "email".into(),
            channel: dispatch_channel(e.via, e.own_provider),
            purpose: e.purpose.to_owned(),
            after_seconds,
            reservation_id: if e.status == "queued" { e.reservation_id.map(str::to_owned) } else { None },
            sender: if waits { scheduled_by(&ctx.tenant, "email.send") } else { None },
            contact_id: e.contact_id.map(str::to_owned),
        },
    )
    .await?;
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Stop {
    pub status: &'static str,
    pub reason: &'static str,
    pub detail: String,
    pub due_at: Option<String>,
    pub why: Option<String>,
}

fn stop(status: &'static str, reason: &'static str, detail: String) -> Stop {
    Stop { status, reason, detail, due_at: None, why: None }
}

fn health_stop(domain: &Value) -> Stop {
    let detail = format!("Held: marketing email from {} is paused for sending health. {}", s(domain, "domain"), s(domain, "paused_reason"));
    stop("held", "health-paused", js::trim(&detail).to_owned())
}

async fn warm_up_stop(db: &Db, place: &Place, domain: &madops_base::db::Row, now: i64) -> Result<Option<Stop>, Error> {
    let Some(wait) = warm_up_place(db, place, domain, now).await? else { return Ok(None) };
    let day = wait.due_at.get(..10).unwrap_or(&wait.due_at).to_owned();
    Ok(Some(Stop {
        status: "held",
        reason: "warm-up",
        detail: format!("Held: {} is warming up and has sent its {} emails for today; it goes on {day}.", domain.string("domain"), wait.daily_limit),
        due_at: Some(wait.due_at),
        why: None,
    }))
}

fn day(value: &str) -> String {
    madops_base::js::date_parse(value).map(|ms| iso_ms(ms as i64)[..10].to_owned()).unwrap_or_default()
}

pub async fn suppression_stop(db: &Db, place: &Place, to: &str, purpose: &str, topic: Option<&str>, now: i64) -> Result<Option<Stop>, Error> {
    let platform = one(
        db,
        "SELECT bounce_kind, at FROM email_platform_suppressions($1::text[]) WHERE expires_at IS NULL OR expires_at > $2 LIMIT 1",
        &[Param::array(&[to.to_owned()]), Param::from(iso_ms(now))],
    )
    .await?;
    if let Some(found) = platform {
        return Ok(Some(Stop {
            why: Some("bounced".into()),
            ..stop("blocked", "suppressed", format!("Not sent: email to {to} bounced on {} because the mailbox does not exist, so no business can email it for now.", day(&found.string("at"))))
        }));
    }
    let own = rows(
        db,
        "SELECT reason, at FROM email_suppressions WHERE sub_account_id = $1 AND account_id = $2 AND address = $3 AND cleared_at IS NULL AND (expires_at IS NULL OR expires_at > $4)
     ORDER BY at DESC",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), to, iso_ms(now)],
    )
    .await?;
    let find = |reason: &str| own.iter().find(|r| r.string("reason") == reason);
    if let Some(bounce) = find("bounce") {
        return Ok(Some(Stop {
            why: Some("bounced".into()),
            ..stop("blocked", "suppressed", format!("Not sent: email to {to} bounced on {}. An Admin may clear the bounce in the suppression list.", day(&bounce.string("at"))))
        }));
    }
    if let Some(complaint) = find("complaint") {
        return Ok(Some(Stop {
            why: Some("marked as spam".into()),
            ..stop("blocked", "suppressed", format!("Not sent: {to} marked an email from this business as spam on {}.", day(&complaint.string("at"))))
        }));
    }
    if purpose != "marketing" {
        return Ok(None);
    }
    if let Some(unsubscribed) = find("unsubscribe") {
        return Ok(Some(Stop {
            why: Some("unsubscribed".into()),
            ..stop("blocked", "unsubscribed", format!("Not sent: {to} unsubscribed from this business's marketing email on {}.", day(&unsubscribed.string("at"))))
        }));
    }
    let prefs = one(db, "SELECT topics FROM email_preferences WHERE sub_account_id = $1 AND account_id = $2 AND address = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), to]).await?;
    if let Some(Value::Array(topics)) = prefs.map(|p| p.value("topics")) {
        let topics: Vec<String> = topics.iter().filter_map(Value::as_str).map(str::to_owned).collect();
        if topic.is_none_or(|t| !topics.iter().any(|x| x == t)) {
            let kept_topics = if topics.is_empty() { "no".to_owned() } else { topics.join(", ") };
            let not = match topic {
                Some(t) if !t.is_empty() => format!(", not {t}"),
                _ => String::new(),
            };
            return Ok(Some(Stop {
                why: Some("unsubscribed from this topic".into()),
                ..stop("blocked", "unsubscribed", format!("Not sent: {to} keeps only {kept_topics} marketing topics from this business{not}."))
            }));
        }
    }
    Ok(None)
}

async fn consent_stop(ctx: &Ctx, contact_id: Option<&str>, to: &str, purpose: &str) -> Result<Option<Stop>, Error> {
    let mut input = Map::new();
    if let Some(contact_id) = contact_id {
        input.insert("contactId".into(), json!(contact_id));
    }
    input.insert("destination".into(), json!({ "email": to }));
    input.insert("channel".into(), json!("email"));
    input.insert("purpose".into(), json!(purpose));
    let decision = match call_tool(ctx, "consent.check", Value::Object(input), None).await? {
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => {
            return Ok(Some(Stop {
                why: Some("consent could not be checked".into()),
                ..stop("blocked", "consent", "Not sent: the consent check could not run, and email goes only after it allows it.".into())
            }));
        }
        CallResult::Err(error) => return Err(pass_up(error)),
        CallResult::Ok { data, .. } => data,
    };
    if decision.get("allowed") == Some(&Value::Bool(true)) {
        return Ok(None);
    }
    let message = decision.get("message").and_then(Value::as_str).filter(|m| !m.is_empty()).unwrap_or("Not sent: the consent check stopped it.");
    let fix = decision.get("fix").and_then(Value::as_str).unwrap_or("");
    let words = [message, fix].iter().filter(|w| !w.is_empty()).copied().collect::<Vec<_>>().join(" ");
    let refusal = decision.get("refusal").and_then(Value::as_str);
    Ok(Some(Stop { why: Some(consent_why(refusal)), ..stop("blocked", if refusal == Some("withdrawn") { "unsubscribed" } else { "consent" }, words) }))
}

pub fn consent_why(refusal: Option<&str>) -> String {
    match refusal {
        Some("withdrawn") => "unsubscribed".into(),
        Some("dnd") => "Do Not Disturb".into(),
        _ => "no consent to email".into(),
    }
}

async fn personalized(ctx: &Ctx, words: &str, contact_id: &str) -> Result<String, Error> {
    if !words.contains("/go/") {
        return Ok(words.to_owned());
    }
    match call_tool(ctx, PERSONALIZE, json!({ "text": words, "contactId": contact_id }), None).await? {
        CallResult::Ok { data, .. } => Ok(data.get("text").and_then(Value::as_str).map_or_else(|| words.to_owned(), str::to_owned)),
        CallResult::Err(_) => Ok(words.to_owned()),
    }
}

async fn holds_email(ctx: &Ctx, contact_id: &str, address: &str) -> Result<bool, Error> {
    let contact = match call_tool(ctx, ADDRESSES, json!({ "id": contact_id }), Some(format!("addresses:{contact_id}"))).await? {
        CallResult::Err(error) if error.code == ErrorCode::NotFound => return Ok(false),
        CallResult::Err(error) => return Err(pass_up(error)),
        CallResult::Ok { data, .. } => data,
    };
    let wanted = js::to_lower(js::trim(address));
    let mut own: Vec<Option<String>> = vec![text_of(&contact, "email")];
    for e in contact.get("emails").and_then(Value::as_array).cloned().unwrap_or_default() {
        own.push(text_of(&e, "value"));
    }
    Ok(own.iter().flatten().any(|o| js::to_lower(js::trim(o)) == wanted))
}

pub struct GateInput<'a> {
    pub to: &'a [String],
    pub cc: &'a [String],
    pub bcc: &'a [String],
    pub contact_id: Option<&'a str>,
    pub purpose: &'a str,
    pub topic: Option<&'a str>,
    pub leaving: bool,
}

#[derive(Clone, Debug)]
pub struct Dropped {
    pub role: CopyRole,
    pub address: String,
    pub reason: &'static str,
    pub why: String,
}

pub struct Gate {
    pub stop: Option<Stop>,
    pub dropped: Vec<Dropped>,
}

fn role_name(role: CopyRole) -> &'static str {
    match role {
        CopyRole::Cc => "cc",
        CopyRole::Bcc => "bcc",
    }
}

fn not_sent_of(dropped: &[Dropped]) -> Vec<Value> {
    dropped.iter().map(|d| json!({ "role": role_name(d.role), "address": d.address, "why": d.why })).collect()
}

fn without_dropped(cc: &[String], bcc: &[String], dropped: &[Dropped]) -> (Vec<String>, Vec<String>) {
    let gone = |role: CopyRole, address: &str| dropped.iter().any(|d| d.role == role && d.address == address);
    (cc.iter().filter(|a| !gone(CopyRole::Cc, a)).cloned().collect(), bcc.iter().filter(|a| !gone(CopyRole::Bcc, a)).cloned().collect())
}

pub async fn send_gate(ctx: &Ctx, db: &Db, place: &Place, input: GateInput<'_>) -> Result<Gate, Error> {
    let now = ctx.now();
    let copies: Vec<(CopyRole, String)> = input.cc.iter().map(|a| (CopyRole::Cc, a.clone())).chain(input.bcc.iter().map(|a| (CopyRole::Bcc, a.clone()))).collect();
    let mut dropped: Vec<Dropped> = Vec::new();
    let copy_stop = |dropped: &mut Vec<Dropped>, role: CopyRole, address: &str, found: Stop| -> Option<Stop> {
        let why = found.why.clone().unwrap_or_else(|| found.reason.to_owned());
        if input.leaving {
            return Some(Stop { detail: copy_stopped(address, &why, role), ..found });
        }
        dropped.push(Dropped { role, address: address.to_owned(), reason: found.reason, why });
        None
    };
    for address in input.to {
        if let Some(found) = suppression_stop(db, place, address, input.purpose, input.topic, now).await? {
            return Ok(Gate { stop: Some(found), dropped });
        }
    }
    for (role, address) in &copies {
        if let Some(found) = suppression_stop(db, place, address, input.purpose, input.topic, now).await? {
            if let Some(stopped) = copy_stop(&mut dropped, *role, address, found) {
                return Ok(Gate { stop: Some(stopped), dropped });
            }
        }
    }
    if input.leaving {
        return Ok(Gate { stop: None, dropped });
    }
    let contact_id = match (input.contact_id, input.to.first()) {
        (Some(contact_id), Some(first)) if holds_email(ctx, contact_id, first).await? => Some(contact_id),
        _ => None,
    };
    for (index, address) in input.to.iter().enumerate() {
        if let Some(found) = consent_stop(ctx, if index == 0 { contact_id } else { None }, address, input.purpose).await? {
            return Ok(Gate { stop: Some(found), dropped });
        }
    }
    for (role, address) in &copies {
        if dropped.iter().any(|d| d.role == *role && &d.address == address) {
            continue;
        }
        if let Some(found) = consent_stop(ctx, None, address, input.purpose).await? {
            copy_stop(&mut dropped, *role, address, found);
        }
    }
    Ok(Gate { stop: None, dropped })
}

pub fn email_consent(row: &Value) -> Value {
    if row.get("test") == Some(&Value::Bool(true)) {
        return json!({ "none": "a test email goes only to the Sub-account's own Users" });
    }
    let to = strings(row.get("to_addresses"));
    let mut alone: Vec<Value> = Vec::new();
    for address in to.iter().skip(1).chain(strings(row.get("cc_addresses")).iter()).chain(strings(row.get("bcc_addresses")).iter()) {
        alone.push(json!({ "destination": { "email": address } }));
    }
    let checks = match to.first() {
        None => alone,
        Some(first) => {
            let mut check = Map::new();
            check.insert("destination".into(), json!({ "email": first }));
            if let Some(contact) = text_of(row, "contact_id") {
                check.insert("contactId".into(), json!(contact));
            }
            let mut all = vec![Value::Object(check)];
            all.extend(alone);
            all
        }
    };
    json!({ "channel": "email", "purpose": row.get("purpose"), "checks": checks })
}

pub fn email_charge(row: &Value) -> Value {
    if row.get("charged") != Some(&Value::Bool(true)) {
        let none = match s(row, "via") {
            "mailbox" => "an email through a connected mailbox costs nothing",
            "own-provider" => "an email through the Account's own provider costs nothing",
            _ => "the Wallet charges nothing for this email",
        };
        return json!({ "none": none });
    }
    json!({ "item": EMAIL_ITEM, "units": recipients_of(row).max(1) })
}

async fn footer_address(ctx: &Ctx, place: &Place) -> Result<Option<String>, Error> {
    let CallResult::Ok { data, .. } = call_tool(ctx, "sending-businesses.list", json!({ "limit": 200 }), None).await? else { return Ok(None) };
    let list = data.get("sendingBusinesses").and_then(Value::as_array).cloned().unwrap_or_default();
    let Some(mine) = list.iter().find(|b| strings(b.get("subAccountIds")).iter().any(|id| *id == place.sub_account_id)) else { return Ok(None) };
    let Some(address) = mine.get("postalAddress").filter(|a| a.is_object()) else { return Ok(None) };
    let present = |v: Option<&Value>| v.and_then(Value::as_str).filter(|p| !js::trim(p).is_empty()).map(str::to_owned);
    let town = [present(address.get("city")), present(address.get("region")), present(address.get("postalCode"))].into_iter().flatten().collect::<Vec<_>>().join(" ");
    let mut parts: Vec<Option<String>> = vec![present(mine.get("name"))];
    for line in address.get("lines").and_then(Value::as_array).cloned().unwrap_or_default() {
        parts.push(present(Some(&line)));
    }
    parts.push(present(Some(&json!(town))));
    parts.push(present(address.get("country")));
    Ok(Some(parts.into_iter().flatten().collect::<Vec<_>>().join(", ")))
}

pub fn tracked_reply_to(email_id: &str, reply_domain: &str) -> String {
    format!("r-{}@{reply_domain}", email_id.replace('-', ""))
}

pub async fn link_token(db: &Db, claims: &LinkClaims) -> Result<String, Error> {
    let token = sign_link(email().link_key(), claims);
    let expiry = link_expiry(&claims.purpose, claims.at);
    add_public_token(db, &NewPublicToken { kind: LINK_TOKEN_KIND.into(), value: Some(claims_part(&token).to_owned()), expires_at: expiry.map(|e| e as i64), uuid: false }).await?;
    Ok(token)
}

pub async fn recipient_origin(place: &Place) -> String {
    let host = email().link_host();
    let link_place = LinkPlace { account_id: place.account_id.clone(), sub_account_id: Some(place.sub_account_id.clone()), brand_id: None };
    link_origin(host.as_deref(), &link_place, &email().zones().link_origin).await
}

pub struct MarketingLinks {
    pub unsubscribe: String,
    pub preferences: String,
    pub headers: Map<String, Value>,
    pub text: String,
    pub html: String,
}

pub async fn marketing_links(ctx: &Ctx, db: &Db, place: &Place, email_id: &str, to: &str, address: Option<&str>) -> Result<MarketingLinks, Error> {
    let claims = |purpose: &str| LinkClaims {
        purpose: purpose.into(),
        account_id: place.account_id.clone(),
        sub_account_id: place.sub_account_id.clone(),
        address: to.to_owned(),
        email_id: Some(email_id.to_owned()),
        at: ctx.now() as f64,
    };
    let origin = recipient_origin(place).await;
    let unsubscribe = link_url(&origin, "unsubscribe", &link_token(db, &claims("unsubscribe")).await?);
    let preferences = link_url(&origin, "preferences", &link_token(db, &claims("preferences")).await?);
    let mut headers = Map::new();
    headers.insert("List-Unsubscribe".into(), json!(format!("<{unsubscribe}>")));
    headers.insert("List-Unsubscribe-Post".into(), json!("List-Unsubscribe=One-Click"));
    let text = format!("\n\n--\n{}Unsubscribe: {unsubscribe}\nEmail preferences: {preferences}", address.map_or_else(String::new, |a| format!("{a}\n")));
    let html = format!(
        "<p style=\"font-family:Arial,sans-serif;font-size:12px;color:#6b7280\">{}<a href=\"{unsubscribe}\">Unsubscribe</a> &middot; <a href=\"{preferences}\">Email preferences</a></p>",
        address.map_or_else(String::new, |a| format!("{}<br>", escape_html(a)))
    );
    Ok(MarketingLinks { unsubscribe, preferences, headers, text, html })
}

struct Answered {
    mailbox_id: String,
    address: String,
    thread: Value,
}

async fn answered_through(db: &Db, place: &Place, user_id: &str, ids: &[String]) -> Result<Option<Answered>, Error> {
    let found = rows(
        db,
        "SELECT mm.conversation_message_id, mm.mailbox_id, mb.address, mm.provider_id, mm.thread_id, mm.rfc_message_id, mm.references_ids
     FROM email_mailbox_mail mm JOIN email_mailboxes mb ON mb.sub_account_id = mm.sub_account_id AND mb.account_id = mm.account_id AND mb.id = mm.mailbox_id
     WHERE mm.sub_account_id = $1 AND mm.account_id = $2 AND mm.conversation_message_id = ANY ($3::uuid[]) AND mb.owner_id = $4 AND mb.status <> 'disconnected'",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(ids), Param::from(user_id)],
    )
    .await?;
    for id in ids {
        let Some(m) = found.iter().map(|r| r.to_json()).find(|f| s(f, "conversation_message_id") == id) else { continue };
        let mut thread = Map::new();
        thread.insert("providerId".into(), m.get("provider_id").cloned().unwrap_or(Value::Null));
        if let Some(t) = text_of(&m, "thread_id").filter(|t| !t.is_empty()) {
            thread.insert("threadId".into(), json!(t));
        }
        if let Some(t) = text_of(&m, "rfc_message_id").filter(|t| !t.is_empty()) {
            thread.insert("messageId".into(), json!(t));
        }
        let references = strings(m.get("references_ids"));
        if !references.is_empty() {
            thread.insert("references".into(), json!(references));
        }
        return Ok(Some(Answered { mailbox_id: s(&m, "mailbox_id").to_owned(), address: s(&m, "address").to_owned(), thread: Value::Object(thread) }));
    }
    Ok(None)
}

fn str_in<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

fn quota(message: String, capped: bool) -> Error {
    let mut error = ToolError::new(ErrorCode::QuotaExceeded, message);
    if capped {
        error.retry_after_seconds = Some(CAP_RETRY_SECONDS);
    }
    error.into()
}

fn release_usage(ctx: &Ctx, key: String, reservation_id: &str) -> Result<(), Error> {
    record_usage(&ctx.activity, &json!({ "key": key, "item": EMAIL_ITEM, "quantity": 0, "reservationId": reservation_id }), UsageWhere::default())
}

fn base64_len(text: &str) -> usize {
    madops_base::js::node_base64(text).len()
}

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let deps = email();
    let to = address_at("to", str_in(&input, "to").unwrap_or_default())?;
    let mut cc = Vec::new();
    for (i, raw) in strings(input.get("cc")).iter().enumerate() {
        cc.push(address_at(&format!("cc.{i}"), raw)?);
    }
    let mut bcc = Vec::new();
    for (i, raw) in strings(input.get("bcc")).iter().enumerate() {
        bcc.push(address_at(&format!("bcc.{i}"), raw)?);
    }
    if 1 + cc.len() + bcc.len() > MAX_RECIPIENTS {
        return Err(invalid(
            if cc.len() >= bcc.len() { "cc" } else { "bcc" },
            format!("An email goes to at most {MAX_RECIPIENTS} recipients, To, Cc and Bcc together; this one has {}.", 1 + cc.len() + bcc.len()),
        )
        .into());
    }
    let input_purpose = str_in(&input, "purpose").unwrap_or_default().to_owned();
    let bulk = input.get("bulk") == Some(&Value::Bool(true));
    if (input_purpose == "marketing" || bulk) && cc.len() + bcc.len() > 0 {
        return Err(setup_problem(invalid(
            if !cc.is_empty() { "cc" } else { "bcc" },
            "A marketing or bulk email goes to its one recipient alone: its unsubscribe link is theirs, so it takes no Cc or Bcc.",
        ))
        .into());
    }
    let contact_id = str_in(&input, "contactId").map(str::to_owned);
    let contact = match &contact_id {
        None => None,
        Some(id) => Some(contact_of(&ctx, id).await?.ok_or_else(not_found)?),
    };
    let user_id = user_of(&ctx);
    let answers = strings(input.get("answers"));
    let answered = match &user_id {
        Some(user) if !answers.is_empty() => answered_through(db, &place, user, &answers).await?,
        _ => None,
    };
    let from_input = str_in(&input, "from").map(str::to_owned);
    let chosen = match from_input.clone().or_else(|| answered.as_ref().map(|a| a.address.clone())) {
        Some(chosen) => Some(chosen),
        None => default_sender(db, &place, user_id.as_deref()).await?.map(|r| r.string("address")),
    };
    let neutral = chosen.is_none()
        && one(db, "SELECT 1 FROM email_domains WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND status = 'verified' LIMIT 1", params![place.sub_account_id.as_str(), place.account_id.as_str()])
            .await?
            .is_none();
    if chosen.is_none() && !neutral {
        return Err(setup_problem(invalid("from", "An email needs a verified sender address in \"from\", and this Sub-account has no default sender.")).into());
    }
    let from = match &chosen {
        None => deps.neutral_from().await?,
        Some(chosen) => address_key(chosen),
    };
    if neutral {
        connect_sending(db, &place).await?;
    }
    let mailbox = match &user_id {
        None => None,
        Some(user) => one(
            db,
            "SELECT * FROM email_mailboxes WHERE sub_account_id = $1 AND account_id = $2 AND owner_id = $3 AND address = $4 AND status <> 'disconnected' ORDER BY connected_at DESC LIMIT 1",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), user.as_str(), from.as_str()],
        )
        .await?
        .map(|r| r.to_json()),
    };
    let mut sender = None;
    let mut domain = None;
    if let Some(mailbox) = &mailbox {
        if s(mailbox, "status") != "connected" {
            let reason = text_of(mailbox, "status_reason").unwrap_or_else(|| "the provider withdrew our access".into());
            return Err(setup_problem(invalid(
                "from",
                format!("{from} needs to reconnect: {reason}. Sign in to the mailbox again, or send through our sending from a verified sender address instead."),
            ))
            .into());
        }
    } else if !neutral {
        let Some(found) = sender_by_address(db, &place, &from).await? else {
            return Err(setup_problem(invalid("from", format!("{} is not one of this Sub-account's sending addresses.", chosen.clone().unwrap_or_default()))).into());
        };
        let found_domain = live_domain(db, &place, &found.string("domain_id"), false).await?;
        if !can_send(found_domain.as_ref()) {
            let reason = found_domain.as_ref().and_then(|d| d.str("status_reason")).unwrap_or_else(|| "its domain is not verified".into());
            return Err(setup_problem(invalid("from", format!("{from} is not a verified sender address yet: {reason}"))).into());
        }
        sender = Some(found);
        domain = found_domain;
    }
    let own = match &sender {
        Some(sender) => own_provider_for(&ctx, &sender.string("domain_id")).await?,
        None => None,
    };

    let mut html = str_in(&input, "html").map(str::to_owned);
    let mut text = str_in(&input, "text").map(str::to_owned);
    let mut subject = str_in(&input, "subject").map(str::to_owned);
    if let Some(template_id) = str_in(&input, "templateId") {
        let template = live_template(db, &place, template_id, false).await?.ok_or_else(not_found)?;
        let shown = at_version(&template, input.get("templateVersion").and_then(Value::as_i64));
        let rendered = render_template(
            &ctx,
            db,
            &place,
            &shown,
            RenderOptions {
                contact_id: contact_id.as_deref(),
                values: crate::schemas::values_of(input.get("values").unwrap_or(&Value::Null)),
                preview_text: str_in(&input, "previewText"),
                device: "desktop",
                mode: "light",
            },
        )
        .await?;
        if !is_plain(&shown.get("document").and_then(Value::as_array).cloned().unwrap_or_default()) && html.is_none() {
            html = Some(rendered.html.clone());
        }
        if text.is_none() {
            text = Some(rendered.text.clone());
        }
        if subject.is_none() {
            subject = if js::trim(&rendered.subject).is_empty() { None } else { Some(rendered.subject.clone()) };
        }
    }
    let Some(subject) = subject else { return Err(invalid("subject", "An email needs a subject: give one, or a template that has one.").into()) };
    if html.is_none() && text.is_none() {
        return Err(invalid("text", "An email needs a body: give text, html or a template.").into());
    }
    if let Some(contact) = &contact_id {
        if let Some(h) = &html {
            html = Some(personalized(&ctx, h, contact).await?);
        }
        if let Some(t) = &text {
            text = Some(personalized(&ctx, t, contact).await?);
        }
    }
    let mut text = match text {
        Some(t) => t,
        None => match &html {
            None => String::new(),
            Some(h) => html_text(&deps.platform()?.seams, h)?,
        },
    };
    let attachments = input.get("attachments").and_then(Value::as_array).cloned().unwrap_or_default();
    let bytes: usize = attachments.iter().map(|a| base64_len(s(a, "contentBase64"))).sum();
    if bytes > MAX_ATTACHMENT_BYTES {
        return Err(invalid("attachments", "The attachments are over 25 MB together.").into());
    }

    let ours = mailbox.is_none() && own.is_none();
    let held = ctx.reservation.clone();
    if let (true, Some(HeldReservation::Refused { reason, .. }), true) = (ours, &held, bulk) {
        let capped = reason == "daily_cap" || reason == "monthly_cap";
        let checks = if validation_settings(db, &place).await?.enabled { " It also pays for each address check before its email goes." } else { "" };
        return Err(quota(format!("{}{checks}", wallet_refused(reason, None)), capped));
    }
    let mut stopped: Option<Stop> = match (&held, ours) {
        (Some(HeldReservation::Refused { reason, .. }), true) => Some(stop("blocked", "wallet-empty", wallet_not_sent(reason, None))),
        _ => None,
    };
    if stopped.is_none() {
        if let Some(d) = &domain {
            if input_purpose == "marketing" && !d.value("marketing_paused_at").is_null() {
                stopped = Some(health_stop(&d.to_json()));
            }
        }
    }
    let scheduled_at = str_in(&input, "scheduledAt").map(|t| madops_base::js::date_parse(t).map_or(f64::NAN, |ms| ms as f64));
    if let Some(at) = scheduled_at {
        if at <= now as f64 {
            return Err(invalid("scheduledAt", "The time to send must be in the future.").into());
        }
    }
    let scheduled: Option<i64> = match scheduled_at {
        Some(at) if stopped.as_ref().is_none_or(|s| s.status == "held") => Some(at as i64),
        _ => None,
    };

    let own_reply = match str_in(&input, "replyTo") {
        Some(raw) if mailbox.is_none() => Some(verified_reply_to(db, &place, "replyTo", raw).await?),
        _ => None,
    };
    let mut validation: Option<Value> = None;
    if bulk && stopped.is_none() {
        let settings = validation_settings(db, &place).await?;
        if settings.enabled {
            match check_address(&ctx, db, &place, &to, settings.recheck_after_days, now).await? {
                Checked::Refused { reason, .. } => {
                    let capped = reason == "daily_cap" || reason == "monthly_cap";
                    return Err(quota(format!("{} It pays for each address check before its email goes.", wallet_refused(&reason, None)), capped));
                }
                Checked::Result { result, checked_at, .. } => {
                    let checked_iso = madops_base::js::date_parse(&checked_at).map_or(checked_at.clone(), |ms| iso_ms(ms as i64));
                    validation = Some(json!({ "result": result, "checkedAt": checked_iso }));
                    if result == "invalid" || (result == "risky" && settings.risky == "skip") {
                        stopped = Some(stop("blocked", "invalid-address", format!("Not sent: the address check found {to} {result} ({}).", &checked_iso[..10.min(checked_iso.len())])));
                    }
                }
            }
        }
    }

    let id = new_id();
    let mut headers: Map<String, Value> = Map::new();
    let from_name = match str_in(&input, "fromName") {
        Some(name) => Some(name.to_owned()),
        None if mailbox.is_some() => None,
        None => Some(sender_name(db, &place, sender.as_ref().and_then(|s| s.str("display_name")).as_deref()).await?),
    };
    let asked = match input.get("system") {
        Some(system) if input.get("templateId").is_none() && system_allowed(&ctx) => serde_json::from_value::<madops_base::shared::email_layout::SystemEmailInput>(system.clone()).ok(),
        _ => None,
    };
    let system = match (asked, &contact_id) {
        (Some(mut asked), Some(contact)) if asked.action.is_some() => {
            if let Some(action) = asked.action.as_mut() {
                action.url = personalized(&ctx, &action.url, contact).await?;
            }
            Some(asked)
        }
        (asked, _) => asked,
    };
    let mut footer_links: Vec<(String, String)> = Vec::new();
    let mut postal: Option<String> = None;
    if input_purpose == "marketing" || bulk {
        postal = footer_address(&ctx, &place).await?;
        let links = marketing_links(&ctx, db, &place, &id, &to, postal.as_deref()).await?;
        headers = links.headers.clone();
        if system.is_some() {
            footer_links.push(("Unsubscribe".into(), links.unsubscribe.clone()));
            footer_links.push(("Email preferences".into(), links.preferences.clone()));
        } else {
            text = format!("{text}{}", links.text);
            if let Some(h) = &html {
                html = Some(if h.contains("</body>") { h.replacen("</body>", &format!("{}</body>", links.html), 1) } else { format!("{h}{}", links.html) });
            }
        }
    } else if let Some(unsubscribe) = str_in(&input, "unsubscribe") {
        headers = Map::new();
        headers.insert("List-Unsubscribe".into(), json!(format!("<{unsubscribe}>")));
        headers.insert("List-Unsubscribe-Post".into(), json!("List-Unsubscribe=One-Click"));
        if system.is_some() {
            footer_links.push(("Unsubscribe".into(), unsubscribe.to_owned()));
        } else {
            text = format!("{text}\n\n--\nUnsubscribe: {unsubscribe}");
            if let Some(h) = &html {
                let footer = format!("<p style=\"font-family:Arial,sans-serif;font-size:12px;color:#6b7280\"><a href=\"{}\">Unsubscribe</a></p>", escape_html(unsubscribe));
                html = Some(if h.contains("</body>") { h.replacen("</body>", &format!("{footer}</body>"), 1) } else { format!("{h}{footer}") });
            }
        }
    }
    if let Some(system) = &system {
        let business = match &from_name {
            Some(name) => name.clone(),
            None => sub_account_name(db, &place).await?,
        };
        let theme = call_tool(&ctx, BRAND_THEME, json!({}), Some("system-email-look".into())).await?;
        let colour = match theme {
            CallResult::Ok { data, .. } => data.get("colours").and_then(|c| c.get("primary")).and_then(Value::as_str).map(str::to_owned),
            CallResult::Err(_) => None,
        };
        if postal.is_none() {
            postal = footer_address(&ctx, &place).await?;
        }
        let framed = frame_system_email(
            system,
            FramedEmail { subject: &subject, html: html.as_deref(), text: &text },
            SystemFrame { business: business.clone(), colour, from: vec![postal.clone().unwrap_or_else(|| business.clone())], links: footer_links },
        );
        html = Some(framed.html);
        text = framed.text;
    }
    if mailbox.is_none() && (BY_MACHINE.contains(&ctx.tenant.principal.kind) || ctx.not_by_a_person()) {
        headers.insert(AUTO_GENERATED.0.into(), json!(AUTO_GENERATED.1));
    }
    let country = contact
        .as_ref()
        .and_then(|c| c.get("address"))
        .and_then(|a| a.get("country"))
        .and_then(Value::as_str)
        .map(|c| js::trim(c).to_uppercase())
        .unwrap_or_default();
    let chosen_tracking = if mailbox.is_some() {
        (false, false)
    } else {
        let two_letters = country.len() == 2 && country.chars().all(|c| c.is_ascii_uppercase());
        let mut countries = vec![if two_letters { Some(country.clone()) } else { None }];
        countries.extend(cc.iter().chain(bcc.iter()).map(|_| None));
        tracking_of(&ctx, &input_purpose, countries).await?
    };
    let tracking = (if html.is_none() { false } else { chosen_tracking.0 }, if system.is_some() { false } else { chosen_tracking.1 });
    let notice = if ctx.tenant.principal.kind == PrincipalKind::System { input.get("notice") } else { None };
    let about = notice.and_then(|n| n.get("replyTo")).and_then(Value::as_str).and_then(normalise_email);
    let sender_reply = sender.as_ref().and_then(|s| s.str("reply_to"));
    let reply_to = if mailbox.is_some() {
        None
    } else if notice.is_some() {
        about.or(own_reply).or(sender_reply)
    } else {
        own_reply.or(sender_reply).or_else(|| match &domain {
            Some(d) => Some(tracked_reply_to(&id, &d.string("reply_domain"))),
            None if neutral => Some(tracked_reply_to(&id, &deps.zones().neutral_reply_domain)),
            None => None,
        })
    };
    let reserved_id = match &held {
        Some(HeldReservation::Reserved { id, .. }) => Some(id.clone()),
        _ => None,
    };
    let new = NewEmail {
        id: Some(id.clone()),
        to: vec![to.clone()],
        cc,
        bcc,
        contact_id: contact_id.clone(),
        message_id: str_in(&input, "messageId").map(str::to_owned),
        mailbox_id: mailbox.as_ref().map(|m| s(m, "id").to_owned()),
        template_id: str_in(&input, "templateId").map(str::to_owned),
        from,
        from_name,
        subject,
        html,
        text: Some(text),
        attachments,
        headers,
        purpose: input_purpose.clone(),
        topic: str_in(&input, "topic").map(str::to_owned),
        status: if scheduled.is_some() { "held".into() } else { stopped.as_ref().map_or("queued", |s| s.status).to_owned() },
        block_reason: if scheduled.is_some() { None } else { stopped.as_ref().map(|s| s.reason.to_owned()) },
        status_detail: match scheduled {
            Some(at) => Some(format!("Scheduled for {}; consent, suppression and warm-up are checked again when it goes.", iso_ms(at))),
            None => stopped.as_ref().map(|s| s.detail.clone()),
        },
        reply_to,
        via: if mailbox.is_some() { "mailbox".into() } else if own.is_some() { "own-provider".into() } else { "ours".into() },
        own_provider: own.clone(),
        test: false,
        due_at: match scheduled {
            Some(at) => Some(iso_ms(at)),
            None => stopped.as_ref().and_then(|s| s.due_at.clone()),
        },
        reply_thread: match (&mailbox, &answered) {
            (Some(m), Some(a)) if a.mailbox_id == s(m, "id") => Some(a.thread.clone()),
            _ => None,
        },
        validation,
        still_due: input.get("stillDue").cloned(),
        bulk_job_id: if bulk { str_in(&input, "bulkJobId").map(str::to_owned) } else { None },
        charged: ours,
        reservation_id: if ours { reserved_id.clone() } else { None },
        tracking: Some(tracking),
    };
    let row = insert_for_domain(&ctx, db, &place, new, domain.as_ref().map(|d| (d, now))).await?;
    if let Some(reserved) = &reserved_id {
        if !ours || s(&row, "status") != "queued" {
            release_usage(&ctx, format!("email:release:{id}"), reserved)?;
        }
    }
    Ok(email_out(&row))
}

fn send_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let recipients = 1 + input.get("cc").and_then(Value::as_array).map_or(0, Vec::len) + input.get("bcc").and_then(Value::as_array).map_or(0, Vec::len);
    estimate_at(
        price,
        &[(EMAIL_ITEM, recipients as f64)],
        CostEstimate { amount_micros: EMAIL_GUIDE_MICROS * recipients as i64, currency: "USD".into(), description: "One email through our sending, per recipient".into() },
    )
}

pub fn send_tool() -> Tool {
    let still_due = z::internal_field(
        z::object([("tool", z::enumeration(&STILL_DUE_TOOLS)), ("input", z::record(z::string(), z::unknown()))]),
        &["conversations.send"],
    );
    record_tool(Tool {
        name: "email.send",
        title: "Send an email",
        description: "Sends one email through our sending (or the caller's connected mailbox when \"from\" is its address), from a verified sender address; without \"from\", a reply goes through the caller's own connected mailbox only when the conversation's email came through it; otherwise it goes from their own default sender, else the Sub-account's, never silently from a personal mailbox. Suppression, unsubscribes, consent, a paused marketing stream and warm-up do not refuse the call: the email is recorded as \"blocked\" (never sent) or \"held\" (goes later), saying why. Marketing email carries a one-click unsubscribe and, in its footer, the business's postal address when it has one.",
        input: z::object([
            ("to", z::string()),
            ("contactId", id().optional()),
            ("from", z::string().optional()),
            ("fromName", header_text().trim().min(1).optional()),
            ("replyTo", z::string().max(320).optional()),
            ("notice", z::object([("replyTo", z::string().max(320).optional())]).optional()),
            ("subject", header_text().min(1).optional()),
            ("html", z::string().optional()),
            ("text", z::string().optional()),
            ("templateId", id().optional()),
            ("templateVersion", z::number().int().positive().optional()),
            ("previewText", z::string().max(500).optional()),
            ("values", template_values().optional()),
            ("purpose", purpose()),
            ("topic", z::string().optional()),
            ("cc", z::array(z::string()).optional()),
            ("bcc", z::array(z::string()).optional()),
            ("attachments", z::array(attachment()).optional()),
            ("messageId", id().optional()),
            ("answers", z::array(id()).max(50).optional()),
            ("bulk", z::boolean().optional()),
            ("bulkJobId", z::internal_field(id(), &["conversations.send"]).optional()),
            ("unsubscribe", z::url().optional()),
            ("stillDue", still_due.optional()),
            ("scheduledAt", instant().optional()),
            ("system", system_email().optional()),
        ]),
        output: email_record(),
        tables: vec!["email_messages"],
        action_class: ActionClass::Irreversible,
        principals: PRINCIPALS.to_vec(),
        consent: true,
        permission: Permission { module: "conversations", action: RoleAction::Send },
        includes: vec!["sending-businesses.list", EMAIL_TRACKING, SEND_LIMIT_CHECK, ADDRESSES, PERSONALIZE, BRAND_THEME],
        spends: Some(Spends {
            estimate: Arc::new(send_estimate),
            reserve: Some(Arc::new(|input: &Value| {
                let units = 1 + input.get("cc").and_then(Value::as_array).map_or(0, Vec::len) + input.get("bcc").and_then(Value::as_array).map_or(0, Vec::len);
                Some(ReserveRequest { item: EMAIL_ITEM.into(), units: units as f64, sub_account_id: None, hold_days: None })
            })),
            when_refused: Some(WhenRefused::Handler),
            named: None,
        }),
        examples: vec![json!({ "to": "ada@example.com", "subject": "Your order", "text": "It is on its way.", "purpose": "informational:receipts" })],
        handler: handler(send),
        ..Tool::default()
    })
}

async fn retry(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let found = one(
        db,
        "SELECT * FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND message_id = $3 ORDER BY created_at DESC LIMIT 1 FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), str_in(&input, "messageId").unwrap_or_default()],
    )
    .await?
    .map(|r| r.to_json());
    let Some(email_row) = found else { return Err(not_found().into()) };
    if !sees_contact(&ctx, db, &place, email_row.get("contact_id").and_then(Value::as_str)).await? {
        return Err(not_found().into());
    }
    if s(&email_row, "status") != "blocked" {
        return Ok(kept(&ctx, email_out(&email_row)));
    }
    if s(&email_row, "block_reason") != "wallet-empty" {
        return Err(invalid("messageId", "This email was stopped by something other than the Wallet, which sending it again does not fix; its status says why.").into());
    }
    let send_html = text_of(&email_row, "send_html");
    let send_text = text_of(&email_row, "send_text");
    let html = text_of(&email_row, "html");
    let text = text_of(&email_row, "text");
    if send_html.is_none() && send_text.is_none() && [&html, &text].iter().any(|part| part.as_deref().is_some_and(|p| p.contains(MASKED))) {
        return Err(invalid("messageId", "Its whole email was not kept, so its links would not open: send it as a new email.").into());
    }
    let words_html = send_html.or(html).unwrap_or_default();
    let words_text = send_text.or(text).unwrap_or_default();
    if js::trim(&words_html).is_empty() && js::trim(&words_text).is_empty() {
        return Err(invalid("messageId", "Its text is no longer kept, so there is nothing to send again.").into());
    }
    let to = strings(email_row.get("to_addresses"));
    let cc = strings(email_row.get("cc_addresses"));
    let bcc = strings(email_row.get("bcc_addresses"));
    let held = if email_row.get("charged") == Some(&Value::Bool(true)) {
        ctx.services.reserve(ReserveRequest { item: EMAIL_ITEM.into(), units: recipients_of(&email_row).max(1) as f64, sub_account_id: None, hold_days: None }).await?
    } else {
        None
    };
    let mut stopped = match &held {
        Some(HeldReservation::Refused { reason, .. }) => Some(stop("blocked", "wallet-empty", wallet_not_sent(reason, None))),
        _ => None,
    };
    let sender = if s(&email_row, "via") == "ours" { sender_by_address(db, &place, s(&email_row, "from_address")).await? } else { None };
    let domain = match &sender {
        Some(sender) => live_domain(db, &place, &sender.string("domain_id"), false).await?,
        None => None,
    };
    let purpose_of = s(&email_row, "purpose").to_owned();
    if stopped.is_none() {
        if let Some(d) = &domain {
            if purpose_of == "marketing" && !d.value("marketing_paused_at").is_null() {
                stopped = Some(health_stop(&d.to_json()));
            }
        }
    }
    let gate = gate_of(
        &ctx,
        db,
        &place,
        stopped.as_ref().map_or("queued", |s| s.status),
        GateInput {
            to: &to,
            cc: &cc,
            bcc: &bcc,
            contact_id: email_row.get("contact_id").and_then(Value::as_str),
            purpose: &purpose_of,
            topic: email_row.get("topic").and_then(Value::as_str),
            leaving: false,
        },
    )
    .await?;
    if gate.stop.is_none() && stopped.is_none() && purpose_of == "marketing" && let Some(d) = &domain {
        stopped = warm_up_stop(db, &place, d, now).await?;
    }
    let final_stop = gate.stop.clone().or(stopped);
    let (copies_cc, copies_bcc) = if gate.stop.is_none() { without_dropped(&cc, &bcc, &gate.dropped) } else { (cc.clone(), bcc.clone()) };
    let mut not_sent_to = email_row.get("copies_not_sent").and_then(Value::as_array).cloned().unwrap_or_default();
    if gate.stop.is_none() {
        not_sent_to.extend(not_sent_of(&gate.dropped));
    }
    let detail = final_stop.as_ref().map(|s| s.detail.clone());
    let status = final_stop.as_ref().map_or("queued", |s| s.status);
    let due_at = final_stop.as_ref().and_then(|s| s.due_at.clone());
    if status == "blocked" && final_stop.as_ref().map(|s| s.reason) == email_row.get("block_reason").and_then(Value::as_str) && detail.as_deref() == email_row.get("status_detail").and_then(Value::as_str) {
        return Ok(kept(&ctx, email_out(&email_row)));
    }
    let email_id = s(&email_row, "id").to_owned();
    if let Some(HeldReservation::Reserved { id: hold_id, .. }) = &held {
        if status != "queued" {
            release_usage(&ctx, format!("email:release:{email_id}:{hold_id}"), hold_id)?;
        }
    }
    let forgets = status == "blocked" && final_stop.as_ref().map(|s| s.reason) != Some("wallet-empty");
    db.query(
        "UPDATE email_messages SET status = $4, block_reason = $5, status_detail = $6, due_at = $7,
           send_html = CASE WHEN $8 THEN NULL ELSE send_html END, send_text = CASE WHEN $8 THEN NULL ELSE send_text END, cc_addresses = $9, bcc_addresses = $10,
           copies_not_sent = $11::jsonb, version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(email_id.as_str()),
            Param::from(status),
            Param::from(final_stop.as_ref().map(|s| s.reason)),
            Param::from(detail.clone()),
            Param::from(due_at.clone()),
            Param::from(forgets),
            Param::array(&copies_cc),
            Param::array(&copies_bcc),
            Param::json(&Value::Array(not_sent_to)),
        ],
    )
    .await?;
    let after = load_row(db, &place, &EMAIL, &email_id, false).await?.ok_or_else(|| Error::other(format!("the email {email_id} is gone")))?.to_json();
    log_change_json(&ctx, &EMAIL, Some(&email_row), &after);
    if status == "queued" || (status == "held" && due_at.is_some()) {
        let reserved = match &held {
            Some(HeldReservation::Reserved { id, .. }) => Some(id.as_str()),
            _ => None,
        };
        queue_email(
            &ctx,
            db,
            Queue {
                id: &email_id,
                status,
                due_at: due_at.as_deref(),
                via: s(&email_row, "via"),
                own_provider: email_row.get("own_provider").and_then(Value::as_str),
                purpose: &purpose_of,
                reservation_id: reserved,
                contact_id: email_row.get("contact_id").and_then(Value::as_str),
            },
        )
        .await?;
    }
    Ok(email_out(&after))
}

pub fn retry_tool() -> Tool {
    record_tool(Tool {
        name: "email.retry",
        title: "Send again an email the Wallet stopped",
        description: "For Conversations' retry of a message only (conversations.messages.retry): the email of that message, which our sending recorded as not sent because the Wallet could not cover it (blocked, wallet-empty), goes through the send path again from its own record, with the whole email it was written with: the Wallet's hold per recipient, a paused marketing stream and warm-up, where an agent may send, the send gate (suppressions, unsubscribes, preferences, consent) and the dispatcher. The answer is the email as it now stands: queued, held for later, or blocked again saying why. One that went on already is answered as it is.",
        input: z::object([("messageId", id())]),
        output: email_record(),
        tables: vec!["email_messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An email that went cannot be taken back."),
        principals: PRINCIPALS.to_vec(),
        consent: true,
        permission: Permission { module: "conversations", action: RoleAction::Send },
        nested_in: Some(vec!["conversations.messages.retry"]),
        includes: vec![SEND_LIMIT_CHECK, ADDRESSES],
        spends: Some(Spends {
            estimate: Arc::new(|_input, price| {
                estimate_at(
                    price,
                    &[(EMAIL_ITEM, 1.0)],
                    CostEstimate { amount_micros: EMAIL_GUIDE_MICROS, currency: "USD".into(), description: "One email through our sending, per recipient, held again".into() },
                )
            }),
            reserve: None,
            when_refused: None,
            named: None,
        }),
        examples: vec![json!({ "messageId": EXAMPLE_ID })],
        handler: handler(retry),
        ..Tool::default()
    })
}

async fn bulk_cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let job_ids = strings(input.get("bulkJobIds"));
    let waiting: Vec<Value> = rows(
        db,
        "SELECT * FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND bulk_job_id = ANY ($3::uuid[])
            AND status IN ('queued', 'held') AND sent_at IS NULL ORDER BY id FOR UPDATE",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&job_ids)],
    )
    .await?
    .iter()
    .map(|r| r.to_json())
    .collect();
    let queued: Vec<String> = waiting.iter().filter(|e| s(e, "status") == "queued" || !e.get("due_at").is_none_or(Value::is_null)).map(|e| s(e, "id").to_owned()).collect();
    let not_taken = withdraw_sends(db, "email", &queued).await?;
    let stoppable: Vec<&Value> = waiting
        .iter()
        .filter(|e| not_taken.iter().any(|id| id == s(e, "id")) || (s(e, "status") == "held" && e.get("due_at").is_none_or(Value::is_null)))
        .collect();
    if stoppable.is_empty() {
        return Ok(kept(&ctx, json!({ "cancelled": 0, "messageIds": [] })));
    }
    let ids: Vec<String> = stoppable.iter().map(|e| s(e, "id").to_owned()).collect();
    let after = rows(
        db,
        "UPDATE email_messages SET status = 'failed', status_detail = $4, block_reason = NULL, due_at = NULL, send_html = NULL, send_text = NULL, version = version + 1
          WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) RETURNING *",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(&ids), Param::from(CANCELLED_DETAIL)],
    )
    .await?;
    let mut message_ids = Vec::new();
    for row in &after {
        let row = row.to_json();
        if let Some(was) = stoppable.iter().find(|e| s(e, "id") == s(&row, "id")) {
            log_change_json(&ctx, &EMAIL, Some(was), &row);
        }
        if let Some(message_id) = row.get("message_id").and_then(Value::as_str) {
            message_ids.push(message_id.to_owned());
        }
    }
    Ok(json!({ "cancelled": after.len(), "messageIds": message_ids }))
}

pub fn bulk_cancel_tool() -> Tool {
    record_tool(Tool {
        name: "email.bulk.cancel",
        title: "Cancel a bulk send's emails not yet gone",
        description: "For an email Campaign's cancel (email-campaigns.cancel) and a bulk send's (conversations.bulk.cancel, inside records.bulk.cancel) only: the emails of its bulk sends (records.bulk.start's jobs) that have not left, queued, held for a later day while a domain warms up, scheduled, or held until sending resumes or a person approves, are cancelled, so none of them goes. Emails already sent stay sent. Answers how many were cancelled, and the conversation messages of those that were.",
        input: z::object([("bulkJobIds", z::array(id()).min(1).max(50))]),
        output: z::object([("cancelled", z::number().int()), ("messageIds", z::array(id()))]),
        tables: vec!["email_messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A cancelled email is not sent; send the Campaign again as a copy to reach its readers."),
        permission: Permission { module: "email", action: RoleAction::Send },
        nested_in: Some(vec!["email-campaigns.cancel", "conversations.bulk.cancel"]),
        examples: vec![json!({ "bulkJobIds": [EXAMPLE_ID] })],
        handler: handler(bulk_cancel),
        ..Tool::default()
    })
}

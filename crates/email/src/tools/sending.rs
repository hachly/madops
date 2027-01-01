// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::context::{CallResult, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, parse_instant_ms};
use madops_base::kit::db::{NewPublicToken, add_public_token};
use madops_base::kit::errors::setup_problem;
use madops_base::kit::usage::{UsageWhere, record_usage};
use madops_base::kit::{HIDDEN, claims_part, hide_secrets, hide_secrets_in, with_code};
use madops_base::params;
use madops_base::record::country::place_language;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, db_of, empty_merge_fields_words, invalid, kept, not_found, one, place_of, place_zone, record_tool, rows};
use madops_base::seams::engine::{DispatchSender, EnqueueSend, SEND_LIMIT_CHECK, enqueue_send, hold_outside_send_limit, scheduled_by, withdraw_sends};
use madops_base::seams::pages::{clean_email_html, html_text};
use madops_base::shared::email::{AUTO_GENERATED, MAX_EMAIL_HTML, normalise_email};
use madops_base::shared::hidden_addresses::{CopyRole, copy_stopped};
use madops_base::shared::html_text::{HtmlNode, body_end, end_tags, parse_html, text_content};
use madops_base::shared::html::escape_html;
use madops_base::shared::js;
use madops_base::shared::links::{LinkPlace, link_origin};
use madops_base::shared::still_due::STILL_DUE_TOOLS;
use madops_base::shared::wall_clock::date_of;
use madops_base::shared::wallet_refusal::{is_wallet_stop, wallet_not_sent, wallet_refused, wallet_stop};
use madops_base::shared::still_due::told_in_trash;
use madops_base::shared::words;
use madops_base::tenant::{PrincipalKind, is_ai};
use madops_base::tool::{ActionClass, CostEstimate, GuidePrice, HeldReservation, Permission, ReserveRequest, RoleAction, Spends, TakesAway, Tool, UndoRule, WhenRefused, estimate_at, handler};
use madops_base::visit_source::campaign_links;
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::common::{address_at, address_key, call_tool, pass_up, sees_contact, sender_name, sub_account_name, user_of};
use crate::document::{is_plain, link_works, placeholder_link};
use crate::objects::{EMAIL, load_row, log_change_json};
use crate::providers::email;
use crate::schemas::{ONE_LINE, attachment, email_record, header_text, id, instant, purpose, run_values, template_values};
use crate::system_email::{FramedEmail, SystemFrame, frame_system_email, system_allowed, system_email};
use crate::tokens::{LINK_TOKEN_KIND, LinkClaims, link_expiry, link_url, sign_link};
use crate::tools::domains::{can_send, connect_sending, default_sender, live_domain, ready_sender, sender_by_address, verified_reply_to};
use crate::tools::events::tracked_email_id;
use crate::tools::settings::{Checked, check_address, validation_settings};
use crate::tools::templates::{RenderOptions, at_version, live_template, render_template};

pub const EMAIL_ITEM: &str = "email.out";
const EMAIL_GUIDE_MICROS: i64 = 100;
const MAX_RECIPIENTS: usize = 50;
const CAP_RETRY_SECONDS: u64 = 15 * 60;
const BY_MACHINE: [PrincipalKind; 3] = [PrincipalKind::System, PrincipalKind::Workflow, PrincipalKind::LiveAiAgent];
pub const EMAIL_TRACKING: &str = "tracking.email.get";
const ADDRESSES: &str = "contacts.addresses.get";
const CONSENT_CHECK: &str = "consent.check";
const PERSONALIZE: &str = "links.personalize";
const BRAND_THEME: &str = "brands.theme.get";
pub const PUBLIC_PROFILE: &str = "clients.public-profile.get";
pub const PUBLIC_IMAGE: &str = "media.files.public-link";
const MAX_ATTACHMENT_BYTES: usize = 25 * 1024 * 1024;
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
        "subject": hide_secrets_in(&field("subject")),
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
    pub code: Option<String>,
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
    let data = ctx.tools().call("own-providers.list", json!({ "kind": "email" })).await?.into_result()?;
    let found = data.get("providers").and_then(Value::as_array).and_then(|list| {
        list.iter().find(|p| s(p, "status") != "disconnected" && strings(p.get("domainIds")).iter().any(|d| d == domain_id)).cloned()
    });
    Ok(found.map(|p| (s(&p, "id").to_owned(), s(&p, "provider").to_owned())))
}

pub async fn insert_email(ctx: &Ctx, db: &Db, place: &Place, mut e: NewEmail) -> Result<Value, Error> {
    let id = e.id.clone().unwrap_or_else(new_id);
    if !ONE_LINE_TEXT.is_match(&e.subject) {
        return Err(invalid("subject", "The subject must be one line: no line breaks or other control characters.").into());
    }
    if e.from_name.as_deref().is_some_and(|name| !ONE_LINE_TEXT.is_match(name)) {
        return Err(invalid("fromName", "The sender's name must be one line: no line breaks or other control characters.").into());
    }
    let gate = gate_of(ctx, db, place, &e.status, GateInput { to: &e.to, cc: &e.cc, bcc: &e.bcc, contact_id: e.contact_id.as_deref(), purpose: &e.purpose, topic: e.topic.as_deref(), leaving: false, trashed: told_in_trash(e.still_due.as_ref()) }).await?;
    if let Some(stop) = &gate.stop {
        e.status = stop.status.to_owned();
        e.block_reason = Some(stop.reason.to_owned());
        e.status_detail = Some(stop.detail.clone());
        e.due_at = None;
    }
    let not_sent_to = if gate.stop.is_some() { Vec::new() } else { not_sent_of(&gate.dropped) };
    if !not_sent_to.is_empty() {
        let (cc, bcc) = without_dropped(&e.cc, &e.bcc, &gate.dropped);
        e.cc = cc;
        e.bcc = bcc;
    }
    let queued = e.status == "queued" || (e.status == "held" && e.due_at.is_some());
    let keeps = queued || (e.status == "blocked" && is_wallet_stop(e.block_reason.as_deref()));
    let html = e.html.as_deref().map(hide_secrets);
    let text = e.text.as_deref().map(hide_secrets);
    let subject = if keeps { e.subject.clone() } else { hide_secrets(&e.subject) };
    let whole = |given: &Option<String>, shown: &Option<String>| given.as_deref().map(|t| with_code(t, e.code.as_deref())).filter(|t| keeps && shown.as_ref() != Some(t));
    let (send_html, send_text) = (whole(&e.html, &html), whole(&e.text, &text));
    let now = ctx.now();
    let sender = &ctx.tenant.principal;
    let author = match &sender.on_behalf_of {
        _ if !is_ai(sender.kind) || ctx.written_by_ai() => (sender.kind, &sender.id),
        Some(user) => (PrincipalKind::User, user),
        None => (PrincipalKind::System, &sender.id),
    };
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
            Param::from(subject),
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
            Param::from(author.0.as_str()),
            Param::from(author.1.as_str()),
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
            sender: scheduled_by(&ctx.tenant, "email.send").filter(|_| waits).map(|sender| DispatchSender { started_with: Some(ctx.listed_as.clone()), ..sender }),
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
    pub why: Option<String>,
}

fn stop(status: &'static str, reason: &'static str, detail: String) -> Stop {
    Stop { status, reason, detail, why: None }
}

fn health_stop(domain: &Value) -> Stop {
    let detail = format!("Held: marketing email from {} is paused for sending health. {}", s(domain, "domain"), s(domain, "paused_reason"));
    stop("held", "health-paused", js::trim(&detail).to_owned())
}

async fn day(db: &Db, place: &Place, value: &str) -> Result<String, Error> {
    let Some(at) = madops_base::js::date_parse(value) else { return Ok(String::new()) };
    Ok(date_of(at, &place_zone(db, place).await?).into_string())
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
            ..stop("blocked", "suppressed", format!("Not sent: email to {to} bounced on {} because the mailbox does not exist, so no business can email it for now.", day(db, place, &found.string("at")).await?))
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
            ..stop("blocked", "suppressed", format!("Not sent: email to {to} bounced on {}. An Admin may clear the bounce in the suppression list.", day(db, place, &bounce.string("at")).await?))
        }));
    }
    if let Some(complaint) = find("complaint") {
        return Ok(Some(Stop {
            why: Some("marked as spam".into()),
            ..stop("blocked", "suppressed", format!("Not sent: {to} marked an email from this business as spam on {}.", day(db, place, &complaint.string("at")).await?))
        }));
    }
    if purpose != "marketing" {
        return Ok(None);
    }
    let prefs = one(db, "SELECT topics FROM email_preferences WHERE sub_account_id = $1 AND account_id = $2 AND address = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), to]).await?;
    if let Some(Value::Array(topics)) = prefs.map(|p| p.value("topics")) {
        let topics: Vec<String> = topics.iter().filter_map(Value::as_str).map(str::to_owned).collect();
        if !topics.is_empty() && topic.is_none_or(|t| !topics.iter().any(|x| x == t)) {
            let kept_topics = topics.join(", ");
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

async fn consent_stop(ctx: &Ctx, contact_id: Option<&str>, to: &str, purpose: &str, trashed: bool) -> Result<Option<Stop>, Error> {
    let mut input = Map::new();
    if let Some(contact_id) = contact_id {
        input.insert("contactId".into(), json!(contact_id));
    }
    input.insert("destination".into(), json!({ "email": to }));
    input.insert("channel".into(), json!("email"));
    input.insert("purpose".into(), json!(purpose));
    input.insert("ai".into(), json!(ctx.written_by_ai()));
    input.insert("trashed".into(), json!(trashed));
    let decision = match call_tool(ctx, CONSENT_CHECK, Value::Object(input), None).await? {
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

async fn personalized(ctx: &Ctx, words: &str, contact_id: &str, to: &str) -> Result<String, Error> {
    if (!words.contains("/go/") && !words.contains("/links/")) || !holds_email(ctx, contact_id, to, false).await? {
        return Ok(words.to_owned());
    }
    match call_tool(ctx, PERSONALIZE, json!({ "text": words, "contactId": contact_id }), None).await? {
        CallResult::Ok { data, .. } => Ok(data.get("text").and_then(Value::as_str).map_or_else(|| words.to_owned(), str::to_owned)),
        CallResult::Err(_) => Ok(words.to_owned()),
    }
}

async fn addresses_of(ctx: &Ctx, contact_id: &str, trashed: bool) -> Result<Option<Value>, Error> {
    match call_tool(ctx, ADDRESSES, json!({ "id": contact_id, "trashed": trashed }), Some(format!("addresses:{contact_id}"))).await? {
        CallResult::Err(error) if error.code == ErrorCode::NotFound => Ok(None),
        CallResult::Err(error) => Err(pass_up(error)),
        CallResult::Ok { data, .. } => Ok(Some(data)),
    }
}

async fn holds_email(ctx: &Ctx, contact_id: &str, address: &str, trashed: bool) -> Result<bool, Error> {
    let Some(contact) = addresses_of(ctx, contact_id, trashed).await? else { return Ok(false) };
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
    pub trashed: bool,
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
        (Some(contact_id), Some(first)) if holds_email(ctx, contact_id, first, input.trashed).await? => Some(contact_id),
        _ => None,
    };
    for (index, address) in input.to.iter().enumerate() {
        if let Some(found) = consent_stop(ctx, if index == 0 { contact_id } else { None }, address, input.purpose, input.trashed).await? {
            return Ok(Gate { stop: Some(found), dropped });
        }
    }
    for (role, address) in &copies {
        if dropped.iter().any(|d| d.role == *role && &d.address == address) {
            continue;
        }
        if let Some(found) = consent_stop(ctx, None, address, input.purpose, false).await? {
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
    let ai = row.get("created_by_kind").and_then(Value::as_str).and_then(PrincipalKind::parse).is_some_and(is_ai);
    json!({ "channel": "email", "purpose": row.get("purpose"), "ai": ai, "trashed": told_in_trash(row.get("still_due")), "checks": checks })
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

pub async fn business_logo(ctx: &Ctx) -> Result<Option<String>, Error> {
    let CallResult::Ok { data: profile, .. } = call_tool(ctx, PUBLIC_PROFILE, json!({}), Some("system-email-business".into())).await? else { return Ok(None) };
    let Some(file) = str_in(&profile, "logoFileId") else { return Ok(None) };
    let CallResult::Ok { data: image, .. } = call_tool(ctx, PUBLIC_IMAGE, json!({ "id": file }), Some("system-email-logo".into())).await? else { return Ok(None) };
    Ok(str_in(&image, "publicUrl").map(str::to_owned))
}

async fn footer_of(ctx: &Ctx, purpose: &str) -> Result<(bool, bool), Error> {
    Ok(match call_tool(ctx, EMAIL_TRACKING, json!({ "purpose": purpose }), Some("tracking:footer".into())).await? {
        CallResult::Ok { data, .. } => (data["address"] == true, data["unsubscribe"] == true),
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => (true, purpose == "marketing"),
        CallResult::Err(error) => return Err(pass_up(error)),
    })
}

const UNSUBSCRIBE_WORDS: [&str; 14] = [
    "unsubscribe", "abmelden", "abbestellen", "désabonn", "désinscri", "darse de baja", "darme de baja", "disiscriv", "descadastr", "afmelden", "uitschrijven", "отписаться", "відписатися", "إلغاء الاشتراك",
];

fn unsubscribes_itself(html: Option<&str>, text: Option<&str>) -> bool {
    static URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"https?://[^\s<>()\[\]]+").unwrap());
    static UNSUBSCRIBE_ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[/.?&=]unsub(scribe)?([/.?&=#]|$)").unwrap());
    static LEFT_EMPTY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[?&;][^=&]+=(&|#|$)").unwrap());
    let counts = |href: &str, words: &dyn Fn() -> String| {
        let named = || {
            let words = words().to_lowercase();
            UNSUBSCRIBE_WORDS.iter().any(|word| words.contains(word))
        };
        !href.contains("{{") && !LEFT_EMPTY.is_match(href) && link_works(href) && !placeholder_link(href) && (UNSUBSCRIBE_ADDRESS.is_match(href) || named())
    };
    match html {
        Some(html) => {
            let nodes = parse_html(html);
            let mut pending: Vec<&HtmlNode> = nodes.iter().collect();
            while let Some(node) = pending.pop() {
                let HtmlNode::Element(element) = node else { continue };
                if element.name == "a" && element.ended && element.attr("href").is_some_and(|href| counts(js::trim(href), &|| text_content(&element.children))) {
                    return true;
                }
                if element.name != "blockquote" {
                    pending.extend(&element.children);
                }
            }
            false
        }
        None => text.unwrap_or_default().lines().filter(|line| !line.trim_start().starts_with('>')).any(|line| {
            let mut from = 0;
            URL.find_iter(line).any(|url| {
                let words = line[from..url.start()].rsplit(['.', '!', '?', ',']).next().unwrap_or_default();
                from = url.end();
                counts(url.as_str().trim_end_matches(['.', ',', ';', '!']), &|| words.to_owned())
            })
        }),
    }
}

async fn footer_address(ctx: &Ctx, place: &Place) -> Result<Option<String>, Error> {
    let data = call_tool(ctx, "sending-businesses.list", json!({ "limit": 200 }), None).await?.into_result()?;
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
    add_public_token(db, &NewPublicToken { kind: LINK_TOKEN_KIND.into(), value: Some(claims_part(&token).to_owned()), expires_at: expiry.map(|e| e as i64), plain: false }).await?;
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

fn footer_labels(language: &str) -> [String; 2] {
    ["server.email.unsubscribe", "server.email.preferences"].map(|key| words::words(language, key, &[]))
}

async fn marketing_links(ctx: &Ctx, db: &Db, place: &Place, email_id: &str, to: &str, address: Option<&str>) -> Result<MarketingLinks, Error> {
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
    let language = place_language(db, place).await?;
    let [leave, choose] = footer_labels(language);
    let text = format!("\n\n--\n{}{}\n{}", address.map_or_else(String::new, |a| format!("{a}\n")), words::labelled(language, &leave, &unsubscribe), words::labelled(language, &choose, &preferences));
    let html = format!(
        "{}<a href=\"{unsubscribe}\">{}</a> &middot; <a href=\"{preferences}\">{}</a>",
        address.map_or_else(String::new, |a| format!("{}<br>", escape_html(a))),
        escape_html(&leave),
        escape_html(&choose)
    );
    Ok(MarketingLinks { unsubscribe, preferences, headers, text, html })
}

fn with_footer(html: &str, words: &str) -> String {
    let style = "font-family:Arial,sans-serif;font-size:12px;line-height:18px;color:#6b7280";
    let Some(end) = body_end(html) else { return format!("{html}{}<p style=\"{style}\">{words}</p>", end_tags(html)) };
    let row = format!("<table role=\"presentation\" align=\"center\" width=\"600\" cellpadding=\"0\" cellspacing=\"0\" border=\"0\" style=\"width:100%;max-width:600px;margin:0 auto\"><tr><td align=\"center\" style=\"padding:16px 24px 32px;text-align:center;{style}\">{words}</td></tr></table>");
    format!("{}{}{row}{}", &html[..end], end_tags(&html[..end]), &html[end..])
}

struct Answered {
    mailbox_id: String,
    address: String,
    thread: Value,
}

async fn answered_through(ctx: &Ctx, db: &Db, place: &Place, ids: &[String]) -> Result<Option<Answered>, Error> {
    let user_id = user_of(ctx);
    if ids.is_empty() || user_id.is_none() && ctx.tenant.principal.kind != PrincipalKind::LiveAiAgent {
        return Ok(None);
    }
    let found = rows(
        db,
        "SELECT mm.conversation_message_id, mm.mailbox_id, mb.address, mm.provider_id, mm.thread_id, mm.rfc_message_id, mm.references_ids
     FROM email_mailbox_mail mm JOIN email_mailboxes mb ON mb.sub_account_id = mm.sub_account_id AND mb.account_id = mm.account_id AND mb.id = mm.mailbox_id
     WHERE mm.sub_account_id = $1 AND mm.account_id = $2 AND mm.conversation_message_id = ANY ($3::uuid[]) AND (mb.owner_id = $4 OR mb.visibility = 'shared') AND mb.status <> 'disconnected'",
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

async fn sends_from(db: &Db, place: &Place, user_id: Option<&str>, came_to: &[String], answered: Option<&Answered>) -> Result<Option<String>, Error> {
    for address in came_to {
        let address = match tracked_email_id(address) {
            None => Some(address.to_lowercase()),
            Some(tracked) => {
                one(db, "SELECT from_address FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), tracked.as_str()])
                    .await?
                    .and_then(|r| r.str("from_address"))
            }
        };
        if let Some(address) = address
            && let Some(sender) = sender_by_address(db, place, &address).await?
            && can_send(live_domain(db, place, &sender.string("domain_id"), false).await?.as_ref())
        {
            return Ok(Some(address));
        }
    }
    if let Some(answered) = answered {
        return Ok(Some(answered.address.clone()));
    }
    let sender = match ready_sender(db, place, user_id).await? {
        None => default_sender(db, place, user_id).await?,
        ready => ready,
    };
    Ok(sender.map(|r| r.string("address")))
}

pub async fn pick_sender(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let user_id = user_of(&ctx);
    let answered = answered_through(&ctx, db, &place, &strings(input.get("answers"))).await?;
    let from = match sends_from(db, &place, user_id.as_deref(), &strings(input.get("cameTo")), answered.as_ref()).await? {
        Some(from) => from,
        None => email().neutral_from().await?,
    };
    Ok(json!({ "from": from }))
}

fn str_in<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

fn quota(reason: &str, why: &str) -> Error {
    let mut error = ToolError::wallet_refused(reason, format!("{}{why}", wallet_refused(reason, None)));
    if reason == "daily_cap" || reason == "monthly_cap" {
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
    let to_many = input_purpose == "marketing" || bulk;
    let (shows_address, unsubscribe_on) = if to_many || input.get("system").is_some() { footer_of(&ctx, &input_purpose).await? } else { (true, false) };
    if (input_purpose == "marketing" || bulk && unsubscribe_on) && cc.len() + bcc.len() > 0 {
        return Err(setup_problem(invalid(
            if !cc.is_empty() { "cc" } else { "bcc" },
            "A marketing or bulk email goes to its one recipient alone: its unsubscribe link is theirs, so it takes no Cc or Bcc.",
        ))
        .into());
    }
    let contact_id = str_in(&input, "contactId").map(str::to_owned);
    let trashed = ctx.tenant.principal.kind == PrincipalKind::System && told_in_trash(input.get("stillDue"));
    let contact = match &contact_id {
        None => None,
        Some(id) => Some(addresses_of(&ctx, id, trashed).await?.ok_or_else(not_found)?),
    };
    let user_id = user_of(&ctx);
    let from_input = str_in(&input, "from").map(str::to_owned);
    let answers = strings(input.get("answers"));
    let answered = answered_through(&ctx, db, &place, &answers).await?;
    let chosen = match &from_input {
        Some(from) => Some(from.clone()),
        None => sends_from(db, &place, user_id.as_deref(), &strings(input.get("cameTo")), answered.as_ref()).await?,
    };
    let neutral = chosen.is_none();
    let from = match &chosen {
        None => deps.neutral_from().await?,
        Some(chosen) => address_key(chosen),
    };
    if neutral {
        connect_sending(db, &place).await?;
    }
    let through = answered.as_ref().map(|a| a.mailbox_id.clone());
    let mailbox = one(
        db,
        "SELECT * FROM email_mailboxes WHERE sub_account_id = $1 AND account_id = $2 AND (id = $3 OR owner_id = $4) AND address = $5 AND status <> 'disconnected' ORDER BY id IS NOT DISTINCT FROM $3 DESC, connected_at DESC LIMIT 1",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(through), Param::from(user_id.clone()), Param::from(from.as_str())],
    )
    .await?
    .map(|r| r.to_json());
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

    let mut html = str_in(&input, "html").filter(|html| !js::trim(html).is_empty()).map(|html| clean_email_html(&deps.platform()?.seams, html)).transpose()?;
    let mut text = str_in(&input, "text").map(str::to_owned);
    let mut subject = str_in(&input, "subject").map(str::to_owned);
    let mut without: Vec<String> = Vec::new();
    if let Some(template_id) = str_in(&input, "templateId") {
        let by_itself = bulk || ctx.tenant.principal.kind == PrincipalKind::Workflow;
        let template = live_template(db, &place, template_id, false).await?.ok_or_else(not_found)?;
        let shown = at_version(&template, input.get("templateVersion").and_then(Value::as_i64));
        let rendered = render_template(
            &ctx,
            db,
            &place,
            &shown,
            RenderOptions {
                contact_id: str_in(&input, "aboutContactId").or(contact_id.as_deref()),
                values: crate::schemas::values_of(input.get("values").unwrap_or(&Value::Null)),
                run_values: input.get("runValues"),
                preview_text: str_in(&input, "previewText"),
                device: "desktop",
                mode: "light",
                whole: by_itself,
                as_written: false,
            },
        )
        .await?;
        if rendered.held || !(by_itself || rendered.empty.is_empty()) {
            return Err(invalid("templateId", empty_merge_fields_words(&rendered.empty)).into());
        }
        without = rendered.empty.clone();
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
    let shows_link = unsubscribe_on && !unsubscribes_itself(html.as_deref(), text.as_deref());
    if let Some(contact) = &contact_id {
        if let Some(h) = &html {
            html = Some(personalized(&ctx, h, contact, &to).await?);
        }
        if let Some(t) = &text {
            text = Some(personalized(&ctx, t, contact, &to).await?);
        }
    }
    let named = |key: &str| input.get("values").and_then(|v| v.get(key)).and_then(Value::as_str);
    if let (true, Some(name), Some(campaign)) = (bulk, named("campaign.name"), named("campaign.id")) {
        html = html.map(|h| campaign_links(&h, true, name, campaign));
        text = text.map(|t| campaign_links(&t, false, name, campaign));
    }
    let mut text = match text {
        Some(t) => t,
        None => match &html {
            None => String::new(),
            Some(h) => html_text(&deps.platform()?.seams, h)?,
        },
    };
    let words = if str_in(&input, "text").is_none() { json!(hide_secrets(&text)) } else { Value::Null };
    let attachments = input.get("attachments").and_then(Value::as_array).cloned().unwrap_or_default();
    let bytes: usize = attachments.iter().map(|a| base64_len(s(a, "contentBase64"))).sum();
    if bytes > MAX_ATTACHMENT_BYTES {
        return Err(invalid("attachments", "The attachments are over 25 MB together.").into());
    }

    let ours = mailbox.is_none() && own.is_none();
    let held = ctx.reservation.clone();
    if let (true, Some(HeldReservation::Refused { reason, .. }), true) = (ours, &held, bulk) {
        let checks = if validation_settings(db, &place).await?.enabled { " Each address check before an email is a paid service too." } else { "" };
        return Err(quota(reason, checks));
    }
    let mut stopped: Option<Stop> = match (&held, ours) {
        (Some(HeldReservation::Refused { reason, .. }), true) => Some(stop("blocked", wallet_stop(reason), wallet_not_sent(reason, None))),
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
                Checked::Refused { reason, .. } => return Err(quota(&reason, " It pays for each address check before its email goes.")),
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
                action.url = personalized(&ctx, &action.url, contact, &to).await?;
            }
            Some(asked)
        }
        (asked, _) => asked,
    };
    let mut footer_links: Vec<(String, String)> = Vec::new();
    let mut postal: Option<String> = None;
    if to_many {
        if shows_address {
            postal = footer_address(&ctx, &place).await?;
        }
        let links = if unsubscribe_on || input_purpose == "marketing" && ours { Some(marketing_links(&ctx, db, &place, &id, &to, postal.as_deref()).await?) } else { None };
        if let Some(links) = &links {
            headers = links.headers.clone();
        }
        let line = links.filter(|_| shows_link);
        if system.is_some() {
            if let Some(links) = line {
                let [leave, choose] = footer_labels(place_language(db, &place).await?);
                footer_links.push((leave, links.unsubscribe));
                footer_links.push((choose, links.preferences));
            }
        } else if let Some((plain, marked)) = line.map(|links| (links.text, links.html)).or_else(|| postal.as_deref().map(|a| (format!("\n\n--\n{a}"), escape_html(a)))) {
            text = format!("{text}{plain}");
            if let Some(h) = &html {
                html = Some(with_footer(h, &marked));
            }
        }
    } else if let Some(unsubscribe) = str_in(&input, "unsubscribe") {
        let language = place_language(db, &place).await?;
        let [leave, _] = footer_labels(language);
        headers = Map::new();
        headers.insert("List-Unsubscribe".into(), json!(format!("<{unsubscribe}>")));
        headers.insert("List-Unsubscribe-Post".into(), json!("List-Unsubscribe=One-Click"));
        if system.is_some() {
            footer_links.push((leave, unsubscribe.to_owned()));
        } else {
            text = format!("{text}\n\n--\n{}", words::labelled(language, &leave, unsubscribe));
            if let Some(h) = &html {
                html = Some(with_footer(h, &format!("<a href=\"{}\">{}</a>", escape_html(unsubscribe), escape_html(&leave))));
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
        if postal.is_none() && shows_address {
            postal = footer_address(&ctx, &place).await?;
        }
        let framed = frame_system_email(
            system,
            FramedEmail { subject: &subject, html: html.as_deref(), text: &text },
            SystemFrame { business: business.clone(), logo: business_logo(&ctx).await?, colour, from: vec![postal.clone().unwrap_or_else(|| business.clone())], links: footer_links },
        );
        html = Some(framed.html);
        text = framed.text;
    }
    if (mailbox.is_none() || ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent) && (BY_MACHINE.contains(&ctx.tenant.principal.kind) || ctx.not_by_a_person()) {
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
            Some(d) if !d.value("records").as_array().is_some_and(|all| all.iter().any(|r| r["kind"] == "mx" && r["status"] != "verified")) => Some(tracked_reply_to(&id, &d.string("reply_domain"))),
            None if !neutral => None,
            _ => Some(tracked_reply_to(&id, &deps.zones().neutral_reply_domain)),
        })
    };
    let reserved_id = match &held {
        Some(HeldReservation::Reserved { id, .. }) => Some(id.clone()),
        _ => None,
    };
    let new = NewEmail {
        id: Some(id.clone()),
        code: str_in(&input, "code").map(str::to_owned),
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
            Some(at) => Some(format!("Scheduled for {}; consent and suppression are checked again when it goes.", iso_ms(at))),
            None => stopped.as_ref().map(|s| s.detail.clone()),
        },
        reply_to,
        via: if mailbox.is_some() { "mailbox".into() } else if own.is_some() { "own-provider".into() } else { "ours".into() },
        own_provider: own.clone(),
        test: false,
        due_at: scheduled.map(iso_ms),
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
    let row = insert_email(&ctx, db, &place, new).await?;
    if let Some(reserved) = &reserved_id {
        if !ours || s(&row, "status") != "queued" {
            release_usage(&ctx, format!("email:release:{id}"), reserved)?;
        }
    }
    let mut out = email_out(&row);
    out["text"] = words;
    if !without.is_empty() {
        out["without"] = json!(without);
    }
    Ok(out)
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
        description: "Sends one email through our sending (or the caller's connected mailbox when \"from\" is its address), from a verified sender address; without \"from\", a reply goes through the connected mailbox the conversation's email came through, when it is the caller's own or shared with the team; otherwise it goes from their own default sender, else the Sub-account's, else its first ready one, or ours when it has none, never silently from a personal mailbox. Suppression, unsubscribes, consent and a paused marketing stream do not refuse the call: the email is recorded as \"blocked\" (never sent) or \"held\" (goes later), saying why. Marketing email carries a one-click unsubscribe and, in its footer, our unsubscribe link and the business's postal address when it has one; tracking.set turns either off.",
        input: z::object([
            ("to", z::string()),
            ("contactId", id().optional()),
            ("aboutContactId", z::internal_field(id(), &["conversations.send"]).optional()),
            ("from", z::string().optional()),
            ("fromName", header_text().trim().min(1).optional()),
            ("replyTo", z::string().max(320).optional()),
            ("notice", z::object([("replyTo", z::string().max(320).optional())]).optional()),
            ("subject", header_text().min(1).optional()),
            ("html", z::string().max(MAX_EMAIL_HTML).optional()),
            ("text", z::string().optional()),
            ("templateId", id().optional()),
            ("templateVersion", z::number().int().positive().optional()),
            ("previewText", z::string().max(500).optional()),
            ("values", template_values().optional()),
            ("runValues", z::internal_field(run_values(), &["conversations.send"]).optional()),
            ("purpose", purpose()),
            ("topic", z::string().optional()),
            ("cc", z::array(z::string()).optional()),
            ("bcc", z::array(z::string()).optional()),
            ("attachments", z::array(attachment()).optional()),
            ("messageId", id().optional()),
            ("answers", z::array(id()).max(50).optional()),
            ("cameTo", z::internal_field(z::array(z::string()), &["conversations.send"]).optional()),
            ("bulk", z::boolean().optional()),
            ("bulkJobId", z::internal_field(id(), &["conversations.send"]).optional()),
            ("code", z::internal_field(z::string().regex("^[0-9]{6}$", None), &["conversations.send"]).optional()),
            ("unsubscribe", z::url().optional()),
            ("stillDue", still_due.optional()),
            ("scheduledAt", instant().optional()),
            ("system", system_email().optional()),
        ]),
        output: email_record().extend([("text", z::string().nullable().describe("The words a template or the html gave the email, without its footer; null when the text was given."))]).extend([("without", z::array(z::string()).optional())]),
        tables: vec!["email_messages"],
        action_class: ActionClass::Irreversible,
        principals: PRINCIPALS.to_vec(),
        consent: true,
        permission: Permission { module: "conversations", action: RoleAction::Send },
        includes: vec!["sending-businesses.list", "own-providers.list", EMAIL_TRACKING, SEND_LIMIT_CHECK, CONSENT_CHECK, ADDRESSES, PERSONALIZE, BRAND_THEME, PUBLIC_PROFILE, PUBLIC_IMAGE, "custom-values.list", "phone-numbers.list"],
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
    if !is_wallet_stop(email_row.get("block_reason").and_then(Value::as_str)) {
        return Err(invalid("messageId", "This email was stopped by something other than the Wallet, which sending it again does not fix; its status says why.").into());
    }
    let send_html = text_of(&email_row, "send_html");
    let send_text = text_of(&email_row, "send_text");
    let html = text_of(&email_row, "html");
    let text = text_of(&email_row, "text");
    if send_html.is_none() && send_text.is_none() && [&html, &text].iter().any(|part| part.as_deref().is_some_and(|p| p.contains(HIDDEN))) {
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
        Some(HeldReservation::Refused { reason, .. }) => Some(stop("blocked", wallet_stop(reason), wallet_not_sent(reason, None))),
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
            trashed: told_in_trash(email_row.get("still_due")),
        },
    )
    .await?;
    let final_stop = gate.stop.clone().or(stopped);
    let (copies_cc, copies_bcc) = if gate.stop.is_none() { without_dropped(&cc, &bcc, &gate.dropped) } else { (cc.clone(), bcc.clone()) };
    let mut not_sent_to = email_row.get("copies_not_sent").and_then(Value::as_array).cloned().unwrap_or_default();
    if gate.stop.is_none() {
        not_sent_to.extend(not_sent_of(&gate.dropped));
    }
    let detail = final_stop.as_ref().map(|s| s.detail.clone());
    let status = final_stop.as_ref().map_or("queued", |s| s.status);
    if status == "blocked" && final_stop.as_ref().map(|s| s.reason) == email_row.get("block_reason").and_then(Value::as_str) && detail.as_deref() == email_row.get("status_detail").and_then(Value::as_str) {
        return Ok(kept(&ctx, email_out(&email_row)));
    }
    let email_id = s(&email_row, "id").to_owned();
    if let Some(HeldReservation::Reserved { id: hold_id, .. }) = &held {
        if status != "queued" {
            release_usage(&ctx, format!("email:release:{email_id}:{hold_id}"), hold_id)?;
        }
    }
    let forgets = status == "blocked" && !is_wallet_stop(final_stop.as_ref().map(|s| s.reason));
    db.query(
        "UPDATE email_messages SET status = $4, block_reason = $5, status_detail = $6, due_at = NULL,
           subject = CASE WHEN $7 THEN $11 ELSE subject END, send_html = CASE WHEN $7 THEN NULL ELSE send_html END, send_text = CASE WHEN $7 THEN NULL ELSE send_text END, cc_addresses = $8, bcc_addresses = $9,
           copies_not_sent = $10::jsonb, version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(email_id.as_str()),
            Param::from(status),
            Param::from(final_stop.as_ref().map(|s| s.reason)),
            Param::from(detail.clone()),
            Param::from(forgets),
            Param::array(&copies_cc),
            Param::array(&copies_bcc),
            Param::json(&Value::Array(not_sent_to)),
            Param::from(hide_secrets(s(&email_row, "subject"))),
        ],
    )
    .await?;
    let after = load_row(db, &place, &EMAIL, &email_id, false).await?.ok_or_else(|| Error::other(format!("the email {email_id} is gone")))?.to_json();
    log_change_json(&ctx, &EMAIL, Some(&email_row), &after);
    if status == "queued" {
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
                due_at: None,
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
        description: "For Conversations' retry of a message only (conversations.messages.retry): the email of that message, which our sending recorded as not sent because the Wallet stopped it, goes through the send path again from its own record, with the whole email it was written with: the Wallet's hold per recipient, a paused marketing stream, where an agent may send, the send gate (suppressions, unsubscribes, preferences, consent) and the dispatcher. The answer is the email as it now stands: queued, held for later, or blocked again saying why. One that went on already is answered as it is.",
        input: z::object([("messageId", id())]),
        output: email_record(),
        tables: vec!["email_messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An email that went cannot be taken back."),
        principals: PRINCIPALS.to_vec(),
        consent: true,
        permission: Permission { module: "conversations", action: RoleAction::Send },
        nested_in: Some(vec!["conversations.messages.retry"]),
        includes: vec![SEND_LIMIT_CHECK, CONSENT_CHECK, ADDRESSES],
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
        description: "For an email Campaign's cancel (email-campaigns.cancel) and a bulk send's (conversations.bulk.cancel, inside records.bulk.cancel) only: the emails of its bulk sends (records.bulk.start's jobs) that have not left, queued, scheduled, or held until sending resumes or a person approves, are cancelled, so none of them goes. Emails already sent stay sent. Answers how many were cancelled, and the conversation messages of those that were.",
        input: z::object([("bulkJobIds", z::array(id()).min(1).max(50))]),
        output: z::object([("cancelled", z::number().int()), ("messageIds", z::array(id()))]),
        tables: vec!["email_messages"],
        action_class: ActionClass::Irreversible,
        takes_away: TakesAway::Yes,
        undo: UndoRule::none("A cancelled email is not sent; send the Campaign again as a copy to reach its readers."),
        permission: Permission { module: "email", action: RoleAction::Send },
        nested_in: Some(vec!["email-campaigns.cancel", "conversations.bulk.cancel"]),
        examples: vec![json!({ "bulkJobIds": [EXAMPLE_ID] })],
        handler: handler(bulk_cancel),
        ..Tool::default()
    })
}

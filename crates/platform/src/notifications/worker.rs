// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use madops_base::attention::{AD_AUDIENCE_EMPTIED, AD_AUDIENCE_LEFT};
use madops_base::bearer::new_bearer;
use madops_base::context::CallResult;
use madops_base::db::{Database, Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::ids::{is_uuid, uuidv7 as uuidv7_at, uuidv7_time};
use madops_base::front::config::{Role, installed_config};
use madops_base::js::{js_keys, truthy};
use madops_base::json::{iso_ms, js_number, stringify};
use madops_base::kit::staff_mail::MailReader;
use madops_base::kit::outbox::{Connect, EventBody, OUTBOX_RETENTION_MS, OutboxEvent, Publish, RelayOptions, SnapshotRelay, under_account_now};
use madops_base::kit::{app_link, fix_page, is_app_page, sign_claims, uuidv7};
use madops_base::record::country::reader_language;
use madops_base::outbox::append_notices;
use madops_base::record::{CONTACT_NEWS, LoadFields, Logged, MEMBER_WROTE, Place, follow_on_records, hidden_keys, load_fields, say_changes, told_instead, told_of_news, user_access, users_who_may, who_is_told, PAYMENT_FAILED, Told};
use madops_base::runtime::{CallOptions, Platform};
use madops_base::seams::declared::brands::brands;
use madops_base::seams::declared::platform::OutgoingEmail;
use madops_base::seams::live::{NEEDS_ATTENTION, NOTIFIED};
use madops_base::shared::domain_name::routable;
use madops_base::shared::email_layout::EmailBlock;
use madops_base::shared::phone::display_phones;
use madops_base::shared::system_emails::SystemEmailKind;
use madops_base::shared::words::{counted, language_of};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{RoleAction, Surface};
use regex::Regex;
use serde_json::{Map, Value, json};

use super::emails::{NoticeMail, Row as MailRow, local_times, confirm_by_password_email, email_confirm_email, handover_email, handover_ended_email, invitation_email, notification_email, password_reset_email, sign_in_paused_email, signup_notify_email};
use super::{NOTIFICATION_LINE, js_string};
use super::mail::{FromOf, WordedAt, brand_name, from_of, report, send_mail, unconfirmed_to, worded};
use super::attention::{AGENCY_MODULES, DISMISSED};
use super::notify::{ABOUT, NOBODY_ANSWERED, NOTIFICATION_KINDS, Recipients, WAITING, choice_for, recipients_of, titled};
use super::subjects::{CUSTOMER_WROTE, MAIL_SUBJECT, is_record_kind, kind_page, mail_described, notification_body, subject_action, subject_page};
use crate::auth::{install_host, signup_hosts};
use crate::access::webhooks::{Fetched, HookFetch, TenantFetch, queue_deliveries};
use crate::setup::forget_person;
use crate::people::invitations::{keep_link, link_host, link_secret};
use crate::people::{clock_for, preferences_of, time_zone_for};
use crate::sign_in::{EMAIL_CONFIRM_LINK, EMAIL_CONFIRM_REQUESTED, PASSWORD_UNCHOSEN, Who, email_unconfirmed, given_by_copy, sign_in_marked, sign_in_user};
use crate::util::{INVITATION_LINK, PASSWORD_RESET, derived_id, hash, migrator};
use super::welcome;
use madops_base::json::str_in as str_of;

pub const CONSUMER: &str = "platform.notifications";

fn link_key(platform: &Platform) -> Option<[u8; 32]> {
    platform.key("tool-links").ok()
}

fn signup_notify(platform: &Platform) -> Option<String> {
    platform.env("MADOS_SIGNUP_NOTIFY_EMAIL").map(|v| crate::util::js_trim(v).to_owned()).filter(|v| !v.is_empty())
}

struct OutgoingCall {
    url: String,
    body: String,
    event_id: String,
}

struct EventRow {
    event_id: String,
    account_id: String,
    sub_account_id: Option<String>,
    event_type: String,
    record_kind: Option<String>,
    record_id: Option<String>,
    data: Map<String, Value>,
    activity_id: Option<String>,
}

async fn user_name(db: &Db, account_id: &str, user_id: &str) -> Result<String, Error> {
    let found = db.query("SELECT name FROM users WHERE account_id = $1 AND id = $2", &[Param::from(account_id), Param::from(user_id)]).await?;
    Ok(found.first().map(|r| r.string("name")).unwrap_or_default())
}

const DONE_TO_YOU: [&str; 8] = ["records.owner.assigned", "records.follower.added", "records.followers.summary", "records.note.mentioned", "tasks.assigned", "conversations.assigned", "tickets.opened", "tickets.updated"];

#[derive(Default)]
struct Raised {
    import: bool,
    by: Option<String>,
}

async fn raised_by(db: &Db, event: &EventRow) -> Result<Raised, Error> {
    let Some(activity_id) = event.activity_id.as_deref().filter(|a| !a.is_empty()) else { return Ok(Raised::default()) };
    let found = db
        .query("SELECT principal_kind, principal_id, on_behalf_of FROM activity_log WHERE account_id = $1 AND id = $2", &[Param::from(event.account_id.as_str()), Param::from(activity_id)])
        .await?;
    let Some(entry) = found.first() else { return Ok(Raised::default()) };
    let kind = entry.str("principal_kind").unwrap_or_default();
    let by = match kind.as_str() {
        "user" => entry.str("principal_id"),
        "connected-assistant" | "in-app-assistant" => entry.str("on_behalf_of"),
        _ => None,
    };
    Ok(Raised { import: kind == "import" && event.event_type != "platform.import.finished", by })
}

async fn tells(db: &Db, account_id: &str, sub_account_id: Option<&str>) -> Result<bool, Error> {
    let Some(sub) = sub_account_id else { return Ok(true) };
    let found = db.query("SELECT tenancy.sub_account_live($1, $2) AS live", &[Param::from(account_id), Param::from(sub)]).await?;
    Ok(found.first().and_then(|r| r.bool("live")) == Some(true))
}

static UPPER: LazyLock<Regex> = LazyLock::new(|| Regex::new("[A-Z]").expect("upper pattern"));

async fn subject_kind(db: &Db, event: &EventRow, record_id: &str, said: Option<&str>) -> Result<Option<String>, Error> {
    if let Some(sub) = &event.sub_account_id {
        let found = db
            .query("SELECT kind FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[Param::from(sub.as_str()), Param::from(event.account_id.as_str()), Param::from(record_id)])
            .await?;
        if let Some(row) = found.first() {
            return Ok(Some(row.string("kind")));
        }
    }
    if let Some(said) = said {
        return Ok(Some(said.to_owned()));
    }
    if event.record_id.as_deref() == Some(record_id) {
        return Ok(event.record_kind.clone());
    }
    let key = js_keys(&event.data).into_iter().find(|k| k.encode_utf16().count() > 2 && k.ends_with("Id") && event.data.get(*k).and_then(Value::as_str) == Some(record_id));
    Ok(key.map(|k| UPPER.replace_all(&k[..k.len() - 2], |c: &regex::Captures<'_>| format!("-{}", c[0].to_lowercase())).into_owned()))
}

const HANDOVER_STARTED: &str = "handovers.started";
const HANDOVER_LINK_ASKED: &str = "handovers.link.asked";
const HANDOVER_CANCELLED: &str = "handovers.cancelled";
const HANDOVER_ACCEPTED: &str = "handovers.accepted";
const HANDOVER_DECLINED: &str = "handovers.declined";
const CONTACT_ERASED: &str = "contacts.erased";
const CONVERSATIONS_JOINED: &str = "conversations.merged";
const MESSAGES_MOVED: &str = "conversations.messages.moved";

const NAMED: [&str; 21] = [
    CONTACT_ERASED,
    CONVERSATIONS_JOINED,
    MESSAGES_MOVED,
    HANDOVER_STARTED,
    HANDOVER_LINK_ASKED,
    HANDOVER_CANCELLED,
    HANDOVER_ACCEPTED,
    HANDOVER_DECLINED,
    DISMISSED,
    "records.owner.assigned",
    "records.follower.added",
    "records.note.mentioned",
    "users.invited",
    "tasks.assigned",
    "tasks.can-start",
    "needs-attention.raised",
    "payments.needs-attention",
    "apps.uninstalled",
    "auth.password-reset.requested",
    "auth.sign-in.paused",
    EMAIL_CONFIRM_REQUESTED,
];

const SITE_EVENTS: [&str; 3] = ["sites.project.published", "sites.domain.verified", "sites.abuse.reported"];
const LISTING_SUBMITTED: &str = "marketplace.listing.submitted";
fn relevant(type_: &str, data: &Map<String, Value>) -> bool {
    (type_ == "accounts.created" && data.get("signupHost").is_some_and(Value::is_string))
        || (SITE_EVENTS.contains(&type_) && data.get("operatorSite").is_some_and(Value::is_object))
        || NAMED.contains(&type_)
        || type_ == LISTING_SUBMITTED
        || type_ == welcome::EMAIL_CONFIRMED
        || welcome::welcomes(type_, data)
        || data.contains_key("notify")
        || data.contains_key("attention")
        || data.contains_key("attentionResolved")
}

fn object_of(value: Option<&Value>) -> Option<&Map<String, Value>> {
    match value {
        Some(Value::Object(map)) => Some(map),
        _ => None,
    }
}

fn is_object(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Object(_) | Value::Array(_)))
}

fn open_it() -> Value {
    json!({ "label": "Open it", "tool": null, "input": null, "url": null })
}

fn attention_of(platform: &Platform, type_: &str, data: &Map<String, Value>, sub_account_id: Option<&str>) -> Option<Map<String, Value>> {
    let str_at = |value: Option<&Value>| value.and_then(Value::as_str).unwrap_or("").to_owned();
    let attention = data.get("attention");
    if is_object(attention) && attention.and_then(|a| a.get("key")).is_some_and(Value::is_string) {
        let given = object_of(attention).cloned().unwrap_or_default();
        let mut out = Map::new();
        out.insert("kind".into(), json!("attention"));
        out.insert("title".into(), json!(""));
        out.insert("detail".into(), json!(""));
        out.insert("about".into(), Value::Null);
        out.insert("fix".into(), open_it());
        out.insert("deadline".into(), Value::Null);
        out.insert("right".into(), json!({ "module": "settings", "action": "manage-settings" }));
        for key in js_keys(&given) {
            out.insert(key.clone(), given.get(key).cloned().unwrap_or(Value::Null));
        }
        return Some(out);
    }
    if type_ == "needs-attention.raised" && !str_at(data.get("title")).is_empty() {
        let about = if is_object(data.get("about")) { data.get("about").cloned() } else { None };
        let fix = if is_object(data.get("fix")) { data.get("fix").cloned().unwrap_or(Value::Null) } else { open_it() };
        let named = fix.get("tool").and_then(Value::as_str);
        let tool = named.and_then(|name| platform.catalogue().into_iter().find(|t| t.name == name));
        let given = data.get("right").filter(|r| is_object(Some(r)));
        let right = match given {
            Some(r) if !str_at(r.get("module")).is_empty() && !str_at(r.get("action")).is_empty() => json!({ "module": str_at(r.get("module")), "action": str_at(r.get("action")) }),
            _ => match tool {
                Some(tool) => json!({ "module": tool.permission.module, "action": tool.permission.action.as_str() }),
                None => json!({ "module": "settings", "action": "manage-settings" }),
            },
        };
        let about_part = |key: &str| about.as_ref().map_or(String::new(), |a| str_at(a.get(key)));
        let kind = str_at(data.get("kind"));
        let mut out = Map::new();
        out.insert("key".into(), json!(format!("{kind}:{}:{}", about_part("kind"), about_part("id"))));
        out.insert("kind".into(), json!(if kind.is_empty() { "attention".to_owned() } else { kind.clone() }));
        out.insert("title".into(), json!(str_at(data.get("title"))));
        out.insert("detail".into(), json!(str_at(data.get("detail"))));
        out.insert("about".into(), about.unwrap_or(Value::Null));
        out.insert("fix".into(), fix);
        out.insert("right".into(), right);
        let others = str_at(data.get("othersSee"));
        if !others.is_empty() {
            out.insert("othersSee".into(), json!(others));
        }
        if let Some(refused) = data.get("refused").filter(|r| is_object(Some(r))) {
            out.insert("refused".into(), refused.clone());
        }
        return Some(out);
    }
    if type_ == "payments.needs-attention" && !str_at(data.get("message")).is_empty() {
        let account = str_at(data.get("paymentAccountId"));
        let payment = str_at(data.get("paymentId"));
        let about = if !account.is_empty() {
            Some(("payment-account", account))
        } else if !payment.is_empty() {
            Some(("payment", payment))
        } else {
            None
        };
        let mut out = Map::new();
        let refund = about.as_ref().is_some_and(|a| a.0 == "payment");
        let id = about.as_ref().map_or("", |a| a.1.as_str());
        out.insert("key".into(), json!(if refund { format!("refund-failed:{id}") } else { format!("payments:{}:{id}", about.as_ref().map_or("", |a| a.0)) }));
        out.insert("kind".into(), json!("payments"));
        out.insert("title".into(), json!(if refund { "A refund could not be made" } else { "The payment provider needs more details" }));
        out.insert("detail".into(), json!(str_at(data.get("message"))));
        out.insert("about".into(), about.as_ref().map_or(Value::Null, |(kind, id)| json!({ "kind": kind, "id": id })));
        out.insert("fix".into(), json!({ "label": if refund { "Open payments" } else { "Open payment settings" }, "tool": null, "input": null, "url": fix_page(sub_account_id, if refund { "payments" } else { "settings/payment-accounts" }) }));
        out.insert("right".into(), json!({ "module": "payments", "action": "manage-settings" }));
        return Some(out);
    }
    None
}

fn mail_of(from: String, to: String, laid: madops_base::shared::email_layout::LaidOutEmail, sub_account_id: Option<String>) -> OutgoingEmail {
    OutgoingEmail { from, to: vec![to], subject: laid.subject, text: laid.text, html: laid.html, sub_account_id, ..OutgoingEmail::default() }
}

async fn signup_notice(platform: &Platform, db: &Db, event: &EventRow, to: &str) -> Result<OutgoingEmail, Error> {
    let data = &event.data;
    let said = |key: &str| match data.get(key) {
        Some(Value::String(value)) if !value.is_empty() => value.clone(),
        _ => "not given".to_owned(),
    };
    let found = db
        .query("SELECT name, email FROM users WHERE account_id = $1 AND id = $2", &[Param::from(event.account_id.as_str()), Param::from_value(data.get("ownerUserId").unwrap_or(&Value::Null))])
        .await?;
    let owner = found.first();
    let business = brand_name(db, &event.account_id, None, Some(&js_string(data.get("brandId")))).await?;
    let FromOf { from, look, .. } = from_of(platform, db, &js_string(data.get("installAccountId")), None, None).await?;
    let signed_with = match said("emailFrom").as_str() {
        "google" => "Google".to_owned(),
        "microsoft" => "Microsoft".to_owned(),
        "apple" => "Apple".to_owned(),
        "email-code" | "typed" => "Email".to_owned(),
        other => other.to_owned(),
    };
    let businesses = match data.get("kind").and_then(Value::as_str) {
        Some("single-business") => "One",
        Some("agency") => "Several",
        _ => "Not given",
    };
    let mut plan = said("planId");
    if let Some(first) = plan.get(..1) {
        plan = format!("{}{}", first.to_uppercase(), &plan[1..]);
    }
    if !matches!(said("planId").as_str(), "free" | "not given") {
        plan = match said("interval").as_str() {
            "year" => format!("{plan}, yearly"),
            "month" => format!("{plan}, monthly"),
            _ => plan,
        };
    }
    let country = said("country");
    let mut rows = vec![
        ("Plan".to_owned(), plan),
        ("Businesses".to_owned(), businesses.to_owned()),
        ("Country".to_owned(), madops_base::shared::regions::region_name(&country).map_or(country, str::to_owned)),
        ("Signed up with".to_owned(), signed_with),
    ];
    for (label, key) in [("Came from", "source"), ("Campaign", "campaign"), ("First page", "landing")] {
        if let Some(value) = data.get(key).and_then(Value::as_str) {
            rows.push((label.to_owned(), value.to_owned()));
        }
    }
    let owner_name = owner.and_then(|o| o.str("name")).filter(|n| !n.is_empty()).unwrap_or_else(|| "Name not given".into());
    let owner_email = owner.and_then(|o| o.str("email")).unwrap_or_default();
    let operator = data.get("signupHost").and_then(Value::as_str).and_then(|host| app_link(host, "/operator").ok());
    Ok(mail_of(from, to.to_owned(), signup_notify_email(&look, &business, (&owner_name, &owner_email), rows, operator.as_deref()), None))
}

async fn confirmation_mail(platform: &Platform, db: &Db, key: &[u8], account_id: &str, brand_id: &str, host: &str, user_id: &str, email: &str) -> Result<OutgoingEmail, Error> {
    let token = sign_claims(key, &json!({ "k": EMAIL_CONFIRM_LINK, "u": user_id, "b": brand_id, "h": host, "x": platform.now() + 365 * 86_400_000 }));
    let FromOf { from, look, .. } = from_of(platform, db, account_id, None, Some(brand_id)).await?;
    let link = app_link(host, &format!("/auth/email/confirm?token={token}"))?;
    let sign_in = app_link(host, "/sign-in")?;
    let language = reader_language(db, account_id, Some(brand_id), Some(user_id)).await?;
    Ok(mail_of(from, email.to_owned(), email_confirm_email(&look, language, &link, &sign_in), None))
}

const LEAD_ASSIGNED: &str = "records.owner.assigned";
const LEAD_ALERTS: [&str; 2] = [LEAD_ASSIGNED, "phone.call.missed"];

async fn new_lead(db: &Db, place: &Place, contact_id: Option<String>, kind: Option<&str>, record_id: Option<&str>) -> Result<Option<String>, Error> {
    let lead = match (contact_id, kind, record_id) {
        (Some(contact_id), ..) => Some(contact_id),
        (None, Some("contact"), Some(id)) => Some(id.to_owned()),
        (None, Some(kind), Some(id)) => follow_on_records(db, place, kind, &[id.to_owned()]).await?.into_iter().next(),
        _ => None,
    };
    let Some(lead) = lead else { return Ok(None) };
    let new = db
        .execute(
            "SELECT 1 FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND kind = 'contact' AND created_at > now() - interval '10 minutes'",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(lead.as_str())],
        )
        .await?;
    Ok((new > 0).then_some(lead))
}

async fn heard_of(db: &Db, place: &Place, user_id: &str, lead: &str, event: &EventRow) -> Result<Option<(String, bool)>, Error> {
    let found = db
        .query(
            "SELECT id, true AS by_workflow, record_kind, record_id FROM platform_notifications
              WHERE account_id = $1 AND user_id = $2 AND sub_account_id = $3 AND kind = 'workflow' AND in_app AND created_at > now() - interval '10 minutes'
                AND ($5::boolean OR created_at >= (SELECT created_at FROM outbox_events WHERE event_id = $6))
             UNION ALL
             SELECT i.id, false, CASE WHEN e.data ? 'contactId' THEN 'contact' ELSE i.record_kind END, coalesce((e.data ->> 'contactId')::uuid, i.record_id)
               FROM platform_inbox i JOIN outbox_events e ON e.event_id = i.source_event AND e.account_id = i.account_id
              WHERE i.account_id = $1 AND i.user_id = $2 AND i.sub_account_id = $3 AND e.event_type = ANY ($4::text[]) AND i.created_at > now() - interval '10 minutes'
                AND ($5 OR e.event_type = $7 AND EXISTS (SELECT 1 FROM platform_mail_log m WHERE m.account_id = i.account_id AND m.notification_id = i.id AND m.result = $8))
             ORDER BY by_workflow DESC",
            &[Param::from(place.account_id.as_str()), Param::from(user_id), Param::from(place.sub_account_id.as_str()), Param::array(&LEAD_ALERTS), Param::from(event.event_type == LEAD_ASSIGNED), Param::from(event.event_id.as_str()), Param::from(LEAD_ASSIGNED), Param::from(format!("{HELD_FOR}{lead}"))],
        )
        .await?;
    for row in &found {
        let (kind, record_id) = (row.string("record_kind"), row.string("record_id"));
        let about = if kind == "contact" { record_id == lead } else { !record_id.is_empty() && follow_on_records(db, place, &kind, &[record_id]).await?.contains(lead) };
        if about {
            return Ok(Some((row.string("id"), row.bool("by_workflow") == Some(true))));
        }
    }
    Ok(None)
}

async fn workflow_told(db: &Db, place: &Place, notification_id: &str) -> Result<(), Error> {
    let account_id = place.account_id.as_str();
    let found = db.query("SELECT user_id, record_kind, record_id FROM platform_notifications WHERE account_id = $1 AND id = $2 AND kind = 'workflow' AND in_app", &[Param::from(account_id), Param::from(notification_id)]).await?;
    let Some(told) = found.first() else { return Ok(()) };
    let Some(lead) = new_lead(db, place, None, told.str("record_kind").as_deref(), told.str("record_id").as_deref()).await? else { return Ok(()) };
    db.execute(
        "WITH held AS (UPDATE platform_mail_log m SET result = 'not-wanted' FROM platform_inbox i
                        WHERE m.account_id = $1 AND m.result = $3 AND i.account_id = m.account_id AND i.id = m.notification_id AND i.user_id = $2 RETURNING i.id)
         DELETE FROM platform_inbox i USING held WHERE i.account_id = $1 AND i.id = held.id",
        &[Param::from(account_id), Param::from(told.string("user_id")), Param::from(format!("{HELD_FOR}{lead}"))],
    )
    .await?;
    Ok(())
}

async fn leave_notice(db: &Db, event: &EventRow, place: (&str, Option<&str>), user_id: &str, notice: &Recipients, record_kind: Option<&str>, fix: Option<&Value>) -> Result<String, Error> {
    let (account_id, sub) = place;
    let (kind, stays_in_app) = notice.as_told(user_id);
    let choice = choice_for(db, account_id, sub, user_id, kind).await?;
    let (body, body24h) = notice.bodies_for(user_id);
    let body = match body24h {
        Some(body24h) if clock_for(db, account_id, user_id, sub).await?.as_str() == "24h" => body24h,
        _ => body,
    };
    let id = uuidv7();
    db.execute(
        "INSERT INTO platform_inbox (account_id, id, sub_account_id, user_id, kind, record_id, record_kind, title, body, source_event, in_app, fix)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12::jsonb) ON CONFLICT DO NOTHING",
        &[
            Param::from(account_id),
            Param::from(id.as_str()),
            Param::from(sub),
            Param::from(user_id),
            Param::from(kind),
            Param::from(notice.record_id.clone()),
            Param::from(record_kind),
            Param::from(notice.title.as_str()),
            Param::from(body),
            Param::from(event.event_id.as_str()),
            Param::from_value(choice.way("inApp")),
            fix.map_or(Param::Null, Param::json),
        ],
    )
    .await?;
    if stays_in_app {
        db.execute(
            "INSERT INTO platform_mail_log (account_id, notification_id, sub_account_id, result) VALUES ($1, $2, $3, 'not-wanted') ON CONFLICT DO NOTHING",
            &[Param::from(account_id), Param::from(id.as_str()), Param::from(sub)],
        )
        .await?;
    }
    append_notices(db, account_id, sub, NOTIFIED, &[user_id.to_owned()]).await?;
    Ok(id)
}

async fn tell_other_side(db: &Db, event: &EventRow) -> Result<(), Error> {
    let answered = matches!(event.event_type.as_str(), HANDOVER_ACCEPTED | HANDOVER_DECLINED);
    let owners = db
        .query(
            "SELECT r.account_id, r.user_id::text AS user_id FROM handovers h
               JOIN account_user_roles r ON r.account_id = CASE WHEN $2 THEN h.from_account_id WHEN h.to_email IS NULL THEN h.to_account_id END AND r.built_in = 'owner'
               JOIN users u ON u.account_id = r.account_id AND u.id = r.user_id AND u.deactivated_at IS NULL
             WHERE h.id = $1 AND h.account_id = h.from_account_id",
            &[Param::from(event.record_id.as_deref()), Param::from(answered)],
        )
        .await?;
    let mut notice = object_of(event.data.get("tells")).cloned().unwrap_or_default();
    notice.insert("userIds".into(), json!(owners.iter().map(|o| o.string("user_id")).collect::<Vec<_>>()));
    let data = Map::from_iter([("notify".to_owned(), Value::Object(notice))]);
    let Some(notice) = recipients_of(&event.event_type, &data, None) else { return Ok(()) };
    for owner in &owners {
        leave_notice(db, event, (&owner.string("account_id"), None), &owner.string("user_id"), &notice, notice.record_kind.as_deref(), None).await?;
    }
    Ok(())
}

async fn drop_agency_items(db: &Db, event: &EventRow) -> Result<(), Error> {
    let found = db
        .query(
            "SELECT a.account_id, a.sub_account_id, a.id FROM handovers h
               JOIN platform_attention a ON a.account_id = h.to_account_id AND a.sub_account_id = h.client_id
             WHERE h.id = $1 AND h.account_id = h.from_account_id AND a.data->'right'->>'module' = ANY ($2::text[])
               AND a.data->>'kind' <> 'approval-waiting' AND NOT starts_with(a.data->>'key', 'reselling:subscription:')",
            &[Param::from(event.record_id.as_deref()), Param::array(&AGENCY_MODULES)],
        )
        .await?;
    let Some(first) = found.first() else { return Ok(()) };
    let ids: Vec<String> = found.iter().map(|r| r.string("id")).collect();
    put_away(db, &first.string("account_id"), first.str("sub_account_id").as_deref(), &ids).await
}

async fn follow_messages(db: &Db, event: &EventRow) -> Result<(), Error> {
    let joined = event.event_type == CONVERSATIONS_JOINED;
    let place = [
        Param::from(event.account_id.as_str()),
        Param::from(event.sub_account_id.clone()),
        Param::from(str_of(&event.data, if joined { "mergedId" } else { "fromConversationId" })),
        Param::from(str_of(&event.data, "conversationId")),
    ];
    let ids = event.data.get("messageIds").filter(|_| !joined).map_or(Param::Null, Param::json);
    let since = uuidv7_time(&uuidv7()).unwrap_or_default() - OUTBOX_RETENTION_MS;
    db.execute(
        "UPDATE platform_inbox i SET record_id = $4, fix = coalesce(i.fix, '{}'::jsonb) || jsonb_build_object('messageId', coalesce(e.data ->> 'messageId', e.data ->> 'commentId', e.data #>> '{notify,messageId}'))
           FROM outbox_events e
          WHERE i.account_id = $1 AND i.id > $6 AND i.sub_account_id = $2 AND i.record_kind = 'conversation' AND i.record_id = $3 AND e.event_id = i.source_event AND e.account_id = i.account_id
            AND coalesce(e.data ->> 'messageId', e.data ->> 'commentId', e.data #>> '{notify,messageId}') IS NOT NULL
            AND ($5::jsonb IS NULL OR $5::jsonb ? coalesce(e.data ->> 'messageId', e.data ->> 'commentId', e.data #>> '{notify,messageId}'))",
        &[&place[..], &[ids.clone(), Param::from(uuidv7_at(since))]].concat(),
    )
    .await?;
    if !joined {
        db.execute(
            "UPDATE platform_inbox SET record_id = $4 WHERE account_id = $1 AND sub_account_id = $2 AND record_kind = 'conversation' AND record_id = $3 AND $5::jsonb ? (fix ->> 'messageId')",
            &[&place[..], &[ids]].concat(),
        )
        .await?;
    }
    Ok(())
}

async fn drop_exports(db: &Db, event: &EventRow) -> Result<(), Error> {
    let Some(contact) = event.record_id.as_deref() else { return Ok(()) };
    for export in forget_person(db, &event.account_id, event.sub_account_id.as_deref(), contact).await? {
        let asked_by = export.string("asked_by");
        let notice = json!({ "userIds": [&asked_by], "kind": "data-export.failed", "title": "Your data export was deleted", "body": "Someone in it was erased. Make a new one.", "recordId": export.string("id"), "recordKind": "data-export" });
        let data = Map::from_iter([("notify".to_owned(), notice)]);
        let Some(notice) = recipients_of(&event.event_type, &data, None) else { continue };
        leave_notice(db, event, (&event.account_id, export.str("sub_account_id").as_deref()), &asked_by, &notice, notice.record_kind.as_deref(), None).await?;
    }
    Ok(())
}

async fn blank_notices(db: &Db, event: &EventRow) -> Result<(), Error> {
    for notices in ["platform_inbox", "platform_notifications"] {
        db.execute(
            &format!(
                "WITH theirs AS (SELECT id FROM conversations WHERE sub_account_id = $2 AND account_id = $1 AND contact_id = $3)
                 UPDATE {notices} SET title = '', body = '' WHERE account_id = $1 AND sub_account_id = $2 AND (title <> '' OR body <> '') AND (record_id = $3 OR record_id IN (
                   SELECT id FROM theirs
                   UNION ALL SELECT o.id FROM contact_erasures e CROSS JOIN unnest(e.object_ids) o(id) WHERE e.sub_account_id = $2 AND e.account_id = $1 AND e.contact_id = $3
                     AND NOT EXISTS (SELECT 1 FROM payments.document_recipients r WHERE r.sub_account_id = $2 AND r.account_id = $1 AND r.document_id = o.id AND r.contact_id <> r.id)
                   UNION ALL SELECT m.id FROM messages m WHERE m.sub_account_id = $2 AND m.account_id = $1 AND m.conversation_id IN (SELECT id FROM theirs)
                   UNION ALL SELECT t.id FROM tickets t WHERE t.sub_account_id = $2 AND t.account_id = $1 AND t.conversation_id IN (SELECT id FROM theirs)))"
            ),
            &[Param::from(event.account_id.as_str()), Param::from(event.sub_account_id.as_deref()), Param::from(event.record_id.as_deref())],
        )
        .await?;
    }
    Ok(())
}

fn values_of(pairs: &[(&str, String)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()
}

async fn news_for(db: &Db, account_id: &str, sub: Option<&str>, item: &Map<String, Value>) -> Result<Recipients, Error> {
    let part = |of: &str, key: &str| item.get(of).and_then(|v| v.get(key)).and_then(Value::as_str);
    let words = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    let sent: Vec<&str> = item.get("sent").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let kind = item.get("notice").and_then(Value::as_str).unwrap_or("record.changed");
    let place = sub.map(|sub| Place::new(sub.to_owned(), account_id.to_owned()));
    let told = match (part("right", "module"), part("right", "action").and_then(RoleAction::parse)) {
        (Some(module), _) if kind == CONTACT_NEWS => match (&place, part("about", "id")) {
            (Some(place), Some(contact_id)) => told_of_news(db, place, module, contact_id, &sent).await?,
            _ => Told::default(),
        },
        (Some(module), Some(action)) => {
            let may = users_who_may(db, account_id, sub, module, action).await?;
            match &place {
                Some(place) if action != RoleAction::ManageSettings => who_is_told(db, place, &may, &[]).await?,
                _ => Told { theirs: may, others: Vec::new() },
            }
        }
        _ => Told::default(),
    };
    Ok(Recipients {
        user_ids: told.theirs,
        others: told.others,
        kind: kind.to_owned(),
        title: words("title"),
        body: words("detail"),
        body24h: None,
        by_user: Map::new(),
        record_id: part("about", "id").filter(|id| is_uuid(id)).map(str::to_owned),
        record_kind: part("about", "kind").map(str::to_owned),
    })
}

async fn apply(platform: &Platform, db: &Db, event: &EventRow) -> Result<Vec<OutgoingCall>, Error> {
    let mut calls: Vec<OutgoingCall> = Vec::new();
    let account_id = event.account_id.as_str();
    let sub = event.sub_account_id.as_deref();
    let received = db
        .execute(
            "INSERT INTO outbox_receipts (consumer, event_id, account_id, sub_account_id) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
            &[Param::from(CONSUMER), Param::from(event.event_id.as_str()), Param::from(account_id), Param::from(event.sub_account_id.clone())],
        )
        .await?;
    let data = &event.data;
    if received == 0 {
        return Ok(calls);
    }
    let signed_up = event.event_type == "accounts.created" && data.get("madeBy").and_then(Value::as_str) == Some("signup");
    if EVENT_MAILS.contains(&event.event_type.as_str()) {
        queue_mail(db, account_id, &event.event_id, sub).await?;
    }
    if welcome::welcomes(&event.event_type, data) {
        welcome::queue(db, &event.event_id, account_id, data).await?;
    }
    if signed_up && signup_notify(platform).is_some() {
        queue_mail(db, account_id, account_id, None).await?;
    }
    if SITE_EVENTS.contains(&event.event_type.as_str())
        && let Some(notice) = data.get("operatorSite").filter(|v| v.is_object())
    {
        db.execute("INSERT INTO platform_inbox (account_id,id,user_id,kind,record_id,record_kind,title,body,source_event,in_app)
      SELECT op.account_id,gen_random_uuid(),op.id,'site.review',$4::uuid,'sites-project',concat_ws(': ', $5::jsonb->>'reason', nullif($5::jsonb->>'address', '')),
        concat_ws(chr(10), 'Address: ' || ($5::jsonb->>'address'), 'Business: ' || s.name || ' (Sub-account of ' || a.name || ')',
          'Published by: ' || coalesce(u.name, $5::jsonb#>>'{publisher,kind}'),
          'Review signals: ' || coalesce(nullif(array_to_string(ARRAY(SELECT jsonb_array_elements_text($5::jsonb->'signals')), ', '),''),'none'),
          'Report: ' || ($5::jsonb->>'report')), $3, false
      FROM users op JOIN accounts a ON a.id=$1 JOIN sub_accounts s ON s.account_id=a.id AND s.id=$2
      LEFT JOIN users u ON u.account_id=a.id AND u.id::text=($5::jsonb#>>'{publisher,id}') AND $5::jsonb#>>'{publisher,kind}'='user'
      WHERE op.account_id=tenancy.install_account_id() AND op.deactivated_at IS NULL ON CONFLICT DO NOTHING", &[Param::from(account_id), Param::from(event.sub_account_id.clone()), Param::from(event.event_id.as_str()), Param::from_value(&data["projectId"]),Param::from(notice.to_string().as_str())]).await?;
    }
    if event.event_type == LISTING_SUBMITTED {
        db.execute("INSERT INTO platform_inbox (account_id,id,user_id,kind,record_id,record_kind,title,body,source_event,in_app)
      SELECT op.account_id,gen_random_uuid(),op.id,'site.review',$2::uuid,'marketplace-listing',
        CASE WHEN ($3::jsonb->>'new')::boolean THEN 'App to review: ' ELSE 'New version of an app to review: ' END || ($3::jsonb->>'name'), 'Account: ' || a.name, $4, false
      FROM users op JOIN accounts a ON a.id=$1
      WHERE op.account_id=tenancy.install_account_id() AND op.deactivated_at IS NULL
        AND (SELECT count(*) FROM platform_inbox i WHERE i.account_id=op.account_id AND i.user_id=op.id AND i.record_kind='marketplace-listing' AND i.created_at > now() - interval '1 hour') < 10
      ON CONFLICT DO NOTHING", &[Param::from(account_id), Param::from(event.record_id.clone()), Param::from_value(&data["operatorListing"]), Param::from(event.event_id.as_str())]).await?;
    }
    let raised = raised_by(db, event).await?;
    let item = attention_of(platform, &event.event_type, data, sub);
    let news = item.as_ref().filter(|item| item.get("news") == Some(&Value::Bool(true)));
    let filed = sub.filter(|_| ![AD_AUDIENCE_LEFT, AD_AUDIENCE_EMPTIED].contains(&event.event_type.as_str()));
    let mut opened = false;
    if let Some(item) = item.as_ref().filter(|_| news.is_none()) {
        let id = derived_id(&["attention", account_id, filed.unwrap_or(""), &js_string(item.get("key"))]);
        let mut stored = Map::new();
        stored.insert("about".into(), Value::Null);
        stored.insert("deadline".into(), Value::Null);
        stored.insert("right".into(), json!({ "module": "settings", "action": "manage-settings" }));
        for (key, value) in item {
            stored.insert(key.clone(), value.clone());
        }
        let kept = db.query(
            "INSERT INTO platform_attention AS a (account_id, id, sub_account_id, data) VALUES ($1, $2, $3, $4::jsonb)
       ON CONFLICT (account_id, id) DO UPDATE SET updated_at = now(), data = CASE WHEN EXCLUDED.data ? 'many'
         THEN EXCLUDED.data || (SELECT jsonb_build_object('count', n, 'title', replace(EXCLUDED.data->>'many', '{count}', n::text)) FROM (SELECT coalesce((a.data->>'count')::int, 1) + 1 AS n) c)
         ELSE EXCLUDED.data END
       RETURNING xmax = 0 AS opened",
            &[Param::from(account_id), Param::from(id), Param::from(filed), Param::json(&Value::Object(stored))],
        )
        .await?;
        opened = kept.first().and_then(|r| r.bool("opened")) == Some(true);
        attention_moved(db, account_id, filed).await?;
    }
    let place = sub.map(|sub| Place::new(sub.to_owned(), account_id.to_owned()));
    let mut recipients = if raised.import || !tells(db, account_id, sub).await? {
        None
    } else if let Some(told) = item.as_ref().filter(|item| news.is_some() || item.get("told") == Some(&Value::Bool(true))) {
        Some(news_for(db, account_id, sub, told).await?)
    } else if data.get("notify").is_some_and(|notify| notify.get("whenOpened") == Some(&Value::Bool(true))) && !opened {
        None
    } else {
        recipients_of(&event.event_type, data, event.record_id.as_deref())
    };
    let mut nobody_named = false;
    if let (Some(told), Some(place), Some(module)) = (&mut recipients, &place, data.get("notify").and_then(|n| n.get("module")).and_then(Value::as_str))
        && let Some(instead) = told_instead(db, place, module, str_of(data, "contactId"), &told.user_ids).await?
    {
        nobody_named = told.user_ids.is_empty();
        (told.user_ids, told.others) = (instead.theirs, instead.others);
    }
    if let Some(recipients) = recipients {
        let by_hand = raised.by.is_some();
        let own = (nobody_named || matches!(recipients.kind.as_str(), CONTACT_NEWS | PAYMENT_FAILED) || DONE_TO_YOU.contains(&event.event_type.as_str())).then_some(raised.by).flatten();
        let record_kind = match &recipients.record_id {
            None => None,
            Some(record_id) => subject_kind(db, event, record_id, recipients.record_kind.as_deref()).await?,
        };
        let lead = match &place {
            Some(place) if !by_hand && LEAD_ALERTS.contains(&event.event_type.as_str()) => {
                new_lead(db, place, str_of(data, "contactId").map(str::to_owned), record_kind.as_deref(), recipients.record_id.as_deref()).await?
            }
            _ => None,
        };
        let told = item.as_ref().filter(|item| item.get("told") == Some(&Value::Bool(true)));
        let fix = told.and_then(|item| item.get("fix")).filter(|fix| fix["url"].as_str().is_some_and(|url| url.starts_with("https://")));
        let mut seen: Vec<&String> = Vec::new();
        for user_id in recipients.user_ids.iter().chain(&recipients.others) {
            if seen.contains(&user_id) || own.as_ref() == Some(user_id) {
                continue;
            }
            seen.push(user_id);
            let active = db.execute("SELECT 1 FROM users WHERE account_id = $1 AND id = $2 AND deactivated_at IS NULL", &[Param::from(account_id), Param::from(user_id.as_str())]).await?;
            if active == 0 {
                continue;
            }
            let heard = match (&place, &lead) {
                (Some(place), Some(lead)) => heard_of(db, place, user_id, lead, event).await?,
                _ => None,
            };
            if heard.as_ref().is_some_and(|(_, by_workflow)| *by_workflow || event.event_type == LEAD_ASSIGNED) {
                continue;
            }
            let id = leave_notice(db, event, (account_id, sub), user_id, &recipients, record_kind.as_deref(), fix).await?;
            if let Some((old, _)) = heard {
                db.execute("DELETE FROM platform_inbox WHERE account_id = $1 AND id = $2", &[Param::from(account_id), Param::from(old.as_str())]).await?;
                db.execute("UPDATE platform_mail_log SET notification_id = $3 WHERE account_id = $1 AND notification_id = $2", &[Param::from(account_id), Param::from(old), Param::from(id)]).await?;
            } else if let Some(lead) = &lead {
                db.execute(
                    "INSERT INTO platform_mail_log (account_id, notification_id, sub_account_id, result, at) VALUES ($1, $2, $3, $4, now() + interval '20 seconds') ON CONFLICT DO NOTHING",
                    &[Param::from(account_id), Param::from(id), Param::from(sub), Param::from(format!("{HELD_FOR}{lead}"))],
                )
                .await?;
            }
        }
    }
    if data.contains_key("tells") {
        tell_other_side(db, event).await?;
    }
    if event.event_type == HANDOVER_ACCEPTED {
        drop_agency_items(db, event).await?;
    }
    if event.event_type == CONTACT_ERASED {
        drop_exports(db, event).await?;
        blank_notices(db, event).await?;
    }
    if [CONVERSATIONS_JOINED, MESSAGES_MOVED].contains(&event.event_type.as_str()) {
        follow_messages(db, event).await?;
    }
    let resolved: Vec<&str> = match data.get("attentionResolved") {
        Some(Value::Array(keys)) => keys.iter().filter_map(Value::as_str).collect(),
        key => key.and_then(Value::as_str).into_iter().collect(),
    };
    let mut gone: Vec<String> = resolved.iter().map(|key| derived_id(&["attention", account_id, filed.unwrap_or(""), key])).collect();
    if event.event_type == DISMISSED {
        gone.extend(str_of(data, "attentionId").map(str::to_owned));
        gone.extend(data.get("attentionIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
    }
    if !gone.is_empty() {
        put_away(db, account_id, filed, &gone).await?;
    }
    for start in resolved.iter().filter(|key| key.ends_with(':')) {
        db.execute(
            "DELETE FROM platform_attention WHERE account_id = $1 AND ($2::uuid IS NULL OR sub_account_id = $2::uuid) AND starts_with(data->>'key', $3)",
            &[Param::from(account_id), Param::from(event.sub_account_id.clone()), Param::from(*start)],
        )
        .await?;
    }
    if event.event_type == "apps.uninstalled"
        && let Some(developer_app_id) = str_of(data, "developerAppId")
    {
        let found = db
            .query(
                "SELECT d.data->>'uninstallUrl' AS url FROM platform_objects d
        WHERE d.kind = 'developer-app' AND d.id::text = $2 AND d.deleted_at IS NULL
          AND d.account_id = coalesce(
            (SELECT (a.data->>'developerAccountId')::uuid FROM platform_objects a
              WHERE a.account_id = $1 AND a.kind = 'app' AND a.id::text = $3 AND a.data->>'kind' = 'marketplace'
                AND a.data->>'developerAppId' = $2 AND jsonb_typeof(a.data->'developerAccountId') = 'string'),
            $1)",
                &[Param::from(account_id), Param::from(developer_app_id), Param::from(str_of(data, "appId").unwrap_or(""))],
            )
            .await?;
        if let Some(url) = found.first().and_then(|r| r.str("url")).filter(|u| !u.is_empty()) {
            let mut body = Map::new();
            body.insert("type".into(), json!("app.uninstalled"));
            body.insert("appId".into(), data.get("appId").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null));
            body.insert("developerAppId".into(), json!(developer_app_id));
            body.insert("accountId".into(), json!(account_id));
            body.insert("subAccountId".into(), json!(event.sub_account_id));
            body.insert("at".into(), json!(iso_ms(platform.now())));
            calls.push(OutgoingCall { url, event_id: event.event_id.clone(), body: stringify(&Value::Object(body)) });
        }
    }
    Ok(calls)
}

const EVENT_MAILS: [&str; 7] = [EMAIL_CONFIRM_REQUESTED, "users.invited", HANDOVER_STARTED, HANDOVER_LINK_ASKED, HANDOVER_CANCELLED, "auth.password-reset.requested", "auth.sign-in.paused"];
const SIGNUP_NOTICE: &str = "signup-notice";

async fn queue_mail(db: &Db, account_id: &str, id: &str, sub_account_id: Option<&str>) -> Result<(), Error> {
    db.execute(
        "INSERT INTO platform_mail_log (account_id, notification_id, sub_account_id, result) VALUES ($1, $2, $3, 'queued') ON CONFLICT DO NOTHING",
        &[Param::from(account_id), Param::from(id), Param::from(sub_account_id)],
    )
    .await?;
    Ok(())
}

async fn handover_host(platform: &Platform, from_account_id: &str) -> Result<Option<String>, Error> {
    if let Some(host) = signup_hosts(platform).into_iter().next().or_else(|| install_host(platform)) {
        return Ok(Some(host));
    }
    let Some(brands) = brands(&platform.seams) else { return Ok(None) };
    brands.app_host(from_account_id, None, true).await
}

async fn handover_mail(platform: &Platform, db: &Db, event: &EventRow) -> Result<Option<OutgoingEmail>, Error> {
    let found = db
        .query(
            "SELECT h.id, h.account_id, h.client_id, h.to_email, h.kind, s.name AS business, s.brand_id, a.name AS from_name FROM handovers h
               JOIN sub_accounts s ON s.id = h.client_id AND s.account_id = h.account_id JOIN accounts a ON a.id = h.account_id
              WHERE h.id = $1 AND h.account_id = h.from_account_id AND h.status = 'open' AND h.to_account_id IS NULL",
            &[Param::from(event.record_id.as_deref())],
        )
        .await?;
    let Some(offer) = found.first() else { return Ok(None) };
    let (id, account_id, email) = (offer.string("id"), offer.string("account_id"), offer.string("to_email"));
    let Some(host) = handover_host(platform, &account_id).await? else { return Ok(None) };
    let secret = new_bearer();
    db.execute("UPDATE handovers SET link_hash = $3 WHERE account_id = $1 AND id = $2", &[Param::from(account_id.as_str()), Param::from(id.as_str()), Param::from(hash(&secret))]).await?;
    let link = app_link(&host, &format!("/handover?token={id}.{secret}"))?;
    let asked = offer.string("kind") == "request";
    let place = asked.then(|| offer.string("client_id"));
    let FromOf { from, look, .. } = from_of(platform, db, &account_id, place.as_deref(), Some(&offer.string("brand_id"))).await?;
    let language = reader_language(db, &account_id, Some(&offer.string("brand_id")), None).await?;
    Ok(Some(mail_of(from, email, handover_email(&look, language, &offer.string("business"), &offer.string("from_name"), asked, &link), event.sub_account_id.clone())))
}

async fn handover_ended_mail(platform: &Platform, db: &Db, event: &EventRow) -> Result<Option<OutgoingEmail>, Error> {
    let found = db
        .query(
            "SELECT h.to_email, s.name AS business, s.brand_id, a.name AS from_name FROM handovers h
               JOIN sub_accounts s ON s.id = h.client_id AND s.account_id = h.account_id JOIN accounts a ON a.id = h.account_id
              WHERE h.account_id = $1 AND h.id = $2 AND h.from_account_id = h.account_id AND h.status = 'cancelled' AND h.to_email IS NOT NULL
                AND NOT EXISTS (SELECT 1 FROM handovers n WHERE n.account_id = h.account_id AND n.client_id = h.client_id AND n.to_email = h.to_email AND n.status = 'open')",
            &[Param::from(event.account_id.as_str()), Param::from(event.record_id.as_deref())],
        )
        .await?;
    let Some(offer) = found.first() else { return Ok(None) };
    let FromOf { from, look, .. } = from_of(platform, db, &event.account_id, event.sub_account_id.as_deref(), Some(&offer.string("brand_id"))).await?;
    let language = reader_language(db, &event.account_id, Some(&offer.string("brand_id")), None).await?;
    Ok(Some(mail_of(from, offer.string("to_email"), handover_ended_email(&look, language, &offer.string("business"), &offer.string("from_name")), event.sub_account_id.clone())))
}

async fn event_mail(platform: &Platform, db: &Db, event: &EventRow, which: &str) -> Result<Option<OutgoingEmail>, Error> {
    if which == SIGNUP_NOTICE {
        return match signup_notify(platform) {
            Some(to) => Ok(Some(signup_notice(platform, db, event, &to).await?)),
            None => Ok(None),
        };
    }
    let mut mail: Vec<OutgoingEmail> = Vec::new();
    let account_id = event.account_id.as_str();
    let sub = event.sub_account_id.as_deref();
    let data = &event.data;
    let key = link_key(platform);
    if event.event_type == "users.invited"
        && let Some(invitation_id) = str_of(data, "invitationId")
    {
        let invitation = db
            .query(
                "SELECT o.data->>'brandId' AS brand_id, s.name AS place, o.data->'role'->>'builtIn' AS built_in, r.name AS role,
                    floor((extract(epoch FROM (o.data->>'expiresAt')::timestamptz - now()) + 3600) / 86400)::int::text AS days
             FROM platform_objects o
             LEFT JOIN sub_accounts s ON s.account_id = o.account_id AND s.id = o.sub_account_id
             LEFT JOIN roles r ON r.account_id = o.account_id AND r.id::text = o.data->'role'->>'roleId'
            WHERE o.account_id = $1 AND o.id = $2 AND o.kind = 'invitation' AND o.deleted_at IS NULL AND o.data->>'status' = 'waiting'",
                &[Param::from(account_id), Param::from(invitation_id)],
            )
            .await?;
        if let (Some(invited), Some(key), Some(email)) = (invitation.first(), key.as_ref(), str_of(data, "email")) {
            let days: u64 = invited.str("days").and_then(|d| d.parse().ok()).unwrap_or(1).max(1);
            let brand_id = invited.string("brand_id");
            let given_host = str_of(data, "host");
            let host = link_host(db, account_id, &brand_id, given_host).await?;
            let FromOf { from, brand, look } = from_of(platform, db, account_id, sub, Some(&brand_id)).await?;
            if let Some(host) = host {
                let secret = link_secret(key, invitation_id);
                keep_link(db, account_id, invitation_id, &secret).await?;
                let token = sign_claims(key, &json!({ "k": INVITATION_LINK, "i": invitation_id, "h": host, "b": invited.value("brand_id"), "s": secret }));
                let link = app_link(&host, &format!("/auth/invitations/open?token={token}"))?;
                let place = invited.str("place");
                let role_name = invited.str("role").or_else(|| {
                    invited.str("built_in").filter(|b| !b.is_empty()).map(|b| {
                        let mut chars = b.chars();
                        chars.next().map_or(String::new(), |first| format!("{}{}", first.to_uppercase(), chars.as_str()))
                    })
                });
                let place_words = match &place {
                    None => brand.clone(),
                    Some(place) => format!("{place} on {brand}"),
                };
                let inviter = match event.activity_id.as_deref() {
                    Some(activity) => db
                        .query(
                            "SELECT u.name FROM activity_log e JOIN users u ON u.account_id = e.account_id AND u.id::text = coalesce(e.on_behalf_of, e.principal_id)
                             WHERE e.account_id = $1 AND e.id = $2 AND (e.principal_kind = 'user' OR e.on_behalf_of IS NOT NULL)",
                            &[Param::from(account_id), Param::from(activity)],
                        )
                        .await?
                        .first()
                        .and_then(|r| r.str("name"))
                        .filter(|name| !crate::util::js_trim(name).is_empty()),
                    None => None,
                };
                let language = reader_language(db, account_id, Some(&brand_id), None).await?;
                let within = counted(language, "server.account.acceptDays", days, &[]);
                let values = values_of(&[
                    ("brand.name", brand.clone()),
                    ("sub_account.name", place.clone().unwrap_or_else(|| brand.clone())),
                    ("place.name", place_words.clone()),
                    ("inviter.name", inviter.clone().unwrap_or_else(|| brand.clone())),
                    ("role.name", role_name.clone().unwrap_or_default()),
                    ("user.email", email.to_owned()),
                    ("accept.within", within.clone()),
                    ("link", link.clone()),
                ]);
                let shown_role = role_name.as_deref().filter(|_| invited.str("built_in").as_deref() != Some("user"));
                let fallback = mail_of(from, email.to_owned(), invitation_email(&look, language, place.as_deref(), shown_role, inviter.as_deref(), &within, &link), event.sub_account_id.clone());
                mail.push(worded(platform, WordedAt { account_id, brand_id: &brand_id, look: &look, language }, SystemEmailKind::Invitation, &values, fallback).await);
            }
        }
    }
    if matches!(event.event_type.as_str(), HANDOVER_STARTED | HANDOVER_LINK_ASKED) {
        mail.extend(handover_mail(platform, db, event).await?);
    }
    if event.event_type == HANDOVER_CANCELLED {
        mail.extend(handover_ended_mail(platform, db, event).await?);
    }
    if event.event_type == "auth.password-reset.requested"
        && let (Some(key), Some(email_hash), Some(host), Some(brand_id)) = (key.as_ref(), str_of(data, "emailHash"), str_of(data, "host"), str_of(data, "brandId"))
    {
        let brands = db
            .query(
                "SELECT b.name AS brand FROM brands b JOIN identity.host_brand($3) h ON h.account_id = b.account_id AND h.brand_id = b.id WHERE b.account_id = $1 AND b.id = $2",
                &[Param::from(account_id), Param::from(brand_id), Param::from(host)],
            )
            .await?;
        let brand = brands.first().map(|r| r.string("brand"));
        let found = match &brand {
            None => None,
            Some(_) => sign_in_user(db, account_id, brand_id, Who::EmailHash(email_hash)).await?,
        };
        let unconfirmed = match &found {
            Some(found) => email_unconfirmed(db, account_id, &found.id).await? && given_by_copy(db, account_id, &found.id).await?.is_none(),
            None => false,
        };
        if let (Some(found), Some(_)) = (&found, &brand)
            && unconfirmed
            && sign_in_marked(db, account_id, &found.id, PASSWORD_UNCHOSEN).await?
        {
            mail.push(confirmation_mail(platform, db, key, account_id, brand_id, host, &found.id, &found.email).await?);
        }
        if let (Some(user), Some(brand)) = (&found, &brand)
            && !unconfirmed
        {
            let token = sign_claims(key, &json!({ "k": PASSWORD_RESET, "u": user.id, "v": user.permission_version, "b": brand_id, "h": host, "x": platform.now() + 3_600_000 }));
            let link = app_link(host, &format!("/auth/password-reset/open?token={token}"))?;
            let FromOf { from, look, .. } = from_of(platform, db, account_id, None, Some(brand_id)).await?;
            let values = values_of(&[("brand.name", brand.clone()), ("user.name", user_name(db, account_id, &user.id).await?), ("user.email", user.email.clone()), ("link", link.clone())]);
            let named = madops_base::shared::email_layout::EmailBrand { name: brand.clone(), ..look.clone() };
            let language = reader_language(db, account_id, Some(brand_id), Some(&user.id)).await?;
            let fallback = mail_of(from, user.email.clone(), password_reset_email(&named, language, &link), None);
            mail.push(worded(platform, WordedAt { account_id, brand_id, look: &look, language: reader_language(db, account_id, Some(brand_id), None).await? }, SystemEmailKind::PasswordReset, &values, fallback).await);
        }
    }
    if event.event_type == "auth.sign-in.paused"
        && let (Some(key), Some(email_hash), Some(host), Some(brand_id)) = (key.as_ref(), str_of(data, "emailHash"), str_of(data, "host"), str_of(data, "brandId"))
    {
        let brands = db
            .query(
                "SELECT b.name AS brand FROM brands b JOIN identity.host_brand($3) h ON h.account_id = b.account_id AND h.brand_id = b.id WHERE b.account_id = $1 AND b.id = $2",
                &[Param::from(account_id), Param::from(brand_id), Param::from(host)],
            )
            .await?;
        let brand = brands.first().map(|r| r.string("brand"));
        let found = match &brand {
            None => None,
            Some(_) => sign_in_user(db, account_id, brand_id, Who::EmailHash(email_hash)).await?,
        };
        let user = match found {
            Some(found) if !email_unconfirmed(db, account_id, &found.id).await? => Some(found),
            _ => None,
        };
        if let (Some(user), Some(brand)) = (user, brand) {
            let minutes = match data.get("minutes") {
                Some(Value::Number(n)) => js_number(n.as_f64().unwrap_or(f64::NAN)),
                _ => "15".to_owned(),
            };
            let token = sign_claims(key, &json!({ "k": PASSWORD_RESET, "u": user.id, "v": user.permission_version, "b": brand_id, "h": host, "x": platform.now() + 3_600_000 }));
            let link = app_link(host, &format!("/auth/password-reset/open?token={token}"))?;
            let FromOf { from, look, .. } = from_of(platform, db, account_id, None, Some(brand_id)).await?;
            let values = values_of(&[
                ("brand.name", brand.clone()),
                ("user.name", user_name(db, account_id, &user.id).await?),
                ("user.email", user.email.clone()),
                ("minutes", minutes.clone()),
                ("link", link.clone()),
            ]);
            let named = madops_base::shared::email_layout::EmailBrand { name: brand.clone(), ..look.clone() };
            let language = reader_language(db, account_id, Some(brand_id), Some(&user.id)).await?;
            let fallback = mail_of(from, user.email.clone(), sign_in_paused_email(&named, language, minutes.parse().unwrap_or(15), &link), None);
            mail.push(worded(platform, WordedAt { account_id, brand_id, look: &look, language: reader_language(db, account_id, Some(brand_id), None).await? }, SystemEmailKind::SignInPaused, &values, fallback).await);
        }
    }
    Ok(mail.pop())
}

fn utf16_prefix(text: &str, units: usize) -> String {
    let all: Vec<u16> = text.encode_utf16().collect();
    String::from_utf16_lossy(&all[..units.min(all.len())])
}

struct ChangeRow {
    event_id: String,
    account_id: String,
    sub_account_id: String,
    record_kind: String,
    record_id: String,
    activity_id: String,
}

async fn apply_change(db: &Db, event: &ChangeRow) -> Result<(), Error> {
    let received = db
        .execute(
            "INSERT INTO outbox_receipts (consumer, event_id, account_id, sub_account_id) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
            &[Param::from(CONSUMER), Param::from(event.event_id.as_str()), Param::from(event.account_id.as_str()), Param::from(event.sub_account_id.as_str())],
        )
        .await?;
    if received == 0 {
        return Ok(());
    }
    let lines = db
        .query(
            "SELECT l.before, l.after, e.principal_kind, e.principal_id, e.on_behalf_of FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
     WHERE l.account_id = $1 AND l.entry_id = $2 AND l.record_id = $3 ORDER BY l.line",
            &[Param::from(event.account_id.as_str()), Param::from(event.activity_id.as_str()), Param::from(event.record_id.as_str())],
        )
        .await?;
    let kept: Vec<(Value, Value)> = lines
        .iter()
        .map(|line| (line.value("before"), line.value("after")))
        .filter(|(before, after)| before.is_object() && after.is_object() && !["deletedAt", "erased"].iter().any(|key| after.get(key).is_some_and(truthy)))
        .collect();
    let Some(first) = lines.first() else { return Ok(()) };
    if kept.is_empty() || !tells(db, &event.account_id, Some(&event.sub_account_id)).await? {
        return Ok(());
    }
    let actors: Vec<String> = [first.str("principal_id"), first.str("on_behalf_of")].into_iter().flatten().collect();
    let followers = db
        .query(
            "SELECT f.user_id FROM record_followers f JOIN users u ON u.account_id = f.account_id AND u.id = f.user_id AND u.deactivated_at IS NULL
     WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.record_id = $3",
            &[Param::from(event.sub_account_id.as_str()), Param::from(event.account_id.as_str()), Param::from(event.record_id.as_str())],
        )
        .await?;
    let place = Place::new(event.sub_account_id.clone(), event.account_id.clone());
    if followers.is_empty() {
        return Ok(());
    }
    let fields = load_fields(db, &place, Some(&event.record_kind), LoadFields { deleted: true, lock: false }).await?;
    let live: Vec<_> = fields.iter().filter(|f| f.deleted_at.is_none()).cloned().collect();
    for follower in &followers {
        let user_id = follower.string("user_id");
        if actors.contains(&user_id) {
            continue;
        }
        let Some(access) = user_access(db, &place, &user_id).await? else { continue };
        let hidden = hidden_keys(&live, &access.visibility);
        let mut seen: Vec<String> = Vec::new();
        for (before, after) in &kept {
            for words in say_changes(db, &place, Logged { kind: &event.record_kind, before, after }, &fields, &hidden).await? {
                if !seen.contains(&words) {
                    seen.push(words);
                }
            }
        }
        if seen.is_empty() {
            continue;
        }
        let choice = choice_for(db, &event.account_id, Some(&event.sub_account_id), &user_id, "record.changed").await?;
        db.execute(
            "INSERT INTO platform_inbox (account_id, id, sub_account_id, user_id, kind, record_id, record_kind, title, body, source_event, in_app)
       VALUES ($1, $2, $3, $4, 'record.changed', $5, $6, $7, $8, $9, $10) ON CONFLICT DO NOTHING",
            &[
                Param::from(event.account_id.as_str()),
                Param::from(uuidv7()),
                Param::from(event.sub_account_id.as_str()),
                Param::from(user_id.as_str()),
                Param::from(event.record_id.as_str()),
                Param::from(event.record_kind.as_str()),
                Param::from(format!("{ABOUT} changed")),
                Param::from(utf16_prefix(&seen.join("; "), 500)),
                Param::from(event.event_id.as_str()),
                Param::from_value(choice.way("inApp")),
            ],
        )
        .await?;
        append_notices(db, &event.account_id, Some(&event.sub_account_id), NOTIFIED, &[user_id]).await?;
    }
    Ok(())
}

#[derive(Clone)]
struct Pending {
    id: String,
    account_id: String,
    sub_account_id: Option<String>,
    user_id: String,
    kind: String,
    record_id: Option<String>,
    record_kind: Option<String>,
    title: String,
    body: String,
    fix: Value,
    messages: Vec<(String, String)>,
}

fn mailer_in(n: &Pending, sub_account_id: &str) -> CallOptions {
    let principal = Principal { kind: PrincipalKind::System, id: "platform.mailer".into(), on_behalf_of: None };
    CallOptions::new(TenantContext::new(n.account_id.clone(), Some(sub_account_id.to_owned()), principal, 1), Surface::Workflow)
}

enum About {
    Unseen,
    Named { name: Option<String>, seen: bool, kept: bool },
}

async fn subject_for(platform: &Platform, n: &Pending) -> Result<About, Error> {
    let (Some(sub), Some(record_id)) = (&n.sub_account_id, &n.record_id) else { return Ok(About::Named { name: None, seen: false, kept: false }) };
    let input = json!({ "userId": n.user_id, "recordId": record_id, "recordKind": n.record_kind });
    match platform.runtime().run(MAIL_SUBJECT, input, mailer_in(n, sub)).await {
        CallResult::Err(error) => Err(Error::other(format!("{MAIL_SUBJECT} in {sub}: {} {}", error.code.as_str(), error.message))),
        CallResult::Ok { data, .. } => Ok(match data.get("seen").and_then(Value::as_str) {
            Some("unseen") => About::Unseen,
            seen => About::Named { name: data.get("name").and_then(Value::as_str).map(str::to_owned), seen: seen == Some("named"), kept: seen == Some("kept") },
        }),
    }
}

enum Described {
    Unseen,
    Failed(String),
    Told { title: String, rows: Vec<MailRow>, page: Option<String>, lead: Option<String>, card: Vec<EmailBlock>, blocks: Vec<EmailBlock>, action: Option<String> },
}

async fn messages_of(db: &Db, n: &Pending) -> Result<Vec<(String, String)>, Error> {
    let found = db
        .query(
            "SELECT i.id, coalesce(e.data ->> 'messageId', e.data #>> '{notify,messageId}') AS message FROM platform_inbox i JOIN outbox_events e ON e.event_id = i.source_event AND e.account_id = i.account_id
              LEFT JOIN platform_mail_log m ON m.account_id = i.account_id AND m.notification_id = i.id
              WHERE i.account_id = $1 AND i.user_id = $2 AND i.kind = $3 AND i.record_id = $4 AND i.title = ANY ($5::text[]) AND i.created_at > now() - interval '3 days' AND coalesce(e.data ->> 'messageId', e.data #>> '{notify,messageId}') IS NOT NULL
                AND (i.id = $6 OR m.result IS NULL OR m.result LIKE 'retry:%' OR m.result LIKE 'failed:%')
              ORDER BY i.id = $6 DESC, i.created_at DESC LIMIT 200",
            &[Param::from(n.account_id.as_str()), Param::from(n.user_id.as_str()), Param::from(n.kind.as_str()), Param::from(n.record_id.clone()), Param::array(&CUSTOMER_WROTE), Param::from(n.id.as_str())],
        )
        .await?;
    Ok(found.iter().filter_map(|r| Some((r.string("id"), r.str("message")?))).collect())
}

const CONVERSATION_DESCRIBED: &str = "conversations.notification.describe";

fn customer_wrote(n: &Pending) -> bool {
    n.kind == "message.new" && n.record_kind.as_deref() == Some("conversation") && CUSTOMER_WROTE.contains(&n.title.as_str())
}

const CALL_DESCRIBED: &str = "calls.notification.describe";
const APPOINTMENT_DESCRIBED: &str = "calendars.notification.describe";
const PAYMENT_DESCRIBED: &str = "payments.notification.describe";
const REVIEW_DESCRIBED: &str = "reviews.notification.describe";
const TASK_DESCRIBED: &str = "tasks.notification.describe";
const NOTE_DESCRIBED: &str = "records.notes.notification.describe";
const LAST_MESSAGE: &str = "Last message: ";

async fn happened(db: &Db, n: &Pending, said: &str) -> Result<Option<(&'static str, Value)>, Error> {
    if n.kind == WAITING {
        let reason = said.split(LAST_MESSAGE).next().unwrap_or_default().trim();
        let what = if n.title.starts_with(NOBODY_ANSWERED) { "unanswered" } else { "waiting" };
        let mut told = json!({ "what": what, "reason": reason, "messageIds": [] });
        let handed = db
            .query(
                "SELECT data ->> 'agentName' AS name FROM outbox_events WHERE kind = 'business' AND event_type = 'live-ai-agents.handed-off' AND account_id = $1 AND data ->> 'conversationId' = $2
                    AND btrim(data ->> 'reason', E' \\t\\r\\n') = $3 AND data ->> 'agentName' IS NOT NULL AND created_at > now() - interval '7 days' ORDER BY created_at DESC LIMIT 1",
                &[Param::from(n.account_id.as_str()), Param::from(n.record_id.clone()), Param::from(reason)],
            )
            .await?;
        if let Some(agent) = handed.first().and_then(|row| row.str("name")) {
            told["saidBy"] = json!(agent);
        }
        return Ok(Some((CONVERSATION_DESCRIBED, told)));
    }
    let found = db
        .query(
            "SELECT e.event_type, e.data, (SELECT u.id::text FROM activity_log a JOIN users u ON u.account_id = a.account_id AND u.id::text = coalesce(a.on_behalf_of, a.principal_id)
                WHERE a.account_id = e.account_id AND a.id = e.activity_id) AS by FROM platform_inbox i JOIN outbox_events e ON e.event_id = i.source_event AND e.account_id = i.account_id WHERE i.account_id = $1 AND i.id = $2",
            &[Param::from(n.account_id.as_str()), Param::from(n.id.as_str())],
        )
        .await?;
    let Some(event) = found.first() else { return Ok(None) };
    let data = event.value("data");
    let by = event.str("by");
    let ticket = |what: &str| json!({ "what": what, "ticketId": data["ticketId"], "messageIds": [] });
    let appointment = |what: &str| {
        let notify = &data["notify"];
        json!({
            "what": what, "start": data["start"], "end": data["end"], "previousStart": data["previousStart"], "count": notify["count"].as_i64().filter(|n| *n > 1), "places": notify["places"], "seats": data["seats"],
            "userIds": data["userIds"], "previousUserIds": data["previousUserIds"], "bookingIds": data["bookingIds"],
        })
    };
    let payment = |what: &str, amount: &str| {
        json!({ "what": what, "paymentId": data["paymentId"], "subscriptionId": data["subscriptionId"], "amount": data[amount], "currency": data["currency"], "reason": data["reason"], "invoiceId": data["invoiceId"], "partId": data["partId"], "dueOn": data["dueOn"] })
    };
    let mut told = match event.string("event_type").as_str() {
        "phone.call.missed" => (CALL_DESCRIBED, json!({ "what": "missed" })),
        "phone.voicemail.left" => (CALL_DESCRIBED, json!({ "what": "voicemail" })),
        "conversations.assigned" => (CONVERSATION_DESCRIBED, json!({ "what": "assigned", "by": data["assignedBy"], "messageIds": [] })),
        "conversations.feedback.received" => (CONVERSATION_DESCRIBED, json!({ "what": "feedback", "messageIds": [data["messageId"]] })),
        "tickets.opened" if data["from"] == "portal" => (CONVERSATION_DESCRIBED, ticket("ticket")),
        "tickets.opened" | "tickets.updated" => (CONVERSATION_DESCRIBED, ticket("ticket-assigned")),
        "conversations.team-chat.message" => (CONVERSATION_DESCRIBED, json!({ "what": "team-chat", "messageIds": [data["messageId"]] })),
        "conversations.team-chat.members-added" => (CONVERSATION_DESCRIBED, json!({ "what": "chat-added", "by": by, "messageIds": [] })),
        "conversations.comment.added" => (CONVERSATION_DESCRIBED, json!({ "what": "mention", "messageIds": [data["commentId"]] })),
        "calendars.booking.created" => (APPOINTMENT_DESCRIBED, appointment("booked")),
        "calendars.booking.rescheduled" => (APPOINTMENT_DESCRIBED, appointment("moved")),
        "calendars.booking.cancelled" => (APPOINTMENT_DESCRIBED, appointment("cancelled")),
        "calendars.booking.places-given-back" => (APPOINTMENT_DESCRIBED, appointment("fewer")),
        "calendars.booking.handed-over" => (APPOINTMENT_DESCRIBED, appointment(if data["previousContactId"].is_string() { "other-person" } else { "booked" })),
        "calendars.class.cancelled" => (APPOINTMENT_DESCRIBED, appointment("class-cancelled")),
        "calendars.class.handed-over" => (APPOINTMENT_DESCRIBED, appointment("class-given")),
        "payments.invoice.payment-failed" | "payments.subscription.payment-failed" => (PAYMENT_DESCRIBED, payment("failed", "amount")),
        "payments.needs-attention" if data["paymentId"].is_string() && data["notify"].is_object() => (PAYMENT_DESCRIBED, payment("failed", "amount")),
        "payments.invoice.overdue" => (PAYMENT_DESCRIBED, payment("overdue", "amountOverdue")),
        "payments.subscription.cancelled-unpaid" => (PAYMENT_DESCRIBED, payment("lost", "amount")),
        "reputation.review.received" => (REVIEW_DESCRIBED, json!({})),
        "tasks.assigned" => (TASK_DESCRIBED, json!({ "what": "assigned", "by": by })),
        "tasks.can-start" => (TASK_DESCRIBED, json!({ "what": "can-start" })),
        "tasks.reminded" => (TASK_DESCRIBED, json!({ "what": if data["minutesBefore"].as_f64().unwrap_or_default() == 0.0 { "due" } else { "reminded" } })),
        "records.note.mentioned" => (NOTE_DESCRIBED, json!({ "noteId": data["noteId"], "by": by })),
        _ => return Ok(None),
    };
    if let Some(input) = told.1.as_object_mut() {
        input.retain(|_, value| !value.is_null());
    }
    Ok(Some(told))
}

async fn described_for(platform: &Platform, db: &Db, n: &Pending, said: &str) -> Option<Described> {
    let wrote = customer_wrote(n);
    let happened = match happened(db, n, said).await {
        Ok(happened) => happened.filter(|_| !wrote),
        Err(error) => return Some(Described::Failed(error.to_string())),
    };
    let tool = match &happened {
        Some((tool, _)) => tool,
        None if wrote => CONVERSATION_DESCRIBED,
        None => n.record_kind.as_deref().and_then(mail_described)?,
    };
    let (Some(sub), Some(record_id)) = (&n.sub_account_id, &n.record_id) else { return None };
    let asked = async {
        let time_zone = time_zone_for(db, &n.account_id, &n.user_id, Some(sub)).await?;
        let clock = clock_for(db, &n.account_id, &n.user_id, Some(sub)).await?;
        let mut input = json!({ "userId": n.user_id, "id": record_id, "title": n.title, "timeZone": time_zone, "clock": clock.as_str() });
        if let Some((_, more)) = &happened {
            for (key, value) in more.as_object().into_iter().flatten() {
                input[key] = value.clone();
            }
        }
        if wrote {
            input["messageIds"] = json!(n.messages.iter().map(|(_, message)| message).collect::<Vec<_>>());
        }
        if wrote || happened.is_some() {
            input["language"] = json!(language_of(Some(&js_string(preferences_of(db, &n.account_id, &n.user_id).await?.get("language")))));
        }
        Ok::<CallResult, Error>(platform.runtime().run(tool, input, mailer_in(n, sub)).await)
    };
    Some(match asked.await {
        Err(error) => Described::Failed(error.to_string()),
        Ok(CallResult::Err(error)) => Described::Failed(format!("{tool} in {sub}: {} {}", error.code.as_str(), error.message)),
        Ok(CallResult::Ok { data, .. }) if data.get("seen").is_some_and(truthy) => Described::Told {
            title: js_string(data.get("title")),
            rows: mail_rows(&data),
            page: data.get("page").and_then(Value::as_str).map(str::to_owned),
            lead: data.get("lead").and_then(Value::as_str).map(str::to_owned),
            action: data.get("action").and_then(Value::as_str).filter(|a| !a.is_empty()).map(str::to_owned),
            blocks: data.get("blocks").and_then(Value::as_array).map(|blocks| blocks.iter().filter_map(|b| serde_json::from_value(b.clone()).ok()).collect()).unwrap_or_default(),
            card: data
                .get("card")
                .and_then(Value::as_array)
                .map(|blocks| blocks.iter().filter_map(|b| serde_json::from_value::<EmailBlock>(b.clone()).ok()).filter(EmailBlock::is_card_detail).collect())
                .unwrap_or_default(),
        },
        Ok(_) => Described::Unseen,
    })
}

type Answers = (Vec<MailRow>, Option<(String, String)>);

async fn answers_in(platform: &Platform, db: &Db, n: &Pending) -> Result<Answers, Error> {
    let none = || Ok((Vec::new(), None));
    let Some(sub) = n.sub_account_id.as_deref().filter(|_| n.kind == "form") else { return none() };
    let found = db
        .query(
            "SELECT e.data ->> 'submissionId' AS id FROM platform_inbox i JOIN outbox_events e ON e.event_id = i.source_event AND e.account_id = i.account_id WHERE i.account_id = $1 AND i.id = $2",
            &[Param::from(n.account_id.as_str()), Param::from(n.id.as_str())],
        )
        .await?;
    let Some(id) = found.first().and_then(|r| r.str("id")) else { return none() };
    match platform.runtime().run("sites.submissions.describe", json!({ "id": id, "userId": n.user_id }), mailer_in(n, sub)).await {
        CallResult::Ok { data, .. } => {
            let from = data["from"].as_str().filter(|name| !name.is_empty()).map(|name| (name.to_owned(), js_string(data.get("form"))));
            Ok((mail_rows(&data), from))
        }
        CallResult::Err(error) => Err(Error::other(format!("sites.submissions.describe in {sub}: {} {}", error.code.as_str(), error.message))),
    }
}

fn mail_rows(data: &Value) -> Vec<MailRow> {
    data.get("rows").and_then(Value::as_array).into_iter().flatten().map(|r| MailRow { label: js_string(r.get("label")), value: js_string(r.get("value")) }).collect()
}

async fn page_link(platform: &Platform, n: &Pending, page: Option<&str>) -> Option<String> {
    let page = page?;
    let brands = brands(&platform.seams)?;
    if !is_app_page(page) {
        return None;
    }
    let host = match brands.app_host(&n.account_id, n.sub_account_id.as_deref(), true).await {
        Ok(host) => host,
        Err(error) => {
            report(platform, &error.to_string());
            return None;
        }
    };
    let host = host.filter(|h| routable(h))?;
    match app_link(&host, page) {
        Ok(link) => Some(link),
        Err(error) => {
            report(platform, &error.to_string());
            None
        }
    }
}

const URGENT_KINDS: [&str; 1] = ["emergency-call"];

async fn attention_moved(db: &Db, account_id: &str, sub: Option<&str>) -> Result<(), Error> {
    append_notices(db, account_id, sub, NEEDS_ATTENTION, &sub.map(str::to_owned).into_iter().collect::<Vec<_>>()).await
}

async fn put_away(db: &Db, account_id: &str, sub: Option<&str>, ids: &[String]) -> Result<(), Error> {
    if db.execute("DELETE FROM platform_attention WHERE account_id = $1 AND id = ANY ($2::uuid[])", &[Param::from(account_id), Param::array(ids)]).await? == 0 {
        return Ok(());
    }
    attention_moved(db, account_id, sub).await
}

fn urgent_attention_id(n: &Pending) -> String {
    derived_id(&["attention", &n.account_id, n.sub_account_id.as_deref().unwrap_or(""), &format!("urgent-mail-failed:{}", n.id)])
}

async fn urgent_mail_failed(db: &Db, n: &Pending, reason: &str, unconfirmed: bool) -> Result<(), Error> {
    let key = format!("urgent-mail-failed:{}", n.id);
    let id = urgent_attention_id(n);
    let title = &n.title;
    let mut item = Map::new();
    item.insert("key".into(), json!(key));
    item.insert("kind".into(), json!("urgent-email-failed"));
    item.insert("title".into(), json!(if unconfirmed { format!("The email provider gave no answer for \"{title}\"") } else { format!("The email \"{title}\" could not be sent") }));
    item.insert("detail".into(), json!(if unconfirmed { "Check the email provider too".to_owned() } else { format!("{reason}. Check the email provider too.") }));
    item.insert("about".into(), Value::Null);
    item.insert("fix".into(), json!({ "label": "Check the 911 email contacts", "tool": null, "input": null, "url": null }));
    item.insert("deadline".into(), Value::Null);
    item.insert("right".into(), json!({ "module": "phone", "action": "manage-settings" }));
    db.execute(
        "INSERT INTO platform_attention (account_id, id, sub_account_id, data) VALUES ($1, $2, $3, $4::jsonb)
     ON CONFLICT (account_id, id) DO UPDATE SET data = EXCLUDED.data, updated_at = now()",
        &[Param::from(n.account_id.as_str()), Param::from(id), Param::from(n.sub_account_id.clone()), Param::json(&Value::Object(item))],
    )
    .await?;
    attention_moved(db, &n.account_id, n.sub_account_id.as_deref()).await
}

async fn prepare_confirmation(platform: &Platform, db: &Db, n: &Pending, data: &Value) -> Result<Option<OutgoingEmail>, Error> {
    let (Some(key), Some(user_id), Some(host), Some(brand_id)) = (link_key(platform), data["userId"].as_str(), data["host"].as_str(), data["brandId"].as_str()) else {
        return Ok(None);
    };
    let Some(user) = sign_in_user(db, &n.account_id, brand_id, Who::UserId(user_id)).await? else { return Ok(None) };
    if !email_unconfirmed(db, &n.account_id, &user.id).await? {
        return Ok(None);
    }
    let mut email = if given_by_copy(db, &n.account_id, &user.id).await?.is_some() {
        let token = sign_claims(&key, &json!({ "k": PASSWORD_RESET, "u": user.id, "v": user.permission_version, "b": brand_id, "h": host, "x": platform.now() + 3_600_000 }));
        let link = app_link(host, &format!("/auth/password-reset/open?token={token}"))?;
        let FromOf { from, look, .. } = from_of(platform, db, &n.account_id, None, Some(brand_id)).await?;
        let language = reader_language(db, &n.account_id, Some(brand_id), Some(&user.id)).await?;
        mail_of(from, user.email.clone(), confirm_by_password_email(&look, language, &link), None)
    } else {
        confirmation_mail(platform, db, &key, &n.account_id, brand_id, host, &user.id, &user.email).await?
    };
    email.key = Some(format!("confirm:{}", n.id));
    Ok(Some(email))
}

async fn hour_left(db: &Db, n: &Pending) -> Result<Option<i32>, Error> {
    let found = db
        .query(
            "SELECT ceil(extract(epoch FROM max(m.at) + interval '1 hour' - now()))::int AS seconds FROM platform_inbox i JOIN platform_mail_log m ON m.account_id = i.account_id AND m.notification_id = i.id
              WHERE i.account_id = $1 AND i.user_id = $2 AND i.kind = $3 AND i.record_id = $4 AND i.title = ANY ($5::text[]) AND i.created_at > now() - interval '3 days'
                AND (m.result LIKE 'sent%' OR m.result = 'sending') AND m.at > now() - interval '1 hour'
                AND NOT EXISTS (SELECT 1 FROM conversations c WHERE c.sub_account_id = i.sub_account_id AND c.account_id = i.account_id AND c.id = i.record_id AND c.read_at > m.at)
                AND NOT EXISTS (SELECT 1 FROM messages o WHERE o.sub_account_id = i.sub_account_id AND o.account_id = i.account_id AND o.conversation_id = i.record_id
                  AND o.direction = 'outbound' AND o.author_kind = 'user' AND o.author_id = i.user_id::text AND o.bulk_job_id IS NULL AND o.status NOT IN ('scheduled', 'cancelled') AND o.created_at > m.at)",
            &[Param::from(n.account_id.as_str()), Param::from(n.user_id.as_str()), Param::from(n.kind.as_str()), Param::from(n.record_id.clone()), Param::array(&CUSTOMER_WROTE)],
        )
        .await?;
    Ok(found.first().and_then(|r| r.i64("seconds")).and_then(|s| i32::try_from(s).ok()))
}

async fn mailed_lately(db: &Db, n: &Pending) -> Result<bool, Error> {
    if customer_wrote(n) || !matches!(n.kind.as_str(), "message.new" | MEMBER_WROTE) {
        return Ok(false);
    }
    let found = db
        .query(
            "SELECT 1 FROM platform_inbox e JOIN platform_mail_log m ON m.account_id = e.account_id AND m.notification_id = e.id
              WHERE e.account_id = $1 AND e.user_id = $2 AND e.created_at > now() - interval '1 day' AND e.kind = $6 AND e.record_id = $3 AND e.title = $4 AND e.id <> $5
                AND m.result LIKE 'sent%' AND m.at > now() - interval '1 hour' LIMIT 1",
            &[Param::from(n.account_id.as_str()), Param::from(n.user_id.as_str()), Param::from(n.record_id.clone()), Param::from(n.title.as_str()), Param::from(n.id.as_str()), Param::from(n.kind.as_str())],
        )
        .await?;
    Ok(!found.is_empty())
}

async fn prepare_notice(platform: &Platform, db: &Db, n: &mut Pending) -> Result<Option<OutgoingEmail>, Error> {
    let choice = choice_for(db, &n.account_id, n.sub_account_id.as_deref(), &n.user_id, &n.kind).await?;
    if !choice.wants("email") || mailed_lately(db, n).await? {
        return Ok(None);
    }
    let user = db.query("SELECT email FROM users WHERE account_id = $1 AND id = $2 AND deactivated_at IS NULL", &[Param::from(n.account_id.as_str()), Param::from(n.user_id.as_str())]).await?;
    let Some(to) = user.first().and_then(|r| r.str("email")).filter(|e| !e.is_empty()) else { return Ok(None) };
    let urgent = URGENT_KINDS.contains(&n.kind.as_str());
    let sites = matches!(n.record_kind.as_deref(), Some("sites-generation" | "sites-work"));
    let about = match subject_for(platform, n).await {
        Ok(about) => about,
        Err(error) if urgent => {
            report(platform, &error.to_string());
            About::Unseen
        }
        Err(error) => return Err(error),
    };
    let mut rows: Vec<MailRow> = Vec::new();
    let mut card: Vec<EmailBlock> = Vec::new();
    let mut blocks: Vec<EmailBlock> = Vec::new();
    let mut told_action: Option<String> = None;
    let mut page: Option<String> = None;
    let mut action = subject_action(n.record_kind.as_deref());
    match about {
        About::Unseen if sites || !urgent => return Ok(None),
        About::Unseen => {}
        About::Named { name, seen, kept } => {
            let said = n.body.clone();
            n.body = if n.kind == WAITING { String::new() } else { notification_body(&n.kind, std::mem::take(&mut n.body), name.as_deref()) };
            n.title = titled(&n.title, name.as_deref());
            if let Some(name) = name.as_deref().filter(|name| n.kind == "booking.new" && !name.is_empty() && !format!("{} {}", n.title, n.body).contains(*name)) {
                n.body = format!("{name}\n{}", n.body);
            }
            match described_for(platform, db, n, &said).await {
                Some(Described::Unseen) if sites || !urgent => return Ok(None),
                Some(Described::Unseen) => {}
                Some(Described::Failed(problem)) if !urgent => return Err(Error::other(problem)),
                Some(Described::Failed(problem)) => report(platform, &problem),
                Some(Described::Told { title, rows: told, page: at, lead, card: details, blocks: all, action: label }) => {
                    told_action = label;
                    n.title = title;
                    rows = told;
                    page = at;
                    card = details;
                    blocks = all;
                    if let Some(lead) = lead {
                        n.body = lead;
                    }
                }
                None => {
                    let other = n.record_kind.as_deref().is_some_and(|k| !is_record_kind(k));
                    let open = seen || (other && (kept || n.sub_account_id.is_none()));
                    if let (true, Some(record_id)) = (open, &n.record_id) {
                        page = subject_page(n.record_kind.as_deref(), n.sub_account_id.as_deref(), record_id);
                    }
                    let (answers, from) = answers_in(platform, db, n).await?;
                    rows = answers;
                    if let Some((name, form)) = from {
                        let reader = MailReader {
                            language: language_of(Some(&js_string(preferences_of(db, &n.account_id, &n.user_id).await?.get("language")))).to_owned(),
                            zone: time_zone_for(db, &n.account_id, &n.user_id, n.sub_account_id.as_deref()).await?,
                            clock: clock_for(db, &n.account_id, &n.user_id, n.sub_account_id.as_deref()).await?,
                            now: chrono::Utc::now().timestamp_millis(),
                        };
                        blocks = vec![reader.teammate(&name, format!("{} · {form}", reader.notice("newForm", &[])), reader.now)];
                        n.title = reader.subject(&name, &form);
                    }
                }
            }
        }
    }
    if page.is_none()
        && let Some((at, label)) = kind_page(&n.kind, n.sub_account_id.as_deref())
    {
        page = Some(at);
        action = label;
    }
    let operator = n.kind == "site.review";
    let operator_host = if operator {
        let hosts = db
            .query(
                "SELECT host FROM identity.hosts WHERE account_id=$1 AND account_id=tenancy.install_account_id() AND kind='app' AND removed_at IS NULL ORDER BY host LIMIT 1",
                &[Param::from(n.account_id.as_str())],
            )
            .await?;
        hosts.first().and_then(|r| r.str("host"))
    } else {
        None
    };
    let (link, settings) = match (&operator_host, &n.record_id) {
        (Some(host), Some(_)) if n.record_kind.as_deref() == Some("marketplace-listing") => {
            action = "Review the app";
            let page = app_link(host, "/operator")?;
            (Some(page.clone()), Some(page))
        }
        (Some(host), Some(id)) => {
            action = "Review the Site";
            (Some(app_link(host, &format!("/operator?site={id}"))?), Some(app_link(host, "/operator")?))
        }
        (Some(host), None) => (None, Some(app_link(host, "/operator")?)),
        (None, _) if operator => (None, None),
        (None, _) => (page_link(platform, n, page.as_deref()).await, page_link(platform, n, Some(&fix_page(n.sub_account_id.as_deref(), "settings/notifications"))).await),
    };
    let place = match &n.sub_account_id {
        Some(sub) => db
            .query("SELECT name FROM sub_accounts WHERE account_id = $1 AND id = $2", &[Param::from(n.account_id.as_str()), Param::from(sub.as_str())])
            .await?
            .first()
            .and_then(|r| r.str("name"))
            .filter(|name| !name.is_empty()),
        None => None,
    };
    let zone = time_zone_for(db, &n.account_id, &n.user_id, n.sub_account_id.as_deref()).await?;
    let clock = clock_for(db, &n.account_id, &n.user_id, n.sub_account_id.as_deref()).await?;
    n.title = local_times(&display_phones(&n.title), &zone, clock.as_str());
    n.body = local_times(&display_phones(&n.body), &zone, clock.as_str());
    let FromOf { from, look, .. } = from_of(platform, db, &n.account_id, n.sub_account_id.as_deref(), None).await?;
    let language = js_string(preferences_of(db, &n.account_id, &n.user_id).await?.get("language"));
    if matches!(n.record_kind.as_deref(), Some("sites-generation" | "sites-work")) {
        action = match page.as_deref() {
            Some(at) if at.contains("/editor?") => "Open draft",
            Some(at) if at.contains("/sites/") => "Open the Site",
            _ => "Open Sites",
        };
    }
    let action = told_action.as_deref().unwrap_or(action);
    let (action, link) = match (n.fix["label"].as_str(), n.fix["url"].as_str()) {
        (Some(label), Some(url)) => (label, Some(url.to_owned())),
        _ => (action, link),
    };
    let laid = notification_email(
        &look,
        &NoticeMail {
            title: &n.title,
            body: &n.body,
            lang: &language,
            rows: &rows,
            card: &card,
            blocks: &blocks,
            place: place.as_deref(),
            action: link.as_deref().map(|url| (action, url)),
            settings: settings.as_deref(),
            chosen: operator || NOTIFICATION_KINDS.contains(&n.kind.as_str()),
        },
    );
    let mut email = mail_of(from, to.clone(), laid, n.sub_account_id.clone());
    email.key = Some(format!("notice:{}", n.id));
    Ok(Some(email))
}

const RETRY_SECONDS: [i32; 4] = [30, 120, 600, 3600];

async fn prepare_event(platform: &Platform, db: &Db, n: &Pending, event: &Value) -> Result<Option<OutgoingEmail>, Error> {
    match n.kind.as_str() {
        EMAIL_CONFIRM_REQUESTED => return prepare_confirmation(platform, db, n, &event["data"]).await,
        welcome::SIGNED_UP | welcome::EMAIL_CONFIRMED | welcome::JOINED => return welcome::prepare(platform, db, &n.account_id, &n.id, &event["data"]).await,
        _ => {}
    }
    let row = EventRow {
        event_id: js_string(event.get("eventId")),
        account_id: n.account_id.clone(),
        sub_account_id: n.sub_account_id.clone(),
        event_type: js_string(event.get("type")),
        record_kind: event["recordKind"].as_str().map(str::to_owned),
        record_id: event["recordId"].as_str().map(str::to_owned),
        data: event.get("data").and_then(Value::as_object).cloned().unwrap_or_default(),
        activity_id: event["activityId"].as_str().map(str::to_owned),
    };
    let mut email = event_mail(platform, db, &row, &n.kind).await?;
    if let Some(email) = email.as_mut() {
        email.key = Some(format!("event:{}", n.id));
    }
    Ok(email)
}

fn retryable(error: &Error) -> bool {
    !matches!(error, Error::Tool(refused) if refused.code == ErrorCode::InvalidInput)
}

async fn invitation_mail_told(db: &Db, n: &Pending, event: &Value, failed: Option<&str>) -> Result<(), Error> {
    let Some(email) = event["data"]["email"].as_str() else { return Ok(()) };
    let key = format!("invitation-mail:{}", email.to_lowercase());
    let id = derived_id(&["attention", &n.account_id, n.sub_account_id.as_deref().unwrap_or(""), &key]);
    let Some(reason) = failed else {
        return put_away(db, &n.account_id, n.sub_account_id.as_deref(), &[id]).await;
    };
    let staff = match &n.sub_account_id {
        Some(sub) => format!("/s/{sub}/settings/staff"),
        None => "/agency/settings/staff".to_owned(),
    };
    let item = json!({
        "key": key,
        "kind": "invitation-email-failed",
        "title": format!("The invitation email to {email} could not be sent"),
        "detail": format!("{reason}. Check the address and invite again."),
        "about": null,
        "fix": { "label": "Open Staff", "tool": null, "input": null, "url": staff },
        "deadline": null,
        "right": { "module": "users", "action": "manage-settings" },
    });
    db.execute(
        "INSERT INTO platform_attention (account_id, id, sub_account_id, data) VALUES ($1, $2, $3, $4::jsonb)
     ON CONFLICT (account_id, id) DO UPDATE SET data = EXCLUDED.data, updated_at = now()",
        &[Param::from(n.account_id.as_str()), Param::from(id), Param::from(n.sub_account_id.clone()), Param::json(&item)],
    )
    .await?;
    attention_moved(db, &n.account_id, n.sub_account_id.as_deref()).await
}

const HELD_FOR: &str = "retry:0:";

async fn claim(db: &Db, n: &Pending, previous: Option<&str>, result: &str, seconds: i32) -> Result<bool, Error> {
    let won = db.execute(
        "INSERT INTO platform_mail_log (account_id, notification_id, sub_account_id, result, at) VALUES ($1, $2, $3, $5, now() + make_interval(secs => $6::int))
         ON CONFLICT (account_id, notification_id) DO UPDATE SET result = EXCLUDED.result, at = EXCLUDED.at
         WHERE platform_mail_log.result = $4 AND platform_mail_log.at <= now()",
        &[Param::from(&n.account_id), Param::from(&n.id), Param::from(n.sub_account_id.clone()), Param::from(previous), Param::from(result), Param::from(seconds)],
    ).await?;
    Ok(won > 0)
}

async fn waits(db: &Db, n: &Pending, previous: Option<&str>) -> Result<bool, Error> {
    let Some(seconds) = hour_left(db, n).await? else { return Ok(false) };
    claim(db, n, previous, "retry:0: the hour", seconds).await?;
    Ok(true)
}

fn told_with(n: &Pending) -> String {
    format!("with:{}", n.id)
}

async fn prepare_messages(platform: &Platform, n: &mut Pending, previous: Option<&str>) -> Result<Option<Result<Option<OutgoingEmail>, Error>>, Error> {
    let db = migrator(platform).await?;
    if waits(&db, n, previous).await? {
        return Ok(None);
    }
    n.messages = messages_of(&db, n).await?;
    let prepared = prepare_notice(platform, &db, n).await;
    drop(db);
    if !matches!(prepared, Ok(Some(_))) {
        n.messages.clear();
    }
    let (taken, before) = (n.clone(), previous.map(str::to_owned));
    let won = platform
        .database
        .system(|db| async move {
            let n = &taken;
            db.query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", &[Param::from(format!("message-mail:{}:{}", n.user_id, n.record_id.as_deref().unwrap_or_default()))]).await?;
            let left = messages_of(&db, n).await?;
            if n.messages.iter().any(|told| !left.contains(told)) || waits(&db, n, before.as_deref()).await? || !claim(&db, n, before.as_deref(), "sending", 0).await? {
                return Ok(false);
            }
            let others: Vec<String> = n.messages.iter().map(|(id, _)| id.clone()).filter(|id| *id != n.id).collect();
            db.execute(
                "INSERT INTO platform_mail_log (account_id, notification_id, sub_account_id, result) SELECT $1, o.id, $3, $4 FROM unnest($2::uuid[]) AS o(id)
                 ON CONFLICT (account_id, notification_id) DO UPDATE SET result = EXCLUDED.result, at = now()",
                &[Param::from(&n.account_id), Param::array(&others), Param::from(n.sub_account_id.clone()), Param::from(told_with(n))],
            )
            .await?;
            Ok(true)
        })
        .await?;
    Ok(won.then_some(prepared))
}

async fn deliver(platform: &Platform, mut n: Pending, event: Value, previous: Option<String>) -> Result<(), Error> {
    let prepared = if customer_wrote(&n) {
        let Some(prepared) = prepare_messages(platform, &mut n, previous.as_deref()).await? else { return Ok(()) };
        prepared
    } else {
        let db = migrator(platform).await?;
        if !claim(&db, &n, previous.as_deref(), "sending", 0).await? {
            return Ok(());
        }
        if event.is_null() { prepare_notice(platform, &db, &mut n).await } else { prepare_event(platform, &db, &n, &event).await }
    };
    let sent = match prepared {
        Ok(Some(email)) => send_mail(platform, &email).await.map(|reply| Some(unconfirmed_to(&reply, &email.to[0]))),
        Ok(None) => Ok(None),
        Err(error) => Err(error),
    };
    let attempt = previous.as_deref().and_then(|s| s.strip_prefix("retry:")).and_then(|rest| rest.split(':').next()?.parse::<usize>().ok()).unwrap_or(0);
    let mut delay = 0;
    let result = match &sent {
        Ok(None) => "not-wanted".to_owned(),
        Ok(Some(false)) => "sent".to_owned(),
        Ok(Some(true)) => "sent, unconfirmed: the email provider gave no answer".to_owned(),
        Err(error) => {
            report(platform, &error.to_string());
            match RETRY_SECONDS.get(attempt).filter(|_| retryable(error)) {
                Some(seconds) => {
                    delay = *seconds;
                    utf16_prefix(&format!("retry:{}: {error}", attempt + 1), 200)
                }
                None => utf16_prefix(&format!("failed: {error}"), 200),
            }
        }
    };
    let db = migrator(platform).await?;
    db.execute(
        "UPDATE platform_mail_log SET result = $3, at = CASE WHEN $3 LIKE 'sent%' THEN at ELSE now() + make_interval(secs => $4::int) END
         WHERE account_id = $1 AND (notification_id = $2 AND result = 'sending' OR $3 NOT LIKE 'sent%' AND notification_id = ANY ($5::uuid[]) AND result = $6)",
        &[Param::from(&n.account_id), Param::from(&n.id), Param::from(result), Param::from(delay), Param::array(&n.messages.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>()), Param::from(told_with(&n))],
    ).await?;
    if n.kind == "users.invited" {
        match &sent {
            Ok(Some(_)) => invitation_mail_told(&db, &n, &event, None).await?,
            Err(error) if delay == 0 => invitation_mail_told(&db, &n, &event, Some(&error.to_string())).await?,
            _ => {}
        }
    }
    if URGENT_KINDS.contains(&n.kind.as_str()) {
        match sent {
            Ok(Some(true)) => urgent_mail_failed(&db, &n, "the email provider gave no answer", true).await?,
            Ok(Some(false)) if attempt > 0 => {
                put_away(&db, &n.account_id, n.sub_account_id.as_deref(), &[urgent_attention_id(&n)]).await?;
            }
            Err(error) => urgent_mail_failed(&db, &n, &error.to_string(), false).await?,
            _ => {}
        }
    }
    Ok(())
}

async fn mail_notifications(platform: &Platform) -> Result<(), Error> {
    let pending = migrator(platform).await?.query(
        "SELECT * FROM (
       SELECT n.id, n.account_id, n.sub_account_id, n.user_id, n.kind, n.record_id, n.record_kind, n.title, n.body, n.created_at, n.fix, m.result, NULL::jsonb AS confirmation FROM (
         SELECT id, account_id, sub_account_id, user_id, kind, record_id, record_kind, title, body, created_at, NULL::jsonb AS fix, NULL::uuid AS source_event FROM platform_notifications
         UNION ALL SELECT id, account_id, sub_account_id, user_id, kind, record_id, record_kind, title, body, created_at, fix, source_event FROM platform_inbox) n
       LEFT JOIN platform_mail_log m ON m.account_id = n.account_id AND m.notification_id = n.id
       WHERE (n.title <> '' OR n.body <> '') AND (((n.created_at >= now() - interval '1 day' OR n.kind = 'site.review') AND m.result IS NULL)
          OR (m.result LIKE 'retry:%' AND m.at <= now()))
         AND (n.record_kind IS NULL OR n.record_kind NOT IN ('sites-generation', 'sites-work') OR (n.created_at <= now() - interval '2 minutes' AND NOT EXISTS (
           SELECT 1 FROM platform_notification_reads r WHERE r.account_id=n.account_id AND r.notification_id=n.id AND r.user_id=n.user_id AND r.read_at IS NOT NULL)))
         AND (n.kind <> 'message.new' OR n.record_kind IS DISTINCT FROM 'conversation' OR n.title <> ALL ($3::text[]) OR n.created_at <= now() - interval '1 minute')
         AND (n.record_kind IS DISTINCT FROM 'call' OR n.created_at <= now() - interval '1 minute' OR NOT EXISTS (
           SELECT 1 FROM outbox_events v WHERE v.account_id = n.account_id AND v.event_id = n.source_event AND v.event_type = 'phone.voicemail.left' AND v.data ->> 'writtenLater' = 'true'))
       UNION ALL
       SELECT m.notification_id, e.account_id, e.sub_account_id, NULL, e.event_type, NULL, NULL, '', '', e.created_at, NULL, m.result,
         jsonb_build_object('eventId', e.event_id, 'type', e.event_type, 'activityId', e.activity_id, 'recordKind', e.record_kind, 'recordId', e.record_id, 'data', e.data,
           'createdAt', (extract(epoch FROM e.created_at) * 1000)::bigint)
       FROM platform_mail_log m JOIN outbox_events e ON e.event_id = m.notification_id AND e.account_id = m.account_id
       WHERE e.event_type = ANY ($1::text[]) AND (m.result = 'queued' OR m.result LIKE 'retry:%') AND m.at <= now()
       UNION ALL
       SELECT m.notification_id, e.account_id, e.sub_account_id, NULL, $2, NULL, NULL, '', '', e.created_at, NULL, m.result,
         jsonb_build_object('eventId', e.event_id, 'type', e.event_type, 'activityId', e.activity_id, 'recordKind', e.record_kind, 'recordId', e.record_id, 'data', e.data,
           'createdAt', (extract(epoch FROM e.created_at) * 1000)::bigint)
       FROM platform_mail_log m JOIN outbox_events e ON e.account_id = m.account_id AND e.kind = 'business' AND e.event_type = 'accounts.created'
       WHERE m.notification_id = m.account_id AND (m.result = 'queued' OR m.result LIKE 'retry:%') AND m.at <= now()
       ) mail ORDER BY row_number() OVER (PARTITION BY account_id, sub_account_id ORDER BY created_at), created_at LIMIT 50",
        &[Param::array(&[EVENT_MAILS.as_slice(), &[welcome::SIGNED_UP, welcome::EMAIL_CONFIRMED, welcome::JOINED]].concat()), Param::from(SIGNUP_NOTICE), Param::array(&CUSTOMER_WROTE)],
    ).await?;
    for row in pending {
        let n = Pending {
            id: row.string("id"),
            account_id: row.string("account_id"),
            sub_account_id: row.str("sub_account_id"),
            user_id: row.string("user_id"),
            kind: row.string("kind"),
            record_id: row.str("record_id"),
            record_kind: row.str("record_kind"),
            title: row.string("title"),
            body: row.string("body"),
            fix: row.value("fix"),
            messages: Vec::new(),
        };
        if let Err(error) = deliver(platform, n, row.value("confirmation"), row.str("result")).await {
            report(platform, &error.to_string());
        }
    }
    Ok(())
}

fn hook_fetch(platform: &Platform) -> Arc<dyn HookFetch> {
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        return Arc::new(crate::access::webhooks::BridgedHookFetch(bridge));
    }
    Arc::new(TenantFetch(platform.seams.clone()))
}

async fn consume(platform: &Platform, events: &[OutboxEvent]) -> Result<(), Error> {
    let events = &under_account_now(&migrator(platform).await?, events).await?;
    let business: Vec<OutboxEvent> = events.iter().filter(|e| matches!(e.body, EventBody::Business(_))).cloned().collect();
    for e in &business {
        let EventBody::Business(b) = &e.body else { continue };
        if !relevant(&b.type_, &b.data) {
            continue;
        }
        let event = EventRow {
            event_id: e.event_id.clone(),
            account_id: e.account_id.clone(),
            sub_account_id: e.sub_account_id.clone(),
            event_type: b.type_.clone(),
            record_kind: b.record_kind.clone(),
            record_id: b.record_id.clone(),
            data: b.data.clone(),
            activity_id: e.activity_id.clone(),
        };
        let calls = platform.database.system(|db| async move { apply(platform, &db, &event).await }).await?;
        for call in calls {
            let headers = vec![
                ("content-type".to_owned(), "application/json".to_owned()),
                ("webhook-id".to_owned(), call.event_id.clone()),
                ("webhook-timestamp".to_owned(), (platform.now().div_euclid(1000)).to_string()),
            ];
            match hook_fetch(platform).post(&call.url, headers, call.body, 10_000).await {
                Fetched::Answered(_) => {}
                Fetched::Refused(reason) => report(platform, &reason),
                Fetched::Failed => report(platform, "fetch failed"),
            }
        }
    }
    let edits: Vec<(&OutboxEvent, String, String, String, String)> = events
        .iter()
        .filter_map(|e| match (&e.body, &e.sub_account_id, &e.activity_id) {
            (EventBody::Change(change), Some(sub), Some(activity)) if !change.tombstone => Some((e, sub.clone(), activity.clone(), change.record_kind.clone(), change.record_id.clone())),
            _ => None,
        })
        .collect();
    let db = migrator(platform).await?;
    if !edits.is_empty() {
        let subs: Vec<String> = edits.iter().map(|e| e.1.clone()).collect();
        let accounts: Vec<String> = edits.iter().map(|e| e.0.account_id.clone()).collect();
        let records: Vec<String> = edits.iter().map(|e| e.4.clone()).collect();
        let found = db
            .query(
                "SELECT DISTINCT f.sub_account_id, f.record_id FROM record_followers f
       JOIN unnest($1::uuid[], $2::uuid[], $3::uuid[]) AS c(sub_account_id, account_id, record_id) USING (sub_account_id, account_id, record_id)",
                &[Param::array(&subs), Param::array(&accounts), Param::array(&records)],
            )
            .await?;
        let followed: HashSet<String> = found.iter().map(|r| format!("{}:{}", r.string("sub_account_id"), r.string("record_id"))).collect();
        for (e, sub, activity, record_kind, record_id) in edits {
            if record_kind == NOTIFICATION_LINE {
                let place = Place::new(sub, e.account_id.clone());
                platform.database.system(|db| async move { workflow_told(&db, &place, &record_id).await }).await?;
                continue;
            }
            if !followed.contains(&format!("{sub}:{record_id}")) {
                continue;
            }
            let event = ChangeRow { event_id: e.event_id.clone(), account_id: e.account_id.clone(), sub_account_id: sub, record_kind, record_id, activity_id: activity };
            platform.database.system(|db| async move { apply_change(&db, &event).await }).await?;
        }
    }
    let clock = platform.clone();
    let now = move || clock.now();
    queue_deliveries(&db, &platform.database, &business, &now).await
}

const SETTLED: &str = "WITH held AS MATERIALIZED (
    SELECT account_id, sub_account_id, id, updated_at, data->>'title' AS title, split_part(data->>'key', ':', 1) AS about, split_part(data->>'key', ':', 3) AS part,
      substring(data->'about'->>'id' FROM '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$')::uuid AS thing
    FROM platform_attention WHERE data->>'key' ~ '^(payments:payment-account|channel-account-disconnected|ad-conversions-failing|ad-rule-failed|report-schedule-owner|ai-handoff|ai-channel|site-domain-suspended):')
  DELETE FROM platform_attention a USING held h WHERE a.account_id = h.account_id AND a.id = h.id AND a.updated_at = h.updated_at AND CASE h.about
    WHEN 'payments' THEN EXISTS (SELECT 1 FROM payments.accounts p WHERE p.account_id = h.account_id AND p.id = h.thing AND CASE
      WHEN h.title = 'The payment provider needs more details' THEN p.status IN ('ready', 'disconnected')
      WHEN EXISTS (SELECT 1 FROM payments.subscriptions s WHERE s.account_id = p.account_id AND s.payment_account_id = p.id AND s.status <> 'cancelled' AND s.deleted_at IS NULL) THEN false
      WHEN h.title = 'A Payment account is no longer connected, so its subscriptions wait' THEN true
      ELSE p.status = 'disconnected' AND EXISTS (SELECT 1 FROM payments.accounts n WHERE n.account_id = p.account_id AND n.sub_account_id IS NOT DISTINCT FROM p.sub_account_id
        AND n.provider = p.provider AND n.status = 'ready' AND n.deleted_at IS NULL AND (SELECT min(e.at) FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
          WHERE l.account_id = n.account_id AND l.sub_account_id IS NOT DISTINCT FROM n.sub_account_id AND l.record_kind = 'payment-account' AND l.record_id = n.id AND l.after->>'status' = 'ready') > h.updated_at) END)
    WHEN 'channel-account-disconnected' THEN EXISTS (SELECT 1 FROM channel_accounts c WHERE c.sub_account_id = h.sub_account_id AND c.account_id = h.account_id AND c.id = h.thing AND ((c.status = 'healthy' AND c.status_reason IS NULL) OR c.status = 'disconnected' OR c.deleted_at IS NOT NULL))
    WHEN 'ad-conversions-failing' THEN EXISTS (SELECT 1 FROM ad_accounts d WHERE d.sub_account_id = h.sub_account_id AND d.account_id = h.account_id AND d.id = h.thing AND d.status = 'disconnected')
    WHEN 'ad-rule-failed' THEN EXISTS (SELECT 1 FROM ad_rules r WHERE r.sub_account_id = h.sub_account_id AND r.account_id = h.account_id AND r.id = h.thing AND (r.deleted_at IS NOT NULL OR NOT r.active))
    WHEN 'report-schedule-owner' THEN EXISTS (SELECT 1 FROM report_schedules t WHERE t.account_id = h.account_id AND t.id = h.thing AND t.deleted_at IS NOT NULL)
    WHEN 'ai-handoff' THEN EXISTS (SELECT 1 FROM ai_agents g LEFT JOIN ai_agent_versions v ON v.sub_account_id = g.sub_account_id AND v.account_id = g.account_id AND v.agent_id = g.id AND v.version = g.live_version
      WHERE g.sub_account_id = h.sub_account_id AND g.account_id = h.account_id AND g.id = h.thing AND (g.live_version IS NULL OR v.version IS NOT NULL AND NOT coalesce((v.definition #>> '{handoff,on}')::boolean,
        v.definition #>> '{handoff,userId}' IS NOT NULL OR v.definition @? '$.handoff.agentIds[*]' OR coalesce(jsonb_typeof(v.definition #> '{handoff,ticket}') = 'object', false)
          OR (v.definition #>> '{instructions,flow,off}' IS DISTINCT FROM 'true' AND v.definition @? '$.instructions.flow.steps[*] ? (@.kind == \"handoff\")'))))
    WHEN 'ai-channel' THEN EXISTS (SELECT 1 FROM ai_agents g WHERE g.sub_account_id = h.sub_account_id AND g.account_id = h.account_id AND g.id = h.thing AND (g.live_version IS NULL OR h.part <> ALL (g.channel_account_ids::text[])))
    WHEN 'site-domain-suspended' THEN EXISTS (SELECT 1 FROM sites_domains w WHERE w.sub_account_id = h.sub_account_id AND w.account_id = h.account_id AND w.id = h.thing AND w.status = 'removed')
    ELSE false END";

struct Notifier(SnapshotRelay);

pub async fn start(platform: Platform) -> Result<(), Error> {
    let config = installed_config(&platform.seams);
    #[cfg(feature = "harness")]
    let harness = madops_base::harness::bridge(&platform.seams).is_some();
    #[cfg(not(feature = "harness"))]
    let harness = false;
    if !harness && !config.as_ref().is_some_and(|c| matches!(c.role, Role::Worker | Role::All)) {
        return Ok(());
    }
    let old_news = "DELETE FROM platform_attention WHERE data->>'kind' IN ('emergency-contact-unreachable', 'emergency-notice-failed', 'email-ab-test-failed', 'sites-git-conflict')
        OR data->>'key' LIKE 'client-plans:seat-payment:%' OR (data->>'kind' = 'refund-failed' AND data->'about'->>'kind' = 'payment-account')
        OR (data->>'key' LIKE 'payments:payment:%' AND data->>'detail' LIKE 'A payment of % failed:%')";
    for clear in [old_news, SETTLED] {
        let cleared = match migrator(&platform).await {
            Ok(db) => db.execute(clear, &[]).await.map_err(Error::from),
            Err(error) => Err(error),
        };
        if let Err(error) = cleared {
            report(&platform, &error.to_string());
        }
    }
    let own = config.and_then(|c| madops_base::db::pool(&c.database.migrator, 1, "madops-platform-notifications").ok());
    let connecting = platform.clone();
    let connect: Connect = Arc::new(move || {
        let platform = connecting.clone();
        let own = own.clone();
        Box::pin(async move {
            Ok(match &own {
                Some(pool) => Database::borrow(pool).await?,
                None => Database::borrow(&platform.database.migrator).await?,
            })
        })
    });
    let publishing = platform.clone();
    let publish: Publish = Arc::new(move |events, _signal| {
        let platform = publishing.clone();
        Box::pin(async move { consume(&platform, &events).await })
    });
    let mut options = RelayOptions::new(CONSUMER, connect, publish);
    let poll_ms = if harness { 50 } else { 250 };
    options.idle_ms = Some(poll_ms);
    options.retry_ms = Some(poll_ms);
    let mailing = platform.clone();
    options.after_pass = Some(Arc::new(move |_| {
        let platform = mailing.clone();
        Box::pin(async move { mail_notifications(&platform).await })
    }));
    let reporting = platform.clone();
    options.on_error = Some(Arc::new(move |error| report(&reporting, &error.to_string())));
    let relay = SnapshotRelay::new(options)?;
    relay.start();
    platform.seams.put(Arc::new(Notifier(relay)));
    Ok(())
}

pub async fn stop(platform: Platform) -> Result<(), Error> {
    if let Some(notifier) = platform.seams.find::<Notifier>() {
        notifier.0.stop().await;
    }
    Ok(())
}

#[cfg(feature = "harness")]
pub async fn settle(platform: &Platform) {
    if let Some(notifier) = platform.seams.find::<Notifier>() {
        notifier.0.settle().await;
    }
}

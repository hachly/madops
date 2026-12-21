// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use madops_base::context::CallResult;
use madops_base::db::{Database, Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::front::config::{Role, installed_config};
use madops_base::js::{js_keys, truthy};
use madops_base::json::{iso_ms, js_number, stringify};
use madops_base::kit::outbox::{Connect, EventBody, OutboxEvent, Publish, RelayOptions, SnapshotRelay};
use madops_base::kit::{app_link, fix_page, is_app_page, sign_claims, uuidv7};
use madops_base::record::{LoadFields, Place, hidden_keys, load_fields, logged_seen, user_access};
use madops_base::runtime::{CallOptions, Platform};
use madops_base::seams::declared::brands::brands;
use madops_base::seams::declared::platform::OutgoingEmail;
use madops_base::shared::domain_name::routable;
use madops_base::shared::email_layout::EmailBlock;
use madops_base::shared::system_emails::SystemEmailKind;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;
use rand::RngExt;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::emails::{NoticeMail, Row as MailRow, local_times, email_confirm_email, invitation_email, notification_email, password_reset_email, sign_in_paused_email, signup_notify_email};
use super::js_string;
use super::mail::{FromOf, WordedAt, brand_name, from_of, report, send_mail, unconfirmed_to, worded};
use super::notify::{ABOUT, NOTIFICATION_KINDS, choice_for, recipients_of, titled};
use super::subjects::{MAIL_SUBJECT, is_record_kind, kind_page, mail_described, notification_body, subject_action, subject_page};
use crate::access::webhooks::{Fetched, HookFetch, TenantFetch, queue_deliveries};
use crate::people::{clock_for, preferences_of, time_zone_for};
use crate::sign_in::{EMAIL_CONFIRM_LINK, EMAIL_CONFIRM_REQUESTED, PASSWORD_UNCHOSEN, Who, email_unconfirmed, sign_in_marked, sign_in_user};
use crate::util::{INVITATION_LINK, PASSWORD_RESET, derived_id, hash, migrator};
use super::welcome;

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

fn str_of<'a>(data: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Value::as_str)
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

const NAMED: [&str; 12] = [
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
fn relevant(type_: &str, data: &Map<String, Value>) -> bool {
    (type_ == "accounts.created" && data.get("signupHost").is_some_and(Value::is_string))
        || (SITE_EVENTS.contains(&type_) && data.get("operatorSite").is_some_and(Value::is_object))
        || NAMED.contains(&type_)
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
        out.insert("key".into(), json!(format!("payments:{}:{}", about.as_ref().map_or("", |a| a.0), about.as_ref().map_or("", |a| a.1.as_str()))));
        out.insert("kind".into(), json!("payments"));
        out.insert("title".into(), json!(if about.as_ref().is_some_and(|a| a.0 == "payment") { "A payment failed" } else { "The payment provider needs more details" }));
        out.insert("detail".into(), json!(str_at(data.get("message"))));
        out.insert("about".into(), about.as_ref().map_or(Value::Null, |(kind, id)| json!({ "kind": kind, "id": id })));
        out.insert("fix".into(), json!({ "label": "Open payment settings", "tool": null, "input": null, "url": fix_page(sub_account_id, "settings/payment-accounts") }));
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
    let rows = vec![
        ("Plan".to_owned(), plan),
        ("Businesses".to_owned(), businesses.to_owned()),
        ("Country".to_owned(), madops_base::shared::regions::region_name(&country).map_or(country, str::to_owned)),
        ("Signed up with".to_owned(), signed_with),
    ];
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
    Ok(mail_of(from, email.to_owned(), email_confirm_email(&look, &link, &sign_in), None))
}

fn values_of(pairs: &[(&str, String)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()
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
    let raised = raised_by(db, event).await?;
    let recipients = if raised.import || !tells(db, account_id, sub).await? { None } else { recipients_of(&event.event_type, data, event.record_id.as_deref()) };
    if let Some(recipients) = recipients {
        let own = DONE_TO_YOU.contains(&event.event_type.as_str()).then_some(raised.by).flatten();
        let record_kind = match &recipients.record_id {
            None => None,
            Some(record_id) => subject_kind(db, event, record_id, recipients.record_kind.as_deref()).await?,
        };
        let mut seen: Vec<&String> = Vec::new();
        for user_id in &recipients.user_ids {
            if seen.contains(&user_id) || own.as_ref() == Some(user_id) {
                continue;
            }
            seen.push(user_id);
            let active = db.execute("SELECT 1 FROM users WHERE account_id = $1 AND id = $2 AND deactivated_at IS NULL", &[Param::from(account_id), Param::from(user_id.as_str())]).await?;
            if active == 0 {
                continue;
            }
            let choice = choice_for(db, account_id, sub, user_id, &recipients.kind).await?;
            let (body, body24h) = recipients.bodies_for(user_id);
            let body = match body24h {
                Some(body24h) if clock_for(db, account_id, user_id, sub).await?.as_str() == "24h" => body24h,
                _ => body,
            };
            db.execute(
                "INSERT INTO platform_inbox (account_id, id, sub_account_id, user_id, kind, record_id, record_kind, title, body, source_event, in_app)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) ON CONFLICT DO NOTHING",
                &[
                    Param::from(account_id),
                    Param::from(uuidv7()),
                    Param::from(event.sub_account_id.clone()),
                    Param::from(user_id.as_str()),
                    Param::from(recipients.kind.as_str()),
                    Param::from(recipients.record_id.clone()),
                    Param::from(record_kind.clone()),
                    Param::from(recipients.title.as_str()),
                    Param::from(body),
                    Param::from(event.event_id.as_str()),
                    Param::from_value(choice.way("inApp")),
                ],
            )
            .await?;
        }
    }
    if let Some(item) = attention_of(platform, &event.event_type, data, sub) {
        let id = derived_id(&["attention", account_id, sub.unwrap_or(""), &js_string(item.get("key"))]);
        let mut stored = Map::new();
        stored.insert("about".into(), Value::Null);
        stored.insert("deadline".into(), Value::Null);
        stored.insert("right".into(), json!({ "module": "settings", "action": "manage-settings" }));
        for (key, value) in item {
            stored.insert(key, value);
        }
        db.execute(
            "INSERT INTO platform_attention (account_id, id, sub_account_id, data) VALUES ($1, $2, $3, $4::jsonb)
       ON CONFLICT (account_id, id) DO UPDATE SET data = EXCLUDED.data, updated_at = now()",
            &[Param::from(account_id), Param::from(id), Param::from(event.sub_account_id.clone()), Param::json(&Value::Object(stored))],
        )
        .await?;
    }
    if let Some(resolved) = str_of(data, "attentionResolved") {
        let id = derived_id(&["attention", account_id, sub.unwrap_or(""), resolved]);
        db.execute("DELETE FROM platform_attention WHERE account_id = $1 AND id = $2", &[Param::from(account_id), Param::from(id)]).await?;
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

const EVENT_MAILS: [&str; 4] = [EMAIL_CONFIRM_REQUESTED, "users.invited", "auth.password-reset.requested", "auth.sign-in.paused"];
const SIGNUP_NOTICE: &str = "signup-notice";

async fn queue_mail(db: &Db, account_id: &str, id: &str, sub_account_id: Option<&str>) -> Result<(), Error> {
    db.execute(
        "INSERT INTO platform_mail_log (account_id, notification_id, sub_account_id, result) VALUES ($1, $2, $3, 'queued') ON CONFLICT DO NOTHING",
        &[Param::from(account_id), Param::from(id), Param::from(sub_account_id)],
    )
    .await?;
    Ok(())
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
                "SELECT o.data->>'brandId' AS brand_id, s.name AS place, o.data->'role'->>'builtIn' AS built_in, r.name AS role
             FROM platform_objects o
             LEFT JOIN sub_accounts s ON s.account_id = o.account_id AND s.id = o.sub_account_id
             LEFT JOIN roles r ON r.account_id = o.account_id AND r.id::text = o.data->'role'->>'roleId'
            WHERE o.account_id = $1 AND o.id = $2 AND o.kind = 'invitation' AND o.deleted_at IS NULL AND o.data->>'status' = 'waiting'",
                &[Param::from(account_id), Param::from(invitation_id)],
            )
            .await?;
        if let (Some(invited), Some(key), Some(email)) = (invitation.first(), key.as_ref(), str_of(data, "email")) {
            let brand_id = invited.string("brand_id");
            let given_host = str_of(data, "host");
            let hosts = db
                .query(
                    "SELECT h.host, h.removed_at IS NULL AS live FROM identity.hosts h WHERE h.account_id = $1 AND h.brand_id = $2 AND h.kind = 'app'
        ORDER BY (h.removed_at IS NULL) DESC, h.host = $3 DESC, h.created_at, h.host LIMIT 1",
                    &[Param::from(account_id), Param::from_value(&invited.value("brand_id")), Param::from(given_host.unwrap_or(""))],
                )
                .await?;
            let host = match hosts.first() {
                Some(recorded) if recorded.bool("live") == Some(true) => Some(recorded.string("host")),
                Some(_) => None,
                None => given_host.map(str::to_owned),
            };
            let FromOf { from, brand, look } = from_of(platform, db, account_id, sub, Some(&brand_id)).await?;
            if let Some(host) = host {
                let mut bytes = [0u8; 32];
                rand::rng().fill(&mut bytes[..]);
                let secret = URL_SAFE_NO_PAD.encode(bytes);
                db.execute(
                    "UPDATE platform_objects SET data = data || jsonb_build_object('linkHash', $3::text)
          WHERE account_id = $1 AND id = $2 AND kind = 'invitation' AND deleted_at IS NULL AND data->>'status' = 'waiting'",
                    &[Param::from(account_id), Param::from(invitation_id), Param::from(hash(&secret))],
                )
                .await?;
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
                let values = values_of(&[
                    ("brand.name", brand.clone()),
                    ("sub_account.name", place.clone().unwrap_or_else(|| brand.clone())),
                    ("place.name", place_words.clone()),
                    ("inviter.name", inviter.clone().unwrap_or_else(|| brand.clone())),
                    ("role.name", role_name.clone().unwrap_or_default()),
                    ("user.email", email.to_owned()),
                    ("link", link.clone()),
                ]);
                let shown_role = role_name.as_deref().filter(|_| invited.str("built_in").as_deref() != Some("user"));
                let fallback = mail_of(from, email.to_owned(), invitation_email(&look, place.as_deref(), shown_role, inviter.as_deref(), &link), event.sub_account_id.clone());
                mail.push(worded(platform, WordedAt { account_id, brand_id: &brand_id, look: &look }, SystemEmailKind::Invitation, &values, fallback).await);
            }
        }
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
            Some(found) => email_unconfirmed(db, account_id, &found.id).await?,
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
            let fallback = mail_of(from, user.email.clone(), password_reset_email(&named, &link), None);
            mail.push(worded(platform, WordedAt { account_id, brand_id, look: &look }, SystemEmailKind::PasswordReset, &values, fallback).await);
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
            let fallback = mail_of(from, user.email.clone(), sign_in_paused_email(&named, &minutes, &link), None);
            mail.push(worded(platform, WordedAt { account_id, brand_id, look: &look }, SystemEmailKind::SignInPaused, &values, fallback).await);
        }
    }
    Ok(mail.pop())
}

static QUIET: LazyLock<Regex> = LazyLock::new(|| Regex::new("(Id|Ids|At)$|^(version|type|sharedState)$").expect("quiet pattern"));
static CAPITAL: LazyLock<Regex> = LazyLock::new(|| Regex::new("([A-Z])").expect("capital pattern"));

fn words_for(key: &str) -> String {
    match key {
        "firstName" => "First name".into(),
        "lastName" => "Last name".into(),
        "companyName" => "Company".into(),
        "dateOfBirth" => "Date of birth".into(),
        "timeZone" => "Time zone".into(),
        _ => {
            let spaced = CAPITAL.replace_all(key, " $1").into_owned();
            let mut chars = spaced.chars();
            match chars.next() {
                Some(first) if first != '\n' && first != '\r' && first != '\u{2028}' && first != '\u{2029}' => format!("{}{}", first.to_uppercase(), chars.as_str()),
                _ => spaced,
            }
        }
    }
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
    let mut changed: Vec<(String, String)> = Vec::new();
    for line in &lines {
        let (before, after) = (line.value("before"), line.value("after"));
        let (Value::Object(before), Value::Object(after)) = (&before, &after) else { continue };
        if after.get("deletedAt").is_some_and(truthy) || after.get("erased").is_some_and(truthy) {
            continue;
        }
        for key in js_keys(after) {
            let value = after.get(key).cloned().unwrap_or(Value::Null);
            if QUIET.is_match(key) || matches!(value, Value::Object(_) | Value::Array(_)) {
                continue;
            }
            let had = before.get(key).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null);
            if stringify(&had) == stringify(&value) {
                continue;
            }
            let text = match &value {
                Value::Null => format!("{} cleared", words_for(key)),
                Value::String(s) if s.is_empty() => format!("{} cleared", words_for(key)),
                Value::String(s) => format!("{}: {s}", words_for(key)),
                other => format!("{}: {}", words_for(key), stringify(other)),
            };
            changed.push((key.clone(), text));
        }
    }
    let Some(first) = lines.first() else { return Ok(()) };
    if changed.is_empty() || !tells(db, &event.account_id, Some(&event.sub_account_id)).await? {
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
    let fields = if followers.is_empty() { Vec::new() } else { load_fields(db, &place, Some(&event.record_kind), LoadFields::default()).await? };
    let mut snapshot = Map::new();
    for (key, _) in &changed {
        snapshot.insert(key.clone(), Value::Bool(true));
    }
    let snapshot = Value::Object(snapshot);
    for follower in &followers {
        let user_id = follower.string("user_id");
        if actors.contains(&user_id) {
            continue;
        }
        let Some(access) = user_access(db, &place, &user_id).await? else { continue };
        let hidden = hidden_keys(&fields, &access.visibility);
        let shown = logged_seen(Some(&event.record_kind), &snapshot, &hidden, &BTreeSet::new());
        let mut seen: Vec<String> = Vec::new();
        for (key, text) in &changed {
            if !hidden.contains(key) && shown.get(key).is_some() && !seen.contains(text) {
                seen.push(text.clone());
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
    Told { title: String, rows: Vec<MailRow>, page: Option<String>, lead: Option<String>, card: Vec<EmailBlock>, action: Option<String> },
}

async fn described_for(platform: &Platform, db: &Db, n: &Pending) -> Option<Described> {
    let tool = n.record_kind.as_deref().and_then(mail_described)?;
    let (Some(sub), Some(record_id)) = (&n.sub_account_id, &n.record_id) else { return None };
    let asked = async {
        let time_zone = time_zone_for(db, &n.account_id, &n.user_id, Some(sub)).await?;
        let clock = clock_for(db, &n.account_id, &n.user_id, Some(sub)).await?;
        let input = json!({ "userId": n.user_id, "id": record_id, "title": n.title, "timeZone": time_zone, "clock": clock.as_str() });
        Ok::<CallResult, Error>(platform.runtime().run(tool, input, mailer_in(n, sub)).await)
    };
    Some(match asked.await {
        Err(error) => Described::Failed(error.to_string()),
        Ok(CallResult::Err(error)) => Described::Failed(format!("{tool} in {sub}: {} {}", error.code.as_str(), error.message)),
        Ok(CallResult::Ok { data, .. }) if data.get("seen").is_some_and(truthy) => Described::Told {
            title: js_string(data.get("title")),
            rows: data
                .get("rows")
                .and_then(Value::as_array)
                .map(|rows| rows.iter().map(|r| MailRow { label: js_string(r.get("label")), value: js_string(r.get("value")) }).collect())
                .unwrap_or_default(),
            page: data.get("page").and_then(Value::as_str).map(str::to_owned),
            lead: data.get("lead").and_then(Value::as_str).map(str::to_owned),
            action: data.get("action").and_then(Value::as_str).filter(|a| !a.is_empty()).map(str::to_owned),
            card: data
                .get("card")
                .and_then(Value::as_array)
                .map(|blocks| blocks.iter().filter_map(|b| serde_json::from_value::<EmailBlock>(b.clone()).ok()).filter(EmailBlock::is_card_detail).collect())
                .unwrap_or_default(),
        },
        Ok(_) => Described::Unseen,
    })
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
    Ok(())
}

async fn prepare_confirmation(platform: &Platform, db: &Db, n: &Pending, data: &Value) -> Result<Option<OutgoingEmail>, Error> {
    let (Some(key), Some(user_id), Some(host), Some(brand_id)) = (link_key(platform), data["userId"].as_str(), data["host"].as_str(), data["brandId"].as_str()) else {
        return Ok(None);
    };
    let Some(user) = sign_in_user(db, &n.account_id, brand_id, Who::UserId(user_id)).await? else { return Ok(None) };
    if !email_unconfirmed(db, &n.account_id, &user.id).await? {
        return Ok(None);
    }
    let mut email = confirmation_mail(platform, db, &key, &n.account_id, brand_id, host, &user.id, &user.email).await?;
    email.key = Some(format!("confirm:{}", n.id));
    Ok(Some(email))
}

async fn prepare_notice(platform: &Platform, db: &Db, n: &mut Pending) -> Result<Option<OutgoingEmail>, Error> {
    let choice = choice_for(db, &n.account_id, n.sub_account_id.as_deref(), &n.user_id, &n.kind).await?;
    if !choice.wants("email") {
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
    let mut told_action: Option<String> = None;
    let mut page: Option<String> = None;
    let mut action = subject_action(n.record_kind.as_deref());
    match about {
        About::Unseen if sites || !urgent => return Ok(None),
        About::Unseen => {}
        About::Named { name, seen, kept } => {
            n.body = notification_body(&n.kind, std::mem::take(&mut n.body), name.as_deref());
            if n.title.contains(ABOUT) {
                n.title = titled(&n.title, name.as_deref());
            }
            match described_for(platform, db, n).await {
                Some(Described::Unseen) if sites || !urgent => return Ok(None),
                Some(Described::Unseen) => {}
                Some(Described::Failed(problem)) if !urgent => return Err(Error::other(problem)),
                Some(Described::Failed(problem)) => report(platform, &problem),
                Some(Described::Told { title, rows: told, page: at, lead, card: details, action: label }) => {
                    told_action = label;
                    n.title = title;
                    rows = told;
                    page = at;
                    card = details;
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
                }
            }
        }
    }
    if page.is_none()
        && let Some((at, label)) = kind_page(&n.kind)
    {
        page = Some(fix_page(n.sub_account_id.as_deref(), at));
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
    n.title = local_times(&n.title, &zone, clock.as_str());
    n.body = local_times(&n.body, &zone, clock.as_str());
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
    let laid = notification_email(
        &look,
        &NoticeMail {
            title: &n.title,
            body: &n.body,
            lang: &language,
            rows: &rows,
            card: &card,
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
        db.execute("DELETE FROM platform_attention WHERE account_id = $1 AND id = $2", &[Param::from(n.account_id.as_str()), Param::from(id)]).await?;
        return Ok(());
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
    Ok(())
}

async fn deliver(platform: &Platform, mut n: Pending, event: Value, previous: Option<String>) -> Result<(), Error> {
    let db = migrator(platform).await?;
    // Commit before contacting the provider. An interrupted send has an unknown outcome.
    let won = db.execute(
        "INSERT INTO platform_mail_log (account_id, notification_id, sub_account_id, result) VALUES ($1, $2, $3, 'sending')
         ON CONFLICT (account_id, notification_id) DO UPDATE SET result = 'sending', at = now()
         WHERE platform_mail_log.result = $4 AND platform_mail_log.at <= now()",
        &[Param::from(&n.account_id), Param::from(&n.id), Param::from(n.sub_account_id.clone()), Param::from(previous.clone())],
    ).await?;
    if won == 0 {
        return Ok(());
    }
    let prepared = if event.is_null() { prepare_notice(platform, &db, &mut n).await } else { prepare_event(platform, &db, &n, &event).await };
    drop(db);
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
        "UPDATE platform_mail_log SET result = $3, at = now() + make_interval(secs => $4::int)
         WHERE account_id = $1 AND notification_id = $2 AND result = 'sending'",
        &[Param::from(&n.account_id), Param::from(&n.id), Param::from(result), Param::from(delay)],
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
                db.execute("DELETE FROM platform_attention WHERE account_id = $1 AND id = $2", &[Param::from(n.account_id.as_str()), Param::from(urgent_attention_id(&n))]).await?;
            }
            Err(error) => urgent_mail_failed(&db, &n, &error.to_string(), false).await?,
            _ => {}
        }
    }
    Ok(())
}

async fn mail_notifications(platform: &Platform) -> Result<(), Error> {
    let pending = migrator(platform).await?.query(
        "SELECT n.*, m.result, NULL::jsonb AS confirmation FROM (
         SELECT id, account_id, sub_account_id, user_id, kind, record_id, record_kind, title, body, created_at FROM platform_notifications
         UNION ALL SELECT id, account_id, sub_account_id, user_id, kind, record_id, record_kind, title, body, created_at FROM platform_inbox) n
       LEFT JOIN platform_mail_log m ON m.account_id = n.account_id AND m.notification_id = n.id
       WHERE (((n.created_at >= now() - interval '1 day' OR n.kind = 'site.review') AND m.result IS NULL)
          OR (m.result LIKE 'retry:%' AND m.at <= now()))
         AND (n.record_kind IS NULL OR n.record_kind NOT IN ('sites-generation', 'sites-work') OR (n.created_at <= now() - interval '2 minutes' AND NOT EXISTS (
           SELECT 1 FROM platform_notification_reads r WHERE r.account_id=n.account_id AND r.notification_id=n.id AND r.user_id=n.user_id AND r.read_at IS NOT NULL)))
       UNION ALL
       SELECT m.notification_id, e.account_id, e.sub_account_id, NULL, e.event_type, NULL, NULL, '', '', e.created_at, m.result,
         jsonb_build_object('eventId', e.event_id, 'type', e.event_type, 'activityId', e.activity_id, 'recordKind', e.record_kind, 'recordId', e.record_id, 'data', e.data,
           'createdAt', (extract(epoch FROM e.created_at) * 1000)::bigint)
       FROM platform_mail_log m JOIN outbox_events e ON e.event_id = m.notification_id AND e.account_id = m.account_id
       WHERE e.event_type = ANY ($1::text[]) AND (m.result = 'queued' OR m.result LIKE 'retry:%') AND m.at <= now()
       UNION ALL
       SELECT m.notification_id, e.account_id, e.sub_account_id, NULL, $2, NULL, NULL, '', '', e.created_at, m.result,
         jsonb_build_object('eventId', e.event_id, 'type', e.event_type, 'activityId', e.activity_id, 'recordKind', e.record_kind, 'recordId', e.record_id, 'data', e.data,
           'createdAt', (extract(epoch FROM e.created_at) * 1000)::bigint)
       FROM platform_mail_log m JOIN outbox_events e ON e.account_id = m.account_id AND e.kind = 'business' AND e.event_type = 'accounts.created'
       WHERE m.notification_id = m.account_id AND (m.result = 'queued' OR m.result LIKE 'retry:%') AND m.at <= now()
       ORDER BY created_at LIMIT 50",
        &[Param::array(&[EVENT_MAILS.as_slice(), &[welcome::SIGNED_UP, welcome::EMAIL_CONFIRMED, welcome::JOINED]].concat()), Param::from(SIGNUP_NOTICE)],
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

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::context::{BusinessEventInput, CallResult, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::kit::hide_secrets;
use madops_base::kit::ingress::{HmacIngressOptions, hmac_ingress_async};
use madops_base::params;
use madops_base::record::{Place, db_of, invalid, json_object, not_found, one, place_of, record_tool, rows, staged_files};
use madops_base::seams::engine::report_sender_paused;
use madops_base::seams::pages::html_text;
use madops_base::shared::email::{AUTO_GENERATED, normalise_email, sender_proven};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, IngressQuota, Permission, RoleAction, Tool, handler};
use madops_base::visit_source::without_campaign;
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::attention::marketing_paused;
use crate::common::{BusinessAddresses, call_tool, pass_up, sent_by_us, take_email_message};
use crate::notices::{InboundMail, Notice, parse_mailbox_notice, parse_notice};
use crate::objects::{DOMAIN, EMAIL, SUPPRESSION, load_row, log_change_json};
use crate::providers::email;
use crate::schemas::suppression;
use crate::sync::sync_mailbox;
use crate::tools::log::Health;
use crate::tools::sending::{NewEmail, insert_email};
use madops_base::json::str_of as opt;
use madops_base::json::strings_of as list;
use madops_base::json::text_of as s;

const PLATFORM_SUPPRESSION_MS: i64 = 365 * 86_400_000;
const SCANNER_MS: i64 = 2_000;
const SOFT_IN_A_ROW: usize = 3;
const SOFT_SPAN_MS: i64 = 7 * 24 * 3_600_000;
const TYPES: [&str; 8] = ["sent", "delivered", "deferred", "bounced", "complained", "opened", "clicked", "received"];

static TRACKED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^r-([0-9a-f]{32})@").expect("a fixed pattern"));

pub fn tracked_email_id(address: &str) -> Option<String> {
    let hex = TRACKED.captures(address)?.get(1)?.as_str().to_ascii_lowercase();
    Some(format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
}

pub fn affected(email: &Value, named: Option<&[String]>) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for key in ["to_addresses", "cc_addresses", "bcc_addresses"] {
        for a in list(email, key) {
            if !all.contains(&a) {
                all.push(a);
            }
        }
    }
    let Some(named) = named else { return if all.len() == 1 { all } else { Vec::new() } };
    let wanted: Vec<String> = named.iter().filter_map(|raw| normalise_email(raw)).collect();
    all.into_iter().filter(|a| wanted.contains(a)).collect()
}

async fn keeps_bouncing_softly(db: &Db, place: &Place, address: &str) -> Result<bool, Error> {
    let found = rows(
        db,
        "SELECT e.email_id, e.type, e.bounce_kind, e.at FROM email_events e
       JOIN email_messages m ON m.sub_account_id = e.sub_account_id AND m.account_id = e.account_id AND m.id = e.email_id
      WHERE e.sub_account_id = $1 AND e.account_id = $2 AND m.to_addresses @> ARRAY[$3]::text[] AND NOT m.test AND e.type IN ('delivered', 'bounced')
        AND e.at > coalesce((SELECT max(s.cleared_at) FROM email_suppressions s WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.address = $3 AND s.reason = 'bounce'), '-infinity')
      ORDER BY e.at DESC, e.id DESC LIMIT 100",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), address],
    )
    .await?;
    let mut emails: Vec<String> = Vec::new();
    let mut earliest: Option<i64> = None;
    let mut latest: Option<i64> = None;
    for e in found {
        if e.str("type").as_deref() == Some("delivered") || e.str("bounce_kind").as_deref() != Some("temporary") {
            break;
        }
        let id = e.string("email_id");
        if !emails.contains(&id) {
            emails.push(id);
        }
        if latest.is_none() {
            latest = e.ms("at");
        }
        earliest = e.ms("at");
    }
    if emails.len() >= SOFT_IN_A_ROW {
        return Ok(true);
    }
    Ok(emails.len() >= 2 && matches!((earliest, latest), (Some(e), Some(l)) if l - e >= SOFT_SPAN_MS))
}

async fn suppress(ctx: &Ctx, db: &Db, place: &Place, email: &Value, notice: &Notice, now: i64) -> Result<Value, Error> {
    let kind = notice.bounce;
    let complaint = notice.type_ == "complained";
    if !complaint && kind.is_none() {
        return Ok(Value::Null);
    }
    let soft = !complaint && kind == Some("temporary");
    if soft && email.get("test") == Some(&Value::Bool(true)) {
        return Ok(Value::Null);
    }
    let platform = kind == Some("mailbox-does-not-exist");
    let mut first = Value::Null;
    for address in affected(email, notice.recipients.as_deref()) {
        if soft {
            let held = one(
                db,
                "SELECT 1 FROM email_suppressions WHERE sub_account_id = $1 AND account_id = $2 AND address = $3 AND reason = 'bounce' AND cleared_at IS NULL LIMIT 1",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), address.as_str()],
            )
            .await?;
            if held.is_some() || !keeps_bouncing_softly(db, place, &address).await? {
                continue;
            }
        }
        let id = new_id();
        let scope = if platform { "platform" } else { "sending-business" };
        let reason = if complaint { "complaint" } else { "bounce" };
        db.query(
            "INSERT INTO email_suppressions (sub_account_id, account_id, id, address, scope, reason, bounce_kind, email_id, at, expires_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from(id.as_str()),
                Param::from(address.as_str()),
                Param::from(scope),
                Param::from(reason),
                Param::from(if complaint { None } else { kind.map(str::to_owned) }),
                Param::from(s(email, "id")),
                Param::from(iso_ms(now)),
                Param::from(platform.then(|| iso_ms(now + PLATFORM_SUPPRESSION_MS))),
            ],
        )
        .await?;
        let Some(row) = load_row(db, place, &SUPPRESSION, &id, false).await? else { continue };
        let row = row.to_json();
        log_change_json(ctx, &SUPPRESSION, None, &row);
        if complaint {
            let ask = json!({ "destination": { "email": address }, "kind": "opt-out", "channel": "email", "purpose": "marketing", "method": "complaint" });
            if let CallResult::Err(error) = call_tool(ctx, "consent.withdraw", ask, None).await? {
                return Err(pass_up(error));
            }
        }
        if first.is_null() {
            first = json!({
                "id": id,
                "address": address,
                "scope": scope,
                "reason": reason,
                "bounceKind": if complaint { None } else { kind },
                "at": row.get("at"),
                "expiresAt": row.get("expires_at").cloned().unwrap_or(Value::Null),
                "expired": false,
                "clearable": !complaint && !platform,
                "clearedAt": null,
            });
        }
    }
    Ok(first)
}

async fn check_health(ctx: &Ctx, db: &Db, place: &Place, email: &Value, now: i64) -> Result<bool, Error> {
    let domain = one(
        db,
        "SELECT d.id, d.domain, d.marketing_paused_at FROM email_senders s JOIN email_domains d ON d.sub_account_id = s.sub_account_id AND d.account_id = s.account_id AND d.id = s.domain_id
     WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.address = $3 AND d.deleted_at IS NULL ORDER BY s.deleted_at NULLS FIRST LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), s(email, "from_address")],
    )
    .await?
    .map(|r| r.to_json());
    let Some(domain) = domain.filter(|d| d.get("marketing_paused_at").is_none_or(Value::is_null)) else { return Ok(false) };
    let Some(reason) = Health::of(db, place, s(&domain, "id"), now).await?.problem() else { return Ok(false) };
    let domain_id = s(&domain, "id").to_owned();
    let before = load_row(db, place, &DOMAIN, &domain_id, true).await?;
    db.query(
        "UPDATE email_domains SET marketing_paused_at = $4, paused_reason = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), domain_id.as_str(), iso_ms(now).as_str(), reason.as_str()],
    )
    .await?;
    let after = load_row(db, place, &DOMAIN, &domain_id, false).await?;
    if let (Some(before), Some(after)) = (before, after) {
        log_change_json(ctx, &DOMAIN, Some(&before.to_json()), &after.to_json());
    }
    marketing_paused(ctx, &domain_id, s(&domain, "domain"), &reason);
    report_sender_paused(db, "email", &domain_id, &reason).await?;
    Ok(true)
}

fn message_status_of(notice: &Notice) -> Option<&'static str> {
    match notice.type_ {
        "delivered" => Some("delivered"),
        "bounced" if notice.bounce != Some("temporary") => Some("failed"),
        "complained" => Some("complained"),
        _ => None,
    }
}

async fn report_to_message(ctx: &Ctx, email: &Value, notice: &Notice) -> Result<(), Error> {
    let Some(message_id) = opt(email, "message_id") else { return Ok(()) };
    let Some(status) = message_status_of(notice) else { return Ok(()) };
    let mut ask = json!({ "messageId": message_id, "status": status });
    if status == "failed" {
        if let Some(bounce) = notice.bounce {
            ask["reason"] = json!(bounce);
        }
    }
    if let CallResult::Err(error) = call_tool(ctx, "conversations.status.report", ask, None).await? {
        if error.code != ErrorCode::UnknownTool && error.code != ErrorCode::NotFound {
            return Err(pass_up(error));
        }
    }
    Ok(())
}

fn out_of(notice_id: &str, type_: &str) -> Value {
    json!({ "eventId": notice_id, "type": type_, "applied": false, "emailId": null, "messageId": null, "suppression": null, "healthPaused": false })
}

fn event(ctx: &Ctx, type_: &str, data: Value) {
    ctx.activity.event(BusinessEventInput::new(type_, json_object(&data)));
}

async fn apply_report(ctx: &Ctx, db: &Db, place: &Place, notice: &Notice) -> Result<Value, Error> {
    let mut out = out_of(&notice.id, notice.type_);
    const BY_PROVIDER: &str = "SELECT * FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND provider_id = $3";
    if let Some(provider_id) = &notice.provider_id {
        if message_status_of(notice).is_some() {
            let seen = one(db, BY_PROVIDER, params![place.sub_account_id.as_str(), place.account_id.as_str(), provider_id.as_str()]).await?;
            take_email_message(ctx, seen.as_ref().and_then(|r| r.str("message_id")).as_deref(), false).await?;
        }
    }
    let found = match &notice.provider_id {
        None => None,
        Some(provider_id) => one(db, &format!("{BY_PROVIDER} FOR UPDATE"), params![place.sub_account_id.as_str(), place.account_id.as_str(), provider_id.as_str()]).await?,
    };
    let email = found.ok_or_else(not_found)?.to_json();
    let email_id = s(&email, "id").to_owned();
    out["emailId"] = json!(email_id);
    out["messageId"] = email.get("message_id").cloned().unwrap_or(Value::Null);
    let at = notice.at.as_deref().and_then(madops_base::js::date_parse).unwrap_or_else(|| ctx.now());
    let delivered_at = opt(&email, "delivered_at").and_then(madops_base::js::date_parse);
    let automated = if notice.type_ == "opened" || notice.type_ == "clicked" { notice.automated.unwrap_or_else(|| delivered_at.is_some_and(|d| at - d < SCANNER_MS)) } else { false };
    let inserted = one(
        db,
        "INSERT INTO email_events (sub_account_id, account_id, id, email_id, type, at, automated, bounce_kind, url, provider_event_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) ON CONFLICT DO NOTHING RETURNING id",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(new_id()),
            Param::from(email_id.as_str()),
            Param::from(notice.type_),
            Param::from(iso_ms(at)),
            Param::from(automated),
            Param::from(notice.bounce.map(str::to_owned)),
            Param::from(notice.url.as_deref().map(hide_secrets)),
            Param::from(notice.id.as_str()),
        ],
    )
    .await?;
    if inserted.is_none() {
        ctx.activity.keep();
        return Ok(out);
    }
    out["applied"] = json!(true);
    let to = list(&email, "to_addresses");
    let copies_bounced = match (&notice.recipients, notice.type_ == "bounced" && notice.bounce != Some("temporary")) {
        (Some(recipients), true) => affected(&email, Some(recipients)),
        _ => Vec::new(),
    };
    let copies_only = !copies_bounced.is_empty() && copies_bounced.iter().all(|a| !to.contains(a));
    let mut sets: Vec<(&str, Param)> = Vec::new();
    let status = s(&email, "status");
    let at_iso = iso_ms(at);
    if notice.type_ == "delivered" {
        sets.push(("status", Param::from(if status == "bounced" || status == "complained" { status } else { "delivered" })));
        sets.push(("delivered_at", Param::from(opt(&email, "delivered_at").map_or_else(|| at_iso.clone(), str::to_owned))));
    }
    if notice.type_ == "bounced" && copies_only {
        sets.push(("status_detail", Param::from(format!("A copy to {} bounced ({}).", copies_bounced.join(", "), notice.bounce.unwrap_or("permanent-other")))));
    } else if notice.type_ == "bounced" {
        if notice.bounce == Some("temporary") {
            sets.push(("bounce", Param::from(json!({ "kind": "temporary", "at": at_iso }).to_string())));
        } else {
            sets.push(("status", Param::from("bounced")));
            sets.push(("bounce", Param::from(json!({ "kind": notice.bounce, "at": at_iso }).to_string())));
        }
    }
    let mut set = |column: &'static str, value: Param| match sets.iter().position(|(c, _)| *c == column) {
        Some(at) => sets[at].1 = value,
        None => sets.push((column, value)),
    };
    if notice.type_ == "complained" {
        set("status", Param::from("complained"));
    }
    if notice.type_ == "opened" && !automated && email.get("opened_at").is_none_or(Value::is_null) {
        set("opened_at", Param::from(at_iso.as_str()));
    }
    if notice.type_ == "clicked" && !automated && email.get("clicked_at").is_none_or(Value::is_null) {
        set("clicked_at", Param::from(at_iso.as_str()));
    }
    if notice.type_ == "deferred" && status == "queued" {
        set("status", Param::from("sent"));
    }
    if !sets.is_empty() {
        let assignments: Vec<String> = sets.iter().enumerate().map(|(i, (c, _))| format!("{c} = ${}", i + 4)).collect();
        let mut values = vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(email_id.as_str())];
        values.extend(sets.into_iter().map(|(_, v)| v));
        db.query(&format!("UPDATE email_messages SET {}, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", assignments.join(", ")), &values).await?;
        if let Some(after) = load_row(db, place, &EMAIL, &email_id, false).await? {
            log_change_json(ctx, &EMAIL, Some(&email), &after.to_json());
        }
    }
    out["suppression"] = suppress(ctx, db, place, &email, notice, at).await?;
    let test = email.get("test") == Some(&Value::Bool(true));
    if !test && (notice.type_ == "bounced" || notice.type_ == "complained") {
        out["healthPaused"] = json!(check_health(ctx, db, place, &email, at).await?);
    }
    if !copies_only {
        report_to_message(ctx, &email, notice).await?;
    }
    let by = json!({ "kind": email.get("created_by_kind"), "id": email.get("created_by_id") });
    let for_workflows = match notice.type_ {
        "delivered" => Some("email.delivered"),
        "opened" => Some("email.opened"),
        "clicked" => Some("email.clicked"),
        _ => None,
    };
    match for_workflows {
        Some(type_) if !test && !automated => {
            let template_id = opt(&email, "template_id").map(str::to_owned);
            let link = match (&notice.url, notice.type_ == "clicked") {
                (Some(url), true) if !url.is_empty() => Some(link_names(db, place, template_id.as_deref(), url).await?),
                _ => None,
            };
            let mut data = json!({
                "emailId": email_id,
                "contactId": email.get("contact_id"),
                "messageId": email.get("message_id"),
                "templateId": template_id,
                "to": email.get("to_addresses"),
                "at": at_iso,
                "human": true,
            });
            if let Some(url) = notice.url.as_deref().filter(|u| !u.is_empty()) {
                data["url"] = json!(hide_secrets(url));
            }
            if let Some(link) = link {
                data["link"] = json!(link);
            }
            if type_ == "email.delivered" {
                data["by"] = by;
            }
            event(ctx, type_, data);
        }
        _ => event(
            ctx,
            "email-events.recorded",
            json!({
                "eventId": notice.id,
                "emailId": email_id,
                "type": notice.type_,
                "automated": automated,
                "contactId": if copies_only { Value::Null } else { email.get("contact_id").cloned().unwrap_or(Value::Null) },
                "messageId": email.get("message_id"),
                "test": email.get("test"),
                "bounce": notice.bounce,
                "by": by,
            }),
        ),
    }
    Ok(out)
}

fn is_uuid(text: &str) -> bool {
    z::uuid().parse(&json!(text)).is_ok()
}

async fn apply_sent(ctx: &Ctx, db: &Db, place: &Place, notice: &Notice) -> Result<Value, Error> {
    let mut out = out_of(&notice.id, "sent");
    let reference = notice.ref_.as_deref().filter(|r| is_uuid(r));
    let (Some(provider_id), Some(reference)) = (&notice.provider_id, reference) else {
        return Err(invalid("payload", "The send notice names no email.").into());
    };
    let email = one(db, "SELECT * FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![place.sub_account_id.as_str(), place.account_id.as_str(), reference])
        .await?
        .ok_or_else(not_found)?
        .to_json();
    let email_id = s(&email, "id").to_owned();
    out["emailId"] = json!(email_id);
    out["messageId"] = email.get("message_id").cloned().unwrap_or(Value::Null);
    if !email.get("provider_id").is_none_or(Value::is_null) {
        ctx.activity.keep();
        return Ok(out);
    }
    db.query(
        "UPDATE email_messages SET provider_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), email_id.as_str(), provider_id.as_str()],
    )
    .await?;
    if let Some(after) = load_row(db, place, &EMAIL, &email_id, false).await? {
        log_change_json(ctx, &EMAIL, Some(&email), &after.to_json());
    }
    event(ctx, "email-events.recorded", json!({ "eventId": notice.id, "emailId": email_id, "type": "sent", "automated": false }));
    out["applied"] = json!(true);
    Ok(out)
}

async fn link_names(db: &Db, place: &Place, template_id: Option<&str>, url: &str) -> Result<Vec<String>, Error> {
    let mut names = vec![url.to_owned()];
    let Some(template_id) = template_id else { return Ok(names) };
    let template = one(db, "SELECT document FROM email_templates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), template_id]).await?;
    fn visit(node: &Value, url: &str, names: &mut Vec<String>) {
        match node {
            Value::Array(items) => items.iter().for_each(|n| visit(n, url, names)),
            Value::Object(map) => {
                if let Some(props) = map.get("props").and_then(Value::as_object) {
                    if props.get("href").and_then(Value::as_str) == Some(url) {
                        for key in ["label", "text", "name"] {
                            if let Some(Value::String(name)) = props.get(key) {
                                names.push(name.clone());
                            }
                        }
                    }
                }
                for value in map.values() {
                    if value.is_object() || value.is_array() {
                        visit(value, url, names);
                    }
                }
            }
            _ => {}
        }
    }
    let document = template.map(|t| t.value("document")).filter(|d| !d.is_null()).unwrap_or(json!([]));
    visit(&document, url, &mut names);
    let mut unique: Vec<String> = Vec::new();
    for n in names {
        if !unique.contains(&n) {
            unique.push(n);
        }
    }
    Ok(unique)
}

async fn forwarded_to(db: &Db, place: &Place, address: &str) -> Result<Option<String>, Error> {
    let Some((local, reply_domain)) = address.rsplit_once('@') else { return Ok(None) };
    let found = one(
        db,
        "SELECT s.address FROM email_senders s JOIN email_domains d ON d.sub_account_id = s.sub_account_id AND d.account_id = s.account_id AND d.id = s.domain_id
          WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.deleted_at IS NULL AND d.deleted_at IS NULL AND d.status <> 'pending'
            AND lower(d.reply_domain) = lower($3) AND split_part(s.address, '@', 1) = lower($4)
          ORDER BY s.created_at, s.id LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), reply_domain, local],
    )
    .await?;
    Ok(found.and_then(|row| row.str("address")))
}

async fn sent_for(ctx: &Ctx, business: &BusinessAddresses, domains: &[Row], mail: &InboundMail) -> Result<Option<(String, Option<String>)>, Error> {
    let Some(person) = mail.reply_to.clone().filter(|_| sender_proven(mail.authentication.as_ref())) else { return Ok(None) };
    let domain = |address: &str| address.rsplit_once('@').map(|(_, domain)| domain.to_owned());
    let (sender, theirs) = (domain(&mail.from), domain(&person.0));
    let ours = theirs.as_deref() == Some(&*email().zones().neutral_reply_domain) || domains.iter().any(|d| d.str("domain") == theirs || d.str("reply_domain") == theirs);
    if ours || business.holds(&person.0) || users_own(ctx, &person.0).await? {
        return Ok(None);
    }
    let own = domains.iter().any(|d| d.str("domain") == sender && d.str("status").as_deref() == Some("verified")) || users_own(ctx, &mail.from).await?;
    Ok(own.then_some(person))
}

async fn users_own(ctx: &Ctx, address: &str) -> Result<bool, Error> {
    match call_tool(ctx, "users.addresses.held", json!({ "address": address }), None).await? {
        CallResult::Ok { data, .. } => Ok(data["held"] == true),
        CallResult::Err(error) => Err(pass_up(error)),
    }
}

async fn apply_received(ctx: &Ctx, db: &Db, place: &Place, notice: &Notice, mail: &InboundMail, raw: &str) -> Result<Value, Error> {
    let mut out = out_of(&notice.id, "received");
    let domains = rows(db, "SELECT domain, reply_domain, status FROM email_domains WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND status <> 'pending'", params![place.sub_account_id.as_str(), place.account_id.as_str()]).await?;
    let own: Vec<String> = domains.iter().filter_map(|d| d.str("reply_domain")).collect();
    let neutral_reply = email().zones().neutral_reply_domain;
    let mut to: Option<String> = None;
    let mut answers: Option<Value> = None;
    for address in &mail.to {
        let domain = &address[address.rfind('@').map_or(0, |i| i + 1)..];
        let ours = own.iter().any(|o| o == domain);
        if !ours && domain != neutral_reply {
            continue;
        }
        let found = match tracked_email_id(address) {
            None => None,
            Some(tracked) => one(db, "SELECT * FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), tracked.as_str()]).await?.map(|r| r.to_json()),
        };
        if !ours && found.is_none() {
            continue;
        }
        to = Some(address.clone());
        answers = found;
        break;
    }
    let Some(mut to) = to.filter(|t| !t.is_empty()) else { return Err(not_found().into()) };
    let forwarded = match answers {
        Some(_) => None,
        None => forwarded_to(db, place, &to).await?,
    };
    if let Some(public) = &forwarded {
        to = public.clone();
    }
    if mail.spam {
        event(ctx, "email-events.dropped", json!({ "eventId": notice.id, "reason": "spam" }));
        return Ok(out);
    }
    let business = BusinessAddresses::of(db, place).await?;
    let from_team = business.holds(&mail.from);
    if (from_team && mail.automated) || sent_by_us(db, place, mail.message_id.as_deref()).await? {
        event(ctx, "email-events.dropped", json!({ "eventId": notice.id, "reason": "own-mail" }));
        return Ok(out);
    }
    if let Some(store) = email().raw_store() {
        if store.put(&format!("inbound/{}/{}", place.sub_account_id, notice.id), raw, Some("application/json")).await.is_err() {
            let code = if mail.stored_attachments.is_some() { ErrorCode::Internal } else { ErrorCode::QuotaExceeded };
            return Err(ToolError { retry_after_seconds: Some(30), ..ToolError::new(code, "The mail could not be kept safely yet, so it was not accepted: send it again shortly.") }.into());
        }
    }
    out["emailId"] = answers.as_ref().map_or(Value::Null, |a| a.get("id").cloned().unwrap_or(Value::Null));
    let mut clean: Vec<Value> = mail.attachments.iter().filter(|a| !a.infected).map(|a| json!({ "fileName": a.file_name, "contentType": a.content_type, "contentBase64": a.content_base64 })).collect();
    let shown: Vec<Value> = mail
        .attachments
        .iter()
        .map(|a| {
            let mut x = json!({ "fileName": a.file_name, "contentType": a.content_type, "contentBase64": a.content_base64 });
            if a.infected {
                x["blocked"] = json!(true);
            }
            x
        })
        .collect();
    let person = if answers.is_none() { sent_for(ctx, &business, &domains, mail).await? } else { None };
    let (from, name) = person.as_ref().map_or((&mail.from, &mail.from_name), |(address, name)| (address, name));
    let mut ask = Map::new();
    ask.insert("channel".into(), json!("email"));
    ask.insert("from".into(), json!(from));
    if let Some(name) = name {
        ask.insert("name".into(), json!(name));
    }
    ask.insert("to".into(), match &forwarded {
        Some(public) => json!(std::iter::once(public.clone()).chain(mail.to.iter().filter(|a| a.as_str() != public.as_str()).cloned()).collect::<Vec<_>>()),
        None => json!(mail.to),
    });
    if !mail.cc.is_empty() {
        ask.insert("cc".into(), json!(mail.cc));
    }
    ask.insert("subject".into(), json!(mail.subject));
    if let Some(html) = &mail.html {
        ask.insert("html".into(), json!(html));
    }
    ask.insert("body".into(), json!(mail.text));
    ask.insert("externalId".into(), json!(notice.id));
    if let Some(message_id) = answers.as_ref().and_then(|a| opt(a, "message_id")).filter(|m| !m.is_empty()) {
        ask.insert("inReplyToMessageId".into(), json!(message_id));
    }
    if let Some(reference) = &mail.stored_attachments {
        ask.insert("storedAttachments".into(), json!(reference));
    }
    if !shown.is_empty() {
        ask.insert("attachments".into(), json!(shown));
    }
    if person.is_some() {
        ask.insert("sentFrom".into(), json!(mail.from));
    } else if let Some(authentication) = &mail.authentication {
        ask.insert("authentication".into(), serde_json::to_value(authentication).unwrap_or(Value::Null));
    }
    if mail.automated {
        ask.insert("automated".into(), json!(true));
    }
    if from_team && person.is_none() {
        ask.insert("fromTeam".into(), json!(true));
    }
    match call_tool(ctx, "conversations.inbound.add", Value::Object(ask), None).await? {
        CallResult::Ok { data, .. } => {
            out["messageId"] = data.get("id").cloned().unwrap_or(Value::Null);
            if mail.stored_attachments.is_some() {
                for file in data["attachments"].as_array().into_iter().flatten().filter(|f| f["blocked"] == false) {
                    clean.push(json!({"fileId":file["fileId"], "fileName":file["fileName"], "contentType":file["contentType"]}));
                }
            }
        }
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool || error.code == ErrorCode::NotFound => {}
        CallResult::Err(error) => return Err(pass_up(error)),
    }
    out["applied"] = json!(true);
    let copy = one(db, "SELECT forward_copy_to FROM email_reply_settings WHERE sub_account_id = $1 AND account_id = $2", params![place.sub_account_id.as_str(), place.account_id.as_str()]).await?;
    if let Some(forward) = copy.and_then(|c| c.str("forward_copy_to")).filter(|f| !f.is_empty() && forwarded.is_none()) {
        let mut headers = Map::new();
        headers.insert(AUTO_GENERATED.0.into(), json!(AUTO_GENERATED.1));
        insert_email(
            ctx,
            db,
            place,
            NewEmail {
                to: vec![forward],
                from: email().neutral_from().await?,
                from_name: Some(from.clone()),
                subject: format!("Fwd: {}", mail.subject),
                html: mail.html.clone(),
                text: Some(format!("From {from} to {to}:\n\n{}", mail.text)),
                attachments: clean,
                headers,
                purpose: "informational:reply-copy".into(),
                status: "queued".into(),
                reply_to: Some(from.clone()),
                via: "ours".into(),
                ..NewEmail::default()
            },
        )
        .await?;
    }
    if !mail.automated {
        event(ctx, "email.received", json!({ "to": to, "from": from, "subject": mail.subject, "text": mail.text, "emailId": out["emailId"], "messageId": out["messageId"] }));
    }
    Ok(out)
}

pub const RECEIVED_PACE: (&str, u32, u32) = ("received", 30, 1);

pub(crate) fn html_text_of() -> impl Fn(&str) -> String {
    |html: &str| email().platform().ok().and_then(|p| html_text(&p.seams, html).ok()).unwrap_or_default()
}

fn no_text(_: &str) -> String {
    String::new()
}

async fn receive(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let deps = email();
    let payload = s(&input, "payload");
    if let Some(mailboxes) = deps.mailboxes() {
        if mailboxes.name().await.as_deref() == Some(s(&input, "provider")) {
            let changed = parse_mailbox_notice(payload).ok_or_else(|| invalid("payload", "The mailbox notice could not be read."))?;
            let synced = sync_mailbox(&ctx, db, &place, s(&input, "connection")).await?;
            return Ok(json!({ "eventId": changed, "type": "received", "applied": synced.applied, "emailId": null, "messageId": synced.message_id, "suppression": null, "healthPaused": false }));
        }
    }
    let text_of = html_text_of();
    let mut notice = parse_notice(payload, &text_of).ok_or_else(|| invalid("payload", "The notification could not be read."))?;
    notice.url = notice.url.as_deref().map(without_campaign);
    match notice.type_ {
        "sent" => apply_sent(&ctx, db, &place, &notice).await,
        "received" => {
            let mail = notice.mail.clone().ok_or_else(|| invalid("payload", "The received mail names no sender or recipient."))?;
            apply_received(&ctx, db, &place, &notice, &mail, payload).await
        }
        _ => apply_report(&ctx, db, &place, &notice).await,
    }
}

async fn accepts(provider: &str) -> Result<bool, Error> {
    let deps = email();
    if let Some(sending) = deps.sending() {
        if sending.name().await? == provider {
            return Ok(true);
        }
    }
    Ok(match deps.mailboxes() {
        Some(mailboxes) => mailboxes.name().await.as_deref() == Some(provider),
        None => false,
    })
}

pub fn events_tool() -> Tool {
    let ingress = hmac_ingress_async(HmacIngressOptions {
        find: Arc::new(|provider: String, reference: String| Box::pin(async move { email().find_connection(&provider, &reference).await })),
        connection: Arc::new(|input, _| Some((s(input, "provider").to_owned(), s(input, "connection").to_owned()))),
        accepts: Arc::new(|_| true),
        signed: Arc::new(|input, _| opt(input, "payload").map(str::to_owned)),
        signature: Arc::new(|input, request| opt(input, "signature").map(str::to_owned).or_else(|| request.headers.get("x-signature").cloned())),
        event_id: Arc::new(|signed, _| {
            let Some(notice) = parse_notice(signed, &no_text) else { return parse_mailbox_notice(signed) };
            if let Some(reference) = notice.mail.and_then(|mail| mail.stored_attachments) {
                staged_files(&reference)?;
            }
            Some(notice.id)
        }),
        algorithm: Default::default(),
        encoding: Default::default(),
        timestamp: None,
        now: None,
        replayed: Some(Arc::new(|mut saved: Value| {
            if let Some(map) = saved.as_object_mut() {
                map.insert("applied".into(), json!(false));
            }
            saved
        })),
        quota: Some(Arc::new(|_, signed| {
            (parse_notice(signed, &no_text).map(|n| n.type_) == Some("received")).then(|| IngressQuota { key: RECEIVED_PACE.0.into(), calls: RECEIVED_PACE.1, seconds: RECEIVED_PACE.2, at_once: None })
        })),
        after_region_loss: None,
    }, Arc::new(|provider| Box::pin(async move { accepts(&provider).await })));
    record_tool(Tool {
        name: "email.events.receive",
        title: "Receive a provider notification",
        description: "Takes our sending provider's signed notifications: delivery reports on emails we sent (delivered, deferred, bounced, complained, opened, clicked) and mail arriving at a reply domain; and the mail-sync service's notice that a connected mailbox has changes, whose new inbox and sent mail with Contacts it then adds to their conversations. Trusted only through its signature, with the secret of the provider connection it names; each event applies once.",
        input: z::object([
            ("provider", z::string().min(1)),
            ("connection", z::string().min(1)),
            ("payload", z::string().min(2)),
            ("signature", z::string().min(1).optional()),
        ]),
        output: z::object([
            ("eventId", z::string()),
            ("type", z::enumeration(&TYPES)),
            ("applied", z::boolean()),
            ("emailId", z::uuid().nullable()),
            ("messageId", z::uuid().nullable()),
            ("suppression", suppression().nullable()),
            ("healthPaused", z::boolean()),
        ]),
        tables: vec!["email_messages", "email_events", "email_suppressions", "email_domains", "email_mailboxes", "email_mailbox_mail"],
        action_class: ActionClass::Irreversible,
        principals: vec![PrincipalKind::Provider],
        permission: Permission { module: "email", action: RoleAction::Create },
        ingress: Some(ingress),
        examples: vec![json!({ "provider": "ses", "connection": "ses:example", "payload": "{\"id\":\"evt_1\",\"type\":\"delivered\",\"providerId\":\"email_1\"}", "signature": "00" })],
        handler: handler(receive),
        ..Tool::default()
    })
}

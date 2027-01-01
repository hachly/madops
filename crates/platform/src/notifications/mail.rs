// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::runtime::Platform;
use madops_base::seams::declared::brands::brands;
use madops_base::seams::declared::platform::{OutgoingEmail, require_platform_mail};
use madops_base::shared::domain_name::{UNSET_NEUTRAL_DOMAIN, routable};
use madops_base::shared::email_layout::EmailBrand;
use madops_base::shared::system_emails::{SYSTEM_EMAIL_LINK, SystemEmailKind, SystemEmailOptions, SystemEmailText, render_system_email, system_email_fields_in};
use regex::Regex;
use serde_json::{Value, json};

use super::emails::worded_sign_in_email;
use crate::util::js_trim;

pub const WORKER_SOURCE: &str = "platform.notifications (worker)";

pub fn report(platform: &Platform, problem: &str) {
    #[cfg(feature = "harness")]
    if madops_base::harness::bridge(&platform.seams).is_some() {
        madops_base::front::harness::unexpected(problem, WORKER_SOURCE);
        return;
    }
    let _ = platform;
    madops_base::front::log::report_error("platform.worker", problem);
}

pub struct MailSender {
    pub name: String,
    pub address: String,
    pub logo_url: Option<String>,
    pub colour: Option<String>,
}

fn email_zone(platform: &Platform) -> Option<String> {
    let zone = js_trim(platform.env("MADOS_EMAIL_ZONE")?).to_lowercase();
    let zone = zone.strip_suffix('.').map(str::to_owned).unwrap_or(zone);
    (!zone.is_empty()).then(|| format!("send.{zone}"))
}

pub async fn fallback_domain(platform: &Platform) -> Option<String> {
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        let given = madops_base::seams::networks::bridge::call(bridge.as_ref(), "fakes/platform/fallbackDomain", vec![]).await.ok()?;
        return given.as_str().map(str::to_owned);
    }
    email_zone(platform).or_else(|| platform.settings().ok().and_then(|s| s.neutral_domain.clone()))
}

async fn sender(platform: &Platform, account_id: &str, sub_account_id: Option<&str>, brand_id: Option<&str>) -> Result<Option<MailSender>, Error> {
    let Some(brands) = brands(&platform.seams) else { return Ok(None) };
    let Some(found) = brands.sender(account_id, sub_account_id, brand_id, true).await? else { return Ok(None) };
    let mut found = MailSender { name: found.name, address: found.address, logo_url: found.logo_url.flatten(), colour: found.colour };
    let (Some(zone), Some(neutral)) = (email_zone(platform), platform.settings().ok().and_then(|s| s.neutral_domain.clone())) else { return Ok(Some(found)) };
    let domain = found.address[found.address.rfind('@').map_or(0, |at| at + 1)..].to_owned();
    if domain == neutral || domain.ends_with(&format!(".{neutral}")) {
        found.address = format!("no-reply@{zone}");
    }
    Ok(Some(found))
}

pub async fn brand_name(db: &Db, account_id: &str, sub_account_id: Option<&str>, brand_id: Option<&str>) -> Result<String, Error> {
    let found = match (brand_id, sub_account_id) {
        (Some(brand_id), _) => db.query("SELECT name FROM brands WHERE account_id = $1 AND id = $2", &[Param::from(account_id), Param::from(brand_id)]).await?,
        (None, None) => db.query("SELECT name FROM brands WHERE account_id = $1 ORDER BY is_default DESC, created_at LIMIT 1", &[Param::from(account_id)]).await?,
        (None, Some(sub)) => db.query("SELECT b.name FROM sub_accounts s JOIN brands b ON b.account_id = s.account_id AND b.id = s.brand_id WHERE s.id = $1", &[Param::from(sub)]).await?,
    };
    Ok(found.first().map(|r| r.string("name")).unwrap_or_default())
}

pub struct FromOf {
    pub from: String,
    pub brand: String,
    pub look: EmailBrand,
}

static NEEDS_QUOTES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[",<>@;:]"#).expect("name pattern"));

pub async fn from_of(platform: &Platform, db: &Db, account_id: &str, sub_account_id: Option<&str>, brand_id: Option<&str>) -> Result<FromOf, Error> {
    let brand = brand_name(db, account_id, sub_account_id, brand_id).await?;
    let found = sender(platform, account_id, sub_account_id, brand_id).await?;
    let name = found.as_ref().map_or_else(|| brand.clone(), |f| f.name.clone());
    let address = match &found {
        Some(f) => f.address.clone(),
        None => format!("no-reply@{}", fallback_domain(platform).await.unwrap_or_else(|| UNSET_NEUTRAL_DOMAIN.to_owned())),
    };
    let look = EmailBrand {
        name: if brand.is_empty() { name.clone() } else { brand.clone() },
        logo_url: found.as_ref().and_then(|f| f.logo_url.clone()),
        colour: found.as_ref().and_then(|f| f.colour.clone()),
    };
    let shown = if NEEDS_QUOTES.is_match(&name) { madops_base::json::stringify(&json!(name)) } else { name };
    Ok(FromOf { from: format!("{shown} <{address}>"), brand, look })
}

static ANGLED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<([^<>]*)>\s*$").expect("address pattern"));
static LINK_HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)https?://([^/\s"'<>?#:]+)"#).expect("link pattern"));
static BREAKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\r\n]+").expect("break pattern"));

pub fn unsendable(email: &OutgoingEmail) -> Option<String> {
    let from = ANGLED.captures(&email.from).and_then(|c| c.get(1)).map_or(email.from.as_str(), |m| m.as_str());
    let domain = &from[from.rfind('@').map_or(0, |at| at + 1)..];
    if !routable(domain) {
        return Some(format!("it would come from {domain}, a domain no one can hold: set the neutral domain (MADOS_NEUTRAL_DOMAIN)"));
    }
    let both = format!("{} {}", email.text, email.html);
    for found in LINK_HOST.captures_iter(&both) {
        if let Some(host) = found.get(1).map(|m| m.as_str())
            && !routable(host)
        {
            return Some(format!("a link in it points at {host}, a host no one can hold: set the neutral domain (MADOS_NEUTRAL_DOMAIN)"));
        }
    }
    None
}

#[cfg(feature = "harness")]
const PASSING_FAILURES: [&str; 6] = ["throttled", "Throttling", "unavailable", "temporarily_unavailable", "ServiceUnavailable", "timeout"];

pub async fn send_mail(platform: &Platform, email: &OutgoingEmail) -> Result<Value, Error> {
    if let Some(why) = unsendable(email) {
        return Err(ToolError::new(ErrorCode::InvalidInput, format!("Not sent: {why}.")).into());
    }
    let email = OutgoingEmail { subject: BREAKS.replace_all(&email.subject, " ").into_owned(), ..email.clone() };
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        return madops_base::seams::networks::bridge::call(bridge.as_ref(), "fakes/platform/sendEmail", vec![json!(email)]).await.map_err(|thrown| {
            let passing = thrown.fields.get("code").and_then(Value::as_str).is_none_or(|code| PASSING_FAILURES.contains(&code));
            if passing { Error::other(thrown.message) } else { ToolError::new(ErrorCode::InvalidInput, thrown.message).into() }
        });
    }
    let sent = require_platform_mail(&platform.seams)?.send(&email).await?;
    Ok(serde_json::to_value(sent).unwrap_or(Value::Null))
}

pub fn unconfirmed_to(answer: &Value, to: &str) -> bool {
    let to = js_trim(to).to_lowercase();
    matches!(answer.get("unconfirmed"), Some(Value::Array(listed)) if listed.iter().any(|a| a.as_str().is_some_and(|a| js_trim(a).to_lowercase() == to)))
}

pub struct WordedAt<'a> {
    pub account_id: &'a str,
    pub brand_id: &'a str,
    pub look: &'a EmailBrand,
    pub language: &'static str,
}

pub async fn worded(platform: &Platform, at: WordedAt<'_>, kind: SystemEmailKind, values: &HashMap<String, String>, fallback: OutgoingEmail) -> OutgoingEmail {
    let Some(brands) = brands(&platform.seams) else { return fallback };
    let own = match brands.system_emails(at.account_id, at.brand_id).await {
        Ok(all) => all.get(kind).cloned(),
        Err(error) => {
            report(platform, &error.to_string());
            return fallback;
        }
    };
    let Some(own) = own else { return fallback };
    let own_subject = own.subject.filter(|subject| !system_email_fields_in(subject).iter().any(|f| f == SYSTEM_EMAIL_LINK));
    let subject = match own_subject {
        None => String::new(),
        Some(subject) => render_system_email(&SystemEmailText { subject, body: String::new() }, values, &SystemEmailOptions::default()).subject,
    };
    let mut next = OutgoingEmail { subject: if subject.is_empty() { fallback.subject.clone() } else { subject }, ..fallback.clone() };
    if let Some(body) = own.body {
        let link = values.get(SYSTEM_EMAIL_LINK).cloned().unwrap_or_default();
        let laid = worded_sign_in_email(at.look, at.language, kind, &next.subject, &body, values);
        if laid.text.contains(&link) {
            next = OutgoingEmail { text: laid.text, html: laid.html, ..next };
        }
    }
    if unsendable(&next).is_none() { next } else { fallback }
}

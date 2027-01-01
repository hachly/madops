// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::seams::declared::email::BrandMail;
use madops_base::seams::edge::{Dns, DnsRecord};
use madops_base::shared::{js, spf};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::providers::{EmailZones, email};
use madops_base::json::text_of as field;

fn kind_name(kind: &str) -> &'static str {
    match kind {
        "spf" => "SPF",
        "dkim" => "DKIM",
        "dmarc" => "DMARC",
        _ => "MX",
    }
}

pub fn reply_domain_of(domain: &str) -> String {
    format!("reply.{domain}")
}

pub fn records_for(zones: &EmailZones, domain_id: &str, domain: &str) -> Value {
    let digest = Sha256::digest(domain_id.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let key = &hex[..16];
    let record = |kind: &str, host: String, type_: &str, value: String| json!({ "kind": kind, "host": host, "type": type_, "value": value, "status": "pending", "problem": null });
    let inbound = zones.inbound_host.clone().unwrap_or_else(|| format!("inbound.{}", zones.zone));
    json!([
        record("spf", domain.to_owned(), "TXT", format!("v=spf1 include:{} ~all", zones.spf_include)),
        record("dkim", format!("ps1._domainkey.{domain}"), "CNAME", format!("ps1.{key}.dkim.{}", zones.zone)),
        record("dkim", format!("ps2._domainkey.{domain}"), "CNAME", format!("ps2.{key}.dkim.{}", zones.zone)),
        record("dmarc", format!("_dmarc.{domain}"), "TXT", format!("v=DMARC1; p=none; rua=mailto:dmarc@{}", zones.zone)),
        record("mx", reply_domain_of(domain), "MX", format!("10 {inbound}")),
    ])
}

static QUOTES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^"|"$"#).expect("a fixed pattern"));
static DOT_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.$").expect("a fixed pattern"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("a fixed pattern"));

fn tidy(value: &str) -> String {
    let unquoted = QUOTES.replace_all(js::trim(value), "");
    let undotted = DOT_END.replace(&unquoted, "");
    js::to_lower(&SPACES.replace_all(&undotted, " "))
}

fn fits(record: &Value, found: &str) -> bool {
    let value = tidy(found);
    let wanted = tidy(field(record, "value"));
    match field(record, "kind") {
        "spf" => {
            let second = wanted.split(' ').nth(1).unwrap_or("");
            value.starts_with("v=spf1") && value.split(' ').any(|part| part == second)
        }
        "dmarc" => value.starts_with("v=dmarc1"),
        "mx" => value.split(' ').last() == wanted.split(' ').last(),
        _ => value == wanted,
    }
}

fn with_status(record: &Value, status: &str, problem: Option<String>) -> Value {
    let mut out = record.clone();
    if let Value::Object(map) = &mut out {
        map.insert("status".into(), json!(status));
        map.insert("problem".into(), problem.map_or(Value::Null, Value::String));
        map.remove("publish");
    }
    out
}

fn our_include(record: &Value) -> String {
    tidy(field(record, "value")).split(' ').nth(1).unwrap_or("").trim_start_matches("include:").to_owned()
}

fn spf_merge(record: &Value, found: &[String]) -> Option<(String, String)> {
    let existing = spf::existing(found)?;
    let include = our_include(record);
    if include.is_empty() || spf::includes(&existing, &include) {
        return None;
    }
    let merged = spf::with_include(&existing, &include);
    let host = field(record, "host");
    Some((
        merged.clone(),
        format!("{host} already has an SPF record ({existing}). Edit that record to {merged}: a second SPF record would stop all of the domain's email."),
    ))
}

fn with_publish(mut record: Value, publish: &str) -> Value {
    if let Value::Object(map) = &mut record {
        map.insert("publish".into(), json!(publish));
    }
    record
}

async fn look_up(dns: &dyn Dns, type_: &str, host: &str) -> Result<Vec<String>, Error> {
    match type_ {
        "MX" => dns.resolve_mx(host).await,
        "CNAME" => dns.resolve(DnsRecord::Cname, host).await,
        _ => dns.resolve(DnsRecord::Txt, host).await,
    }
}

pub async fn advise_spf(dns: &dyn Dns, records: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for record in records {
        let found = match field(record, "kind") {
            "spf" => look_up(dns, "TXT", field(record, "host")).await.unwrap_or_default(),
            _ => Vec::new(),
        };
        out.push(match spf_merge(record, &found) {
            Some((merged, note)) => with_publish(with_status(record, field(record, "status"), Some(note)), &merged),
            None => record.clone(),
        });
    }
    out
}

pub async fn check_records(dns: &dyn Dns, records: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for record in records {
        let kind = field(record, "kind");
        let type_ = field(record, "type");
        let host = field(record, "host");
        let value = field(record, "value");
        let Ok(found) = look_up(dns, type_, host).await else {
            out.push(record.clone());
            continue;
        };
        let mut relevant: Vec<String> = match kind {
            "spf" => found.into_iter().filter(|v| tidy(v).starts_with("v=spf1")).collect(),
            "dmarc" => found.into_iter().filter(|v| tidy(v).starts_with("v=dmarc1")).collect(),
            _ => found,
        };
        relevant.sort();
        let name = format!("{} record ({type_} at {host})", kind_name(kind));
        let tail = tidy(value).split(".dkim.").nth(1).unwrap_or("").to_owned();
        let stale = kind == "dkim" && !relevant.is_empty() && relevant.iter().all(|v| tidy(v).ends_with(&format!(".dkim.{tail}")));
        if relevant.iter().any(|v| fits(record, v)) {
            out.push(with_status(record, "verified", None));
        } else if stale {
            out.push(with_status(
                record,
                "missing",
                Some(format!("The {name} is missing: the record there points at an old key ({}). Publish {type_} {host} with the value {value}.", relevant.join(", "))),
            ));
        } else if relevant.is_empty() {
            out.push(with_status(record, "missing", Some(format!("The {name} is missing. Publish {type_} {host} with the value {value}."))));
        } else if let Some((merged, note)) = (kind == "spf").then(|| spf_merge(record, &relevant)).flatten() {
            out.push(with_publish(with_status(record, "wrong", Some(format!("The {name} does not include ours yet. {note}"))), &merged));
        } else {
            out.push(with_status(record, "wrong", Some(format!("The {name} is wrong: it holds {}. Publish {value} instead.", relevant.join(", ")))));
        }
    }
    out
}

pub fn reason_of(records: &[Value]) -> Option<String> {
    let bad: Vec<&Value> = records.iter().filter(|r| field(r, "status") != "verified").collect();
    let first = bad.first()?;
    if bad.iter().all(|r| field(r, "status") == "pending") {
        return Some("The DNS records have not been checked yet: publish them and run the check.".to_owned());
    }
    let kinds = failing_kinds(records);
    let problem = first.get("problem").and_then(Value::as_str).unwrap_or("");
    let text = format!("Sending is stopped until the {} record{} fixed. {problem}", kinds.join(", "), if bad.len() > 1 { "s are" } else { " is" });
    Some(js::trim(&text).to_owned())
}

pub fn failing_kinds(records: &[Value]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for record in records.iter().filter(|r| field(r, "status") != "verified") {
        let name = kind_name(field(record, "kind")).to_owned();
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

pub struct OwnBrandMail;

#[async_trait]
impl BrandMail for OwnBrandMail {
    async fn records(&self, domain_id: &str, domain: &str) -> Result<Vec<Value>, Error> {
        let deps = email();
        let wanted: Vec<Value> = records_for(&deps.zones(), domain_id, domain).as_array().into_iter().flatten().filter(|r| field(r, "kind") != "mx").cloned().collect();
        Ok(check_records(deps.dns()?.as_ref(), &wanted).await)
    }

    async fn confirm(&self, domain: &str, account_id: &str) -> Result<Value, Error> {
        email().confirm_domain(domain, account_id, None).await
    }
}

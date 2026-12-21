// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::record::{ACCOUNT_PLAN_LIMIT, EXAMPLE_ID, db_of, invalid, not_found, one, require_account_plan_feature, rows};
use madops_base::seams::edge::{Dns, DnsRecord, system_dns};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, cancel_events, due_event, schedule_event, take_due};
use madops_base::shared::domain_name::is_domain_name;
use madops_base::shared::{js, spf};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, handler};
use madops_base::url::Url;
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::deps::{BrandHosts, edge, hosts, platform_of};
use crate::domain_store::{DomainRow, DomainState, drop_domain, hold_domain, live_domain, log_domain, read_domain, taken, write_domain};
use crate::shapes::{brand, brand_domain, brand_tool, defaults, domain_purpose, host, host_text, id};
use crate::store::{BRANDS_BY_ACCOUNT, BrandState, brand_out, load_brand, require_account_scope, require_link_domain, unchanged_brand, verification_name};
use crate::tools::brands::{change_brand, text};

const TEST_LINK_TOOL: &str = "links.create";
pub const EMAIL_CHECK_TOOL: &str = "brands.email-domain.daily-check";
pub const RECHECK_TOOL: &str = "brands.domains.recheck";
const RECHECK_BATCH: i64 = 20;
const DAY: i64 = 86_400_000;

fn check_key(brand_id: &str) -> String {
    format!("brand-email-check:{brand_id}")
}

fn attention_key(brand_id: &str) -> String {
    format!("brand-email:{brand_id}")
}

fn manage() -> Permission {
    Permission { module: "brands", action: RoleAction::ManageSettings }
}

fn host_of(text: &str) -> Option<String> {
    let lowered = js::to_lower(js::trim(text));
    let host = lowered.strip_suffix('.').unwrap_or(&lowered).to_owned();
    is_domain_name(&host).then_some(host)
}

async fn find_domain(db: &Db, brand_id: &str, host: &str) -> Result<DomainRow, Error> {
    match live_domain(db, &js::to_lower(js::trim(host))).await? {
        Some(found) if found.brand_id == brand_id => Ok(found),
        _ => Err(not_found().into()),
    }
}

fn dns(ctx: &Ctx) -> Result<Arc<dyn Dns>, Error> {
    system_dns(&ctx.services.seams())
}

async fn proven(dns: &dyn Dns, host: &str, token: &str) -> bool {
    dns.resolve(DnsRecord::Txt, &verification_name(host)).await.iter().any(|value| js::trim(value) == token)
}

fn tagged(text: &str, tag: &str) -> bool {
    let bytes = text.as_bytes();
    let n = tag.len();
    bytes.len() >= n && bytes[..n].eq_ignore_ascii_case(tag.as_bytes()) && !bytes.get(n).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

struct SendingCheck {
    check: &'static str,
    passed: bool,
    fix: Option<String>,
    record: Option<(&'static str, String, Option<String>)>,
}

impl SendingCheck {
    fn to_value(&self) -> Value {
        json!({
            "check": self.check,
            "passed": self.passed,
            "fix": self.fix,
            "record": self.record.as_ref().map(|(kind, name, value)| json!({ "type": kind, "name": name, "value": value })),
        })
    }
}

async fn sending_checks(dns: &dyn Dns, hosts: &BrandHosts, domain: &str) -> Vec<SendingCheck> {
    let spf_include = format!("_spf.{}", hosts.neutral_domain);
    let return_path = format!("bounces.{}", hosts.neutral_domain);
    let txt = dns.resolve(DnsRecord::Txt, domain).await;
    let existing_spf = spf::existing(&txt);
    let spf = existing_spf.as_deref().is_some_and(|record| spf::includes(record, &spf_include));
    let dkim = dns.resolve(DnsRecord::Txt, &format!("brand._domainkey.{domain}")).await.iter().any(|t| tagged(t, "v=DKIM1"));
    let dmarc = dns.resolve(DnsRecord::Txt, &format!("_dmarc.{domain}")).await.iter().any(|t| tagged(t, "v=DMARC1"));
    let bounce = dns.resolve(DnsRecord::Cname, &format!("bounces.{domain}")).await.iter().any(|t| js::to_lower(t.strip_suffix('.').unwrap_or(t)) == return_path);
    let spf_value = existing_spf.as_deref().map_or_else(|| format!("v=spf1 include:{spf_include} ~all"), |record| spf::with_include(record, &spf_include));
    let dmarc_value = "v=DMARC1; p=none".to_owned();
    vec![
        SendingCheck {
            check: "SPF",
            passed: spf,
            fix: (!spf).then(|| match &existing_spf {
                Some(record) => format!("{domain} already has an SPF record ({record}). Edit that record to \"{spf_value}\": a second SPF record would stop all of the domain's email."),
                None => format!("Add a TXT record at {domain}: \"{spf_value}\"."),
            }),
            record: (!spf).then(|| ("TXT", domain.to_owned(), Some(spf_value.clone()))),
        },
        SendingCheck {
            check: "DKIM",
            passed: dkim,
            fix: (!dkim).then(|| format!("Add the TXT record brand._domainkey.{domain} with the DKIM key shown in Settings.")),
            record: (!dkim).then(|| ("TXT", format!("brand._domainkey.{domain}"), None)),
        },
        SendingCheck {
            check: "DMARC",
            passed: dmarc,
            fix: (!dmarc).then(|| format!("Add a TXT record at _dmarc.{domain}: \"{dmarc_value}\".")),
            record: (!dmarc).then(|| ("TXT", format!("_dmarc.{domain}"), Some(dmarc_value.clone()))),
        },
        SendingCheck {
            check: "return path",
            passed: bounce,
            fix: (!bounce).then(|| format!("Add a CNAME record bounces.{domain} pointing at {return_path}.")),
            record: (!bounce).then(|| ("CNAME", format!("bounces.{domain}"), Some(return_path.clone()))),
        },
    ]
}

async fn keep_daily_check(db: &Db, brand_id: &str, domain: Option<&str>, now: i64) -> Result<(), Error> {
    let Some(domain) = domain else {
        cancel_events(db, &check_key(brand_id)).await?;
        return Ok(());
    };
    let mut data = Map::new();
    data.insert("brandId".into(), json!(brand_id));
    data.insert("domain".into(), json!(domain));
    let input = ScheduledEventInput {
        data: Some(data),
        now: Some(now),
        tool: Some(EMAIL_CHECK_TOOL.to_owned()),
        ..ScheduledEventInput::new(check_key(brand_id), "brands.email-domain-due", EventAt::Ms(now + DAY))
    };
    schedule_event(db, &input).await
}

async fn mark_verified(ctx: &Ctx, db: &Db, domain: &DomainRow, path: &str) -> Result<DomainState, Error> {
    let edged = edge(&platform_of(ctx)?).is_some();
    let before = domain.state();
    let certificate = if edged && before.purpose != "email" { "issuing" } else { "issued" };
    let next = DomainState { status: "verified".to_owned(), certificate: certificate.to_owned(), ..before.clone() };
    let version = write_domain(db, &domain.id, &next, path).await?;
    log_domain(ctx, &domain.id, Some((&before, domain.version)), (&next, version));
    Ok(next)
}

fn add() -> Tool {
    brand_tool(Tool {
        name: "brands.domains.add",
        for_agencies: true,
        title: "Add a domain to a Brand",
        description: "Adds a domain the Brand will answer on (its app, Client Portal, help, MCP or links) or send its system email from (email), as pending, with the TXT record that proves the Account holds it. brands.domains.verify binds it once the record is in DNS. A domain belongs to one Brand anywhere. A Brand's own domains need a Plan with them (not Free): on another it is refused, naming the Plan; saved domains serve again when the Plan includes them.",
        input: z::object([("brandId", id()), ("host", host_text()), ("purpose", domain_purpose())]),
        output: brand_domain(),
        tables: vec!["brand_domains"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        includes: vec![ACCOUNT_PLAN_LIMIT],
        examples: vec![json!({ "brandId": EXAMPLE_ID, "host": "app.bay.example", "purpose": "app" })],
        handler: handler(|input, ctx| async move {
            require_account_scope(&ctx, BRANDS_BY_ACCOUNT)?;
            require_account_plan_feature(&ctx, "brand-domains", "host").await?;
            let hosts = hosts(&ctx)?;
            let db = db_of(&ctx)?;
            let brand_id = text(&input, "brandId").unwrap_or_default();
            load_brand(db, &hosts, &brand_id, false).await?;
            let given = text(&input, "host").unwrap_or_default();
            let Some(host) = host_of(&given) else {
                return Err(invalid("host", format!("{given} is not a domain name, such as app.example.com.")).into());
            };
            let purpose = text(&input, "purpose").unwrap_or_default();
            Ok(hold_domain(&ctx, db, &brand_id, &host, &purpose, "host").await?.out(hosts.edge_target.as_deref()))
        }),
        ..defaults()
    })
}

fn verify() -> Tool {
    brand_tool(Tool {
        name: "brands.domains.verify",
        for_agencies: true,
        title: "Check a Brand domain's DNS",
        description: "Looks up the TXT record that proves the Account holds the domain. Found: the Brand answers on the host, and its certificate is issued (issuing until the edge in front of customers' domains says it is, so check again). Not found: refused with the record to add, and the Brand keeps its current host.",
        input: z::object([("brandId", id()), ("host", host())]),
        output: brand_domain(),
        tables: vec!["brand_domains"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        examples: vec![json!({ "brandId": EXAMPLE_ID, "host": "app.bay.example" })],
        handler: handler(|input, ctx| async move {
            require_account_scope(&ctx, BRANDS_BY_ACCOUNT)?;
            let db = db_of(&ctx)?;
            let domain = find_domain(db, &text(&input, "brandId").unwrap_or_default(), &text(&input, "host").unwrap_or_default()).await?;
            let dns = dns(&ctx)?;
            if !proven(dns.as_ref(), &domain.host, &domain.token).await {
                return Err(invalid(
                    "host",
                    format!("The ownership record is not in DNS yet: add a TXT record named {} with the value {}, then check again.", verification_name(&domain.host), domain.token),
                )
                .into());
            }
            let target = hosts(&ctx)?.edge_target;
            let before = domain.state();
            if before.status == "verified" {
                return Ok(kept(&ctx, before.out(target.as_deref())));
            }
            Ok(mark_verified(&ctx, db, &domain, "host").await?.out(target.as_deref()))
        }),
        ..defaults()
    })
}

fn recheck() -> Tool {
    brand_tool(Tool {
        name: RECHECK_TOOL,
        title: "Check held Brand domains again",
        description: "For the platform's timers only: checks again the ownership record of this Account's Brand domains a restore held (up to 20 a run, the longest unchecked first), and verifies each whose record is there again, as brands.domains.verify does; one whose record is not there yet is checked again on the next run.",
        input: due_event(),
        output: z::object([("served", z::number().int().nonnegative()), ("waiting", z::number().int().nonnegative())]),
        tables: vec!["brand_domains"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::System],
        permission: manage(),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "brands.domains-recheck", "recordKind": null, "recordId": null, "data": {}, "activityId": null, "occurredAt": "2027-01-04T09:00:00.000Z" })],
        handler: handler(|_input, ctx| async move {
            require_account_scope(&ctx, BRANDS_BY_ACCOUNT)?;
            let db = db_of(&ctx)?;
            let account = ctx.tenant.account_id.clone();
            let held = rows(
                db,
                &format!(
                    "SELECT id, brand_id, host, purpose, status, token, certificate, removed_at, version::text AS version FROM brand_domains
          WHERE account_id = $1 AND status = 'pending' AND held_since IS NOT NULL AND removed_at IS NULL
          ORDER BY rechecked_at NULLS FIRST, id LIMIT {RECHECK_BATCH} FOR UPDATE SKIP LOCKED"
                ),
                &[Param::from(account.as_str())],
            )
            .await?;
            let dns = if held.is_empty() { None } else { Some(dns(&ctx)?) };
            let mut served = 0i64;
            for row in &held {
                let Some(dns) = &dns else { break };
                let domain = DomainRow::of(row);
                let ok = proven(dns.as_ref(), &domain.host, &domain.token).await;
                if ok {
                    mark_verified(&ctx, db, &domain, "host").await?;
                }
                let sql = format!("UPDATE brand_domains SET rechecked_at = now(){} WHERE account_id = $1 AND id = $2", if ok { ", held_since = NULL" } else { "" });
                db.execute(&sql, &[Param::from(account.as_str()), Param::from(domain.id.as_str())]).await?;
                if ok {
                    served += 1;
                }
            }
            let result = json!({ "served": served, "waiting": held.len() as i64 - served });
            Ok(if served == 0 { kept(&ctx, result) } else { result })
        }),
        ..defaults()
    })
}

fn remove() -> Tool {
    brand_tool(Tool {
        name: "brands.domains.remove",
        for_agencies: true,
        ends_access: Some(("journaled", "brands.domain.removed")),
        title: "Remove a domain from a Brand",
        description: "Stops the Brand answering on the domain. An app domain removed sends the Brand back to its neutral host; a link domain removed sends new links there too.",
        input: z::object([("brandId", id()), ("host", host())]),
        output: brand_domain(),
        tables: vec!["brand_domains", "brand_settings"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        examples: vec![json!({ "brandId": EXAMPLE_ID, "host": "app.bay.example" })],
        handler: handler(|input, ctx| async move {
            require_account_scope(&ctx, BRANDS_BY_ACCOUNT)?;
            let hosts = hosts(&ctx)?;
            let db = db_of(&ctx)?;
            let brand_id = text(&input, "brandId").unwrap_or_default();
            let domain = find_domain(db, &brand_id, &text(&input, "host").unwrap_or_default()).await?;
            let before = drop_domain(&ctx, db, &domain).await?;
            let brand = load_brand(db, &hosts, &brand_id, false).await?;
            let gone = Some(domain.host.clone());
            if brand.state.link_host == gone || brand.state.email_domain == gone {
                change_brand(&ctx, &hosts, &brand_id, |b| BrandState {
                    link_host: if b.state.link_host == gone { None } else { b.state.link_host.clone() },
                    email_domain: if b.state.email_domain == gone { None } else { b.state.email_domain.clone() },
                    ..b.state.clone()
                })
                .await?;
            }
            Ok(before.out(hosts.edge_target.as_deref()))
        }),
        ..defaults()
    })
}

async fn test_link_on(ctx: &Ctx, host: &str, sub_account_id: &str, app_host: &str) -> Result<Option<String>, Error> {
    let options = NestedCallOptions { sub_account_id: Some(sub_account_id.to_owned()), ..NestedCallOptions::default() };
    let made = match ctx.tools().call_with(TEST_LINK_TOOL, json!({ "name": "Link domain test", "destination": { "url": format!("https://{app_host}/") } }), options).await {
        Ok(made) => made,
        Err(_) => return Ok(None),
    };
    let Some(data) = made.data() else { return Ok(None) };
    let Some(short_url) = data.get("link").and_then(|l| l.get("shortUrl")).and_then(Value::as_str) else { return Ok(None) };
    let mut address = Url::parse(short_url).map_err(|_| Error::other("Invalid URL"))?;
    address.set_host(Some(host)).map_err(|_| Error::other("Invalid URL"))?;
    Ok(Some(address.to_string()))
}

fn links_set() -> Tool {
    brand_tool(Tool {
        name: "brands.links.set",
        for_agencies: true,
        title: "Set a Brand's link domain",
        description: "The domain generated links (invoices, trigger links, short links) use for the Brand. It must be a domain of the Brand, added for links and verified. With testFor, a Sub-account of the Brand, it also makes a test link for that Sub-account: a short link on the domain that opens the Brand's app, made with links.create.",
        input: z::object([("brandId", id()), ("host", host()), ("testFor", id().optional())]),
        output: brand().extend([("testLink", z::url().nullable())]),
        tables: vec!["brand_settings"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        calls: Some(Calls::Only(vec![TEST_LINK_TOOL])),
        examples: vec![json!({ "brandId": EXAMPLE_ID, "host": "links.bay.example" })],
        handler: handler(|input, ctx| async move {
            require_account_scope(&ctx, BRANDS_BY_ACCOUNT)?;
            let hosts = hosts(&ctx)?;
            let db = db_of(&ctx)?;
            let brand_id = text(&input, "brandId").unwrap_or_default();
            let before = load_brand(db, &hosts, &brand_id, false).await?;
            let host = js::to_lower(js::trim(&text(&input, "host").unwrap_or_default()));
            require_link_domain(db, &brand_id, &host, "host").await?;
            let test_for = text(&input, "testFor");
            if let Some(test_for) = &test_for {
                let sub = one(db, "SELECT 1 FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = $1 AND brand_id = $2", &[Param::from(test_for.as_str()), Param::from(brand_id.as_str())]).await?;
                if sub.is_none() {
                    return Err(invalid("testFor", "That Sub-account is not in this Brand.").into());
                }
            }
            let Some(test_for) = test_for else {
                let mut out = change_brand(&ctx, &hosts, &brand_id, |b| BrandState { link_host: Some(host.clone()), ..b.state.clone() }).await?;
                out["testLink"] = Value::Null;
                return Ok(out);
            };
            let mut out = if before.state.link_host.as_deref() == Some(host.as_str()) {
                brand_out(db, &hosts, &ctx.tenant.account_id, &before).await?
            } else {
                change_brand(&ctx, &hosts, &brand_id, |b| BrandState { link_host: Some(host.clone()), ..b.state.clone() }).await?
            };
            let app_host = out.get("appHost").and_then(Value::as_str).unwrap_or_default().to_owned();
            let test_link = test_link_on(&ctx, &host, &test_for, &app_host).await?;
            if !ctx.activity.recorded() {
                ctx.activity.keep();
            }
            out["testLink"] = json!(test_link);
            Ok(out)
        }),
        ..defaults()
    })
}

fn email_set() -> Tool {
    brand_tool(Tool {
        name: "brands.email-domain.set",
        for_agencies: true,
        title: "Set the domain a Brand's system email comes from",
        description: "Sign-in, invitation and notice emails of the Brand come from this domain once every sending check passes (SPF, DKIM, DMARC and the return path) and the domain is the Brand's, proven: added with brands.domains.add (purpose email) and its ownership TXT record in DNS (verified here, or by brands.domains.verify). A failing check or a missing proof is refused, naming it, and the Brand keeps sending from the neutral domain under its own name. A Brand's own domains need a Plan with them (not Free): on another it is refused, naming the Plan.",
        input: z::object([("brandId", id()), ("domain", host()), ("fromName", z::string().trim().min(1).optional())]),
        output: brand(),
        tables: vec!["brand_settings", "brand_domains"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        includes: vec![ACCOUNT_PLAN_LIMIT],
        examples: vec![json!({ "brandId": EXAMPLE_ID, "domain": "mail.bay.example", "fromName": "Bay" })],
        handler: handler(|input, ctx| async move {
            require_account_scope(&ctx, BRANDS_BY_ACCOUNT)?;
            require_account_plan_feature(&ctx, "brand-domains", "domain").await?;
            let hosts = hosts(&ctx)?;
            let db = db_of(&ctx)?;
            let brand_id = text(&input, "brandId").unwrap_or_default();
            let given = text(&input, "domain").unwrap_or_default();
            let Some(domain) = host_of(&given) else {
                return Err(invalid("domain", format!("{given} is not a domain name, such as mail.example.com.")).into());
            };
            let brand = load_brand(db, &hosts, &brand_id, true).await?;
            let dns = dns(&ctx)?;
            let mut failed: Vec<String> =
                sending_checks(dns.as_ref(), &hosts, &domain).await.iter().filter(|c| !c.passed).map(|c| format!("{} ({})", c.check, c.fix.clone().unwrap_or_default())).collect();
            let held = live_domain(db, &domain).await?;
            if held.as_ref().is_some_and(|h| h.brand_id != brand.id) {
                return Err(invalid("domain", taken(&domain)).into());
            }
            match &held {
                None => failed.push(format!("ownership (Add {domain} to the Brand's domains for email, brands.domains.add with purpose email, then add the TXT record it gives.)")),
                Some(h) => {
                    if h.status != "verified" && !proven(dns.as_ref(), &h.host, &h.token).await {
                        failed.push(format!("ownership (Add a TXT record named {} with the value {}.)", verification_name(&h.host), h.token));
                    }
                }
            }
            if !failed.is_empty() {
                return Err(invalid("domain", format!("{domain} fails its checks: {} The Brand keeps sending from where it does now.", failed.join(" "))).into());
            }
            let verified_here = held.as_ref().is_some_and(|h| h.status != "verified");
            if let Some(h) = held.as_ref().filter(|_| verified_here) {
                mark_verified(&ctx, db, h, "domain").await?;
            }
            if let Some(old_domain) = brand.state.email_domain.as_deref().filter(|d| *d != domain) {
                if let Some(old) = live_domain(db, old_domain).await? {
                    if old.brand_id == brand.id && old.purpose == "email" {
                        drop_domain(&ctx, db, &old).await?;
                    }
                }
            }
            let from_name = text(&input, "fromName");
            let next = |b: &crate::store::BrandRow| BrandState {
                email_domain: Some(domain.clone()),
                email_from_name: from_name.clone().or_else(|| b.state.email_from_name.clone()),
                ..b.state.clone()
            };
            let out = if verified_here && unchanged_brand(&brand.state, &next(&brand)) {
                brand_out(db, &hosts, &ctx.tenant.account_id, &brand).await?
            } else {
                change_brand(&ctx, &hosts, &brand_id, next).await?
            };
            keep_daily_check(db, &brand_id, Some(&domain), ctx.now()).await?;
            if brand.state.email_domain.as_deref() != Some(domain.as_str()) {
                let mut data = Map::new();
                data.insert("brandId".into(), json!(brand_id));
                data.insert("domain".into(), json!(domain));
                data.insert("attentionResolved".into(), json!(attention_key(&brand_id)));
                ctx.activity.event(BusinessEventInput::new("brands.email-domain-set", data));
            }
            Ok(out)
        }),
        ..defaults()
    })
}

fn daily_check() -> Tool {
    brand_tool(Tool {
        name: EMAIL_CHECK_TOOL,
        title: "Check a Brand's email domain daily",
        description: "For the platform's timers only: once a day, runs the sending checks on the domain a Brand's system email comes from. All passing, it checks again a day later. One failing, the Brand's email falls back to its neutral domain under its own name, and the Account's admins are told in Needs attention which record to fix.",
        input: due_event(),
        output: z::object([("brandId", id().nullable()), ("domain", z::string().nullable()), ("passed", z::boolean())]),
        tables: vec!["brand_settings", "brand_domains"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::System],
        permission: manage(),
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": "brands.email-domain-due",
            "recordKind": null,
            "recordId": null,
            "data": { "brandId": EXAMPLE_ID, "domain": "mail.bay.example" },
            "activityId": null,
            "occurredAt": "2027-01-04T09:00:00.000Z",
        })],
        handler: handler(|input, ctx| async move {
            require_account_scope(&ctx, BRANDS_BY_ACCOUNT)?;
            let hosts = hosts(&ctx)?;
            let db = db_of(&ctx)?;
            let data = input.get("data");
            let brand_id = data.and_then(|d| d.get("brandId")).and_then(Value::as_str).map(str::to_owned);
            let domain = data.and_then(|d| d.get("domain")).and_then(Value::as_str).map(str::to_owned);
            let none = |passed: bool| kept(&ctx, json!({ "brandId": brand_id, "domain": domain, "passed": passed }));
            if !take_due(db, &text(&input, "eventId").unwrap_or_default()).await? {
                return Ok(none(false));
            }
            let (Some(brand_id), Some(domain)) = (brand_id.clone(), domain.clone()) else { return Ok(none(false)) };
            let brand = match load_brand(db, &hosts, &brand_id, true).await {
                Ok(brand) => Some(brand),
                Err(Error::Tool(error)) if error.code == ErrorCode::NotFound => None,
                Err(error) => return Err(error),
            };
            let Some(brand) = brand.filter(|b| b.state.email_domain.as_deref() == Some(domain.as_str())) else { return Ok(none(false)) };
            let dns = dns(&ctx)?;
            let failed: Vec<SendingCheck> = sending_checks(dns.as_ref(), &hosts, &domain).await.into_iter().filter(|c| !c.passed).collect();
            if failed.is_empty() {
                keep_daily_check(db, &brand_id, Some(&domain), ctx.now()).await?;
                return Ok(none(true));
            }
            change_brand(&ctx, &hosts, &brand_id, |b| BrandState { email_domain: None, ..b.state.clone() }).await?;
            let fixes: Vec<String> = failed.iter().map(|c| format!("{}: {}", c.check, c.fix.clone().unwrap_or_default())).collect();
            let name = &brand.state.name;
            let mut data = Map::new();
            data.insert("brandId".into(), json!(brand_id));
            data.insert("domain".into(), json!(domain));
            data.insert("failed".into(), json!(failed.iter().map(|c| c.check).collect::<Vec<_>>()));
            data.insert(
                "attention".into(),
                json!({
                    "key": attention_key(&brand_id),
                    "kind": "brand-email-domain",
                    "title": format!("{name}'s email domain {domain} fails its sending checks"),
                    "detail": format!("{name}'s system email comes from its neutral domain until {domain} passes again. {}", fixes.join(" ")),
                    "about": { "kind": "brand", "id": brand_id },
                    "fix": { "label": "Check the domain again", "tool": "brands.email-domain.set", "input": { "brandId": brand_id, "domain": domain }, "url": null },
                    "right": { "module": "brands", "action": "manage-settings" },
                }),
            );
            ctx.activity.event(BusinessEventInput::new("brands.email-domain-failed", data));
            Ok(json!({ "brandId": brand_id, "domain": domain, "passed": false }))
        }),
        ..defaults()
    })
}

fn email_check() -> Tool {
    brand_tool(Tool {
        name: "brands.email-domain.check",
        title: "Check a Brand's email domain",
        description: "The domain the Brand's system email comes from now, and each sending check on it with the record that fixes a failing one: in words (fix) and as its type, name and value to copy (record; the DKIM key's value is null, as Settings shows it). The neutral domain always passes.",
        input: z::object([("brandId", id())]),
        output: z::object([
            ("domain", z::string()),
            ("neutral", z::boolean()),
            (
                "checks",
                z::array(z::object([
                    ("check", z::string()),
                    ("passed", z::boolean()),
                    ("fix", z::string().nullable()),
                    ("record", z::object([("type", z::enumeration(&["TXT", "CNAME"])), ("name", z::string()), ("value", z::string().nullable())]).nullable()),
                ])),
            ),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "brands", action: RoleAction::View },
        examples: vec![json!({ "brandId": EXAMPLE_ID })],
        handler: handler(|input, ctx| async move {
            let hosts = hosts(&ctx)?;
            let db = db_of(&ctx)?;
            let brand = load_brand(db, &hosts, &text(&input, "brandId").unwrap_or_default(), false).await?;
            let out = brand_out(db, &hosts, &ctx.tenant.account_id, &brand).await?;
            let domain = out["email"]["domain"].as_str().unwrap_or_default().to_owned();
            if out["email"]["neutral"] == true {
                let checks: Vec<Value> = ["SPF", "DKIM", "DMARC", "return path"].iter().map(|check| json!({ "check": check, "passed": true, "fix": null, "record": null })).collect();
                return Ok(json!({ "domain": domain, "neutral": true, "checks": checks }));
            }
            let dns = dns(&ctx)?;
            let checks: Vec<Value> = sending_checks(dns.as_ref(), &hosts, &domain).await.iter().map(SendingCheck::to_value).collect();
            Ok(json!({ "domain": domain, "neutral": false, "checks": checks }))
        }),
        ..defaults()
    })
}

fn records_check() -> Tool {
    brand_tool(Tool {
        name: "brands.domains.check",
        title: "Look up a Brand domain's DNS records",
        description: "Looks up, without changing anything, each DNS record a Brand domain needs (its records, as the Brand lists them) and says whether DNS already holds it and what it holds instead. brands.domains.verify then binds the domain.",
        input: z::object([("brandId", id()), ("host", host())]),
        output: z::object([
            ("host", z::string()),
            ("ready", z::boolean()),
            ("records", z::array(z::object([("type", z::enumeration(&["TXT", "CNAME"])), ("name", z::string()), ("value", z::string()), ("found", z::boolean()), ("holds", z::array(z::string()))]))),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "brands", action: RoleAction::View },
        examples: vec![json!({ "brandId": EXAMPLE_ID, "host": "app.bay.example" })],
        handler: handler(|input, ctx| async move {
            require_account_scope(&ctx, BRANDS_BY_ACCOUNT)?;
            let db = db_of(&ctx)?;
            let brand_id = text(&input, "brandId").unwrap_or_default();
            let domain = match read_domain(db, &js::to_lower(js::trim(&text(&input, "host").unwrap_or_default()))).await? {
                Some(found) if found.brand_id == brand_id => found,
                _ => return Err(not_found().into()),
            };
            let dns = dns(&ctx)?;
            let listed = domain.state().out(hosts(&ctx)?.edge_target.as_deref())["records"].as_array().cloned().unwrap_or_default();
            let mut records = Vec::new();
            for record in &listed {
                let field = |key: &str| record[key].as_str().unwrap_or_default().to_owned();
                let (kind, name, value) = (field("type"), field("name"), field("value"));
                let held: Vec<String> = dns
                    .resolve(if kind == "CNAME" { DnsRecord::Cname } else { DnsRecord::Txt }, &name)
                    .await
                    .iter()
                    .map(|v| js::trim(v).trim_matches('"').trim_end_matches('.').to_owned())
                    .collect();
                let found = if kind == "TXT" { proven(dns.as_ref(), &domain.host, &domain.token).await } else { held.iter().any(|v| js::to_lower(v) == js::to_lower(&value)) };
                records.push(json!({ "type": kind, "name": name, "value": value, "found": found, "holds": held }));
            }
            let ready = records.iter().all(|r| r["found"] == true);
            Ok(json!({ "host": domain.host, "ready": ready, "records": records }))
        }),
        ..defaults()
    })
}

pub fn domain_tools() -> Vec<Tool> {
    vec![add(), verify(), remove(), links_set(), email_set(), email_check(), records_check(), daily_check(), recheck()]
}

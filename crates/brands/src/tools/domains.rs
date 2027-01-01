// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::record::{ACCOUNT_PLAN_LIMIT, EXAMPLE_ID, db_of, invalid, not_found, one, require_account_plan_feature, rows};
use madops_base::seams::declared::email::brand_mail;
use madops_base::seams::edge::{Dns, DnsRecord, dns_unanswered, system_dns, txt_holds};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::shared::domain_name::{ENTER_HOST, ZONE, enter_host, is_domain_name, zone_of};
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
use madops_base::json::text_of as said;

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

async fn proven(dns: &dyn Dns, host: &str, token: &str) -> Result<bool, Error> {
    txt_holds(dns, &verification_name(host), token).await
}

fn tagged(text: &str, tag: &str) -> bool {
    let bytes = text.as_bytes();
    let n = tag.len();
    bytes.len() >= n && bytes[..n].eq_ignore_ascii_case(tag.as_bytes()) && !bytes.get(n).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

async fn sends_as_before(dns: &dyn Dns, hosts: &BrandHosts, domain: &str) -> Result<bool, Error> {
    let spf_include = format!("_spf.{}", hosts.neutral_domain);
    let return_path = format!("bounces.{}", hosts.neutral_domain);
    Ok(spf::existing(&dns.resolve(DnsRecord::Txt, domain).await?).is_some_and(|record| spf::includes(&record, &spf_include))
        && dns.resolve(DnsRecord::Txt, &format!("brand._domainkey.{domain}")).await?.iter().any(|t| tagged(t, "v=DKIM1"))
        && dns.resolve(DnsRecord::Txt, &format!("_dmarc.{domain}")).await?.iter().any(|t| tagged(t, "v=DMARC1"))
        && dns.resolve(DnsRecord::Cname, &format!("bounces.{domain}")).await?.iter().any(|t| js::to_lower(t.strip_suffix('.').unwrap_or(t)) == return_path))
}

fn value_of(record: &Value) -> Value {
    record.get("publish").unwrap_or(&record["value"]).clone()
}

enum Standing {
    Ready,
    Unknown(String),
    Failing { records: Vec<String>, problems: Vec<String> },
}

async fn standing(ctx: &Ctx, hosts: &BrandHosts, domain: &DomainRow, in_use: bool) -> Result<Standing, Error> {
    let mail = brand_mail(&ctx.services.seams())?;
    let records = mail.records(&domain.id, &domain.host).await?;
    let missing: Vec<&Value> = records.iter().filter(|r| matches!(said(r, "status"), "missing" | "wrong")).collect();
    let mut asked = records.iter().all(|r| r["status"] != "pending");
    if !missing.is_empty() {
        let before = if in_use { sends_as_before(dns(ctx)?.as_ref(), hosts, &domain.host).await } else { Ok(false) };
        if let Ok(false) = before {
            let mut kinds: Vec<String> = missing.iter().map(|r| said(r, "kind").to_uppercase()).collect();
            kinds.dedup();
            return Ok(Standing::Failing { records: kinds, problems: missing.iter().map(|r| said(r, "problem").to_owned()).collect() });
        }
        asked = before.is_ok();
    }
    let provider = mail.confirm(&domain.host, &ctx.tenant.account_id).await?;
    let reason = said(&provider, "reason").to_owned();
    Ok(match (provider["ready"] == true, provider["unreachable"] == true) {
        (true, _) if asked => Standing::Ready,
        (true, _) => Standing::Unknown(dns_unanswered(&domain.host).to_string()),
        (false, true) => Standing::Unknown(reason),
        (false, false) => Standing::Failing { records: vec!["DKIM".to_owned()], problems: vec![reason] },
    })
}

async fn keep_daily_check(db: &Db, brand_id: &str, domain: &str, fallen: bool, now: i64) -> Result<(), Error> {
    let mut data = Map::new();
    data.insert("brandId".into(), json!(brand_id));
    data.insert("domain".into(), json!(domain));
    data.insert("fallen".into(), json!(fallen));
    let input = ScheduledEventInput {
        data: Some(data),
        now: Some(now),
        tool: Some(EMAIL_CHECK_TOOL.to_owned()),
        ..ScheduledEventInput::new(check_key(brand_id), "brands.email-domain-due", EventAt::Ms(now + DAY))
    };
    schedule_event(db, &input).await
}

fn email_domain_set(ctx: &Ctx, brand_id: &str, domain: &str) {
    let mut data = Map::new();
    data.insert("brandId".into(), json!(brand_id));
    data.insert("domain".into(), json!(domain));
    data.insert("attentionResolved".into(), json!(attention_key(brand_id)));
    ctx.activity.event(BusinessEventInput::new("brands.email-domain-set", data));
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
        description: "Adds a domain the Brand will answer on (its app, Client Portal, help, MCP or links) or send its system email from (email), as pending, with the TXT record that proves the Account holds it. brands.domains.verify binds it once the record is in DNS. A domain for email needs more records: brands.domains.check gives them all, and brands.email-domain.set uses it once they are in DNS. A domain belongs to one Brand anywhere. A Brand's own domains need a Plan with them (not Free): on another it is refused, naming the Plan; saved domains serve again when the Plan includes them.",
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
            let held = hold_domain(&ctx, db, &brand_id, &host, &purpose, "host").await?;
            if purpose == "email" {
                let _ = brand_mail(&ctx.services.seams())?.confirm(&host, &ctx.tenant.account_id).await;
            }
            Ok(held.out(hosts.edge_target.as_deref()))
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
            if !proven(dns.as_ref(), &domain.host, &domain.token).await? {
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
                let ok = proven(dns.as_ref(), &domain.host, &domain.token).await.unwrap_or(false);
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
        description: "Sign-in, invitation and notice emails of the Brand come from this domain once the domain is the Brand's (added with brands.domains.add, purpose email), every record brands.domains.check lists for it is in DNS (ownership, SPF, DKIM and DMARC) and our sending provider has confirmed it. Until then it is refused, naming what is missing, and the Brand keeps sending from where it does now. A Brand's own domains need a Plan with them (not Free): on another it is refused, naming the Plan.",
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
            let Some(held) = live_domain(db, &domain).await? else {
                return Err(invalid("domain", format!("Add {domain} to the Brand's domains for email, then add the ownership, SPF, DKIM and DMARC records it gives.")).into());
            };
            if held.brand_id != brand.id {
                return Err(invalid("domain", taken(&domain)).into());
            }
            let in_use = brand.state.email_domain.as_deref() == Some(domain.as_str());
            let owned = held.status == "verified" || proven(dns(&ctx)?.as_ref(), &held.host, &held.token).await?;
            let (mut missing, mut problems) = match standing(&ctx, &hosts, &held, in_use).await? {
                Standing::Failing { records, problems } => (records, problems),
                Standing::Unknown(why) if !in_use => return Err(invalid("domain", why).into()),
                _ => (Vec::new(), Vec::new()),
            };
            if !owned {
                missing.insert(0, "ownership".to_owned());
                problems.insert(0, format!("Add a TXT record named {} with the value {}.", verification_name(&held.host), held.token));
            }
            if let Some(problem) = problems.first() {
                return Err(invalid("domain", format!("{domain} is not ready to send ({}). {problem} System email keeps coming from where it does now.", missing.join(", "))).into());
            }
            let verified_here = held.status != "verified";
            if verified_here {
                mark_verified(&ctx, db, &held, "domain").await?;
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
            keep_daily_check(db, &brand_id, &domain, false, ctx.now()).await?;
            if !in_use {
                email_domain_set(&ctx, &brand_id, &domain);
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
        description: "For the platform's timers only: once a day, checks the DNS records of the domain a Brand's system email comes from and asks our sending provider about it. One missing or wrong, the Brand's email falls back to its neutral domain under its own name, the Account's admins are told in Needs attention which record to fix, and the email returns to the domain by itself on the day all is well again. When DNS or the provider cannot be asked, nothing changes.",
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
            let Some(brand) = brand else { return Ok(none(false)) };
            let in_use = brand.state.email_domain.as_deref() == Some(domain.as_str());
            let fallen = data.and_then(|d| d.get("fallen")) == Some(&Value::Bool(true)) && brand.state.email_domain.is_none();
            let held = live_domain(db, &domain).await?.filter(|h| h.brand_id == brand.id);
            if !in_use && (!fallen || held.is_none()) {
                return Ok(none(false));
            }
            let standing = match &held {
                Some(held) => standing(&ctx, &hosts, held, in_use).await.unwrap_or_else(|error| Standing::Unknown(error.to_string())),
                None => Standing::Failing { records: vec!["ownership".to_owned()], problems: vec![format!("{domain} is no longer one of the Brand's domains.")] },
            };
            let (failed, problems) = match standing {
                Standing::Failing { records, problems } if in_use => (records, problems),
                Standing::Ready if fallen => {
                    change_brand(&ctx, &hosts, &brand_id, |b| BrandState { email_domain: Some(domain.clone()), ..b.state.clone() }).await?;
                    email_domain_set(&ctx, &brand_id, &domain);
                    keep_daily_check(db, &brand_id, &domain, false, ctx.now()).await?;
                    return Ok(json!({ "brandId": brand_id, "domain": domain, "passed": true }));
                }
                _ => {
                    keep_daily_check(db, &brand_id, &domain, fallen, ctx.now()).await?;
                    return Ok(none(in_use));
                }
            };
            change_brand(&ctx, &hosts, &brand_id, |b| BrandState { email_domain: None, ..b.state.clone() }).await?;
            keep_daily_check(db, &brand_id, &domain, true, ctx.now()).await?;
            let name = &brand.state.name;
            let mut data = Map::new();
            data.insert("brandId".into(), json!(brand_id));
            data.insert("domain".into(), json!(domain));
            data.insert("failed".into(), json!(failed));
            data.insert(
                "attention".into(),
                json!({
                    "key": attention_key(&brand_id),
                    "kind": "brand-email-domain",
                    "title": format!("{name}'s email domain {domain} fails its sending checks"),
                    "detail": format!("{name}'s system email comes from its neutral domain until {domain} passes again. {}", problems.join(" ")),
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
        description: "The domain the Brand's system email comes from now, and each sending check on it with the record that fixes a failing one: in words (fix) and as its type, name and value to copy (record). The neutral domain always passes.",
        input: z::object([("brandId", id())]),
        output: z::object([
            ("domain", z::string()),
            ("zone", z::string().describe(ZONE)),
            ("neutral", z::boolean()),
            (
                "checks",
                z::array(z::object([
                    ("check", z::string()),
                    ("passed", z::boolean()),
                    ("fix", z::string().nullable()),
                    ("record", z::object([("type", z::enumeration(&["TXT", "CNAME"])), ("name", z::string()), ("enterHost", z::string().describe(ENTER_HOST)), ("value", z::string())]).nullable()),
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
            let zone = zone_of(&domain);
            if out["email"]["neutral"] == true {
                let checks: Vec<Value> = ["SPF", "DKIM", "DMARC"].iter().map(|check| json!({ "check": check, "passed": true, "fix": null, "record": null })).collect();
                return Ok(json!({ "domain": domain, "zone": zone, "neutral": true, "checks": checks }));
            }
            let held = read_domain(db, &domain).await?.ok_or_else(not_found)?;
            let before = sends_as_before(dns(&ctx)?.as_ref(), &hosts, &domain).await?;
            let records = brand_mail(&ctx.services.seams())?.records(&held.id, &domain).await?;
            if !before && records.iter().any(|r| r["status"] == "pending") {
                return Err(dns_unanswered(&domain));
            }
            let checks: Vec<Value> = records
                .iter()
                .map(|r| {
                    let passed = before || r["status"] == "verified";
                    json!({
                        "check": said(r, "kind").to_uppercase(),
                        "passed": passed,
                        "fix": if passed { Value::Null } else { r["problem"].clone() },
                        "record": if passed { Value::Null } else { json!({ "type": r["type"], "name": r["host"], "enterHost": enter_host(r["host"].as_str().unwrap_or_default(), &zone), "value": value_of(r) }) },
                    })
                })
                .collect();
            Ok(json!({ "domain": domain, "zone": zone, "neutral": false, "checks": checks }))
        }),
        ..defaults()
    })
}

fn records_check() -> Tool {
    brand_tool(Tool {
        name: "brands.domains.check",
        title: "Look up a Brand domain's DNS records",
        description: "Looks up, without changing anything, each DNS record a Brand domain needs and says whether DNS already holds it (null when DNS could not be asked), what it holds instead and what to change (note). For a domain for email that is the ownership record and the SPF, DKIM and DMARC records it sends with; brands.email-domain.set then uses it. For any other, brands.domains.verify then binds it.",
        input: z::object([("brandId", id()), ("host", host())]),
        output: z::object([
            ("host", z::string()),
            ("ready", z::boolean()),
            ("records", z::array(z::object([("type", z::enumeration(&["TXT", "CNAME"])), ("name", z::string()), ("enterHost", z::string().describe(ENTER_HOST)), ("value", z::string()), ("found", z::boolean().nullable()), ("holds", z::array(z::string())), ("note", z::string().nullable())]))),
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
                let held = dns.resolve(if kind == "CNAME" { DnsRecord::Cname } else { DnsRecord::Txt }, &name).await.ok();
                let holds: Vec<String> = held.iter().flatten().map(|v| js::trim(v).trim_matches('"').trim_end_matches('.').to_owned()).collect();
                let proof = kind == "TXT";
                let found = held.map(|_| (proof && domain.status == "verified") || holds.iter().any(|v| if proof { *v == value } else { js::to_lower(v) == js::to_lower(&value) }));
                records.push(json!({ "type": kind, "name": name, "enterHost": record["enterHost"], "value": value, "found": found, "holds": holds, "note": null }));
            }
            if domain.purpose == "email" {
                let zone = zone_of(&domain.host);
                for r in brand_mail(&ctx.services.seams())?.records(&domain.id, &domain.host).await? {
                    let status = said(&r, "status");
                    let found = (status != "pending").then_some(status == "verified");
                    records.push(json!({ "type": r["type"], "name": r["host"], "enterHost": enter_host(r["host"].as_str().unwrap_or_default(), &zone), "value": value_of(&r), "found": found, "holds": [], "note": if status == "wrong" { r["problem"].clone() } else { Value::Null } }));
                }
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

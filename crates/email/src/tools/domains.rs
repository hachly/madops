// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use async_trait::async_trait;
use base64::Engine;
use madops_base::context::{CallResult, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::kit::{ConnectionGate, NewProviderConnection, add_provider_connection};
use madops_base::record::{EXAMPLE_ID, Place, db_of, derived_id, forbidden, invalid, not_found, one, place_of, record_tool, row_iso, rows};
use madops_base::seams::engine::due_event;
use madops_base::shared::domain_name::{DOMAIN_NAME_MAX, DOMAIN_NAME_SOURCE, is_domain_name};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use madops_base::context::kept;
use madops_base::params;
use serde_json::{Value, json};

use crate::attention::{domain_failing, domain_restored};
use crate::common::{address_at, call_tool, lower, pass_up, require_settings, user_of};
use crate::dns::{advise_spf, check_records, reason_of, records_for, reply_domain_of};
use crate::objects::{DOMAIN, RestoreHooks, SENDER, USER_DEFAULT, load_row, log_change};
use crate::providers::email;
use crate::schemas::{domain as domain_schema, header_text, id, sender as sender_schema};

fn sending_gate() -> ConnectionGate {
    ConnectionGate { add: "public.email_sending_connection_add".into(), change: "public.email_connection_change".into() }
}

const CAMPAIGNS_USING: &str = "email-campaigns.usage.find";

pub const WARM_UP: [i64; 14] = [50, 100, 200, 400, 800, 1500, 2500, 4000, 6000, 8000, 10000, 15000, 20000, 30000];
const DAY: i64 = 86_400_000;

fn p(place: &Place) -> (Param, Param) {
    (Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()))
}

pub async fn live_domain(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let sql = format!("SELECT * FROM email_domains WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL {}", if lock { "FOR UPDATE" } else { "" });
    let (s, a) = p(place);
    one(db, &sql, &[s, a, Param::from(id)]).await
}

pub async fn domain_by_name(db: &Db, place: &Place, name: &str) -> Result<Option<Row>, Error> {
    let (s, a) = p(place);
    one(db, "SELECT * FROM email_domains WHERE sub_account_id = $1 AND account_id = $2 AND domain = $3 AND deleted_at IS NULL", &[s, a, Param::from(name)]).await
}

pub async fn live_sender(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let sql = format!("SELECT * FROM email_senders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL {}", if lock { "FOR UPDATE" } else { "" });
    let (s, a) = p(place);
    one(db, &sql, &[s, a, Param::from(id)]).await
}

pub async fn sender_by_address(db: &Db, place: &Place, address: &str) -> Result<Option<Row>, Error> {
    let (s, a) = p(place);
    one(db, "SELECT * FROM email_senders WHERE sub_account_id = $1 AND account_id = $2 AND address = $3 AND deleted_at IS NULL", &[s, a, Param::from(address)]).await
}

pub async fn default_sender(db: &Db, place: &Place, user_id: Option<&str>) -> Result<Option<Row>, Error> {
    if let Some(user_id) = user_id {
        let (s, a) = p(place);
        let mine = one(
            db,
            "SELECT s.* FROM email_user_defaults d JOIN email_senders s ON s.sub_account_id = d.sub_account_id AND s.account_id = d.account_id AND s.id = d.sender_id AND s.deleted_at IS NULL
       WHERE d.sub_account_id = $1 AND d.account_id = $2 AND d.user_id = $3 AND d.deleted_at IS NULL",
            &[s, a, Param::from(user_id)],
        )
        .await?;
        if mine.is_some() {
            return Ok(mine);
        }
    }
    let (s, a) = p(place);
    one(db, "SELECT * FROM email_senders WHERE sub_account_id = $1 AND account_id = $2 AND is_default AND deleted_at IS NULL", &[s, a]).await
}

async fn my_default_id(db: &Db, place: &Place, user_id: Option<&str>) -> Result<Option<String>, Error> {
    let Some(user_id) = user_id else { return Ok(None) };
    let (s, a) = p(place);
    let row = one(db, "SELECT sender_id FROM email_user_defaults WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $3 AND deleted_at IS NULL", &[s, a, Param::from(user_id)]).await?;
    Ok(row.and_then(|r| r.str("sender_id")))
}

pub fn can_send(domain: Option<&Row>) -> bool {
    domain.is_some_and(|d| d.value("deleted_at").is_null() && d.str("status").as_deref() == Some("verified"))
}

pub fn domain_of_address(address: &str) -> &str {
    address.rfind('@').map_or(address, |at| &address[at + 1..])
}

pub async fn verified_reply_to(db: &Db, place: &Place, field: &str, raw: &str) -> Result<String, Error> {
    let address = address_at(field, raw)?;
    let name = domain_of_address(&address);
    if !can_send(domain_by_name(db, place, name).await?.as_ref()) {
        return Err(invalid(
            field,
            format!("{address} is not on a verified sending domain. Use an address on one, or leave the reply-to empty."),
        )
        .into());
    }
    Ok(address)
}

pub const RECHECK_TOOL: &str = "email-domains.recheck";
const RECHECK_BATCH: i64 = 20;

pub fn forwarding_address(address: &str, domain: Option<&Row>) -> Option<String> {
    let reply_domain = domain.filter(|d| can_send(Some(d))).and_then(|d| d.str("reply_domain")).filter(|r| !r.is_empty())?;
    let local = address.rsplit_once('@').map(|(local, _)| local).filter(|l| !l.is_empty())?;
    Some(format!("{local}@{reply_domain}"))
}

pub fn sender_out(row: &Row, domain: Option<&Row>, my_default: Option<&str>) -> Value {
    let id = row.string("id");
    json!({
        "id": id,
        "address": row.value("address"),
        "displayName": row.value("display_name"),
        "replyTo": row.value("reply_to"),
        "photoUrl": row.value("photo_url"),
        "domainId": row.value("domain_id"),
        "ready": can_send(domain),
        "isSubAccountDefault": row.bool("is_default") == Some(true),
        "isMyDefault": my_default == Some(id.as_str()),
        "forwardingAddress": if row.value("deleted_at").is_null() { forwarding_address(&row.string("address"), domain) } else { None },
    })
}

const MARKETING: &str = "m.sub_account_id = $1 AND m.account_id = $2 AND NOT m.test AND m.via = 'ours' AND m.purpose = 'marketing'";

fn warming() -> String {
    format!("{MARKETING}\n       AND m.from_address IN (SELECT address FROM email_senders WHERE sub_account_id = $1 AND account_id = $2 AND domain_id = $3)")
}

const USED_TODAY: &str = "(m.status = 'queued' AND m.created_at >= $4 OR m.status IN ('sent', 'delivered', 'bounced', 'complained') AND coalesce(m.sent_at, m.created_at) >= $4)";

async fn used_today(db: &Db, place: &Place, domain_ids: &[String], now: i64) -> Result<BTreeMap<String, i64>, Error> {
    let mut out = BTreeMap::new();
    if domain_ids.is_empty() {
        return Ok(out);
    }
    let start = iso_ms(now.div_euclid(DAY) * DAY);
    let (s, a) = p(place);
    if domain_ids.len() == 1 {
        let first = &domain_ids[0];
        let sql = format!("SELECT count(*) AS n FROM email_messages m WHERE {} AND {USED_TODAY}", warming());
        let row = one(db, &sql, &[s, a, Param::from(first.as_str()), Param::from(start.as_str())]).await?;
        out.insert(first.clone(), row.and_then(|r| r.i64("n")).unwrap_or(0));
        return Ok(out);
    }
    let sql = format!(
        "SELECT s.domain_id, count(*) AS n FROM email_messages m
     JOIN (SELECT DISTINCT domain_id, address FROM email_senders
           WHERE sub_account_id = $1 AND account_id = $2 AND domain_id = ANY($3::uuid[])) s ON s.address = m.from_address
     WHERE {MARKETING} AND {USED_TODAY} GROUP BY s.domain_id"
    );
    for row in rows(db, &sql, &[s, a, Param::array(domain_ids), Param::from(start.as_str())]).await? {
        out.insert(row.string("domain_id"), row.i64("n").unwrap_or(0));
    }
    Ok(out)
}

pub async fn warm_up_wait(db: &Db, place: &Place, domain: &Row, email_id: &str, email_created_at: &str, now: i64) -> Result<Option<String>, Error> {
    let Some(warm_up) = warm_up_of(db, place, domain, now).await? else { return Ok(None) };
    let sql = format!("SELECT count(*) AS n FROM email_messages m\n     WHERE {} AND m.status = 'held' AND m.due_at <= $4 AND (m.created_at, m.id) < ($5, $6)", warming());
    let (s, a) = p(place);
    let ahead = one(db, &sql, &[s, a, Param::from(domain.string("id")), Param::from(iso_ms(now)), Param::from(email_created_at), Param::from(email_id)]).await?;
    if warm_up.used + ahead.and_then(|r| r.i64("n")).unwrap_or(0) < warm_up.daily_limit {
        return Ok(None);
    }
    Ok(Some(iso_ms((now.div_euclid(DAY) + 1) * DAY)))
}

fn warm_up_day(domain: &Row, now: i64) -> i64 {
    match domain.ms("verified_at") {
        None => 1,
        Some(verified) => (now.div_euclid(DAY) - verified.div_euclid(DAY) + 1).max(1),
    }
}

fn limit_on(domain: &Row, day: i64) -> Option<i64> {
    if day > WARM_UP.len() as i64 {
        return None;
    }
    let scheduled = usize::try_from(day - 1).ok().and_then(|i| WARM_UP.get(i)).copied().unwrap_or(0);
    Some(match domain.i64("warm_up_cap") {
        None => scheduled,
        Some(cap) => cap.min(scheduled),
    })
}

pub struct WarmUpPlace {
    pub due_at: String,
    pub daily_limit: i64,
}

pub async fn warm_up_place(db: &Db, place: &Place, domain: &Row, now: i64) -> Result<Option<WarmUpPlace>, Error> {
    if limit_on(domain, warm_up_day(domain, now)).is_none() {
        return Ok(None);
    }
    let domain_id = domain.string("id");
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('email.warm-up:' || $1, 0))", params![domain_id.as_str()]).await?;
    let Some(warm_up) = warm_up_of(db, place, domain, now).await? else { return Ok(None) };
    let today = now.div_euclid(DAY);
    let mut waiting: BTreeMap<i64, i64> = BTreeMap::new();
    let sql = format!(
        "SELECT greatest(floor(extract(epoch FROM m.due_at) / 86400)::int, $4::int) AS day, count(*) AS n FROM email_messages m
      WHERE {} AND m.status = 'held' AND m.due_at IS NOT NULL GROUP BY 1",
        warming()
    );
    let (s, a) = p(place);
    for w in rows(db, &sql, &[s, a, Param::from(domain_id.as_str()), Param::from(today)]).await? {
        waiting.insert(w.i64("day").unwrap_or(0), w.i64("n").unwrap_or(0));
    }
    if warm_up.used + waiting.get(&today).copied().unwrap_or(0) < warm_up.daily_limit {
        return Ok(None);
    }
    let mut ahead = 1;
    loop {
        let limit = limit_on(domain, warm_up.day + ahead);
        match limit {
            Some(limit) if waiting.get(&(today + ahead)).copied().unwrap_or(0) >= limit => ahead += 1,
            _ => return Ok(Some(WarmUpPlace { due_at: iso_ms(now + ahead * DAY), daily_limit: warm_up.daily_limit })),
        }
    }
}

pub struct WarmUp {
    pub day: i64,
    pub daily_limit: i64,
    pub used: i64,
}

impl WarmUp {
    pub fn out(&self) -> Value {
        warm_up_out(self.day, self.daily_limit, self.used)
    }
}

pub async fn warm_up_of(db: &Db, place: &Place, domain: &Row, now: i64) -> Result<Option<WarmUp>, Error> {
    let day = warm_up_day(domain, now);
    let Some(daily_limit) = limit_on(domain, day) else { return Ok(None) };
    let id = domain.string("id");
    let used = used_today(db, place, std::slice::from_ref(&id), now).await?;
    Ok(Some(WarmUp { day, daily_limit, used: used.get(&id).copied().unwrap_or(0) }))
}

fn warm_up_out(day: i64, daily_limit: i64, used: i64) -> Value {
    json!({
        "day": day,
        "dailyLimit": daily_limit,
        "usedToday": used,
        "remainingToday": (daily_limit - used).max(0),
        "schedule": WARM_UP.iter().enumerate().map(|(i, limit)| json!({ "day": i + 1, "limit": limit })).collect::<Vec<_>>(),
    })
}

pub async fn domains_out(ctx: &Ctx, db: &Db, place: &Place, domains: &[Row]) -> Result<Vec<Value>, Error> {
    if domains.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = domains.iter().map(|d| d.string("id")).collect();
    let (s, a) = p(place);
    let found = rows(
        db,
        "SELECT * FROM email_senders WHERE sub_account_id = $1 AND account_id = $2 AND domain_id = ANY($3::uuid[]) AND deleted_at IS NULL ORDER BY created_at, id",
        &[s, a, Param::array(&ids)],
    )
    .await?;
    let mine = my_default_id(db, place, user_of(ctx).as_deref()).await?;
    let now = ctx.now();
    let limits: Vec<(&Row, i64, Option<i64>)> = domains
        .iter()
        .map(|row| {
            let day = warm_up_day(row, now);
            let limit = if row.value("deleted_at").is_null() { limit_on(row, day) } else { None };
            (row, day, limit)
        })
        .collect();
    let warming: Vec<String> = limits.iter().filter(|(_, _, limit)| limit.is_some()).map(|(row, _, _)| row.string("id")).collect();
    let usage = used_today(db, place, &warming, now).await?;
    Ok(limits
        .into_iter()
        .map(|(row, day, limit)| {
            let id = row.string("id");
            let senders: Vec<Value> = found.iter().filter(|s| s.string("domain_id") == id).map(|s| sender_out(s, Some(row), mine.as_deref())).collect();
            json!({
                "id": id,
                "domain": row.value("domain"),
                "replyDomain": row.value("reply_domain"),
                "status": row.value("status"),
                "canSend": can_send(Some(row)),
                "statusReason": row.value("status_reason"),
                "records": row.value("records"),
                "senders": senders,
                "warmUp": limit.map_or(Value::Null, |limit| warm_up_out(day, limit, usage.get(&id).copied().unwrap_or(0))),
                "checkedAt": row_iso(row, "checked_at"),
                "createdAt": row_iso(row, "created_at"),
                "deletedAt": row_iso(row, "deleted_at"),
            })
        })
        .collect())
}

pub async fn domain_out(ctx: &Ctx, db: &Db, place: &Place, row: Row) -> Result<Value, Error> {
    domains_out(ctx, db, place, &[row]).await?.into_iter().next().ok_or_else(|| Error::other("a sending domain read back empty"))
}

pub struct DomainRestore;

#[async_trait]
impl RestoreHooks for DomainRestore {
    async fn check(&self, db: &Db, place: &Place, id: &str, state: &Value) -> Result<(), Error> {
        let Some(name) = state.get("domain").and_then(Value::as_str) else { return Ok(()) };
        if !state.get("deleted_at").unwrap_or(&Value::Null).is_null() {
            return Ok(());
        }
        if let Some(clash) = domain_by_name(db, place, name).await? {
            if clash.string("id") != id {
                return Err(invalid("entryId", format!("{name} was added again since, so this one cannot come back. Delete the other first.")).into());
            }
        }
        Ok(())
    }
}

pub struct SenderRestore;

#[async_trait]
impl RestoreHooks for SenderRestore {
    async fn check(&self, db: &Db, place: &Place, id: &str, state: &Value) -> Result<(), Error> {
        let Some(address) = state.get("address").and_then(Value::as_str) else { return Ok(()) };
        if !state.get("deleted_at").unwrap_or(&Value::Null).is_null() {
            return Ok(());
        }
        if let Some(clash) = sender_by_address(db, place, address).await? {
            if clash.string("id") != id {
                return Err(invalid("entryId", format!("{address} was added again since, so this one cannot come back. Delete the other first.")).into());
            }
        }
        Ok(())
    }
}

pub fn sending_ref(place: &Place) -> String {
    format!("ses:{}", place.sub_account_id)
}

pub const EMAIL_CHANNEL_ACCOUNT: &str = "channel-accounts.connect";

pub async fn connect_sending(db: &Db, place: &Place) -> Result<(), Error> {
    let deps = email();
    let Some(sending) = deps.sending() else { return Ok(()) };
    let reference = sending_ref(place);
    let name = sending.name().await?;
    if deps.find_connection(&name, &reference).await?.is_some() {
        return Ok(());
    }
    let secret = sending.signing_secret(&reference).await?;
    add_provider_connection(db, &NewProviderConnection { id: None, provider: name, reference, secrets: vec![secret] }, Some(&sending_gate())).await?;
    Ok(())
}

fn domain_name() -> z::Schema {
    z::string().trim().max(DOMAIN_NAME_MAX).regex_flags(DOMAIN_NAME_SOURCE, "i", Some("Not a domain name: give one such as acme.example."))
}

fn str_of<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

fn manage() -> Permission {
    Permission { module: "email", action: RoleAction::ManageSettings }
}

fn view() -> Permission {
    Permission { module: "email", action: RoleAction::View }
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let given = str_of(&input, "domain").unwrap_or_default();
    let name = lower(given);
    if !is_domain_name(&name) {
        return Err(invalid("domain", format!("{given} is not a domain name: give one such as acme.example.")).into());
    }
    if domain_by_name(db, &place, &name).await?.is_some() {
        return Err(invalid("domain", format!("{name} is already added in this Sub-account.")).into());
    }
    let id = new_id();
    let deps = email();
    let records = advise_spf(deps.dns().as_deref(), records_for(&deps.zones(), &id, &name).as_array().map(Vec::as_slice).unwrap_or_default()).await;
    let records = Value::Array(records);
    db.query(
        "INSERT INTO email_domains (sub_account_id, account_id, id, domain, reply_domain, records, status_reason, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            name.as_str(),
            reply_domain_of(&name),
            Param::json(&records),
            "The DNS records have not been checked yet: publish them and run the check.",
            iso_ms(ctx.now())
        ],
    )
    .await?;
    connect_sending(db, &place).await?;
    if let Some(sending) = deps.sending() {
        if sending.has_domain().await.unwrap_or(false) {
            let _ = sending.domain(&name, &place).await;
        }
    }
    if let CallResult::Err(error) = call_tool(&ctx, EMAIL_CHANNEL_ACCOUNT, json!({ "channel": "email", "credentials": {} }), None).await? {
        return Err(pass_up(error));
    }
    let row = live_domain(db, &place, &id, false).await?.ok_or_else(|| Error::other("the new domain is missing"))?;
    log_change(&ctx, &DOMAIN, None, &row);
    domain_out(&ctx, db, &place, row).await
}

async fn check_and_store(ctx: &Ctx, db: &Db, place: &Place, before: &Row) -> Result<Row, Error> {
    let deps = email();
    let dns = deps.dns();
    let given = before.value("records").as_array().cloned().unwrap_or_default();
    let records = check_records(dns.as_deref(), &given).await;
    let published = records.iter().all(|r| r.get("status").and_then(Value::as_str) == Some("verified"));
    let domain_name = before.string("domain");
    let provider = match deps.sending() {
        Some(sending) if published && sending.has_domain().await? => sending.domain(&domain_name, place).await?,
        _ => json!({ "ready": true }),
    };
    let ready = provider.get("ready").and_then(Value::as_bool) == Some(true);
    let before_status = before.string("status");
    let all = published && (ready || (provider.get("unreachable").and_then(Value::as_bool) == Some(true) && before_status == "verified"));
    let now = iso_ms(ctx.now());
    let status = if all {
        "verified"
    } else if !before.value("verified_at").is_null() {
        "failing"
    } else {
        "pending"
    };
    let reason = if all {
        None
    } else if published && !ready {
        provider.get("reason").and_then(Value::as_str).map(str::to_owned)
    } else {
        reason_of(&records)
    };
    let before_id = before.string("id");
    if all && before_status != "verified" {
        db.query("SELECT public.email_domain_take($1)", params![before_id.as_str()]).await?;
    }
    db.query(
        "UPDATE email_domains SET records = $4, status = $5, status_reason = $6, checked_at = $7, verified_at = CASE WHEN $8 THEN coalesce(verified_at, $7) ELSE verified_at END, version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            before_id.as_str(),
            Param::json(&Value::Array(records)),
            status,
            reason.clone(),
            now.as_str(),
            all
        ],
    )
    .await?;
    let after = live_domain(db, place, &before_id, false).await?.ok_or_else(|| Error::other("the domain went missing"))?;
    log_change(ctx, &DOMAIN, Some(before), &after);
    if let Some(reason) = &reason {
        if status == "failing" && (before_status != "failing" || before.str("status_reason").as_deref() != Some(reason.as_str())) {
            domain_failing(ctx, &before_id, &domain_name, reason);
        }
    }
    if status == "verified" && before_status == "failing" {
        domain_restored(ctx, &before_id);
    }
    Ok(after)
}

async fn verify(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_domain(db, &place, str_of(&input, "id").unwrap_or_default(), true).await?.ok_or_else(not_found)?;
    let after = check_and_store(&ctx, db, &place, &before).await?;
    domain_out(&ctx, db, &place, after).await
}

async fn recheck(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sql = format!(
        "SELECT id FROM email_domains WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND held_since IS NOT NULL
          ORDER BY rechecked_at NULLS FIRST, id LIMIT {RECHECK_BATCH} FOR UPDATE SKIP LOCKED"
    );
    let (s, a) = p(&place);
    let ids = rows(db, &sql, &[s, a]).await?;
    if ids.is_empty() {
        return Ok(kept(&ctx, json!({ "served": 0, "waiting": 0 })));
    }
    let mut served = 0;
    for row in &ids {
        let id = row.string("id");
        let Some(before) = live_domain(db, &place, &id, true).await? else { continue };
        let after = check_and_store(&ctx, db, &place, &before).await?;
        let ok = after.str("status").as_deref() == Some("verified");
        let sql = format!("UPDATE email_domains SET rechecked_at = now(){} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", if ok { ", held_since = NULL" } else { "" });
        let (s, a) = p(&place);
        db.query(&sql, &[s, a, Param::from(id.as_str())]).await?;
        if ok {
            served += 1;
        }
    }
    Ok(json!({ "served": served, "waiting": ids.len() as i64 - served }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id");
    let name = str_of(&input, "domain");
    if id.is_none() && name.is_none() {
        return Err(invalid("id", "Give the domain's id, or its name in \"domain\".").into());
    }
    let row = match id {
        Some(id) => live_domain(db, &place, id, false).await?,
        None => domain_by_name(db, &place, &lower(name.unwrap_or_default())).await?,
    };
    let row = row.ok_or_else(not_found)?;
    if let Some(name) = name {
        if row.string("domain") != lower(name) {
            return Err(not_found().into());
        }
    }
    domain_out(&ctx, db, &place, row).await
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (s, a) = p(&place);
    let found = rows(db, "SELECT * FROM email_domains WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY created_at, id", &[s, a]).await?;
    Ok(json!({ "domains": domains_out(&ctx, db, &place, &found).await?, "sharedFrom": email().neutral_from().await? }))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_domain(db, &place, str_of(&input, "id").unwrap_or_default(), true).await?.ok_or_else(not_found)?;
    let before_id = before.string("id");
    let (s, a) = p(&place);
    let by_default =
        one(db, "SELECT 1 FROM email_senders WHERE sub_account_id = $1 AND account_id = $2 AND domain_id = $3 AND is_default AND deleted_at IS NULL", &[s, a, Param::from(before_id.as_str())])
            .await?;
    let (s, a) = p(&place);
    let waiting = rows(
        db,
        "SELECT DISTINCT m.bulk_job_id::text AS id FROM email_messages m
          WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.bulk_job_id IS NOT NULL AND m.status = 'held' AND m.due_at IS NOT NULL
            AND m.from_address IN (SELECT address FROM email_senders WHERE sub_account_id = $1 AND account_id = $2 AND domain_id = $3) LIMIT 200",
        &[s, a, Param::from(before_id.as_str())],
    )
    .await?;
    let domain_name = before.string("domain");
    let mut asked = json!({ "domain": domain_name, "unnamed": by_default.is_some() });
    if !waiting.is_empty() {
        asked["jobIds"] = json!(waiting.iter().map(|w| w.string("id")).collect::<Vec<_>>());
    }
    let using = ctx.tools().call(CAMPAIGNS_USING, asked).await?;
    let campaigns: Vec<Value> = match using {
        CallResult::Ok { data, .. } => data.get("campaigns").and_then(Value::as_array).cloned().unwrap_or_default(),
        CallResult::Err(_) => Vec::new(),
    };
    if !campaigns.is_empty() {
        let mut names = campaigns.iter().take(5).map(|c| format!("'{}'", c.get("name").and_then(Value::as_str).unwrap_or_default())).collect::<Vec<_>>().join(", ");
        if campaigns.len() > 5 {
            names.push_str(&format!(" and {} more", campaigns.len() - 5));
        }
        let one_ = campaigns.len() == 1;
        return Err(invalid(
            "id",
            format!(
                "{domain_name} cannot be removed while {} {names} {} still to go from it. Cancel {}, or give {} another sender, then remove the domain.",
                if one_ { "the Campaign" } else { "the Campaigns" },
                if one_ { "is" } else { "are" },
                if one_ { "it" } else { "them" },
                if one_ { "it" } else { "them" }
            ),
        )
        .into());
    }
    let now = iso_ms(ctx.now());
    let (s, a) = p(&place);
    db.query("UPDATE email_domains SET deleted_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[s, a, Param::from(before_id.as_str()), Param::from(now.as_str())]).await?;
    let after = load_row(db, &place, &DOMAIN, &before_id, false).await?.ok_or_else(|| Error::other("the domain went missing"))?;
    log_change(&ctx, &DOMAIN, Some(&before), &after);
    crate::attention::domain_removed(&ctx, &before_id);
    let (s, a) = p(&place);
    let senders = rows(db, "SELECT * FROM email_senders WHERE sub_account_id = $1 AND account_id = $2 AND domain_id = $3 AND deleted_at IS NULL FOR UPDATE", &[s, a, Param::from(before_id.as_str())]).await?;
    for sender in &senders {
        let sender_id = sender.string("id");
        let (s, a) = p(&place);
        db.query("UPDATE email_senders SET deleted_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[s, a, Param::from(sender_id.as_str()), Param::from(now.as_str())]).await?;
        if let Some(gone) = load_row(db, &place, &SENDER, &sender_id, false).await? {
            log_change(&ctx, &SENDER, Some(sender), &gone);
        }
    }
    domain_out(&ctx, db, &place, after).await
}

async fn warm_up_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_domain(db, &place, str_of(&input, "id").unwrap_or_default(), true).await?.ok_or_else(not_found)?;
    let domain_name = before.string("domain");
    let day = match before.ms("verified_at") {
        None => 1,
        Some(verified) => (ctx.now() - verified).div_euclid(DAY) + 1,
    };
    if day > WARM_UP.len() as i64 {
        return Err(invalid("dailyLimit", format!("{domain_name} has finished warming up, so it has no warm-up limit to set.")).into());
    }
    let scheduled = usize::try_from(day.max(1) - 1).ok().and_then(|i| WARM_UP.get(i)).copied().unwrap_or(0);
    let limit = input.get("dailyLimit").and_then(Value::as_i64);
    if let Some(limit) = limit {
        if limit > scheduled {
            return Err(invalid(
                "dailyLimit",
                format!("Warm-up limits cannot be raised by hand: {domain_name} allows {scheduled} marketing emails today."),
            )
            .into());
        }
    }
    if before.i64("warm_up_cap") == limit {
        let out = domain_out(&ctx, db, &place, before).await?;
        return Ok(kept(&ctx, out));
    }
    let before_id = before.string("id");
    let (s, a) = p(&place);
    db.query("UPDATE email_domains SET warm_up_cap = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[s, a, Param::from(before_id.as_str()), Param::from(limit)]).await?;
    let after = load_row(db, &place, &DOMAIN, &before_id, false).await?.ok_or_else(|| Error::other("the domain went missing"))?;
    log_change(&ctx, &DOMAIN, Some(&before), &after);
    domain_out(&ctx, db, &place, after).await
}

pub fn domain_tools() -> Vec<Tool> {
    let create = record_tool(Tool {
        name: "email-domains.create",
        title: "Add a sending domain",
        description: "Adds a domain the business owns for sending, and gives the DNS records to publish: SPF, two DKIM records pointing at our signing key, DMARC, and the MX of its reply subdomain. It cannot send until email-domains.verify finds every record.",
        input: z::object([("domain", domain_name())]),
        output: domain_schema(),
        tables: vec!["email_domains"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        includes: vec![EMAIL_CHANNEL_ACCOUNT],
        examples: vec![json!({ "domain": "news.acme-mail.example" })],
        handler: handler(create),
        ..Tool::default()
    });
    let verify = record_tool(Tool {
        name: "email-domains.verify",
        title: "Check a sending domain",
        description: "Checks every DNS record of a sending domain now and stores the result. Each record shows as verified, missing or wrong, with what to publish; the domain sends only while all are verified. If a record breaks, sending stops with that reason.",
        input: z::object([("id", id())]),
        output: domain_schema(),
        tables: vec!["email_domains"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(verify),
        ..Tool::default()
    });
    let get = record_tool(Tool {
        name: "email-domains.get",
        title: "Read a sending domain",
        description: "Reads a sending domain by its id or its name: its DNS records and their last check, whether it can send and why not, its sender addresses, and where its warm-up stands.",
        input: z::object([("id", id().optional()), ("domain", z::string().min(3).optional())]),
        output: domain_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({ "domain": "acme.example" })],
        handler: handler(get),
        ..Tool::default()
    });
    let list = record_tool(Tool {
        name: "email-domains.list",
        title: "List sending domains",
        description: "The Sub-account's sending domains, oldest first, each as email-domains.get reads it: its DNS records and their last check, whether it can send, its sender addresses and its warm-up; and sharedFrom, the shared address email goes from while no domain of the Sub-account is verified.",
        input: z::object([]),
        output: z::object([("domains", z::array(domain_schema())), ("sharedFrom", z::string().describe("The address email goes from while no domain here is verified."))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    let remove = record_tool(Tool {
        name: "email-domains.delete",
        title: "Remove a sending domain",
        description: "Removes a sending domain and its sender addresses, so they can be added again on the domain added again; refused while an email Campaign is still to go from it, naming the Campaign. Undo brings both back with the same DNS records, so DNS needs no change.",
        input: z::object([("id", id())]),
        output: domain_schema(),
        tables: vec!["email_domains", "email_senders"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        includes: vec![CAMPAIGNS_USING],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(remove),
        ..Tool::default()
    });
    let warm_up = record_tool(Tool {
        name: "email-domains.warm-up.set",
        title: "Set a warming domain's daily limit",
        description: "Sets a daily limit below a warming domain's schedule, so it sends marketing email more slowly while it warms up; null follows the schedule again. Warm-up limits cannot be raised by hand: a limit above today's scheduled one is refused, and the schedule rises on its own.",
        input: z::object([("id", id()), ("dailyLimit", z::number().int().nonnegative().max(1_000_000).nullable())]),
        output: domain_schema(),
        tables: vec!["email_domains"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        examples: vec![json!({ "id": EXAMPLE_ID, "dailyLimit": 100 }), json!({ "id": EXAMPLE_ID, "dailyLimit": null })],
        handler: handler(warm_up_set),
        ..Tool::default()
    });
    let recheck = record_tool(Tool {
        name: RECHECK_TOOL,
        title: "Check held sending domains again",
        description: "For the platform's timers only: checks again every DNS record of this Sub-account's sending domains a restore held (up to 20 a run, the longest unchecked first), as email-domains.verify does; each that passes sends again, one that does not is checked again on the next run.",
        input: due_event(),
        output: z::object([("served", z::number().int().nonnegative()), ("waiting", z::number().int().nonnegative())]),
        tables: vec!["email_domains"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        principals: vec![PrincipalKind::System],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "email-domains-recheck", "recordKind": null, "recordId": null, "data": {}, "activityId": null, "occurredAt": "2027-02-04T00:00:00.000Z" })],
        handler: handler(recheck),
        ..Tool::default()
    });
    vec![create, verify, get, list, remove, warm_up, recheck]
}

const PHOTO_BYTES: usize = 1024 * 1024;

async fn sender_reply(ctx: &Ctx, db: &Db, place: &Place, row: &Row) -> Result<Value, Error> {
    let domain = live_domain(db, place, &row.string("domain_id"), false).await?;
    let mine = my_default_id(db, place, user_of(ctx).as_deref()).await?;
    Ok(sender_out(row, domain.as_ref(), mine.as_deref()))
}

fn check_reply_to(value: Option<&Value>) -> Result<Option<String>, Error> {
    match value.and_then(Value::as_str) {
        None => Ok(None),
        Some(text) if js::trim(text).is_empty() => Ok(None),
        Some(text) => Ok(Some(address_at("replyTo", text)?)),
    }
}

fn photo_type_ok(content_type: &str) -> bool {
    let lowered = content_type.to_ascii_lowercase();
    matches!(lowered.as_str(), "image/png" | "image/jpeg" | "image/gif" | "image/webp")
}

async fn sender_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let address = address_at("address", str_of(&input, "address").unwrap_or_default())?;
    let domain_name = domain_of_address(&address).to_owned();
    let domain = domain_by_name(db, &place, &domain_name).await?;
    let Some(domain) = domain.filter(|d| d.str("status").as_deref() == Some("verified")) else {
        return Err(invalid("address", format!("{domain_name} must be verified first: add it as a sending domain, publish its DNS records and run the check.")).into());
    };
    if sender_by_address(db, &place, &address).await?.is_some() {
        return Err(invalid("address", format!("{address} is already a sender address here.")).into());
    }
    let reply_to = check_reply_to(input.get("replyTo"))?;
    let mut photo_url: Option<String> = None;
    if let Some(photo) = input.get("photo").filter(|v| v.is_object()) {
        let content_type = str_of(photo, "contentType").unwrap_or_default();
        if !photo_type_ok(content_type) {
            return Err(invalid("photo.contentType", "The photo must be a PNG, JPEG, GIF or WebP image.").into());
        }
        let bytes = madops_base::js::node_base64(str_of(photo, "contentBase64").unwrap_or_default());
        if bytes.is_empty() {
            return Err(invalid("photo.contentBase64", "The photo is empty.").into());
        }
        if bytes.len() > PHOTO_BYTES {
            return Err(invalid("photo.contentBase64", "The photo is over 1 MB.").into());
        }
        photo_url = Some(format!("data:{};base64,{}", js::to_lower(content_type), base64::engine::general_purpose::STANDARD.encode(&bytes)));
    }
    let id = new_id();
    db.query(
        "INSERT INTO email_senders (sub_account_id, account_id, id, domain_id, address, display_name, reply_to, photo_url, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            domain.string("id"),
            address.as_str(),
            str_of(&input, "displayName").unwrap_or_default(),
            reply_to,
            photo_url,
            iso_ms(ctx.now())
        ],
    )
    .await?;
    let row = live_sender(db, &place, &id, false).await?.ok_or_else(|| Error::other("the new sender is missing"))?;
    log_change(&ctx, &SENDER, None, &row);
    sender_reply(&ctx, db, &place, &row).await
}

async fn sender_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_sender(db, &place, str_of(&input, "id").unwrap_or_default(), true).await?.ok_or_else(not_found)?;
    let before_id = before.string("id");
    let default = str_of(&input, "default");
    let settings = input.get("displayName").is_some() || input.get("replyTo").is_some() || default == Some("sub-account");
    if settings {
        require_settings(&ctx, &place, "changing a sender's name, Reply-To or the Sub-account's default").await?;
    }
    let next_name = str_of(&input, "displayName").map_or_else(|| before.string("display_name"), str::to_owned);
    let next_reply = if input.get("replyTo").is_none() { before.str("reply_to") } else { check_reply_to(input.get("replyTo"))? };
    let make_default = default == Some("sub-account") && before.bool("is_default") != Some(true);
    if next_name != before.string("display_name") || next_reply != before.str("reply_to") || make_default {
        if make_default {
            let (s, a) = p(&place);
            let others = rows(db, "SELECT * FROM email_senders WHERE sub_account_id = $1 AND account_id = $2 AND is_default AND id <> $3 FOR UPDATE", &[s, a, Param::from(before_id.as_str())]).await?;
            for other in &others {
                let other_id = other.string("id");
                let (s, a) = p(&place);
                db.query("UPDATE email_senders SET is_default = false, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[s, a, Param::from(other_id.as_str())]).await?;
                if let Some(after) = load_row(db, &place, &SENDER, &other_id, false).await? {
                    log_change(&ctx, &SENDER, Some(other), &after);
                }
            }
        }
        db.query(
            "UPDATE email_senders SET display_name = $4, reply_to = $5, is_default = is_default OR $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), before_id.as_str(), next_name.as_str(), next_reply.clone(), make_default],
        )
        .await?;
        if let Some(after) = load_row(db, &place, &SENDER, &before_id, false).await? {
            log_change(&ctx, &SENDER, Some(&before), &after);
        }
    }
    if default == Some("mine") {
        let Some(user_id) = user_of(&ctx) else {
            return Err(forbidden("Only a User, or an agent acting for one, has a default sender of their own.", None).into());
        };
        let id = derived_id(&["email-user-default", &place.account_id, &place.sub_account_id, &user_id]);
        let mut was = load_row(db, &place, &USER_DEFAULT, &id, true).await?;
        if was.is_none() {
            let added = one(
                db,
                "INSERT INTO email_user_defaults (sub_account_id, account_id, id, user_id, sender_id) VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING RETURNING id",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), user_id.as_str(), before_id.as_str()],
            )
            .await?;
            if added.is_some() {
                if let Some(after) = load_row(db, &place, &USER_DEFAULT, &id, false).await? {
                    log_change(&ctx, &USER_DEFAULT, None, &after);
                }
            } else {
                was = load_row(db, &place, &USER_DEFAULT, &id, true).await?;
            }
        }
        if let Some(was) = was {
            if was.str("sender_id").as_deref() != Some(before_id.as_str()) || !was.value("deleted_at").is_null() {
                db.query(
                    "UPDATE email_user_defaults SET sender_id = $4, deleted_at = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), before_id.as_str()],
                )
                .await?;
                if let Some(after) = load_row(db, &place, &USER_DEFAULT, &id, false).await? {
                    log_change(&ctx, &USER_DEFAULT, Some(&was), &after);
                }
            }
        }
    }
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    let now = live_sender(db, &place, &before_id, false).await?.ok_or_else(|| Error::other("the sender went missing"))?;
    sender_reply(&ctx, db, &place, &now).await
}

async fn sender_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_sender(db, &place, str_of(&input, "id").unwrap_or_default(), true).await?.ok_or_else(not_found)?;
    let before_id = before.string("id");
    let (s, a) = p(&place);
    db.query("UPDATE email_senders SET deleted_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[s, a, Param::from(before_id.as_str()), Param::from(iso_ms(ctx.now()))]).await?;
    let after = load_row(db, &place, &SENDER, &before_id, false).await?.ok_or_else(|| Error::other("the sender went missing"))?;
    log_change(&ctx, &SENDER, Some(&before), &after);
    let domain = live_domain(db, &place, &before.string("domain_id"), false).await?;
    let mine = my_default_id(db, &place, user_of(&ctx).as_deref()).await?;
    Ok(sender_out(&after, domain.as_ref(), mine.as_deref()))
}

pub fn sender_tools() -> Vec<Tool> {
    let create = record_tool(Tool {
        name: "email-senders.create",
        title: "Add a sender address",
        description: "Adds a sender address on a domain this Sub-account has verified, with the name shown beside it, an optional Reply-To and photo. It is ready to send from at once.",
        input: z::object([
            ("address", z::string()),
            ("displayName", header_text().trim().min(1)),
            ("replyTo", z::string().optional()),
            ("photo", z::object([("fileName", z::string()), ("contentType", z::string()), ("contentBase64", z::string())]).optional()),
        ]),
        output: sender_schema(),
        tables: vec!["email_senders"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        examples: vec![json!({ "address": "hello@acme.example", "displayName": "Acme" })],
        handler: handler(sender_create),
        ..Tool::default()
    });
    let update = record_tool(Tool {
        name: "email-senders.update",
        title: "Change a sender address",
        description: "Changes a sender's name or Reply-To, or makes it a default: \"mine\" makes it the caller's own default, which anyone who may send in Conversations may do; \"sub-account\" makes it the Sub-account's, which needs the right to manage settings in Email. New email starts from the caller's own default, else the Sub-account's.",
        input: z::object([
            ("id", id()),
            ("displayName", header_text().trim().min(1).optional()),
            ("replyTo", z::string().nullable().optional()),
            ("default", z::enumeration(&["mine", "sub-account"]).optional()),
        ]),
        output: sender_schema(),
        tables: vec!["email_senders", "email_user_defaults"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "conversations", action: RoleAction::Send },
        examples: vec![json!({ "id": EXAMPLE_ID, "default": "mine" })],
        handler: handler(sender_update),
        ..Tool::default()
    });
    let remove = record_tool(Tool {
        name: "email-senders.delete",
        title: "Remove a sender address",
        description: "Removes a sender address. Undo brings it back with its name and photo.",
        input: z::object([("id", id())]),
        output: sender_schema(),
        tables: vec!["email_senders"],
        action_class: ActionClass::Reversible,
        permission: manage(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(sender_delete),
        ..Tool::default()
    });
    vec![create, update, remove]
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use base64::Engine;
use madops_base::context::{CallResult, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::kit::{ConnectionGate, NewProviderConnection, ensure_provider_connection, find_provider_connection};
use madops_base::record::{EXAMPLE_ID, Place, db_of, derived_id, forbidden, invalid, not_found, one, place_of, record_tool, row_iso, rows, uses_seen};
use madops_base::seams::engine::due_event;
use madops_base::shared::domain_name::{DOMAIN_NAME_MAX, DOMAIN_NAME_SOURCE, enter_host, is_domain_name, zone_of};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, handler};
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
use crate::tools::sending::pick_sender;
use madops_base::json::str_of;

fn sending_gate() -> ConnectionGate {
    ConnectionGate { add: "public.email_sending_connection_add".into(), change: "public.email_connection_change".into() }
}

const CAMPAIGNS_USING: &str = "email-campaigns.usage.find";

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

pub async fn ready_sender(db: &Db, place: &Place, user_id: Option<&str>) -> Result<Option<Row>, Error> {
    if let Some(preferred) = default_sender(db, place, user_id).await?
        && can_send(live_domain(db, place, &preferred.string("domain_id"), false).await?.as_ref())
    {
        return Ok(Some(preferred));
    }
    let (s, a) = p(place);
    one(
        db,
        "SELECT s.* FROM email_senders s JOIN email_domains d ON d.sub_account_id = s.sub_account_id AND d.account_id = s.account_id AND d.id = s.domain_id
     WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.deleted_at IS NULL AND d.deleted_at IS NULL AND d.status = 'verified' ORDER BY s.created_at, s.id LIMIT 1",
        &[s, a],
    )
    .await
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
    Ok(domains
        .iter()
        .map(|row| {
            let id = row.string("id");
            let senders: Vec<Value> = found.iter().filter(|s| s.string("domain_id") == id).map(|s| sender_out(s, Some(row), mine.as_deref())).collect();
            let zone = zone_of(&row.string("domain"));
            let mut records = row.value("records");
            for record in records.as_array_mut().into_iter().flatten() {
                record["enterHost"] = json!(enter_host(record["host"].as_str().unwrap_or(""), &zone));
            }
            json!({
                "id": id,
                "domain": row.value("domain"),
                "zone": zone,
                "replyDomain": row.value("reply_domain"),
                "status": row.value("status"),
                "canSend": can_send(Some(row)),
                "statusReason": row.value("status_reason"),
                "records": records,
                "senders": senders,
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
    if find_provider_connection(db, &name, &reference).await?.is_some() {
        return Ok(());
    }
    let secret = sending.signing_secret(&reference).await?;
    ensure_provider_connection(db, &NewProviderConnection { id: None, provider: name, reference, secrets: vec![secret] }, Some(&sending_gate())).await
}

fn domain_name() -> z::Schema {
    z::string().trim().max(DOMAIN_NAME_MAX).regex_flags(DOMAIN_NAME_SOURCE, "i", Some("Not a domain name: give one such as acme.example."))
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
    let records = advise_spf(deps.dns()?.as_ref(), records_for(&deps.zones(), &id, &name).as_array().map(Vec::as_slice).unwrap_or_default()).await;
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
    let _ = deps.confirm_domain(&name, &place.account_id, Some(&place.sub_account_id)).await;
    if let CallResult::Err(error) = call_tool(&ctx, EMAIL_CHANNEL_ACCOUNT, json!({ "channel": "email", "credentials": {} }), None).await? {
        return Err(pass_up(error));
    }
    let row = live_domain(db, &place, &id, false).await?.ok_or_else(|| Error::other("the new domain is missing"))?;
    log_change(&ctx, &DOMAIN, None, &row);
    domain_out(&ctx, db, &place, row).await
}

async fn carried_by_own_provider(db: &Db, place: &Place, id: &str) -> Result<bool, Error> {
    let (s, a) = p(place);
    let found = one(
        db,
        "SELECT 1 FROM platform_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'own-provider' AND deleted_at IS NULL
            AND data->>'kind' = 'email' AND data->>'status' <> 'disconnected' AND data->'domainIds' ? $3 LIMIT 1",
        &[s, a, Param::from(id)],
    )
    .await?;
    Ok(found.is_some())
}

async fn check_and_store(ctx: &Ctx, db: &Db, place: &Place, before: &Row, scheduled: bool) -> Result<Row, Error> {
    let deps = email();
    let before_status = before.string("status");
    let given = before.value("records").as_array().cloned().unwrap_or_default();
    let mut asked = given.clone();
    asked.iter_mut().for_each(|r| r["status"] = json!("pending"));
    let checked = check_records(deps.dns()?.as_ref(), &asked).await;
    let proven = !before.value("verified_at").is_null();
    let needed = |r: &Value| !proven || r["kind"] == "dkim";
    let taken = scheduled && before.str("status_reason").is_some_and(|r| r.starts_with("Another Sub-account verified"));
    let published = !taken && checked.iter().all(|r| r["status"] == "verified" || !needed(r) || before_status == "verified" && r["status"] == "pending");
    let records: Vec<Value> = checked.into_iter().zip(given).map(|(now, was)| if now["status"] == "pending" { was } else { now }).collect();
    let domain_name = before.string("domain");
    let own = proven && carried_by_own_provider(db, place, &before.string("id")).await?;
    let provider = if published && !own { deps.confirm_domain(&domain_name, &place.account_id, Some(&place.sub_account_id)).await? } else { json!({ "ready": true }) };
    let ready = provider.get("ready").and_then(Value::as_bool) == Some(true);
    let unreachable = !ready && provider.get("unreachable").and_then(Value::as_bool) == Some(true);
    let all = published && (ready || (before_status == "verified" && unreachable));
    let now = iso_ms(ctx.now());
    let status = if all {
        "verified"
    } else if proven {
        "failing"
    } else {
        "pending"
    };
    let reason = if all {
        None
    } else if taken || published && scheduled && unreachable && before_status != "pending" {
        before.str("status_reason")
    } else if published && !ready {
        provider.get("reason").and_then(Value::as_str).map(str::to_owned)
    } else {
        reason_of(&records.iter().filter(|r| needed(r)).cloned().collect::<Vec<_>>()).or_else(|| before.str("status_reason"))
    };
    let before_id = before.string("id");
    let missed_once = !before.value("rechecked_at").is_null();
    let doubted = before_status == "verified" && if missed_once { unreachable } else { !all };
    let unchanged = status == before_status && reason == before.str("status_reason") && Value::Array(records.clone()) == before.value("records");
    if scheduled && (doubted || unchanged) {
        let turn = if doubted { "rechecked_at = now()" } else { "held_since = NULL, rechecked_at = NULL" };
        let (s, a) = p(place);
        db.query(
            &format!("UPDATE email_domains SET checked_at = $4, {turn} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"),
            &[s, a, Param::from(before_id.as_str()), Param::from(now.as_str())],
        )
        .await?;
        return live_domain(db, place, &before_id, false).await?.ok_or_else(|| Error::other("the domain went missing"));
    }
    if all && before_status != "verified" && !scheduled {
        db.query("SELECT public.email_domain_take($1)", params![before_id.as_str()]).await?;
    }
    db.query(
        "UPDATE email_domains SET records = $4, status = $5, status_reason = $6, checked_at = $7, verified_at = CASE WHEN $8 THEN coalesce(verified_at, $7) ELSE verified_at END, held_since = NULL, rechecked_at = NULL, version = version + 1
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
    let after = check_and_store(&ctx, db, &place, &before, false).await?;
    domain_out(&ctx, db, &place, after).await
}

async fn recheck(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sql = format!(
        "SELECT id FROM email_domains WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND held_since IS NOT NULL
            AND (rechecked_at IS NULL OR rechecked_at < now() - interval '1 hour')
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
        db.query("SAVEPOINT domain_recheck", &[]).await?;
        match check_and_store(&ctx, db, &place, &before, true).await {
            Ok(after) => served += i64::from(after.str("status").as_deref() == Some("verified")),
            Err(error) => {
                if !matches!(&error, Error::Db(e) if e.constraint() == Some("email_domains_one_verified")) {
                    report_error(RECHECK_TOOL, &format!("{}: {error}", before.string("domain")));
                }
                db.query("ROLLBACK TO SAVEPOINT domain_recheck", &[]).await?;
                let (s, a) = p(&place);
                db.query(
                    "UPDATE email_domains SET held_since = CASE WHEN rechecked_at IS NOT NULL THEN held_since END, rechecked_at = now() + interval '1 hour' WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                    &[s, a, Param::from(id.as_str())],
                )
                .await?;
            }
        }
        db.query("RELEASE SAVEPOINT domain_recheck", &[]).await?;
    }
    let answer = json!({ "served": served, "waiting": ids.len() as i64 - served });
    Ok(if ctx.activity.recorded() { answer } else { kept(&ctx, answer) })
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
    Ok(json!({ "domains": domains_out(&ctx, db, &place, &found).await?, "sharedFrom": email().neutral_from().await?, "sendsFrom": pick_sender(json!({}), ctx.clone()).await?["from"] }))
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
    let campaigns: Vec<Value> = uses_seen(using)?.and_then(|data| data.get("campaigns").and_then(Value::as_array).cloned()).unwrap_or_default();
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
        description: "Reads a sending domain by its id or its name: its DNS records and their last check, whether it can send and why not, and its sender addresses.",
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
        description: "The Sub-account's sending domains, oldest first, each as email-domains.get reads it: its DNS records and their last check, whether it can send, and its sender addresses; and sharedFrom, the shared address email goes from while no domain of the Sub-account is verified.",
        input: z::object([]),
        output: z::object([("domains", z::array(domain_schema())), ("sharedFrom", z::string().describe("The address email goes from while no domain here is verified.")), ("sendsFrom", z::string().describe("The address your email goes from when none is picked."))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    let pick = record_tool(Tool {
        name: "email-senders.pick",
        title: "Read the address an email goes from",
        description: "For Conversations only: the address an email in a conversation goes from when none is picked: where their last email came in, else your default sender, else the business's.",
        input: z::object([("answers", z::array(id()).max(50).optional()), ("cameTo", z::array(z::string()).optional())]),
        output: z::object([("from", z::string())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "conversations", action: RoleAction::View },
        nested_in: Some(vec!["conversations.get"]),
        examples: vec![json!({ "cameTo": ["support@acme.example"] })],
        handler: handler(pick_sender),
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
        takes_away: TakesAway::Yes,
        permission: manage(),
        includes: vec![CAMPAIGNS_USING],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(remove),
        ..Tool::default()
    });
    let recheck = record_tool(Tool {
        name: RECHECK_TOOL,
        title: "Check held sending domains again",
        description: "For the platform's timers only: checks again every DNS record of this Sub-account's sending domains whose turn it is (up to 20 a run), as email-domains.verify does. One waiting for DNS is checked every ten minutes for a week, then daily; a failing one hourly; a verified one daily, and it stops sending only when two checks an hour apart both find its DKIM record gone or wrong, or our sending provider no longer confirming it. A lookup DNS doesn't answer, or a provider that can't be asked, changes nothing.",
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
    vec![create, verify, get, list, pick, remove, recheck]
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
        takes_away: TakesAway::Yes,
        permission: manage(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(sender_delete),
        ..Tool::default()
    });
    vec![create, update, remove]
}

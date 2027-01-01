// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError, WaitsFor};
use madops_base::js::{date_parse, truthy};
use madops_base::json::js_number;
use madops_base::record::merge::{MergeSpot, fill_merge_fields, merge_fields_in};
use madops_base::record::merge_fields::custom_values_for;
use madops_base::record::{Place, invalid, not_found};
use madops_base::secrets::secrets;
use madops_base::seams::engine::{ScheduledEventInput, schedule_event};
use madops_base::visit_source::tagged;
use madops_base::z::value_string;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::ad_bidding::{bidding_of, cpc_bid_of};
use crate::agents::hold_outside_agents;
use crate::marketing::common::MARKETING;
use crate::objects::{NeedsReconnect, ObjectKind, Remove, Row, change_row, field, id_of, iso_or_null, js_trim, keep_needs_reconnect, load_row, number, row_of, rows_of, sha256_hex, text, utf16_len};
use crate::providers::{Net, networks, reason_of};

pub const AD_TOKEN: &str = "marketing.ad-token";
pub const AD_SYNC_TOOL: &str = "ad-accounts.sync";
pub const AD_SYNC_EVERY_MS: i64 = 60 * 60_000;
const SAID_AHEAD_MS: i64 = 7 * 86_400_000;

pub static AD_ACCOUNT: ObjectKind = ObjectKind {
    json_arrays: &["pages"],
    ..ObjectKind::new(
        "ad-account",
        "ad_accounts",
        &[
            "network", "name", "external_ref", "currency", "time_zone", "pages", "default_page_ref", "status", "status_reason", "makes_ads", "own_credentials", "connected_by", "connected_at", "sync_campaigns",
            "dataset_ref",
        ],
        Remove::Values("{\"status\":\"disconnected\",\"status_reason\":\"The connection was undone.\"}"),
    )
};

pub static AD: ObjectKind = ObjectKind::new("ad", "ads", &["ad_account_id", "ad_set_id", "external_ref", "delivery", "delivery_reason", "lead_form_ref", "asked_change"], Remove::Values("{\"delivery\":\"draft\"}"));

#[derive(Clone)]
pub struct AdNets {
    pub all: Vec<Net>,
}

impl AdNets {
    pub fn get(&self, name: &str) -> Option<&Net> {
        self.all.iter().find(|n| n.name() == name)
    }
}

pub async fn ad_networks_of(ctx: &Ctx) -> Result<AdNets, Error> {
    Ok(AdNets { all: networks(ctx).ads.offered().await? })
}

pub async fn ad_networks_in(seams: &madops_base::seams::Seams) -> Result<AdNets, Error> {
    Ok(AdNets { all: crate::providers::networks_in(seams).ads.offered().await? })
}

pub fn str_or_null(value: &Value) -> Value {
    match value {
        Value::String(_) => value.clone(),
        _ => Value::Null,
    }
}

pub fn ad_account_out(nets: &AdNets, row: &Row) -> Value {
    let network = value_string(field(row, "network"));
    let status = match field(row, "status").as_str() {
        Some(s @ ("needs-reconnect" | "disconnected")) => s.to_owned(),
        _ => "connected".to_owned(),
    };
    json!({
        "id": id_of(row),
        "network": network,
        "networkLabel": nets.get(&network).map_or_else(|| network.clone(), Net::label),
        "name": value_string(field(row, "name")),
        "currency": value_string(field(row, "currency")),
        "timeZone": value_string(field(row, "time_zone")),
        "pages": if field(row, "pages").is_array() { field(row, "pages").clone() } else { json!([]) },
        "defaultPageRef": str_or_null(field(row, "default_page_ref")),
        "status": status,
        "statusReason": str_or_null(field(row, "status_reason")),
        "makesAds": makes_ads_of(row),
        "ownCredentials": field(row, "own_credentials").as_bool() == Some(true),
        "syncCampaigns": field(row, "sync_campaigns").as_bool() != Some(false),
        "datasetRef": str_or_null(field(row, "dataset_ref")),
        "connectedAt": iso_or_null(field(row, "connected_at")).unwrap_or_else(|| "1970-01-01T00:00:00.000Z".into()),
        "syncedAt": iso_or_null(field(row, "synced_at")),
    })
}

pub async fn settle_dataset(db: &Db, place: &Place, id: &str) -> Result<(), Error> {
    let params = [Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id)];
    db.execute("UPDATE ad_accounts SET dataset_settled = true WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND NOT dataset_settled", &params).await?;
    Ok(())
}

pub fn makes_ads_of(row: &Row) -> &'static str {
    match field(row, "makes_ads").as_str() {
        Some("no") => "no",
        Some("yes") => "yes",
        _ => "unverified",
    }
}

pub fn makes_ads_from(rights: &[String]) -> Option<&'static str> {
    let has = |r: &str| rights.iter().any(|x| x == r);
    if has("ads") {
        return Some("yes");
    }
    if has("ads-read") {
        return Some(if has("ads-unverified") { "unverified" } else { "no" });
    }
    None
}

pub fn refuse_read_only(network: &Net, account: &Row, path: &str) -> Result<(), Error> {
    if makes_ads_of(account) != "no" {
        return Ok(());
    }
    Err(ToolError::new(
        ErrorCode::InvalidInput,
        format!(
            "{} may only read ads on {}. Connect it again and sign in with the right to manage ads on it.",
            value_string(field(account, "name")),
            network.label()
        ),
    )
    .with_field(path, "Its sign-in may only read ads.")
    .into())
}

pub fn hold_ad_agents(ctx: &Ctx, nets: &AdNets, account: &Row) -> Result<(), ToolError> {
    let name = value_string(field(account, "network"));
    let network = nets.get(&name);
    hold_outside_agents(
        ctx,
        &network.map_or_else(|| name.clone(), Net::label),
        network.is_some_and(|n| n.bool_fact("closedToOutsideAgents")),
        field(account, "own_credentials").as_bool() == Some(true),
        Some("its ad tools"),
    )
}

pub async fn ad_account_here(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, id: &str, lock: bool) -> Result<Row, Error> {
    let Some(row) = load_row(db, place, &AD_ACCOUNT, id, lock).await? else { return Err(not_found().into()) };
    hold_ad_agents(ctx, nets, &row)?;
    Ok(row)
}

pub async fn connected_ad_accounts(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, lock: bool) -> Result<Vec<Row>, Error> {
    let sql = format!("SELECT * FROM ad_accounts WHERE sub_account_id = $1 AND account_id = $2 AND status = 'connected' ORDER BY connected_at, id {}", if lock { "FOR UPDATE" } else { "" });
    let found = rows_of(&db.query(&sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]).await?);
    Ok(found.into_iter().filter(|a| !closed_to_caller(ctx, nets, a)).collect())
}

pub fn closed_to_caller(ctx: &Ctx, nets: &AdNets, account: &Row) -> bool {
    hold_ad_agents(ctx, nets, account).is_err()
}

pub struct Connection {
    pub network: Net,
    pub token: String,
    pub ref_: String,
}

pub async fn connection(ctx: Option<&Ctx>, db: &Db, nets: &AdNets, account: &Row, write: bool) -> Result<Connection, Error> {
    if let Some(ctx) = ctx {
        hold_ad_agents(ctx, nets, account)?;
    }
    let name = value_string(field(account, "network"));
    let Some(network) = nets.get(&name).cloned() else {
        return Err(invalid("adAccountId", format!("{name} is not set up here any more.")).into());
    };
    if write {
        refuse_read_only(&network, account, "adAccountId")?;
    }
    link(db, network, account, false).await
}

pub const TAKES_LEADS: &str = "(a.status = 'connected' OR (a.status = 'needs-reconnect' AND a.network = 'meta-ads' AND a.token_secret_id IS NOT NULL AND EXISTS (SELECT 1 FROM social_grants g
  WHERE g.sub_account_id = a.sub_account_id AND g.account_id = a.account_id AND g.network = 'meta-ads-own' AND g.status = 'live' AND a.external_ref = ANY (g.refs))))";

pub async fn takes_leads(db: &Db, place: &Place, account: &Row) -> Result<bool, Error> {
    if field(account, "status").as_str() != Some("needs-reconnect") {
        return Ok(field(account, "status").as_str() == Some("connected"));
    }
    let sql = format!("SELECT 1 FROM ad_accounts a WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.id = $3 AND {TAKES_LEADS}");
    Ok(!db.query(&sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id_of(account))]).await?.is_empty())
}

pub async fn lead_connection(ctx: &Ctx, db: &Db, nets: &AdNets, account: &Row) -> Result<Connection, Error> {
    hold_ad_agents(ctx, nets, account)?;
    let name = value_string(field(account, "network"));
    let Some(network) = nets.get(&name).cloned() else {
        return Err(invalid("adAccountId", format!("{name} is not set up here any more.")).into());
    };
    link(db, network, account, true).await
}

async fn link(db: &Db, network: Net, account: &Row, for_leads: bool) -> Result<Connection, Error> {
    let status = field(account, "status").as_str();
    let open = status == Some("connected") || (for_leads && status == Some("needs-reconnect"));
    let token = match (open, field(account, "token_secret_id").as_str()) {
        (true, Some(secret_id)) => secrets::get(db, secret_id, AD_TOKEN).await?,
        _ => None,
    };
    let Some(token) = token else {
        let on = go_on_spending(&network.label());
        let mut error = ToolError::new(ErrorCode::InvalidInput, format!("{} needs to reconnect before anything goes to {}. {on}", value_string(field(account, "name")), network.label()))
            .with_fields(vec![FieldProblem::new("adAccountId", format!("It needs to reconnect. {on}"))]);
        error.waits_for = Some(WaitsFor { kind: AD_ACCOUNT.kind.into(), id: id_of(account) });
        return Err(error.into());
    };
    Ok(Connection { network, token, ref_: value_string(field(account, "external_ref")) })
}

fn go_on_spending(label: &str) -> String {
    format!("Ads already running there keep running and spending until someone pauses them in {label} itself.")
}

pub fn reconnect_key(id: &str) -> String {
    format!("ad-account-reconnect:ad-account:{id}")
}

static NOT_DIGIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^0-9]").expect("a fixed pattern"));

fn as_google(network: Option<&Net>) -> bool {
    network.is_some_and(|n| n.fact("hashesAsGoogle").as_bool() == Some(true))
}

pub fn email_hash(email: &Value, network: Option<&Net>) -> Option<String> {
    let mut email = js_trim(email.as_str()?).to_lowercase();
    if as_google(network)
        && let Some((name, domain @ ("gmail.com" | "googlemail.com"))) = email.rsplit_once('@')
    {
        email = format!("{}@{domain}", name.split('+').next().unwrap_or(name).replace('.', ""));
    }
    if email.is_empty() { None } else { Some(sha256_hex(&email)) }
}

pub fn phone_hash(phone: &Value, network: Option<&Net>) -> Option<String> {
    let digits = NOT_DIGIT.replace_all(phone.as_str()?, "");
    if digits.is_empty() { None } else { Some(sha256_hex(&if as_google(network) { format!("+{digits}") } else { digits.into_owned() })) }
}

const CLAIM_HOLDS: &str = "interval '2 minutes'";

pub async fn claim_row(ctx: &Ctx, db: &Db, place: &Place, table: &'static str, id: &str) -> Result<bool, Error> {
    let column = if table == "ads" { "publishing_at" } else { "sending_at" };
    let sql = format!(
        "UPDATE {table} SET {column} = clock_timestamp() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND ({column} IS NULL OR {column} < clock_timestamp() - {CLAIM_HOLDS}) RETURNING {column}::text AS at"
    );
    let taken = rows_of(&db.query(&sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id)]).await?);
    let Some(at) = taken.first().and_then(|r| r.get("at")).and_then(Value::as_str).map(str::to_owned) else { return Ok(false) };
    let place = place.clone();
    let id = id.to_owned();
    ctx.keep(Box::new(move |tx: Db| {
        Box::pin(async move {
            let sql = format!("UPDATE {table} SET {column} = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND {column} = $4::timestamptz");
            tx.query(&sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id.as_str()), Param::from(at.as_str())]).await?;
            Ok(())
        })
    }));
    Ok(true)
}

pub async fn claim_on_account(ctx: &Ctx, db: &Db, place: &Place, ad_account_id: &str, key: &str) -> Result<bool, Error> {
    let sql = format!(
        "UPDATE ad_accounts SET claimed_at = (SELECT coalesce(jsonb_object_agg(k, v), '{{}}'::jsonb) FROM jsonb_each_text(claimed_at) AS held (k, v) WHERE v::timestamptz >= clock_timestamp() - {CLAIM_HOLDS}) || jsonb_build_object($4::text, clock_timestamp()::text)
      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND coalesce((claimed_at ->> $4::text)::timestamptz < clock_timestamp() - {CLAIM_HOLDS}, true)
      RETURNING claimed_at ->> $4::text AS at"
    );
    let taken = rows_of(
        &db.query(&sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(ad_account_id), Param::from(key)])
            .await?,
    );
    let Some(at) = taken.first().and_then(|r| r.get("at")).and_then(Value::as_str).map(str::to_owned) else { return Ok(false) };
    let place = place.clone();
    let id = ad_account_id.to_owned();
    let key = key.to_owned();
    ctx.keep(Box::new(move |tx: Db| {
        Box::pin(async move {
            tx.query(
                "UPDATE ad_accounts SET claimed_at = claimed_at - $4::text WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND claimed_at ->> $4::text = $5",
                &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id.as_str()), Param::from(key.as_str()), Param::from(at.as_str())],
            )
            .await?;
            Ok(())
        })
    }));
    Ok(true)
}

pub const AD_ACCESS_TAKEN_BACK: &str = "ad-accounts.access-taken-back";

pub fn ad_account_revoked(ctx: &Ctx, place: &Place, nets: &AdNets, account: &Row, reason: &str) {
    let name = value_string(field(account, "network"));
    let label = nets.get(&name).map_or_else(|| name.clone(), Net::label);
    let why_label = label.clone();
    let why_reason = reason.to_owned();
    let events_reason = reason.to_owned();
    let sub = ctx.tenant.sub_account_id.clone();
    keep_needs_reconnect(
        ctx,
        place,
        &AD_ACCOUNT,
        account,
        NeedsReconnect {
            reason: reason.to_owned(),
            action: AD_ACCESS_TAKEN_BACK.into(),
            why: Box::new(move |after: &Row| format!("{why_label} took back our access to {}: {why_reason}", value_string(field(after, "name")))),
            events: Box::new(move |after: &Row| vec![reconnect_event(sub.as_deref(), &label, after, &events_reason)]),
        },
    );
}

fn reconnect_event(sub: Option<&str>, label: &str, account: &Row, reason: &str) -> BusinessEventInput {
    let detail = format!("{reason} {} Its figures stop updating until it is reconnected.", go_on_spending(label));
    ask_reconnect("marketing.ad-account.needs-reconnect", format!("{} needs to reconnect", value_string(field(account, "name"))), detail, sub, account, reason)
}

fn ask_reconnect(event: &str, title: String, detail: String, sub: Option<&str>, account: &Row, reason: &str) -> BusinessEventInput {
    let id = id_of(account);
    BusinessEventInput::new(
        event,
        crate::objects::obj(vec![
            ("adAccountId", json!(id)),
            ("reason", json!(reason)),
            (
                "attention",
                json!({
                    "key": reconnect_key(&id),
                    "kind": "ad-account-reconnect",
                    "title": title,
                    "detail": detail,
                    "about": { "kind": AD_ACCOUNT.kind, "id": id },
                    "fix": { "label": "Reconnect", "tool": "ad-accounts.connect", "input": { "network": value_string(field(account, "network")) }, "url": fix_page(sub, "settings/ad-accounts") },
                    "right": { "module": MARKETING, "action": "manage-settings" },
                }),
            ),
        ]),
    )
}

pub fn lost_page_key(id: &str) -> String {
    format!("ad-account-page-lost:ad-account:{id}")
}

pub fn sign_in_keys(id: &str) -> [String; 2] {
    [reconnect_key(id), lost_page_key(id)]
}

pub async fn leads_back(ctx: &Ctx, db: &Db, place: &Place, account: &Row) -> Result<(), Error> {
    if field(account, "status").as_str() != Some("connected") || field(account, "status_reason").is_null() {
        return Ok(());
    }
    change_row(ctx, db, place, &AD_ACCOUNT, account, &crate::objects::obj(vec![("status_reason", Value::Null)]), true).await?;
    let id = id_of(account);
    ctx.activity.event(BusinessEventInput::new("marketing.ad-account.leads-back", crate::objects::obj(vec![("adAccountId", json!(id)), ("attentionResolved", json!(lost_page_key(&id)))])));
    Ok(())
}

pub async fn leads_stopped(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, account: &Row, reason: &str) -> Result<(), Error> {
    if field(account, "status_reason").as_str() == Some(reason) {
        return Ok(());
    }
    if field(account, "status").as_str() == Some("connected") {
        let (after, _) = change_row(ctx, db, place, &AD_ACCOUNT, account, &crate::objects::obj(vec![("status_reason", json!(reason))]), true).await?;
        let title = format!("{} no longer gets the leads of every Page", value_string(field(&after, "name")));
        let mut event = ask_reconnect("marketing.ad-account.leads-stopped", title, reason.to_owned(), ctx.tenant.sub_account_id.as_deref(), &after, reason);
        event.data["attention"]["key"] = json!(lost_page_key(&id_of(&after)));
        ctx.activity.event(event);
        return Ok(());
    }
    let name = value_string(field(account, "network"));
    let label = nets.get(&name).map_or_else(|| name.clone(), Net::label);
    let (after, _) = change_row(ctx, db, place, &AD_ACCOUNT, account, &crate::objects::obj(vec![("status", json!("needs-reconnect")), ("status_reason", json!(reason))]), true).await?;
    ctx.activity.event(reconnect_event(ctx.tenant.sub_account_id.as_deref(), &label, &after, reason));
    Ok(())
}

pub fn tell_sign_in_ends(ctx: &Ctx, account: &Row, ends_at: Option<i64>) {
    let Some(ends_at) = ends_at else { return };
    let from = ends_at - SAID_AHEAD_MS;
    let last = iso_or_null(field(account, "synced_at")).or_else(|| iso_or_null(field(account, "connected_at"))).and_then(|at| madops_base::js::date_parse(&at)).unwrap_or(0);
    if ctx.now() < from || ctx.now() >= ends_at || last >= from {
        return;
    }
    let day = madops_base::shared::words::long_date("en", ends_at);
    let name = value_string(field(account, "name"));
    let reason = format!("The Facebook sign-in behind {name} ends on {day}, as it does after about 60 days.");
    let detail = format!("{reason} Sign in again before then, so its ads and figures stay up to date.");
    ctx.activity.event(ask_reconnect("marketing.ad-account.sign-in-ends", format!("Sign in to Facebook again for {name}"), detail, ctx.tenant.sub_account_id.as_deref(), account, &reason));
}

pub fn refused_by(ctx: &Ctx, place: &Place, nets: &AdNets, account: &Row, answer: &Value, path: &str) -> Error {
    let label = nets.get(&value_string(field(account, "network"))).map_or_else(|| "The network".to_owned(), Net::label);
    let reason = reason_of(answer);
    if truthy(&answer["revoked"]) {
        ad_account_revoked(ctx, place, nets, account, &reason);
        let mut error = ToolError::new(ErrorCode::InvalidInput, format!("{label} took back our access to {}: {reason} An Admin must connect it again. {}", value_string(field(account, "name")), go_on_spending(&label)))
            .with_fields(vec![FieldProblem::new(path, reason.clone())]);
        error.waits_for = Some(WaitsFor { kind: AD_ACCOUNT.kind.into(), id: id_of(account) });
        return error.into();
    }
    invalid(path, format!("{label} refused: {reason}")).into()
}

pub async fn read_whole_next(db: &Db, place: &Place, ad_account_id: &str) -> Result<(), Error> {
    db.query(
        "UPDATE ad_accounts SET levels_read_at = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(ad_account_id)],
    )
    .await?;
    Ok(())
}

pub async fn keep_ad_sync(db: &Db, ctx: &Ctx, ad_account_id: &str, at: Option<i64>) -> Result<(), Error> {
    let now = ctx.now();
    schedule_ad_sync(db, ad_account_id, now, at.unwrap_or(now + AD_SYNC_EVERY_MS)).await
}

pub async fn schedule_ad_sync(db: &Db, ad_account_id: &str, now: i64, at: i64) -> Result<(), Error> {
    schedule_ad_sync_with(db, ad_account_id, now, at, Map::new()).await
}

pub async fn schedule_ad_sync_with(db: &Db, ad_account_id: &str, now: i64, at: i64, mut more: Map<String, Value>) -> Result<(), Error> {
    more.insert("adAccountId".into(), json!(ad_account_id));
    schedule_event(
        db,
        &ScheduledEventInput {
            data: Some(more),
            now: Some(now),
            tool: Some(AD_SYNC_TOOL.into()),
            ..ScheduledEventInput::new(format!("{AD_SYNC_TOOL}:{ad_account_id}"), "ad-accounts.sync-due", at)
        },
    )
    .await
}

pub async fn schedule_pick_end(db: &Db, pending: &str, now: i64, at: i64) -> Result<(), Error> {
    schedule_event(
        db,
        &ScheduledEventInput {
            data: Some(crate::objects::obj(vec![("pending", json!(pending))])),
            now: Some(now),
            tool: Some(AD_SYNC_TOOL.into()),
            ..ScheduledEventInput::new(format!("{AD_SYNC_TOOL}:{pending}"), "ad-accounts.sync-due", at)
        },
    )
    .await
}

fn put(out: &mut Map<String, Value>, key: &str, value: Value) {
    out.insert(key.into(), value);
}

pub fn lead_form_of(given: &Value) -> Value {
    let Some(given) = given.as_object() else { return Value::Null };
    let mut out = Map::new();
    put(&mut out, "name", given.get("name").cloned().unwrap_or(Value::Null));
    put(&mut out, "questions", given.get("questions").cloned().unwrap_or_else(|| json!([])));
    put(&mut out, "consentWording", given.get("consentWording").cloned().unwrap_or(Value::Null));
    for key in ["businessName", "callToAction", "formType", "greeting"] {
        if let Some(v) = given.get(key) {
            put(&mut out, key, v.clone());
        }
    }
    if let Some(policy) = given.get("privacyPolicy") {
        let value = match policy {
            Value::Null => Value::Null,
            p => json!({ "url": p["url"], "linkText": p.get("linkText").cloned().unwrap_or(Value::Null) }),
        };
        put(&mut out, "privacyPolicy", value);
    }
    if let Some(thanks) = given.get("thankYou") {
        let value = match thanks {
            Value::Null => Value::Null,
            Value::Object(t) => {
                let mut t = t.clone();
                let link = t.get("link").cloned().unwrap_or(Value::Null);
                t.insert("link".into(), link);
                Value::Object(t)
            }
            other => other.clone(),
        };
        put(&mut out, "thankYou", value);
    }
    Value::Object(out)
}

fn strings_of(value: &Value) -> Vec<Value> {
    value.as_array().map(|a| a.iter().map(|v| json!(value_string(v))).collect()).unwrap_or_default()
}

pub fn ad_content_of(row: &Row) -> Value {
    let empty = json!({});
    let c = match field(row, "content") {
        Value::Null => &empty,
        other => other,
    };
    let budget = match &c["budget"] {
        Value::Null => &empty,
        other => other,
    };
    let mut creatives = Map::new();
    if let Some(all) = c["creatives"].as_object() {
        for (placement, v) in all {
            let mut one = Map::new();
            put(&mut one, "headline", json!(text(&v["headline"])));
            put(&mut one, "text", json!(text(&v["text"])));
            put(&mut one, "mediaUrl", str_or_null(&v["mediaUrl"]));
            put(&mut one, "link", str_or_null(&v["link"]));
            put(&mut one, "callToAction", str_or_null(&v["callToAction"]));
            for key in ["moreHeadlines", "moreTexts", "descriptions"] {
                if v[key].is_array() {
                    put(&mut one, key, Value::Array(strings_of(&v[key])));
                }
            }
            if let Some(cards) = v["cards"].as_array() {
                let cards: Vec<Value> = cards.iter().map(|k| json!({ "mediaUrl": str_or_null(&k["mediaUrl"]), "headline": text(&k["headline"]), "description": str_or_null(&k["description"]), "link": str_or_null(&k["link"]) })).collect();
                put(&mut one, "cards", Value::Array(cards));
            }
            creatives.insert(placement.clone(), Value::Object(one));
        }
    }
    let amount = match &budget["amountMicros"] {
        Value::Null => 0.0,
        other => number(other),
    };
    let mut out = Map::new();
    put(&mut out, "adAccountId", json!(text(&c["adAccountId"])));
    put(&mut out, "objective", json!(text(&c["objective"])));
    put(&mut out, "pageRef", str_or_null(&c["pageRef"]));
    put(&mut out, "budget", json!({ "kind": if budget["kind"].as_str() == Some("lifetime") { "lifetime" } else { "daily" }, "amountMicros": crate::objects::js_number_value(amount) }));
    put(&mut out, "audienceId", str_or_null(&c["audienceId"]));
    put(&mut out, "creatives", Value::Object(creatives));
    put(&mut out, "leadForm", if c["leadForm"].is_object() { stored_lead_form(&c["leadForm"]) } else { Value::Null });
    if c["leadFormRef"].is_string() {
        put(&mut out, "leadFormRef", c["leadFormRef"].clone());
    }
    Value::Object(out)
}

fn stored_lead_form(form: &Value) -> Value {
    let mut out = Map::new();
    put(&mut out, "name", json!(text(&form["name"])));
    put(&mut out, "questions", Value::Array(strings_of(&form["questions"])));
    put(&mut out, "consentWording", str_or_null(&form["consentWording"]));
    if matches!(form["formType"].as_str(), Some("higher-intent" | "more-volume")) {
        put(&mut out, "formType", form["formType"].clone());
    }
    if form["businessName"].is_string() {
        put(&mut out, "businessName", form["businessName"].clone());
    }
    for key in ["callToAction", "greeting", "privacyPolicy", "thankYou"] {
        if let Some(v) = form.get(key) {
            put(&mut out, key, v.clone());
        }
    }
    Value::Object(out)
}

pub fn problem(out: &mut Vec<Value>, path: String, message: String) {
    out.push(json!({ "path": path, "message": message }));
}

fn limits_of(value: &Value) -> Option<(f64, f64)> {
    value.as_object().map(|v| (number(&v["min"]), number(&v["max"])))
}

fn list_text(value: &Value) -> String {
    value.as_array().map(|a| a.iter().map(value_string).collect::<Vec<_>>().join(", ")).unwrap_or_default()
}

fn includes(list: &Value, item: &str) -> bool {
    list.as_array().is_some_and(|a| a.iter().any(|v| v.as_str() == Some(item)))
}

fn n(value: f64) -> String {
    js_number(value)
}

pub fn has_keywords(targeting: &Value) -> bool {
    targeting["keywords"].as_array().is_some_and(|all| all.iter().any(|k| k["negative"].as_bool() != Some(true)))
}

pub fn check_ad(content: &Value, rules: &Value, starts_at: Option<&str>, ends_at: Option<&str>, now: i64, targeting: Option<&Value>) -> Vec<Value> {
    let mut out = Vec::new();
    let objective = value_string(&content["objective"]);
    if !includes(&rules["objectives"], &objective) {
        problem(&mut out, "objective".into(), format!("The network takes the objectives {}.", list_text(&rules["objectives"])));
    }
    let max_headline = number(&rules["maxHeadline"]);
    let max_text = number(&rules["maxText"]);
    for placement in rules["placements"].as_array().cloned().unwrap_or_default() {
        let placement = value_string(&placement);
        let creative = content["creatives"].get(&placement).filter(|c| !c.is_null());
        let Some(creative) = creative.filter(|c| !js_trim(&text(&c["headline"])).is_empty() && !js_trim(&text(&c["text"])).is_empty()) else {
            problem(&mut out, format!("creatives.{placement}"), format!("The {placement} placement has no creative: give it a headline and text."));
            continue;
        };
        let headline = text(&creative["headline"]);
        let body = text(&creative["text"]);
        if utf16_len(&headline) as f64 > max_headline {
            problem(&mut out, format!("creatives.{placement}.headline"), format!("The {placement} headline is {} characters; the network takes {}.", utf16_len(&headline), n(max_headline)));
        }
        if utf16_len(&body) as f64 > max_text {
            problem(&mut out, format!("creatives.{placement}.text"), format!("The {placement} text is {} characters; the network takes {}.", utf16_len(&body), n(max_text)));
        }
        let one = (1.0, 1.0);
        for (field_name, key, max) in [("moreHeadlines", "headlines", max_headline), ("moreTexts", "texts", max_text)] {
            let more: Vec<String> = creative[field_name].as_array().map(|a| a.iter().map(text).collect()).unwrap_or_default();
            let limits = limits_of(&rules[key]).unwrap_or(one);
            let count = 1 + more.iter().filter(|m| !js_trim(m).is_empty()).count();
            if (count as f64) < limits.0 {
                problem(&mut out, format!("creatives.{placement}.{field_name}"), format!("The {placement} creative has {count} {key}; the network needs {}.", n(limits.0)));
            }
            if (count as f64) > limits.1 {
                problem(&mut out, format!("creatives.{placement}.{field_name}"), format!("The {placement} creative has {count} {key}; the network takes {}.", n(limits.1)));
            }
            for (i, m) in more.iter().enumerate() {
                if utf16_len(m) as f64 > max {
                    problem(&mut out, format!("creatives.{placement}.{field_name}.{i}"), format!("That one is {} characters; the network takes {}.", utf16_len(m), n(max)));
                }
            }
        }
        if rules["needsLink"].as_bool() == Some(true) && text(&creative["link"]).is_empty() {
            problem(&mut out, format!("creatives.{placement}.link"), format!("The {placement} creative needs a link: where the ad sends people."));
        }
        let all_descriptions: Vec<String> = creative["descriptions"].as_array().map(|a| a.iter().map(text).collect()).unwrap_or_default();
        let descriptions: Vec<&String> = all_descriptions.iter().filter(|d| !js_trim(d).is_empty()).collect();
        let rule = rules.get("descriptions");
        if !descriptions.is_empty() && rule.is_none() {
            problem(&mut out, format!("creatives.{placement}.descriptions"), "The network takes no descriptions; leave them out.".into());
        }
        if let Some(limits) = rule {
            let (min, max, max_length) = (number(&limits["min"]), number(&limits["max"]), number(&limits["maxLength"]));
            if (descriptions.len() as f64) < min {
                problem(&mut out, format!("creatives.{placement}.descriptions"), format!("The {placement} creative has {} descriptions; the network needs {}.", descriptions.len(), n(min)));
            }
            if (descriptions.len() as f64) > max {
                problem(&mut out, format!("creatives.{placement}.descriptions"), format!("The {placement} creative has {} descriptions; the network takes {}.", descriptions.len(), n(max)));
            }
            for (i, d) in all_descriptions.iter().enumerate() {
                if utf16_len(d) as f64 > max_length {
                    problem(&mut out, format!("creatives.{placement}.descriptions.{i}"), format!("That one is {} characters; the network takes {}.", utf16_len(d), n(max_length)));
                }
            }
        }
        let cards = creative["cards"].as_array().cloned().unwrap_or_default();
        if !cards.is_empty() {
            match rules.get("carousel") {
                None => problem(&mut out, format!("creatives.{placement}.cards"), "The network takes no carousel; give one picture.".into()),
                Some(carousel) => {
                    let (min, max) = (number(&carousel["min"]), number(&carousel["max"]));
                    if (cards.len() as f64) < min || (cards.len() as f64) > max {
                        problem(&mut out, format!("creatives.{placement}.cards"), format!("A carousel there takes {} to {} cards; this one has {}.", n(min), n(max), cards.len()));
                    }
                }
            }
            for (i, card) in cards.iter().enumerate() {
                let headline = text(&card["headline"]);
                if utf16_len(&headline) as f64 > max_headline {
                    problem(&mut out, format!("creatives.{placement}.cards.{i}.headline"), format!("The card's headline is {} characters; the network takes {}.", utf16_len(&headline), n(max_headline)));
                }
                if card.get("mediaUrl") == Some(&Value::Null) {
                    problem(&mut out, format!("creatives.{placement}.cards.{i}.mediaUrl"), "Each card needs a picture.".into());
                }
            }
        }
        if let Some(calls) = rules.get("callsToAction")
            && let Some(call) = creative.get("callToAction").filter(|c| !c.is_null())
            && !includes(calls, &value_string(call))
        {
            problem(&mut out, format!("creatives.{placement}.callToAction"), format!("The network takes the calls to action {}.", list_text(calls)));
        }
    }
    let min_daily = number(&rules["minDailyBudgetMicros"]);
    let kind = content["budget"]["kind"].as_str().unwrap_or_default();
    if !kind.is_empty() && number(&content["budget"]["amountMicros"]) < min_daily {
        problem(&mut out, "budget.amountMicros".into(), format!("The {kind} budget is below the network's least of {}.", n(min_daily / 1_000_000.0)));
    }
    if includes(&rules["leadObjectives"], &objective) && content["leadForm"].is_null() && content.get("leadFormRef").is_none_or(Value::is_null) {
        problem(&mut out, "leadForm".into(), format!("The {objective} objective needs a lead form: make one, or name one of the page's (leadFormRef)."));
    }
    if starts_at.is_none() {
        problem(&mut out, "startsAt".into(), "The ad needs a start date.".into());
    }
    if let (Some(ends), Some(starts)) = (ends_at, starts_at)
        && let (Some(e), Some(s)) = (date_parse(ends), date_parse(starts))
        && e <= s
    {
        problem(&mut out, "endsAt".into(), "The ad ends before it starts.".into());
    }
    if let Some(ends) = ends_at
        && date_parse(ends).is_some_and(|e| e <= now)
    {
        problem(&mut out, "endsAt".into(), "The end date has passed.".into());
    }
    if kind == "lifetime" && ends_at.is_none() {
        problem(&mut out, "endsAt".into(), "A lifetime budget needs an end date.".into());
    }
    if rules["needsCountries"].as_bool() == Some(true) && targeting.is_some_and(|t| t["countries"].as_array().is_none_or(Vec::is_empty)) {
        problem(&mut out, "targeting.countries".into(), "Its Ad set needs at least one country to reach.".into());
    }
    if rules["search"].as_bool() == Some(true) && targeting.is_some_and(|t| !has_keywords(t)) {
        problem(&mut out, "targeting.keywords".into(), "Its Ad set needs at least one keyword: a search ad is shown only to people who search for one.".into());
    }
    out
}

fn marked_creatives(creatives: &Value, network: &Net, ad_id: &str) -> Value {
    let source = network.fact("utmSource").as_str().map(|s| ("utm_source", s));
    let tags: Vec<(&str, &str)> = source.into_iter().chain([("utm_medium", "paid"), ("utm_id", ad_id)]).collect();
    let mark = |at: &mut Value| {
        if let Some(link) = at.get("link").and_then(Value::as_str).filter(|l| !l.is_empty()) {
            at["link"] = json!(tagged(link, &tags));
        }
    };
    let mut out = creatives.clone();
    for creative in out.as_object_mut().into_iter().flat_map(|all| all.values_mut()) {
        mark(creative);
        creative.get_mut("cards").and_then(Value::as_array_mut).into_iter().flatten().for_each(mark);
    }
    out
}

pub async fn sent_creatives(ctx: &Ctx, creatives: &Value, network: &Net, ad_id: &str) -> Result<Value, Error> {
    Ok(marked_creatives(&filled_creatives(ctx, creatives).await?, network, ad_id))
}

async fn filled_creatives(ctx: &Ctx, creatives: &Value) -> Result<Value, Error> {
    let mut texts: Vec<String> = Vec::new();
    let all = creatives.as_object().cloned().unwrap_or_default();
    for c in all.values() {
        texts.push(text(&c["headline"]));
        texts.push(text(&c["text"]));
        for key in ["moreHeadlines", "moreTexts", "descriptions"] {
            if let Some(list) = c[key].as_array() {
                texts.extend(list.iter().map(text));
            }
        }
        for card in c["cards"].as_array().cloned().unwrap_or_default() {
            texts.push(text(&card["headline"]));
            texts.push(card.get("description").filter(|d| !d.is_null()).map(text).unwrap_or_default());
        }
    }
    let used = merge_fields_in(&texts.join("\n"));
    if used.is_empty() {
        return Ok(creatives.clone());
    }
    let value = custom_values_for(ctx, &used).await?;
    if let Some(unknown) = used.iter().find(|f| value(f, None).is_none()) {
        return Err(invalid("creatives", format!("{{{{ {unknown} }}}} fills nothing in an ad, which everyone sees: use the Sub-account's custom values instead.")).into());
    }
    let fill = |t: &str| fill_merge_fields(t, &|f: &str, spot: &MergeSpot| value(f, Some(spot)), MergeSpot::default());
    let fill_list = |v: &Value| Value::Array(v.as_array().map(|a| a.iter().map(|t| json!(fill(&text(t)))).collect()).unwrap_or_default());
    let mut out = Map::new();
    for (placement, c) in all {
        let mut one = c.as_object().cloned().unwrap_or_default();
        one.insert("headline".into(), json!(fill(&text(&c["headline"]))));
        one.insert("text".into(), json!(fill(&text(&c["text"]))));
        for key in ["moreHeadlines", "moreTexts", "descriptions"] {
            if c.get(key).is_some() {
                one.insert(key.into(), fill_list(&c[key]));
            }
        }
        if let Some(cards) = c.get("cards") {
            let cards: Vec<Value> = cards
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|k| {
                    let mut card = k.as_object().cloned().unwrap_or_default();
                    card.insert("headline".into(), json!(fill(&text(&k["headline"]))));
                    let description = if k.get("description") == Some(&Value::Null) { Value::Null } else { json!(fill(&text(&k["description"]))) };
                    card.insert("description".into(), description);
                    Value::Object(card)
                })
                .collect();
            one.insert("cards".into(), Value::Array(cards));
        }
        out.insert(placement, Value::Object(one));
    }
    Ok(Value::Object(out))
}

pub fn campaign_keywords(row: &Row) -> Value {
    if field(row, "negative_keywords").is_array() { field(row, "negative_keywords").clone() } else { json!([]) }
}

pub struct Levels<'a> {
    pub campaign: &'a Row,
    pub set: &'a Row,
}

pub fn spec_of(campaign: &Row, content: &Value, currency: &str, audience_ref: Option<&str>, now_iso: &str, levels: Levels<'_>, targeting: &Value) -> Value {
    let mut budget = content["budget"].as_object().cloned().unwrap_or_default();
    budget.insert("currency".into(), json!(currency));
    let cpc = cpc_bid_of(levels.set);
    let starts = iso_or_null(field(levels.set, "starts_at")).or_else(|| iso_or_null(field(campaign, "scheduled_at")));
    let ref_of = |row: &Row| str_or_null(field(row, "external_ref"));
    let starts_at = match &starts {
        Some(s) if date_parse(s).zip(date_parse(now_iso)).is_some_and(|(a, b)| a > b) => s.clone(),
        _ => now_iso.to_owned(),
    };
    let or_default = |v: String, d: &str| if v.is_empty() { d.to_owned() } else { v };
    let mut campaign_level = Map::new();
    if truthy(field(levels.campaign, "bidding")) {
        campaign_level.insert("bidding".into(), bidding_of(levels.campaign));
    }
    campaign_level.insert("negativeKeywords".into(), campaign_keywords(levels.campaign));
    campaign_level.insert("key".into(), json!(id_of(levels.campaign)));
    campaign_level.insert("ref".into(), ref_of(levels.campaign));
    campaign_level.insert("name".into(), json!(or_default(text(field(levels.campaign, "name")), "Ad campaign")));
    let mut set_level = Map::new();
    if let Some(cpc) = cpc {
        set_level.insert("cpcBidMicros".into(), crate::objects::js_number_value(cpc));
    }
    set_level.insert("key".into(), json!(id_of(levels.set)));
    set_level.insert("ref".into(), ref_of(levels.set));
    set_level.insert("name".into(), json!(or_default(text(field(levels.set, "name")), "Ad set")));
    json!({
        "key": id_of(campaign),
        "name": or_default(text(field(campaign, "name")), "Ad"),
        "objective": content["objective"],
        "pageRef": content["pageRef"],
        "budget": budget,
        "startsAt": starts_at,
        "endsAt": iso_or_null(field(levels.set, "ends_at")),
        "audienceRef": audience_ref,
        "creatives": content["creatives"],
        "leadForm": content["leadForm"],
        "campaign": campaign_level,
        "adSet": set_level,
        "targeting": targeting,
        "leadFormRef": content.get("leadFormRef").cloned().unwrap_or(Value::Null),
        "budgetAt": if field(levels.campaign, "budget_at").as_str() == Some("ad-set") { "ad-set" } else { "campaign" },
        "shareBudget": field(levels.campaign, "share_budget").as_bool() == Some(true),
        "specialAdCategories": if field(levels.campaign, "special_ad_categories").is_array() { field(levels.campaign, "special_ad_categories").clone() } else { json!([]) },
        "instagramRef": str_or_null(field(levels.set, "instagram_ref")),
        "conversionLocation": str_or_null(field(levels.set, "conversion_location")),
        "placements": if field(levels.set, "placements").is_array() { field(levels.set, "placements").clone() } else { Value::Null },
    })
}

pub fn status_of_delivery(delivery: &str) -> &'static str {
    match delivery {
        "rejected" => "failed",
        "paused" => "paused",
        "draft" => "draft",
        _ => "published",
    }
}

pub async fn ad_row(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let sql = format!("SELECT * FROM ads WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" });
    Ok(db.query(&sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id)]).await?.first().map(row_of))
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use madops_base::context::{BusinessEventInput, CallResult, Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, NeedsPerson, ToolError};
use madops_base::json::{iso_ms, stringify};
use madops_base::record::schemas::ID;
use madops_base::record::smart_lists::load_smart_list;
use madops_base::record::state::find_records;
use madops_base::record::access::user_sees_record;
use madops_base::record::{EXAMPLE_ID, Place, acting_user, asked_selection, db_of, invalid, keep_asked_selection, not_found, place_of, record_tool};
use madops_base::seams::engine::{DueEvent, ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, PerformedAction, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z::{self, value_string};
use regex::Regex;
use serde_json::{Value, json};

use crate::marketing::ads::common::{AD_ACCOUNT, AdNets, ad_account_here, ad_account_revoked, ad_networks_of, claim_on_account, claim_row, connection, makes_ads_of, refused_by};
use crate::marketing::ads::sync::{answer_json, threw};
use crate::marketing::common::instant;
use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, js_number_value, js_trim, load_row, log_change, number, obj, principal_of, row_of, rows_of, same_stored, sha256_hex, text};
use crate::outside::{Answer, again, never_again, outside};
use crate::providers::Net;

pub static AUDIENCE: ObjectKind = ObjectKind {
    stamped: true,
    ..ObjectKind::new("ad-audience", "ad_audiences", &["ad_account_id", "name", "smart_list_id", "source", "external_ref", "status", "status_reason", "size", "lookalike", "deleted_at"], Remove::Trash)
};

pub const AUDIENCE_SYNC_DUE: &str = "ad-audiences.refresh";
const DAY_MS: i64 = 86_400_000;
const CONTACTS_LIST: &str = "contacts.list";
const CONSENT: &str = "consent.check.many";
const CONSENT_BATCH: usize = 1000;
const NEVER_TWICE: &str = "the ad network keeps no key of ours for a new audience, so one sent again would be made twice";

fn js_string(v: Option<&Value>) -> String {
    v.map_or_else(|| "undefined".to_owned(), value_string)
}

fn audience_out(row: &Row) -> Value {
    let look = field(row, "lookalike");
    let status = field(row, "status").as_str();
    let source = field(row, "source");
    json!({
        "id": id_of(row),
        "adAccountId": value_string(field(row, "ad_account_id")),
        "name": text(field(row, "name")),
        "smartListId": field(row, "smart_list_id").as_str().map_or(Value::Null, |s| json!(s)),
        "source": if source.is_object() || source.is_array() { source.clone() } else { Value::Null },
        "status": match status { Some("ready") => "ready", Some("failed") => "failed", _ => "pending" },
        "statusReason": field(row, "status_reason").as_str().map_or(Value::Null, |s| json!(s)),
        "size": js_number_value(match field(row, "size") { Value::Null => 0.0, v => number(v) }),
        "lookalike": match look.get("ref").and_then(Value::as_str) {
            Some(r) => json!({ "country": js_string(look.get("country")), "percent": js_number_value(look.get("percent").map_or(f64::NAN, number)), "ref": r }),
            None => Value::Null,
        },
        "syncedAt": iso_or_null(field(row, "synced_at")),
    })
}

static NOT_DIGIT: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| Regex::new(r"[^0-9]").expect("a fixed pattern"));

fn email_hash(email: &Value) -> Option<String> {
    let e = email.as_str()?;
    let trimmed = js_trim(e);
    if trimmed.is_empty() { None } else { Some(sha256_hex(&trimmed.to_lowercase())) }
}

fn phone_hash(phone: &Value) -> Option<String> {
    let digits = NOT_DIGIT.replace_all(phone.as_str()?, "").into_owned();
    if digits.is_empty() { None } else { Some(sha256_hex(&digits)) }
}

async fn allowed_on(ctx: &Ctx, contact_ids: &[String], channel: &str) -> Result<HashSet<String>, Error> {
    let mut allowed = HashSet::new();
    for batch in contact_ids.chunks(CONSENT_BATCH) {
        let CallResult::Ok { data, .. } = ctx.tools().call(CONSENT, json!({ "contactIds": batch, "channel": channel, "purpose": "marketing" })).await? else { continue };
        for d in data["decisions"].as_array().cloned().unwrap_or_default() {
            if d["allowed"].as_bool() == Some(true) {
                allowed.insert(value_string(&d["contactId"]));
            }
        }
    }
    Ok(allowed)
}

#[derive(Clone)]
struct Member {
    contact_id: String,
    email: Option<String>,
    phone: Option<String>,
}

impl Member {
    fn person(&self) -> Value {
        json!({ "emailSha256": self.email, "phoneSha256": self.phone })
    }
}

type Known = HashMap<String, (Value, Value)>;

fn smart_list_missing() -> Error {
    ToolError { fields: Some(vec![FieldProblem { path: "smartListId".into(), message: "Not found.".into() }]), ..ToolError::new(ErrorCode::NotFound, "Not found.") }.into()
}

async fn list_contacts(ctx: &Ctx, smart_list_id: &str) -> Result<(Known, Vec<String>), Error> {
    let mut out: Known = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut ask = json!({ "smartListId": smart_list_id, "limit": 500, "count": false });
        if let Some(c) = &cursor {
            ask["cursor"] = json!(c);
        }
        let page = match ctx.tools().call(CONTACTS_LIST, ask).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) if error.code == ErrorCode::NotFound => return Err(smart_list_missing()),
            CallResult::Err(error) => return Err(error.into()),
        };
        for c in page["contacts"].as_array().cloned().unwrap_or_default() {
            let id = value_string(&c["id"]);
            if !out.contains_key(&id) {
                order.push(id.clone());
            }
            out.insert(id, (c.get("email").cloned().unwrap_or(Value::Null), c.get("phone").cloned().unwrap_or(Value::Null)));
        }
        cursor = page["cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    Ok((out, order))
}

async fn members_of(ctx: &Ctx, ids: &[String], known: &Known) -> Result<Vec<Member>, Error> {
    let mut sorted = ids.to_vec();
    sorted.sort();
    let mut people = Vec::new();
    for id in sorted {
        let Some((email, phone)) = known.get(&id) else { continue };
        let (email, phone) = (email_hash(email), phone_hash(phone));
        if email.is_none() && phone.is_none() {
            continue;
        }
        people.push(Member { contact_id: id, email, phone });
    }
    let with_email: Vec<String> = people.iter().filter(|m| m.email.is_some()).map(|m| m.contact_id.clone()).collect();
    let by_email = allowed_on(ctx, &with_email, "email").await?;
    let with_phone: Vec<String> = people.iter().filter(|m| m.phone.is_some()).map(|m| m.contact_id.clone()).collect();
    let by_sms = allowed_on(ctx, &with_phone, "sms").await?;
    Ok(people.into_iter().filter(|m| by_email.contains(&m.contact_id) || by_sms.contains(&m.contact_id)).collect())
}

async fn keep_members(db: &Db, place: &Place, audience_id: &str, members: &[Member]) -> Result<(), Error> {
    let ids: Vec<String> = members.iter().map(|m| m.contact_id.clone()).collect();
    db.query(
        "UPDATE ad_audience_members SET email_sha256 = NULL, phone_sha256 = NULL, left_at = coalesce(left_at, now())
      WHERE sub_account_id = $1 AND account_id = $2 AND audience_id = $3 AND NOT (contact_id = ANY ($4::uuid[]))",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(audience_id), Param::array(&ids)],
    )
    .await?;
    for m in members {
        db.query(
            "INSERT INTO ad_audience_members (sub_account_id, account_id, audience_id, contact_id, email_sha256, phone_sha256, left_at) VALUES ($1, $2, $3, $4, $5, $6, NULL)
       ON CONFLICT (sub_account_id, account_id, audience_id, contact_id) DO UPDATE SET email_sha256 = EXCLUDED.email_sha256, phone_sha256 = EXCLUDED.phone_sha256, left_at = NULL",
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from(audience_id),
                Param::from(m.contact_id.as_str()),
                m.email.as_deref().map_or(Param::Null, Param::from),
                m.phone.as_deref().map_or(Param::Null, Param::from),
            ],
        )
        .await?;
    }
    Ok(())
}

fn external_ref_of(audience: &Row) -> Option<String> {
    field(audience, "external_ref").as_str().map(str::to_owned)
}

async fn named_here(db: &Db, place: &Place, ad_account_id: &str, name: &str) -> Result<Option<Row>, Error> {
    Ok(db
        .query(
            "SELECT * FROM ad_audiences WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND lower(name) = lower($4) AND deleted_at IS NULL",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(ad_account_id), Param::from(name)],
        )
        .await?
        .first()
        .map(row_of))
}

async fn plan_refresh(db: &Db, ctx: &Ctx, audience_id: &str) -> Result<(), Error> {
    let now = ctx.now();
    schedule_event(
        db,
        &ScheduledEventInput {
            data: Some(obj(vec![("audienceId", json!(audience_id))])),
            now: Some(now),
            tool: Some(AUDIENCE_SYNC_DUE.into()),
            ..ScheduledEventInput::new(format!("{AUDIENCE_SYNC_DUE}:{audience_id}"), "ad-audiences.refresh-due", now + DAY_MS)
        },
    )
    .await
}

async fn asked_contacts(ctx: &Ctx, place: &Place, tool: &str, input: &Value, ask: &str, sorted: Vec<String>, words: impl Fn(usize) -> String) -> Result<Vec<String>, Error> {
    let agent = ctx.not_by_a_person();
    let asked = if agent { asked_selection(db_of(ctx)?, place, ctx, tool, ask).await? } else { None };
    let fresh = asked.is_none();
    let ids = asked.unwrap_or(sorted);
    if agent && !ctx.approved {
        if fresh {
            keep_asked_selection(ctx, place, tool, input, ask, &ids, None);
        }
        return Err(Error::NeedsPerson(NeedsPerson { kind: SensitiveKind::BulkExport, message: words(ids.len()), count: Some(ids.len() as u64), cost: None, later: false }));
    }
    Ok(ids)
}

#[derive(Clone)]
struct AudienceSend {
    network: Net,
    token: String,
    ref_: String,
    external_ref: Option<String>,
    name: String,
    people: Vec<Value>,
    lookalike: Option<Value>,
}

async fn send_of(ctx: &Ctx, db: &Db, nets: &AdNets, account: &Row, name: &str, external_ref: Option<String>, members: &[Member], lookalike: Option<Value>) -> Result<AudienceSend, Error> {
    if let Some(named) = nets.get(&value_string(field(account, "network")))
        && let Some(least) = named.fact("rules")["minAudience"].as_f64()
        && (members.len() as f64) < least
        && external_ref.is_none()
    {
        return Err(invalid("smartListId", format!("{} needs at least {} people in an audience; this smart list gives {}.", named.label(), madops_base::json::js_number(least), members.len())).into());
    }
    let link = connection(Some(ctx), db, nets, account, true).await?;
    let lookalike = if link.network.has("lookalike") { lookalike } else { None };
    Ok(AudienceSend { network: link.network, token: link.token, ref_: link.ref_, external_ref, name: name.to_owned(), people: members.iter().map(Member::person).collect(), lookalike })
}

async fn send_to_network(send: AudienceSend) -> Result<Value, Error> {
    let AudienceSend { network, token, ref_, .. } = &send;
    if let Some(external_ref) = &send.external_ref {
        let replaced = answer_json(Answer::of(network.call("replaceAudience", vec![json!(token), json!(ref_), json!(external_ref), json!(send.people)]).await));
        return Ok(if replaced["ok"].as_bool() == Some(true) { json!({ "ok": true, "ref": external_ref, "lookalike": null }) } else { replaced });
    }
    let made = answer_json(Answer::of(network.call("createAudience", vec![json!(token), json!(ref_), json!(send.name), json!(send.people)]).await));
    if made["ok"].as_bool() != Some(true) {
        return Ok(made);
    }
    let lookalike = match &send.lookalike {
        None => Value::Null,
        Some(look) if network.has("lookalike") => answer_json(Answer::of(network.call("lookalike", vec![json!(token), json!(ref_), made["ref"].clone(), look["country"].clone(), look["percent"].clone()]).await)),
        Some(_) => json!({ "ok": false, "reason": "The network builds no lookalike audiences." }),
    };
    Ok(json!({ "ok": true, "ref": made["ref"], "lookalike": lookalike }))
}

async fn send_outside(ctx: &Ctx, send: AudienceSend) -> Result<Value, Error> {
    let options = if send.external_ref.is_none() { never_again(NEVER_TWICE) } else { again(OutsideAgain::ChecksFirst) };
    outside(ctx, options, move || send_to_network(send)).await
}

fn refused(ctx: &Ctx, place: &Place, nets: &AdNets, account: &Row, answer: &Value, path: &str) -> Error {
    if let Some(thrown) = threw(answer) {
        return thrown.into();
    }
    refused_by(ctx, place, nets, account, answer, path)
}

async fn record_sent(ctx: &Ctx, db: &Db, place: &Place, audience: &Row, members: &[Member], external_ref: Value) -> Result<Row, Error> {
    keep_members(db, place, &id_of(audience), members).await?;
    let (row, _) = change_row(
        ctx,
        db,
        place,
        &AUDIENCE,
        audience,
        &obj(vec![("status", json!("ready")), ("status_reason", Value::Null), ("size", json!(members.len())), ("external_ref", external_ref)]),
        false,
    )
    .await?;
    db.query(
        "UPDATE ad_audiences SET synced_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id_of(audience))],
    )
    .await?;
    sent_event(ctx, audience, members.len());
    Ok(load_row(db, place, &AUDIENCE, &id_of(audience), false).await?.unwrap_or(row))
}

fn sent_event(ctx: &Ctx, audience: &Row, count: usize) {
    ctx.activity.event(BusinessEventInput::new(
        "marketing.ad-audience.sent",
        obj(vec![("audienceId", json!(id_of(audience))), ("adAccountId", json!(value_string(field(audience, "ad_account_id")))), ("count", json!(count))]),
    ));
}

fn exported(ctx: &Ctx, id: &str, count: usize) {
    ctx.activity.event(BusinessEventInput::new("contacts.bulk-exported", obj(vec![("to", json!(format!("ad-audience:{id}"))), ("count", json!(count))])));
}

fn sending_now(name: &str) -> Error {
    ToolError {
        retry_after_seconds: Some(120),
        ..ToolError::new(ErrorCode::OperationInProgress, format!("The audience \"{name}\" is being sent to its network now; it shows in ad-audiences.list once the network answers."))
    }
    .into()
}

fn sorted(order: &[String]) -> Vec<String> {
    let mut ids = order.to_vec();
    ids.sort();
    ids
}

async fn ad_audiences_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let account = ad_account_here(&ctx, db, &place, &nets, &value_string(&input["adAccountId"]), false).await?;
    let smart_list_id = value_string(&input["smartListId"]);
    let name = value_string(&input["name"]);
    if load_smart_list(db, &place, &smart_list_id, false).await?.is_none() {
        return Err(smart_list_missing());
    }
    let taken_by = |taken: &Row| -> Result<Value, Error> {
        if value_string(field(taken, "smart_list_id")) == smart_list_id {
            return Ok(kept(&ctx, audience_out(taken)));
        }
        Err(invalid("name", format!("An audience is already called \"{name}\" on this ad account.")).into())
    };
    if let Some(taken) = named_here(db, &place, &id_of(&account), &name).await? {
        return taken_by(&taken);
    }
    let ask = stringify(&json!({ "adAccountId": id_of(&account), "name": name, "smartListId": smart_list_id }));
    let (known, order) = list_contacts(&ctx, &smart_list_id).await?;
    let account_name = value_string(field(&account, "name"));
    let ids = asked_contacts(&ctx, &place, "ad-audiences.create", &input, &ask, sorted(&order), |n| format!("Sending {n} Contacts to {account_name} as an ad audience is a bulk export; a person must approve it.")).await?;
    let members = members_of(&ctx, &ids, &known).await?;
    let send = send_of(&ctx, db, &nets, &account, &name, None, &members, input.get("lookalike").filter(|l| !l.is_null()).cloned()).await?;
    if !claim_on_account(&ctx, db, &place, &id_of(&account), &format!("audience:{}", name.to_lowercase())).await? {
        return Err(sending_now(&name));
    }
    if let Some(taken) = named_here(db, &place, &id_of(&account), &name).await? {
        return taken_by(&taken);
    }
    let answer = send_outside(&ctx, send).await?;
    db = db_of(&ctx)?;
    if answer["ok"].as_bool() != Some(true) {
        return Err(refused(&ctx, &place, &nets, &account, &answer, "smartListId"));
    }
    let look = match input.get("lookalike") {
        Some(l) if l.is_object() && answer["lookalike"]["ok"].as_bool() == Some(true) => {
            let mut l = l.clone();
            l["ref"] = answer["lookalike"]["ref"].clone();
            l
        }
        _ => Value::Null,
    };
    let row = insert_row(
        db,
        &place,
        &AUDIENCE,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("ad_account_id", json!(id_of(&account))),
            ("name", json!(name)),
            ("smart_list_id", json!(smart_list_id)),
            ("external_ref", answer["ref"].clone()),
            ("status", json!("ready")),
            ("size", json!(members.len())),
            ("lookalike", look),
            ("synced_at", json!(iso_ms(ctx.now()))),
            ("created_by", json!(principal_of(&ctx))),
            ("sees_as", json!(acting_user(&ctx.tenant))),
        ]),
    )
    .await?;
    log_change(&ctx, &AUDIENCE, None, &row);
    keep_members(db, &place, &id_of(&row), &members).await?;
    sent_event(&ctx, &row, members.len());
    exported(&ctx, &id_of(&row), members.len());
    plan_refresh(db, &ctx, &id_of(&row)).await?;
    Ok(audience_out(&row))
}

async fn ad_audiences_sync(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let id = value_string(&input["id"]);
    let Some(audience) = load_row(db, &place, &AUDIENCE, &id, false).await?.filter(|a| field(a, "deleted_at").is_null()) else { return Err(not_found().into()) };
    let account = ad_account_here(&ctx, db, &place, &nets, &value_string(field(&audience, "ad_account_id")), false).await?;
    let Some(smart_list_id) = field(&audience, "smart_list_id").as_str().map(str::to_owned) else {
        return Err(invalid("id", "Its network fills this audience itself from what people did there; nothing is sent to it.").into());
    };
    let ask = stringify(&json!({ "id": id_of(&audience), "version": js_number_value(number(field(&audience, "version"))) }));
    let (known, order) = list_contacts(&ctx, &smart_list_id).await?;
    let account_name = value_string(field(&account, "name"));
    let ids = asked_contacts(&ctx, &place, "ad-audiences.sync", &input, &ask, sorted(&order), |n| format!("Sending {n} Contacts to {account_name} again is a bulk export; a person must approve it.")).await?;
    let members = members_of(&ctx, &ids, &known).await?;
    let name = text(field(&audience, "name"));
    let send = send_of(&ctx, db, &nets, &account, &name, external_ref_of(&audience), &members, None).await?;
    if !claim_row(&ctx, db, &place, "ad_audiences", &id_of(&audience)).await? {
        return Err(sending_now(&name));
    }
    let answer = send_outside(&ctx, send).await?;
    db = db_of(&ctx)?;
    let Some(now) = load_row(db, &place, &AUDIENCE, &id, true).await?.filter(|a| field(a, "deleted_at").is_null()) else { return Err(not_found().into()) };
    if answer["ok"].as_bool() != Some(true) {
        return Err(refused(&ctx, &place, &nets, &account, &answer, "id"));
    }
    let row = record_sent(&ctx, db, &place, &now, &members, answer["ref"].clone()).await?;
    exported(&ctx, &id_of(&row), members.len());
    Ok(audience_out(&row))
}

async fn ad_audiences_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    if let Some(id) = input.get("adAccountId").and_then(Value::as_str) {
        ad_account_here(&ctx, db, &place, &nets, id, false).await?;
    }
    let found = rows_of(
        &db.query(
            "SELECT * FROM ad_audiences WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND ($3::uuid IS NULL OR ad_account_id = $3) ORDER BY created_at, id",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from_value(input.get("adAccountId").unwrap_or(&Value::Null))],
        )
        .await?,
    );
    Ok(json!({ "audiences": found.iter().map(audience_out).collect::<Vec<_>>() }))
}

async fn seen_by(db: &Db, place: &Place, ids: &[String], user_id: Option<&str>) -> Result<Vec<String>, Error> {
    let Some(user_id) = user_id else { return Ok(ids.to_vec()) };
    let found = find_records(db, place, ids, false).await?;
    let mut out = Vec::new();
    for id in ids {
        if let Some(r) = found.get(id)
            && user_sees_record(db, place, user_id, r.owner_id.as_deref(), &r.follower_ids).await?
        {
            out.push(id.clone());
        }
    }
    Ok(out)
}

async fn ad_audiences_refresh(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let out = |id: &Value, size: f64| json!({ "audienceId": id, "size": js_number_value(size) });
    let event: DueEvent = serde_json::from_value(input.clone()).map_err(|e| Error::other(e.to_string()))?;
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, out(&Value::Null, 0.0)));
    }
    let given = input["data"]["audienceId"].clone();
    if !(given.is_string() && ID.parse(&given).is_ok()) {
        return Ok(kept(&ctx, out(&Value::Null, 0.0)));
    }
    let id = value_string(&given);
    let Some(audience) = load_row(db, &place, &AUDIENCE, &id, false).await?.filter(|a| field(a, "deleted_at").is_null()) else { return Ok(kept(&ctx, out(&given, 0.0))) };
    let Some(smart_list_id) = field(&audience, "smart_list_id").as_str().map(str::to_owned) else { return Ok(kept(&ctx, out(&given, 0.0))) };
    plan_refresh(db, &ctx, &id).await?;
    let size = number(field(&audience, "size"));
    let Some(account) = load_row(db, &place, &AD_ACCOUNT, &value_string(field(&audience, "ad_account_id")), false).await?.filter(|a| field(a, "status").as_str() == Some("connected")) else {
        return Ok(kept(&ctx, out(&given, size)));
    };
    if makes_ads_of(&account) == "no" {
        let network = value_string(field(&account, "network"));
        let label = nets.get(&network).map_or_else(|| network.clone(), |n| n.label());
        let reason = format!(
            "{} may only read ads at {label}, so this audience is not sent there and {label} keeps it as it was last sent. Connect the ad account again with the right to manage ads.",
            value_string(field(&account, "name"))
        );
        change_row(&ctx, db, &place, &AUDIENCE, &audience, &obj(vec![("status", json!("failed")), ("status_reason", json!(reason))]), true).await?;
        let done = out(&given, size);
        return Ok(if ctx.activity.recorded() { done } else { kept(&ctx, done) });
    }
    let creator = value_string(field(&audience, "created_by"));
    let user_id = match field(&audience, "sees_as").as_str() {
        Some(s) => Some(s.to_owned()),
        None => creator.strip_prefix("user:").map(str::to_owned),
    };
    let (known, order) = list_contacts(&ctx, &smart_list_id).await?;
    let ids = seen_by(db, &place, &order, user_id.as_deref()).await?;
    let members = members_of(&ctx, &ids, &known).await?;
    let send = send_of(&ctx, db, &nets, &account, &text(field(&audience, "name")), external_ref_of(&audience), &members, None).await?;
    if !claim_row(&ctx, db, &place, "ad_audiences", &id).await? {
        return Ok(kept(&ctx, out(&given, size)));
    }
    let answer = send_outside(&ctx, send).await?;
    let tx = db_of(&ctx)?;
    let Some(now) = load_row(tx, &place, &AUDIENCE, &id, true).await?.filter(|a| field(a, "deleted_at").is_null()) else { return Ok(kept(&ctx, out(&given, 0.0))) };
    if answer["ok"].as_bool() != Some(true) {
        if answer["revoked"].as_bool() == Some(true) {
            ad_account_revoked(&ctx, &place, &nets, &account, &value_string(&answer["reason"]));
        } else {
            change_row(&ctx, tx, &place, &AUDIENCE, &now, &obj(vec![("status", json!("failed")), ("status_reason", answer["reason"].clone())]), false).await?;
        }
        let done = out(&given, number(field(&now, "size")));
        return Ok(if ctx.activity.recorded() { done } else { kept(&ctx, done) });
    }
    let row = record_sent(&ctx, tx, &place, &now, &members, answer["ref"].clone()).await?;
    Ok(json!({ "audienceId": id_of(&row), "size": members.len() }))
}

async fn activity_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let account = ad_account_here(&ctx, db, &place, &nets, &value_string(&input["adAccountId"]), false).await?;
    let network = nets.get(&value_string(field(&account, "network"))).cloned();
    let Some(network) = network.filter(|n| n.has("createSourceAudience")) else {
        let label = nets.get(&value_string(field(&account, "network"))).map_or_else(|| "This network".to_owned(), |n| n.label());
        return Err(invalid("source", format!("{label} makes no audiences from what people did there.")).into());
    };
    let name = value_string(&input["name"]);
    let source = input["source"].clone();
    if let Some(taken) = named_here(db, &place, &id_of(&account), &name).await? {
        if same_stored(field(&taken, "source"), &source) {
            return Ok(kept(&ctx, audience_out(&taken)));
        }
        return Err(invalid("name", "An audience of this ad account already has that name.").into());
    }
    let link = connection(Some(&ctx), db, &nets, &account, true).await?;
    if !claim_on_account(&ctx, db, &place, &id_of(&account), &format!("audience:{}", name.to_lowercase())).await? {
        return Err(ToolError::new(ErrorCode::OperationInProgress, "This audience is being made at the network now; try again in two minutes.").into());
    }
    let (asked_name, asked_source) = (name.clone(), source.clone());
    let answer = outside(&ctx, again(OutsideAgain::ChecksFirst), move || async move {
        network.call("createSourceAudience", vec![json!(link.token), json!(link.ref_), json!(asked_name), asked_source]).await.map_err(Error::from)
    })
    .await?;
    db = db_of(&ctx)?;
    if answer["ok"].as_bool() != Some(true) {
        return Err(refused_by(&ctx, &place, &nets, &account, &answer, "source"));
    }
    let row = insert_row(
        db,
        &place,
        &AUDIENCE,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("ad_account_id", json!(id_of(&account))),
            ("name", json!(name)),
            ("smart_list_id", Value::Null),
            ("source", source),
            ("external_ref", answer["ref"].clone()),
            ("status", json!("ready")),
            ("created_by", json!(principal_of(&ctx))),
        ]),
    )
    .await?;
    log_change(&ctx, &AUDIENCE, None, &row);
    Ok(audience_out(&row))
}

async fn ad_audiences_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let id = value_string(&input["id"]);
    let Some(audience) = load_row(db, &place, &AUDIENCE, &id, true).await?.filter(|a| field(a, "deleted_at").is_null()) else { return Err(not_found().into()) };
    let account = ad_account_here(&ctx, db, &place, &nets, &value_string(field(&audience, "ad_account_id")), false).await?;
    let using = rows_of(
        &db.query(
            "SELECT name FROM ad_sets WHERE sub_account_id = $1 AND account_id = $2 AND audience_id = $3 AND deleted_at IS NULL AND delivery <> 'ended' ORDER BY name LIMIT 3",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id_of(&audience))],
        )
        .await?,
    );
    if !using.is_empty() {
        let many = using.len() > 1;
        let names = using.iter().map(|u| format!("\"{}\"", value_string(field(u, "name")))).collect::<Vec<_>>().join(", ");
        let (verb, them) = if many { ("use", "them") } else { ("uses", "it") };
        return Err(invalid("id", format!("{names} {verb} this audience: give {them} another audience, or delete {them}, first.")).into());
    }
    let mut refs: Vec<(String, &'static str)> = Vec::new();
    if let Some(look) = field(&audience, "lookalike").get("ref").and_then(Value::as_str) {
        refs.push((look.to_owned(), "source"));
    }
    if let Some(external) = external_ref_of(&audience) {
        refs.push((external, if field(&audience, "smart_list_id").is_string() { "people" } else { "source" }));
    }
    if !refs.is_empty() {
        let link = connection(Some(&ctx), db, &nets, &account, true).await?;
        let answer = outside(&ctx, again(OutsideAgain::ChecksFirst), move || async move {
            for (r, made) in &refs {
                let done = link.network.call("removeAudience", vec![json!(link.token), json!(link.ref_), json!(r), json!(made)]).await.map_err(Error::from)?;
                if done["ok"].as_bool() != Some(true) {
                    return Ok(done);
                }
            }
            Ok(json!({ "ok": true }))
        })
        .await?;
        db = db_of(&ctx)?;
        if answer["ok"].as_bool() != Some(true) {
            return Err(refused_by(&ctx, &place, &nets, &account, &answer, "id"));
        }
    }
    let Some(now) = load_row(db, &place, &AUDIENCE, &id, true).await?.filter(|a| field(a, "deleted_at").is_null()) else { return Err(not_found().into()) };
    keep_members(db, &place, &id_of(&now), &[]).await?;
    let (row, _) = change_row(&ctx, db, &place, &AUDIENCE, &now, &obj(vec![("deleted_at", json!(iso_ms(ctx.now())))]), false).await?;
    Ok(audience_out(&row))
}

pub fn audience_tools() -> Vec<Tool> {
    vec![
        // ad-audiences.create
        record_tool(Tool {
            name: "ad-audiences.create",
            title: "Build an ad audience from a smart list",
            description: "Builds a custom audience on an ad account from a smart list and sends it to the network: only SHA-256 hashes of each Contact's email and phone leave the app. Contacts you cannot see, who withdrew marketing consent on every Channel, or who were erased are left out. Sending Contacts to a network is a bulk export: it needs export in Contacts, is logged with its count, and an internal agent's waits for a person approving exactly those Contacts. It is sent again every day as the smart list stands. With lookalike, the network also builds a lookalike audience from it.",
            input: z::object([("adAccountId", ID.clone()), ("name", z::string().trim().min(1).max(200)), ("smartListId", ID.clone()), ("lookalike", z::object([("country", z::string().regex("^[A-Z]{2}$", None)), ("percent", z::number().int().gte(1).lte(10))]).optional())]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("name", z::string()), ("smartListId", ID.clone().nullable().describe("The smart list it is sent from; null for one the network fills itself (source).")), ("source", z::object([("kind", z::enumeration(&["website", "page", "lead-form"])), ("ref", z::string()), ("days", z::number().int())]).nullable().describe("What people did at the network for the network to fill it: visited the website, engaged with a page, or opened a lead form.")), ("status", z::enumeration(&["pending", "ready", "failed"])), ("statusReason", z::string().nullable()), ("size", z::number().int().describe("How many Contacts were sent, as hashes.")), ("lookalike", z::object([("country", z::string()), ("percent", z::number()), ("ref", z::string())]).nullable()), ("syncedAt", instant().nullable())]),
            tables: vec!["ad_audiences", "ad_audience_members", "ad_accounts"],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::BulkExport) }),
            performs: Some(Arc::new(|_input: &Value| vec![PerformedAction { tool: "ad-audiences.sync".into(), input: json!({ "id": EXAMPLE_ID }) }])),
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Built from one Sub-account's own Contacts.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID, "name": "Past customers", "smartListId": EXAMPLE_ID })],
            includes: vec!["contacts.list", "consent.check.many"],
            handler: handler(ad_audiences_create),
            ..Tool::default()
        }),
        // ad-audiences.sync
        record_tool(Tool {
            name: "ad-audiences.sync",
            title: "Send an ad audience to the network again",
            description: "Sends an audience again as its smart list stands now (Contacts you can see, not withdrawn on every Channel, not erased), as hashes only; one who left leaves the audience at the network. A bulk export, logged with its count; an internal agent's waits for a person approving exactly those Contacts.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("name", z::string()), ("smartListId", ID.clone().nullable().describe("The smart list it is sent from; null for one the network fills itself (source).")), ("source", z::object([("kind", z::enumeration(&["website", "page", "lead-form"])), ("ref", z::string()), ("days", z::number().int())]).nullable().describe("What people did at the network for the network to fill it: visited the website, engaged with a page, or opened a lead form.")), ("status", z::enumeration(&["pending", "ready", "failed"])), ("statusReason", z::string().nullable()), ("size", z::number().int().describe("How many Contacts were sent, as hashes.")), ("lookalike", z::object([("country", z::string()), ("percent", z::number()), ("ref", z::string())]).nullable()), ("syncedAt", instant().nullable())]),
            tables: vec!["ad_audiences", "ad_audience_members"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What reached the network stays there until the next send."),
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::BulkExport) }),
            permission: Permission { module: "contacts", action: RoleAction::Export },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Built from one Sub-account's own Contacts.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["contacts.list", "consent.check.many"],
            handler: handler(ad_audiences_sync),
            ..Tool::default()
        }),
        // ad-audiences.list
        record_tool(Tool {
            name: "ad-audiences.list",
            title: "List ad audiences",
            description: "The Sub-account's ad audiences: each one's smart list, size as last sent, status and lookalike.",
            input: z::object([("adAccountId", ID.clone().optional())]),
            output: z::object([("audiences", z::array(z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("name", z::string()), ("smartListId", ID.clone().nullable().describe("The smart list it is sent from; null for one the network fills itself (source).")), ("source", z::object([("kind", z::enumeration(&["website", "page", "lead-form"])), ("ref", z::string()), ("days", z::number().int())]).nullable().describe("What people did at the network for the network to fill it: visited the website, engaged with a page, or opened a lead form.")), ("status", z::enumeration(&["pending", "ready", "failed"])), ("statusReason", z::string().nullable()), ("size", z::number().int().describe("How many Contacts were sent, as hashes.")), ("lookalike", z::object([("country", z::string()), ("percent", z::number()), ("ref", z::string())]).nullable()), ("syncedAt", instant().nullable())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Built from one Sub-account's own Contacts.") },
            examples: vec![json!({  })],
            handler: handler(ad_audiences_list),
            ..Tool::default()
        }),
        // ad-audiences.refresh
        record_tool(Tool {
            name: "ad-audiences.refresh",
            title: "Send an ad audience again each day",
            description: "For the platform's timers only: every day an audience is sent again as its smart list stands, read as its creator may see it, so Contacts who left, withdrew consent everywhere or were erased leave it.",
            input: due_event(),
            output: z::object([("audienceId", ID.clone().nullable()), ("size", z::number().int())]),
            tables: vec!["ad_audiences", "ad_audience_members"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What reached the network stays there until the next send."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "contacts", action: RoleAction::Export },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Built from one Sub-account's own Contacts.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "ad-audiences.refresh-due", "recordKind": null, "recordId": null, "data": { "audienceId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-18T10:00:00.000Z" })],
            platform_calls: vec!["contacts.list", "consent.check.many"],
            handler: handler(ad_audiences_refresh),
            ..Tool::default()
        }),
        // ad-audiences.activity.create
        record_tool(Tool {
            name: "ad-audiences.activity.create",
            title: "Make an ad audience from what people did",
            description: "Makes an audience the ad account's network fills itself from what people did there over the last days: visited the website (source website, ref the dataset from ad-accounts.datasets), engaged with a page (page, the page's ref) or opened or sent a lead form (lead-form, the form's ref from ad-leads.forms.list). No Contact leaves the app. Use it in ad-sets.create's audienceId.",
            input: z::object([("adAccountId", ID.clone()), ("name", z::string().trim().min(1).max(200)), ("source", z::object([("kind", z::enumeration(&["website", "page", "lead-form"])), ("ref", z::string().min(1).max(200)), ("days", z::number().int().gte(1).lte(365).describe("How far back, at most 180 at most networks."))]))]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("name", z::string()), ("smartListId", ID.clone().nullable().describe("The smart list it is sent from; null for one the network fills itself (source).")), ("source", z::object([("kind", z::enumeration(&["website", "page", "lead-form"])), ("ref", z::string()), ("days", z::number().int())]).nullable().describe("What people did at the network for the network to fill it: visited the website, engaged with a page, or opened a lead form.")), ("status", z::enumeration(&["pending", "ready", "failed"])), ("statusReason", z::string().nullable()), ("size", z::number().int().describe("How many Contacts were sent, as hashes.")), ("lookalike", z::object([("country", z::string()), ("percent", z::number()), ("ref", z::string())]).nullable()), ("syncedAt", instant().nullable())]),
            tables: vec!["ad_audiences", "ad_accounts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The audience stays at the network; it is not used until an Ad set names it."),
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Built from one Sub-account's own Contacts.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID, "name": "Visited in the last 30 days", "source": { "kind": "website", "ref": "1234567890", "days": 30 } })],
            handler: handler(activity_create),
            ..Tool::default()
        }),
        // ad-audiences.delete
        record_tool(Tool {
            name: "ad-audiences.delete",
            title: "Delete an ad audience",
            description: "Deletes an audience: it is removed at its network for good, with the lookalike made from it, then the hashes of its people are dropped here and it is sent no more. Refused while an Ad set here that has not ended uses it: give that Ad set another audience, or delete it, first. A refusal is the network's, and nothing changes here. Logged; it cannot be undone.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("name", z::string()), ("smartListId", ID.clone().nullable().describe("The smart list it is sent from; null for one the network fills itself (source).")), ("source", z::object([("kind", z::enumeration(&["website", "page", "lead-form"])), ("ref", z::string()), ("days", z::number().int())]).nullable().describe("What people did at the network for the network to fill it: visited the website, engaged with a page, or opened a lead form.")), ("status", z::enumeration(&["pending", "ready", "failed"])), ("statusReason", z::string().nullable()), ("size", z::number().int().describe("How many Contacts were sent, as hashes.")), ("lookalike", z::object([("country", z::string()), ("percent", z::number()), ("ref", z::string())]).nullable()), ("syncedAt", instant().nullable())]),
            tables: vec!["ad_audiences", "ad_audience_members"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An audience removed at its network cannot be put back there; build it again with ad-audiences.create."),
            permission: Permission { module: "marketing", action: RoleAction::Delete },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Built from one Sub-account's own Contacts.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ad_audiences_delete),
            ..Tool::default()
        }),
    ]
}

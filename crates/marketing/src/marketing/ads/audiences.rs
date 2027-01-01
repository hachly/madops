// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use madops_base::Platform;
use madops_base::attention::{AD_AUDIENCE_EMPTIED, AD_AUDIENCE_LEFT};
use madops_base::context::{BusinessEventInput, CallResult, Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, NeedsPerson, ToolError};
use madops_base::json::{iso_ms, stringify};
use madops_base::record::access::user_access;
use madops_base::record::schemas::ID;
use madops_base::record::smart_lists::load_smart_list;
use madops_base::record::state::find_records;
use madops_base::record::{EXAMPLE_ID, Place, acting_user, asked_selection, db_of, invalid, keep_asked_selection, not_found, place_of, record_tool};
use madops_base::runtime::CallOptions;
use madops_base::seams::engine::{DueEvent, ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::shared::hidden_addresses::with_other_forms_set;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, CopyRule, Permission, PerformedAction, RoleAction, SensitiveKind, Sensitivity, Surface, Tool, UndoRule, handler};
use madops_base::visibility::{RecordAssignment, is_record_visible};
use madops_base::z::{self, value_string};
use serde_json::{Value, json};

use crate::marketing::ads::common::{AD_ACCOUNT, AdNets, ad_account_here, ad_account_revoked, ad_networks_of, claim_on_account, claim_row, connection, email_hash, makes_ads_of, phone_hash, refused_by};
use crate::marketing::ads::sync::{answer_json, threw};
use crate::marketing::common::instant;
use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, js_number_value, load_row, log_change, number, obj, principal_of, row_of, rows_of, same_stored, text};
use crate::outside::{Answer, again, never_again, outside};
use crate::providers::Net;

pub static AUDIENCE: ObjectKind = ObjectKind {
    stamped: true,
    ..ObjectKind::new("ad-audience", "ad_audiences", &["ad_account_id", "name", "smart_list_id", "source", "external_ref", "status", "status_reason", "size", "lookalike", "ads_consent", "deleted_at"], Remove::Trash)
};

pub const AUDIENCE_SYNC_DUE: &str = "ad-audiences.refresh";
const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;
const CONTACTS_LIST: &str = "contacts.list";
const CONSENT: &str = "consent.check.many";
const CONSENT_BATCH: usize = 1000;
const CONTACTS_PAGE: usize = 500;
const LIST_DELETED: &str = "Its smart list was deleted, so nobody new joins it. It is still sent every day, and people who withdraw consent or are erased leave it. To go on with new people, make a new audience from another smart list.";
const MAKER_SEES_NOBODY: &str = "The person who made it has left, or their Role shows them no email or phone that may be sent from its smart list, so nobody new joins it. It is still sent every day, and people who leave the list, withdraw consent or are erased leave it. To go on with new people, make a new audience.";
const NEVER_TWICE: &str = "the ad network keeps no key of ours for a new audience, so one sent again would be made twice";

fn js_string(v: Option<&Value>) -> String {
    v.map_or_else(|| "undefined".to_owned(), value_string)
}

fn ads_consent_of(audience: &Row) -> bool {
    field(audience, "ads_consent").as_bool() == Some(true)
}

fn by_hand(ctx: &Ctx) -> bool {
    ctx.tenant.principal.kind == PrincipalKind::User && ctx.surface == Surface::Web && !ctx.not_by_a_person() && ctx.via.is_empty()
}

fn ads_consent(ctx: &Ctx, nets: &AdNets, account: &Row, input: &Value) -> Result<Option<bool>, Error> {
    let said = input["adsConsent"].as_bool().filter(|_| network_of(nets, account).is_some_and(|n| n.fact("asksAdsConsent").as_bool() == Some(true)));
    if said == Some(true) && !by_hand(ctx) {
        return Err(ToolError::new(ErrorCode::Forbidden, "Only a person can say that these people agreed. Tick it in Ad Manager.").into());
    }
    Ok(said)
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
        "adsConsent": ads_consent_of(row),
        "syncedAt": iso_or_null(field(row, "synced_at")),
    })
}

const PEOPLE_READ: &str = "ad-audiences.people.read";

pub struct AudiencePlatform(pub Platform);

async fn people_of(ctx: &Ctx, audience_id: &str) -> Result<(Vec<Member>, Option<String>), Error> {
    let platform = ctx.services.seams().find::<AudiencePlatform>().ok_or_else(|| Error::other("The marketing module is not composed here."))?;
    let tenant = TenantContext::new(&ctx.tenant.account_id, ctx.tenant.sub_account_id.clone(), Principal::new(PrincipalKind::System, "marketing.audiences"), 1);
    let mut call = CallOptions::new(tenant, Surface::Workflow);
    call.on_side = true;
    let read = platform.0.runtime().run(PEOPLE_READ, json!({ "id": audience_id }), call).await.into_result()?;
    let string = |v: &Value| v.as_str().map(str::to_owned);
    let members = read["people"].as_array().into_iter().flatten().map(|p| Member { contact_id: value_string(&p["contactId"]), email: string(&p["emailSha256"]), phone: string(&p["phoneSha256"]) }).collect();
    Ok((members, string(&read["why"])))
}

async fn ad_audiences_people_read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let Some(audience) = load_row(db, &place, &AUDIENCE, &value_string(&input["id"]), false).await? else { return Err(not_found().into()) };
    let Some(account) = load_row(db, &place, &AD_ACCOUNT, &value_string(field(&audience, "ad_account_id")), false).await? else { return Err(not_found().into()) };
    let (members, why) = people_now(&ctx, db, &place, &nets, &audience, &account, &value_string(field(&audience, "smart_list_id"))).await?;
    let people: Vec<Value> = members.iter().map(|m| json!({ "contactId": m.contact_id, "emailSha256": m.email, "phoneSha256": m.phone })).collect();
    Ok(json!({ "people": people, "why": why }))
}

async fn allowed_on(ctx: &Ctx, contact_ids: &[String], channel: &str) -> Result<HashSet<String>, Error> {
    let mut allowed = HashSet::new();
    for batch in contact_ids.chunks(CONSENT_BATCH) {
        let data = ctx.tools().call(CONSENT, json!({ "contactIds": batch, "channel": channel, "purpose": "marketing" })).await?.into_result()?;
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

async fn list_contacts(ctx: &Ctx, which: Value) -> Result<Option<(Known, Vec<String>)>, Error> {
    let mut out: Known = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut ask = which.clone();
        ask["limit"] = json!(CONTACTS_PAGE);
        ask["count"] = json!(false);
        if let Some(c) = &cursor {
            ask["cursor"] = json!(c);
        }
        let page = match ctx.tools().call(CONTACTS_LIST, ask).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) if error.code == ErrorCode::NotFound => return Ok(None),
            CallResult::Err(error) => return Err(error.into()),
        };
        if let Some(broken) = page["broken"].as_array().and_then(|b| b.first()) {
            return Err(invalid("smartListId", format!("Its smart list cannot be read. {}", value_string(&broken["reason"]))).into());
        }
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
    Ok(Some((out, order)))
}

async fn list_deleted(db: &Db, place: &Place, smart_list_id: &str) -> Result<bool, Error> {
    Ok(load_smart_list(db, place, smart_list_id, false).await?.is_none_or(|list| list.deleted_at.is_some()))
}

async fn refresh_contacts(ctx: &Ctx, db: &Db, place: &Place, audience: &Row, smart_list_id: &str) -> Result<(Known, Vec<String>, Option<&'static str>), Error> {
    if let Some((known, order)) = list_contacts(ctx, json!({ "smartListId": smart_list_id })).await? {
        return Ok((known, order, None));
    }
    if !list_deleted(db, place, smart_list_id).await? {
        return Err(invalid("smartListId", "Its smart list cannot be read.").into());
    }
    let (mut known, mut order) = (Known::new(), Vec::new());
    for ids in held(db, place, &id_of(audience)).await?.into_keys().collect::<Vec<_>>().chunks(CONTACTS_PAGE) {
        if let Some((some, found)) = list_contacts(ctx, json!({ "ids": ids })).await? {
            known.extend(some);
            order.extend(found);
        }
    }
    Ok((known, order, Some(LIST_DELETED)))
}

fn network_of<'a>(nets: &'a AdNets, account: &Row) -> Option<&'a Net> {
    nets.get(&value_string(field(account, "network")))
}

fn kept_days(network: Option<&Net>) -> Option<i64> {
    network.and_then(|n| n.fact("leaversKeptDays").as_i64())
}

async fn members_of(ctx: &Ctx, ids: &[String], known: &Known, network: Option<&Net>) -> Result<Vec<Member>, Error> {
    let mut sorted = ids.to_vec();
    sorted.sort();
    let mut people = Vec::new();
    for id in sorted {
        let Some((email, phone)) = known.get(&id) else { continue };
        let (email, phone) = (email_hash(email, network), phone_hash(phone, network));
        if email.is_none() && phone.is_none() {
            continue;
        }
        people.push(Member { contact_id: id, email, phone });
    }
    let with_email: Vec<String> = people.iter().filter(|m| m.email.is_some()).map(|m| m.contact_id.clone()).collect();
    let by_email = allowed_on(ctx, &with_email, "email").await?;
    let with_phone: Vec<String> = people.iter().filter(|m| m.phone.is_some()).map(|m| m.contact_id.clone()).collect();
    let by_sms = allowed_on(ctx, &with_phone, "sms").await?;
    Ok(people
        .into_iter()
        .map(|m| Member { email: m.email.filter(|_| by_email.contains(&m.contact_id)), phone: m.phone.filter(|_| by_sms.contains(&m.contact_id)), contact_id: m.contact_id })
        .filter(|m| m.email.is_some() || m.phone.is_some())
        .collect())
}

fn audience_params(place: &Place, audience_id: &str) -> [Param; 3] {
    [Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(audience_id)]
}

async fn still_there(db: &Db, place: &Place, audience_id: &str) -> Result<Vec<Value>, Error> {
    Ok(db
        .query(
            "SELECT email_sha256, phone_sha256 FROM ad_audience_members WHERE sub_account_id = $1 AND account_id = $2 AND audience_id = $3 AND (email_sha256 IS NOT NULL OR phone_sha256 IS NOT NULL OR left_at IS NULL) ORDER BY contact_id",
            &audience_params(place, audience_id),
        )
        .await?
        .iter()
        .flat_map(|r| leaving_of(&row_of(r)))
        .collect())
}

fn leaving_of(r: &Row) -> Vec<Value> {
    let (emails, phones) = (noted(field(r, "email_sha256")), noted(field(r, "phone_sha256")));
    emails.into_iter().zip(phones).map(|(email, phone)| json!({ "emailSha256": email, "phoneSha256": phone })).collect()
}

async fn erased_there(ctx: &Ctx, db: &Db, place: &Place, audience_id: &str, days: Option<i64>) -> Result<Vec<Row>, Error> {
    let sql = "SELECT m.contact_id, m.email_sha256, m.phone_sha256 FROM ad_audience_members m JOIN contact_erasures e ON e.sub_account_id = m.sub_account_id AND e.account_id = m.account_id AND e.contact_id = m.contact_id
                WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.audience_id = $3 AND (m.email_sha256 IS NOT NULL OR m.phone_sha256 IS NOT NULL) AND (m.left_at IS NULL OR $4::timestamptz IS NULL OR m.left_at < $4::timestamptz) ORDER BY m.contact_id";
    let [sub, account, audience] = audience_params(place, audience_id);
    Ok(db.query(sql, &[sub, account, audience, days_ago(ctx, days)]).await?.iter().map(row_of).collect())
}

fn noted(hashes: &Value) -> Vec<Option<String>> {
    hashes.as_str().unwrap_or("-").split(' ').map(|hash| (hash != "-").then(|| hash.to_owned())).collect()
}

async fn expect_there(ctx: &Ctx, db: &Db, place: &Place, audience_id: &str, members: &[Member]) -> Result<(), Error> {
    let [sub, account, audience] = audience_params(place, audience_id);
    let rows: Vec<Value> = members.iter().map(|m| json!({ "id": m.contact_id, "email": m.email, "phone": m.phone })).collect();
    db.query(
        "INSERT INTO ad_audience_members AS m (sub_account_id, account_id, audience_id, contact_id, email_sha256, phone_sha256, left_at)
      SELECT $1, $2, $3, r.id, r.email, r.phone, now() FROM jsonb_to_recordset($4::jsonb) AS r (id uuid, email text, phone text)
       ON CONFLICT (sub_account_id, account_id, audience_id, contact_id) DO UPDATE SET
        email_sha256 = CASE WHEN coalesce(m.email_sha256, m.phone_sha256) IS NULL THEN EXCLUDED.email_sha256 ELSE coalesce(m.email_sha256, '-') || ' ' || coalesce(EXCLUDED.email_sha256, '-') END,
        phone_sha256 = CASE WHEN coalesce(m.email_sha256, m.phone_sha256) IS NULL THEN EXCLUDED.phone_sha256 ELSE coalesce(m.phone_sha256, '-') || ' ' || coalesce(EXCLUDED.phone_sha256, '-') END,
        left_at = CASE WHEN coalesce(m.email_sha256, m.phone_sha256) IS NULL THEN now() ELSE m.left_at END
      WHERE CASE WHEN coalesce(m.email_sha256, m.phone_sha256) IS NULL THEN m.left_at IS NOT NULL
        ELSE NOT EXISTS (SELECT 1 FROM unnest(string_to_array(coalesce(m.email_sha256, '-'), ' '), string_to_array(coalesce(m.phone_sha256, '-'), ' ')) AS noted (email, phone)
          WHERE noted.email = coalesce(EXCLUDED.email_sha256, '-') AND noted.phone = coalesce(EXCLUDED.phone_sha256, '-')) END",
        &[sub, account, audience, Param::from(stringify(&json!(rows)))],
    )
    .await?;
    let [sub, account, audience] = audience_params(place, audience_id);
    let ids: Vec<String> = members.iter().map(|m| m.contact_id.clone()).collect();
    db.query(
        "UPDATE ad_audience_members SET left_at = $5::timestamptz WHERE sub_account_id = $1 AND account_id = $2 AND audience_id = $3 AND contact_id = ANY ($4::uuid[]) AND left_at IS NOT NULL",
        &[sub, account, audience, Param::array(&ids), Param::from(iso_ms(ctx.now()))],
    )
    .await?;
    Ok(())
}

async fn forget_erased(db: &Db, place: &Place, audience_id: &str) -> Result<(), Error> {
    db.query(
        "UPDATE ad_audience_members m SET email_sha256 = NULL, phone_sha256 = NULL, left_at = NULL
      WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.audience_id = $3 AND (m.email_sha256 IS NOT NULL OR m.phone_sha256 IS NOT NULL)
        AND EXISTS (SELECT 1 FROM contact_erasures e WHERE e.sub_account_id = m.sub_account_id AND e.account_id = m.account_id AND e.contact_id = m.contact_id AND e.erased_at < now() - interval '29 days')",
        &audience_params(place, audience_id),
    )
    .await?;
    Ok(())
}

async fn held(db: &Db, place: &Place, audience_id: &str) -> Result<HashMap<String, Vec<String>>, Error> {
    Ok(db
        .query(
            "SELECT contact_id, email_sha256, phone_sha256 FROM ad_audience_members WHERE sub_account_id = $1 AND account_id = $2 AND audience_id = $3 AND left_at IS NULL AND (email_sha256 IS NOT NULL OR phone_sha256 IS NOT NULL) ORDER BY contact_id",
            &audience_params(place, audience_id),
        )
        .await?
        .iter()
        .map(|r| (r.string("contact_id"), ["email_sha256", "phone_sha256"].iter().filter_map(|hashes| noted(&r.value(hashes)).pop()?).collect()))
        .collect())
}

async fn left_now(ctx: &Ctx, db: &Db, place: &Place, audience_id: &str, ids: &[String], named: bool, days: Option<i64>) -> Result<(), Error> {
    db.query(
        "UPDATE ad_audience_members SET left_at = coalesce(left_at, $5::timestamptz),
        email_sha256 = CASE WHEN $6::timestamptz IS NULL OR left_at < $6::timestamptz THEN NULL ELSE email_sha256 END,
        phone_sha256 = CASE WHEN $6::timestamptz IS NULL OR left_at < $6::timestamptz THEN NULL ELSE phone_sha256 END
      WHERE sub_account_id = $1 AND account_id = $2 AND audience_id = $3 AND (contact_id = ANY ($4::uuid[])) = $7",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(audience_id), Param::array(ids), Param::from(iso_ms(ctx.now())), days_ago(ctx, days), Param::from(named)],
    )
    .await?;
    Ok(())
}

fn days_ago(ctx: &Ctx, days: Option<i64>) -> Param {
    days.map_or(Param::Null, |d| Param::from(iso_ms(ctx.now() - d * DAY_MS)))
}

async fn keep_members(ctx: &Ctx, db: &Db, place: &Place, audience_id: &str, members: &[Member], days: Option<i64>) -> Result<(), Error> {
    let ids: Vec<String> = members.iter().map(|m| m.contact_id.clone()).collect();
    left_now(ctx, db, place, audience_id, &ids, false, days).await?;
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

async fn plan_refresh(db: &Db, ctx: &Ctx, audience_id: &str, wait: i64) -> Result<(), Error> {
    let now = ctx.now();
    schedule_event(
        db,
        &ScheduledEventInput {
            data: Some(obj(vec![("audienceId", json!(audience_id))])),
            now: Some(now),
            tool: Some(AUDIENCE_SYNC_DUE.into()),
            ..ScheduledEventInput::new(format!("{AUDIENCE_SYNC_DUE}:{audience_id}"), "ad-audiences.refresh-due", now + wait)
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
    leaving: Vec<Value>,
    lookalike: Option<Value>,
    ads_consent: bool,
}

async fn send_of(ctx: &Ctx, db: &Db, nets: &AdNets, account: &Row, name: &str, external_ref: Option<String>, members: &[Member], lookalike: Option<Value>, ads_consent: bool) -> Result<AudienceSend, Error> {
    if let Some(named) = nets.get(&value_string(field(account, "network")))
        && let Some(least) = named.fact("rules")["minAudience"].as_f64()
        && (members.len() as f64) < least
        && external_ref.is_none()
    {
        return Err(invalid("smartListId", format!("{} needs at least {} people in an audience; this smart list gives {}.", named.label(), madops_base::json::js_number(least), members.len())).into());
    }
    let link = connection(Some(ctx), db, nets, account, true).await?;
    let lookalike = if link.network.has("lookalike") { lookalike } else { None };
    Ok(AudienceSend { network: link.network, token: link.token, ref_: link.ref_, external_ref, name: name.to_owned(), people: members.iter().map(Member::person).collect(), leaving: Vec::new(), lookalike, ads_consent })
}

async fn send_to_network(send: AudienceSend) -> Result<Value, Error> {
    let AudienceSend { network, token, ref_, .. } = &send;
    if let Some(external_ref) = &send.external_ref {
        let replaced = answer_json(Answer::of(network.call("replaceAudience", vec![json!(token), json!(ref_), json!(external_ref), json!(send.people), json!(send.leaving), json!(send.ads_consent)]).await));
        return Ok(if replaced["ok"].as_bool() == Some(true) { json!({ "ok": true, "ref": external_ref, "lookalike": null }) } else { replaced });
    }
    let made = answer_json(Answer::of(network.call("createAudience", vec![json!(token), json!(ref_), json!(send.name), json!(send.people), json!(send.ads_consent)]).await));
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

async fn took_out(ctx: &Ctx, db: &Db, place: &Place, audience: &Row, erased: &[Row], days: Option<i64>) -> Result<f64, Error> {
    let ids: Vec<String> = erased.iter().map(|r| value_string(field(r, "contact_id"))).collect();
    left_now(ctx, db, place, &id_of(audience), &ids, true, days).await?;
    none_left(ctx, audience);
    let left = held(db, place, &id_of(audience)).await?.len();
    change_row(ctx, db, place, &AUDIENCE, audience, &sent_status(None).into_iter().chain(obj(vec![("size", json!(left))])).collect(), false).await?;
    Ok(left as f64)
}

fn sent_status(why: Option<&str>) -> Row {
    obj(vec![("status", json!(if why.is_some() { "failed" } else { "ready" })), ("status_reason", json!(why))])
}

async fn record_sent(ctx: &Ctx, db: &Db, place: &Place, audience: &Row, network: Option<&Net>, members: &[Member], external_ref: Value, why: Option<&str>, ads_consent: bool) -> Result<Row, Error> {
    none_left(ctx, audience);
    keep_members(ctx, db, place, &id_of(audience), members, kept_days(network)).await?;
    let (row, _) = change_row(
        ctx,
        db,
        place,
        &AUDIENCE,
        audience,
        &sent_status(why).into_iter().chain(obj(vec![("size", json!(members.len())), ("external_ref", external_ref), ("ads_consent", json!(ads_consent))])).collect(),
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
    let agreed = ads_consent(&ctx, &nets, &account, &input)?.unwrap_or(false);
    let taken_by = |taken: &Row| -> Result<Value, Error> {
        if value_string(field(taken, "smart_list_id")) == smart_list_id && ads_consent_of(taken) == agreed {
            return Ok(kept(&ctx, audience_out(taken)));
        }
        Err(invalid("name", format!("An audience is already called \"{name}\" on this ad account.")).into())
    };
    if let Some(taken) = named_here(db, &place, &id_of(&account), &name).await? {
        return taken_by(&taken);
    }
    let ask = stringify(&json!({ "adAccountId": id_of(&account), "name": name, "smartListId": smart_list_id }));
    let Some((known, order)) = list_contacts(&ctx, json!({ "smartListId": smart_list_id })).await? else { return Err(smart_list_missing()) };
    let account_name = value_string(field(&account, "name"));
    let ids = asked_contacts(&ctx, &place, "ad-audiences.create", &input, &ask, sorted(&order), |n| format!("Sending {n} Contacts to {account_name} as an ad audience is a bulk export; a person must approve it.")).await?;
    let members = members_of(&ctx, &ids, &known, network_of(&nets, &account)).await?;
    let send = send_of(&ctx, db, &nets, &account, &name, None, &members, input.get("lookalike").filter(|l| !l.is_null()).cloned(), agreed).await?;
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
            ("ads_consent", json!(agreed)),
            ("synced_at", json!(iso_ms(ctx.now()))),
            ("created_by", json!(principal_of(&ctx))),
            ("sees_as", json!(acting_user(&ctx.tenant))),
        ]),
    )
    .await?;
    log_change(&ctx, &AUDIENCE, None, &row);
    keep_members(&ctx, db, &place, &id_of(&row), &members, None).await?;
    sent_event(&ctx, &row, members.len());
    exported(&ctx, &id_of(&row), members.len());
    plan_refresh(db, &ctx, &id_of(&row), DAY_MS).await?;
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
    let said = ads_consent(&ctx, &nets, &account, &input)?;
    let ask = stringify(&json!({ "id": id_of(&audience), "version": js_number_value(number(field(&audience, "version"))) }));
    if list_deleted(db, &place, &smart_list_id).await? {
        return Err(invalid("id", LIST_DELETED).into());
    }
    let (mut members, why) = people_of(&ctx, &id).await?;
    let nobody = || invalid("id", "Nobody on its smart list may be sent now, so nothing was sent. The daily update takes out those who may no longer be in it.");
    if members.is_empty() {
        return Err(nobody().into());
    }
    if !by_hand(&ctx) {
        let Some((seen, _)) = list_contacts(&ctx, json!({ "smartListId": smart_list_id })).await? else { return Err(smart_list_missing()) };
        if members.iter().any(|m| !seen.contains_key(&m.contact_id)) {
            return Err(ToolError::new(ErrorCode::Forbidden, "This audience also holds Contacts you do not see. A person can press Send again in Ad Manager.").into());
        }
    }
    let account_name = value_string(field(&account, "name"));
    let ids = asked_contacts(&ctx, &place, "ad-audiences.sync", &input, &ask, members.iter().map(|m| m.contact_id.clone()).collect(), |n| format!("Sending {n} Contacts to {account_name} again is a bulk export; a person must approve it.")).await?;
    let ids: HashSet<String> = ids.into_iter().collect();
    members.retain(|m| ids.contains(&m.contact_id));
    let name = text(field(&audience, "name"));
    if members.is_empty() {
        return Err(nobody().into());
    }
    let mut send = send_of(&ctx, db, &nets, &account, &name, external_ref_of(&audience), &members, None, said.unwrap_or(ads_consent_of(&audience))).await?;
    if !claim_row(&ctx, db, &place, "ad_audiences", &id_of(&audience)).await? || changed_since(db, &place, &audience).await? {
        return Err(sending_now(&name));
    }
    send.leaving = still_there(db, &place, &id).await?;
    expect_there(&ctx, db, &place, &id, &members).await?;
    let answer = send_outside(&ctx, send).await?;
    db = db_of(&ctx)?;
    let Some(now) = load_row(db, &place, &AUDIENCE, &id, true).await?.filter(|a| field(a, "deleted_at").is_null()) else { return Err(not_found().into()) };
    if answer["ok"].as_bool() != Some(true) {
        return Err(refused(&ctx, &place, &nets, &account, &answer, "id"));
    }
    let row = record_sent(&ctx, db, &place, &now, network_of(&nets, &account), &members, answer["ref"].clone(), why.as_deref(), said.unwrap_or(ads_consent_of(&now))).await?;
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
    let mut found = rows_of(
        &db.query(
            "SELECT au.*, jsonb_build_object('name', ac.name, 'network', ac.network, 'status', ac.status) AS ad_account
             FROM ad_audiences au JOIN ad_accounts ac ON ac.id = au.ad_account_id AND ac.sub_account_id = au.sub_account_id AND ac.account_id = au.account_id
             WHERE au.sub_account_id = $1 AND au.account_id = $2 AND au.deleted_at IS NULL AND ($3::uuid IS NULL OR au.ad_account_id = $3) ORDER BY au.created_at, au.id",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from_value(input.get("adAccountId").unwrap_or(&Value::Null))],
        )
        .await?,
    );
    for audience in &mut found {
        let account = field(audience, "ad_account").clone();
        if account["status"] != "connected" && external_ref_of(audience).is_some() && field(audience, "smart_list_id").is_string() {
            let network = value_string(&account["network"]);
            let label = nets.get(&network).map_or(network, Net::label);
            audience.insert("status".to_owned(), json!("failed"));
            audience.insert("status_reason".to_owned(), json!(not_connected(&value_string(&account["name"]), &label)));
        }
    }
    Ok(json!({ "audiences": found.iter().map(audience_out).collect::<Vec<_>>() }))
}

pub async fn left_at_network(db: &Db, place: &Place, ad_account_id: &str, label: &str) -> Result<Option<String>, Error> {
    let left = rows_of(
        &db.query(
            "SELECT name FROM ad_audiences WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND deleted_at IS NULL AND smart_list_id IS NOT NULL AND external_ref IS NOT NULL AND size > 0 ORDER BY created_at, id",
            &audience_params(place, ad_account_id),
        )
        .await?,
    );
    let names = left.iter().map(|a| format!("\"{}\"", text(field(a, "name")))).collect::<Vec<_>>().join(", ");
    Ok((!left.is_empty()).then(|| format!("Disconnecting didn't take people out of these audiences at {label}, and they are no longer updated from here: {names}. To take them out, delete the audience there, or connect again and delete it here.")))
}

async fn seen_by(db: &Db, place: &Place, known: &Known, user_id: &str) -> Result<Known, Error> {
    let Some(maker) = user_access(db, place, user_id).await?.filter(|m| m.may("contacts", RoleAction::View)) else { return Ok(Known::new()) };
    let hidden = with_other_forms_set(&maker.visibility.hidden_fields);
    let shown = |field: &str, value: &Value| if hidden.contains(field) { Value::Null } else { value.clone() };
    let ids: Vec<String> = known.keys().cloned().collect();
    let found = find_records(db, place, &ids, false).await?;
    let sees = |id: &str| {
        found.get(id).is_some_and(|r| is_record_visible(&maker.visibility, &RecordAssignment { id: None, owner_ids: r.owner_id.iter().cloned().collect(), follower_ids: r.follower_ids.clone() }))
    };
    Ok(known.iter().filter(|(id, _)| sees(id)).map(|(id, (email, phone))| (id.clone(), (shown("email", email), shown("phone", phone)))).collect())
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
    let size = number(field(&audience, "size"));
    let stands = stands_of(db, &place).await?;
    plan_refresh(db, &ctx, &id, if stands == Stands::Paused { HOUR_MS } else { DAY_MS }).await?;
    let Some(account) = load_row(db, &place, &AD_ACCOUNT, &value_string(field(&audience, "ad_account_id")), false).await? else { return Ok(kept(&ctx, out(&given, size))) };
    let erased = if stands == Stands::Paused { erased_there(&ctx, db, &place, &id, kept_days(network_of(&nets, &account))).await? } else { Vec::new() };
    if stands == Stands::Paused && (erased.is_empty() || external_ref_of(&audience).is_none()) {
        return Ok(kept(&ctx, out(&given, size)));
    }
    let leaving = if stands == Stands::Paused {
        let mut stay = held(db, &place, &id).await?;
        stay.retain(|contact, _| !erased.iter().any(|r| field(r, "contact_id").as_str() == Some(contact)));
        let is_shared = |hash: &&Value| hash.as_str().is_some_and(|h| stay.values().flatten().any(|s| s == h));
        let marked = |mut person: Value| {
            let hashes: Vec<Value> = [&person["emailSha256"], &person["phoneSha256"]].into_iter().filter(|h| !h.is_null()).cloned().collect();
            let shared: Vec<Value> = hashes.iter().filter(is_shared).cloned().collect();
            (shared.len() < hashes.len()).then(|| {
                person["shared"] = json!(shared);
                person
            })
        };
        erased.iter().flat_map(leaving_of).filter_map(marked).collect()
    } else {
        still_there(db, &place, &id).await?
    };
    if stands != Stands::Paused {
        forget_erased(db, &place, &id).await?;
    }
    let connected = field(&account, "status").as_str() == Some("connected");
    if !connected || makes_ads_of(&account) == "no" {
        let network = value_string(field(&account, "network"));
        let label = nets.get(&network).map_or_else(|| network.clone(), |n| n.label());
        let name = value_string(field(&account, "name"));
        let reason = if connected {
            format!("{name} may only read ads at {label}, so this audience is not sent there and {label} keeps it as it was last sent. Connect the ad account again with the right to manage ads.")
        } else {
            not_connected(&name, &label)
        };
        not_refreshed(&ctx, &place, &id, &reason).await?;
        let done = out(&given, size);
        return Ok(if ctx.activity.recorded() { done } else { kept(&ctx, done) });
    }
    match refresh_people(&ctx, &place, &nets, &audience, &account, &smart_list_id, &stands, leaving, &erased).await {
        Err(Error::Tool(error)) if !matches!(error.code, ErrorCode::OperationInProgress | ErrorCode::QuotaExceeded | ErrorCode::Internal) => {
            not_refreshed(&ctx, &place, &id, &error.message).await?;
            let done = out(&given, size);
            Ok(if ctx.activity.recorded() { done } else { kept(&ctx, done) })
        }
        done => done,
    }
}

#[derive(PartialEq)]
pub enum Stands {
    Live,
    Paused,
    Away,
}

pub async fn stands_of(db: &Db, place: &Place) -> Result<Stands, Error> {
    let found = db
        .query(
            "SELECT s.paused_at IS NOT NULL AS paused, s.deleted_at IS NOT NULL OR a.closed_at IS NOT NULL AS away
               FROM sub_accounts s JOIN accounts a ON a.id = s.account_id WHERE s.id = $1 AND s.account_id = $2",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())],
        )
        .await?;
    let is = |what: &str| found.first().and_then(|r| r.bool(what)) == Some(true);
    Ok(if is("away") { Stands::Away } else if is("paused") { Stands::Paused } else { Stands::Live })
}

async fn changed_since(db: &Db, place: &Place, audience: &Row) -> Result<bool, Error> {
    Ok(load_row(db, place, &AUDIENCE, &id_of(audience), false).await?.is_none_or(|now| !field(&now, "deleted_at").is_null() || field(&now, "synced_at") != field(audience, "synced_at")))
}

async fn nobody_there(db: &Db, place: &Place, audience: &Row, members: &[Member]) -> Result<bool, Error> {
    Ok(members.is_empty() && external_ref_of(audience).is_some() && number(field(audience, "size")) == 0.0 && still_there(db, place, &id_of(audience)).await?.is_empty())
}

const STILL_THERE: &str = "Its people are still there. ";

fn told_left(now: &Row) -> bool {
    field(now, "status_reason").as_str().is_some_and(|was| was.starts_with(STILL_THERE))
}

fn none_left(ctx: &Ctx, now: &Row) {
    if told_left(now) {
        ctx.activity.event(BusinessEventInput::new(AD_AUDIENCE_EMPTIED, obj(vec![("attentionResolved", json!(format!("ad-audience-left:{}", id_of(now))))])));
    }
}

async fn tell_left(ctx: &Ctx, place: &Place, now: &Row, reason: &str) -> Result<String, Error> {
    let db = db_of(ctx)?;
    let sql = "SELECT s.name::text AS sub, c.name::text AS ad_account FROM sub_accounts s JOIN ad_accounts c ON c.sub_account_id = s.id AND c.account_id = s.account_id
                WHERE s.id = $1 AND s.account_id = $2 AND c.id = $3 AND s.deleted_at IS NOT NULL";
    let trashed = db.query(sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(value_string(field(now, "ad_account_id")))]).await?;
    let full = external_ref_of(now).is_some() && !still_there(db, place, &id_of(now)).await?.is_empty();
    let Some(row) = trashed.first().filter(|_| full) else {
        none_left(ctx, now);
        return Ok(reason.to_owned());
    };
    if !told_left(now) {
        let title = format!("An ad audience of {} still has people in it", row.string("sub"));
        let detail = format!("Delete the audience {} in the ad account {} at its ad network to take them out.", text(field(now, "name")), row.string("ad_account"));
        ctx.activity.event(BusinessEventInput::new(AD_AUDIENCE_LEFT, obj(vec![("attention", json!({ "key": format!("ad-audience-left:{}", id_of(now)), "kind": "ad-audience-left", "title": title, "detail": detail }))])));
    }
    Ok(format!("{STILL_THERE}{reason}"))
}

fn not_connected(account_name: &str, label: &str) -> String {
    format!("{account_name} is not connected, so this audience is not sent to {label}, which keeps it as it was last sent. Connect the ad account again.")
}

async fn not_refreshed(ctx: &Ctx, place: &Place, id: &str, reason: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    if let Some(now) = load_row(db, place, &AUDIENCE, id, true).await?.filter(|a| field(a, "deleted_at").is_null()) {
        let reason = tell_left(ctx, place, &now, reason).await?;
        change_row(ctx, db, place, &AUDIENCE, &now, &obj(vec![("status", json!("failed")), ("status_reason", json!(reason))]), true).await?;
    }
    Ok(())
}

async fn people_now(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, audience: &Row, account: &Row, smart_list_id: &str) -> Result<(Vec<Member>, Option<&'static str>), Error> {
    let creator = value_string(field(audience, "created_by"));
    let user_id = match field(audience, "sees_as").as_str() {
        Some(s) => Some(s.to_owned()),
        None => creator.strip_prefix("user:").map(str::to_owned),
    };
    let (known, order, mut why) = refresh_contacts(ctx, db, place, audience, smart_list_id).await?;
    let seen = match &user_id {
        Some(user_id) => seen_by(db, place, &known, user_id).await?,
        None => known.clone(),
    };
    let mut members = members_of(ctx, &order, &seen, network_of(nets, account)).await?;
    if members.is_empty() && seen != known {
        let there = held(db, place, &id_of(audience)).await?;
        let ids: Vec<String> = order.into_iter().filter(|id| there.contains_key(id)).collect();
        members = members_of(ctx, &ids, &known, network_of(nets, account)).await?;
        for m in &mut members {
            let sent = |hash: &String| there[&m.contact_id].contains(hash);
            (m.email, m.phone) = (m.email.take().filter(sent), m.phone.take().filter(sent));
        }
        members.retain(|m| m.email.is_some() || m.phone.is_some());
        why = why.or(Some(MAKER_SEES_NOBODY));
    }
    Ok((members, why))
}

#[allow(clippy::too_many_arguments)]
async fn refresh_people(ctx: &Ctx, place: &Place, nets: &AdNets, audience: &Row, account: &Row, smart_list_id: &str, stands: &Stands, leaving: Vec<Value>, erased: &[Row]) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let id = id_of(audience);
    let out = |size: f64| json!({ "audienceId": id, "size": js_number_value(size) });
    let size = number(field(audience, "size"));
    if *stands == Stands::Away && external_ref_of(audience).is_none() {
        return Ok(kept(ctx, out(size)));
    }
    let (members, why) = if *stands == Stands::Live { people_now(ctx, db, place, nets, audience, account, smart_list_id).await? } else { (Vec::new(), None) };
    if nobody_there(db, place, audience, &members).await? {
        none_left(ctx, audience);
        change_row(ctx, db, place, &AUDIENCE, audience, &sent_status(why), true).await?;
        return Ok(if ctx.activity.recorded() { out(size) } else { kept(ctx, out(size)) });
    }
    if *stands == Stands::Paused && leaving.is_empty() {
        if !claim_row(ctx, db, place, "ad_audiences", &id).await? || changed_since(db, place, audience).await? {
            return Ok(kept(ctx, out(size)));
        }
        let done = out(took_out(ctx, db, place, audience, erased, kept_days(network_of(nets, account))).await?);
        return Ok(if ctx.activity.recorded() { done } else { kept(ctx, done) });
    }
    let mut send = send_of(ctx, db, nets, account, &text(field(audience, "name")), external_ref_of(audience), &members, None, ads_consent_of(audience)).await?;
    if !claim_row(ctx, db, place, "ad_audiences", &id).await? || changed_since(db, place, audience).await? {
        return Ok(kept(ctx, out(size)));
    }
    send.leaving = leaving;
    expect_there(ctx, db, place, &id, &members).await?;
    let answer = send_outside(ctx, send).await?;
    let tx = db_of(ctx)?;
    let Some(now) = load_row(tx, place, &AUDIENCE, &id, true).await?.filter(|a| field(a, "deleted_at").is_null()) else { return Ok(kept(ctx, out(0.0))) };
    if answer["ok"].as_bool() != Some(true) {
        if answer["revoked"].as_bool() == Some(true) {
            ad_account_revoked(ctx, place, nets, account, &value_string(&answer["reason"]));
        }
        let reason = tell_left(ctx, place, &now, &value_string(&answer["reason"])).await?;
        change_row(ctx, tx, place, &AUDIENCE, &now, &obj(vec![("status", json!("failed")), ("status_reason", json!(reason))]), false).await?;
        let done = out(number(field(&now, "size")));
        return Ok(if ctx.activity.recorded() { done } else { kept(ctx, done) });
    }
    if *stands == Stands::Paused {
        let done = out(took_out(ctx, tx, place, &now, erased, kept_days(network_of(nets, account))).await?);
        return Ok(if ctx.activity.recorded() { done } else { kept(ctx, done) });
    }
    let row = record_sent(ctx, tx, place, &now, network_of(nets, account), &members, answer["ref"].clone(), why, ads_consent_of(&now)).await?;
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
    keep_members(&ctx, db, &place, &id_of(&now), &[], None).await?;
    none_left(&ctx, &now);
    let (row, _) = change_row(&ctx, db, &place, &AUDIENCE, &now, &obj(vec![("deleted_at", json!(iso_ms(ctx.now())))]), false).await?;
    Ok(audience_out(&row))
}

pub fn audience_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "ad-audiences.create",
            title: "Build an ad audience from a smart list",
            description: "Builds a custom audience on an ad account from a smart list and sends it to the network: only SHA-256 hashes of each Contact's email and phone leave the app. Contacts you cannot see, who withdrew marketing consent on every Channel, or who were erased are left out, and the email or phone of a Channel someone withdrew is not sent. Sending Contacts to a network is a bulk export: it needs export in Contacts, is logged with its count, and an internal agent's waits for a person approving exactly those Contacts. It is sent again every day as the smart list stands; once that list is deleted nobody new joins, and those who withdraw or are erased still leave. With lookalike, the network also builds a lookalike audience from it.",
            input: z::object([("adAccountId", ID.clone()), ("name", z::string().trim().min(1).max(200)), ("smartListId", ID.clone()), ("lookalike", z::object([("country", z::string().regex("^[A-Z]{2}$", None)), ("percent", z::number().int().gte(1).lte(10))]).optional()), ("adsConsent", z::boolean().optional().describe("Everyone on the smart list, now and later, has agreed to their data being used for ads (asked by Google Ads only, ignored elsewhere). Only a person can say yes, in Ad Manager; a yes from anyone else is refused. Left out or false, Google is told nothing and may not use people in Europe. Taking it back does not undo what Google was told; ad-audiences.delete removes the audience at Google."))]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("name", z::string()), ("smartListId", ID.clone().nullable().describe("The smart list it is sent from; null for one the network fills itself (source).")), ("source", z::object([("kind", z::enumeration(&["website", "page", "lead-form"])), ("ref", z::string()), ("days", z::number().int())]).nullable().describe("What people did at the network for the network to fill it: visited the website, engaged with a page, or opened a lead form.")), ("status", z::enumeration(&["pending", "ready", "failed"])), ("statusReason", z::string().nullable()), ("size", z::number().int().describe("How many Contacts were sent, as hashes.")), ("lookalike", z::object([("country", z::string()), ("percent", z::number()), ("ref", z::string())]).nullable()), ("adsConsent", z::boolean().describe("The business said that these people agreed to their data being used for ads.")), ("syncedAt", instant().nullable())]),
            tables: vec!["ad_audiences", "ad_audience_members", "ad_accounts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Its people stay at the network. Delete the audience instead."),
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::BulkExport) }),
            performs: Some(Arc::new(|_input: &Value| vec![PerformedAction { tool: "ad-audiences.sync".into(), input: json!({ "id": EXAMPLE_ID }) }])),
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Built from one Sub-account's own Contacts.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID, "name": "Past customers", "smartListId": EXAMPLE_ID })],
            includes: vec!["contacts.list", "consent.check.many"],
            handler: handler(ad_audiences_create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-audiences.sync",
            title: "Send an ad audience to the network again",
            description: "Sends an audience again as its smart list stands now (the Contacts its maker sees, whoever sends it; not withdrawn on every Channel, not erased), as hashes only; one who left leaves the audience at the network. Refused when nobody may be sent, to anybody but a person in Ad Manager when it holds Contacts the caller does not see, and once its smart list is deleted: the daily send goes on, and it alone takes the last people out. A bulk export, logged with its count; an internal agent's waits for a person approving exactly those Contacts.",
            input: z::object([("id", ID.clone()), ("adsConsent", z::boolean().optional().describe("Everyone on the smart list, now and later, has agreed to their data being used for ads (asked by Google Ads only, ignored elsewhere). Only a person can say yes, in Ad Manager; a yes from anyone else is refused. Left out, the last answer stays; false, Google is told nothing and may not use people in Europe. Taking it back does not undo what Google was told; ad-audiences.delete removes the audience at Google."))]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("name", z::string()), ("smartListId", ID.clone().nullable().describe("The smart list it is sent from; null for one the network fills itself (source).")), ("source", z::object([("kind", z::enumeration(&["website", "page", "lead-form"])), ("ref", z::string()), ("days", z::number().int())]).nullable().describe("What people did at the network for the network to fill it: visited the website, engaged with a page, or opened a lead form.")), ("status", z::enumeration(&["pending", "ready", "failed"])), ("statusReason", z::string().nullable()), ("size", z::number().int().describe("How many Contacts were sent, as hashes.")), ("lookalike", z::object([("country", z::string()), ("percent", z::number()), ("ref", z::string())]).nullable()), ("adsConsent", z::boolean().describe("The business said that these people agreed to their data being used for ads.")), ("syncedAt", instant().nullable())]),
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
        record_tool(Tool {
            name: "ad-audiences.list",
            title: "List ad audiences",
            description: "The Sub-account's ad audiences: each one's smart list, size as last sent, status and lookalike.",
            input: z::object([("adAccountId", ID.clone().optional())]),
            output: z::object([("audiences", z::array(z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("name", z::string()), ("smartListId", ID.clone().nullable().describe("The smart list it is sent from; null for one the network fills itself (source).")), ("source", z::object([("kind", z::enumeration(&["website", "page", "lead-form"])), ("ref", z::string()), ("days", z::number().int())]).nullable().describe("What people did at the network for the network to fill it: visited the website, engaged with a page, or opened a lead form.")), ("status", z::enumeration(&["pending", "ready", "failed"])), ("statusReason", z::string().nullable()), ("size", z::number().int().describe("How many Contacts were sent, as hashes.")), ("lookalike", z::object([("country", z::string()), ("percent", z::number()), ("ref", z::string())]).nullable()), ("adsConsent", z::boolean().describe("The business said that these people agreed to their data being used for ads.")), ("syncedAt", instant().nullable())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Built from one Sub-account's own Contacts.") },
            examples: vec![json!({  })],
            handler: handler(ad_audiences_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-audiences.refresh",
            title: "Send an ad audience again each day",
            description: "For the platform's timers only: every day an audience is sent again as its smart list stands, read as its creator may see it, so Contacts who left, withdrew consent everywhere or were erased leave it. Once the smart list is deleted, those last held go on without anybody new. In a Sub-account in the trash or a closed Account everybody is taken out; in a paused one only those erased are, and the rest waits until it is resumed. What stops a day is written on the audience, and the next day it is tried again.",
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
            settles: true,
            handler: handler(ad_audiences_refresh),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: PEOPLE_READ,
            title: "Read who an ad audience is sent to",
            description: "The platform's own read for sending an audience again: the people its daily update would send now, as hashes, whoever asked for it.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("people", z::array(z::object([("contactId", ID.clone()), ("emailSha256", z::string().nullable()), ("phoneSha256", z::string().nullable())]))), ("why", z::string().nullable())]),
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "contacts", action: RoleAction::Export },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Built from one Sub-account's own Contacts.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            platform_calls: vec!["contacts.list", "consent.check.many"],
            handler: handler(ad_audiences_people_read),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-audiences.activity.create",
            title: "Make an ad audience from what people did",
            description: "Makes an audience the ad account's network fills itself from what people did there over the last days: visited the website (source website, ref the dataset from ad-accounts.datasets), engaged with a page (page, the page's ref) or opened or sent a lead form (lead-form, the form's ref from ad-leads.forms.list). No Contact leaves the app. Use it in ad-sets.create's audienceId.",
            input: z::object([("adAccountId", ID.clone()), ("name", z::string().trim().min(1).max(200)), ("source", z::object([("kind", z::enumeration(&["website", "page", "lead-form"])), ("ref", z::string().min(1).max(200)), ("days", z::number().int().gte(1).lte(365).describe("How far back, at most 180 at most networks."))]))]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("name", z::string()), ("smartListId", ID.clone().nullable().describe("The smart list it is sent from; null for one the network fills itself (source).")), ("source", z::object([("kind", z::enumeration(&["website", "page", "lead-form"])), ("ref", z::string()), ("days", z::number().int())]).nullable().describe("What people did at the network for the network to fill it: visited the website, engaged with a page, or opened a lead form.")), ("status", z::enumeration(&["pending", "ready", "failed"])), ("statusReason", z::string().nullable()), ("size", z::number().int().describe("How many Contacts were sent, as hashes.")), ("lookalike", z::object([("country", z::string()), ("percent", z::number()), ("ref", z::string())]).nullable()), ("adsConsent", z::boolean().describe("The business said that these people agreed to their data being used for ads.")), ("syncedAt", instant().nullable())]),
            tables: vec!["ad_audiences", "ad_accounts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The audience stays at the network; it is not used until an Ad set names it."),
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Built from one Sub-account's own Contacts.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID, "name": "Visited in the last 30 days", "source": { "kind": "website", "ref": "1234567890", "days": 30 } })],
            handler: handler(activity_create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-audiences.delete",
            title: "Delete an ad audience",
            description: "Deletes an audience: it is removed at its network for good, with the lookalike made from it, then the hashes of its people are dropped here and it is sent no more. Refused while an Ad set here that has not ended uses it: give that Ad set another audience, or delete it, first. A refusal is the network's, and nothing changes here. Logged; it cannot be undone.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("name", z::string()), ("smartListId", ID.clone().nullable().describe("The smart list it is sent from; null for one the network fills itself (source).")), ("source", z::object([("kind", z::enumeration(&["website", "page", "lead-form"])), ("ref", z::string()), ("days", z::number().int())]).nullable().describe("What people did at the network for the network to fill it: visited the website, engaged with a page, or opened a lead form.")), ("status", z::enumeration(&["pending", "ready", "failed"])), ("statusReason", z::string().nullable()), ("size", z::number().int().describe("How many Contacts were sent, as hashes.")), ("lookalike", z::object([("country", z::string()), ("percent", z::number()), ("ref", z::string())]).nullable()), ("adsConsent", z::boolean().describe("The business said that these people agreed to their data being used for ads.")), ("syncedAt", instant().nullable())]),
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

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, NestedCallOptions, OutsideAgain, kept};
use madops_base::db::{Database, Db, Param};
use madops_base::error::Error;
use madops_base::js::{date_parse, date_read, truthy};
use madops_base::json::iso_ms;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Fitting, Place, call_fitting, contact_holding, contact_sight, db_of, invalid, log_arrival, not_found, phone_country, place_of, place_zone, record_tool};
use madops_base::record::util::lock_key;
use madops_base::visibility::RecordVisibility;
use madops_base::runtime::CallOptions;
use madops_base::seams::declared::marketing::MetaLeadReceiver;
use madops_base::seams::engine::{DueEvent, due_event, take_due};
use madops_base::seams::networks::MetaLeadNotice;
use madops_base::shared::hidden_addresses::with_other_forms_set;
use madops_base::shared::wall_clock::{date_of, is_time_zone, try_instant_at};
use madops_base::shared::words::long_date;
use madops_base::shared::{normalise_email, normalise_phone};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Surface, Tool, UndoRule, handler};
use madops_base::z::{self, value_string};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::marketing::ads::common::{AD, AD_ACCOUNT, AdNets, ad_account_here, ad_account_revoked, ad_content_of, ad_networks_of, connected_ad_accounts, connection, lead_connection, takes_leads, TAKES_LEADS};
use crate::marketing::ads::new_contacts::link_contact;
use crate::marketing::common::{CAMPAIGN, instant};
use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, js_slice, js_space, js_trim, load_row, log_change, obj, row_of, rows_of, text};
use crate::outside::{Answer, again, outside};
use crate::providers::Net;

pub static LEAD_FORM: ObjectKind = ObjectKind::new("ad-lead-form", "ad_lead_forms", &["ad_account_id", "ad_id", "external_ref", "name", "mapping", "consent_wording"], Remove::Values("{\"mapping\":{}}"));
const RECEIVE: &str = "ad-leads.receive";
const UPSERT: &str = "contacts.upsert";
const CONSENT: &str = "consent.record";
const CONSENT_SETTINGS: &str = "consent-settings.get";
const LATE_MS: i64 = 24 * 60 * 60 * 1000;
const FIELDS: [&str; 7] = ["firstName", "lastName", "name", "email", "phone", "city", "companyName"];
const DEFAULT_MAPPING: [(&str, &str); 11] = [
    ("full_name", "name"),
    ("name", "name"),
    ("first_name", "firstName"),
    ("last_name", "lastName"),
    ("email", "email"),
    ("work_email", "email"),
    ("work_phone", "phone"),
    ("phone_number", "phone"),
    ("phone", "phone"),
    ("city", "city"),
    ("company_name", "companyName"),
];
static SPOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new("^(message|recording)_").expect("a fixed pattern"));

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

fn str_or_null(value: &Value) -> Value {
    if value.is_string() { value.clone() } else { Value::Null }
}

fn form_out(row: &Row) -> Value {
    json!({
        "id": id_of(row),
        "adAccountId": value_string(field(row, "ad_account_id")),
        "adId": str_or_null(field(row, "ad_id")),
        "name": text(field(row, "name")),
        "mapping": if field(row, "mapping").is_null() { json!({}) } else { field(row, "mapping").clone() },
        "consentWording": str_or_null(field(row, "consent_wording")),
        "readAt": iso_or_null(field(row, "read_at")),
    })
}

pub struct LeadAd {
    pub id: Option<String>,
    pub name: Value,
    pub content: Value,
    pub lead_form_ref: String,
}

pub async fn ensure_lead_form(ctx: &Ctx, db: &Db, place: &Place, ad_account_id: &str, ad: LeadAd, mapping: Value) -> Result<Row, Error> {
    let mut params = place_params(place);
    params.extend([Param::from(ad_account_id), Param::from(ad.lead_form_ref.as_str())]);
    let held = "SELECT * FROM ad_lead_forms WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND external_ref = $4 FOR UPDATE";
    let mut there = db.query(held, &params).await?.first().map(row_of);
    if there.is_none() {
        lock_key(db, &["ad-lead-form", ad_account_id, &ad.lead_form_ref]).await?;
        there = db.query(held, &params).await?.first().map(row_of);
    }
    if let Some(there) = there {
        if field(&there, "ad_id").is_null()
            && let Some(id) = &ad.id
        {
            return Ok(change_row(ctx, db, place, &LEAD_FORM, &there, &obj(vec![("ad_id", json!(id))]), true).await?.0);
        }
        return Ok(there);
    }
    let form = ad.id.as_ref().map(|id| ad_content_of(&obj(vec![("id", json!(id)), ("version", json!(1)), ("content", ad.content.clone())]))["leadForm"].clone()).filter(|f| !f.is_null());
    let row = insert_row(
        db,
        place,
        &LEAD_FORM,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("ad_account_id", json!(ad_account_id)),
            ("ad_id", json!(ad.id)),
            ("external_ref", json!(ad.lead_form_ref)),
            ("name", form.as_ref().and_then(|f| f.get("name").filter(|n| !n.is_null()).cloned()).unwrap_or_else(|| json!(text(&ad.name)))),
            ("mapping", mapping),
            ("consent_wording", form.as_ref().and_then(|f| f.get("consentWording").filter(|n| !n.is_null()).cloned()).unwrap_or(Value::Null)),
        ]),
    )
    .await?;
    log_change(ctx, &LEAD_FORM, None, &row);
    Ok(row)
}

async fn forms_of(ctx: &Ctx, db: &Db, place: &Place, account: &Row, ref_: Option<&str>) -> Result<Vec<Row>, Error> {
    let mut params = place_params(place);
    params.extend([Param::from(id_of(account)), Param::from(ref_.map(str::to_owned))]);
    let ads = rows_of(
        &db.query(
            "SELECT a.id, a.lead_form_ref, c.name, c.content FROM ads a JOIN campaigns c ON c.sub_account_id = a.sub_account_id AND c.account_id = a.account_id AND c.id = a.id
      WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.ad_account_id = $3 AND a.lead_form_ref IS NOT NULL AND ($4::text IS NULL OR a.lead_form_ref = $4)",
            &params,
        )
        .await?,
    );
    for ad in &ads {
        let lead_ad = LeadAd { id: Some(value_string(field(ad, "id"))), name: field(ad, "name").clone(), content: field(ad, "content").clone(), lead_form_ref: value_string(field(ad, "lead_form_ref")) };
        ensure_lead_form(ctx, db, place, &id_of(account), lead_ad, json!({})).await?;
    }
    Ok(rows_of(
        &db.query("SELECT * FROM ad_lead_forms WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND ($4::text IS NULL OR external_ref = $4) ORDER BY external_ref FOR UPDATE", &params).await?,
    ))
}

fn mapping_of(form: &Row) -> HashMap<String, String> {
    let mut mapping: HashMap<String, String> = DEFAULT_MAPPING.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    if let Some(own) = field(form, "mapping").as_object() {
        for (key, target) in own {
            mapping.insert(key.clone(), value_string(target));
            mapping.insert(key.to_lowercase(), value_string(target));
        }
    }
    mapping
}

fn target_of<'a>(mapping: &'a HashMap<String, String>, question: &str) -> Option<&'a String> {
    mapping.get(question).or_else(|| mapping.get(&question.to_lowercase()))
}

fn values_of(form: &Row, lead: &Value) -> (Map<String, Value>, Map<String, Value>) {
    let mapping = mapping_of(form);
    let mut values = Map::new();
    let mut fields = Map::new();
    let shared_number = lead.get("conversation").is_some_and(truthy) || truthy(&lead["answers"]["phone_extension"]);
    for (question, answer) in lead["answers"].as_object().cloned().unwrap_or_default() {
        if shared_number && question == "tracking_number" {
            continue;
        }
        let answer = js_trim(&value_string(&answer));
        let Some(target) = target_of(&mapping, &question) else { continue };
        if answer.is_empty() {
            continue;
        }
        if target == "name" {
            let mut words = answer.split(js_space).filter(|w| !w.is_empty());
            if let Some(first) = words.next()
                && !values.contains_key("firstName")
            {
                values.insert("firstName".into(), json!(first));
            }
            let rest: Vec<&str> = words.collect();
            if !rest.is_empty() && !values.contains_key("lastName") {
                values.insert("lastName".into(), json!(rest.join(" ")));
            }
        } else if FIELDS.contains(&target.as_str()) {
            values.insert(target.clone(), json!(answer));
        } else {
            fields.insert(target.clone(), json!(answer));
        }
    }
    (values, fields)
}

const TRIED_AGAIN: &str = "l.status = 'rejected' AND l.answers <> '{}'";

fn waits(lead: &Row) -> bool {
    field(lead, "again").as_bool() == Some(true)
}

async fn seen_lead(db: &Db, place: &Place, network: &str, lead_id: &str) -> Result<Option<Row>, Error> {
    let mut params = place_params(place);
    params.extend([Param::from(lead_id), Param::from(network)]);
    Ok(db
        .query(
            &format!(
                "SELECT l.id, l.ad_id, l.contact_id, l.made_contact, l.answered_at, {TRIED_AGAIN} AS again FROM ad_leads l JOIN ad_lead_forms f ON (f.sub_account_id,f.account_id,f.id) = (l.sub_account_id,l.account_id,l.form_id)
       JOIN ad_accounts a ON (a.sub_account_id,a.account_id,a.id) = (f.sub_account_id,f.account_id,f.ad_account_id)
      WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.external_ref = $3 AND a.network = $4 ORDER BY again LIMIT 1"
            ),
            &params,
        )
        .await?
        .first()
        .map(row_of))
}

async fn ad_at(db: &Db, place: &Place, account: &Row, ad_ref: &str) -> Result<Option<Row>, Error> {
    let mut params = place_params(place);
    params.extend([Param::from(id_of(account)), Param::from(ad_ref)]);
    Ok(db.query("SELECT * FROM ads WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND external_ref = $4", &params).await?.first().map(row_of))
}

#[allow(clippy::too_many_arguments)]
async fn insert_lead(db: &Db, place: &Place, form: &Row, lead_id: &str, reason: &str, answers: &Value, at: &str) -> Result<(), Error> {
    let mut params = place_params(place);
    params.extend([
        Param::from(madops_base::ids::new_id()),
        Param::from(id_of(form)),
        Param::from(lead_id),
        Param::from("rejected"),
        Param::from(reason),
        Param::from(madops_base::json::stringify(answers)),
        Param::from(at),
    ]);
    db.query("INSERT INTO ad_leads (sub_account_id, account_id, id, form_id, external_ref, status, reason, answers, answered_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8::jsonb, $9)", &params).await?;
    Ok(())
}

fn rejected_event(ctx: &Ctx, form: &Row, account: &Row) {
    ctx.activity.event(BusinessEventInput::new("marketing.ad-lead.rejected", obj(vec![("formId", json!(id_of(form))), ("adAccountId", json!(id_of(account)))])));
}

async fn contact_of(db: &Db, place: &Place, values: &Map<String, Value>) -> Result<Option<String>, Error> {
    let given = |kind: &str| values.get(kind).and_then(Value::as_str).unwrap_or_default();
    let phone = normalise_phone(given("phone"), Some(&phone_country(db, place).await?));
    contact_holding(db, place, &normalise_email(given("email")).into_iter().chain(phone).collect::<Vec<_>>()).await
}

async fn asks_to_confirm(ctx: &Ctx, channel: &str) -> Result<bool, Error> {
    Ok(match ctx.tools().call(CONSENT_SETTINGS, json!({})).await? {
        CallResult::Ok { data, .. } => data["doubleOptIn"][channel]["value"] != json!(false),
        CallResult::Err(_) => true,
    })
}

pub async fn take_lead(ctx: &Ctx, db: &Db, place: &Place, account: &Row, form: &Row, lead: &Value) -> Result<&'static str, Error> {
    let meta = field(account, "network").as_str() == Some("meta-ads");
    let lead_id = value_string(&lead["id"]);
    let conversation = lead.get("conversation").filter(|c| !c.is_null());
    let held = if meta {
        lock_key(db, &["ad-lead", &place.sub_account_id, "meta-ads", &lead_id]).await?;
        seen_lead(db, place, "meta-ads", &lead_id).await?
    } else {
        let google_form = field(account, "network").as_str() == Some("google-ads") && field(form, "external_ref").as_str() != Some("local-services");
        let mut params = place_params(place);
        params.extend([Param::from(id_of(form)), Param::from(lead_id.as_str()), Param::from_value(&json!(google_form)), Param::from(id_of(account))]);
        let seen = db
            .query(
                &format!(
                    "SELECT l.id, {TRIED_AGAIN} AS again FROM ad_leads l JOIN ad_lead_forms f USING (sub_account_id, account_id)
      WHERE l.sub_account_id = $1 AND l.account_id = $2 AND f.id = l.form_id AND l.external_ref = $4
        AND (l.form_id = $3 OR ($5 AND f.ad_account_id = $6 AND f.external_ref <> 'local-services')) ORDER BY again LIMIT 1"
                ),
                &params,
            )
            .await?
            .first()
            .map(row_of);
        if let Some(seen) = &seen {
            if let Some(conversation) = conversation.and_then(Value::as_object).filter(|c| !c.is_empty()) {
                let mut params = place_params(place);
                params.extend([Param::from(value_string(field(seen, "id"))), Param::from(madops_base::json::stringify(&Value::Object(conversation.clone())))]);
                let updated = db.execute("UPDATE ad_leads SET answers = answers || $4::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND answers <> '{}' AND NOT answers @> $4::jsonb", &params).await?;
                if updated > 0 {
                    ctx.activity.event(BusinessEventInput::new(
                        "marketing.ad-lead.conversation-updated",
                        obj(vec![("leadId", json!(lead_id)), ("formId", json!(id_of(form))), ("adAccountId", json!(id_of(account)))]),
                    ));
                }
            }
        }
        seen
    };
    let ad_ref = lead["adRef"].as_str().map(str::to_owned);
    if let Some(held) = held.as_ref().filter(|h| !waits(h)) {
        if meta
            && field(held, "ad_id").is_null()
            && let (Some(contact_id), Some(ad_ref)) = (field(held, "contact_id").as_str(), &ad_ref)
            && let Some(ad) = ad_at(db, place, account, ad_ref).await?
        {
            let mut params = place_params(place);
            params.extend([Param::from(id_of(held)), Param::from(id_of(&ad))]);
            db.execute("UPDATE ad_leads SET ad_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
            if field(held, "made_contact").as_bool() == Some(true) {
                let at = iso_or_null(field(held, "answered_at")).unwrap_or_default();
                link_contact(ctx, db, place, account, &id_of(&ad), contact_id, &at, "lead-form").await?;
            }
        }
        return Ok("seen");
    }
    let origin = match &ad_ref {
        None => None,
        Some(ad_ref) => ad_at(db, place, account, ad_ref).await?,
    };
    if meta && ad_ref.is_some() && origin.is_none() && lead["newAd"].as_bool() != Some(true) {
        return Ok("seen");
    }
    let ad_id: Option<String> = match &origin {
        Some(o) => Some(value_string(field(o, "id"))),
        None if field(account, "network").as_str() == Some("google-ads") || lead["newAd"].as_bool() == Some(true) => None,
        None => field(form, "ad_id").as_str().map(str::to_owned),
    };
    let (values, fields) = values_of(form, lead);
    let mut answers = Map::new();
    for (k, v) in lead["answers"].as_object().cloned().unwrap_or_default() {
        answers.insert(js_slice(&k, 0, Some(300)), json!(js_slice(&value_string(&v), 0, Some(2_000))));
    }
    if let Some(conversation) = conversation.and_then(Value::as_object) {
        answers.extend(conversation.clone());
    }
    let answers = Value::Object(answers);
    let zone = Some(text(field(account, "time_zone"))).filter(|z| is_time_zone(z)).unwrap_or_else(|| "UTC".into());
    let at = match lead["at"].as_str().and_then(|at| Some((at, date_read(at)?.1))) {
        Some((at, true)) => at.to_owned(),
        Some((at, false)) => at.get(..10).zip(at.get(11..19)).and_then(|(day, time)| try_instant_at(day, time, &zone).ok()).map_or_else(|| at.to_owned(), iso_ms),
        None => iso_ms(ctx.now()),
    };
    if !values.contains_key("email") && !values.contains_key("phone") {
        if held.is_some() {
            return Ok("seen");
        }
        let shared_number = truthy(&lead["answers"]["tracking_number"]) && truthy(&lead["answers"]["phone_extension"]);
        let reason = if shared_number {
            "Google supplied a shared tracking number with an extension. It cannot identify a Contact by phone."
        } else {
            "The answer holds neither an email nor a phone, so no Contact can be matched or made."
        };
        insert_lead(db, place, form, &lead_id, reason, &answers, &at).await?;
        rejected_event(ctx, form, account);
        return Ok("rejected");
    }
    let ad = match &ad_id {
        Some(id) => load_row(db, place, &CAMPAIGN, id, false).await?,
        None => None,
    };
    let ad_name = ad.as_ref().map(|a| text(field(a, "name"))).unwrap_or_default();
    let form_name = text(field(form, "name"));
    let first = [ad_name.clone(), ad_ref.clone().unwrap_or_default(), form_name.clone()].into_iter().find(|s| !s.is_empty()).unwrap_or_else(|| "lead form".into());
    let form_label = if form_name.is_empty() { value_string(field(form, "external_ref")) } else { form_name.clone() };
    let source = js_slice(&format!("Ad: {first} ({}, form {form_label})", text(field(account, "name"))), 0, Some(200));
    let mut ask = values.clone();
    if !fields.is_empty() {
        ask.insert("fields".into(), Value::Object(fields));
    }
    ask.insert("source".into(), json!(source));
    ask.insert("attribution".into(), json!({ "via": "form", "throughId": id_of(form) }));
    ask.insert("unproven".into(), json!(true));
    let late = date_parse(&at).is_some_and(|answered| ctx.now() - answered > LATE_MS);
    let there = if late { contact_of(db, place, &values).await? } else { None };
    if late {
        ask.insert("fromTeam".into(), json!(true));
    }
    let Fitting { result, left_out } = match there {
        Some(id) => Fitting { result: CallResult::Ok { data: json!({ "result": "updated", "contact": { "id": id } }), operation: None }, left_out: Vec::new() },
        None => call_fitting(&ctx.tools(), UPSERT, ask, None, NestedCallOptions::default()).await?,
    };
    let made = match result {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(_) if held.is_some() => return Ok("seen"),
        CallResult::Err(error) => {
            insert_lead(db, place, form, &lead_id, &js_slice(&error.message, 0, Some(1_000)), &answers, &at).await?;
            rejected_event(ctx, form, account);
            return Ok("rejected");
        }
    };
    let contact_id = value_string(&made["contact"]["id"]);
    let created = made["result"].as_str() == Some("created");
    let saved = |kind: &str| values.contains_key(kind) && !left_out.iter().any(|l| l.field == kind);
    let channel = if saved("email") { "email" } else { "sms" };
    let consent = lead.get("consent").filter(|c| c.is_object());
    let accepted = consent.is_some_and(|c| c["accepted"].as_bool() == Some(true));
    let unconfirmed = late && accepted && asks_to_confirm(ctx, channel).await?;
    let mut note = None;
    if late {
        let day = date_of(date_parse(&at).unwrap_or_default(), &place_zone(db, place).await?);
        let day = long_date("en", date_parse(day.as_str()).unwrap_or_default());
        let consent = if unconfirmed { " They agreed to marketing there; ask them to confirm it before you send any." } else { "" };
        note = Some(format!("Answered the lead form \"{form_label}\" on {day}.{consent}"));
    }
    let mut params = place_params(place);
    params.extend([
        Param::from(held.as_ref().map_or_else(madops_base::ids::new_id, id_of)),
        Param::from(id_of(form)),
        Param::from(lead_id.as_str()),
        Param::from(contact_id.as_str()),
        Param::from("added"),
        Param::from(madops_base::json::stringify(&answers)),
        Param::from(at.as_str()),
        Param::from_value(&json!(created)),
        Param::from(ad_id.clone()),
    ]);
    db.query(
        "INSERT INTO ad_leads (sub_account_id, account_id, id, form_id, external_ref, contact_id, status, answers, answered_at, made_contact, ad_id) VALUES ($1, $2, $3, $4, $5, $6, $7, $8::jsonb, $9, $10, $11)
         ON CONFLICT (sub_account_id, account_id, id) DO UPDATE SET contact_id = EXCLUDED.contact_id, status = EXCLUDED.status, reason = NULL, answers = EXCLUDED.answers, made_contact = EXCLUDED.made_contact, ad_id = EXCLUDED.ad_id",
        &params,
    )
    .await?;
    if created && let Some(ad_id) = &ad_id {
        link_contact(ctx, db, place, account, ad_id, &contact_id, &at, "lead-form").await?;
    }
    let wording = consent
        .and_then(|c| c.get("wording").filter(|w| !w.is_null()).map(value_string))
        .or_else(|| field(form, "consent_wording").as_str().map(str::to_owned));
    if accepted && !unconfirmed {
        let evidence = format!(
            "Accepted on the lead form \"{form_label}\" of the ad \"{}\" (ad {}, {}), answer {lead_id} at the network.",
            if ad_name.is_empty() { "ad".to_owned() } else { ad_name.clone() },
            ad_id.clone().unwrap_or_else(|| "unknown".into()),
            text(field(account, "name"))
        );
        let refused = match wording {
            None => Some("the network did not say which words they agreed to.".to_owned()),
            Some(wording) => {
                let asked = json!({ "contactId": contact_id, "channel": channel, "purpose": "marketing", "source": "ad-lead-form", "wording": wording, "at": at, "note": js_slice(&evidence, 0, Some(1_000)) });
                match ctx.tools().call(CONSENT, asked).await? {
                    CallResult::Ok { .. } => None,
                    CallResult::Err(error) => Some(error.message),
                }
            }
        };
        if let Some(why) = refused {
            let said = note.map(|n| format!("{n} ")).unwrap_or_default();
            note = Some(format!("{said}They agreed to marketing on the lead form \"{form_label}\", but it was not recorded: {why} Ask them again before you send any."));
        }
    }
    if meta && lead["kept"].as_bool() == Some(true) {
        let said = note.map(|n| format!("{n} ")).unwrap_or_default();
        note = Some(format!("{said}If they agreed to marketing on the lead form \"{form_label}\" at Meta, that is not recorded here. Ask them again before you send any."));
    }
    log_arrival(ctx, &contact_id, note.as_deref(), &left_out);
    let mut event = BusinessEventInput::new(
        "marketing.ad-lead.submitted",
        obj(vec![
            ("leadId", json!(lead_id)),
            ("formId", json!(id_of(form))),
            ("formRef", field(form, "external_ref").clone()),
            ("formName", json!(form_label)),
            ("adId", json!(ad_id)),
            ("adName", json!(ad_name)),
            ("adAccountId", json!(id_of(account))),
            ("channelAccountId", json!(id_of(account))),
            ("contactId", json!(contact_id)),
            ("answers", answers),
        ]),
    );
    event.record_kind = Some("contact".into());
    event.record_id = Some(contact_id);
    if late {
        event.data.insert("history".into(), json!(true));
    }
    ctx.activity.event(event);
    Ok("added")
}

#[derive(Clone)]
pub struct LeadsAsk {
    pub account_id: String,
    pub network: Net,
    pub token: String,
    pub ref_: String,
    pub forms: Vec<String>,
    pub since: Option<String>,
    pub local_services: bool,
}

pub async fn known_form_refs(db: &Db, place: &Place, account: &Row) -> Result<Vec<String>, Error> {
    let mut params = place_params(place);
    params.extend([Param::from(id_of(account)), Param::from_value(&json!(field(account, "network").as_str() != Some("google-ads")))]);
    let found = rows_of(
        &db.query(
            "SELECT lead_form_ref AS ref FROM ads WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND lead_form_ref IS NOT NULL
     UNION SELECT external_ref AS ref FROM ad_lead_forms WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND CASE WHEN $4 THEN ad_id IS NOT NULL ELSE external_ref <> 'local-services' END ORDER BY ref",
            &params,
        )
        .await?,
    );
    Ok(found.iter().map(|f| value_string(field(f, "ref"))).collect())
}

pub async fn leads_ask(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, account: &Row) -> Result<Option<LeadsAsk>, Error> {
    if !takes_leads(db, place, account).await? {
        return Ok(None);
    }
    let forms = known_form_refs(db, place, account).await?;
    let local_services = field(account, "has_local_services").as_bool() == Some(true);
    if forms.is_empty() && !local_services {
        return Ok(None);
    }
    let since = iso_or_null(field(account, "forms_read_at"));
    let link = lead_connection(ctx, db, nets, account).await?;
    Ok(Some(LeadsAsk { account_id: id_of(account), network: link.network, token: link.token, ref_: link.ref_, forms, since, local_services }))
}

fn form_read(form_ref: Option<&str>, answer: Answer) -> Value {
    json!({ "formRef": form_ref, "answer": answer.value() })
}

async fn read_google_leads(network: &Net, token: &str, ref_: &str, forms: bool, since: Option<&str>, local_services: bool) -> Vec<Value> {
    let mut reads = Vec::new();
    if forms && network.has("accountFormLeads") {
        let answer = Answer::of(network.call_some("accountFormLeads", vec![Some(json!(token)), Some(json!(ref_)), since.map(|s| json!(s))]).await);
        reads.push(form_read(None, answer));
    }
    if local_services && network.has("localServicesLeads") {
        let answer = Answer::of(network.call("localServicesLeads", vec![json!(token), json!(ref_)]).await);
        reads.push(form_read(Some("local-services"), answer));
    }
    reads
}

pub async fn read_lead_forms(ask: &LeadsAsk) -> Vec<Value> {
    if ask.network.has("accountFormLeads") {
        return read_google_leads(&ask.network, &ask.token, &ask.ref_, !ask.forms.is_empty(), ask.since.as_deref(), ask.local_services).await;
    }
    let mut reads = Vec::new();
    for form_ref in &ask.forms {
        let answer = Answer::of(ask.network.call("leads", vec![json!(ask.token), json!(ask.ref_), json!(form_ref)]).await);
        let value = answer.value();
        let goes_on = value["ok"].as_bool() == Some(true) || value["pageLost"].is_string();
        reads.push(form_read(Some(form_ref), answer));
        if !goes_on {
            break;
        }
    }
    reads
}

#[derive(Default)]
pub struct Took {
    pub added: i64,
    pub rejected: i64,
    pub forms: i64,
}

async fn waiting_leads(db: &Db, place: &Place, form: &Row) -> Result<Vec<Value>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(id_of(form)));
    let found = db
        .query(
            &format!("SELECT l.external_ref, l.answers, l.answered_at FROM ad_leads l WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.form_id = $3 AND {TRIED_AGAIN} ORDER BY l.answered_at DESC, l.id DESC LIMIT 200"),
            &params,
        )
        .await?;
    Ok(rows_of(&found)
        .iter()
        .map(|l| {
            let ad_ref = field(l, "answers")["adGroupAd"].as_str().and_then(|a| a.rsplit('/').next()).map(str::to_owned);
            json!({ "id": field(l, "external_ref"), "formRef": field(form, "external_ref"), "adRef": ad_ref, "answers": field(l, "answers"), "at": iso_or_null(field(l, "answered_at")), "consent": null, "kept": true })
        })
        .collect())
}

pub async fn take_leads(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, account: &Row, reads: Option<&[Value]>, asked: &Row) -> Result<Took, Error> {
    if !takes_leads(db, place, account).await? || field(account, "token_secret_id") != field(asked, "token_secret_id") {
        return Ok(Took::default());
    }
    let forms = forms_of(ctx, db, place, account, None).await?;
    let Some(reads) = reads else { return Ok(Took { forms: forms.len() as i64, ..Took::default() }) };
    let mut took = Took::default();
    let mut updated = 0;
    let mut by_ref: HashMap<String, Row> = forms.iter().map(|f| (value_string(field(f, "external_ref")), f.clone())).collect();
    let mut given: HashSet<String> = HashSet::new();
    for read in reads {
        let form_ref = read["formRef"].as_str();
        let answer = &read["answer"];
        if answer["ok"].as_bool() != Some(true) {
            if answer["revoked"].as_bool() == Some(true) {
                ad_account_revoked(ctx, place, nets, asked, &value_string(&answer["reason"]));
            }
            continue;
        }
        for lead in answer["leads"].as_array().cloned().unwrap_or_default() {
            given.insert(value_string(&lead["id"]));
            let ref_ = form_ref.map_or_else(|| value_string(&lead["formRef"]), str::to_owned);
            let form = match by_ref.get(&ref_) {
                Some(form) => form.clone(),
                None => {
                    let name = if lead["formName"].is_null() { json!(ref_) } else { lead["formName"].clone() };
                    let form = ensure_lead_form(ctx, db, place, &id_of(account), LeadAd { id: None, name, content: Value::Null, lead_form_ref: ref_.clone() }, json!({})).await?;
                    by_ref.insert(ref_.clone(), form.clone());
                    form
                }
            };
            match take_lead(ctx, db, place, account, &form, &lead).await? {
                "added" => took.added += 1,
                "rejected" => took.rejected += 1,
                _ => {}
            }
        }
        if form_ref.is_none() {
            let mut params = place_params(place);
            params.extend([Param::from(id_of(account)), Param::from(iso_ms(ctx.now()))]);
            updated += db.execute("UPDATE ad_accounts SET forms_read_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND forms_read_at IS DISTINCT FROM $4", &params).await?;
        }
        let mut params = place_params(place);
        params.extend([Param::from(id_of(account)), Param::from(form_ref.map(str::to_owned))]);
        updated += db.execute(
            "UPDATE ad_lead_forms SET read_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND (external_ref = $4 OR ($4::text IS NULL AND external_ref <> 'local-services'))",
            &params,
        )
        .await?;
    }
    for form in &forms {
        for lead in waiting_leads(db, place, form).await? {
            if !given.contains(&value_string(&lead["id"])) && take_lead(ctx, db, place, account, form, &lead).await? == "added" {
                took.added += 1;
            }
        }
    }
    if updated > 0 {
        ctx.activity.event(BusinessEventInput::new("marketing.ad-leads.synced", obj(vec![("adAccountId", json!(id_of(account))), ("added", json!(took.added)), ("rejected", json!(took.rejected))])));
    }
    took.forms = by_ref.len() as i64;
    Ok(took)
}

struct Selected {
    form: Option<Row>,
    account: Row,
    ad: Option<Row>,
}

async fn form_at(db: &Db, place: &Place, account: &Row, form_ref: &Value, lock: bool) -> Result<Option<Row>, Error> {
    let mut params = place_params(place);
    params.extend([Param::from(id_of(account)), Param::from_value(form_ref)]);
    let sql = format!("SELECT * FROM ad_lead_forms WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND external_ref = $4{}", if lock { " FOR UPDATE" } else { "" });
    Ok(db.query(&sql, &params).await?.first().map(row_of))
}

async fn page_forms(ctx: &Ctx, nets: &AdNets, account: &Row, pages: Vec<String>) -> Result<(Vec<Value>, Option<String>), Error> {
    if pages.is_empty() || !nets.get(&value_string(field(account, "network"))).is_some_and(|n| n.has("leadForms")) {
        return Ok((Vec::new(), None));
    }
    let link = connection(Some(ctx), db_of(ctx)?, nets, account, false).await?;
    let read = outside(ctx, again(OutsideAgain::Reads), move || async move {
        let reads = pages.iter().map(|page| link.network.call("leadForms", vec![json!(link.token), json!(link.ref_), json!(page)]));
        Ok(Value::Array(futures::future::join_all(reads).await.into_iter().map(|a| Answer::of(a).value()).collect()))
    })
    .await?;
    let mut forms = Vec::new();
    let mut problem = None;
    for answer in read.as_array().into_iter().flatten() {
        if answer["ok"].as_bool() == Some(true) {
            forms.extend(answer["forms"].as_array().cloned().unwrap_or_default());
        } else {
            problem.get_or_insert_with(|| value_string(&answer["reason"]));
        }
    }
    Ok((forms, problem))
}

fn every_page(account: &Row) -> Vec<String> {
    field(account, "pages").as_array().into_iter().flatten().filter_map(|p| p["ref"].as_str().map(str::to_owned)).collect()
}

async fn selected_form(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, input: &Value, lock: bool) -> Result<Selected, Error> {
    let ad_id = input.get("adId").and_then(Value::as_str).filter(|s| !s.is_empty());
    let form_id = input.get("formId").and_then(Value::as_str).filter(|s| !s.is_empty());
    let form_ref = input.get("formRef").and_then(Value::as_str).filter(|s| !s.is_empty());
    if [ad_id, form_id, form_ref].iter().flatten().count() != 1 {
        return Err(invalid("formId", "Choose an ad or a lead form.").into());
    }
    if let Some(form_ref) = form_ref {
        let Some(account_id) = input.get("adAccountId").and_then(Value::as_str) else { return Err(invalid("adAccountId", "Name the ad account the form belongs to.").into()) };
        let account = ad_account_here(ctx, db, place, nets, account_id, false).await?;
        return Ok(Selected { form: form_at(db, place, &account, &json!(form_ref), lock).await?, account, ad: None });
    }
    if let Some(form_id) = form_id {
        let Some(form) = load_row(db, place, &LEAD_FORM, form_id, lock).await? else { return Err(not_found().into()) };
        let account = ad_account_here(ctx, db, place, nets, &value_string(field(&form, "ad_account_id")), false).await?;
        return Ok(Selected { form: Some(form), account, ad: None });
    }
    let mut params = place_params(place);
    params.push(Param::from(ad_id));
    let Some(ad) = db.query("SELECT * FROM ads WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?.first().map(row_of) else { return Err(not_found().into()) };
    let account = ad_account_here(ctx, db, place, nets, &value_string(field(&ad, "ad_account_id")), false).await?;
    let form = form_at(db, place, &account, field(&ad, "lead_form_ref"), lock).await?;
    Ok(Selected { form, account, ad: Some(ad) })
}

fn visible_answers(sight: &RecordVisibility, form: &Row, answers: &Value) -> Value {
    let mapping = mapping_of(form);
    let hidden: HashSet<String> = with_other_forms_set(sight.hidden_fields.iter()).into_iter().collect();
    let local = field(form, "external_ref").as_str() == Some("local-services");
    let mut out = Map::new();
    for (question, answer) in answers.as_object().cloned().unwrap_or_default() {
        if local {
            if !hidden.is_empty() && SPOKEN.is_match(&question) {
                continue;
            }
            if hidden.contains("phone") && ["tracking_number", "phone_number", "phone_extension"].contains(&question.as_str()) {
                continue;
            }
        }
        let key = question.to_lowercase();
        let target = target_of(&mapping, &question).cloned();
        let usual = DEFAULT_MAPPING.iter().find(|(k, _)| *k == key).map(|(_, v)| (*v).to_owned());
        if (target.as_deref() == Some("name") || usual.as_deref() == Some("name")) && (hidden.contains("firstName") || hidden.contains("lastName")) {
            continue;
        }
        if hidden.contains(target.as_deref().unwrap_or("")) || hidden.contains(usual.as_deref().unwrap_or("")) {
            continue;
        }
        out.insert(question, answer);
    }
    Value::Object(out)
}

pub struct MetaLeads {
    pub platform: Platform,
}

#[async_trait]
impl MetaLeadReceiver for MetaLeads {
    async fn receive(&self, notice: &MetaLeadNotice) -> Result<(), Error> {
        let db = Database::borrow(&self.platform.database.migrator).await?;
        let targets = rows_of(
            &db.query(
                &format!("SELECT t.account_id::text, t.sub_account_id::text, t.id::text, NOT t.own AS new_ad, t.alone FROM (
        SELECT a.*, CASE WHEN $3::text IS NOT NULL THEN EXISTS (SELECT 1 FROM ads d WHERE (d.sub_account_id,d.account_id,d.ad_account_id) = (a.sub_account_id,a.account_id,a.id) AND d.external_ref = $3)
          ELSE u.uses OR EXISTS (SELECT 1 FROM ad_lead_forms f WHERE (f.sub_account_id,f.account_id,f.ad_account_id) = (a.sub_account_id,a.account_id,a.id) AND f.external_ref = $2 AND f.mapping <> '{{}}')
            OR EXISTS (SELECT 1 FROM workflows w JOIN workflow_versions v ON (v.account_id,v.workflow_id,v.number) = (w.account_id,w.id,w.live_version), jsonb_array_elements(v.definition->'triggers') g
              WHERE (w.sub_account_id,w.account_id) = (a.sub_account_id,a.account_id) AND w.status = 'published' AND w.deleted_at IS NULL AND g->>'kind' = 'lead-form.submitted'
                AND g->'options'->>'channelAccountId' = a.id::text AND g->'options'->>'formId' = $2) END AS own,
          u.uses AND NOT EXISTS (SELECT 1 FROM ad_accounts b WHERE b.network = 'meta-ads' AND b.status <> 'disconnected' AND b.id <> a.id
            AND (b.pages @> $1::jsonb OR EXISTS (SELECT 1 FROM ads o WHERE (o.sub_account_id,o.account_id,o.ad_account_id) = (b.sub_account_id,b.account_id,b.id) AND o.lead_form_ref = $2))) AS alone
        FROM ad_accounts a, LATERAL (SELECT EXISTS (SELECT 1 FROM ads d WHERE (d.sub_account_id,d.account_id,d.ad_account_id) = (a.sub_account_id,a.account_id,a.id) AND d.lead_form_ref = $2) AS uses) u
        WHERE a.network = 'meta-ads' AND {TAKES_LEADS} AND a.pages @> $1::jsonb
          AND tenancy.sub_account_live(a.account_id, a.sub_account_id)) t
      WHERE t.own OR ($3::text IS NOT NULL AND (t.alone OR (t.status = 'connected'
        AND NOT EXISTS (SELECT 1 FROM ads o JOIN ad_accounts b ON (b.sub_account_id,b.account_id,b.id) = (o.sub_account_id,o.account_id,o.ad_account_id)
          WHERE b.network = 'meta-ads' AND o.external_ref = $3 AND b.external_ref <> t.external_ref))))"),
                &[Param::from(madops_base::json::stringify(&json!([{ "ref": notice.page_id }]))), Param::from(notice.form_id.as_str()), Param::from(notice.ad_id.clone())],
            )
            .await?,
        );
        drop(db);
        let runtime = self.platform.runtime();
        let mut failed = None;
        for target in &targets {
            let mut input = json!({ "adAccountId": value_string(field(target, "id")), "pageId": notice.page_id, "formId": notice.form_id, "leadId": notice.lead_id });
            if let Some(ad_id) = &notice.ad_id {
                input["adId"] = json!(ad_id);
            }
            if field(target, "new_ad").as_bool() == Some(true) {
                input["newAd"] = json!(true);
                input["alone"] = field(target, "alone").clone();
            }
            let tenant = TenantContext::new(
                value_string(field(target, "account_id")),
                Some(value_string(field(target, "sub_account_id"))),
                Principal { kind: PrincipalKind::System, id: "marketing.meta-lead".into(), on_behalf_of: None },
                1,
            );
            if let CallResult::Err(error) = runtime.run(RECEIVE, input, CallOptions::new(tenant, Surface::Workflow)).await {
                failed.get_or_insert(error.message);
            }
        }
        failed.map_or(Ok(()), |message| Err(Error::other(message)))
    }
}

pub fn meta_lead_receiver(platform: &Platform) -> Arc<dyn MetaLeadReceiver> {
    Arc::new(MetaLeads { platform: platform.clone() })
}

async fn mapping_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let Selected { form: there, ad, account } = selected_form(&ctx, db, &place, &nets, &input, true).await?;
    if there.is_none() && let Some(form_ref) = input.get("formRef").and_then(Value::as_str).filter(|r| !r.is_empty()) {
        let (forms, problem) = page_forms(&ctx, &nets, &account, every_page(&account)).await?;
        let Some(found) = forms.iter().find(|f| f["ref"].as_str() == Some(form_ref)) else {
            return Err(invalid("formRef", problem.unwrap_or_else(|| "No Page connected to this ad account has that lead form.".into())).into());
        };
        let tx = db_of(&ctx)?;
        let lead_ad = LeadAd { id: None, name: found["name"].clone(), content: Value::Null, lead_form_ref: form_ref.to_owned() };
        let row = ensure_lead_form(&ctx, tx, &place, &id_of(&account), lead_ad, input["mapping"].clone()).await?;
        return Ok(form_out(&change_row(&ctx, tx, &place, &LEAD_FORM, &row, &obj(vec![("mapping", input["mapping"].clone())]), false).await?.0));
    }
    let Some(there) = there else {
        let Some(ad) = ad.filter(|a| field(a, "lead_form_ref").is_string()) else {
            return Err(invalid("adId", "This ad has no lead form at its network yet; publish it with a lead form first.").into());
        };
        let campaign = load_row(db, &place, &CAMPAIGN, &id_of(&ad), false).await?;
        let lead_ad = LeadAd {
            id: Some(id_of(&ad)),
            name: campaign.as_ref().map_or(Value::Null, |c| field(c, "name").clone()),
            content: campaign.as_ref().map_or(Value::Null, |c| field(c, "content").clone()),
            lead_form_ref: value_string(field(&ad, "lead_form_ref")),
        };
        let row = ensure_lead_form(&ctx, db, &place, &id_of(&account), lead_ad, input["mapping"].clone()).await?;
        return Ok(form_out(&change_row(&ctx, db, &place, &LEAD_FORM, &row, &obj(vec![("mapping", input["mapping"].clone())]), false).await?.0));
    };
    let (row, changed) = change_row(&ctx, db, &place, &LEAD_FORM, &there, &obj(vec![("mapping", input["mapping"].clone())]), false).await?;
    Ok(if changed { form_out(&row) } else { kept(&ctx, form_out(&row)) })
}

async fn ad_leads_sync(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let accounts = match input.get("adAccountId").and_then(Value::as_str) {
        None => connected_ad_accounts(&ctx, db, &place, &nets, false).await?,
        Some(id) => vec![ad_account_here(&ctx, db, &place, &nets, id, false).await?],
    };
    let mut asks = Vec::new();
    for account in &accounts {
        if let Some(ask) = leads_ask(&ctx, db, &place, &nets, account).await? {
            asks.push(ask);
        }
    }
    let mut reads = Value::Object(Map::new());
    if !asks.is_empty() {
        reads = outside(&ctx, again(OutsideAgain::Reads), move || async move {
            let mut reads = Map::new();
            for ask in &asks {
                reads.insert(ask.account_id.clone(), Value::Array(read_lead_forms(ask).await));
            }
            Ok(Value::Object(reads))
        })
        .await?;
    }
    let tx = db_of(&ctx)?;
    let mut total = Took::default();
    for account in &accounts {
        let Some(now) = load_row(tx, &place, &AD_ACCOUNT, &id_of(account), true).await? else { continue };
        let got = take_leads(&ctx, tx, &place, &nets, &now, reads.get(id_of(account)).and_then(Value::as_array).map(Vec::as_slice), account).await?;
        total.added += got.added;
        total.rejected += got.rejected;
        total.forms += got.forms;
    }
    let out = json!({ "added": total.added, "rejected": total.rejected, "forms": total.forms });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn rejected_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let Some(form) = selected_form(&ctx, db, &place, &nets, &input, false).await?.form else { return Ok(json!({ "form": null, "rejected": [] })) };
    let mut params = place_params(&place);
    params.push(Param::from(id_of(&form)));
    let found = rows_of(&db.query("SELECT * FROM ad_leads WHERE sub_account_id = $1 AND account_id = $2 AND form_id = $3 AND status = 'rejected' ORDER BY answered_at DESC, id DESC LIMIT 200", &params).await?);
    let sight = contact_sight(&ctx, &place).await?;
    let rejected: Vec<Value> = found
        .iter()
        .map(|r| {
            let answers = if field(r, "answers").is_null() { json!({}) } else { field(r, "answers").clone() };
            json!({
                "id": id_of(r),
                "answeredAt": iso_or_null(field(r, "answered_at")).unwrap_or_else(|| "1970-01-01T00:00:00.000Z".into()),
                "reason": text(field(r, "reason")),
                "answers": visible_answers(&sight, &form, &answers),
            })
        })
        .collect();
    Ok(json!({ "form": form_out(&form), "rejected": rejected }))
}

async fn ad_leads_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    take_due(db_of(&ctx)?, &event.event_id).await?;
    Ok(kept(&ctx, json!({ "adAccountId": null, "added": 0, "rejected": 0 })))
}

fn has_page(row: Option<&Row>, page_id: &str) -> bool {
    row.is_some_and(|r| {
        field(r, "network").as_str() == Some("meta-ads")
            && field(r, "pages").as_array().is_some_and(|pages| pages.iter().any(|p| p["ref"].as_str() == Some(page_id)))
    })
}

async fn ad_leads_receive(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let nets = ad_networks_of(&ctx).await?;
    let page_id = text(&input["pageId"]);
    let account = load_row(db, &place, &AD_ACCOUNT, &text(&input["adAccountId"]), false).await?;
    let lead_id = text(&input["leadId"]);
    let Some(account) = account.filter(|a| has_page(Some(a), &page_id)) else { return Ok(kept(&ctx, json!({ "taken": false }))) };
    if !takes_leads(db, &place, &account).await? {
        return Ok(kept(&ctx, json!({ "taken": false })));
    }
    if seen_lead(db, &place, "meta-ads", &lead_id).await?.is_some_and(|l| !waits(&l)) {
        return Ok(kept(&ctx, json!({ "taken": false })));
    }
    let link = lead_connection(&ctx, db, &nets, &account).await?;
    if !link.network.has("lead") {
        return Err(Error::other("Meta lead retrieval is unavailable."));
    }
    let mut notice = json!({ "pageId": page_id, "formId": text(&input["formId"]), "leadId": lead_id });
    if let Some(ad_id) = input.get("adId").and_then(Value::as_str).filter(|a| !a.is_empty()) {
        notice["adId"] = json!(ad_id);
    }
    if input["newAd"].as_bool() == Some(true) && field(&account, "status").as_str() == Some("connected") {
        notice["adOf"] = json!(link.ref_);
        notice["alone"] = json!(input["alone"].as_bool() == Some(true));
    }
    if form_at(db, &place, &account, &notice["formId"], false).await?.is_none() {
        notice["named"] = json!(true);
    }
    let mut lead = outside(&ctx, again(OutsideAgain::Reads), move || async move { link.network.call("lead", vec![json!(link.token), notice]).await.map_err(Error::from) }).await?;
    if lead.is_null() {
        return Ok(kept(&ctx, json!({ "taken": false })));
    }
    if input["newAd"].as_bool() == Some(true) {
        lead["newAd"] = json!(true);
    }
    let tx = db_of(&ctx)?;
    let now = load_row(tx, &place, &AD_ACCOUNT, &id_of(&account), true).await?;
    let Some(now) = now.filter(|n| has_page(Some(n), &page_id) && field(n, "token_secret_id") == field(&account, "token_secret_id")) else {
        return Ok(kept(&ctx, json!({ "taken": false })));
    };
    if !takes_leads(tx, &place, &now).await? {
        return Ok(kept(&ctx, json!({ "taken": false })));
    }
    let form_ref = text(&lead["formRef"]);
    let mut ad = match lead["adRef"].as_str() {
        Some(ad_ref) => ad_at(tx, &place, &now, ad_ref).await?,
        None => None,
    };
    if let Some(found) = ad.as_ref().filter(|a| field(a, "lead_form_ref").is_null()) {
        ad = Some(change_row(&ctx, tx, &place, &AD, found, &obj(vec![("lead_form_ref", json!(form_ref))]), true).await?.0);
    }
    let known = forms_of(&ctx, tx, &place, &now, Some(&form_ref)).await?.into_iter().next();
    let form = match known {
        Some(form) if ad.is_none() || !field(&form, "ad_id").is_null() => Some(form),
        None if ad.is_none() && lead["adRef"].is_string() && lead["newAd"].as_bool() != Some(true) => None,
        _ => {
            let name = if lead["formName"].is_null() { json!(form_ref) } else { lead["formName"].clone() };
            Some(ensure_lead_form(&ctx, tx, &place, &id_of(&now), LeadAd { id: ad.as_ref().map(id_of), name, content: Value::Null, lead_form_ref: form_ref }, json!({})).await?)
        }
    };
    let taken = match &form {
        Some(form) => Some(take_lead(&ctx, tx, &place, &now, form, &lead).await?),
        None => None,
    };
    let out = json!({ "taken": matches!(taken, Some("added" | "rejected")) });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn forms_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let account = ad_account_here(&ctx, db, &place, &nets, &text(&input["adAccountId"]), false).await?;
    let all = input["allPages"].as_bool() == Some(true);
    let pages = if all {
        every_page(&account)
    } else {
        input.get("pageRef").and_then(Value::as_str).or_else(|| field(&account, "default_page_ref").as_str()).map(str::to_owned).into_iter().collect()
    };
    let (mut listed, problem) = if all && field(&account, "status").as_str() != Some("connected") {
        (Vec::new(), Some(format!("{} needs to reconnect.", value_string(field(&account, "name")))))
    } else {
        page_forms(&ctx, &nets, &account, pages).await?
    };
    if let Some(problem) = problem.as_ref().filter(|_| !all) {
        let network = nets.get(&value_string(field(&account, "network"))).map(|n| n.label().to_string()).unwrap_or_default();
        return Err(invalid("pageRef", format!("{network} could not list the page's forms just now: {problem}")).into());
    }
    let mut params = place_params(&place);
    params.push(Param::from(id_of(&account)));
    let known = rows_of(&db_of(&ctx)?.query("SELECT id, external_ref, name FROM ad_lead_forms WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 ORDER BY name, id", &params).await?);
    if all {
        listed.sort_by_key(|f| f["status"].as_str() != Some("active"));
        for row in &known {
            if !listed.iter().any(|f| &f["ref"] == field(row, "external_ref")) {
                listed.push(json!({ "ref": field(row, "external_ref"), "name": field(row, "name"), "status": "" }));
            }
        }
    }
    let forms: Vec<Value> = listed
        .iter()
        .map(|f| {
            let id = known.iter().find(|row| field(row, "external_ref") == &f["ref"]).map(id_of);
            json!({ "ref": f["ref"], "name": f["name"], "status": f["status"], "id": id, "questions": f.get("questions").cloned().unwrap_or_else(|| json!([])) })
        })
        .collect();
    Ok(json!({ "forms": forms, "problem": problem }))
}

async fn sources_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    ad_account_here(&ctx, db, &place, &nets, &text(&input["adAccountId"]), false).await?;
    let mut params = place_params(&place);
    params.push(Param::from(text(&input["adAccountId"])));
    let found = rows_of(
        &db.query(
            "SELECT f.id, f.external_ref AS ref, f.name, count(l.id) FILTER (WHERE l.status = 'added')::int AS added, count(l.id) FILTER (WHERE l.status = 'rejected')::int AS rejected,
         ARRAY(SELECT DISTINCT q FROM ad_leads a CROSS JOIN LATERAL jsonb_object_keys(a.answers) q
               WHERE a.sub_account_id = f.sub_account_id AND a.account_id = f.account_id AND a.form_id = f.id
               AND (f.external_ref <> 'local-services' OR (q !~ '^(message|recording)_[0-9]+$' AND q NOT IN ('tracking_number', 'phone_extension'))) ORDER BY q) AS questions
         FROM ad_lead_forms f LEFT JOIN ad_leads l ON l.sub_account_id = f.sub_account_id AND l.account_id = f.account_id AND l.form_id = f.id
         WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.ad_account_id = $3 GROUP BY f.sub_account_id, f.account_id, f.id ORDER BY f.name, f.id",
            &params,
        )
        .await?,
    );
    Ok(json!({ "sources": found }))
}

async fn received_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let Some(form) = selected_form(&ctx, db, &place, &nets, &input, false).await?.form else { return Err(not_found().into()) };
    let mut params = place_params(&place);
    params.push(Param::from(id_of(&form)));
    let found = rows_of(
        &db.query(
            "SELECT id, contact_id, answered_at, answers FROM ad_leads WHERE sub_account_id = $1 AND account_id = $2 AND form_id = $3 AND status = 'added' ORDER BY answered_at DESC, id DESC LIMIT 25",
            &params,
        )
        .await?,
    );
    if found.is_empty() {
        return Ok(json!({ "leads": [] }));
    }
    let mut ids: Vec<String> = Vec::new();
    for lead in &found {
        let id = value_string(field(lead, "contact_id"));
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let visible: HashSet<String> = match ctx.tools().call("contacts.list", json!({ "ids": ids })).await? {
        CallResult::Ok { data, .. } => data["contacts"].as_array().cloned().unwrap_or_default().iter().map(|c| value_string(&c["id"])).collect(),
        CallResult::Err(_) => return Ok(json!({ "leads": [] })),
    };
    let sight = contact_sight(&ctx, &place).await?;
    let leads: Vec<Value> = found
        .iter()
        .filter(|l| visible.contains(&value_string(field(l, "contact_id"))))
        .map(|l| json!({ "id": id_of(l), "answeredAt": iso_or_null(field(l, "answered_at")), "answers": visible_answers(&sight, &form, field(l, "answers")) }))
        .collect();
    Ok(json!({ "leads": leads }))
}

pub fn lead_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "ad-leads.mapping.update",
            title: "Map an ad lead form's questions to fields",
            description: "Maps an ad's lead form questions to Contact fields (firstName, lastName, name, email, phone, city, companyName, or a custom field's key). Name the form by an ad of it, by its id, or by adAccountId with its formRef from ad-leads.forms.list, which also works before the first lead. A question left out keeps its usual meaning (full_name, email, phone_number...). Undo puts the earlier mapping back.",
            input: z::object([("adId", ID.clone().optional()), ("formId", ID.clone().optional()), ("adAccountId", ID.clone().optional()), ("formRef", z::string().min(1).max(500).optional()), ("mapping", z::record(z::string().min(1).max(300), z::string().min(1).max(100)))]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("adId", ID.clone().nullable()), ("name", z::string()), ("mapping", z::record(z::string(), z::string())), ("consentWording", z::string().nullable()), ("readAt", instant().nullable())]),
            tables: vec!["ad_lead_forms"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad lead forms and the Contacts they make.") },
            examples: vec![json!({ "adId": EXAMPLE_ID, "mapping": { "full_name": "name", "email": "email", "phone_number": "phone" } })],
            handler: handler(mapping_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-leads.sync",
            title: "Bring ad lead form answers in now",
            description: "Reads new form submissions and Local Services leads for an ad account (or every connected one) now: each new answer becomes a Contact (matched by email or phone), with the ad as its source; one with neither email nor phone is kept in the form's rejected list with why.",
            input: z::object([("adAccountId", ID.clone().optional())]),
            output: z::object([("added", z::number().int()), ("rejected", z::number().int()), ("forms", z::number().int())]),
            tables: vec!["ad_accounts", "ad_lead_forms", "ad_leads"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The Contacts made stand; delete one if it should not."),
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad lead forms and the Contacts they make.") },
            examples: vec![json!({  })],
            includes: vec!["contacts.upsert", "consent.record", CONSENT_SETTINGS],
            handler: handler(ad_leads_sync),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-leads.rejected.list",
            title: "List an ad lead form's rejected answers",
            description: "The answers to an ad's lead form that made no Contact, newest first, with why (no email and no phone, or the Contact's own refusal). An answer to a Contact field your Role hides is left out.",
            input: z::object([("adId", ID.clone().optional()), ("formId", ID.clone().optional()), ("adAccountId", ID.clone().optional()), ("formRef", z::string().min(1).max(500).optional())]),
            output: z::object([("form", z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("adId", ID.clone().nullable()), ("name", z::string()), ("mapping", z::record(z::string(), z::string())), ("consentWording", z::string().nullable()), ("readAt", instant().nullable())]).nullable()), ("rejected", z::array(z::object([("id", ID.clone()), ("answeredAt", instant()), ("reason", z::string()), ("answers", z::record(z::string(), z::string()))])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad lead forms and the Contacts they make.") },
            examples: vec![json!({ "adId": EXAMPLE_ID })],
            handler: handler(rejected_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-leads.check",
            title: "Read an ad account's lead forms",
            description: "Consumes a lead timer left by an older release. The hourly ads sync reads the forms.",
            input: due_event(),
            output: z::object([("adAccountId", ID.clone().nullable()), ("added", z::number().int()), ("rejected", z::number().int())]),
            tables: vec!["ad_accounts", "ad_lead_forms", "ad_leads"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The Contacts made stand."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad lead forms and the Contacts they make.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "ad-leads.check-due", "recordKind": null, "recordId": null, "data": { "adAccountId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-18T10:00:00.000Z" })],
            handler: handler(ad_leads_check),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-leads.receive",
            title: "Receive a Meta lead",
            description: "Takes a verified Page lead notification for a connected ad account.",
            input: z::object([("adAccountId", ID.clone()), ("pageId", z::string().min(1).max(64)), ("formId", z::string().min(1).max(64)), ("leadId", z::string().min(1).max(64)), ("adId", z::string().max(64).optional()), ("newAd", z::boolean().optional()), ("alone", z::boolean().optional())]),
            output: z::object([("taken", z::boolean())]),
            tables: vec!["ad_lead_forms", "ad_leads", "ads"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The Contacts made stand."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad lead forms and the Contacts they make.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID, "pageId": "123", "formId": "456", "leadId": "789" })],
            platform_calls: vec!["contacts.upsert", "consent.record", CONSENT_SETTINGS],
            handler: handler(ad_leads_receive),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-leads.forms.list",
            title: "List a page's lead forms",
            description: "The lead forms a page already holds at its ad account's network (its default page when pageRef is absent), each with its ref, name, status and questions, to use one with ads.create's leadFormRef instead of making a new one, to map its questions with ad-leads.mapping.update, or as formId of the workflow trigger lead-form.submitted. With allPages, the forms of every page of the ad account and those known here (id), and in problem why the network could not be read. Asks the network each time.",
            input: z::object([("adAccountId", ID.clone()), ("pageRef", z::string().min(1).max(500).optional()), ("allPages", z::boolean().optional())]),
            output: z::object([("forms", z::array(z::object([("ref", z::string()), ("name", z::string()), ("status", z::string()), ("id", ID.clone().nullable()), ("questions", z::array(z::object([("key", z::string()), ("label", z::string())])))]))), ("problem", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad lead forms and the Contacts they make.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID }), json!({ "adAccountId": EXAMPLE_ID, "allPages": true })],
            handler: handler(forms_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-leads.sources.list",
            title: "List lead sources on an ad account",
            description: "The forms and Local Services leads received on an ad account, with their added and rejected counts and question names for mapping.",
            input: z::object([("adAccountId", ID.clone())]),
            output: z::object([("sources", z::array(z::object([("id", ID.clone()), ("ref", z::string()), ("name", z::string()), ("added", z::number()), ("rejected", z::number()), ("questions", z::array(z::string()))])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad lead forms and the Contacts they make.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID })],
            handler: handler(sources_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "ad-leads.received.list",
            title: "Read recent leads added to Contacts",
            description: "Use this to read the latest 25 accepted submissions for one lead source, including Local Services messages and recording links as supplied by Google. Hidden Contact fields are omitted.",
            input: z::object([("formId", ID.clone())]),
            output: z::object([("leads", z::array(z::object([("id", ID.clone()), ("answeredAt", instant()), ("answers", z::record(z::string(), z::string()))])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad lead forms and the Contacts they make.") },
            examples: vec![json!({ "formId": EXAMPLE_ID })],
            includes: vec!["contacts.list"],
            handler: handler(received_list),
            ..Tool::default()
        }),
    ]
}

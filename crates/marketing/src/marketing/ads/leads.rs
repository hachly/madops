// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, OutsideAgain, kept};
use madops_base::db::{Database, Db, Param};
use madops_base::error::Error;
use madops_base::js::{date_parse, truthy};
use madops_base::json::iso_ms;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::record::util::lock_key;
use madops_base::runtime::CallOptions;
use madops_base::seams::declared::marketing::MetaLeadReceiver;
use madops_base::seams::engine::{DueEvent, due_event, take_due};
use madops_base::seams::networks::MetaLeadNotice;
use madops_base::shared::hidden_addresses::with_other_forms_set;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Surface, Tool, UndoRule, handler};
use madops_base::z::{self, value_string};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::marketing::ads::common::{AD_ACCOUNT, AdNets, ad_account_here, ad_account_revoked, ad_content_of, ad_networks_of, connected_ad_accounts, connection};
use crate::marketing::ads::new_contacts::link_contact;
use crate::marketing::common::{CAMPAIGN, instant};
use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, js_slice, js_space, js_trim, load_row, log_change, obj, row_of, rows_of, text};
use crate::outside::{Answer, again, outside};
use crate::providers::Net;

pub static LEAD_FORM: ObjectKind = ObjectKind::new("ad-lead-form", "ad_lead_forms", &["ad_account_id", "ad_id", "external_ref", "name", "mapping", "consent_wording"], Remove::Values("{\"mapping\":{}}"));
const RECEIVE: &str = "ad-leads.receive";
const UPSERT: &str = "contacts.upsert";
const CONSENT: &str = "consent.record";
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
    let there = db.query("SELECT * FROM ad_lead_forms WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND external_ref = $4 FOR UPDATE", &params).await?.first().map(row_of);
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
    let conversation = lead.get("conversation").is_some_and(truthy);
    for (question, answer) in lead["answers"].as_object().cloned().unwrap_or_default() {
        if conversation && question == "tracking_number" {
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

async fn seen_lead(db: &Db, place: &Place, network: &str, lead_id: &str) -> Result<bool, Error> {
    let mut params = place_params(place);
    params.extend([Param::from(lead_id), Param::from(network)]);
    Ok(!db
        .query(
            "SELECT 1 FROM ad_leads l JOIN ad_lead_forms f ON (f.sub_account_id,f.account_id,f.id) = (l.sub_account_id,l.account_id,l.form_id)
       JOIN ad_accounts a ON (a.sub_account_id,a.account_id,a.id) = (f.sub_account_id,f.account_id,f.ad_account_id)
      WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.external_ref = $3 AND a.network = $4 LIMIT 1",
            &params,
        )
        .await?
        .is_empty())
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

pub async fn take_lead(ctx: &Ctx, db: &Db, place: &Place, account: &Row, form: &Row, lead: &Value) -> Result<&'static str, Error> {
    let meta = field(account, "network").as_str() == Some("meta-ads");
    let lead_id = value_string(&lead["id"]);
    let conversation = lead.get("conversation").filter(|c| !c.is_null());
    if meta {
        lock_key(db, &["ad-lead", &place.sub_account_id, "meta-ads", &lead_id]).await?;
        if seen_lead(db, place, "meta-ads", &lead_id).await? {
            return Ok("seen");
        }
    } else {
        let google_form = field(account, "network").as_str() == Some("google-ads") && field(form, "external_ref").as_str() != Some("local-services");
        let mut params = place_params(place);
        params.extend([Param::from(id_of(form)), Param::from(lead_id.as_str()), Param::from_value(&json!(google_form)), Param::from(id_of(account))]);
        let seen = db
            .query(
                "SELECT l.id FROM ad_leads l JOIN ad_lead_forms f USING (sub_account_id, account_id)
      WHERE l.sub_account_id = $1 AND l.account_id = $2 AND f.id = l.form_id AND l.external_ref = $4
        AND (l.form_id = $3 OR ($5 AND f.ad_account_id = $6 AND f.external_ref <> 'local-services')) LIMIT 1",
                &params,
            )
            .await?
            .first()
            .map(row_of);
        if let Some(seen) = seen {
            if let Some(conversation) = conversation.and_then(Value::as_object).filter(|c| !c.is_empty()) {
                let mut params = place_params(place);
                params.extend([Param::from(value_string(field(&seen, "id"))), Param::from(madops_base::json::stringify(&Value::Object(conversation.clone())))]);
                let updated = db.execute("UPDATE ad_leads SET answers = answers || $4::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND NOT answers @> $4::jsonb", &params).await?;
                if updated > 0 {
                    ctx.activity.event(BusinessEventInput::new(
                        "marketing.ad-lead.conversation-updated",
                        obj(vec![("leadId", json!(lead_id)), ("formId", json!(id_of(form))), ("adAccountId", json!(id_of(account)))]),
                    ));
                }
            }
            return Ok("seen");
        }
    }
    let ad_ref = lead["adRef"].as_str().map(str::to_owned);
    let origin = match &ad_ref {
        None => None,
        Some(ad_ref) => {
            let mut params = place_params(place);
            params.extend([Param::from(id_of(account)), Param::from(ad_ref.as_str()), if meta { Param::from_value(&lead["formRef"]) } else { Param::Null }]);
            db.query("SELECT id FROM ads WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND external_ref = $4 AND ($5::text IS NULL OR lead_form_ref = $5)", &params)
                .await?
                .first()
                .map(row_of)
        }
    };
    if meta && ad_ref.is_some() && origin.is_none() {
        return Ok("seen");
    }
    let ad_id: Option<String> = match &origin {
        Some(o) => Some(value_string(field(o, "id"))),
        None if field(account, "network").as_str() == Some("google-ads") => None,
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
    let at = match lead["at"].as_str() {
        Some(at) if date_parse(at).is_some() => at.to_owned(),
        _ => iso_ms(ctx.now()),
    };
    if !values.contains_key("email") && !values.contains_key("phone") {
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
    ask.insert("unproven".into(), json!(true));
    let made = match ctx.tools().call(UPSERT, Value::Object(ask)).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => {
            insert_lead(db, place, form, &lead_id, &js_slice(&error.message, 0, Some(1_000)), &answers, &at).await?;
            rejected_event(ctx, form, account);
            return Ok("rejected");
        }
    };
    let contact_id = value_string(&made["contact"]["id"]);
    let created = made["result"].as_str() == Some("created");
    let mut params = place_params(place);
    params.extend([
        Param::from(madops_base::ids::new_id()),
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
        "INSERT INTO ad_leads (sub_account_id, account_id, id, form_id, external_ref, contact_id, status, answers, answered_at, made_contact, ad_id) VALUES ($1, $2, $3, $4, $5, $6, $7, $8::jsonb, $9, $10, $11)",
        &params,
    )
    .await?;
    if created && let Some(ad_id) = &ad_id {
        link_contact(ctx, db, place, account, ad_id, &contact_id, &at, "lead-form").await?;
    }
    let consent = lead.get("consent").filter(|c| c.is_object());
    let wording = consent
        .and_then(|c| c.get("wording").filter(|w| !w.is_null()).map(value_string))
        .or_else(|| field(form, "consent_wording").as_str().map(str::to_owned));
    if consent.is_some_and(|c| c["accepted"].as_bool() == Some(true))
        && let Some(wording) = wording
    {
        let channel = if values.contains_key("email") { "email" } else { "sms" };
        let note = format!(
            "Accepted on the lead form \"{form_label}\" of the ad \"{}\" (ad {}, {}), answer {lead_id} at the network.",
            if ad_name.is_empty() { "ad".to_owned() } else { ad_name.clone() },
            ad_id.clone().unwrap_or_else(|| "unknown".into()),
            text(field(account, "name"))
        );
        ctx.tools()
            .call(
                CONSENT,
                json!({ "contactId": contact_id, "channel": channel, "purpose": "marketing", "source": "ad-lead-form", "wording": wording, "at": at, "note": js_slice(&note, 0, Some(1_000)) }),
            )
            .await?;
    }
    let mut event = BusinessEventInput::new(
        "marketing.ad-lead.submitted",
        obj(vec![
            ("leadId", json!(lead_id)),
            ("formId", json!(id_of(form))),
            ("adId", json!(ad_id)),
            ("adAccountId", json!(id_of(account))),
            ("channelAccountId", json!(id_of(account))),
            ("contactId", json!(contact_id)),
            ("answers", answers),
        ]),
    );
    event.record_kind = Some("contact".into());
    event.record_id = Some(contact_id);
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
     UNION SELECT external_ref AS ref FROM ad_lead_forms WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND ($4 OR external_ref <> 'local-services') ORDER BY ref",
            &params,
        )
        .await?,
    );
    Ok(found.iter().map(|f| value_string(field(f, "ref"))).collect())
}

pub async fn leads_ask(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, account: &Row) -> Result<Option<LeadsAsk>, Error> {
    if field(account, "status").as_str() != Some("connected") {
        return Ok(None);
    }
    let forms = known_form_refs(db, place, account).await?;
    let local_services = field(account, "has_local_services").as_bool() == Some(true);
    if forms.is_empty() && !local_services {
        return Ok(None);
    }
    let since = iso_or_null(field(account, "forms_read_at"));
    let link = connection(Some(ctx), db, nets, account, false).await?;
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
        let ok = answer.value()["ok"].as_bool() == Some(true);
        reads.push(form_read(Some(form_ref), answer));
        if !ok {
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

pub async fn take_leads(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, account: &Row, reads: Option<&[Value]>, asked: &Row) -> Result<Took, Error> {
    if field(account, "status").as_str() != Some("connected") || field(account, "token_secret_id") != field(asked, "token_secret_id") {
        return Ok(Took::default());
    }
    let forms = forms_of(ctx, db, place, account, None).await?;
    let Some(reads) = reads else { return Ok(Took { forms: forms.len() as i64, ..Took::default() }) };
    let mut took = Took::default();
    let mut updated = 0;
    let mut by_ref: HashMap<String, Row> = forms.iter().map(|f| (value_string(field(f, "external_ref")), f.clone())).collect();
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

async fn selected_form(ctx: &Ctx, db: &Db, place: &Place, nets: &AdNets, input: &Value, lock: bool) -> Result<Selected, Error> {
    let ad_id = input.get("adId").and_then(Value::as_str).filter(|s| !s.is_empty());
    let form_id = input.get("formId").and_then(Value::as_str).filter(|s| !s.is_empty());
    if ad_id.is_some() == form_id.is_some() {
        return Err(invalid("formId", "Choose an ad or a lead form.").into());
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
    let mut params = place_params(place);
    params.extend([Param::from(id_of(&account)), Param::from_value(field(&ad, "lead_form_ref"))]);
    let sql = format!("SELECT * FROM ad_lead_forms WHERE sub_account_id = $1 AND account_id = $2 AND ad_account_id = $3 AND external_ref = $4{}", if lock { " FOR UPDATE" } else { "" });
    let form = db.query(&sql, &params).await?.first().map(row_of);
    Ok(Selected { form, account, ad: Some(ad) })
}

fn visible_answers(ctx: &Ctx, form: &Row, answers: &Value) -> Value {
    let mapping = mapping_of(form);
    let hidden: HashSet<String> = with_other_forms_set(ctx.visibility.hidden_fields.iter()).into_iter().collect();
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
                "SELECT a.account_id::text, a.sub_account_id::text, a.id::text FROM ad_accounts a
      WHERE a.network = 'meta-ads' AND a.status = 'connected' AND a.pages @> $1::jsonb
        AND tenancy.sub_account_live(a.account_id, a.sub_account_id)
        AND EXISTS (SELECT 1 FROM ads d WHERE (d.sub_account_id,d.account_id,d.ad_account_id) = (a.sub_account_id,a.account_id,a.id)
          AND d.lead_form_ref = $2 AND ($3::text IS NULL OR d.external_ref = $3))",
                &[Param::from(madops_base::json::stringify(&json!([{ "ref": notice.page_id }]))), Param::from(notice.form_id.as_str()), Param::from(notice.ad_id.clone())],
            )
            .await?,
        );
        drop(db);
        let runtime = self.platform.runtime();
        for target in &targets {
            let mut input = json!({ "adAccountId": value_string(field(target, "id")), "pageId": notice.page_id, "formId": notice.form_id, "leadId": notice.lead_id });
            if let Some(ad_id) = &notice.ad_id {
                input["adId"] = json!(ad_id);
            }
            let tenant = TenantContext::new(
                value_string(field(target, "account_id")),
                Some(value_string(field(target, "sub_account_id"))),
                Principal { kind: PrincipalKind::System, id: "marketing.meta-lead".into(), on_behalf_of: None },
                1,
            );
            if let CallResult::Err(error) = runtime.run(RECEIVE, input, CallOptions::new(tenant, Surface::Workflow)).await {
                return Err(Error::other(error.message));
            }
        }
        Ok(())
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
        return Ok(form_out(&ensure_lead_form(&ctx, db, &place, &id_of(&account), lead_ad, input["mapping"].clone()).await?));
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
    let rejected: Vec<Value> = found
        .iter()
        .map(|r| {
            let answers = if field(r, "answers").is_null() { json!({}) } else { field(r, "answers").clone() };
            json!({
                "id": id_of(r),
                "answeredAt": iso_or_null(field(r, "answered_at")).unwrap_or_else(|| "1970-01-01T00:00:00.000Z".into()),
                "reason": text(field(r, "reason")),
                "answers": visible_answers(&ctx, &form, &answers),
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

fn meta_connected(row: Option<&Row>, page_id: &str) -> bool {
    row.is_some_and(|r| {
        field(r, "network").as_str() == Some("meta-ads")
            && field(r, "status").as_str() == Some("connected")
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
    let Some(account) = account.filter(|a| meta_connected(Some(a), &page_id)) else { return Ok(kept(&ctx, json!({ "taken": false }))) };
    if seen_lead(db, &place, "meta-ads", &lead_id).await? {
        return Ok(kept(&ctx, json!({ "taken": false })));
    }
    let link = connection(Some(&ctx), db, &nets, &account, false).await?;
    if !link.network.has("lead") {
        return Err(Error::other("Meta lead retrieval is unavailable."));
    }
    let mut notice = json!({ "pageId": page_id, "formId": text(&input["formId"]), "leadId": lead_id });
    if let Some(ad_id) = input.get("adId").and_then(Value::as_str).filter(|a| !a.is_empty()) {
        notice["adId"] = json!(ad_id);
    }
    let lead = outside(&ctx, again(OutsideAgain::Reads), move || async move { link.network.call("lead", vec![json!(link.token), notice]).await.map_err(Error::from) }).await?;
    let tx = db_of(&ctx)?;
    let now = load_row(tx, &place, &AD_ACCOUNT, &id_of(&account), true).await?;
    let Some(now) = now.filter(|n| meta_connected(Some(n), &page_id) && field(n, "token_secret_id") == field(&account, "token_secret_id")) else {
        return Ok(kept(&ctx, json!({ "taken": false })));
    };
    let form_ref = lead["formRef"].as_str().map(str::to_owned);
    let forms = forms_of(&ctx, tx, &place, &now, form_ref.as_deref()).await?;
    let taken = match forms.first() {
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
    let network = nets.get(&value_string(field(&account, "network"))).cloned();
    let page_ref = input.get("pageRef").and_then(Value::as_str).map(str::to_owned).or_else(|| field(&account, "default_page_ref").as_str().map(str::to_owned));
    let (Some(network), Some(page_ref)) = (network.filter(|n| n.has("leadForms")), page_ref) else { return Ok(json!({ "forms": [] })) };
    let link = connection(Some(&ctx), db, &nets, &account, false).await?;
    let net = network.clone();
    let answer = outside(&ctx, again(OutsideAgain::Reads), move || async move { net.call("leadForms", vec![json!(link.token), json!(link.ref_), json!(page_ref)]).await.map_err(Error::from) }).await?;
    if answer["ok"].as_bool() != Some(true) {
        return Err(invalid("pageRef", format!("{} could not list the page's forms just now: {}", network.label(), value_string(&answer["reason"]))).into());
    }
    let forms: Vec<Value> = answer["forms"].as_array().cloned().unwrap_or_default().iter().map(|f| json!({ "ref": f["ref"], "name": f["name"], "status": f["status"] })).collect();
    Ok(json!({ "forms": forms }))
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
            "SELECT f.id, f.name, count(l.id) FILTER (WHERE l.status = 'added')::int AS added, count(l.id) FILTER (WHERE l.status = 'rejected')::int AS rejected,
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
    let leads: Vec<Value> = found
        .iter()
        .filter(|l| visible.contains(&value_string(field(l, "contact_id"))))
        .map(|l| json!({ "id": id_of(l), "answeredAt": iso_or_null(field(l, "answered_at")), "answers": visible_answers(&ctx, &form, field(l, "answers")) }))
        .collect();
    Ok(json!({ "leads": leads }))
}

pub fn lead_tools() -> Vec<Tool> {
    vec![
        // ad-leads.mapping.update
        record_tool(Tool {
            name: "ad-leads.mapping.update",
            title: "Map an ad lead form's questions to fields",
            description: "Maps an ad's lead form questions to Contact fields (firstName, lastName, name, email, phone, city, companyName, or a custom field's key); a question left out keeps its usual meaning (full_name, email, phone_number...). Undo puts the earlier mapping back.",
            input: z::object([("adId", ID.clone().optional()), ("formId", ID.clone().optional()), ("mapping", z::record(z::string().min(1).max(300), z::string().min(1).max(100)))]),
            output: z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("adId", ID.clone().nullable()), ("name", z::string()), ("mapping", z::record(z::string(), z::string())), ("consentWording", z::string().nullable()), ("readAt", instant().nullable())]),
            tables: vec!["ad_lead_forms"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad lead forms and the Contacts they make.") },
            examples: vec![json!({ "adId": EXAMPLE_ID, "mapping": { "full_name": "name", "email": "email", "phone_number": "phone" } })],
            handler: handler(mapping_update),
            ..Tool::default()
        }),
        // ad-leads.sync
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
            includes: vec!["contacts.upsert", "consent.record"],
            handler: handler(ad_leads_sync),
            ..Tool::default()
        }),
        // ad-leads.rejected.list
        record_tool(Tool {
            name: "ad-leads.rejected.list",
            title: "List an ad lead form's rejected answers",
            description: "The answers to an ad's lead form that made no Contact, newest first, with why (no email and no phone, or the Contact's own refusal). An answer to a Contact field your Role hides is left out.",
            input: z::object([("adId", ID.clone().optional()), ("formId", ID.clone().optional())]),
            output: z::object([("form", z::object([("id", ID.clone()), ("adAccountId", ID.clone()), ("adId", ID.clone().nullable()), ("name", z::string()), ("mapping", z::record(z::string(), z::string())), ("consentWording", z::string().nullable()), ("readAt", instant().nullable())]).nullable()), ("rejected", z::array(z::object([("id", ID.clone()), ("answeredAt", instant()), ("reason", z::string()), ("answers", z::record(z::string(), z::string()))])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad lead forms and the Contacts they make.") },
            examples: vec![json!({ "adId": EXAMPLE_ID })],
            handler: handler(rejected_list),
            ..Tool::default()
        }),
        // ad-leads.check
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
        // ad-leads.receive
        record_tool(Tool {
            name: "ad-leads.receive",
            title: "Receive a Meta lead",
            description: "Takes a verified Page lead notification for a connected ad account.",
            input: z::object([("adAccountId", ID.clone()), ("pageId", z::string().min(1).max(64)), ("formId", z::string().min(1).max(64)), ("leadId", z::string().min(1).max(64)), ("adId", z::string().max(64).optional())]),
            output: z::object([("taken", z::boolean())]),
            tables: vec!["ad_lead_forms", "ad_leads"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The Contacts made stand."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad lead forms and the Contacts they make.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID, "pageId": "123", "formId": "456", "leadId": "789" })],
            platform_calls: vec!["contacts.upsert", "consent.record"],
            handler: handler(ad_leads_receive),
            ..Tool::default()
        }),
        // ad-leads.forms.list
        record_tool(Tool {
            name: "ad-leads.forms.list",
            title: "List a page's lead forms",
            description: "The lead forms a page already holds at its ad account's network (its default page when pageRef is absent), each with its ref, name and status, to use one with ads.create's leadFormRef instead of making a new one. Asks the network each time.",
            input: z::object([("adAccountId", ID.clone()), ("pageRef", z::string().min(1).max(500).optional())]),
            output: z::object([("forms", z::array(z::object([("ref", z::string()), ("name", z::string()), ("status", z::string())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad lead forms and the Contacts they make.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID })],
            handler: handler(forms_list),
            ..Tool::default()
        }),
        // ad-leads.sources.list
        record_tool(Tool {
            name: "ad-leads.sources.list",
            title: "List lead sources on an ad account",
            description: "The forms and Local Services leads received on an ad account, with their added and rejected counts and question names for mapping.",
            input: z::object([("adAccountId", ID.clone())]),
            output: z::object([("sources", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("added", z::number()), ("rejected", z::number()), ("questions", z::array(z::string()))])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("One Sub-account's own ad lead forms and the Contacts they make.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID })],
            handler: handler(sources_list),
            ..Tool::default()
        }),
        // ad-leads.received.list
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

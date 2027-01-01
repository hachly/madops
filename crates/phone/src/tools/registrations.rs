// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::db::Param;
use madops_base::error::{Error, ToolError};
use madops_base::ids::new_id;
use madops_base::js::{js_keys, node_base64};
use madops_base::json::{JsonObject, iso_ms};
use madops_base::record::{Place, db_of, derived_id, may_do, read_phones, typed_phone};
use madops_base::json::same_value;
use madops_base::kit::not_a_guess;
use madops_base::seams::declared::phone::{
    BundleRequirements, BuyOptions, CarrierGroup, CarrierResult, NumberType, RequirementsQuery, ReviewAnswer, ReviewKind, ReviewStatus, SubmitOptions, month_price,
};
use madops_base::shared::form_fields::whole_answer_matches;
use madops_base::shared::js::trim;
use madops_base::tool::{
    ActionClass, CostEstimate, GuidePrice, HeldReservation, Permission, ReserveRequest, RoleAction, Spends, Tool, ToolScope, handler,
};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::brands::{CODE_HOURS, brand_details, brand_out};
use crate::carrier::number_type_of;
use crate::common::{
    Deps, Here, account_where, charge, event, guide_fee, guide_with, guided_at, held_reservation, here, invalid, js_number_value, kept_price, money_f, not_found, now_iso,
    phone_tool, priced_by, priced_for, retry_key, sending_business_of, shown_to, sub_accounts_read,
};
use crate::numbers::{CONNECT_NUMBER, EMERGENCY_ADDRESS_COUNTRIES, NUMBER, add_number, default_recording, default_routing, number_of, numbers_of};
use crate::prices::{month_item_word, offered, offered_countries};
use crate::schemas;
use crate::store::{
    InsertOptions, LoadOptions, Matching, Obj, SaveOptions, Where, by_key, insert, list, load, newest_across, newest_page, outside_carrier, same, save, settle_ask,
};
use crate::tools::brands::{ask_free, confirms_by, mark_ask};
use crate::tools::campaigns::{campaigns_out, fee_guide, renamed};
use crate::tools::numbers::from_carrier_account;
use madops_base::json::object_of;
use crate::common::answer_status as review_status;
use crate::common::js_text;

pub fn tools() -> Vec<Tool> {
    vec![
        regulatory_bundles_create_tool(),
        regulatory_bundles_update_tool(),
        regulatory_bundles_get_tool(),
        regulatory_bundles_list_tool(),
        regulatory_bundles_requirements_tool(),
        phone_numbers_countries_tool(),
        a2p_brands_create_tool(),
        a2p_brands_update_tool(),
        a2p_brands_get_tool(),
        a2p_brands_list_tool(),
        a2p_registrations_list_tool(),
        toll_free_verify_tool(),
        phone_ports_create_tool(),
        phone_ports_get_tool(),
        phone_ports_list_tool(),
        emergency_contacts_set_tool(),
    ]
}

pub fn ask_id(ctx: &Ctx) -> String {
    retry_key(ctx).unwrap_or_else(new_id)
}

pub fn review_of(answer: &ReviewAnswer) -> JsonObject {
    let mut out = JsonObject::new();
    out.insert("ref".into(), Value::String(answer.reference.clone()));
    out.insert("rejectionReason".into(), json!(answer.reason));
    out.insert("rejectedField".into(), json!(answer.field));
    out
}

async fn sending_business(ctx: &Ctx, where_: &Where) -> Result<String, Error> {
    let Some(sub_account_id) = &where_.sub_account_id else { return Err(Error::other("a Sending business is found from a Sub-account")) };
    let found = sending_business_of(ctx, &Place::new(sub_account_id.clone(), where_.account_id.clone())).await?;
    match found.as_ref().and_then(|f| f.get("id")).filter(|id| !id.is_null()) {
        Some(Value::String(id)) => Ok(id.clone()),
        Some(other) => Ok(other.to_string()),
        None => Ok(derived_id(&["sending-business", &where_.account_id, sub_account_id])),
    }
}

fn carrier_ref_of(reference: Option<&str>) -> Option<String> {
    match reference {
        None => None,
        Some(r) if r.is_empty() || r.starts_with("refused:") || r.starts_with("unknown:") => None,
        Some(r) => Some(r.to_owned()),
    }
}

async fn sees_filings(ctx: &Ctx, where_: &Where) -> Result<bool, Error> {
    let Some(sub_account_id) = &where_.sub_account_id else { return Ok(false) };
    may_do(ctx, &Place::new(sub_account_id.clone(), where_.account_id.clone()), "phone", RoleAction::ManageSettings).await
}

fn nulled(mut out: JsonObject, keys: &[&str]) -> JsonObject {
    for key in keys {
        out.insert((*key).into(), Value::Null);
    }
    out
}

fn withheld_value(out: Value, keys: &[&str]) -> Value {
    match out {
        Value::Object(map) => Value::Object(nulled(map, keys)),
        other => other,
    }
}

fn bundle_withheld(out: Value) -> Value {
    withheld_value(out, &["address", "documents", "details"])
}

fn brand_withheld(out: Value) -> Value {
    withheld_value(out, &["taxId", "address", "contact"])
}

fn brand_held_withheld(data: &JsonObject) -> JsonObject {
    let mut out = nulled(data.clone(), &["taxId", "address", "contact"]);
    for (key, field) in [("authentication", "email"), ("code", "phone")] {
        if let Some(Value::Object(value)) = data.get(key) {
            let mut reached = value.clone();
            reached.insert(field.into(), Value::Null);
            out.insert(key.into(), Value::Object(reached));
        }
    }
    out
}

fn port_withheld(data: &JsonObject) -> JsonObject {
    nulled(data.clone(), &["accountNumber", "authorisedName", "address", "authorisation"])
}

async fn filing_as_seen(withheld: fn(&JsonObject) -> JsonObject, ctx: &Ctx, place: &Place, snapshot: Value) -> Result<Value, Error> {
    let Value::Object(snapshot) = snapshot else { return Ok(snapshot) };
    let Some(Value::Object(data)) = snapshot.get("data") else { return Ok(Value::Object(snapshot)) };
    let where_ = Where::new(place.account_id.clone(), (!place.sub_account_id.is_empty()).then(|| place.sub_account_id.clone()));
    if sees_filings(ctx, &where_).await? {
        return Ok(Value::Object(snapshot));
    }
    let data = withheld(data);
    let mut out = snapshot;
    out.insert("data".into(), Value::Object(data));
    Ok(Value::Object(out))
}

fn bundle_data_withheld(data: &JsonObject) -> JsonObject {
    nulled(data.clone(), &["address", "documents", "details"])
}

pub async fn bundle_logged_as(ctx: Ctx, place: Place, snapshot: Value) -> Result<Value, Error> {
    filing_as_seen(bundle_data_withheld, &ctx, &place, snapshot).await
}

pub async fn port_logged_as(ctx: Ctx, place: Place, snapshot: Value) -> Result<Value, Error> {
    filing_as_seen(port_withheld, &ctx, &place, snapshot).await
}

pub async fn brand_logged_as(ctx: Ctx, place: Place, snapshot: Value) -> Result<Value, Error> {
    filing_as_seen(brand_held_withheld, &ctx, &place, snapshot).await
}

pub fn brand_fee_item(data: &JsonObject) -> String {
    match data.get("type") {
        None => "a2p.brand.undefined".into(),
        Some(Value::String(type_)) => format!("a2p.brand.{type_}"),
        Some(other) => format!("a2p.brand.{other}"),
    }
}

fn field_or_null(d: &JsonObject, key: &str) -> Value {
    d.get(key).cloned().unwrap_or(Value::Null)
}

fn bundle_out(b: &Obj) -> Value {
    let d = &b.data;
    json!({
        "id": b.id,
        "sendingBusinessId": field_or_null(d, "sendingBusinessId"),
        "country": field_or_null(d, "country"),
        "numberType": field_or_null(d, "numberType"),
        "businessName": field_or_null(d, "businessName"),
        "status": field_or_null(d, "status"),
        "rejectionReason": field_or_null(d, "rejectionReason"),
        "rejectedField": field_or_null(d, "rejectedField"),
        "address": field_or_null(d, "address"),
        "documents": field_or_null(d, "documents"),
        "details": d.get("details").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!({})),
        "carrierRef": carrier_ref_of(d.get("ref").and_then(Value::as_str)),
    })
}

fn bundle_details_schema() -> Schema {
    z::record(z::string().min(1).max(100), z::string().max(1000))
        .describe("The business's details the carrier's rules ask (regulatory-bundles.requirements), by their key; the business's name is businessName.")
}

fn details_of(given: &JsonObject) -> JsonObject {
    let mut out = JsonObject::new();
    for key in js_keys(given) {
        let value = trim(given.get(key).and_then(Value::as_str).unwrap_or(""));
        if !value.is_empty() {
            out.insert(key.clone(), Value::String(value.to_owned()));
        }
    }
    out
}

fn type_words(number_type: &str) -> &str {
    if number_type == "toll-free" { "toll-free" } else { number_type }
}

fn form_of(pattern: &str) -> &'static str {
    if pattern.contains("\\+[1-9]") {
        return "a phone number in international form, such as +447700900123";
    }
    if pattern.contains('@') {
        return "an email address, such as name@example.com";
    }
    "the form the carrier takes"
}

struct BundleCheck<'a> {
    country: &'a str,
    number_type: &'a str,
    address: Option<&'a JsonObject>,
    details: &'a JsonObject,
    documents: &'a [Value],
    given: &'a [Value],
}

fn kind_of(document: &Value) -> &str {
    document.get("kind").and_then(Value::as_str).unwrap_or("")
}

fn bundle_problem(rules: Option<&BundleRequirements>, b: &BundleCheck) -> Option<(String, String)> {
    let what = format!("A {} {} bundle", b.country, type_words(b.number_type));
    let where_ = match rules {
        None => Some(b.country.to_owned()),
        Some(rules) => rules.address_in.clone(),
    };
    let Some(address) = b.address else {
        return Some(("address".into(), match &where_ {
            None => format!("{what} needs the business address."),
            Some(at) => format!("{what} needs an address in {at}."),
        }));
    };
    let address_country = address.get("country").and_then(Value::as_str).unwrap_or("");
    if let Some(at) = &where_
        && address_country != at
    {
        return Some(("address".into(), format!("{what} needs an address in {at}, not {address_country}.")));
    }
    let name_field = rules.and_then(|r| r.name_field.as_deref());
    let fields: Vec<_> = rules.map(|r| r.fields.iter().filter(|f| Some(f.key.as_str()) != name_field).collect()).unwrap_or_default();
    for key in js_keys(b.details) {
        if !fields.iter().any(|f| &f.key == key) {
            let asks = if fields.is_empty() { String::new() } else { format!(" It asks: {}.", fields.iter().map(|f| f.key.as_str()).collect::<Vec<_>>().join(", ")) };
            return Some((format!("details.{key}"), format!("The carrier asks no detail named {key} for this bundle.{asks}")));
        }
    }
    for f in &fields {
        let field = format!("details.{}", f.key);
        let choices = f.choices.as_deref().unwrap_or(&[]);
        let Some(value) = b.details.get(&f.key).and_then(Value::as_str) else {
            let help = if choices.is_empty() { trim(&f.description).to_owned() } else { String::new() };
            if f.required {
                let help = if help.is_empty() { String::new() } else { format!(" ({help})") };
                return Some((field, format!("{what} needs {}{help}.", f.label)));
            }
            continue;
        };
        if !choices.is_empty() && !choices.iter().any(|c| c == value) {
            return Some((field, format!("Pick {} from the answers the carrier lists for it; it does not take \"{value}\".", f.label)));
        }
        if let Some(pattern) = &f.pattern
            && !whole_answer_matches(pattern, value)
        {
            return Some((field, format!("{} must be {}, not {value}.", f.label, form_of(pattern))));
        }
    }
    let documents = rules.map(|r| r.documents.as_slice()).unwrap_or(&[]);
    for (i, g) in b.given.iter().enumerate() {
        let accepted: Vec<_> = documents.iter().flat_map(|d| d.accepted.iter()).collect();
        let Some(kind) = accepted.iter().find(|a| a.document_type == kind_of(g)) else {
            let mut files: Vec<&str> = Vec::new();
            for a in accepted.iter().filter(|a| a.file) {
                if !files.contains(&a.document_type.as_str()) {
                    files.push(&a.document_type);
                }
            }
            let lower = format!("{}{}", what[..1].to_lowercase(), &what[1..]);
            let takes = if files.is_empty() { " It needs no file.".to_owned() } else { format!(" It takes: {}.", files.join(", ")) };
            return Some((format!("documents.{i}"), format!("The carrier takes no document of kind {} in {lower}.{takes}", kind_of(g))));
        };
        if !kind.file {
            return Some((format!("documents.{i}"), format!("{} is taken from the bundle's address: give no file for it.", kind.label)));
        }
    }
    for d in documents {
        if d.accepted.iter().any(|a| !a.file) {
            continue;
        }
        if b.documents.iter().any(|g| d.accepted.iter().any(|a| a.document_type == kind_of(g))) {
            continue;
        }
        let kinds: Vec<&str> = d.accepted.iter().map(|a| a.document_type.as_str()).collect();
        let about = if d.description.is_empty() { String::new() } else { format!(" ({})", trim(&d.description)) };
        return Some(("documents".into(), format!("{what} needs {}{about}: a document of kind {}, a PDF, PNG or JPEG.", d.label, kinds.join(" or "))));
    }
    None
}

fn unanswered(rules: Option<&BundleRequirements>, details: &JsonObject) -> JsonObject {
    let answered = rules.and_then(|r| r.answered.as_ref());
    let mut out = JsonObject::new();
    for key in js_keys(details) {
        if answered.is_none_or(|a| !a.contains_key(key)) {
            out.insert(key.clone(), details.get(key).cloned().unwrap_or(Value::Null));
        }
    }
    out
}

fn from_address(rules: Option<&BundleRequirements>, documents: &[Value]) -> Vec<String> {
    let Some(rules) = rules else { return Vec::new() };
    rules
        .documents
        .iter()
        .filter_map(|d| {
            if documents.iter().any(|g| d.accepted.iter().any(|a| a.file && a.document_type == kind_of(g))) {
                return None;
            }
            d.accepted.iter().find(|a| !a.file).map(|a| a.document_type.clone())
        })
        .collect()
}

fn bundle_status(answer: &ReviewAnswer) -> &'static str {
    match answer.status {
        ReviewStatus::Approved => "approved",
        ReviewStatus::Rejected => "rejected",
        ReviewStatus::Pending => "in-review",
    }
}

const MAX_DOCUMENT_BYTES: usize = 5 * 1024 * 1024;

const DOCUMENT_TYPES: [(&str, &[u8]); 3] = [
    ("application/pdf", &[0x25, 0x50, 0x44, 0x46, 0x2d]),
    ("image/png", &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    ("image/jpeg", &[0xff, 0xd8, 0xff]),
];

fn megabytes(bytes: usize) -> String {
    let tenths = (bytes as u128 * 20 + 1_048_576) / 2_097_152;
    format!("{}.{}", tenths / 10, tenths % 10)
}

fn take_documents(uploads: &[Value]) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    for (i, u) in uploads.iter().enumerate() {
        let file_name = u.get("fileName").and_then(Value::as_str).unwrap_or("");
        let bytes = node_base64(u.get("contentBase64").and_then(Value::as_str).unwrap_or(""));
        if bytes.is_empty() {
            return Err(invalid(format!("documents.{i}"), format!("{file_name} is empty.")).into());
        }
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(invalid(format!("documents.{i}"), format!("{file_name} is {} MB; the carrier takes at most 5 MB a document.", megabytes(bytes.len()))).into());
        }
        let Some((type_, _)) = DOCUMENT_TYPES.iter().find(|(_, head)| bytes.starts_with(head)) else {
            return Err(invalid(format!("documents.{i}"), format!("{file_name} is not a PDF, PNG or JPEG file; the carrier takes only those.")).into());
        };
        let mut taken = u.as_object().cloned().unwrap_or_default();
        taken.insert("contentType".into(), json!(type_));
        out.push(Value::Object(taken));
    }
    Ok(out)
}

fn docs_of(uploads: &[Value]) -> Vec<Value> {
    uploads.iter().map(|u| json!({ "id": new_id(), "kind": u.get("kind"), "fileName": u.get("fileName") })).collect()
}

fn bundle_details(data: &JsonObject, rules: Option<&BundleRequirements>, uploads: &[Value]) -> JsonObject {
    let mut details = data.get("details").and_then(Value::as_object).cloned().unwrap_or_default();
    if let Some(name_field) = rules.and_then(|r| r.name_field.as_deref()).filter(|n| !n.is_empty()) {
        details.insert(name_field.into(), field_or_null(data, "businessName"));
    }
    let documents: Vec<Value> = uploads
        .iter()
        .map(|u| json!({ "kind": u.get("kind"), "fileName": u.get("fileName"), "contentType": u.get("contentType"), "contentBase64": u.get("contentBase64") }))
        .collect();
    let stored: Vec<Value> = data.get("documents").and_then(Value::as_array).cloned().unwrap_or_default();
    let Value::Object(out) = json!({
        "country": field_or_null(data, "country"),
        "numberType": field_or_null(data, "numberType"),
        "businessName": field_or_null(data, "businessName"),
        "address": field_or_null(data, "address"),
        "details": details,
        "documents": documents,
        "fromAddress": from_address(rules, &stored),
    }) else {
        return JsonObject::new();
    };
    out
}

fn address_filed(address: Option<&Value>, region: bool, field: &str) -> Result<(), Error> {
    let Some(Value::Object(address)) = address else { return Ok(()) };
    let text = |key: &str| address.get(key).and_then(Value::as_str).unwrap_or("");
    if trim(text("city")).is_empty() {
        return Err(invalid(format!("{field}.city"), "The address needs its city, as the carriers file it.").into());
    }
    if trim(text("postalCode")).is_empty() {
        return Err(invalid(format!("{field}.postalCode"), "The address needs its postal code, as the carriers file it.").into());
    }
    let country = text("country");
    if region && (country == "US" || country == "CA") && trim(text("region")).is_empty() {
        let what = if country == "US" { "US address needs its state" } else { "Canadian address needs its province" };
        return Err(invalid(format!("{field}.region"), format!("A {what}, as the carriers check it.")).into());
    }
    Ok(())
}

fn port_out(p: &Obj) -> Value {
    let d = &p.data;
    json!({
        "id": p.id,
        "numbers": field_or_null(d, "numbers"),
        "status": field_or_null(d, "status"),
        "rejectionReason": field_or_null(d, "rejectionReason"),
        "rejectedField": field_or_null(d, "rejectedField"),
        "channelAccountIds": field_or_null(d, "channelAccountIds"),
        "submittedAt": field_or_null(d, "submittedAt"),
    })
}

async fn add_ported(ctx: &Ctx, where_: &Where, number: &str, reference: &str, deps: &Deps) -> Result<String, Error> {
    let db = here(ctx)?.db;
    let existing = by_key(db, where_, NUMBER, number, false).await?;
    if let Some(existing) = &existing
        && existing.str("status") == Some("active")
    {
        return Ok(existing.id.clone());
    }
    let first = numbers_of(db, where_, None).await?.is_empty();
    let country = if number.starts_with("+1") { "US" } else { "GB" };
    let type_ = number_type_of(number).as_str();
    let monthly = kept_price(deps, &where_.account_id, type_, country, 1_150_000.0).await;
    let Value::Object(data) = json!({
        "number": number,
        "name": number,
        "country": country,
        "type": type_,
        "abilities": ["sms", "mms", "voice"],
        "source": "ported",
        "ownProviderId": null,
        "status": "active",
        "releasedAt": null,
        "monthlyPriceMicros": js_number_value(monthly),
        "emergencyAddress": null,
        "routing": default_routing(None),
        "recording": default_recording(),
        "campaignId": null,
        "displayName": null,
        "userIds": [],
        "default": first,
        "region": null,
        "bundleId": null,
        "carrierRef": reference,
        "tollFree": null,
        "lastRang": null,
    }) else {
        return Err(Error::other("a ported number is an object"));
    };
    Ok(add_number(ctx, db, where_, &data, deps).await?.id)
}

pub type PortedRefs = BTreeMap<String, CarrierResult>;

pub async fn take_ported(deps: &Deps, account: &str, numbers: &[String]) -> Result<PortedRefs, Error> {
    let mut out = PortedRefs::new();
    for number in numbers {
        let bought = deps.carrier.buy(number, &BuyOptions { account: account.to_owned(), bundle_ref: None, ask: None }).await?;
        out.insert(number.clone(), bought);
    }
    Ok(out)
}

pub async fn complete_port(ctx: &Ctx, where_: &Where, numbers: &[String], port: &JsonObject, deps: &Deps, refs: &PortedRefs) -> Result<JsonObject, Error> {
    let mut ids: Vec<String> = Vec::new();
    let mut out = port.clone();
    for (i, number) in numbers.iter().enumerate() {
        let taken = match refs.get(number) {
            Some(CarrierResult::Ok(taken)) => Ok(taken.reference.clone()),
            Some(CarrierResult::Not(not)) => Err(not.reason.clone()),
            None => Err("The carrier did not say it holds it.".to_owned()),
        };
        match taken {
            Err(reason) => {
                out.insert("status".into(), json!("rejected"));
                out.insert("channelAccountIds".into(), json!(ids));
                out.insert("rejectionReason".into(), json!(format!("The carrier could not port {number} in: {reason}")));
                out.insert("rejectedField".into(), json!(format!("numbers.{i}")));
                return Ok(out);
            }
            Ok(reference) => ids.push(add_ported(ctx, where_, number, &reference, deps).await?),
        }
    }
    out.insert("status".into(), json!("completed"));
    out.insert("channelAccountIds".into(), json!(ids));
    Ok(out)
}

fn decoded<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Error> {
    serde_json::from_value(value).map_err(|e| Error::other(e.to_string()))
}

fn encoded<T: serde::Serialize>(value: &T) -> Result<Value, Error> {
    serde_json::to_value(value).map_err(|e| Error::other(e.to_string()))
}

fn number_type_named(number_type: &str) -> Result<NumberType, Error> {
    decoded(json!(number_type))
}

pub async fn submit_review(ctx: &Ctx, deps: &Deps, kind: ReviewKind, subject: &str, details: JsonObject, group: Option<CarrierGroup>) -> Result<ReviewAnswer, Error> {
    let id = ask_id(ctx);
    let carrier = deps.carrier.clone();
    let subject = subject.to_owned();
    let answer = from_carrier_account(
        ctx,
        deps,
        move |account| async move { encoded(&carrier.submit(kind, &subject, &details, Some(&SubmitOptions { account: Some(account), id: Some(id) })).await?) },
        group,
    )
    .await?;
    decoded(answer)
}

async fn submit_bundle(ctx: &Ctx, deps: &Deps, data: &JsonObject, given: Vec<Value>) -> Result<ReviewAnswer, Error> {
    let id = ask_id(ctx);
    let carrier = deps.carrier.clone();
    let data = data.clone();
    let asked = from_carrier_account(
        ctx,
        deps,
        move |account| async move {
            let country = data.get("country").and_then(Value::as_str).unwrap_or("").to_owned();
            let number_type = data.get("numberType").and_then(Value::as_str).unwrap_or("").to_owned();
            let rules = carrier.requirements(&RequirementsQuery { country: country.clone(), number_type: number_type_named(&number_type)? }).await?;
            let details = unanswered(rules.as_ref(), data.get("details").and_then(Value::as_object).unwrap_or(&JsonObject::new()));
            let stored = data.get("documents").and_then(Value::as_array).cloned().unwrap_or_default();
            let check = BundleCheck {
                country: &country,
                number_type: &number_type,
                address: data.get("address").and_then(Value::as_object),
                details: &details,
                documents: &stored,
                given: &given,
            };
            if let Some((field, message)) = bundle_problem(rules.as_ref(), &check) {
                return Ok(json!({ "ok": false, "field": field, "message": message }));
            }
            let mut filing = data.clone();
            filing.insert("details".into(), Value::Object(details));
            let business_name = data.get("businessName").and_then(Value::as_str).unwrap_or("").to_owned();
            let answer = carrier
                .submit(ReviewKind::RegulatoryBundle, &business_name, &bundle_details(&filing, rules.as_ref(), &given), Some(&SubmitOptions { account: Some(account), id: Some(id) }))
                .await?;
            Ok(json!({ "ok": true, "answer": encoded(&answer)? }))
        },
        None,
    )
    .await?;
    if asked.get("ok") != Some(&Value::Bool(true)) {
        let text = |key: &str| asked.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
        return Err(invalid(text("field"), text("message")).into());
    }
    decoded(asked.get("answer").cloned().unwrap_or(Value::Null))
}

async fn again(ctx: &Ctx, kind: &str, id: &str) -> Result<Obj, Error> {
    let Here { db, where_, .. } = here(ctx)?;
    load(db, &where_, kind, id, LoadOptions { lock: true, trash: false }).await?.ok_or_else(|| not_found().into())
}

fn upload_with_kind(kind: Schema) -> Schema {
    z::array(schemas::upload().extend([("kind", kind)]))
}

async fn regulatory_bundles_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let where_ = here(&ctx)?.where_;
    address_filed(input.get("address"), false, "address")?;
    let uploads = take_documents(input.get("documents").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]))?;
    let sending_business_id = sending_business(&ctx, &where_).await?;
    let data = object_of(json!({
        "sendingBusinessId": sending_business_id,
        "country": input.get("country"),
        "numberType": input.get("numberType"),
        "businessName": input.get("businessName"),
        "status": "draft",
        "address": input.get("address").cloned().unwrap_or(Value::Null),
        "documents": docs_of(&uploads),
        "details": details_of(input.get("details").and_then(Value::as_object).unwrap_or(&JsonObject::new())),
        "ref": null,
        "rejectionReason": null,
        "rejectedField": null,
    }));
    let answer = submit_bundle(&ctx, &deps, &data, uploads).await?;
    let mut filed = data;
    filed.insert("status".into(), json!(bundle_status(&answer)));
    filed.extend(review_of(&answer));
    let made = insert(&ctx, here(&ctx)?.db, &where_, "bundle", &filed, InsertOptions::default()).await?;
    Ok(bundle_out(&made))
}

async fn regulatory_bundles_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let Some(bundle) = load(db, &where_, "bundle", id, LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    let mut next = bundle.data.clone();
    let uploads = match input.get("documents").and_then(Value::as_array) {
        None => None,
        Some(documents) => Some(take_documents(documents)?),
    };
    if let Some(name) = input.get("businessName") {
        next.insert("businessName".into(), name.clone());
    }
    if let Some(address) = input.get("address") {
        next.insert("address".into(), address.clone());
        address_filed(Some(address), false, "address")?;
    }
    if let Some(Value::Object(details)) = input.get("details") {
        let mut merged = bundle.data.get("details").and_then(Value::as_object).cloned().unwrap_or_default();
        for key in js_keys(details) {
            merged.insert(key.clone(), details.get(key).cloned().unwrap_or(Value::Null));
        }
        next.insert("details".into(), Value::Object(details_of(&merged)));
    }
    if let Some(uploads) = &uploads {
        let stored = bundle.data.get("documents").and_then(Value::as_array).cloned().unwrap_or_default();
        let given: Vec<Value> = docs_of(uploads)
            .into_iter()
            .map(|g| stored.iter().find(|d| kind_of(d) == kind_of(&g) && d.get("fileName") == g.get("fileName")).cloned().unwrap_or(g))
            .collect();
        let mut documents: Vec<Value> = stored.into_iter().filter(|d| !given.iter().any(|g| kind_of(g) == kind_of(d))).collect();
        documents.extend(given);
        next.insert("documents".into(), Value::Array(documents));
    }
    let same_now = same_value(&Value::Object(next.clone()), &Value::Object(bundle.data.clone()));
    let status = bundle.str("status");
    let unchanged = same_now && (status == Some("in-review") || status == Some("approved"));
    if input.get("submit") == Some(&Value::Bool(false)) || unchanged {
        if same_now {
            ctx.activity.keep();
            return Ok(bundle_out(&bundle));
        }
        return Ok(bundle_out(&save(&ctx, db, &bundle, &next, SaveOptions::default()).await?));
    }
    address_filed(next.get("address"), false, "address")?;
    let answer = submit_bundle(&ctx, &deps, &next, uploads.unwrap_or_default()).await?;
    let now = again(&ctx, "bundle", &bundle.id).await?;
    let mut filed = next;
    filed.extend(review_of(&answer));
    filed.insert("status".into(), json!(bundle_status(&answer)));
    Ok(bundle_out(&save(&ctx, here(&ctx)?.db, &now, &filed, SaveOptions::default()).await?))
}

async fn regulatory_bundles_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let Some(bundle) = load(db, &where_, "bundle", id, LoadOptions::default()).await? else { return Err(not_found().into()) };
    Ok(if sees_filings(&ctx, &where_).await? { bundle_out(&bundle) } else { bundle_withheld(bundle_out(&bundle)) })
}

async fn regulatory_bundles_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let matching = input.get("country").and_then(Value::as_str).map(|country| Matching { field: "country".into(), value: country.into() });
    let page = newest_page(db, &where_, "bundle", &input, matching.as_ref()).await?;
    let filed = sees_filings(&ctx, &where_).await?;
    let bundles: Vec<Value> = page.items.iter().map(|b| if filed { bundle_out(b) } else { bundle_withheld(bundle_out(b)) }).collect();
    Ok(json!({ "bundles": bundles, "cursor": page.cursor }))
}

const NUMBER_TYPES: [&str; 3] = ["local", "mobile", "toll-free"];

async fn phone_numbers_countries(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let mut pairs: Vec<(String, &str)> = Vec::new();
    for country in offered_countries() {
        for t in NUMBER_TYPES {
            if offered(&country, Some(t)) {
                pairs.push((country.clone(), t));
            }
        }
    }
    let carrier = deps.carrier.clone();
    let queries: Vec<RequirementsQuery> = pairs.iter().map(|(country, t)| Ok(RequirementsQuery { country: country.clone(), number_type: number_type_named(t)? })).collect::<Result<_, Error>>()?;
    let rules: Vec<Option<BundleRequirements>> = outside_carrier(&ctx, move || async move { futures::future::try_join_all(queries.iter().map(|q| carrier.requirements(q))).await }).await?;
    let index_of = |country: &str, t: &str| pairs.iter().position(|(c, p)| c == country && *p == t);
    let rule_of = |country: &str, t: &str| index_of(country, t).and_then(|i| rules.get(i).cloned().flatten());
    let priced = priced_by(&deps);
    let asks: Vec<(String, f64)> = pairs.iter().map(|(country, t)| (month_item_word(t, Some(country), Some(&priced)), 1.0)).collect();
    let ours = priced_for(&deps, &ctx.tenant.account_id, &asks).await;
    let shown: Vec<Option<Value>> = pairs
        .iter()
        .enumerate()
        .map(|(i, (_, t))| Ok(Some(money_f(ours.get(i).copied().flatten().unwrap_or(month_price(number_type_named(t)?) as f64)))))
        .collect::<Result<_, Error>>()?;
    let months = shown_to(&deps, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), &asks, shown).await;
    let month_of = |country: &str, t: &str| index_of(country, t).and_then(|i| months.get(i).cloned().flatten());
    let countries: Vec<Value> = offered_countries()
        .iter()
        .map(|country| {
            let types: Vec<(&str, bool)> = NUMBER_TYPES.iter().filter(|t| offered(country, Some(t))).map(|t| (*t, rule_of(country, t).is_some())).collect();
            let needing: Vec<Option<BundleRequirements>> = types.iter().filter(|(_, bundle)| *bundle).map(|(t, _)| rule_of(country, t)).collect();
            let documents = if needing.is_empty() {
                Value::Null
            } else {
                let mut keys: Vec<String> = Vec::new();
                for key in needing.iter().flat_map(|r| r.iter().flat_map(|r| r.documents.iter().map(|d| d.key.clone()))) {
                    if !keys.contains(&key) {
                        keys.push(key);
                    }
                }
                json!(keys)
            };
            json!({
                "country": country,
                "types": types.iter().map(|(t, bundle)| json!({ "type": t, "monthlyPrice": month_of(country, t), "bundle": bundle })).collect::<Vec<_>>(),
                "bundleDocuments": documents,
                "emergencyAddress": EMERGENCY_ADDRESS_COUNTRIES.contains(&country.as_str()),
            })
        })
        .collect();
    Ok(json!({ "countries": countries }))
}

async fn regulatory_bundles_requirements(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let carrier = deps.carrier.clone();
    let query = RequirementsQuery {
        country: input.get("country").and_then(Value::as_str).unwrap_or("").to_owned(),
        number_type: number_type_named(input.get("numberType").and_then(Value::as_str).unwrap_or(""))?,
    };
    let rules: Option<BundleRequirements> = outside_carrier(&ctx, move || async move { carrier.requirements(&query).await }).await?;
    let Some(rules) = rules else { return Ok(json!({ "needed": false, "fields": [], "addressIn": null, "documents": [] })) };
    let fields: Vec<Value> = rules
        .fields
        .iter()
        .filter(|f| Some(f.key.as_str()) != rules.name_field.as_deref())
        .map(|f| json!({ "key": f.key, "label": f.label, "description": f.description, "required": f.required, "choices": f.choices, "pattern": f.pattern }))
        .collect();
    let documents: Vec<Value> = rules
        .documents
        .iter()
        .map(|d| {
            let accepted: Vec<Value> = d.accepted.iter().map(|a| json!({ "kind": a.document_type, "label": a.label, "file": a.file })).collect();
            json!({ "key": d.key, "label": d.label, "description": d.description, "accepted": accepted })
        })
        .collect();
    Ok(json!({ "needed": true, "fields": fields, "addressIn": rules.address_in, "documents": documents }))
}

fn brand_now(deps: &Deps, b: &Obj) -> Value {
    brand_out(b, confirms_by(deps), deps.now())
}

fn brand_fee(deps: &Deps, type_: &str) -> i64 {
    guide_fee(deps, &format!("a2p.brand.{type_}")).unwrap_or(0)
}

async fn fee_shown(ctx: &Ctx, deps: &Deps, b: Value) -> Value {
    let Value::Object(mut out) = b else { return b };
    let type_ = match out.get("type") {
        Some(Value::String(t)) => t.clone(),
        other => other.map_or("undefined".into(), Value::to_string),
    };
    let fee = out.get("fee").filter(|f| !f.is_null()).cloned();
    let shown = shown_to(deps, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), &[(format!("a2p.brand.{type_}"), 1.0)], vec![fee]).await;
    out.insert("fee".into(), shown.into_iter().next().flatten().unwrap_or(Value::Null));
    Value::Object(out)
}

fn brand_named(b: &JsonObject) -> Result<(), Error> {
    if trim(b.get("legalName").and_then(Value::as_str).unwrap_or("")).is_empty() {
        return Err(invalid("legalName", "Give the business's legal name.").into());
    }
    Ok(())
}

fn brand_filed(b: &JsonObject) -> Result<(), Error> {
    brand_named(b)?;
    let Some(address) = b.get("address").filter(|a| a.is_object()) else { return Err(invalid("address", "Give the business address.").into()) };
    address_filed(Some(address), true, "address")?;
    let type_ = b.get("type").and_then(Value::as_str).unwrap_or("");
    let sole = type_ == "sole-proprietor";
    if !b.get("contact").is_some_and(Value::is_object) {
        return Err(invalid("contact", "Give the person the carriers can reach: their name, email and phone.").into());
    }
    let tax_id = b.get("taxId").and_then(Value::as_str);
    if sole && tax_id.is_some_and(|t| !trim(t).is_empty()) {
        return Err(invalid("taxId", "A business with an EIN registers as standard or low-volume, even as a sole proprietorship: the carriers verify it by its tax id. A sole proprietor brand is for a person without one.").into());
    }
    if !sole && tax_id.is_none_or(str::is_empty) {
        let what = if type_ == "standard" { "standard" } else { "low-volume standard" };
        return Err(invalid("taxId", format!("A {what} brand needs the business tax id. A business without one registers as a sole proprietor.")).into());
    }
    if !sole && !b.contains_key("entityType") {
        return Err(invalid(
            "entityType",
            "Give the business's legal form as its tax registration shows it: a sole proprietorship (with an EIN), an LLC (a single-member one too), a corporation, a partnership, a co-operative, a non-profit or a government body.",
        )
        .into());
    }
    let country = address.get("country").and_then(Value::as_str);
    if sole && country != Some("US") && country != Some("CA") {
        return Err(invalid("address.country", "A sole proprietor brand is only for a person in the US or Canada without a tax id. Register a business elsewhere as a low-volume standard or standard brand, with its registration number.").into());
    }
    if sole && b.contains_key("stock") {
        return Err(invalid("stock", "A sole proprietor has no stock listing; a public company registers as a standard or low-volume standard brand.").into());
    }
    Ok(())
}

fn strict(input: &mut Value, key: &str, schema: Schema) -> Result<(), Error> {
    let Some(given) = input.get(key).filter(|v| !v.is_null()) else { return Ok(()) };
    match schema.parse(given) {
        Ok(checked) => {
            input[key] = checked;
            Ok(())
        }
        Err(issues) => {
            let Some(issue) = issues.into_iter().next() else { return Ok(()) };
            let at = issue.path.iter().fold(key.to_owned(), |at, part| format!("{at}.{part}"));
            Err(invalid(at, issue.message).into())
        }
    }
}

async fn checked_parts(db: &madops_base::db::Db, place: &Place, input: &mut Value) -> Result<(), Error> {
    strict(input, "address", schemas::postal_address())?;
    strict(input, "contact", schemas::brand_contact())?;
    read_phones(db, place, input, "contact.phone").await
}

fn waiting_for(deps: &Deps, d: &JsonObject) -> JsonObject {
    let now = deps.now();
    let texts_now = d.get("type").and_then(Value::as_str) == Some("sole-proprietor") && confirms_by(deps) == "code";
    let contact = d.get("contact").and_then(Value::as_object);
    let of_contact = |key: &str| contact.and_then(|c| c.get(key)).cloned().unwrap_or(Value::Null);
    let mut out = JsonObject::new();
    out.insert(
        "code".into(),
        if texts_now { json!({ "phone": of_contact("phone"), "sentAt": iso_ms(now), "expiresAt": iso_ms(now + CODE_HOURS * 3_600_000), "resends": 0 }) } else { Value::Null },
    );
    let retries = d.get("authentication").and_then(|a| a.get("retries")).filter(|r| !r.is_null()).cloned().unwrap_or_else(|| json!(0));
    out.insert("authentication".into(), if d.contains_key("stock") { json!({ "status": "pending", "email": of_contact("email"), "retries": retries }) } else { Value::Null });
    out
}

fn brand_create_estimate(input: &Value, _guide: Option<&GuidePrice>) -> CostEstimate {
    let type_ = match input.get("type") {
        Some(Value::String(t)) => t.clone(),
        other => other.map_or("undefined".into(), Value::to_string),
    };
    let guide = guide_with(None);
    CostEstimate {
        amount_micros: guided_at(guide.as_ref(), &format!("a2p.brand.{type_}"), 1.0).unwrap_or(0),
        currency: "USD".into(),
        description: "The A2P brand registration fee: the carrier's current fee, settled at what it bills".into(),
    }
}

fn brand_create_reserve(input: &Value) -> Option<ReserveRequest> {
    if input.get("shareFrom").is_some_and(|s| !s.is_null()) || input.get("submit") == Some(&Value::Bool(false)) {
        return None;
    }
    let type_ = match input.get("type") {
        Some(Value::String(t)) => t.clone(),
        other => other.map_or("undefined".into(), Value::to_string),
    };
    Some(ReserveRequest { item: format!("a2p.brand.{type_}"), units: 1.0, sub_account_id: None, hold_days: None })
}

fn brand_update_estimate(input: &Value, _guide: Option<&GuidePrice>) -> CostEstimate {
    let description = if input.get("resubmit") == Some(&Value::Bool(true)) {
        "Resubmitting adds no fee of its own; a brand whose registration fee was not charged yet (its first filing never reached The Campaign Registry) has that fee held (the carrier's current fee), and charged once it reaches the Registry"
    } else {
        "Correcting a brand costs nothing"
    };
    CostEstimate { amount_micros: 0, currency: "USD".into(), description: description.into() }
}

async fn a2p_brands_create(mut input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    let submit = input.get("submit") != Some(&Value::Bool(false));
    if submit {
        checked_parts(db, &place, &mut input).await?;
    }
    let sending_business_id = sending_business(&ctx, &where_).await?;
    if let Some(share_from) = input.get("shareFrom").and_then(Value::as_str) {
        let shared = load(db, &where_, "brand", share_from, LoadOptions::default()).await?;
        let Some(shared) = shared.filter(|s| s.str("sendingBusinessId") == Some(sending_business_id.as_str())) else { return Err(not_found().into()) };
        return Ok(brand_now(&deps, &shared));
    }
    let type_ = input.get("type").and_then(Value::as_str).unwrap_or("").to_owned();
    let mut data = JsonObject::new();
    data.insert("sendingBusinessId".into(), json!(sending_business_id));
    data.insert("type".into(), json!(type_));
    data.insert("legalName".into(), input.get("legalName").cloned().unwrap_or(Value::Null));
    for key in ["taxId", "address", "website"] {
        data.insert(key.into(), input.get(key).cloned().unwrap_or(Value::Null));
    }
    data.insert("contact".into(), input.get("contact").cloned().unwrap_or(Value::Null));
    for key in ["entityType", "industry", "stock"] {
        if let Some(value) = input.get(key) {
            data.insert(key.into(), value.clone());
        }
    }
    data.insert("status".into(), json!("draft"));
    data.insert("carrierGroup".into(), json!(if type_ == "sole-proprietor" { "light" } else { "standard" }));
    data.insert("feeMicros".into(), json!(brand_fee(&deps, &type_)));
    data.insert("ref".into(), Value::Null);
    data.insert("rejectionReason".into(), Value::Null);
    data.insert("rejectedField".into(), Value::Null);
    data.insert("asks".into(), json!({ "vettings": 0, "authentications": 0, "appeals": 0, "resubmissions": 0 }));
    if !submit {
        data.insert("feeCharged".into(), json!(false));
        let made = insert(&ctx, db, &where_, "brand", &data, InsertOptions::default()).await?;
        return Ok(brand_now(&deps, &made));
    }
    data.insert("filedAt".into(), json!(iso_ms(deps.now())));
    brand_filed(&data)?;
    let group = if type_ == "sole-proprietor" { CarrierGroup::Light } else { CarrierGroup::Standard };
    let legal_name = input.get("legalName").and_then(Value::as_str).unwrap_or("").to_owned();
    let answer = submit_review(&ctx, &deps, ReviewKind::A2pBrand, &legal_name, brand_details(&data), Some(group)).await?;
    let filed = answer.status != ReviewStatus::Rejected;
    let id = new_id();
    let item = format!("a2p.brand.{type_}");
    let owed: Option<i64> = if !filed || answer.mock == Some(true) {
        Some(0)
    } else if answer.status == ReviewStatus::Approved {
        Some(1)
    } else {
        None
    };
    let hold = match owed {
        None => json!({ "reservationId": held_reservation(&ctx).map(|h| h.id), "item": item, "key": format!("a2p-brand:{id}") }),
        Some(_) => Value::Null,
    };
    let mut made = data.clone();
    let status = if type_ == "sole-proprietor" && filed && confirms_by(&deps) == "code" { "awaiting-code" } else { review_status(&answer) };
    made.insert("status".into(), json!(status));
    made.extend(review_of(&answer));
    if filed {
        made.extend(waiting_for(&deps, &data));
    }
    made.insert("feeHold".into(), hold);
    made.insert("feeCharged".into(), json!(filed && owed.is_some()));
    let made = insert(&ctx, here(&ctx)?.db, &where_, "brand", &made, InsertOptions { id: Some(id), ..InsertOptions::default() }).await?;
    if let Some(owed) = owed {
        let mut usage = JsonObject::new();
        usage.insert("item".into(), json!(item));
        usage.insert("quantity".into(), json!(owed));
        charge(&ctx, &format!("a2p-brand:{}", made.id), usage, None)?;
    }
    event(&ctx, "phone.brand.registered", json!({ "brandId": made.id, "type": type_ }), Some(&made.id));
    Ok(brand_now(&deps, &made))
}

fn asks_of(d: &JsonObject) -> JsonObject {
    let mut asks = object_of(json!({ "vettings": 0, "authentications": 0, "appeals": 0, "resubmissions": 0 }));
    if let Some(Value::Object(given)) = d.get("asks") {
        for (key, value) in given {
            asks.insert(key.clone(), value.clone());
        }
    }
    asks
}

async fn a2p_brands_update(mut input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    let Some(brand) = load(db, &where_, "brand", &id, LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    let draft = brand.str("status") == Some("draft");
    let resubmit = input.get("resubmit") == Some(&Value::Bool(true));
    if draft && resubmit {
        for key in ["address", "contact"] {
            if input.get(key).is_none() && let Some(kept) = brand.data.get(key).filter(|v| !v.is_null()) {
                input[key] = kept.clone();
            }
        }
    }
    if !draft || resubmit {
        checked_parts(db, &place, &mut input).await?;
    }
    let code = input.get("code").and_then(Value::as_str).map(str::to_owned);
    if code.is_some() || resubmit {
        ask_free(&ctx, &deps, &brand)?;
    }
    let mut mark: Option<String> = None;
    let mut next = brand.data.clone();
    for key in ["legalName", "taxId", "address"] {
        if let Some(value) = input.get(key) {
            next.insert(key.into(), value.clone());
        }
    }
    if let Some(type_) = input.get("type").and_then(Value::as_str).filter(|t| Some(*t) != brand.str("type")) {
        if !draft {
            return Err(invalid("type", "A brand's type is chosen before it is filed and never changes after.").into());
        }
        next.insert("type".into(), json!(type_));
        next.insert("carrierGroup".into(), json!(if type_ == "sole-proprietor" { "light" } else { "standard" }));
        next.insert("feeMicros".into(), json!(brand_fee(&deps, type_)));
        if type_ == "sole-proprietor" {
            if input.get("taxId").is_none() {
                next.insert("taxId".into(), Value::Null);
            }
            next.shift_remove("entityType");
            next.shift_remove("stock");
        }
    }
    if !draft {
        brand_named(&next)?;
    }
    if let Some(address) = input.get("address").filter(|_| !draft || resubmit) {
        address_filed(Some(address), true, "address")?;
    }
    for key in ["website", "contact", "entityType", "industry"] {
        if let Some(value) = input.get(key) {
            next.insert(key.into(), if value == "" { Value::Null } else { value.clone() });
        }
    }
    match input.get("stock") {
        Some(Value::Null) => {
            next.shift_remove("stock");
        }
        Some(stock) => {
            next.insert("stock".into(), stock.clone());
        }
        None => {}
    }
    let stock_of = |d: &JsonObject| d.get("stock").cloned().unwrap_or(Value::Null);
    if input.get("stock").is_some() && !same_value(&stock_of(&next), &stock_of(&brand.data)) && !resubmit && !draft {
        return Err(invalid("stock", "The stock listing is filed with the brand: change it when resubmitting a rejected brand.").into());
    }
    if let Some(code) = &code {
        if brand.str("status") != Some("awaiting-code") {
            return Err(invalid("code", "This brand is not waiting for a code.").into());
        }
        if confirms_by(&deps) == "reply" {
            let phone = brand.data.get("contact").and_then(|c| c.get("phone")).and_then(Value::as_str).unwrap_or("");
            return Err(invalid(
                "code",
                format!("The carrier confirms a sole proprietor by a reply to its text, not by a code: reply YES to the text sent to {phone}, or send it again (a2p-brands.code.resend)."),
            )
            .into());
        }
        let Some(reference) = brand.str("ref").map(str::to_owned) else { return Err(invalid("code", "That code is wrong. Check the text the carrier sent and try again.").into()) };
        mark = Some(mark_ask(&ctx, &deps, &brand).await?);
        let carrier = deps.carrier.clone();
        let subject = next.get("legalName").and_then(Value::as_str).unwrap_or("").to_owned();
        let mut details = brand_details(&next);
        details.insert("confirmed".into(), json!(true));
        let ask = ask_id(&ctx);
        let code = code.clone();
        let answer = from_carrier_account(
            &ctx,
            &deps,
            move |account| async move {
                if carrier.confirm(ReviewKind::A2pBrand, &reference, &code).await? {
                    encoded(&carrier.submit(ReviewKind::A2pBrand, &subject, &details, Some(&SubmitOptions { account: Some(account), id: Some(ask) })).await?)
                } else {
                    Ok(Value::Null)
                }
            },
            None,
        )
        .await?;
        if answer.is_null() {
            return Err(invalid("code", "That code is wrong. Check the text the carrier sent and try again.").into());
        }
        let answer: ReviewAnswer = decoded(answer)?;
        next.extend(review_of(&answer));
        next.insert("status".into(), json!(review_status(&answer)));
        next.insert("code".into(), Value::Null);
    } else if resubmit {
        let status = brand.str("status");
        if status == Some("suspended") {
            return Err(invalid("resubmit", "The carriers suspended this registration, so it cannot be sent again: contact support to have it lifted.").into());
        }
        if status != Some("rejected") && !draft {
            return Err(invalid("resubmit", format!("The brand is {}; only a brand the carriers rejected is resubmitted.", js_text(brand.data.get("status")))).into());
        }
        brand_filed(&next)?;
        let reference = brand.data.get("ref");
        let never_filed = match reference {
            Some(Value::Null) => true,
            Some(Value::String(r)) => r.starts_with("refused:"),
            _ => false,
        };
        let fee_charged = brand.data.get("feeCharged");
        let owes = brand.data.get("feeHold").is_none_or(Value::is_null) && (fee_charged == Some(&Value::Bool(false)) || (fee_charged.is_none() && never_filed));
        let item = format!("a2p.brand.{}", js_text(next.get("type")));
        let held = if owes { ctx.services.reserve(ReserveRequest { item: item.clone(), units: 1.0, sub_account_id: None, hold_days: None }).await? } else { None };
        if let Some(HeldReservation::Refused { reason, message, .. }) = &held {
            return Err(ToolError::wallet_refused(reason, format!("The Wallet cannot cover the registration fee this filing owes. {message}")).into());
        }
        mark = Some(mark_ask(&ctx, &deps, &brand).await?);
        let mut details = brand_details(&next);
        if !draft {
            details.insert("resubmits".into(), brand.data.get("ref").cloned().unwrap_or(Value::Null));
        }
        let group: Option<CarrierGroup> = next.get("carrierGroup").cloned().map(decoded).transpose()?;
        let subject = next.get("legalName").and_then(Value::as_str).unwrap_or("").to_owned();
        let answer = submit_review(&ctx, &deps, ReviewKind::A2pBrand, &subject, details, group).await?;
        if answer.status == ReviewStatus::Rejected {
            let reason = answer.reason.clone().unwrap_or_else(|| "it gave no reason".into());
            return Err(invalid("resubmit", format!("The carrier did not take the {}brand: {reason}", if draft { "" } else { "resubmitted " })).into());
        }
        if owes {
            let resubmissions = brand.data.get("asks").and_then(|a| a.get("resubmissions")).and_then(Value::as_i64).unwrap_or(0);
            let key = format!("a2p-brand:{}:filing:{}", brand.id, resubmissions + 1);
            let reservation_id = match &held {
                Some(HeldReservation::Reserved { id, .. }) => Some(id.clone()),
                _ => None,
            };
            if answer.mock == Some(true) || answer.status == ReviewStatus::Approved {
                let mut usage = JsonObject::new();
                usage.insert("item".into(), json!(item));
                usage.insert("quantity".into(), json!(if answer.mock == Some(true) { 0 } else { 1 }));
                if let Some(reservation_id) = &reservation_id {
                    usage.insert("reservationId".into(), json!(reservation_id));
                }
                charge(&ctx, &key, usage, None)?;
                next.insert("feeCharged".into(), json!(true));
            } else {
                next.insert("feeHold".into(), json!({ "reservationId": reservation_id, "item": item, "key": key }));
            }
        }
        let waiting = waiting_for(&deps, &next);
        next.extend(review_of(&answer));
        next.extend(waiting);
        if draft || next.get("ref") != brand.data.get("ref") {
            next.insert("filedAt".into(), json!(iso_ms(deps.now())));
        }
        let awaiting = next.get("type").and_then(Value::as_str) == Some("sole-proprietor") && confirms_by(&deps) == "code";
        next.insert("status".into(), json!(if awaiting { "awaiting-code" } else { "pending" }));
        next.insert("feedback".into(), json!([]));
        next.insert("identity".into(), Value::Null);
        let mut asks = asks_of(&brand.data);
        let resubmissions = asks.get("resubmissions").and_then(Value::as_f64).unwrap_or(0.0) + if draft { 0.0 } else { 1.0 };
        asks.insert("resubmissions".into(), js_number_value(resubmissions));
        next.insert("asks".into(), Value::Object(asks));
    }
    let asked = code.is_some() || resubmit;
    let now = if asked { again(&ctx, "brand", &brand.id).await? } else { brand.clone() };
    let after = here(&ctx)?.db;
    if same(&Value::Object(next.clone()), &Value::Object(now.data.clone())) {
        ctx.activity.keep();
        return Ok(brand_now(&deps, &now));
    }
    let saved = save(&ctx, after, &now, &next, SaveOptions::default()).await?;
    let named = |of: &Obj| trim(of.str("legalName").unwrap_or("")).to_owned();
    renamed(&ctx, after, &where_, &saved.id, &named(&brand), &named(&saved)).await?;
    if let Some(mark) = &mark {
        settle_ask(after, &where_, &brand.id, Some(mark)).await?;
    }
    if draft && resubmit {
        event(&ctx, "phone.brand.registered", json!({ "brandId": saved.id, "type": saved.str("type") }), Some(&saved.id));
    }
    if saved.str("status") == Some("approved") && brand.str("status") != Some("approved") {
        event(&ctx, "phone.brand.confirmed", json!({ "brandId": saved.id }), Some(&saved.id));
    }
    Ok(brand_now(&deps, &saved))
}

async fn a2p_brands_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let Some(brand) = load(db, &where_, "brand", id, LoadOptions::default()).await? else { return Err(not_found().into()) };
    let out = if sees_filings(&ctx, &where_).await? { brand_now(&deps, &brand) } else { brand_withheld(brand_now(&deps, &brand)) };
    Ok(fee_shown(&ctx, &deps, out).await)
}

async fn a2p_brands_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let page = newest_page(db, &where_, "brand", &input, None).await?;
    let filed = sees_filings(&ctx, &where_).await?;
    let mut brands = Vec::new();
    for b in &page.items {
        let out = if filed { brand_now(&deps, b) } else { brand_withheld(brand_now(&deps, b)) };
        brands.push(fee_shown(&ctx, &deps, out).await);
    }
    Ok(json!({ "brands": brands, "cursor": page.cursor }))
}

async fn business_for(ctx: &Ctx, given: Option<&Value>) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(ctx)?;
    let brands: Vec<Obj> = list(db, &where_, "brand", false)
        .await?
        .into_iter()
        .filter(|b| !["rejected", "suspended", "deleting", "deleted"].contains(&b.str("status").unwrap_or("")))
        .collect();
    let brand = brands.iter().find(|b| b.str("status") == Some("approved")).or_else(|| brands.last()).map(|b| &b.data);
    let sending = match &where_.sub_account_id {
        None => None,
        Some(sub_account_id) => sending_business_of(ctx, &Place::new(sub_account_id.clone(), where_.account_id.clone())).await?,
    };
    let first = |found: &[Option<&Value>]| found.iter().flatten().find(|v| !v.is_null()).map(|v| (*v).clone()).unwrap_or(Value::Null);
    let of = |v: Option<&Value>, key: &str| v.and_then(|v| v.get(key)).cloned();
    let given_of = |key: &str| of(given, key);
    let brand_of = |key: &str| brand.and_then(|b| b.get(key)).cloned();
    let sending_of = |key: &str| of(sending.as_ref(), key);
    let brand_type = if brand.and_then(|b| b.get("type")).and_then(Value::as_str) == Some("sole-proprietor") {
        Some(json!("sole-proprietorship"))
    } else {
        Some(brand_of("entityType").unwrap_or(Value::Null))
    };
    Ok(json!({
        "name": first(&[given_of("name").as_ref(), brand_of("legalName").as_ref(), sending_of("name").as_ref()]),
        "website": first(&[given_of("website").as_ref(), brand_of("website").as_ref()]),
        "address": first(&[given_of("address").as_ref(), brand_of("address").as_ref(), sending_of("postalAddress").as_ref()]),
        "contact": first(&[given_of("contact").as_ref(), brand_of("contact").as_ref()]),
        "type": first(&[given_of("type").as_ref(), brand_type.as_ref()]),
        "registrationNumber": first(&[given_of("registrationNumber").as_ref(), brand_of("taxId").as_ref(), sending_of("taxId").as_ref(), sending_of("companyNumber").as_ref()]),
        "registrationCountry": first(&[
            given.and_then(|g| g.get("address")).and_then(|a| a.get("country")),
            brand.and_then(|b| b.get("address")).and_then(|a| a.get("country")),
            sending_of("country").as_ref(),
        ]),
    }))
}

fn toll_free_business() -> Schema {
    z::object([
        ("name", z::string().trim().min(1).optional()),
        ("website", z::string().trim().min(1).optional()),
        ("address", schemas::postal_address().optional()),
        ("contact", z::object([("name", z::string()), ("email", z::string()), ("phone", typed_phone())]).optional()),
        ("type", z::enumeration(&["corporation", "llc", "partnership", "co-operative", "non-profit", "sole-proprietorship", "government", "public"]).optional()),
        ("registrationNumber", z::string().trim().min(1).optional().describe("The tax or company registration number.")),
    ])
}

async fn toll_free_verify(mut input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    read_phones(db, &place, &mut input, "business.contact.phone").await?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let obj = number_of(db, &where_, id, true, false).await?;
    if obj.str("type") != Some("toll-free") {
        return Err(invalid("id", format!("{} is not a toll-free number.", js_text(obj.data.get("name")))).into());
    }
    let business = business_for(&ctx, input.get("business")).await?;
    let registration = business.get("registrationNumber").and_then(Value::as_str).unwrap_or("");
    if business.get("type").and_then(Value::as_str) != Some("sole-proprietorship") && trim(registration).is_empty() {
        return Err(invalid("business.registrationNumber", "The carriers need the business's registration or tax number (an EIN in the US) for toll-free verification; only a sole proprietor gives none.").into());
    }
    let mut details = JsonObject::new();
    details.insert("useCase".into(), input.get("useCase").cloned().unwrap_or(Value::Null));
    details.insert("samples".into(), input.get("samples").cloned().unwrap_or(Value::Null));
    details.insert("optIn".into(), input.get("optIn").cloned().unwrap_or(Value::Null));
    details.insert("numberRef".into(), obj.data.get("carrierRef").cloned().unwrap_or(Value::Null));
    details.insert("business".into(), business);
    for key in ["description", "optInType", "optInProof", "monthlyVolume", "privacyPolicyUrl", "termsUrl", "optInConfirmation", "helpReply", "ageGated"] {
        if let Some(value) = input.get(key) {
            details.insert(key.into(), value.clone());
        }
    }
    let number = obj.str("number").unwrap_or("").to_owned();
    let answer = submit_review(&ctx, &deps, ReviewKind::TollFree, &number, details, None).await?;
    let status = if answer.status == ReviewStatus::Approved { "verified" } else { review_status(&answer) };
    let after = here(&ctx)?.db;
    let now = number_of(after, &where_, id, true, false).await?;
    let verified = now.data.get("tollFree").and_then(|t| t.get("status")).and_then(Value::as_str) == Some("verified");
    if status == "rejected" && verified {
        return Err(invalid(answer.field.clone().unwrap_or_else(|| "id".into()), answer.reason.clone().unwrap_or_else(|| "The carrier refused the request; the number stays verified.".into())).into());
    }
    let mut next = now.data.clone();
    next.insert("tollFree".into(), json!({ "ref": answer.reference, "status": status, "rejectionReason": answer.reason, "rejectedField": answer.field }));
    let saved = save(&ctx, after, &now, &next, SaveOptions::default()).await?;
    let t = saved.data.get("tollFree").and_then(Value::as_object);
    let of = |key: &str| t.and_then(|t| t.get(key)).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null);
    Ok(json!({ "id": saved.id, "status": status, "rejectionReason": of("rejectionReason"), "rejectedField": of("rejectedField") }))
}

async fn phone_ports_create(mut input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    read_phones(db, &place, &mut input, "numbers").await?;
    let Some(authorisation) = input.get("authorisation").filter(|a| a.is_object()) else {
        return Err(invalid("authorisation", "A port needs the signed letter of authorisation from the number's owner.").into());
    };
    let numbers: Vec<String> = input.get("numbers").and_then(Value::as_array).map(|n| n.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    for (i, number) in numbers.iter().enumerate() {
        if by_key(db, &where_, NUMBER, number, false).await?.is_some() {
            return Err(invalid(format!("numbers.{i}"), format!("{number} is already one of this Sub-account's numbers.")).into());
        }
    }
    let replaces = input.get("replaces").and_then(Value::as_str).map(str::to_owned);
    if let Some(replaces) = &replaces {
        let Some(old) = load(db, &where_, "port", replaces, LoadOptions::default()).await? else { return Err(not_found().into()) };
        if old.str("status") != Some("rejected") {
            return Err(invalid("replaces", "Only a rejected port request can be corrected and resubmitted.").into());
        }
    }
    let field = |key: &str| input.get(key).cloned().unwrap_or(Value::Null);
    let submitted_at = now_iso(&deps);
    let data = object_of(json!({
        "numbers": numbers,
        "carrier": field("carrier"),
        "accountNumber": field("accountNumber"),
        "authorisedName": field("authorisedName"),
        "address": field("address"),
        "authorisation": authorisation.get("fileName").cloned().unwrap_or(Value::Null),
        "status": "submitted",
        "channelAccountIds": [],
        "submittedAt": submitted_at,
        "ref": null,
        "rejectionReason": null,
        "rejectedField": null,
    }));
    let holder = match &where_.sub_account_id {
        None => None,
        Some(sub_account_id) => sending_business_of(&ctx, &Place::new(sub_account_id.clone(), where_.account_id.clone())).await?,
    };
    let mut details = object_of(json!({
        "carrier": field("carrier"),
        "accountNumber": field("accountNumber"),
        "accountPin": input.get("accountPin").cloned().unwrap_or(Value::Null),
        "numbers": numbers,
        "authorisedName": field("authorisedName"),
        "address": field("address"),
        "authorisation": authorisation,
        "businessName": holder.as_ref().and_then(|h| h.get("name")).filter(|n| !n.is_null()).cloned().unwrap_or(Value::Null),
        "submittedAt": submitted_at,
    }));
    for key in ["bill", "authorisedEmail"] {
        if let Some(value) = input.get(key) {
            details.insert(key.into(), value.clone());
        }
    }
    let ask = ask_id(&ctx);
    let apart = deps.clone();
    let asked_numbers = numbers.clone();
    let got = from_carrier_account(
        &ctx,
        &deps,
        move |account| async move {
            let submitted = apart.carrier.submit(ReviewKind::Port, &asked_numbers.join(","), &details, Some(&SubmitOptions { account: Some(account.clone()), id: Some(ask) })).await?;
            let refs = if submitted.status == ReviewStatus::Approved { take_ported(&apart, &account, &asked_numbers).await? } else { PortedRefs::new() };
            Ok(json!({ "answer": encoded(&submitted)?, "refs": encoded(&refs)? }))
        },
        None,
    )
    .await?;
    let answer: ReviewAnswer = decoded(got.get("answer").cloned().unwrap_or(Value::Null))?;
    let refs: PortedRefs = decoded(got.get("refs").cloned().unwrap_or_else(|| json!({})))?;
    let after = here(&ctx)?.db;
    if let Some(replaces) = &replaces
        && let Some(old) = load(after, &where_, "port", replaces, LoadOptions { lock: true, trash: false }).await?
        && old.str("status") == Some("rejected")
    {
        let mut cancelled = old.data.clone();
        cancelled.insert("status".into(), json!("cancelled"));
        save(&ctx, after, &old, &cancelled, SaveOptions::default()).await?;
    }
    let mut submitted = data;
    submitted.insert("status".into(), json!(if answer.status == ReviewStatus::Rejected { "rejected" } else { "submitted" }));
    submitted.extend(review_of(&answer));
    let done = if answer.status == ReviewStatus::Approved { complete_port(&ctx, &where_, &numbers, &submitted, &deps, &refs).await? } else { submitted };
    let made = insert(&ctx, here(&ctx)?.db, &where_, "port", &done, InsertOptions::default()).await?;
    Ok(port_out(&made))
}

async fn phone_ports_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let Some(port) = load(db, &where_, "port", id, LoadOptions::default()).await? else { return Err(not_found().into()) };
    Ok(port_out(&port))
}

async fn phone_ports_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let page = newest_page(db, &where_, "port", &input, None).await?;
    Ok(json!({ "ports": page.items.iter().map(port_out).collect::<Vec<_>>(), "cursor": page.cursor }))
}

async fn emergency_contacts_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let where_ = account_where(&ctx);
    let mut user_ids: Vec<String> = Vec::new();
    for id in input.get("userIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        if !user_ids.iter().any(|u| u == id) {
            user_ids.push(id.to_owned());
        }
    }
    if !user_ids.is_empty() {
        let rows = db
            .query(
                "SELECT id::text FROM users WHERE account_id = $1 AND id = ANY ($2::uuid[]) AND deactivated_at IS NULL",
                &[Param::from(where_.account_id.as_str()), Param::array(&user_ids)],
            )
            .await?;
        let known: Vec<String> = rows.iter().map(|r| r.string("id")).collect();
        for (i, id) in user_ids.iter().enumerate() {
            if !known.contains(id) {
                return Err(invalid(format!("userIds.{i}"), format!("userIds.{i} is not an active User of this Account.")).into());
            }
        }
    }
    let found = by_key(db, &where_, "emergency-contacts", "account", true).await?;
    let data = object_of(json!({ "userIds": user_ids }));
    if let Some(found) = &found
        && same(found.data.get("userIds").unwrap_or(&Value::Null), &json!(user_ids))
    {
        ctx.activity.keep();
        return Ok(json!({ "userIds": user_ids }));
    }
    match &found {
        Some(found) => {
            save(&ctx, db, found, &data, SaveOptions::default()).await?;
        }
        None => {
            insert(&ctx, db, &where_, "emergency-contacts", &data, InsertOptions { key: Some("account".into()), ..InsertOptions::default() }).await?;
        }
    }
    Ok(json!({ "userIds": user_ids }))
}

async fn a2p_registrations_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let names = sub_accounts_read(&ctx).await?;
    let ids: Vec<String> = names.iter().map(|(id, _)| id.clone()).collect();
    let kinds: Vec<&str> = match input.get("kind").and_then(Value::as_str) {
        None => vec!["brand", "campaign"],
        Some(kind) => vec![kind],
    };
    let matching = input.get("status").and_then(Value::as_str).map(|status| Matching { field: "status".into(), value: status.into() });
    let page = newest_across(db, &account_id, &ids, &kinds, &input, matching.as_ref()).await?;
    let mut numbers: HashMap<String, Vec<Obj>> = HashMap::new();
    let mut registrations: Vec<Value> = Vec::new();
    let guide = fee_guide(&deps);
    for obj in &page.items {
        let Some(sub_account_id) = &obj.sub_account_id else { continue };
        let Some((_, name)) = names.iter().find(|(id, _)| id == sub_account_id) else { continue };
        let sub_account = json!({ "id": sub_account_id, "name": name });
        if obj.kind == "brand" {
            registrations.push(json!({ "kind": "brand", "subAccount": sub_account, "brand": brand_now(&deps, obj), "campaign": null }));
            continue;
        }
        let place = Where::new(account_id.clone(), Some(sub_account_id.clone()));
        if !numbers.contains_key(sub_account_id) {
            let theirs = numbers_of(db, &place, None).await?;
            numbers.insert(sub_account_id.clone(), theirs);
        }
        let theirs = numbers.get(sub_account_id).map(Vec::as_slice).unwrap_or(&[]);
        let campaign = campaigns_out(db, &place, &guide, std::slice::from_ref(obj), Some(theirs)).await?.into_iter().next();
        if let Some(campaign) = campaign {
            registrations.push(json!({ "kind": "campaign", "subAccount": sub_account, "brand": null, "campaign": campaign }));
        }
    }
    Ok(json!({ "registrations": registrations, "cursor": page.cursor }))
}

fn regulatory_bundles_create_tool() -> Tool {
    phone_tool(Tool {
        name: "regulatory-bundles.create",
        title: "Submit a regulatory bundle",
        description: "What the carrier's rules for a country and number type ask before numbers there can be bought (regulatory-bundles.requirements): the Sending business's name and details, an address in the place they name, and the documents, each a PDF, PNG or JPEG of at most 5 MB (one the carrier takes from the address alone needs no file). One approved bundle serves every number of that type in that country for the Sending business.",
        input: z::object([
            ("country", schemas::country_code()),
            ("numberType", schemas::number_type()),
            ("businessName", z::string().min(1)),
            ("address", schemas::postal_address().optional()),
            ("details", bundle_details_schema().default(json!({}))),
            ("documents", upload_with_kind(z::string().min(1).describe("The kind of document, as regulatory-bundles.requirements names it.")).default(json!([]))),
        ]),
        output: schemas::bundle(),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        examples: vec![json!({"country": "GB", "numberType": "local", "businessName": "Acme Ltd", "address": {"lines": ["1 High Street"], "city": "London", "region": null, "postalCode": "EC1A 1AA", "country": "GB"}, "documents": [{"kind": "proof-of-address", "fileName": "utility-bill.pdf", "contentType": "application/pdf", "contentBase64": "JVBERi0="}]})],
        handler: handler(regulatory_bundles_create),
        ..Tool::default()
    })
}

fn regulatory_bundles_update_tool() -> Tool {
    phone_tool(Tool {
        name: "regulatory-bundles.update",
        title: "Correct a regulatory bundle",
        description: "Changes a bundle's business name, address or details (each detail given replaces its own, an empty one clears it) or replaces its documents (each a PDF, PNG or JPEG of at most 5 MB), and submits it again unless submit is false, checked against the carrier's rules as regulatory-bundles.create is.",
        input: z::object([
            ("id", schemas::id()),
            ("businessName", z::string().trim().min(1).optional().describe("The business's name, where the carrier found the one filed wrong.")),
            ("address", schemas::postal_address().optional()),
            ("details", bundle_details_schema().optional()),
            ("documents", upload_with_kind(z::string().min(1)).optional()),
            ("submit", z::boolean().default(true)),
        ]),
        output: schemas::bundle(),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "documents": [{"kind": "proof-of-address", "fileName": "bank-statement.pdf", "contentType": "application/pdf", "contentBase64": "JVBERi0="}]})],
        handler: handler(regulatory_bundles_update),
        ..Tool::default()
    })
}

fn regulatory_bundles_get_tool() -> Tool {
    phone_tool(Tool {
        name: "regulatory-bundles.get",
        title: "Read a regulatory bundle",
        description: "A bundle's status, and the carrier's reason in plain words with the field at fault when it was rejected.",
        input: z::object([("id", schemas::id())]),
        output: schemas::bundle(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "phone", action: RoleAction::View },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        handler: handler(regulatory_bundles_get),
        ..Tool::default()
    })
}

fn regulatory_bundles_list_tool() -> Tool {
    phone_tool(Tool {
        name: "regulatory-bundles.list",
        title: "List regulatory bundles",
        description: "The Sub-account's regulatory bundles, newest first, or one country's, each with its status and the carrier's reason when it was rejected. At most 200 a page.",
        input: z::object([("country", schemas::country_code().optional())].into_iter().chain(schemas::list_page())),
        output: z::object([("bundles", z::array(schemas::bundle())), ("cursor", z::string().nullable())]),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "phone", action: RoleAction::View },
        examples: vec![json!({}), json!({"country": "GB"})],
        handler: handler(regulatory_bundles_list),
        ..Tool::default()
    })
}

fn regulatory_bundles_requirements_tool() -> Tool {
    phone_tool(Tool {
        name: "regulatory-bundles.requirements",
        title: "What a regulatory bundle asks",
        description: "What the carrier's rules ask of a business's regulatory bundle before numbers of this type in this country can be bought, read from the carrier: whether one is needed, each detail by its key with the carrier's own label and help (required or not, the only answers it takes, the form it must have), where the address must be, and each document with the kinds the carrier accepts for it (file false: the carrier takes it from the address, nothing to upload). The business's name is businessName, never a detail.",
        input: z::object([("country", schemas::country_code()), ("numberType", schemas::number_type())]),
        output: z::object([
            ("needed", z::boolean()),
            (
                "fields",
                z::array(z::object([
                    ("key", z::string()),
                    ("label", z::string()),
                    ("description", z::string()),
                    ("required", z::boolean()),
                    ("choices", z::array(z::string()).nullable()),
                    ("pattern", z::string().nullable()),
                ])),
            ),
            ("addressIn", schemas::country_code().nullable().describe("The country the address must be in, or null for anywhere.")),
            (
                "documents",
                z::array(z::object([
                    ("key", z::string()),
                    ("label", z::string()),
                    ("description", z::string()),
                    ("accepted", z::array(z::object([("kind", z::string()), ("label", z::string()), ("file", z::boolean())]))),
                ])),
            ),
        ]),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "phone", action: RoleAction::View },
        examples: vec![json!({"country": "GB", "numberType": "mobile"})],
        handler: handler(regulatory_bundles_requirements),
        ..Tool::default()
    })
}

fn phone_numbers_countries_tool() -> Tool {
    phone_tool(Tool {
        name: "phone-numbers.countries",
        title: "Countries we sell numbers in",
        description: "The countries numbers can be bought in, each with the number types offered there, their monthly price (null to a Sub-account its Account rebills, but not numbers) and whether the carrier's rules ask a regulatory bundle before one can be bought (bundle), and the documents those bundles need by the carrier's names, or null where no number there needs a bundle; and whether a voice number there needs an emergency address with the carrier before it places calls (emergencyAddress: phone-numbers.buy takes it as emergencyAddress). regulatory-bundles.requirements says everything a bundle asks.",
        input: z::object([]),
        output: z::object([(
            "countries",
            z::array(z::object([
                ("country", schemas::country_code()),
                ("types", z::array(z::object([("type", schemas::number_type()), ("monthlyPrice", schemas::money().nullable()), ("bundle", z::boolean())]))),
                ("bundleDocuments", z::array(z::string()).nullable()),
                ("emergencyAddress", z::boolean()),
            ])),
        )]),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "phone", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(phone_numbers_countries),
        ..Tool::default()
    })
}

fn a2p_brands_create_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-brands.create",
        title: "Register an A2P brand",
        description: "Registers the Sending business's A2P brand, needed before texting US numbers from local numbers: its type (a2p-brands.types says each one's fee and limits), legal name, tax id (not for a sole proprietor), address, website and contact, and a public company's stock listing. A sole proprietor confirms by the carrier's text to their mobile; a public company by Authentication+, an email to the contact. The carrier group is picked by brand type and never changes. With submit false it is kept as a draft. The fee is held in the Wallet and charged once the brand reaches The Campaign Registry (given back if it never does).",
        input: z::object([
            (
                "type",
                schemas::brand_type().describe(
                    "standard: vetted, for more than about 6,000 texts a day; low-volume: a business with a tax id sending fewer, not vetted (the choice for most small businesses); sole-proprietor: a person trading without a tax id, in the US or Canada (an owner with an EIN registers a standard or low-volume brand, even as a sole proprietorship). a2p-brands.types says each one's fee and limits.",
                ),
            ),
            ("legalName", z::string()),
            ("taxId", z::string().optional()),
            ("address", schemas::draft_address().optional().describe("Needed to file it: a draft may hold it unfinished.")),
            ("website", z::string().optional()),
            ("contact", schemas::draft_contact().optional().describe("The person the carriers can reach, by name, email and phone. Needed to file it: a draft may hold it unfinished.")),
            (
                "entityType",
                schemas::brand_entity_type().optional().describe(
                    "The business's legal form, as its tax registration shows it: needed for a standard or low-volume brand (a sole proprietorship with an EIN gives sole-proprietorship; a single-member LLC, llc).",
                ),
            ),
            ("industry", schemas::brand_industry().optional()),
            ("stock", schemas::brand_stock().optional()),
            ("shareFrom", schemas::id().optional()),
            ("submit", z::boolean().default(true).describe("false keeps it as a draft, filed and charged nothing, until a2p-brands.update files it (resubmit).")),
        ]),
        output: schemas::brand(),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects"],
        action_class: ActionClass::Compensatable,
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        spends: Some(Spends { estimate: Arc::new(brand_create_estimate), reserve: Some(Arc::new(brand_create_reserve)), when_refused: None, named: None }),
        examples: vec![json!({"type": "low-volume", "legalName": "Acme LLC", "taxId": "12-3456789", "address": {"lines": ["1 Main Street"], "city": "Washington", "region": "DC", "postalCode": "20001", "country": "US"}, "contact": {"name": "Pat", "email": "pat@example.com", "phone": "+12025550161"}, "entityType": "llc"}), json!({"type": "standard", "legalName": "Acme Corporation", "taxId": "12-3456789", "address": {"lines": ["1 Main Street"], "city": "Washington", "region": "DC", "postalCode": "20001", "country": "US"}, "contact": {"name": "Pat", "email": "pat@example.com", "phone": "+12025550161"}, "entityType": "corporation", "stock": {"exchange": "NASDAQ", "ticker": "ACME"}})],
        handler: handler(a2p_brands_create),
        ..Tool::default()
    })
}

fn a2p_brands_update_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-brands.update",
        title: "Correct an A2P brand",
        description: "Corrects a brand's details (each given replaces its own), confirms a sole proprietor's one-time code where the carrier takes codes, or files a draft, or a brand the carriers rejected once its details are fixed (resubmit). The carrier reviews a resubmitted brand again on the same registration: Twilio takes three resubmissions and refuses a fourth, which its support takes. Resubmitting adds no fee of its own; a brand whose registration fee was not charged yet (its first filing never reached The Campaign Registry) has that fee held, and charged once it reaches the Registry. A resubmission or a code files the brand with the carrier again, which is not undone. A suspended brand is not resubmitted. Its type and carrier group never change here (a2p-brands.upgrade vets a low-volume brand).",
        input: z::object([
            ("id", schemas::id()),
            ("legalName", z::string().optional()),
            ("taxId", z::string().optional()),
            ("type", schemas::brand_type().optional().describe("Only while it is a draft.")),
            ("address", schemas::draft_address().optional()),
            ("website", z::string().optional()),
            ("contact", schemas::draft_contact().optional()),
            ("entityType", schemas::brand_entity_type().optional()),
            ("industry", schemas::brand_industry().optional()),
            ("stock", schemas::brand_stock().nullable().optional().describe("The stock listing, filed with a resubmission; null takes it off (a company that is not listed).")),
            ("code", not_a_guess(z::string()).optional()),
            ("resubmit", z::boolean().default(false)),
        ]),
        output: schemas::brand(),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        spends: Some(Spends { estimate: Arc::new(brand_update_estimate), reserve: None, when_refused: None, named: None }),
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "website": "https://acme.example"}), json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "taxId": "12-3456789", "resubmit": true}), json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "code": "123456"})],
        handler: handler(a2p_brands_update),
        ..Tool::default()
    })
}

fn a2p_brands_get_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-brands.get",
        title: "Read an A2P brand",
        description: "A brand's status, its carrier group, and the carrier's reason in plain words with the field to fix when it failed.",
        input: z::object([("id", schemas::id())]),
        output: schemas::brand(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "phone", action: RoleAction::View },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        handler: handler(a2p_brands_get),
        ..Tool::default()
    })
}

fn a2p_brands_list_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-brands.list",
        title: "List A2P brands",
        description: "The Sub-account's A2P brands, newest first, each with its status and the carrier's reason when it failed. At most 200 a page.",
        input: z::object(schemas::list_page()),
        output: z::object([("brands", z::array(schemas::brand())), ("cursor", z::string().nullable())]),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "phone", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(a2p_brands_list),
        ..Tool::default()
    })
}

fn a2p_registrations_list_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-registrations.list",
        title: "List the Sub-accounts' A2P registrations",
        description: "From the Account, as an agency follows its clients' registrations: the A2P brands and campaigns of every Sub-account you reach and may manage Sending businesses in, newest first. Each names its Sub-account (id and name) and holds the brand or the campaign as its own read answers it, with its status and, when it failed, the carrier's reason and the field to fix. kind keeps only brands or only campaigns, and status only those in one status. At most 200 a page.",
        input: z::object(
            [
                ("kind", z::enumeration(&["brand", "campaign"]).optional()),
                ("status", z::enumeration(&["draft", "pending", "in-review", "awaiting-code", "approved", "rejected", "suspended", "deleting", "deleted", "expired"]).optional()),
            ]
            .into_iter()
            .chain(schemas::list_page()),
        ),
        output: z::object([("registrations", z::array(schemas::registration())), ("cursor", z::string().nullable())]),
        scope: ToolScope::Account,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "conversations", action: RoleAction::ManageSettings },
        examples: vec![json!({}), json!({"status": "rejected"}), json!({"kind": "campaign", "limit": 20})],
        handler: handler(a2p_registrations_list),
        ..Tool::default()
    })
}

fn toll_free_verify_tool() -> Tool {
    phone_tool(Tool {
        name: "toll-free.verify",
        title: "Verify a toll-free number for texting",
        description: "Submits a toll-free number to the carrier's toll-free verification, with its use case, sample messages and how people opt in; free at the carrier. Texts from it go once it is verified. The business it names comes from the Sub-account's A2P brand or Sending business unless given, with its registration or tax number (every business but a sole proprietor). The carrier also asks for a link to a picture of how people opt in (optInProof) and links to the business's privacy policy and terms. Sent again for a rejected number, the corrected verification is filed again: edited where the carrier allows it, else filed anew.",
        input: z::object([
            ("id", schemas::id()),
            ("useCase", z::string().min(1)),
            ("samples", z::array(z::string()).min(1)),
            ("optIn", z::string().min(1)),
            ("description", z::string().trim().min(1).optional().describe("What the texts are for, in a sentence or two (made from the use case and opt-in when not given).")),
            (
                "optInType",
                z::enumeration(&["web-form", "verbal", "paper-form", "text", "qr-code", "import"]).optional().describe("How people opt in (worked out from optIn when not given)."),
            ),
            ("optInProof", z::array(z::url()).optional().describe("Links to pictures of how people opt in, such as the form they fill in.")),
            ("monthlyVolume", z::number().int().min(1).optional().describe("About how many texts a month (1,000 when not given).")),
            ("privacyPolicyUrl", z::url().optional().describe("A link to the business's privacy policy, which the carrier requires.")),
            ("termsUrl", z::url().optional().describe("A link to the business's terms and conditions, which the carrier requires.")),
            ("optInConfirmation", z::string().trim().min(1).max(320).optional().describe("The text someone gets when they opt in.")),
            ("helpReply", z::string().trim().min(1).max(320).optional().describe("The reply to someone who texts HELP.")),
            ("ageGated", z::boolean().optional().describe("Whether its texts are about age-gated content, such as alcohol or tobacco.")),
            ("business", toll_free_business().optional()),
        ]),
        output: schemas::toll_free(),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects"],
        action_class: ActionClass::Compensatable,
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "useCase": "customer-care", "samples": ["Your order has shipped. Reply STOP to opt out."], "optIn": "Customers text us first."})],
        handler: handler(toll_free_verify),
        ..Tool::default()
    })
}

fn phone_ports_create_tool() -> Tool {
    phone_tool(Tool {
        name: "phone-ports.create",
        title: "Port numbers in",
        description: "Asks the carrier to port numbers in from their current carrier, with that carrier's account details and a signed letter of authorisation. A number keeps working at the old carrier until the port completes, then becomes a Channel account. replaces corrects and resubmits a rejected request.",
        input: z::object([
            ("numbers", z::array(typed_phone()).min(1)),
            ("carrier", z::string().min(1)),
            ("accountNumber", z::string().min(1)),
            ("accountPin", not_a_guess(z::string()).optional()),
            ("authorisedName", z::string().min(1)),
            ("address", schemas::postal_address()),
            ("authorisation", schemas::upload().optional()),
            (
                "bill",
                schemas::upload().optional().describe("The latest bill from the current carrier, showing the account holder, the address and the numbers (the carrier asks for it)."),
            ),
            ("authorisedEmail", z::email().optional().describe("The account holder's email, where the carrier sends its letter of authorisation to sign.")),
            ("replaces", schemas::id().optional()),
        ]),
        output: schemas::port(),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        includes: vec![CONNECT_NUMBER],
        examples: vec![json!({"numbers": ["+12025550177"], "carrier": "Old Telco", "accountNumber": "123456", "authorisedName": "Pat Doe", "address": {"lines": ["1 Main Street"], "city": "Washington", "region": "DC", "postalCode": "20001", "country": "US"}, "authorisation": {"fileName": "loa.pdf", "contentType": "application/pdf", "contentBase64": "JVBERi0="}})],
        handler: handler(phone_ports_create),
        ..Tool::default()
    })
}

fn phone_ports_get_tool() -> Tool {
    phone_tool(Tool {
        name: "phone-ports.get",
        title: "Read a port request",
        description: "A port-in request's status, the carrier's reason in plain words when rejected, and the Channel accounts its numbers became.",
        input: z::object([("id", schemas::id())]),
        output: schemas::port(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "phone", action: RoleAction::View },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        handler: handler(phone_ports_get),
        ..Tool::default()
    })
}

fn phone_ports_list_tool() -> Tool {
    phone_tool(Tool {
        name: "phone-ports.list",
        title: "List number ports",
        description: "The Sub-account's requests to bring numbers in from another carrier, newest first, each with its status and the carrier's reason when it was rejected. At most 200 a page.",
        input: z::object(schemas::list_page()),
        output: z::object([("ports", z::array(schemas::port())), ("cursor", z::string().nullable())]),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "phone", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(phone_ports_list),
        ..Tool::default()
    })
}

fn emergency_contacts_set_tool() -> Tool {
    phone_tool(Tool {
        name: "emergency-contacts.set",
        title: "Choose who is emailed about 911 calls",
        description: "The Account's Users emailed with the number, the User, the time and the address of each 911 call.",
        input: z::object([("userIds", z::array(schemas::id()))]),
        output: z::object([("userIds", z::array(schemas::id()))]),
        scope: ToolScope::Account,
        tables: vec!["phone.objects"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        examples: vec![json!({"userIds": []})],
        handler: handler(emergency_contacts_set),
        ..Tool::default()
    })
}

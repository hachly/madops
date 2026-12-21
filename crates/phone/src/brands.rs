// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::js::date_parse;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::seams::declared::phone::BrandFacts;
use madops_base::shared::js::trim;
use madops_base::shared::provider_details::with_details;
use serde_json::{Value, json};

use crate::common::money_f;
use crate::store::Obj;

pub const CODE_HOURS: i64 = 24;
pub const AUTHENTICATION_DAYS: i64 = 7;
pub const SCORE_APPEAL_DAYS: i64 = 45;
pub const IDENTITY_APPEAL_DAYS: i64 = 45;

fn text<'a>(d: &'a JsonObject, key: &str) -> Option<&'a str> {
    d.get(key).and_then(Value::as_str)
}

fn inner<'a>(d: &'a JsonObject, key: &str) -> Option<&'a JsonObject> {
    d.get(key).and_then(Value::as_object)
}

fn inner_text<'a>(d: &'a JsonObject, key: &str, field: &str) -> Option<&'a str> {
    inner(d, key).and_then(|o| text(o, field))
}

fn number(d: &JsonObject, key: &str) -> Option<f64> {
    d.get(key).and_then(Value::as_f64)
}

fn some_text(value: &Option<Option<String>>) -> Option<&str> {
    value.as_ref().and_then(|v| v.as_deref())
}

pub fn appeal_waiting(d: &JsonObject) -> bool {
    inner_text(d, "appeal", "status") == Some("requested")
}

pub fn brand_details(b: &JsonObject) -> JsonObject {
    let mut out = JsonObject::new();
    for key in ["type", "legalName", "taxId", "address", "website", "contact", "carrierGroup"] {
        if let Some(value) = b.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    for key in ["entityType", "industry", "stock"] {
        if let Some(value) = b.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    out
}

const DAILY_BY_SCORE: [(f64, i64); 4] = [(75.0, 200_000), (50.0, 40_000), (25.0, 10_000), (1.0, 2_000)];

pub fn limits_of(type_: &str, score: Option<f64>, russell_3000: bool) -> Value {
    if type_ == "sole-proprietor" {
        return json!({ "perDay": 1_000, "campaigns": "One sole proprietor campaign, texting from one number." });
    }
    if type_ == "low-volume" {
        return json!({ "perDay": if russell_3000 { 200_000 } else { 2_000 }, "campaigns": "Eligible for low-volume mixed campaigns, under about 6,000 texts a day in all; the carriers' list of use cases for the brand says which others." });
    }
    let tier = score.and_then(|score| DAILY_BY_SCORE.iter().find(|(least, _)| score >= *least));
    json!({ "perDay": tier.map(|(_, per_day)| *per_day), "campaigns": "Campaigns of the use cases the carriers list for the brand." })
}

fn feedback_entry(code: &str) -> Option<Value> {
    let (code, field, message) = match code {
        "TAX_ID" => ("tax-id", Some("taxId"), "The tax id does not match the legal name on record. Enter the legal name and tax id exactly as the tax authority's letter shows them (in the US, the IRS CP575 or 147C letter), then resubmit."),
        "STOCK_SYMBOL" => ("stock-symbol", Some("stock"), "The stock exchange and ticker could not be matched to this business. Check them as the exchange lists the company, or register it as a private company if it is not listed."),
        "NONPROFIT" => ("nonprofit", Some("entityType"), "No tax-exempt (501(c)) status was found for this tax id. Register as a non-profit only with that status; otherwise choose the business's real legal form."),
        "GOVERNMENT_ENTITY" => ("government-entity", Some("entityType"), "The business could not be confirmed as a government body. Choose its real legal form, or appeal with proof that it is one."),
        "OTHERS" => ("other", None, "The carriers could not verify the business from its details. Check that the legal name, address and website match public records, then resubmit, or appeal if they already do."),
        _ => return None,
    };
    Some(json!({ "code": code, "field": field, "message": message }))
}

fn error_feedback(code: &str) -> Option<&'static str> {
    match code {
        "30795" => Some("TAX_ID"),
        "30796" => Some("STOCK_SYMBOL"),
        "30797" => Some("GOVERNMENT_ENTITY"),
        "30798" => Some("NONPROFIT"),
        "30799" => Some("OTHERS"),
        _ => None,
    }
}

fn code_of(feedback: &Value) -> Option<&str> {
    feedback.get("code").and_then(Value::as_str)
}

pub fn feedback_of(facts: &BrandFacts) -> Vec<Value> {
    let from_errors = facts.errors.iter().flatten().filter_map(|e| e.error_code.as_deref().and_then(error_feedback).map(str::to_owned));
    let codes: Vec<String> = facts.feedback.iter().flatten().cloned().chain(from_errors).collect();
    let mut out: Vec<Value> = Vec::new();
    for code in codes {
        let found = feedback_entry(&code.to_uppercase()).or_else(|| feedback_entry("OTHERS"));
        if let Some(found) = found
            && !out.iter().any(|f| code_of(f) == code_of(&found))
        {
            out.push(found);
        }
    }
    out
}

pub fn reached_registry(f: &BrandFacts) -> bool {
    if some_text(&f.registry_id).is_some() {
        return true;
    }
    f.status == "approved" || f.status == "suspended"
}

fn status_of(d: &JsonObject, f: &BrandFacts, confirms: &str) -> Option<String> {
    let before = text(d, "before");
    let status = text(d, "status");
    let as_before = (f.status == "failed" && before == Some("rejected")) || (f.status == "suspended" && before == Some("suspended"));
    if status == Some("deleting") && (f.status == "approved" || f.status == "pending" || f.status == "in-review" || as_before) {
        return Some("deleting".into());
    }
    let identity = some_text(&f.identity);
    let confirmed = identity == Some("verified") || identity == Some("vetted-verified") || some_text(&f.confirmation) == Some("confirmed");
    let sole = text(d, "type") == Some("sole-proprietor");
    let out = match f.status.as_str() {
        "pending" => {
            if sole && status == Some("awaiting-code") && !confirmed {
                "awaiting-code"
            } else {
                "pending"
            }
        }
        "in-review" => "in-review",
        "approved" => {
            if sole && confirms == "reply" && !confirmed {
                "awaiting-code"
            } else {
                "approved"
            }
        }
        "failed" => "rejected",
        "suspended" => "suspended",
        "deletion-pending" => "deleting",
        "deleted" => "deleted",
        "deletion-failed" => {
            return match before {
                Some(before) => Some(before.to_owned()),
                None if status == Some("deleting") => Some("approved".into()),
                None => status.map(str::to_owned),
            };
        }
        _ => return None,
    };
    Some(out.into())
}

fn reason_of(status: Option<&str>, f: &BrandFacts, feedback: &[Value], given: Option<&str>) -> Option<String> {
    if status == Some("suspended") {
        return Some("The carriers suspended this brand for a possible breach of their registration rules. Its texts stop; only the carrier’s support can lift it, so contact support.".into());
    }
    if status != Some("rejected") {
        return None;
    }
    let mut seen: Vec<String> = Vec::new();
    let reason = some_text(&f.reason).unwrap_or("").to_owned();
    for said in std::iter::once(reason).chain(f.errors.iter().flatten().map(|e| e.description.clone())) {
        let said = trim(&said).to_owned();
        if !said.is_empty() && !seen.contains(&said) {
            seen.push(said);
        }
    }
    let said = seen.join(" ");
    let plain = if !feedback.is_empty() {
        "The carriers could not verify the business from the details it gave. Fix what they found, then resubmit.".to_owned()
    } else {
        let given = if said.is_empty() { given } else { None };
        given.map(str::to_owned).unwrap_or_else(|| "The carriers did not register the brand. Check that its legal name, tax number, address and website match public records, then resubmit.".to_owned())
    };
    Some(with_details(&plain, Some(&said)))
}

fn same_number(a: Option<f64>, b: Option<f64>) -> bool {
    a == b
}

pub fn apply_facts(d: &JsonObject, f: &BrandFacts, now: &str, confirms: &str, given_reason: Option<&str>, given_field: Option<&str>) -> JsonObject {
    let status = status_of(d, f, confirms);
    let as_was = f.status == "deletion-failed";
    let feedback: Vec<Value> = if as_was || (f.feedback.is_none() && f.errors.is_none()) {
        d.get("feedback").and_then(Value::as_array).cloned().unwrap_or_default()
    } else {
        feedback_of(f)
    };
    let mut next = d.clone();
    match &status {
        Some(status) => {
            next.insert("status".into(), Value::String(status.clone()));
        }
        None => {
            next.shift_remove("status");
        }
    }
    if let Some(identity) = &f.identity {
        next.insert("identity".into(), json!(identity));
    }
    if let Some(registry_id) = &f.registry_id {
        next.insert("registryId".into(), json!(registry_id));
    }
    if let Some(Some(russell)) = f.russell_3000 {
        next.insert("russell3000".into(), Value::Bool(russell));
    }
    if let Some(score) = f.score {
        if !same_number(score, number(d, "trustScore")) {
            next.insert("scoredAt".into(), if score.is_none() { Value::Null } else { Value::String(now.into()) });
        }
        next.insert("trustScore".into(), score.map_or(Value::Null, crate::common::js_number_value));
    }
    next.insert("feedback".into(), Value::Array(feedback.clone()));
    let held = status.as_deref() == Some("deleting") || as_was;
    if !held {
        next.insert("rejectionReason".into(), json!(reason_of(status.as_deref(), f, &feedback, given_reason)));
        let field = if status.as_deref() == Some("rejected") {
            given_field.map(str::to_owned).or_else(|| feedback.iter().find_map(|x| x.get("field").and_then(Value::as_str).map(str::to_owned)))
        } else {
            None
        };
        next.insert("rejectedField".into(), json!(field));
    }
    let vetting_status = inner_text(d, "vetting", "status");
    let vetting = some_text(&f.vetting).map(str::to_owned).or_else(|| {
        (some_text(&f.identity) == Some("vetted-verified") && vetting_status == Some("pending")).then(|| "vetted".to_owned())
    });
    if let Some(vetting) = vetting
        && let Some(was) = inner(d, "vetting")
        && (vetting != "pending" || vetting_status == Some("pending"))
    {
        let mut changed = was.clone();
        changed.insert("status".into(), Value::String(vetting.clone()));
        next.insert("vetting".into(), Value::Object(changed));
        if vetting == "vetted" && text(d, "type") == Some("low-volume") {
            next.insert("type".into(), Value::String("standard".into()));
        }
        if vetting == "vetted" && vetting_status == Some("pending") {
            next.insert("scoredAt".into(), Value::String(now.into()));
        }
    }
    if let Some(Some(authentication)) = &f.authentication {
        let mut out = JsonObject::new();
        if let Some(email) = inner(d, "contact").and_then(|c| c.get("email")) {
            out.insert("email".into(), email.clone());
        }
        out.insert("retries".into(), json!(0));
        if let Some(was) = inner(d, "authentication") {
            for (key, value) in was {
                out.insert(key.clone(), value.clone());
            }
        }
        out.insert("status".into(), Value::String(authentication.clone()));
        next.insert("authentication".into(), Value::Object(out));
    }
    let sole = text(d, "type") == Some("sole-proprietor");
    let awaiting = status.as_deref() == Some("awaiting-code");
    if sole && !awaiting {
        next.insert("code".into(), Value::Null);
    }
    if sole && awaiting && d.get("code").is_none_or(Value::is_null) {
        let at = some_text(&f.at).and_then(date_parse);
        let sent = match at {
            Some(at) => iso_ms(at),
            None => now.to_owned(),
        };
        let expires = date_parse(&sent).map(|sent| iso_ms(sent + CODE_HOURS * 3_600_000));
        let mut code = JsonObject::new();
        if let Some(phone) = inner(d, "contact").and_then(|c| c.get("phone")) {
            code.insert("phone".into(), phone.clone());
        }
        code.insert("sentAt".into(), Value::String(sent));
        code.insert("expiresAt".into(), json!(expires));
        code.insert("resends".into(), json!(0));
        next.insert("code".into(), Value::Object(code));
    }
    if inner_text(d, "appeal", "status") == Some("requested")
        && appeal_answered(d, f, &feedback)
        && let Some(appeal) = inner(d, "appeal")
    {
        let mut accepted = appeal.clone();
        accepted.insert("status".into(), Value::String("accepted".into()));
        next.insert("appeal".into(), Value::Object(accepted));
    }
    let deleting = text(d, "status") == Some("deleting") || (inner_text(d, "request", "kind") == Some("delete") && inner_text(d, "request", "status") == Some("with-support"));
    if !deleting || f.status == "deletion-failed" {
        next.insert("before".into(), Value::Null);
    }
    next
}

fn appealed_flag(category: &str) -> Option<&'static str> {
    match category {
        "nonprofit" => Some("nonprofit"),
        "government" => Some("government-entity"),
        "stock-symbol" => Some("stock-symbol"),
        "tax-id" => Some("tax-id"),
        _ => None,
    }
}

fn appeal_answered(d: &JsonObject, f: &BrandFacts, feedback: &[Value]) -> bool {
    let Some(a) = inner(d, "appeal") else { return false };
    if text(a, "category") == Some("score") {
        return matches!(f.score, Some(Some(score)) if !same_number(Some(score), number(d, "trustScore")));
    }
    let identity = some_text(&f.identity);
    let verified_now = identity == Some("verified") || identity == Some("vetted-verified");
    if text(d, "identity") == Some("unverified") {
        return verified_now;
    }
    let flag = text(a, "category").and_then(appealed_flag);
    let told = f.feedback.is_some() || f.errors.is_some();
    match flag {
        Some(flag) => told && !feedback.iter().any(|x| code_of(x) == Some(flag)),
        None => false,
    }
}

pub fn actions_of(d: &JsonObject, confirms: &str, now: i64) -> Vec<&'static str> {
    let mut out = Vec::new();
    let status = text(d, "status");
    if status == Some("deleting") || status == Some("deleted") {
        return out;
    }
    if status == Some("rejected") {
        out.push("resubmit");
    }
    if status == Some("awaiting-code") {
        if confirms == "code" {
            out.push("confirm-code");
        }
        out.push("resend-code");
    }
    let with_support = inner_text(d, "request", "status") == Some("with-support");
    if text(d, "type") == Some("low-volume") && status == Some("approved") && inner_text(d, "vetting", "status") != Some("pending") && !with_support {
        out.push("upgrade");
    }
    let authentication = inner_text(d, "authentication", "status");
    if d.contains_key("stock") && (authentication == Some("failed") || authentication == Some("expired")) {
        out.push("retry-authentication");
    }
    if !appeal_waiting(d) && !with_support && appealable(d, now).is_some() {
        out.push("appeal");
    }
    if !with_support {
        out.push("delete");
    }
    out
}

pub fn filed_of(b: &Obj) -> JsonObject {
    if b.data.contains_key("filedAt") || b.created_at.is_empty() {
        return b.data.clone();
    }
    let mut out = b.data.clone();
    out.insert("filedAt".into(), Value::String(b.created_at.clone()));
    out
}

pub fn identity_appeal_closed(d: &JsonObject, now: i64) -> bool {
    let filed = match d.get("filedAt") {
        None => None,
        Some(Value::String(at)) => date_parse(at),
        Some(_) => None,
    };
    filed.is_some_and(|filed| now - filed > IDENTITY_APPEAL_DAYS * 86_400_000)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Appealable {
    pub kind: &'static str,
    pub revet: bool,
    pub categories: Vec<&'static str>,
}

fn flagged_category(code: &str) -> Option<&'static str> {
    match code {
        "nonprofit" => Some("nonprofit"),
        "government-entity" => Some("government"),
        "stock-symbol" => Some("stock-symbol"),
        "tax-id" => Some("tax-id"),
        _ => None,
    }
}

pub fn appealable(d: &JsonObject, now: i64) -> Option<Appealable> {
    let status = text(d, "status");
    let decided = status == Some("rejected") || status == Some("approved");
    let late = identity_appeal_closed(d, now);
    if text(d, "identity") == Some("unverified") && decided {
        return if late { None } else { Some(Appealable { kind: "identity", revet: false, categories: vec!["tax-id", "stock-symbol", "nonprofit", "government", "other"] }) };
    }
    let flagged: Vec<&'static str> = if late {
        Vec::new()
    } else {
        d.get("feedback").and_then(Value::as_array).into_iter().flatten().filter_map(|f| code_of(f).and_then(flagged_category)).collect()
    };
    let scored = text(d, "type") == Some("standard") && status == Some("approved") && number(d, "trustScore").is_some();
    if decided && (!flagged.is_empty() || scored) {
        let at = text(d, "scoredAt").and_then(date_parse);
        let revet = scored && at.is_some_and(|at| now - at > SCORE_APPEAL_DAYS * 86_400_000);
        let kind = if scored && flagged.is_empty() { "score" } else { "identity" };
        let mut categories = flagged;
        if scored {
            categories.push("score");
        }
        return Some(Appealable { kind, revet, categories });
    }
    None
}

fn or_null(d: &JsonObject, key: &str) -> Value {
    d.get(key).cloned().unwrap_or(Value::Null)
}

pub fn brand_out(b: &Obj, confirms: &str, now: i64) -> Value {
    let d = filed_of(b);
    let appeal = match inner(&d, "appeal") {
        None => Value::Null,
        Some(a) => json!({
            "status": or_null(a, "status"),
            "category": or_null(a, "category"),
            "filedAt": or_null(a, "filedAt"),
            "explanation": or_null(a, "explanation"),
            "newVetting": a.get("revet") == Some(&Value::Bool(true)),
        }),
    };
    let appealable_now = appealable(&d, now);
    let type_ = text(&d, "type").unwrap_or("");
    json!({
        "id": b.id,
        "sendingBusinessId": or_null(&d, "sendingBusinessId"),
        "type": or_null(&d, "type"),
        "legalName": or_null(&d, "legalName"),
        "taxId": or_null(&d, "taxId"),
        "address": or_null(&d, "address"),
        "website": or_null(&d, "website"),
        "contact": or_null(&d, "contact"),
        "entityType": or_null(&d, "entityType"),
        "industry": or_null(&d, "industry"),
        "stock": or_null(&d, "stock"),
        "status": or_null(&d, "status"),
        "rejectionReason": or_null(&d, "rejectionReason"),
        "rejectedField": or_null(&d, "rejectedField"),
        "carrierGroup": or_null(&d, "carrierGroup"),
        "carrierGroupChangeable": false,
        "fee": money_f(number(&d, "feeMicros").unwrap_or(0.0)),
        "identity": or_null(&d, "identity"),
        "trustScore": or_null(&d, "trustScore"),
        "carrierId": or_null(&d, "registryId"),
        "feedback": d.get("feedback").filter(|f| !f.is_null()).cloned().unwrap_or_else(|| json!([])),
        "limits": limits_of(type_, number(&d, "trustScore"), d.get("russell3000") == Some(&Value::Bool(true))),
        "vetting": or_null(&d, "vetting"),
        "authentication": or_null(&d, "authentication"),
        "code": or_null(&d, "code"),
        "appeal": appeal,
        "request": or_null(&d, "request"),
        "actions": actions_of(&d, confirms, now),
        "appealCategories": appealable_now.as_ref().map(|a| a.categories.clone()).unwrap_or_default(),
        "scoreAppealRevets": appealable_now.is_some_and(|a| a.revet),
    })
}

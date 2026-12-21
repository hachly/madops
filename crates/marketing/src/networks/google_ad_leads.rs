// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde_json::{Map, Value, json};

use super::http::{CallError, TroubleKind, obj, str, trouble};
use super::live::Ordered;

const CONTACT_QUESTIONS: [&str; 12] = ["FULL_NAME", "FIRST_NAME", "LAST_NAME", "EMAIL", "PHONE_NUMBER", "CITY", "COMPANY_NAME", "COUNTRY", "POSTAL_CODE", "JOB_TITLE", "WORK_EMAIL", "WORK_PHONE"];

fn items(value: Option<&Value>) -> Vec<&Map<String, Value>> {
    value.and_then(Value::as_array).map(|a| a.iter().map(obj).collect()).unwrap_or_default()
}

fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(madops_base::js::truthy)
}

pub fn lead_asset(form: &Value, delivery: Option<&Value>) -> Result<Value, CallError> {
    let Some(delivery) = delivery.filter(|d| madops_base::js::truthy(d)) else {
        return Err(trouble(TroubleKind::Refused, "Google Ads lead forms need a webhook address and key."));
    };
    let greeting = form.get("greeting").filter(|g| !g.is_null());
    if !truthy(form.get("businessName")) || !truthy(greeting.and_then(|g| g.get("description"))) || !truthy(form.get("privacyPolicy")) || !truthy(form.get("callToAction")) {
        return Err(trouble(TroubleKind::Refused, "Google Ads needs a business name, headline, description, privacy policy URL and call to action on the lead form."));
    }
    if truthy(form.get("consentWording")) || truthy(form.get("thankYou")) || form.get("formType").and_then(Value::as_str) == Some("higher-intent") {
        return Err(trouble(TroubleKind::Refused, "This Google Ads lead form supports contact questions, a privacy policy and a call to action. Remove the extra form settings before publishing."));
    }
    let mut fields = Vec::new();
    for q in form["questions"].as_array().into_iter().flatten() {
        let input_type = q.as_str().unwrap_or("").to_uppercase();
        if !CONTACT_QUESTIONS.contains(&input_type.as_str()) {
            return Err(trouble(TroubleKind::Refused, format!("Google Ads needs a supported contact question. Choose one of {}.", CONTACT_QUESTIONS.join(", "))));
        }
        fields.push(json!({ "inputType": input_type }));
    }
    let greeting = greeting.cloned().unwrap_or(Value::Null);
    Ok(json!({
        "businessName": form["businessName"],
        "headline": greeting["headline"],
        "description": greeting["description"],
        "privacyPolicyUrl": form["privacyPolicy"]["url"],
        "callToActionType": form["callToAction"]["type"],
        "callToActionDescription": form["callToAction"]["description"],
        "fields": fields,
        "deliveryMethods": [{ "webhook": { "advertiserWebhookUrl": delivery["url"], "googleSecret": delivery["key"], "payloadSchemaVersion": "3" } }],
    }))
}

pub const CAMPAIGN_FORMS: &str = "SELECT campaign_asset.campaign, asset.id, asset.name, asset.lead_form_asset.business_name, asset.lead_form_asset.headline,
  asset.lead_form_asset.description, asset.lead_form_asset.privacy_policy_url, asset.lead_form_asset.call_to_action_type, asset.lead_form_asset.call_to_action_description,
  asset.lead_form_asset.fields, asset.lead_form_asset.custom_question_fields FROM campaign_asset WHERE campaign_asset.field_type = 'LEAD_FORM' AND campaign_asset.status = 'ENABLED'";

pub struct CampaignForm {
    pub ref_: String,
    pub form: Value,
}

pub fn campaign_forms(rows: &[Map<String, Value>]) -> Ordered<CampaignForm> {
    let mut forms = Ordered::new();
    for row in rows {
        let campaign = obj(row.get("campaignAsset").unwrap_or(&Value::Null)).get("campaign").and_then(|v| str(v));
        let asset = obj(row.get("asset").unwrap_or(&Value::Null));
        let reference = asset.get("id").and_then(|v| str(v));
        let (Some(campaign), Some(reference)) = (campaign, reference) else { continue };
        let f = obj(asset.get("leadFormAsset").unwrap_or(&Value::Null));
        let mut questions: Vec<Value> = Vec::new();
        for field in items(f.get("fields")) {
            if let Some(t) = field.get("inputType").and_then(|v| str(v)) {
                questions.push(json!(t.to_lowercase()));
            }
        }
        for field in items(f.get("customQuestionFields")) {
            if let Some(t) = field.get("customQuestionText").and_then(|v| str(v)) {
                questions.push(json!(t));
            }
        }
        let text = |key: &str| f.get(key).and_then(|v| str(v)).unwrap_or("").to_owned();
        let headline = text("headline");
        let form = json!({
            "name": asset.get("name").and_then(|v| str(v)).map_or_else(|| headline.clone(), str::to_owned),
            "businessName": text("businessName"),
            "questions": questions,
            "consentWording": null,
            "greeting": { "headline": headline, "description": text("description") },
            "privacyPolicy": { "url": text("privacyPolicyUrl"), "linkText": null },
            "callToAction": { "type": text("callToActionType"), "description": text("callToActionDescription") },
        });
        forms.insert(campaign.to_owned(), CampaignForm { ref_: reference.to_owned(), form });
    }
    forms
}

pub const SUBMISSIONS: &str = "SELECT asset.name, lead_form_submission_data.id, lead_form_submission_data.asset, lead_form_submission_data.ad_group_ad,
  lead_form_submission_data.ad_group, lead_form_submission_data.campaign, lead_form_submission_data.gclid, lead_form_submission_data.submission_date_time,
  lead_form_submission_data.lead_form_submission_fields, lead_form_submission_data.custom_lead_form_submission_fields FROM lead_form_submission_data";

fn last_segment(text: &str) -> &str {
    text.rsplit('/').next().unwrap_or(text)
}

pub fn submission(row: &Map<String, Value>) -> Vec<Value> {
    let data = obj(row.get("leadFormSubmissionData").unwrap_or(&Value::Null));
    let id = data.get("id").and_then(|v| str(v));
    let at = data.get("submissionDateTime").and_then(|v| str(v));
    let form_ref = data.get("asset").and_then(|v| str(v)).map(last_segment).filter(|f| !f.is_empty());
    let (Some(id), Some(at), Some(form_ref)) = (id, at, form_ref) else { return Vec::new() };
    let mut answers = Map::new();
    for key in ["gclid", "campaign", "adGroup", "asset", "adGroupAd"] {
        if let Some(value) = data.get(key).and_then(|v| str(v)) {
            answers.insert(key.to_owned(), json!(value));
        }
    }
    let mut fields = items(data.get("leadFormSubmissionFields"));
    fields.extend(items(data.get("customLeadFormSubmissionFields")));
    for field in fields {
        let question = field.get("questionText").and_then(|v| str(v)).map(str::to_owned).or_else(|| field.get("fieldType").and_then(|v| str(v)).map(str::to_lowercase));
        if let (Some(question), Some(Value::String(value))) = (question.filter(|q| !q.is_empty()), field.get("fieldValue")) {
            answers.insert(question, json!(value));
        }
    }
    let ad_ref = data.get("adGroupAd").and_then(|v| str(v)).map(|a| last_segment(a).to_owned());
    vec![json!({
        "id": id,
        "formRef": form_ref,
        "formName": obj(row.get("asset").unwrap_or(&Value::Null)).get("name").and_then(|v| str(v)).unwrap_or(form_ref),
        "adRef": ad_ref,
        "at": at.replacen(' ', "T", 1),
        "answers": answers,
        "consent": null,
    })]
}

pub const LOCAL_LEADS: &str = "SELECT local_services_lead.id, local_services_lead.resource_name, local_services_lead.creation_date_time,
  local_services_lead.contact_details, local_services_lead.category_id, local_services_lead.service_id, local_services_lead.lead_type FROM local_services_lead";
pub const CONVERSATIONS: &str = "SELECT local_services_lead_conversation.id, local_services_lead_conversation.lead,
  local_services_lead_conversation.message_details.text, local_services_lead_conversation.phone_call_details.call_recording_url FROM local_services_lead_conversation";

pub fn local_leads(rows: &[Map<String, Value>], conversations: &[Map<String, Value>], instant: impl Fn(Option<&str>) -> Option<String>) -> Vec<Value> {
    let mut details: Ordered<Map<String, Value>> = Ordered::new();
    for row in conversations {
        let c = obj(row.get("localServicesLeadConversation").unwrap_or(&Value::Null));
        let (Some(reference), Some(id)) = (c.get("lead").and_then(|v| str(v)), c.get("id").and_then(|v| str(v))) else { continue };
        let answers = details.slot(reference);
        if let Some(message) = obj(c.get("messageDetails").unwrap_or(&Value::Null)).get("text").and_then(|v| str(v)) {
            answers.insert(format!("message_{id}"), json!(message));
        }
        if let Some(recording) = obj(c.get("phoneCallDetails").unwrap_or(&Value::Null)).get("callRecordingUrl").and_then(|v| str(v)) {
            answers.insert(format!("recording_{id}"), json!(recording));
        }
    }
    let mut out = Vec::new();
    for row in rows {
        let l = obj(row.get("localServicesLead").unwrap_or(&Value::Null));
        let id = l.get("id").and_then(|v| str(v));
        let at = instant(l.get("creationDateTime").and_then(|v| str(v)));
        let (Some(id), Some(at)) = (id, at) else { continue };
        let c = obj(l.get("contactDetails").unwrap_or(&Value::Null));
        let phone_key = if truthy(c.get("phoneNumberExtension")) { "tracking_number" } else { "phone_number" };
        let fields = [
            (phone_key, c.get("phoneNumber")),
            ("phone_extension", c.get("phoneNumberExtension")),
            ("full_name", c.get("consumerName")),
            ("category_id", l.get("categoryId")),
            ("service_id", l.get("serviceId")),
            ("lead_type", l.get("leadType")),
        ];
        let mut answers = Map::new();
        for (key, value) in fields {
            if let Some(Value::String(text)) = value {
                answers.insert(key.to_owned(), json!(text));
            }
        }
        let resource = l.get("resourceName").map(madops_base::z::value_string).unwrap_or_else(|| "undefined".into());
        let conversation = details.get(&resource).cloned().unwrap_or_default();
        out.push(json!({
            "id": id,
            "at": at,
            "formRef": "local-services",
            "formName": "Google Local Services",
            "adRef": null,
            "answers": answers,
            "conversation": conversation,
            "consent": null,
        }));
    }
    out
}

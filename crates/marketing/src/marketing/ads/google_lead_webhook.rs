// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::bearer::bearer_string;
use madops_base::context::{CallResult, ChangeLine, Ctx, kept};
use madops_base::db::{Db, TxOptions};
use madops_base::error::Error;
use madops_base::front::{Answer, Incoming, Reply};
use madops_base::json::iso_ms;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::runtime::CallOptions;
use madops_base::secrets::{PutSecret, secrets};
use madops_base::seams::Seams;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Surface, Tool, UndoRule, handler};
use madops_base::z::{self, Schema, value_string};
use serde_json::{Map, Value, json};

use crate::marketing::ads::common::{AD_ACCOUNT, ad_account_here, ad_networks_of};
use crate::marketing::ads::leads::{LeadAd, ensure_lead_form, take_lead};
use crate::objects::{Row, field, id_of, load_row, number, obj, text, update_row};

pub const PATH: &str = "/hooks/google-ads/";
const PURPOSE: &str = "marketing.google-lead-webhook";
const RECEIVE: &str = "ad-leads.webhook.receive";
const KEY_MAX: usize = 50;

pub struct HookBase(pub String);

pub fn put_hook_base(seams: &Seams, hook_base: &str) {
    seams.put::<HookBase>(Arc::new(HookBase(hook_base.to_owned())));
}

pub fn hook_base_of(ctx: &Ctx) -> String {
    ctx.services.seams().find::<HookBase>().map(|h| h.0.clone()).unwrap_or_default()
}

fn origin_of(base: &str) -> String {
    let href = madops_base::front::start::whatwg_url(base).map(|u| u.href).unwrap_or_default();
    match href.find("://") {
        Some(at) => match href[at + 3..].find('/') {
            Some(slash) => href[..at + 3 + slash].to_owned(),
            None => href,
        },
        None => href,
    }
}

pub fn host_of(base: &str) -> String {
    let origin = origin_of(base);
    origin.split_once("://").map(|(_, host)| host.to_owned()).unwrap_or_default()
}

pub struct Delivery {
    pub url: String,
    pub key: String,
    pub made: bool,
}

pub async fn google_lead_delivery(db: &Db, place: &Place, account: &Row, hook_base: &str) -> Result<Delivery, Error> {
    let mut key: Option<String> = None;
    if let Some(secret_id) = field(account, "lead_webhook_secret_id").as_str() {
        key = secrets::get(db, secret_id, PURPOSE).await?;
        if key.as_deref().is_none_or(str::is_empty) {
            return Err(Error::other("The Google Ads lead webhook key could not be opened."));
        }
    }
    let made = key.as_ref().is_none_or(|k| k.is_empty() || k.encode_utf16().count() > KEY_MAX);
    if made {
        let mut bytes = [0u8; 24];
        rand::fill(&mut bytes[..]);
        let fresh: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let secret_id = secrets::put(db, PutSecret { purpose: PURPOSE.into(), value: fresh.clone(), sub_account_id: None }).await?;
        update_row(db, place, &AD_ACCOUNT, &id_of(account), &obj(vec![("lead_webhook_secret_id", json!(secret_id))])).await?;
        key = Some(fresh);
    }
    let url = format!("{}{PATH}{}/{}/{}", origin_of(hook_base), place.account_id, place.sub_account_id, id_of(account));
    Ok(Delivery { url, key: key.unwrap_or_default(), made })
}

fn same_key(given: &[u8], key: &[u8]) -> bool {
    given.len() == key.len() && given.iter().zip(key).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

fn ids_as_text(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (name, v) in map.iter_mut() {
                if let Value::Number(n) = v
                    && name.ends_with("_id")
                {
                    *v = Value::String(n.to_string());
                } else {
                    ids_as_text(v);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(ids_as_text),
        _ => {}
    }
}

fn submission() -> Schema {
    let google_id = || z::string().regex("^\\d+$", None);
    z::object([
        ("lead_id", z::string().min(1)),
        ("form_id", google_id()),
        ("campaign_id", google_id().optional()),
        ("adgroup_id", google_id().optional()),
        ("creative_id", google_id().optional()),
        ("gcl_id", z::string().optional()),
        ("lead_submit_time", z::string().optional()),
        ("is_test", z::boolean().optional()),
        ("user_column_data", z::array(z::object([("column_id", z::string().optional()), ("column_name", z::string().optional()), ("string_value", z::string().optional())]).strip())),
    ])
    .strip()
}

fn answer(status: u16, body: Value) -> Answer {
    Reply::default().json(status, &body)
}

pub async fn google_lead_answer(platform: Platform, request: Incoming) -> Answer {
    let path = request.url.path().to_owned();
    let parts: Vec<&str> = path.strip_prefix(PATH).unwrap_or("").split('/').collect();
    let (Some(account_id), Some(sub_account_id), Some(ad_account_id)) = (parts.first(), parts.get(1), parts.get(2)) else {
        return answer(404, json!({ "message": "Unknown webhook address." }));
    };
    if [account_id, sub_account_id, ad_account_id].iter().any(|id| id.is_empty() || ID.parse(&json!(id)).is_err()) {
        return answer(404, json!({ "message": "Unknown webhook address." }));
    }
    let (account_id, sub_account_id, ad_account_id) = (account_id.to_string(), sub_account_id.to_string(), ad_account_id.to_string());
    let body = request.body.as_ref().map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
    let Ok(mut payload) = serde_json::from_str::<Value>(&body) else { return answer(400, json!({ "message": "Invalid lead submission." })) };
    ids_as_text(&mut payload);
    let Some(google_key) = payload.get("google_key").and_then(Value::as_str).filter(|_| payload.is_object()).map(str::to_owned) else {
        return answer(401, json!({ "message": "Invalid webhook key." }));
    };
    let tenant = TenantContext::new(account_id, Some(sub_account_id), Principal { kind: PrincipalKind::System, id: "marketing.google-leads".into(), on_behalf_of: None }, 1);
    let place = match madops_base::record::place_of(&tenant) {
        Ok(place) => place,
        Err(_) => return answer(401, json!({ "message": "Invalid webhook key." })),
    };
    let ad = ad_account_id.clone();
    let valid = platform
        .database
        .with_tenant(&tenant, &TxOptions::default(), |db| async move {
            let account = load_row(&db, &place, &AD_ACCOUNT, &ad, false).await?;
            let Some(account) = account.filter(|a| field(a, "network").as_str() == Some("google-ads") && field(a, "status").as_str() == Some("connected")) else { return Ok(false) };
            let Some(secret_id) = field(&account, "lead_webhook_secret_id").as_str() else { return Ok(false) };
            let key = secrets::get(&db, secret_id, PURPOSE).await?;
            Ok(key.is_some_and(|k| same_key(google_key.as_bytes(), k.as_bytes())))
        })
        .await;
    if !matches!(valid, Ok(true)) {
        if let Err(error) = valid {
            return answer(500, json!({ "message": error.to_string() }));
        }
        return answer(401, json!({ "message": "Invalid webhook key." }));
    }
    let Ok(submission) = submission().parse(&payload) else { return answer(400, json!({ "message": "Invalid lead submission." })) };
    let result = platform.runtime().run(RECEIVE, json!({ "adAccountId": ad_account_id, "submission": submission }), CallOptions::new(tenant, Surface::Workflow)).await;
    match result {
        CallResult::Ok { .. } => answer(200, json!({})),
        CallResult::Err(_) => answer(503, json!({ "message": "Try delivery again." })),
    }
}

async fn webhook_prepare(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let ad_account_id = text(&input["adAccountId"]);
    let account = ad_account_here(&ctx, db, &place, &nets, &ad_account_id, true).await?;
    if field(&account, "network").as_str() != Some("google-ads") || field(&account, "status").as_str() != Some("connected") {
        return Err(invalid("adAccountId", "Choose a connected Google Ads account.").into());
    }
    let delivery = google_lead_delivery(db, &place, &account, &hook_base_of(&ctx)).await?;
    let out = json!({ "url": delivery.url, "key": delivery.key });
    if !delivery.made {
        return Ok(kept(&ctx, out));
    }
    let version = number(field(&account, "version")) as i64;
    ctx.activity.change(ChangeLine::new(
        AD_ACCOUNT.kind,
        ad_account_id.clone(),
        Some(obj(vec![("leadWebhookConfigured", json!(false))])),
        Some(obj(vec![("leadWebhookConfigured", json!(true))])),
        Some(version),
        version + 1,
    ));
    ctx.activity.event(madops_base::context::BusinessEventInput::new("marketing.ad-account.webhook-prepared", obj(vec![("adAccountId", json!(ad_account_id))])));
    Ok(out)
}

async fn webhook_receive(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let s = &input["submission"];
    let Some(account) = load_row(db, &place, &AD_ACCOUNT, &text(&input["adAccountId"]), true)
        .await?
        .filter(|a| field(a, "network").as_str() == Some("google-ads") && field(a, "status").as_str() == Some("connected"))
    else {
        return Err(not_found().into());
    };
    let form_id = value_string(&s["form_id"]);
    let form = ensure_lead_form(&ctx, db, &place, &id_of(&account), LeadAd { id: None, name: json!(form_id), content: Value::Null, lead_form_ref: form_id.clone() }, json!({})).await?;
    let mut answers = Map::new();
    for f in s["user_column_data"].as_array().cloned().unwrap_or_default() {
        let question = match f.get("column_id").and_then(Value::as_str).map(str::to_lowercase).filter(|q| !q.is_empty()) {
            Some(q) => Some(q),
            None => f.get("column_name").and_then(Value::as_str).map(str::to_owned),
        };
        if let (Some(question), Some(value)) = (question.filter(|q| !q.is_empty()), f.get("string_value").and_then(Value::as_str)) {
            answers.insert(question, json!(value));
        }
    }
    let adgroup = s.get("adgroup_id").and_then(Value::as_str).filter(|a| !a.is_empty());
    let creative = s.get("creative_id").and_then(Value::as_str).filter(|c| !c.is_empty());
    let ad_ref = match (adgroup, creative) {
        (Some(a), Some(c)) => Some(format!("{a}~{c}")),
        _ => None,
    };
    let external = value_string(field(&account, "external_ref"));
    let customer = format!("customers/{}", external.split('@').next().unwrap_or_default());
    answers.insert("asset".into(), json!(format!("{customer}/assets/{form_id}")));
    if let Some(campaign) = s.get("campaign_id").and_then(Value::as_str).filter(|c| !c.is_empty()) {
        answers.insert("campaign".into(), json!(format!("{customer}/campaigns/{campaign}")));
    }
    if let Some(adgroup) = adgroup {
        answers.insert("adGroup".into(), json!(format!("{customer}/adGroups/{adgroup}")));
    }
    if let Some(creative) = creative {
        answers.insert("creative_id".into(), json!(creative));
    }
    if let Some(ad_ref) = &ad_ref {
        answers.insert("adGroupAd".into(), json!(format!("{customer}/adGroupAds/{ad_ref}")));
    }
    if let Some(gclid) = s.get("gcl_id").and_then(Value::as_str).filter(|g| !g.is_empty()) {
        answers.insert("gclid".into(), json!(gclid));
    }
    if let Some(test) = s.get("is_test").and_then(Value::as_bool) {
        answers.insert("is_test".into(), json!(test.to_string()));
    }
    let at = s.get("lead_submit_time").and_then(Value::as_str).map_or_else(|| iso_ms(ctx.now()), str::to_owned);
    let lead = json!({ "id": value_string(&s["lead_id"]), "formRef": form_id, "adRef": ad_ref, "answers": answers, "at": at, "consent": null });
    let status = take_lead(&ctx, db, &place, &account, &form, &lead).await?;
    let out = json!({ "status": status });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

pub fn google_lead_tools() -> Vec<Tool> {
    vec![
        // ad-leads.webhook.prepare
        record_tool(Tool {
            name: "ad-leads.webhook.prepare",
            title: "Show the Google Ads lead webhook",
            description: "Shows the webhook URL and key for lead forms created in Google Ads. The first request prepares a key for this connected ad account.",
            input: z::object([("adAccountId", ID.clone())]),
            output: z::object([("url", z::string()), ("key", bearer_string())]),
            tables: vec!["ad_accounts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The account keeps its webhook key."),
            principals: vec![PrincipalKind::User],
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID })],
            shown_once: vec!["key"],
            handler: handler(webhook_prepare),
            ..Tool::default()
        }),
        // ad-leads.webhook.receive
        record_tool(Tool {
            name: "ad-leads.webhook.receive",
            title: "Receive a Google Ads form submission",
            description: "Takes a verified lead form submission in its ad account, matching its answers to a Contact once.",
            input: z::object([("adAccountId", ID.clone()), ("submission", z::object([("lead_id", z::string().min(1)), ("form_id", z::string().regex("^\\d+$", None)), ("campaign_id", z::string().regex("^\\d+$", None).optional()), ("adgroup_id", z::string().regex("^\\d+$", None).optional()), ("creative_id", z::string().regex("^\\d+$", None).optional()), ("gcl_id", z::string().optional()), ("lead_submit_time", z::string().optional()), ("is_test", z::boolean().optional()), ("user_column_data", z::array(z::object([("column_id", z::string().optional()), ("column_name", z::string().optional()), ("string_value", z::string().optional())])))]))]),
            output: z::object([("status", z::enumeration(&["added", "seen", "rejected"]))]),
            tables: vec!["ad_lead_forms", "ad_leads"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The submitted lead stays with its Contact."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID, "submission": { "lead_id": "example", "form_id": "1", "user_column_data": [] } })],
            platform_calls: vec!["contacts.upsert"],
            handler: handler(webhook_receive),
            ..Tool::default()
        }),
    ]
}

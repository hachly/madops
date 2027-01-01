// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::event_jobs::event_job_input;
use madops_base::json::{JsonObject, iso_ms, same_value};
use madops_base::seams::declared::phone::{OnAccount, ReviewAnswer, ReviewKind, ReviewStatus, SubmitOptions};
use madops_base::kit::fix_page;
use madops_base::record::country::place_country;
use madops_base::record::place_of;
use madops_base::shared::js::trim;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{
    ActionClass, CostEstimate, HeldReservation, Permission, ReserveRequest, RoleAction, SensitiveKind, Sensitivity, Spends, TakesAway, Tool, ToolScope, UndoRule, WhenPaused, handler,
};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::campaigns::{
    BUSINESS_NAME, CAMPAIGN_USE_CASES, CAMPAIGN_VETTING_ITEM, OPT_IN_WAYS, UNOFFERED, UNOFFERED_USE_CASES, campaign_month_item, campaign_month_tier, campaign_problem, campaign_status,
    numbers_allowed, starter, starting_wording, stored_status, use_case_refusal, use_case_rule, with_business,
};
use crate::common::{Deps, Here, PRICE_CAMPAIGN, charge, event, guide_with, guided_at, held_reservation, here, invalid, money, not_found, phone_tool, release_held, shown_to};
use crate::numbers::{NUMBER, numbers_of};
use crate::schemas;
use crate::store::{InsertOptions, LoadOptions, Matching, Obj, SaveOptions, Where, insert, list, load, newest_page, outside_carrier, save};
use crate::tools::events::attention;
use crate::tools::numbers::{carrier_account_of, from_carrier_account, has_ability};
use crate::tools::registrations::{ask_id, review_of};
use madops_base::json::str_in as text;
use crate::common::answer_status;
use crate::common::js_text;

pub fn tools() -> Vec<Tool> {
    vec![a2p_campaigns_use_cases_tool(), a2p_campaigns_create_tool(), a2p_campaigns_update_tool(), a2p_campaigns_delete_tool(), a2p_campaigns_get_tool(), a2p_campaigns_list_tool(), a2p_campaigns_carry_on_tool()]
}

fn decoded<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Error> {
    serde_json::from_value(value).map_err(|e| Error::other(e.to_string()))
}

fn encoded<T: serde::Serialize>(value: &T) -> Result<Value, Error> {
    serde_json::to_value(value).map_err(|e| Error::other(e.to_string()))
}

fn filings_of(d: &JsonObject) -> i64 {
    match d.get("filings").filter(|f| !f.is_null()) {
        Some(filings) => filings.as_i64().unwrap_or(0),
        None => {
            if d.get("ref") == Some(&Value::Null) {
                0
            } else {
                1
            }
        }
    }
}

pub fn filing_key(id: &str, n: i64) -> String {
    if n <= 1 { format!("a2p-campaign:{id}") } else { format!("a2p-campaign:{id}:filing-{n}") }
}

const VETTING_HOLD_DAYS: i64 = 30;

fn vetting() -> ReserveRequest {
    ReserveRequest { item: CAMPAIGN_VETTING_ITEM.into(), units: 1.0, sub_account_id: None, hold_days: Some(VETTING_HOLD_DAYS) }
}

pub const FILED: [&str; 5] = ["pending", "approved", "rejected", "suspended", "expired"];

const LIVE: [&str; 3] = ["pending", "approved", "suspended"];

fn given_or<'a>(given: &'a Value, base: Option<&'a JsonObject>, key: &str) -> Option<&'a Value> {
    given.get(key).filter(|v| !v.is_null()).or_else(|| base.and_then(|b| b.get(key)).filter(|v| !v.is_null()))
}

fn policies_of(given: &Value, base: Option<&JsonObject>) -> JsonObject {
    let text_of = |key: &str| trim(given_or(given, base, key).and_then(Value::as_str).unwrap_or("")).to_owned();
    let flag = |key: &str| given_or(given, base, key).and_then(Value::as_bool).unwrap_or(false);
    let privacy_policy_url = text_of("privacyPolicyUrl");
    let terms_url = text_of("termsUrl");
    let age_gated = flag("ageGated");
    let direct_lending = flag("directLending");
    let opt_in_keywords: Vec<String> = given_or(given, base, "optInKeywords")
        .and_then(Value::as_array)
        .map(|keys| keys.iter().map(|k| trim(k.as_str().unwrap_or("")).to_uppercase()).filter(|k| !k.is_empty()).collect())
        .unwrap_or_default();
    let opt_in_message = text_of("optInMessage");
    let mut out = JsonObject::new();
    if !privacy_policy_url.is_empty() {
        out.insert("privacyPolicyUrl".into(), json!(privacy_policy_url));
    }
    if !terms_url.is_empty() {
        out.insert("termsUrl".into(), json!(terms_url));
    }
    if age_gated {
        out.insert("ageGated".into(), json!(true));
    }
    if direct_lending {
        out.insert("directLending".into(), json!(true));
    }
    if !opt_in_keywords.is_empty() {
        out.insert("optInKeywords".into(), json!(opt_in_keywords));
    }
    if !opt_in_keywords.is_empty() && !opt_in_message.is_empty() {
        out.insert("optInMessage".into(), json!(opt_in_message));
    }
    out
}

fn without_policies(d: &JsonObject) -> JsonObject {
    let mut rest = d.clone();
    for key in ["privacyPolicyUrl", "termsUrl", "ageGated", "directLending", "optInKeywords", "optInMessage"] {
        rest.shift_remove(key);
    }
    rest
}

fn policy_input() -> Vec<(&'static str, Schema)> {
    vec![
        ("privacyPolicyUrl", z::string().max(2048).optional().describe("A public https link to the business's privacy policy: every campaign filed needs one.")),
        ("termsUrl", z::string().max(2048).optional().describe("A public https link to the business's terms and conditions: every campaign filed needs one.")),
        ("ageGated", z::boolean().optional().describe("Whether its texts are about age-gated content, such as alcohol or tobacco.")),
        ("directLending", z::boolean().optional().describe("Whether its texts are about direct lending or loan arrangements.")),
        (
            "optInKeywords",
            z::array(z::string().max(255)).max(20).optional().describe("Words people text to opt in, such as JOIN, when they can: filed with optInMessage. An empty list removes them."),
        ),
        (
            "optInMessage",
            z::string().max(320).optional().describe("The reply someone gets when they text an opt-in keyword (20 to 320 characters), naming the business and how to opt out."),
        ),
    ]
}

fn add_numbers_input() -> (&'static str, Schema) {
    ("addNumbers", z::boolean().optional().describe("Whether the US texting numbers in no campaign join it by themselves once the carriers approve it."))
}

pub type FeeGuide = Arc<dyn Fn(&str) -> Option<Value> + Send + Sync>;

pub fn fee_guide(deps: &Deps) -> FeeGuide {
    let price = deps.guide_price();
    Arc::new(move |item: &str| price.as_ref().and_then(|p| p(item, 1.0).ok()).map(money))
}

pub fn campaign_with(c: &Obj, numbers: &[Obj], brand: Option<&JsonObject>, guide: &FeeGuide) -> Value {
    let d = &c.data;
    let type_ = brand.and_then(|b| text(b, "type")).unwrap_or("standard");
    let use_case = text(d, "useCase").unwrap_or("");
    let tier = campaign_month_tier(type_, use_case);
    let month_item = campaign_month_item(type_, use_case);
    let theirs: Vec<&Obj> = numbers.iter().filter(|n| text(&n.data, "campaignId") == Some(c.id.as_str())).collect();
    let registrations: Vec<Value> = theirs
        .iter()
        .map(|n| {
            let r = n.data.get("registration").and_then(Value::as_object).filter(|r| text(r, "campaignId") == Some(c.id.as_str()));
            let status = r.and_then(|r| r.get("status")).filter(|s| !s.is_null()).cloned().unwrap_or_else(|| json!("registered"));
            let reason = r.and_then(|r| r.get("reason")).filter(|s| !s.is_null()).cloned().unwrap_or(Value::Null);
            json!({ "numberId": n.id, "status": status, "reason": reason })
        })
        .collect();
    let or_null = |key: &str| d.get(key).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null);
    let or_empty = |key: &str| d.get(key).filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!([]));
    json!({
        "id": c.id,
        "brandId": d.get("brandId"),
        "useCase": d.get("useCase"),
        "description": d.get("description"),
        "samples": d.get("samples"),
        "optIn": d.get("optIn"),
        "optOutReply": d.get("optOutReply"),
        "helpReply": d.get("helpReply"),
        "privacyPolicyUrl": or_null("privacyPolicyUrl"),
        "termsUrl": or_null("termsUrl"),
        "ageGated": d.get("ageGated") == Some(&Value::Bool(true)),
        "directLending": d.get("directLending") == Some(&Value::Bool(true)),
        "optInKeywords": or_empty("optInKeywords"),
        "optInMessage": or_null("optInMessage"),
        "status": campaign_status(d),
        "rejectionReason": d.get("rejectionReason"),
        "rejectedField": d.get("rejectedField"),
        "numberIds": theirs.iter().map(|n| n.id.clone()).collect::<Vec<_>>(),
        "numberRegistrations": registrations,
        "problems": or_empty("problems"),
        "limits": or_empty("limits"),
        "filings": filings_of(d),
        "filesItself": waits(d),
        "addNumbers": adds_numbers(d),
        "maxNumbers": numbers_allowed(type_),
        "fees": { "vettingItem": CAMPAIGN_VETTING_ITEM, "vetting": guide(CAMPAIGN_VETTING_ITEM), "monthItem": month_item, "month": guide(&month_item), "monthTier": tier },
    })
}

pub async fn campaigns_out(db: &Db, where_: &Where, guide: &FeeGuide, campaigns: &[Obj], numbers: Option<&[Obj]>) -> Result<Vec<Value>, Error> {
    let fetched;
    let theirs: &[Obj] = match numbers {
        Some(numbers) => numbers,
        None if campaigns.is_empty() => &[],
        None => {
            fetched = numbers_of(db, where_, None).await?;
            &fetched
        }
    };
    let mut brands: HashMap<String, Option<Obj>> = HashMap::new();
    let mut out = Vec::new();
    for c in campaigns {
        let brand_id = text(&c.data, "brandId").unwrap_or("").to_owned();
        if !brands.contains_key(&brand_id) {
            let found = load(db, where_, "brand", &brand_id, LoadOptions { lock: false, trash: true }).await?;
            brands.insert(brand_id.clone(), found);
        }
        let brand = brands.get(&brand_id).and_then(|b| b.as_ref()).map(|b| &b.data);
        out.push(campaign_with(c, theirs, brand, guide));
    }
    Ok(out)
}

async fn campaign_out(db: &Db, where_: &Where, guide: &FeeGuide, c: &Obj) -> Result<Value, Error> {
    let out = campaigns_out(db, where_, guide, std::slice::from_ref(c), None).await?;
    out.into_iter().next().ok_or_else(|| Error::other("a campaign answers itself"))
}

fn known_use_case(use_case: &str) -> Result<&str, Error> {
    if !CAMPAIGN_USE_CASES.contains(&use_case) {
        return Err(invalid("useCase", format!("There is no use case \"{use_case}\". Choose one a2p-campaigns.use-cases offers.")).into());
    }
    Ok(use_case)
}

fn text_of(given: &Value, base: Option<&JsonObject>, name: &str, country: Option<&str>) -> Result<JsonObject, Error> {
    let mut start: Option<JsonObject> = None;
    if let Some(chosen) = given.get("starter").filter(|s| !s.is_null()) {
        let chosen = chosen.as_str().unwrap_or("");
        let Some(found) = starter(chosen) else {
            return Err(invalid("starter", format!("There is no starter \"{chosen}\". Choose {}.", CAMPAIGN_USE_CASES.join(", "))).into());
        };
        start = Some(with_business(&found, name, country));
    }
    let mut out = JsonObject::new();
    for (key, empty) in [("useCase", json!("")), ("description", json!("")), ("samples", json!([])), ("optIn", json!("")), ("optOutReply", json!("")), ("helpReply", json!(""))] {
        let value = given_or(given, base, key).or_else(|| start.as_ref().and_then(|s| s.get(key)).filter(|v| !v.is_null())).cloned().unwrap_or(empty);
        out.insert(key.into(), value);
    }
    Ok(out)
}

pub async fn renamed(ctx: &Ctx, db: &Db, where_: &Where, brand_id: &str, was: &str, name: &str) -> Result<(), Error> {
    if was.is_empty() || name.is_empty() || was == name {
        return Ok(());
    }
    let corrected = |text: &str| if name.contains(was) { text.split(name).map(|part| part.replace(was, name)).collect::<Vec<_>>().join(name) } else { text.replace(was, name) };
    for listed in list(db, where_, "campaign", false).await? {
        if listed.str("brandId") != Some(brand_id) || !matches!(campaign_status(&listed.data).as_str(), "draft" | "rejected") {
            continue;
        }
        let Some(campaign) = load(db, where_, "campaign", &listed.id, LoadOptions { lock: true, trash: false }).await? else { continue };
        let mut next = campaign.data.clone();
        for key in ["description", "samples", "optIn", "optOutReply", "helpReply"] {
            match next.get_mut(key) {
                Some(Value::String(text)) => *text = corrected(text),
                Some(Value::Array(texts)) => texts.iter_mut().for_each(|t| {
                    if let Value::String(text) = t {
                        *text = corrected(text);
                    }
                }),
                _ => {}
            }
        }
        if next != campaign.data {
            save(ctx, db, &campaign, &next, SaveOptions::default()).await?;
        }
    }
    Ok(())
}

fn waits(d: &JsonObject) -> bool {
    d.get("filesItself") == Some(&Value::Bool(true))
}

fn adds_numbers(d: &JsonObject) -> bool {
    d.get("addNumbers") == Some(&Value::Bool(true))
}

fn brand_takes_campaigns(brand: &Obj) -> Result<(), Error> {
    match brand.str("status") {
        Some(status @ ("suspended" | "deleting" | "deleted")) => Err(invalid("brandId", format!("This business's registration is {status}, so nothing can be added to it.")).into()),
        _ => Ok(()),
    }
}

fn wording_ready(brand: &Obj, fields: &JsonObject) -> Result<(), Error> {
    for field in ["useCase", "description", "samples", "optIn", "optOutReply", "helpReply"] {
        let empty = match fields.get(field) {
            Some(Value::Array(items)) => items.is_empty(),
            Some(Value::String(s)) => s.is_empty(),
            _ => false,
        };
        if empty {
            return Err(invalid(field, format!("A campaign needs {field} before it is submitted; start from a starter or fill it in.")).into());
        }
    }
    let use_case = text(fields, "useCase").unwrap_or("");
    known_use_case(use_case)?;
    if let Some(why) = use_case_refusal(use_case, None, brand.str("type").unwrap_or("")) {
        return Err(invalid("useCase", why).into());
    }
    if let Some(problem) = campaign_problem(fields) {
        return Err(invalid(problem.field, problem.message).into());
    }
    Ok(())
}

async fn ready_to_file(db: &Db, where_: &Where, brand: &Obj, fields: &JsonObject, self_id: Option<&str>) -> Result<(), Error> {
    if brand.str("status") != Some("approved") {
        return Err(invalid("brandId", format!("The brand is {}; it must be approved before a campaign can be submitted.", js_text(brand.data.get("status")))).into());
    }
    wording_ready(brand, fields)?;
    if brand.str("type") == Some("sole-proprietor") {
        let live = list(db, where_, "campaign", false)
            .await?
            .into_iter()
            .find(|c| Some(c.id.as_str()) != self_id && text(&c.data, "brandId") == Some(brand.id.as_str()) && LIVE.contains(&campaign_status(&c.data).as_str()));
        if live.is_some() {
            return Err(invalid("brandId", "A sole proprietor registers one kind of text: delete that one to register another.").into());
        }
    }
    Ok(())
}

struct Replacing {
    reference: String,
    in_place_only: bool,
}

fn filing_of(brand: &Obj, fields: &JsonObject, replaces: Option<&Replacing>) -> JsonObject {
    let mut out = JsonObject::new();
    out.insert("brandId".into(), json!(brand.id));
    out.insert("brandRef".into(), brand.data.get("ref").cloned().unwrap_or(Value::Null));
    out.insert("carrierGroup".into(), brand.data.get("carrierGroup").cloned().unwrap_or(Value::Null));
    out.insert("brandType".into(), brand.data.get("type").cloned().unwrap_or(Value::Null));
    for (key, value) in fields {
        out.insert(key.clone(), value.clone());
    }
    if let Some(replaces) = replaces {
        out.insert("replaces".into(), json!(replaces.reference));
        if replaces.in_place_only {
            out.insert("inPlaceOnly".into(), json!(true));
        }
    }
    out
}

fn filed(data: &JsonObject, answer: &ReviewAnswer, hold: Option<&str>, refused_for: Option<&str>) -> JsonObject {
    let refused = answer.status == ReviewStatus::Rejected && refused_for.is_some();
    let mut out = data.clone();
    out.extend(review_of(answer));
    if refused && let Some(reference) = refused_for {
        out.insert("ref".into(), json!(reference));
    }
    out.extend(stored_status(answer_status(answer)));
    out.insert("problems".into(), json!([]));
    out.insert("limits".into(), json!([]));
    let n = filings_of(data) + 1;
    out.insert("filings".into(), json!(n));
    out.shift_remove("filesItself");
    out.insert("vettingHold".into(), match hold {
        None => Value::Null,
        Some(id) => json!({ "reservationId": id, "filing": n }),
    });
    out
}

fn vetting_hold_of(held: Option<&str>, answer: &ReviewAnswer, anew: bool) -> Option<String> {
    if anew && answer.status == ReviewStatus::Pending { held.map(str::to_owned) } else { None }
}

fn charge_vetting(ctx: &Ctx, key: &str, held: Option<&str>, answer: &ReviewAnswer, anew: bool) -> Result<(), Error> {
    let mut usage = JsonObject::new();
    usage.insert("item".into(), json!(CAMPAIGN_VETTING_ITEM));
    usage.insert("quantity".into(), json!(if anew && answer.status == ReviewStatus::Approved { 1 } else { 0 }));
    if let Some(id) = held {
        usage.insert("reservationId".into(), json!(id));
    }
    charge(ctx, key, usage, None)
}

fn use_case_out() -> Schema {
    let mut names: Vec<&str> = CAMPAIGN_USE_CASES.to_vec();
    names.extend(UNOFFERED_USE_CASES);
    z::object([
        ("useCase", z::enumeration(&names)),
        ("kind", z::enumeration(&["standard", "special"])),
        ("offered", z::boolean().describe("Whether this brand may register it.")),
        ("why", z::string().nullable().describe("Why it is not offered, in plain words; null when it is.")),
        (
            "review",
            z::enumeration(&["post-approval", "non-profit"]).nullable().describe(
                "What the carriers ask beyond vetting: their review after vetting before its numbers text (post-approval), or a brand they know as a 501(c)(3) charity (non-profit).",
            ),
        ),
        ("starter", z::boolean().describe("Whether ready-made wording fills it in (a2p-campaigns.create starter).")),
        (
            "wording",
            z::object([
                ("description", z::string().nullable()),
                ("samples", z::array(z::string())),
                ("optIn", z::string().nullable().describe("Always null: how people agree is for the business to say, from optInWays or in its own words.")),
                ("optOutReply", z::string()),
                ("helpReply", z::string()),
            ])
            .nullable()
            .describe("The wording a campaign of it starts from, naming the brand; null for one never filed here."),
        ),
        ("monthTier", schemas::month_tier().nullable().describe("Its month's price tier; null for one never filed here.")),
        ("monthItem", z::string().nullable().describe("The Wallet item its month is charged as; null for one never filed here.")),
        (
            "monthlyFee",
            schemas::money().nullable().describe("About what its month costs, the carrier's current fee as our price book holds it; settled at what the carrier billed."),
        ),
        (
            "maxNumbers",
            z::number().int().positive().nullable().describe("How many numbers a campaign of it takes: null, as many as the carrier lets it hold."),
        ),
    ])
}

const MONTH_TIERS: [&str; 6] = ["standard", "low-volume", "sole-proprietor", "charity", "emergency", "agents-franchises"];

fn vetting_estimate() -> i64 {
    let guide = guide_with(None);
    guided_at(guide.as_ref(), CAMPAIGN_VETTING_ITEM, 1.0).unwrap_or(PRICE_CAMPAIGN)
}

async fn shown(ctx: &Ctx, deps: &Deps) -> FeeGuide {
    let guide = fee_guide(deps);
    let mut items: Vec<String> = vec![CAMPAIGN_VETTING_ITEM.to_owned()];
    items.extend(MONTH_TIERS.iter().map(|tier| format!("a2p.campaign.month.{tier}")));
    let asks: Vec<(String, f64)> = items.iter().map(|item| (item.clone(), 1.0)).collect();
    let ours: Vec<Option<Value>> = items.iter().map(|item| guide(item)).collect();
    let fees = shown_to(deps, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), &asks, ours).await;
    Arc::new(move |item: &str| items.iter().position(|i| i == item).and_then(|i| fees.get(i).cloned().flatten()))
}

async fn file(ctx: &Ctx, deps: &Deps, brand: &Obj, fields: &JsonObject, replaces: Option<Replacing>) -> Result<ReviewAnswer, Error> {
    let id = ask_id(ctx);
    let use_case = known_use_case(text(fields, "useCase").unwrap_or(""))?.to_owned();
    let carrier = deps.carrier.clone();
    let brand = brand.clone();
    let fields = fields.clone();
    let asked = from_carrier_account(
        ctx,
        deps,
        move |account| async move {
            let reference = brand.str("ref").map(str::to_owned);
            let type_ = brand.str("type").unwrap_or("").to_owned();
            let listed = match &reference {
                Some(reference) if type_ != "sole-proprietor" && carrier.offers("useCases") => match carrier.use_cases(reference, &OnAccount { account: account.clone() }).await {
                    Some(listed) => listed?,
                    None => None,
                },
                _ => None,
            };
            let names: Option<Vec<String>> = listed.map(|l| l.into_iter().map(|u| u.use_case).collect());
            if let Some(why) = use_case_refusal(&use_case, names.as_deref(), &type_) {
                return Ok(json!({ "ok": false, "why": why }));
            }
            let subject = fields.get("useCase").and_then(Value::as_str).unwrap_or("").to_owned();
            let answer = carrier
                .submit(ReviewKind::A2pCampaign, &subject, &filing_of(&brand, &fields, replaces.as_ref()), Some(&SubmitOptions { account: Some(account), id: Some(id) }))
                .await?;
            Ok(json!({ "ok": true, "answer": encoded(&answer)? }))
        },
        None,
    )
    .await?;
    if asked.get("ok") != Some(&Value::Bool(true)) {
        return Err(invalid("useCase", asked.get("why").and_then(Value::as_str).unwrap_or("")).into());
    }
    decoded(asked.get("answer").cloned().unwrap_or(Value::Null))
}

async fn a2p_campaigns_use_cases(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let brand = match input.get("brandId").and_then(Value::as_str) {
        None => None,
        Some(id) => Some(load(db, &where_, "brand", id, LoadOptions::default()).await?.ok_or_else(not_found)?),
    };
    let fees = shown(&ctx, &deps).await;
    let type_ = brand.as_ref().and_then(|b| b.str("type")).or_else(|| input.get("type").and_then(Value::as_str)).unwrap_or("low-volume").to_owned();
    let sole = type_ == "sole-proprietor";
    let asks = deps.carrier.offers("useCases");
    let reference = brand.as_ref().and_then(|b| b.str("ref")).map(str::to_owned);
    let account = carrier_account_of(db, &where_, &deps).await?;
    let listed = match (&reference, &account) {
        (Some(reference), Some(account)) if !sole && asks && brand.as_ref().and_then(|b| b.str("status")) == Some("approved") => {
            let carrier = deps.carrier.clone();
            let reference = reference.clone();
            let account = account.clone();
            let found: Option<Value> = outside_carrier(&ctx, move || async move {
                match carrier.use_cases(&reference, &OnAccount { account }).await {
                    Some(listed) => Ok(Some(encoded(&listed?)?)),
                    None => Ok(None),
                }
            })
            .await?;
            match found {
                Some(found) => decoded::<Option<Vec<madops_base::seams::declared::phone::UseCase>>>(found)?,
                None => None,
            }
        }
        _ => None,
    };
    let names: Option<Vec<String>> = listed.as_ref().map(|l| l.iter().map(|u| u.use_case.clone()).collect());
    let legal_name = brand.as_ref().map_or(BUSINESS_NAME, |b| b.str("legalName").unwrap_or("")).to_owned();
    let country = place_country(db, &place_of(&ctx.tenant)?).await?;
    let mut out: Vec<Value> = Vec::new();
    for use_case in CAMPAIGN_USE_CASES {
        let Some(rule) = use_case_rule(use_case) else { continue };
        let why = use_case_refusal(use_case, names.as_deref(), &type_);
        let tier = campaign_month_tier(&type_, use_case);
        let theirs = listed.as_ref().and_then(|l| l.iter().find(|l| l.use_case == use_case));
        let review = if rule.review == Some("non-profit") {
            rule.review
        } else {
            match theirs {
                None => rule.review,
                Some(theirs) if theirs.post_approval => Some("post-approval"),
                Some(_) => None,
            }
        };
        let month_item = campaign_month_item(&type_, use_case);
        out.push(json!({
            "useCase": use_case,
            "kind": rule.kind,
            "offered": why.is_none(),
            "why": why,
            "review": review,
            "starter": starter(use_case).is_some(),
            "wording": starting_wording(use_case, &legal_name, country.as_deref()),
            "monthTier": tier,
            "monthItem": month_item,
            "monthlyFee": fees(&month_item),
            "maxNumbers": numbers_allowed(&type_),
        }));
    }
    for (use_case, why) in UNOFFERED {
        out.push(json!({ "useCase": use_case, "kind": "special", "offered": false, "why": why, "review": null, "starter": false, "wording": null, "monthTier": null, "monthItem": null, "monthlyFee": null, "maxNumbers": null }));
    }
    let ways: Vec<Value> = OPT_IN_WAYS.iter().map(|(way, text)| json!({ "way": way, "text": text })).collect();
    Ok(json!({ "brandId": brand.map(|b| b.id), "optInWays": ways, "soleProprietor": sole, "fromCarrier": listed.is_some(), "vettingItem": CAMPAIGN_VETTING_ITEM, "vettingFee": fees(CAMPAIGN_VETTING_ITEM), "useCases": out }))
}

async fn a2p_campaigns_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let brand_id = input.get("brandId").and_then(Value::as_str).unwrap_or("");
    let Some(brand) = load(db, &where_, "brand", brand_id, LoadOptions::default()).await? else { return Err(not_found().into()) };
    brand_takes_campaigns(&brand)?;
    let country = place_country(db, &place_of(&ctx.tenant)?).await?;
    let mut fields = text_of(&input, None, brand.str("legalName").unwrap_or(""), country.as_deref())?;
    fields.extend(policies_of(&input, None));
    let mut draft = JsonObject::new();
    draft.insert("brandId".into(), json!(brand.id));
    draft.extend(fields.clone());
    draft.insert("status".into(), json!("draft"));
    draft.insert("ref".into(), Value::Null);
    draft.insert("rejectionReason".into(), Value::Null);
    draft.insert("rejectedField".into(), Value::Null);
    draft.insert("filings".into(), json!(0));
    if input.get("addNumbers") == Some(&Value::Bool(true)) {
        draft.insert("addNumbers".into(), json!(true));
    }
    let submit = input.get("submit") != Some(&Value::Bool(false));
    let waiting = submit && brand.str("status") != Some("approved");
    if waiting {
        wording_ready(&brand, &fields)?;
        draft.insert("filesItself".into(), json!(true));
    }
    if !submit || waiting {
        let made = insert(&ctx, db, &where_, "campaign", &draft, InsertOptions::default()).await?;
        release_held(&ctx, &format!("a2p-campaign:{}:waits", made.id))?;
        return campaign_out(db, &where_, &shown(&ctx, &deps).await, &made).await;
    }
    ready_to_file(db, &where_, &brand, &fields, None).await?;
    let answer = file(&ctx, &deps, &brand, &fields, None).await?;
    let after = here(&ctx)?.db;
    let held = held_reservation(&ctx).map(|h| h.id);
    let hold = vetting_hold_of(held.as_deref(), &answer, true);
    let made = insert(&ctx, after, &where_, "campaign", &filed(&draft, &answer, hold.as_deref(), None), InsertOptions::default()).await?;
    if hold.is_none() {
        charge_vetting(&ctx, &filing_key(&made.id, 1), held.as_deref(), &answer, true)?;
    }
    event(&ctx, "phone.campaign.registered", json!({ "campaignId": made.id }), Some(&made.id));
    campaign_out(after, &where_, &shown(&ctx, &deps).await, &made).await
}

async fn a2p_campaigns_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let Some(campaign) = load(db, &where_, "campaign", id, LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    let brand_id = campaign.str("brandId").unwrap_or("").to_owned();
    let brand = load(db, &where_, "brand", &brand_id, LoadOptions { lock: false, trash: true }).await?;
    let country = place_country(db, &place_of(&ctx.tenant)?).await?;
    let mut fields = text_of(&input, Some(&campaign.data), brand.as_ref().and_then(|b| b.str("legalName")).unwrap_or(""), country.as_deref())?;
    fields.extend(policies_of(&input, Some(&campaign.data)));
    let mut next = without_policies(&campaign.data);
    next.extend(fields.clone());
    if let Some(adds) = input.get("addNumbers").and_then(Value::as_bool) {
        next.insert("addNumbers".into(), json!(adds));
    }
    let status = campaign_status(&campaign.data);
    let submit = input.get("submit") != Some(&Value::Bool(false));
    let waiting = submit && status == "draft" && brand.as_ref().is_some_and(|b| b.deleted_at.is_none() && b.str("status") != Some("approved"));
    if status == "draft" {
        next.shift_remove("filesItself");
        next.insert("rejectionReason".into(), Value::Null);
    }
    if waiting {
        if let Some(brand) = &brand {
            brand_takes_campaigns(brand)?;
            wording_ready(brand, &fields)?;
        }
        next.insert("filesItself".into(), json!(true));
    }
    let changed = !same_value(&Value::Object(next.clone()), &Value::Object(campaign.data.clone()));
    if !changed && (status == "pending" || status == "approved" || ((status == "draft" || status == "rejected") && (!submit || waiting))) {
        ctx.activity.keep();
        return campaign_out(db, &where_, &shown(&ctx, &deps).await, &campaign).await;
    }
    if status != "draft" && status != "rejected" {
        let shown_status = if status == "pending" { "under review" } else { status.as_str() };
        let wait = if status == "pending" { " once the carriers decide" } else { "" };
        return Err(invalid("id", format!("This campaign is {shown_status}, so it is not changed here. Delete it and register a new one{wait}.")).into());
    }
    if !submit || waiting {
        let saved = save(&ctx, db, &campaign, &next, SaveOptions::default()).await?;
        return campaign_out(db, &where_, &shown(&ctx, &deps).await, &saved).await;
    }
    let Some(brand) = brand.filter(|b| b.deleted_at.is_none()) else { return Err(not_found().into()) };
    ready_to_file(db, &where_, &brand, &fields, Some(&campaign.id)).await?;
    let failed = if status == "rejected" { campaign.str("ref").map(str::to_owned) } else { None };
    let reserved = ctx.services.reserve(vetting()).await?;
    let short = match &reserved {
        Some(HeldReservation::Refused { reason, message, .. }) => Some((reason.clone(), message.clone())),
        _ => None,
    };
    let held = match &reserved {
        Some(HeldReservation::Reserved { id, .. }) => Some(id.clone()),
        _ => None,
    };
    if let Some((reason, message)) = &short
        && failed.is_none()
    {
        return Err(ToolError::wallet_refused(reason, format!("The Wallet cannot cover the carriers' check of what you text about. {message}")).into());
    }
    let replacing = failed.as_ref().map(|reference| Replacing { reference: reference.clone(), in_place_only: short.is_some() });
    let answer = file(&ctx, &deps, &brand, &fields, replacing).await?;
    if let Some((reason, message)) = &short
        && answer.in_place != Some(true)
    {
        return Err(ToolError::wallet_refused(
            reason,
            format!("The carriers take this correction as a new registration and check it again, and the Wallet cannot cover that. {message}"),
        )
        .into());
    }
    let after = here(&ctx)?.db;
    let Some(now) = load(after, &where_, "campaign", &campaign.id, LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    let anew = match &failed {
        None => true,
        Some(failed) => answer.in_place != Some(true) && &answer.reference != failed,
    };
    let hold = vetting_hold_of(held.as_deref(), &answer, anew);
    let mut refiled = without_policies(&now.data);
    refiled.extend(fields);
    if let Some(adds) = next.get("addNumbers") {
        refiled.insert("addNumbers".into(), adds.clone());
    }
    let saved = save(&ctx, after, &now, &filed(&refiled, &answer, hold.as_deref(), failed.as_deref()), SaveOptions::default()).await?;
    let n = filings_of(&saved.data);
    if hold.is_none() {
        charge_vetting(&ctx, &filing_key(&saved.id, n), held.as_deref(), &answer, anew)?;
    }
    event(&ctx, if n <= 1 { "phone.campaign.registered" } else { "phone.campaign.resubmitted" }, json!({ "campaignId": saved.id, "filing": n, "attentionResolved": format!("a2p-campaign-not-filed:campaign:{}", saved.id) }), Some(&saved.id));
    campaign_out(after, &where_, &shown(&ctx, &deps).await, &saved).await
}

async fn a2p_campaigns_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let Some(campaign) = load(db, &where_, "campaign", id, LoadOptions::default()).await? else { return Err(not_found().into()) };
    if campaign_status(&campaign.data) == "suspended" {
        return Err(invalid("id", "The carriers do not let this be deleted while it is suspended. They end it themselves after 30 days unless they lift the suspension.").into());
    }
    withdraw_campaign(&ctx, &deps, db, &where_, &campaign).await?;
    let after = here(&ctx)?.db;
    let Some(now) = load(after, &where_, "campaign", &campaign.id, LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    let number_ids = delete_campaign(&ctx, &deps, after, &where_, &now).await?;
    Ok(json!({ "id": now.id, "numberIds": number_ids }))
}

async fn a2p_campaigns_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let Some(campaign) = load(db, &where_, "campaign", id, LoadOptions::default()).await? else { return Err(not_found().into()) };
    campaign_out(db, &where_, &shown(&ctx, &deps).await, &campaign).await
}

async fn a2p_campaigns_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let matching = input.get("brandId").and_then(Value::as_str).map(|brand_id| Matching { field: "brandId".into(), value: brand_id.into() });
    let page = newest_page(db, &where_, "campaign", &input, matching.as_ref()).await?;
    let campaigns = campaigns_out(db, &where_, &shown(&ctx, &deps).await, &page.items, None).await?;
    Ok(json!({ "campaigns": campaigns, "cursor": page.cursor }))
}

const BRAND_READY: &str = "phone.campaign.brand-ready";
const NUMBER_DUE: &str = "phone.number.campaign-due";
const NUMBER_BOUGHT: &str = "phone.number.bought";
const FILE: &str = "a2p-campaigns.update";
const LINK: &str = "phone-numbers.link-campaign";

fn joins_campaigns(n: &Obj) -> bool {
    n.str("campaignId").is_none() && n.str("status") == Some("active") && n.str("source") != Some("own-provider") && n.str("type") != Some("toll-free") && n.str("number").is_some_and(|v| v.starts_with("+1")) && has_ability(&n.data, "sms")
}

async fn a2p_campaigns_carry_on(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let nothing = |reason: &str| Ok(kept(&ctx, json!({ "done": [], "reason": reason })));
    let Some(id) = input.get("recordId").and_then(Value::as_str) else { return nothing("The event names no record.") };
    let said = |refused: ToolError| json!({ "done": [], "reason": refused.message });
    let campaigns = list(db, &where_, "campaign", false).await?;
    if matches!(input.get("type").and_then(Value::as_str), Some(NUMBER_DUE | NUMBER_BOUGHT)) {
        let Some(number) = load(db, &where_, NUMBER, id, LoadOptions::default()).await?.filter(joins_campaigns) else { return nothing("The number is in a campaign already, or takes none.") };
        let Some(campaign) = campaigns.iter().rev().find(|c| adds_numbers(&c.data) && campaign_status(&c.data) == "approved") else { return nothing("No approved campaign takes it.") };
        return match ctx.tools().call(LINK, json!({ "id": number.id, "campaignId": campaign.id })).await?.into_result() {
            Ok(_) => Ok(json!({ "done": [number.id], "reason": null })),
            Err(refused) => Ok(kept(&ctx, said(refused))),
        };
    }
    if load(db, &where_, "brand", id, LoadOptions::default()).await?.is_some_and(|b| b.str("status") == Some("approved")) {
        let ready: Vec<&str> = campaigns.iter().filter(|c| c.str("brandId") == Some(id) && waits(&c.data)).map(|c| c.id.as_str()).collect();
        for campaign in &ready {
            event(&ctx, BRAND_READY, json!({ "campaignId": campaign }), Some(campaign));
        }
        return if ready.is_empty() { nothing("No campaign waits for this brand.") } else { Ok(json!({ "done": ready, "reason": null })) };
    }
    let Some(campaign) = campaigns.iter().find(|c| c.id == id) else { return nothing("Nothing waits for it.") };
    if waits(&campaign.data) {
        let CallResult::Err(refused) = ctx.tools().call(FILE, json!({ "id": campaign.id, "submit": true })).await? else { return Ok(json!({ "done": [campaign.id], "reason": null })) };
        if matches!(refused.code, ErrorCode::Internal | ErrorCode::OperationInProgress | ErrorCode::OperationConflict) {
            return Err(refused.into());
        }
        let Some(now) = load(db, &where_, "campaign", id, LoadOptions { lock: true, trash: false }).await? else { return nothing("The campaign is gone.") };
        let mut next = now.data.clone();
        next.shift_remove("filesItself");
        next.insert("rejectionReason".into(), json!(refused.message));
        save(&ctx, db, &now, &next, SaveOptions::default()).await?;
        event(
            &ctx,
            "phone.campaign.not-filed",
            json!({
                "campaignId": id,
                "attention": attention(
                    format!("a2p-campaign-not-filed:campaign:{id}"),
                    "a2p-campaign-not-filed",
                    "Your US texting registration needs you",
                    refused.message.clone(),
                    id,
                    "Finish the registration",
                    fix_page(where_.sub_account_id.as_deref(), "settings/phone-registration"),
                ),
            }),
            Some(id),
        );
        return Ok(said(refused));
    }
    if !adds_numbers(&campaign.data) || campaign_status(&campaign.data) != "approved" {
        return nothing("The campaign adds no numbers by itself now.");
    }
    let brand = load(db, &where_, "brand", campaign.str("brandId").unwrap_or(""), LoadOptions { lock: false, trash: true }).await?;
    let mut numbers = numbers_of(db, &where_, None).await?;
    numbers.sort_by_key(|n| n.data.get("default") != Some(&Value::Bool(true)));
    let held = numbers.iter().filter(|n| n.str("campaignId") == Some(id)).count();
    let most = numbers_allowed(brand.as_ref().and_then(|b| b.str("type")).unwrap_or("standard")).map_or(usize::MAX, |most| most as usize);
    let due: Vec<&str> = numbers.iter().filter(|n| joins_campaigns(n)).take(most.saturating_sub(held)).map(|n| n.id.as_str()).collect();
    for number in &due {
        event(&ctx, NUMBER_DUE, json!({ "numberId": number, "campaignId": id }), Some(number));
    }
    if due.is_empty() { nothing("Every number is in a campaign already.") } else { Ok(json!({ "done": due, "reason": null })) }
}

fn a2p_campaigns_carry_on_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-campaigns.carry-on",
        title: "Carry a texting registration on",
        description: "The platform's own job: once the carriers approve a brand, files the campaigns that waited for it; once they approve a campaign that adds numbers, adds the Sub-account's US texting numbers that are in none, and those bought later. A campaign that cannot be filed stays a draft with the reason, and Needs attention says so.",
        input: event_job_input(),
        output: z::object([("done", z::array(schemas::id())), ("reason", z::string().nullable())]),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects"],
        action_class: ActionClass::Irreversible,
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::System],
        on_events: vec!["phone.review.approved", "phone.brand.confirmed", "phone.campaign.registered", "phone.campaign.resubmitted", BRAND_READY, NUMBER_DUE, NUMBER_BOUGHT],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec![FILE, LINK],
        examples: vec![json!({ "eventId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "type": BRAND_READY, "recordKind": "campaign", "recordId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(a2p_campaigns_carry_on),
        ..Tool::default()
    })
}

pub async fn withdraw_campaign(ctx: &Ctx, deps: &Deps, db: &Db, where_: &Where, campaign: &Obj) -> Result<(), Error> {
    let reference = campaign.str("ref").map(str::to_owned);
    let account = carrier_account_of(db, where_, deps).await?;
    if let (Some(reference), Some(account)) = (reference, account)
        && deps.carrier.offers("withdraw")
        && FILED.contains(&campaign_status(&campaign.data).as_str())
    {
        let carrier = deps.carrier.clone();
        let done: Value = outside_carrier(ctx, move || async move {
            match carrier.withdraw(ReviewKind::A2pCampaign, &reference, &OnAccount { account }).await {
                Some(done) => encoded(&done?),
                None => Ok(Value::Null),
            }
        })
        .await?;
        if done.get("ok") != Some(&Value::Bool(true)) {
            let reason = done.get("reason").and_then(Value::as_str).unwrap_or("");
            return Err(invalid("id", format!("The carrier did not delete the campaign: {reason}")).into());
        }
    }
    Ok(())
}

pub async fn delete_campaign(ctx: &Ctx, deps: &Deps, db: &Db, where_: &Where, campaign: &Obj) -> Result<Vec<String>, Error> {
    if let Some(Value::Object(hold)) = campaign.data.get("vettingHold") {
        let mut usage = JsonObject::new();
        usage.insert("item".into(), json!("a2p.campaign"));
        usage.insert("quantity".into(), json!(0));
        usage.insert("reservationId".into(), hold.get("reservationId").cloned().unwrap_or(Value::Null));
        charge(ctx, &filing_key(&campaign.id, hold.get("filing").and_then(Value::as_i64).unwrap_or(0)), usage, None)?;
    }
    let left = unlink_numbers(ctx, db, where_, &campaign.id).await?;
    save(ctx, db, campaign, &campaign.data, SaveOptions { deleted_at: Some(Some(iso_ms(deps.now()))), ..SaveOptions::default() }).await?;
    event(ctx, "phone.campaign.deleted", json!({ "campaignId": campaign.id, "numberIds": left }), Some(&campaign.id));
    Ok(left)
}

pub async fn unlink_numbers(ctx: &Ctx, db: &Db, where_: &Where, campaign_id: &str) -> Result<Vec<String>, Error> {
    let mut left = Vec::new();
    for number in numbers_of(db, where_, None).await? {
        if number.str("campaignId") != Some(campaign_id) {
            continue;
        }
        let Some(locked) = load(db, where_, NUMBER, &number.id, LoadOptions { lock: true, trash: false }).await? else { continue };
        if locked.str("campaignId") != Some(campaign_id) {
            continue;
        }
        let mut next = locked.data.clone();
        next.insert("campaignId".into(), Value::Null);
        save(ctx, db, &locked, &next, SaveOptions::default()).await?;
        left.push(number.id.clone());
    }
    Ok(left)
}

fn spend_estimate(description: &'static str) -> Arc<dyn Fn(&Value, Option<&madops_base::tool::GuidePrice>) -> CostEstimate + Send + Sync> {
    Arc::new(move |_input: &Value, _guide| CostEstimate { amount_micros: vetting_estimate(), currency: "USD".into(), description: description.into() })
}

fn a2p_campaigns_use_cases_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-campaigns.use-cases",
        title: "What a brand may register",
        description: "The A2P use cases a brand may register campaigns for, each with whether it is offered (and why not), what the carriers ask beyond vetting (special use cases), whether ready-made wording fills it in, about what its month costs and how many numbers it takes; and about what the carriers' vetting costs, once a campaign (fees as our price book holds them now, settled at what the carrier billed). The carrier's own list for the brand decides what is offered; where it cannot be read, every use case is, and the carrier decides as it files. A sole proprietor's campaign is filed as the carriers' one sole proprietor kind, for one number, whichever wording it starts from.",
        input: z::object([
            ("brandId", schemas::id().optional()),
            ("type", schemas::brand_type().optional().describe("The type a brand not registered yet will have, in place of brandId: its wording then names the business as {business_name}.")),
        ]),
        output: z::object([
            ("brandId", schemas::id().nullable()),
            (
                "optInWays",
                z::array(z::object([("way", z::enumeration(&OPT_IN_WAYS.map(|(way, _)| way))), ("text", z::string())]))
                    .describe("Ways people agree to texts, each as the carriers want it described. File only those that are true of the business."),
            ),
            ("soleProprietor", z::boolean().describe("Filed as the carriers' sole proprietor kind, whatever the use case.")),
            ("fromCarrier", z::boolean().describe("Whether the carrier's own list for this brand decided what is offered.")),
            ("vettingItem", z::string().describe("The Wallet item the carriers' vetting is charged as.")),
            ("vettingFee", schemas::money().nullable().describe("About what the carriers' vetting costs, as our price book holds it now; settled at what the carrier billed.")),
            ("useCases", z::array(use_case_out())),
        ]),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "phone", action: RoleAction::View },
        examples: vec![json!({"brandId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        handler: handler(a2p_campaigns_use_cases),
        ..Tool::default()
    })
}

fn a2p_campaigns_create_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-campaigns.create",
        title: "Register an A2P campaign",
        description: "Registers an A2P campaign for a brand: the use case (one a2p-campaigns.use-cases offers the brand), a description, sample messages, how people opt in, the opt-out and help replies, and links to public pages of the business's privacy policy and terms, which every campaign filed needs (a draft may wait for them). A starter of the use case's own name fills in the wording for review; how people opt in is never guessed for most of them. While its brand is still with the carriers it is kept as a draft and files itself once the brand is approved (filesItself). The carriers vet it for the vetting fee; once approved, it costs its monthly fee until it is deleted. With addNumbers the Sub-account's US texting numbers that are in no campaign join it by themselves once it is approved; otherwise add them with phone-numbers.link-campaign.",
        input: z::object(
            [
                ("brandId", schemas::id()),
                ("starter", z::string().optional()),
                ("useCase", schemas::campaign_use_case().optional().describe("What the campaign texts about; a starter of the same name fills in the rest.")),
                ("description", z::string().optional()),
                ("samples", z::array(z::string()).optional()),
                ("optIn", z::string().optional()),
                ("optOutReply", z::string().optional()),
                ("helpReply", z::string().optional()),
            ]
            .into_iter()
            .chain(policy_input())
            .chain([add_numbers_input(), ("submit", z::boolean().default(true))]),
        ),
        output: schemas::campaign(),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects"],
        action_class: ActionClass::Compensatable,
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        spends: Some(Spends {
            estimate: spend_estimate("The carriers' vetting of the campaign, about their current fee"),
            reserve: Some(Arc::new(|input: &Value| input.get("submit").and_then(Value::as_bool).unwrap_or(false).then(vetting))),
            when_refused: None,
            named: None,
        }),
        examples: vec![json!({"brandId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "starter": "appointment-reminders", "privacyPolicyUrl": "https://example.com/privacy", "termsUrl": "https://example.com/terms"}), json!({"brandId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "starter": "customer-care", "submit": false})],
        handler: handler(a2p_campaigns_create),
        ..Tool::default()
    })
}

fn a2p_campaigns_update_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-campaigns.update",
        title: "Correct an A2P campaign",
        description: "Changes a draft or failed campaign's use case, wording, replies, policy links or answers (each given replaces its own) and files it with the carriers again unless submit is false, as a2p-campaigns.create checks it. A failed campaign is filed again in place of the one the carriers failed and vetted again: corrected in place, the carriers charge no new vetting fee and the Wallet needs nothing for it; where the carrier registers a new campaign in its place instead (a changed use case, reply or opt-in keyword, or a carrier that corrects none in place), the vetting fee is charged again, and the Wallet must cover it first. A campaign under review, approved, suspended or expired is not changed here: delete it and register a new one.",
        input: z::object(
            [
                ("id", schemas::id()),
                ("useCase", schemas::campaign_use_case().optional()),
                ("description", z::string().optional()),
                ("samples", z::array(z::string()).optional()),
                ("optIn", z::string().optional()),
                ("optOutReply", z::string().optional()),
                ("helpReply", z::string().optional()),
            ]
            .into_iter()
            .chain(policy_input())
            .chain([add_numbers_input(), ("submit", z::boolean().default(true))]),
        ),
        output: schemas::campaign(),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects"],
        action_class: ActionClass::Compensatable,
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        spends: Some(Spends {
            estimate: spend_estimate("The carriers' vetting, about their current fee, if the campaign is registered anew"),
            reserve: None,
            when_refused: None,
            named: None,
        }),
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "optIn": "Customers tick an unticked box on our booking form agreeing to appointment texts from us.", "privacyPolicyUrl": "https://example.com/privacy", "termsUrl": "https://example.com/terms"}), json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "description": "Reminders of the appointments customers booked with us.", "submit": false})],
        handler: handler(a2p_campaigns_update),
        ..Tool::default()
    })
}

fn a2p_campaigns_delete_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-campaigns.delete",
        title: "Delete an A2P campaign",
        description: "Deletes a campaign, at the carriers too once it was filed: its monthly fee stops, and its numbers leave it, so their texts to US numbers stop until they join another approved campaign. It cannot be undone: a campaign registered again is vetted and charged again, and no fee already paid is refunded. The carriers do not let a suspended campaign be deleted: they end it themselves after 30 days unless the suspension is lifted.",
        input: z::object([("id", schemas::id())]),
        output: z::object([("id", schemas::id()), ("numberIds", z::array(schemas::id()).describe("The numbers that left it."))]),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects"],
        action_class: ActionClass::Irreversible,
        takes_away: TakesAway::Yes,
        undo: UndoRule::none("A campaign deleted at the carriers cannot be brought back: register a new one, which is vetted and charged again."),
        permission: Permission { module: "phone", action: RoleAction::ManageSettings },
        sensitive: Some(Sensitivity::always(SensitiveKind::Permanent)),
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        handler: handler(a2p_campaigns_delete),
        ..Tool::default()
    })
}

fn a2p_campaigns_get_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-campaigns.get",
        title: "Read an A2P campaign",
        description: "A campaign's status, its numbers, its fees and how many numbers it takes; when the carriers failed it, their reason in plain words with the field to fix and each problem they found; once approved, the carriers' limits on its texts (so many a second, a minute or a day).",
        input: z::object([("id", schemas::id())]),
        output: schemas::campaign(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "phone", action: RoleAction::View },
        examples: vec![json!({"id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"})],
        handler: handler(a2p_campaigns_get),
        ..Tool::default()
    })
}

fn a2p_campaigns_list_tool() -> Tool {
    phone_tool(Tool {
        name: "a2p-campaigns.list",
        title: "List A2P campaigns",
        description: "The Sub-account's A2P campaigns, newest first, or one brand's, each as a2p-campaigns.get answers it. At most 200 a page.",
        input: z::object([("brandId", schemas::id().optional())].into_iter().chain(schemas::list_page())),
        output: z::object([("campaigns", z::array(schemas::campaign())), ("cursor", z::string().nullable())]),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "phone", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(a2p_campaigns_list),
        ..Tool::default()
    })
}

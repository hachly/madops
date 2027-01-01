// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{CallResult, Ctx};
use madops_base::error::Error;
use madops_base::json::{iso_ms, js_number};
use madops_base::record::access::may_do;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, db_of, forbidden, invalid, place_of, record_tool};
use madops_base::tool::{ActionClass, CopyRule, CostEstimate, Permission, RoleAction, Spends, Tool, UndoRule, estimate_at, handler};
use madops_base::z::{self, value_string};
use serde_json::{Map, Value, json};

use crate::marketing::ads::asked_change::asked_change;
use crate::marketing::ads::common::{ad_account_here, ad_networks_of};
use crate::marketing::common::{approval_state, instant};
use crate::objects::{id_of, js_collapse, js_slice, js_trim, utf16_len};

const DRAFT: &str = "ai.text.draft";
const PICTURE: &str = "ai.media.generate";
const CREATE: &str = "ads.create";

fn guide() -> CostEstimate {
    CostEstimate { amount_micros: 100_000, currency: "USD".into(), description: "One AI draft of the words and one AI picture, a few cents each".into() }
}

async fn called(ctx: &Ctx, tool: &str, input: Value) -> Result<Value, Error> {
    match ctx.tools().call(tool, input).await? {
        CallResult::Ok { data, .. } => Ok(if data.is_null() { json!({}) } else { data }),
        CallResult::Err(error) => Err(error.into()),
    }
}

fn words_of(value: &Value) -> String {
    js_trim(&js_collapse(value.as_str().unwrap_or("")))
}

fn overruns(written: &Value, placements: &[String], limits: [(&str, usize); 2]) -> Vec<String> {
    let mut out = Vec::new();
    for placement in placements {
        for (part, most) in limits {
            let words = words_of(&written["creatives"][placement.as_str()][part]);
            match utf16_len(&words) {
                0 => out.push(format!("the {placement} {part} is empty")),
                length if length > most => out.push(format!("the {placement} {part} is {length} characters, over the {most} there is room for")),
                _ => {}
            }
        }
    }
    out
}

fn texts(list: &Value) -> Vec<String> {
    list.as_array().map(|a| a.iter().map(value_string).collect()).unwrap_or_default()
}

fn draft_spends() -> Spends {
    Spends {
        estimate: Arc::new(|input: &Value, price| {
            let asks: &[(&str, f64)] = if input.get("picture").and_then(Value::as_bool) == Some(false) { &[(madops_base::pricing::NEON_ITEM, 2.0)] } else { &[(madops_base::pricing::NEON_ITEM, 2.0), ("ai.image", 1.0)] };
            estimate_at(price, asks, guide())
        }),
        reserve: None,
        when_refused: None,
        named: None,
    }
}

async fn ad_campaigns_draft(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = ad_networks_of(&ctx).await?;
    let account = ad_account_here(&ctx, db, &place, &nets, &value_string(&input["adAccountId"]), false).await?;
    let network_name = value_string(crate::objects::field(&account, "network"));
    let Some(network) = nets.get(&network_name).cloned() else { return Err(invalid("adAccountId", format!("{network_name} is not set up here any more.")).into()) };
    let rules = network.fact("rules").clone();
    let label = network.label();
    let objective = value_string(&input["objective"]);
    let objectives = texts(&rules["objectives"]);
    if !objectives.contains(&objective) {
        return Err(invalid("objective", format!("{label} takes the objectives {}.", objectives.join(", "))).into());
    }
    let min_daily = rules["minDailyBudgetMicros"].as_f64().unwrap_or(f64::NAN);
    if input["budget"]["kind"].as_str() == Some("daily") && input["budget"]["amountMicros"].as_f64().unwrap_or(0.0) < min_daily {
        return Err(invalid("budget.amountMicros", format!("The daily budget is below {label}'s least of {}.", js_number(min_daily / 1_000_000.0))).into());
    }
    if texts(&rules["leadObjectives"]).contains(&objective) {
        return Err(invalid("objective", format!("The {objective} goal needs a lead form: draft it with ads.create, which takes one.")).into());
    }
    let picture = input.get("picture").and_then(Value::as_bool) != Some(false);
    if picture && !may_do(&ctx, &place, "media", RoleAction::Create).await? {
        return Err(forbidden(
            "Your Role cannot add files to Media, where the ad's AI picture is saved. Draft it without a picture (picture false), or ask an Admin.",
            None,
        )
        .into());
    }
    let business = match ctx.tools().call("settings.get", json!({ "key": "general.business-name" })).await? {
        CallResult::Ok { data, .. } => data.get("value").and_then(Value::as_str).map(js_trim).unwrap_or_default(),
        CallResult::Err(_) => String::new(),
    };
    let placements = texts(&rules["placements"]);
    let offer = value_string(&input["offer"]);
    let link = value_string(&input["link"]);
    let limits = [("headline", rules["maxHeadline"].as_f64().unwrap_or(0.0) as usize), ("text", rules["maxText"].as_f64().unwrap_or(0.0) as usize)];
    let tone = input.get("tone").and_then(Value::as_str).unwrap_or("");
    let system = "You write ads for a business to check and publish. Use only the facts it gives you about what it advertises, and add no prices, dates, claims or promises of your own. Write as a person would, in the language the offer is written in.";
    let mut brief = format!(
        "Write an ad for {} on {label}, for its placements {}. The goal: {objective}. It sends people to {link}.\nWhat is advertised: {offer}",
        if business.is_empty() { "a local business" } else { business.as_str() },
        placements.join(" and ")
    );
    if !tone.is_empty() {
        brief.push_str(&format!("\nTone: {tone}."));
    }
    let part = |(name, most): (&str, usize)| (name.to_owned(), json!({ "type": "string", "maxLength": most, "description": format!("At most {most} characters.") }));
    let creative_schema = json!({ "type": "object", "properties": limits.into_iter().map(part).collect::<Map<_, _>>(), "required": ["headline", "text"] });
    let properties: Map<String, Value> = placements.iter().map(|p| (p.clone(), creative_schema.clone())).collect();
    let response_schema = json!({
        "type": "object",
        "properties": {
            "name": { "type": "string", "description": "A short name for the Ad campaign." },
            "picture": { "type": "string", "description": "One sentence describing a photo that suits the ad, with no words or logos in it." },
            "creatives": { "type": "object", "properties": properties, "required": placements },
        },
        "required": ["name", "picture", "creatives"],
    });
    let ask = |brief: String| {
        let sent = json!({ "action": "draft", "system": system, "brief": brief, "responseSchema": response_schema });
        let ctx = &ctx;
        async move { Ok::<Value, Error>(serde_json::from_str(called(ctx, DRAFT, sent).await?["suggestion"].as_str().unwrap_or("")).unwrap_or(Value::Null)) }
    };
    let mut parsed = ask(brief.clone()).await?;
    let wrong = overruns(&parsed, &placements, limits);
    if !wrong.is_empty() {
        parsed = ask(format!("{brief}\n\nThis was written first, but {}. Write it again to fit:\n{parsed}", wrong.join("; "))).await?;
    }
    let wrong = overruns(&parsed, &placements, limits);
    if !wrong.is_empty() {
        return Err(invalid("offer", format!("AI wrote no ad that fits {label} this time: {}. Try again, or write it with ads.create.", wrong.join("; "))).into());
    }
    let mut creatives: Map<String, Value> = placements
        .iter()
        .map(|placement| {
            let c = &parsed["creatives"][placement.as_str()];
            (placement.clone(), json!({ "headline": words_of(&c["headline"]), "text": words_of(&c["text"]), "mediaUrl": null, "link": link }))
        })
        .collect();
    if picture {
        let idea = match parsed["picture"].as_str().map(js_trim).filter(|p| !p.is_empty()) {
            Some(p) => js_slice(&p, 0, Some(1_000)),
            None => js_slice(&offer, 0, Some(1_000)),
        };
        let for_business = if business.is_empty() { String::new() } else { format!(" for {business}") };
        let day = js_slice(&iso_ms(ctx.now()), 0, Some(10));
        let made = called(&ctx, PICTURE, json!({ "prompt": format!("{idea} An advertising photo{for_business}, bright and natural, with no words, numbers or logos in it."), "name": format!("Ad picture {day}.png") })).await?;
        let url = made["file"]["publicUrl"].as_str().map_or(Value::Null, |u| json!(u));
        for c in creatives.values_mut() {
            c["mediaUrl"] = url.clone();
        }
    }
    let name = match input.get("name").and_then(Value::as_str) {
        Some(n) => n.to_owned(),
        None => {
            let given = words_of(&parsed["name"]);
            js_slice(if given.is_empty() { &offer } else { &given }, 0, Some(200))
        }
    };
    let mut asked = Map::new();
    asked.insert("adAccountId".into(), json!(id_of(&account)));
    asked.insert("name".into(), json!(name));
    asked.insert("objective".into(), json!(objective));
    asked.insert("budget".into(), input["budget"].clone());
    asked.insert("startsAt".into(), input["startsAt"].clone());
    if let Some(ends) = input.get("endsAt") {
        asked.insert("endsAt".into(), ends.clone());
    }
    if let Some(audience) = input.get("audienceId") {
        asked.insert("audienceId".into(), audience.clone());
    }
    asked.insert("creatives".into(), Value::Object(creatives));
    asked.insert("notes".into(), json!(js_slice(&format!("Drafted with AI from: {offer}"), 0, Some(10_000))));
    called(&ctx, CREATE, Value::Object(asked)).await
}

pub fn draft_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "ad-campaigns.draft",
            title: "Draft an ad with AI",
            description: "Drafts an Ad campaign, its Ad set and an ad from the goal, the budget and who it reaches: AI writes the words of each of the network's placements, within its lengths, from what is advertised (offer) and the business's name, and makes a picture for it (saved in the media library; picture false skips it). Nothing is published: read it with ads.get, change it with ads.update, publish it with ads.publish. The words never claim more than offer says, and words over a placement's length are written again, never cut. The AI calls are charged to the Wallet as AI.",
            input: z::object([("adAccountId", ID.clone()), ("objective", z::string().min(1).max(60).describe("The goal, by the network's objectives (ad-accounts.networks), such as traffic, leads or sales.")), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number().int().gt(0).lte(1000000000000000.0).describe("In micros of the ad account's currency: 20,000,000 is 20."))])), ("startsAt", instant()), ("endsAt", instant().nullable().optional()), ("audienceId", ID.clone().nullable().optional().describe("A custom audience (ad-audiences.create); broad targeting when absent.")), ("offer", z::string().trim().min(1).max(2000).describe("What is advertised, in plain words: the offer, prices and dates as they are. AI adds no facts of its own.")), ("link", z::url().max(2000).describe("Where the ad sends people.")), ("tone", z::string().trim().max(100).optional()), ("picture", z::boolean().optional().describe("Make a picture with AI (the default); false drafts the words alone.")), ("name", z::string().trim().min(1).max(200).optional().describe("The Ad campaign's name; AI names it when absent."))]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("adAccountId", ID.clone()), ("adCampaignId", ID.clone().nullable().describe("The Ad campaign it sits in (its goal and budget).")), ("adSetId", ID.clone().nullable().describe("The Ad set it sits in (its audience and schedule).")), ("network", z::string()), ("currency", z::string()), ("objective", z::string().describe("Its Ad campaign's goal.")), ("pageRef", z::string().nullable()), ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())]).describe("Its Ad campaign's budget.")), ("startsAt", instant().nullable().describe("Its Ad set's start.")), ("endsAt", instant().nullable().describe("Its Ad set's end.")), ("creatives", z::record(z::string(), z::object([("headline", z::string()), ("text", z::string()), ("mediaUrl", z::string().nullable()), ("link", z::string().nullable()), ("callToAction", z::string().nullable()), ("moreHeadlines", z::array(z::string()).optional()), ("moreTexts", z::array(z::string()).optional()), ("descriptions", z::array(z::string()).optional()), ("cards", z::array(z::object([("mediaUrl", z::string().nullable()), ("headline", z::string()), ("description", z::string().nullable()), ("link", z::string().nullable())])).optional())]))), ("leadForm", z::object([("name", z::string()), ("questions", z::array(z::string())), ("businessName", z::string().trim().min(1).max(25).optional()), ("callToAction", z::object([("type", z::string().trim().min(1).max(50)), ("description", z::string().trim().min(1).max(30))]).optional()), ("consentWording", z::string().nullable()), ("formType", z::enumeration(&["more-volume", "higher-intent"]).optional()), ("greeting", z::object([("headline", z::string()), ("description", z::string())]).nullable().optional()), ("privacyPolicy", z::object([("url", z::string()), ("linkText", z::string().nullable())]).nullable().optional()), ("thankYou", z::object([("headline", z::string()), ("description", z::string()), ("callToAction", z::string()), ("buttonText", z::string()), ("link", z::string().nullable())]).nullable().optional())]).nullable()), ("leadFormRef", z::string().nullable().describe("One of the page's lead forms at the network it uses (ad-leads.forms.list), instead of making one.")), ("status", z::enumeration(&["draft", "waiting-approval", "scheduled", "publishing", "published", "partly-published", "failed", "sending", "sent", "paused", "cancelled", "removed"]).describe("Where it is on the calendar: draft, waiting-approval, published (at the network), paused, failed (rejected).")), ("delivery", z::enumeration(&["draft", "in-review", "active", "held", "paused", "rejected", "ended"]).describe("What it does at the network, with its Ad campaign, Ad set and what is in it counted: draft (not sent), in-review, active (running), held (on, but the network shows nothing until what deliveryReason says is settled), paused, rejected or ended.")), ("paused", z::boolean().describe("Its own switch: paused here or at the network, whatever its Ad campaign, Ad set and ad account do.")), ("deliveryReason", z::string().nullable().describe("Why it is in that state, such as why the network rejected the ad or holds it.")), ("approval", approval_state()), ("askedChange", asked_change()), ("contentVersion", z::number().int()), ("outside", z::boolean().describe("Made in the network's own ad manager and synced here.")), ("figures", z::object([("spendMicros", z::number()), ("impressions", z::number()), ("clicks", z::number()), ("results", z::number()), ("leads", z::number()), ("conversions", z::number()), ("ctr", z::number().nullable().describe("Clicks per 100 impressions; null with no impressions.")), ("cpcMicros", z::number().nullable().describe("Spend per click; null with no clicks.")), ("costPerLeadMicros", z::number().nullable().describe("Spend per lead; null with no leads.")), ("costPerConversionMicros", z::number().nullable().describe("Spend per conversion; null with no conversions.")), ("cpmMicros", z::number().nullable().describe("Spend per 1,000 impressions; null with no impressions."))])), ("conflict", z::array(z::object([("field", z::string()), ("network", z::unknown()), ("here", z::unknown()), ("at", instant())])).describe("Settings changed both at the network and here since the last read: the network's value was kept, and each side's change shows.")), ("notes", z::string()), ("syncedAt", instant().nullable())]),
            tables: vec!["campaigns", "ads", "ad_campaigns", "ad_sets"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The AI charge stays; the drafts are a draft Ad campaign, Ad set and ad, removed by undoing ads.create's entry or left unpublished."),
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
            examples: vec![json!({ "adAccountId": EXAMPLE_ID, "objective": "traffic", "budget": { "kind": "daily", "amountMicros": 20000000 }, "startsAt": "2027-03-01T09:00:00.000Z", "endsAt": "2027-03-08T09:00:00.000Z", "offer": "Spring tune-up for any bike, 49 dollars until 31 March, at our Main Street shop.", "link": "https://brightwheel.example/spring", "picture": false })],
            includes: vec!["settings.get", "ai.text.draft", "ai.media.generate", "ads.create"],
            spends: Some(draft_spends()),
            handler: handler(ad_campaigns_draft),
            ..Tool::default()
        }),
    ]
}

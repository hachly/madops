// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx, kept};
use madops_base::error::Error;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, db_of, invalid, place_of, record_tool};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::marketing::approval_state::{ask_again, watch_approval};
use crate::marketing::common::{CAMPAIGN, approval_state, campaign_status, instant, live_campaign};
use crate::marketing::email_campaigns::{DOMAINS_READ, TEMPLATE_READ, email_content_of, email_out, jobs_of, no_hidden_fields, read, unsent_again};
use crate::marketing::posts::reopened;
use crate::objects::{change_row, field, obj, same_stored, text};

pub const SETTINGS_READ: &str = "settings.get";

pub async fn tracked(ctx: &Ctx, which: &str, purpose: &str) -> Result<Option<bool>, Error> {
    let data = match ctx.tools().call(SETTINGS_READ, json!({ "key": "tracking" })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(_) => return Ok(None),
    };
    let Some(tracking) = data.get("value").filter(|v| v.is_object()) else { return Ok(None) };
    let rules = tracking.get("emailRules").and_then(Value::as_array).cloned().unwrap_or_default();
    let rule = rules.iter().find(|r| {
        r.get(which).is_some_and(Value::is_boolean) && r.get("purpose").is_none_or(|p| p.as_str() == Some(purpose)) && r.get("countries").is_none()
    });
    if let Some(r) = rule {
        return Ok(r.get(which).and_then(Value::as_bool));
    }
    let chosen = |field: &str| data.get("sources").and_then(|s| s.get(field)).and_then(Value::as_str).or_else(|| data.get("source").and_then(Value::as_str)).is_some_and(|s| s != "default");
    let marketing = if which == "opens" { "marketingOpens" } else { "marketingClicks" };
    let field = if purpose == "marketing" && (chosen(marketing) || !chosen(which)) { marketing } else { which };
    Ok(tracking.get(field).and_then(Value::as_bool))
}

async fn plain_text(ctx: &Ctx, content: &Value) -> Result<bool, Error> {
    let (first, second) = (text(&content["templateId"]), text(&content["abTest"]["variant"]["templateId"]));
    for id in [first, second].into_iter().filter(|id| !id.is_empty()) {
        let got = read(ctx, TEMPLATE_READ, json!({ "id": id })).await?;
        let plain = |c: &Value| c["type"] == "text" && c["props"]["plain"] == json!(true);
        if got["document"].as_array().is_some_and(|d| d.len() == 1 && plain(&d[0])) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub async fn judgeable(ctx: &Ctx, content: &Value, path: &str) -> Result<(), Error> {
    let judge_by = text(&content["abTest"]["judgeBy"]);
    let (judge_by, purpose) = (judge_by.as_str(), text(&content["purpose"]));
    if judge_by == "replies" {
        if !content["replyTo"].is_null() {
            return Err(invalid(path, "Replies go to this email's own reply address, so they cannot pick the winner here: clear Reply to.").into());
        }
        let got = read(ctx, DOMAINS_READ, json!({})).await?;
        let from = if content["from"].is_null() { text(&got["sendsFrom"]) } else { text(&content["from"]) }.to_lowercase();
        let mut senders = got["domains"].as_array().into_iter().flatten().flat_map(|d| d["senders"].as_array().into_iter().flatten());
        if senders.any(|s| text(&s["address"]).to_lowercase() == from && !s["replyTo"].is_null()) {
            return Err(invalid(path, "Replies go to the sender's own reply address, so they cannot pick the winner here: clear that sender's Reply-to, or send from another.").into());
        }
        return Ok(());
    }
    if plain_text(ctx, content).await? {
        let word = if judge_by == "opens" { "Opens" } else { "Clicks" };
        return Err(invalid(path, format!("{word} cannot be counted in a plain-text email: choose replies.")).into());
    }
    if tracked(ctx, judge_by, &purpose).await? != Some(false) {
        return Ok(());
    }
    let (word, other) = if judge_by == "opens" { ("Opens", "clicks") } else { ("Clicks", "opens") };
    let one = &judge_by[..judge_by.len() - 1];
    Err(invalid(path, format!("{word} are not tracked here, so they cannot pick the winner: choose {other}, or turn {one} tracking on.")).into())
}

async fn ab_test_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = unsent_again(&ctx, db, &place, live_campaign(db, &place, &text(&input["id"]), true, Some("email")).await?).await?;
    let sent = !jobs_of(&before).is_empty();
    if sent || !matches!(field(&before, "status").as_str(), Some("draft" | "scheduled" | "waiting-approval" | "failed")) {
        return Err(invalid("id", "This Campaign was sent or set to send; its test cannot be changed now.").into());
    }
    let current = email_content_of(&before);
    let mut next = current.clone();
    if input["variant"].is_null() {
        if current["abTest"].is_null() {
            return Ok(kept(&ctx, email_out(&ctx, &before, None).await?));
        }
        next["abTest"] = Value::Null;
    } else {
        let variant = &input["variant"];
        no_hidden_fields(&ctx, &[("variant.subject", variant.get("subject").and_then(Value::as_str)), ("variant.previewText", variant.get("previewText").and_then(Value::as_str))])?;
        let prior = &current["abTest"];
        let subject = variant.get("subject").filter(|s| **s != current["subject"]).cloned().unwrap_or(Value::Null);
        let preview_text = variant.get("previewText").filter(|s| **s != current["previewText"]).cloned().unwrap_or(Value::Null);
        let mut template: Option<(Value, String)> = None;
        if let Some(id) = variant.get("templateId").filter(|t| **t != current["templateId"]) {
            let got = read(&ctx, TEMPLATE_READ, json!({ "id": id })).await?;
            template = Some((got["id"].clone(), text(&got["name"])));
        }
        if subject.is_null() && template.is_none() {
            return Err(invalid("variant", "The second version must differ from the first in its subject or its template.").into());
        }
        let pick = |key: &str, fallback: i64| input.get(key).cloned().or_else(|| prior.get(key).cloned()).unwrap_or(json!(fallback));
        next["abTest"] = json!({
            "variant": {
                "subject": subject,
                "previewText": preview_text,
                "templateId": template.as_ref().map_or(Value::Null, |t| t.0.clone()),
                "templateName": template.as_ref().map_or(Value::Null, |t| json!(t.1)),
            },
            "testPercent": pick("testPercent", 20),
            "waitHours": pick("waitHours", 4),
            "judgeBy": input.get("judgeBy").or_else(|| prior.get("judgeBy")).cloned().unwrap_or(json!("opens")),
        });
        if input.get("judgeBy").is_none() && plain_text(&ctx, &next).await? {
            next["abTest"]["judgeBy"] = json!("replies");
        }
        judgeable(&ctx, &next, "judgeBy").await?;
    }
    let content_changed = !same_stored(&next, &current);
    let mut values = obj(vec![("content", next)]);
    for (k, v) in reopened(&before, content_changed) {
        values.insert(k, v);
    }
    let (row, changed) = change_row(&ctx, db, &place, &CAMPAIGN, &before, &values, false).await?;
    if !changed {
        return Ok(kept(&ctx, email_out(&ctx, &row, None).await?));
    }
    if field(&before, "approval").as_str() == Some("approved") && field(&row, "approval").as_str() == Some("requested") {
        ask_again(&ctx, db, &place, &row, None).await?;
    }
    if field(&row, "status") != field(&before, "status") {
        watch_approval(db, &row, ctx.now()).await?;
    }
    email_out(&ctx, &row, None).await
}

pub fn email_ab_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "email-campaigns.ab-test.set",
            title: "Set an email Campaign's A/B test",
            description: "Adds, changes or removes (variant null) an email Campaign's A/B test before it is sent: a second version with another subject or template (its preview text too), the share of the recipients the test goes to (testPercent, split evenly between the two versions; 20 when first set), the wait (waitHours; 4 when first set) and what picks the winner (judgeBy: opens or clicks, which must be tracked, or replies; a plain-text email has replies alone, which it then takes unasked). Once sent, both versions go to the test share; after the wait, the version with the higher rate goes to the rest, the first on a tie. A change after approval asks for approval again. Logged and undone.",
            input: z::object([("id", ID.clone()), ("variant", z::object([("subject", z::string().trim().min(1).max(998).optional().describe("Its subject; merge fields take fallbacks.")), ("previewText", z::string().max(500).optional()), ("templateId", ID.clone().optional().describe("Another Email template for its body."))]).nullable().describe("The second version, or null to remove the test.")), ("testPercent", z::number().int().gte(2).lte(100).optional()), ("waitHours", z::number().int().gte(1).lte(720).optional()), ("judgeBy", z::enumeration(&["opens", "clicks", "replies"]).optional())]),
            output: z::object([("id", ID.clone()), ("type", z::literal(json!("email"))), ("name", z::string()), ("status", campaign_status()), ("scheduledAt", instant().nullable()), ("templateId", ID.clone()), ("templateName", z::string()), ("subject", z::string()), ("previewText", z::string()), ("from", z::string().nullable()), ("fromName", z::string().nullable()), ("replyTo", z::string().nullable().describe("Where replies go: an address on a verified sending domain; null: the tracked reply address, so replies come back to Conversations.")), ("audience", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone())), ("exclude", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone()))]))])), ("purpose", z::string()), ("abTest", z::object([("variant", z::object([("subject", z::string().nullable()), ("previewText", z::string().nullable()), ("templateId", ID.clone().nullable()), ("templateName", z::string().nullable())]).describe("The second version: what differs from the first (null: as the first).")), ("testPercent", z::number().int().describe("The share of the recipients the test goes to, split evenly between the two versions.")), ("waitHours", z::number().int()), ("judgeBy", z::enumeration(&["opens", "clicks", "replies"])), ("status", z::enumeration(&["draft", "testing", "decided", "cancelled", "failed"]).describe("draft until sent; testing until the wait ends; decided once the winner went to the rest.")), ("winner", z::enumeration(&["a", "b"]).nullable()), ("decideAt", instant().nullable()), ("decidedAt", instant().nullable())]).nullable().describe("Its A/B test, or null for none.")), ("sendWindow", z::object([("days", z::array(z::number().int())), ("from", z::string()), ("to", z::string())]).nullable().describe("The weekdays (0 Sunday to 6 Saturday) and hours it sends in, in the Sub-account's time zone (each recipient's with recipientTimeZone); null: any time.")), ("recipientTimeZone", z::boolean().describe("A scheduled send goes at the same local time in each recipient's time zone (the Contact's, else the Sub-account's).")), ("tags", z::array(z::string())), ("notes", z::string()), ("approval", approval_state()), ("approvalComment", z::string().nullable()), ("contentVersion", z::number().int()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["campaigns", "campaign_approvals"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "variant": { "subject": "Last chance: spring sale ends Friday" }, "testPercent": 20, "waitHours": 4, "judgeBy": "clicks" }), json!({ "id": EXAMPLE_ID, "variant": null })],
            includes: vec!["email-templates.get", "email-templates.render", "email-domains.list", "settings.get", "records.bulk.status"],
            handler: handler(ab_test_set),
            ..Tool::default()
        }),
    ]
}

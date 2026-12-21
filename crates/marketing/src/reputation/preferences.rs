// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::Param;
use madops_base::error::{Error, ToolError};
use madops_base::record::{acting_user, db_of, place_of, record_tool};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::objects::{ObjectKind, Remove, Row, change_row, field, insert_unless_default, log_change, obj, row_of, str_list};
use crate::reputation::requests::channel_from;
use crate::reputation::settings::{SETTINGS, ai_agent, ai_mode, kept_agents, load_settings_row, repeat_unit, request_channel, settings_from, wait_unit};

pub static LAYOUT: ObjectKind = ObjectKind::new(
    "reputation-layout",
    "reputation_layouts",
    &["user_id", "sections", "hidden", "get_started_skipped", "video_get_started_skipped"],
    Remove::Values(r#"{"sections":[],"hidden":[],"get_started_skipped":false,"video_get_started_skipped":false}"#),
);

pub const OVERVIEW_SECTIONS: [&str; 7] = ["reviews", "responses", "requests", "video-testimonials", "review-widgets", "qr-scans", "listings"];

fn fits(schema: Schema, value: &Value, fallback: Value) -> Value {
    schema.parse(value).unwrap_or(fallback)
}

fn channel_definition() -> Schema {
    z::object([
        ("enabled", z::boolean()),
        ("delay", z::object([("value", z::number().int().min(0).max(10_000)), ("unit", wait_unit())])),
        ("repeat", z::object([("every", z::number().int().min(0).max(1_000)), ("unit", repeat_unit())])),
        ("maxRetries", z::number().int().min(0).max(10)),
        (
            "templates",
            z::array(z::object([
                ("name", z::string().trim().min(1).max(100)),
                ("subject", z::string().trim().max(200).nullable()),
                ("body", z::string().trim().min(1).max(1_600)),
                ("live", z::boolean()),
            ]))
            .max(20),
        ),
    ])
}

fn definition_of(row: Option<&Row>) -> (Value, Vec<Value>) {
    let s = settings_from(row);
    let channel = |c: &Value| {
        let templates: Vec<Value> = c["templates"].as_array().into_iter().flatten().map(|t| json!({ "name": t["name"], "subject": t["subject"], "body": t["body"], "live": t["live"] })).collect();
        json!({ "enabled": c["enabled"], "delay": c["delay"], "repeat": c["repeat"], "maxRetries": c["maxRetries"], "templates": templates })
    };
    let channel_fit = |name: &str| {
        let shown = channel(&s.channel(name));
        let mut fallback = shown.clone();
        fallback["templates"] = json!([]);
        fits(channel_definition(), &shown, fallback)
    };
    let definition = json!({
        "channel": s.channel,
        "message": fits(z::string().trim().min(1).max(1_600).nullable(), &json!(s.message), Value::Null),
        "subject": fits(z::string().trim().min(1).max(200).nullable(), &json!(s.subject), Value::Null),
        "cooldownDays": fits(z::number().int().min(0).max(365), &crate::objects::js_number_value(s.cooldown_days), json!(30)),
        "sms": channel_fit("sms"),
        "email": channel_fit("email"),
        "whatsapp": channel_fit("whatsapp"),
        "aiMode": s.ai_mode,
        "aiWait": fits(z::object([("value", z::number().int().min(0).max(100_000)), ("unit", wait_unit())]), &s.ai_wait, json!({ "value": 0, "unit": "minutes" })),
        "aiInstructions": fits(z::string().trim().max(500).nullable(), &json!(s.ai_instructions), Value::Null),
        "aiAgents": s.ai_agents,
        "spamCheck": s.spam_check,
        "platforms": fits(z::array(z::string().trim().min(1).max(60)).max(50), &json!(s.platforms), json!([])),
        "reviewsSummary": s.reviews_summary["on"],
    });
    let mut bindings = Vec::new();
    if !s.notify_user_ids.is_empty() {
        bindings.push(json!({ "kind": "user", "name": "review-notify-users", "detail": "Choose the Users told of each new review here." }));
    }
    if !s.channel("sms")["sender"].is_null() {
        bindings.push(json!({ "kind": "channel-account", "name": "review-sms-sender", "detail": "Choose the number review requests by SMS come from here." }));
    }
    if !s.channel("whatsapp")["sender"].is_null() {
        bindings.push(json!({ "kind": "channel-account", "name": "review-whatsapp-sender", "detail": "Choose the WhatsApp number review requests come from here." }));
    }
    if !s.channel("email")["sender"].is_null() {
        bindings.push(json!({ "kind": "sending-domain", "name": "review-email-sender", "detail": "Choose the address review requests by email come from here." }));
    }
    (definition, bindings)
}

fn unique_platforms(names: &[String]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut list = Vec::new();
    for name in names {
        let lower = madops_base::shared::js::to_lower(name);
        if seen.contains(&lower) {
            continue;
        }
        seen.push(lower);
        list.push(name.clone());
    }
    list
}

fn answer_of(row: Option<&Row>) -> Value {
    let s = settings_from(row);
    json!({ "aiMode": s.ai_mode, "aiWait": s.ai_wait, "aiInstructions": s.ai_instructions, "aiAgents": s.ai_agents, "spamCheck": s.spam_check, "platforms": s.platforms, "reviewsSummary": s.reviews_summary["on"] })
}

fn layout_user(ctx: &Ctx) -> Result<String, Error> {
    acting_user(&ctx.tenant).ok_or_else(|| ToolError::forbidden("A layout is a User's own: only a User, or an agent acting for one, has one.").into())
}

fn layout_out(row: Option<&Row>) -> Value {
    let known = |list: &Value| -> Vec<String> { str_list(list).into_iter().filter(|s| OVERVIEW_SECTIONS.contains(&s.as_str())).collect() };
    let chosen = row.map(|r| known(field(r, "sections"))).unwrap_or_default();
    let mut sections: Vec<String> = Vec::new();
    for s in chosen.into_iter().chain(OVERVIEW_SECTIONS.iter().map(|s| (*s).to_owned())) {
        if !sections.contains(&s) {
            sections.push(s);
        }
    }
    let hidden = row.map(|r| known(field(r, "hidden"))).unwrap_or_default();
    json!({
        "sections": sections,
        "hidden": hidden,
        "getStartedSkipped": row.is_some_and(|r| field(r, "get_started_skipped").as_bool() == Some(true)),
        "videoGetStartedSkipped": row.is_some_and(|r| field(r, "video_get_started_skipped").as_bool() == Some(true)),
    })
}

fn turns_auto_on(settings: &Value) -> bool {
    settings.get("aiMode").and_then(Value::as_str) == Some("auto") || settings.get("aiAgents").and_then(Value::as_array).is_some_and(|a| a.iter().any(|x| x["mode"].as_str() == Some("auto")))
}

fn bulk_send(test: fn(&Value) -> bool) -> Option<Sensitivity> {
    Some(Sensitivity { applies_to: Some(Arc::new(move |input: &Value| test(input))), ..Sensitivity::always(SensitiveKind::BulkSend) })
}

fn agents_of(input: &Value) -> Vec<Value> {
    input.as_array().cloned().unwrap_or_default()
}

fn instructions_value(v: &Value) -> Value {
    match v.as_str() {
        None | Some("") => Value::Null,
        Some(s) => json!(s),
    }
}

async fn settings_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut values = Row::new();
    if let Some(mode) = input.get("aiMode") {
        values.insert("ai_mode".into(), mode.clone());
    }
    if let Some(wait) = input.get("aiWait") {
        values.insert("ai_wait".into(), wait["value"].clone());
        values.insert("ai_wait_unit".into(), wait["unit"].clone());
    }
    if let Some(words) = input.get("aiInstructions") {
        values.insert("ai_instructions".into(), instructions_value(words));
    }
    if let Some(agents) = input.get("aiAgents") {
        values.insert("ai_agents".into(), json!(kept_agents(&agents_of(agents))));
    }
    if let Some(v) = input.get("spamCheck") {
        values.insert("spam_check".into(), v.clone());
    }
    if let Some(v) = input.get("reviewsSummary") {
        values.insert("reviews_summary_on".into(), v.clone());
    }
    if let Some(v) = input.get("platforms") {
        values.insert("platforms".into(), json!(unique_platforms(&str_list(v))));
    }
    let row = load_settings_row(db, &place, true).await?;
    if values.is_empty() {
        return Ok(kept(&ctx, answer_of(row.as_ref())));
    }
    let Some(row) = row else {
        let mut with_id = obj(vec![("id", json!(madops_base::ids::new_id()))]);
        with_id.extend(values);
        let Some(made) = insert_unless_default(db, &place, &SETTINGS, &with_id, answer_of).await? else { return Ok(kept(&ctx, answer_of(None))) };
        log_change(&ctx, &SETTINGS, None, &made);
        return Ok(answer_of(Some(&made)));
    };
    let (after, changed) = change_row(&ctx, db, &place, &SETTINGS, &row, &values, false).await?;
    Ok(if changed { answer_of(Some(&after)) } else { kept(&ctx, answer_of(Some(&after))) })
}

fn exported(row: Option<&Row>) -> Value {
    let (definition, bindings) = definition_of(row);
    json!({ "definition": definition, "bindings": bindings, "saved": row.is_some() })
}

async fn settings_export(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = load_settings_row(db_of(&ctx)?, &place_of(&ctx.tenant)?, false).await?;
    Ok(exported(row.as_ref()))
}

async fn settings_copy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let d = &input["definition"];
    let row = load_settings_row(db, &place, true).await?;
    let current = settings_from(row.as_ref());
    let mut channels = current.channels.clone();
    for name in ["sms", "email", "whatsapp"] {
        let next = channel_from(&ctx, name, &current.channel(name), &d[name]).await?;
        channels.insert(name.into(), next);
    }
    let mut values = obj(vec![
        ("request_channel", d["channel"].clone()),
        ("request_message", d["message"].clone()),
        ("request_subject", d["subject"].clone()),
        ("cooldown_days", d["cooldownDays"].clone()),
        ("request_channels", Value::Object(channels)),
        ("ai_mode", d["aiMode"].clone()),
        ("ai_wait", d["aiWait"]["value"].clone()),
        ("ai_wait_unit", d["aiWait"]["unit"].clone()),
        ("ai_instructions", instructions_value(&d["aiInstructions"])),
    ]);
    if let Some(agents) = d.get("aiAgents") {
        values.insert("ai_agents".into(), json!(kept_agents(&agents_of(agents))));
    }
    values.insert("spam_check".into(), d["spamCheck"].clone());
    values.insert("platforms".into(), json!(unique_platforms(&str_list(&d["platforms"]))));
    values.insert("reviews_summary_on".into(), d["reviewsSummary"].clone());
    let Some(row) = row else {
        let mut with_id = obj(vec![("id", json!(madops_base::ids::new_id()))]);
        with_id.extend(values);
        let Some(made) = insert_unless_default(db, &place, &SETTINGS, &with_id, |r| definition_of(r).0).await? else { return Ok(kept(&ctx, exported(None))) };
        log_change(&ctx, &SETTINGS, None, &made);
        return Ok(exported(Some(&made)));
    };
    let (after, changed) = change_row(&ctx, db, &place, &SETTINGS, &row, &values, false).await?;
    Ok(if changed { exported(Some(&after)) } else { kept(&ctx, exported(Some(&after))) })
}

async fn settings_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = load_settings_row(db_of(&ctx)?, &place_of(&ctx.tenant)?, false).await?;
    Ok(answer_of(row.as_ref()))
}

async fn load_layout(ctx: &Ctx, user: &str, lock: bool) -> Result<Option<Row>, Error> {
    let place = place_of(&ctx.tenant)?;
    let sql = format!("SELECT * FROM reputation_layouts WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $3{}", if lock { " FOR UPDATE" } else { "" });
    Ok(db_of(ctx)?.query(&sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(user)]).await?.first().map(row_of))
}

async fn layout_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user = layout_user(&ctx)?;
    Ok(layout_out(load_layout(&ctx, &user, false).await?.as_ref()))
}

async fn layout_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user = layout_user(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let unique = |list: &Value| {
        let mut out: Vec<String> = Vec::new();
        for s in str_list(list) {
            if !out.contains(&s) {
                out.push(s);
            }
        }
        out
    };
    let mut values = Row::new();
    if let Some(v) = input.get("sections") {
        values.insert("sections".into(), json!(unique(v)));
    }
    if let Some(v) = input.get("hidden") {
        let mut hidden = unique(v);
        hidden.sort();
        values.insert("hidden".into(), json!(hidden));
    }
    if let Some(v) = input.get("getStartedSkipped") {
        values.insert("get_started_skipped".into(), v.clone());
    }
    if let Some(v) = input.get("videoGetStartedSkipped") {
        values.insert("video_get_started_skipped".into(), v.clone());
    }
    let row = load_layout(&ctx, &user, true).await?;
    if values.is_empty() {
        return Ok(kept(&ctx, layout_out(row.as_ref())));
    }
    let Some(row) = row else {
        let mut with_id = obj(vec![("id", json!(madops_base::ids::new_id())), ("user_id", json!(user))]);
        with_id.extend(values);
        let Some(made) = insert_unless_default(db, &place, &LAYOUT, &with_id, layout_out).await? else { return Ok(kept(&ctx, layout_out(None))) };
        log_change(&ctx, &LAYOUT, None, &made);
        return Ok(layout_out(Some(&made)));
    };
    let (after, changed) = change_row(&ctx, db, &place, &LAYOUT, &row, &values, false).await?;
    Ok(if changed { layout_out(Some(&after)) } else { kept(&ctx, layout_out(Some(&after))) })
}

pub fn preference_tools() -> Vec<Tool> {
    vec![
        // reputation.settings.update
        record_tool(Tool {
            name: "reputation.settings.update",
            title: "Change Reputation's settings",
            description: "Changes Reviews AI (aiMode: auto posts a reply to each new review from a site by itself, suggest saves one as the review's draft reply for a person to post, off; aiWait, how long after a review comes in it answers; aiInstructions, a tone or what to mention; aiAgents, the whole list of agents, each answering the new reviews of the star ratings and review sites it names in its own tone and instructions as auto, suggest or off, the first that matches answering and aiMode deciding for a review none matches, while aiMode is not off), the spam check (spamCheck: new reviews from sites holding links, repeating another review's words or reading as gibberish are marked spam), the platform labels hand-added reviews take (platforms, the whole list), and whether the Reviews page shows its AI summary (reviewsSummary). Reviews AI's replies are charged to the Wallet as AI; it never answers a spam review or one already replied to.",
            input: z::object([("aiMode", ai_mode().optional()), ("aiWait", z::object([("value", z::number().int().gte(0).lte(100000)), ("unit", wait_unit())]).optional()), ("aiInstructions", z::string().trim().max(500).nullable().optional()), ("aiAgents", z::array(ai_agent()).max(10).optional()), ("spamCheck", z::boolean().optional()), ("platforms", z::array(z::string().trim().min(1).max(60)).max(50).optional()), ("reviewsSummary", z::boolean().optional())]),
            output: z::object([("aiMode", ai_mode()), ("aiWait", z::object([("value", z::number().int()), ("unit", wait_unit())])), ("aiInstructions", z::string().nullable()), ("aiAgents", z::array(ai_agent())), ("spamCheck", z::boolean()), ("platforms", z::array(z::string())), ("reviewsSummary", z::boolean())]),
            tables: vec!["reputation_settings"],
            action_class: ActionClass::Reversible,
            sensitive: bulk_send(turns_auto_on),
            permission: Permission { module: "reputation", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("How the Sub-account's Reputation works.") },
            examples: vec![json!({ "aiMode": "suggest", "aiWait": { "value": 30, "unit": "minutes" } }), json!({ "aiAgents": [{ "name": "Happy customers", "ratings": [4, 5], "sites": [], "tone": "warm", "instructions": "Thank them by first name and invite them back.", "mode": "suggest" }, { "name": "Unhappy customers", "ratings": [1, 2], "sites": [], "tone": "apologetic", "instructions": "Ask them to call the front desk so we can put it right.", "mode": "suggest" }] }), json!({ "spamCheck": true }), json!({ "platforms": ["Google", "Clinic survey"] }), json!({ "reviewsSummary": true })],
            handler: handler(settings_update),
            ..Tool::default()
        }),
        // reputation.settings.get
        record_tool(Tool {
            name: "reputation.settings.get",
            title: "Read Reputation's settings",
            description: "Reviews AI's mode, wait, instructions and agents, whether the spam check is on, the platform labels hand-added reviews take, and whether the Reviews page shows its AI summary.",
            input: z::object([]),
            output: z::object([("aiMode", ai_mode()), ("aiWait", z::object([("value", z::number().int()), ("unit", wait_unit())])), ("aiInstructions", z::string().nullable()), ("aiAgents", z::array(ai_agent())), ("spamCheck", z::boolean()), ("platforms", z::array(z::string())), ("reviewsSummary", z::boolean())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
            examples: vec![json!({  })],
            handler: handler(settings_get),
            ..Tool::default()
        }),
        // reputation.settings.export
        record_tool(Tool {
            name: "reputation.settings.export",
            title: "Export the review settings",
            description: "This Sub-account's review settings as a copy takes them: the definition is exactly what reputation.settings.copy takes (a Snapshot carries it), how review requests go (the default Channel, words and subject, the days before a Contact is asked again, and each Channel's timing, reminders and templates) and Reviews AI, the spam check, the platform labels and the AI summary. The review sites and review link, the Users told of new reviews and the senders are never in it: bindings names those set here, each chosen in the Sub-account a copy goes to. saved is false while the defaults hold.",
            input: z::object([]),
            output: z::object([("definition", z::object([("channel", request_channel()), ("message", z::string().trim().min(1).max(1600).nullable()), ("subject", z::string().trim().min(1).max(200).nullable()), ("cooldownDays", z::number().int().gte(0).lte(365)), ("sms", z::object([("enabled", z::boolean()), ("delay", z::object([("value", z::number().int().gte(0).lte(10000)), ("unit", wait_unit())])), ("repeat", z::object([("every", z::number().int().gte(0).lte(1000)), ("unit", repeat_unit())])), ("maxRetries", z::number().int().gte(0).lte(10)), ("templates", z::array(z::object([("name", z::string().trim().min(1).max(100)), ("subject", z::string().trim().max(200).nullable()), ("body", z::string().trim().min(1).max(1600)), ("live", z::boolean())])).max(20))])), ("email", z::object([("enabled", z::boolean()), ("delay", z::object([("value", z::number().int().gte(0).lte(10000)), ("unit", wait_unit())])), ("repeat", z::object([("every", z::number().int().gte(0).lte(1000)), ("unit", repeat_unit())])), ("maxRetries", z::number().int().gte(0).lte(10)), ("templates", z::array(z::object([("name", z::string().trim().min(1).max(100)), ("subject", z::string().trim().max(200).nullable()), ("body", z::string().trim().min(1).max(1600)), ("live", z::boolean())])).max(20))])), ("whatsapp", z::object([("enabled", z::boolean()), ("delay", z::object([("value", z::number().int().gte(0).lte(10000)), ("unit", wait_unit())])), ("repeat", z::object([("every", z::number().int().gte(0).lte(1000)), ("unit", repeat_unit())])), ("maxRetries", z::number().int().gte(0).lte(10)), ("templates", z::array(z::object([("name", z::string().trim().min(1).max(100)), ("subject", z::string().trim().max(200).nullable()), ("body", z::string().trim().min(1).max(1600)), ("live", z::boolean())])).max(20))])), ("aiMode", ai_mode()), ("aiWait", z::object([("value", z::number().int().gte(0).lte(100000)), ("unit", wait_unit())])), ("aiInstructions", z::string().trim().max(500).nullable()), ("aiAgents", z::array(ai_agent()).max(10).optional()), ("spamCheck", z::boolean()), ("platforms", z::array(z::string().trim().min(1).max(60)).max(50)), ("reviewsSummary", z::boolean())])), ("bindings", z::array(z::object([("kind", z::enumeration(&["user", "channel-account", "sending-domain"])), ("name", z::string()), ("detail", z::string())]))), ("saved", z::boolean())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("How the Sub-account asks for reviews and answers them.") },
            examples: vec![json!({  })],
            handler: handler(settings_export),
            ..Tool::default()
        }),
        // reputation.settings.copy
        record_tool(Tool {
            name: "reputation.settings.copy",
            title: "Copy review settings in",
            description: "Sets this Sub-account's review settings to a definition as reputation.settings.export answers one, as a Snapshot places them: how review requests go (the default Channel, words and subject, the days before a Contact is asked again, each Channel's timing, reminders and templates) and Reviews AI, the spam check, the platform labels and the AI summary. Its review sites and review link, the Users told of new reviews and each Channel's sender stay as they are here. Turning Reviews AI's auto responses on through it is sensitive, as through reputation.settings.update.",
            input: z::object([("definition", z::object([("channel", request_channel()), ("message", z::string().trim().min(1).max(1600).nullable()), ("subject", z::string().trim().min(1).max(200).nullable()), ("cooldownDays", z::number().int().gte(0).lte(365)), ("sms", z::object([("enabled", z::boolean()), ("delay", z::object([("value", z::number().int().gte(0).lte(10000)), ("unit", wait_unit())])), ("repeat", z::object([("every", z::number().int().gte(0).lte(1000)), ("unit", repeat_unit())])), ("maxRetries", z::number().int().gte(0).lte(10)), ("templates", z::array(z::object([("name", z::string().trim().min(1).max(100)), ("subject", z::string().trim().max(200).nullable()), ("body", z::string().trim().min(1).max(1600)), ("live", z::boolean())])).max(20))])), ("email", z::object([("enabled", z::boolean()), ("delay", z::object([("value", z::number().int().gte(0).lte(10000)), ("unit", wait_unit())])), ("repeat", z::object([("every", z::number().int().gte(0).lte(1000)), ("unit", repeat_unit())])), ("maxRetries", z::number().int().gte(0).lte(10)), ("templates", z::array(z::object([("name", z::string().trim().min(1).max(100)), ("subject", z::string().trim().max(200).nullable()), ("body", z::string().trim().min(1).max(1600)), ("live", z::boolean())])).max(20))])), ("whatsapp", z::object([("enabled", z::boolean()), ("delay", z::object([("value", z::number().int().gte(0).lte(10000)), ("unit", wait_unit())])), ("repeat", z::object([("every", z::number().int().gte(0).lte(1000)), ("unit", repeat_unit())])), ("maxRetries", z::number().int().gte(0).lte(10)), ("templates", z::array(z::object([("name", z::string().trim().min(1).max(100)), ("subject", z::string().trim().max(200).nullable()), ("body", z::string().trim().min(1).max(1600)), ("live", z::boolean())])).max(20))])), ("aiMode", ai_mode()), ("aiWait", z::object([("value", z::number().int().gte(0).lte(100000)), ("unit", wait_unit())])), ("aiInstructions", z::string().trim().max(500).nullable()), ("aiAgents", z::array(ai_agent()).max(10).optional()), ("spamCheck", z::boolean()), ("platforms", z::array(z::string().trim().min(1).max(60)).max(50)), ("reviewsSummary", z::boolean())]))]),
            output: z::object([("definition", z::object([("channel", request_channel()), ("message", z::string().trim().min(1).max(1600).nullable()), ("subject", z::string().trim().min(1).max(200).nullable()), ("cooldownDays", z::number().int().gte(0).lte(365)), ("sms", z::object([("enabled", z::boolean()), ("delay", z::object([("value", z::number().int().gte(0).lte(10000)), ("unit", wait_unit())])), ("repeat", z::object([("every", z::number().int().gte(0).lte(1000)), ("unit", repeat_unit())])), ("maxRetries", z::number().int().gte(0).lte(10)), ("templates", z::array(z::object([("name", z::string().trim().min(1).max(100)), ("subject", z::string().trim().max(200).nullable()), ("body", z::string().trim().min(1).max(1600)), ("live", z::boolean())])).max(20))])), ("email", z::object([("enabled", z::boolean()), ("delay", z::object([("value", z::number().int().gte(0).lte(10000)), ("unit", wait_unit())])), ("repeat", z::object([("every", z::number().int().gte(0).lte(1000)), ("unit", repeat_unit())])), ("maxRetries", z::number().int().gte(0).lte(10)), ("templates", z::array(z::object([("name", z::string().trim().min(1).max(100)), ("subject", z::string().trim().max(200).nullable()), ("body", z::string().trim().min(1).max(1600)), ("live", z::boolean())])).max(20))])), ("whatsapp", z::object([("enabled", z::boolean()), ("delay", z::object([("value", z::number().int().gte(0).lte(10000)), ("unit", wait_unit())])), ("repeat", z::object([("every", z::number().int().gte(0).lte(1000)), ("unit", repeat_unit())])), ("maxRetries", z::number().int().gte(0).lte(10)), ("templates", z::array(z::object([("name", z::string().trim().min(1).max(100)), ("subject", z::string().trim().max(200).nullable()), ("body", z::string().trim().min(1).max(1600)), ("live", z::boolean())])).max(20))])), ("aiMode", ai_mode()), ("aiWait", z::object([("value", z::number().int().gte(0).lte(100000)), ("unit", wait_unit())])), ("aiInstructions", z::string().trim().max(500).nullable()), ("aiAgents", z::array(ai_agent()).max(10).optional()), ("spamCheck", z::boolean()), ("platforms", z::array(z::string().trim().min(1).max(60)).max(50)), ("reviewsSummary", z::boolean())])), ("bindings", z::array(z::object([("kind", z::enumeration(&["user", "channel-account", "sending-domain"])), ("name", z::string()), ("detail", z::string())]))), ("saved", z::boolean())]),
            tables: vec!["reputation_settings"],
            action_class: ActionClass::Reversible,
            sensitive: bulk_send(|input| turns_auto_on(&input["definition"])),
            permission: Permission { module: "reputation", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("How the Sub-account asks for reviews and answers them.") },
            examples: vec![json!({ "definition": { "channel": "sms", "message": "Hi {{contact.first_name|there}}, thanks for visiting! Would you leave us a review? {{link}}", "subject": null, "cooldownDays": 30, "sms": { "enabled": true, "delay": { "value": 2, "unit": "hours" }, "repeat": { "every": 2, "unit": "days" }, "maxRetries": 2, "templates": [] }, "email": { "enabled": true, "delay": { "value": 0, "unit": "minutes" }, "repeat": { "every": 0, "unit": "days" }, "maxRetries": 3, "templates": [] }, "whatsapp": { "enabled": false, "delay": { "value": 0, "unit": "minutes" }, "repeat": { "every": 0, "unit": "days" }, "maxRetries": 3, "templates": [] }, "aiMode": "suggest", "aiWait": { "value": 30, "unit": "minutes" }, "aiInstructions": null, "spamCheck": true, "platforms": [], "reviewsSummary": false } })],
            handler: handler(settings_copy),
            ..Tool::default()
        }),
        // reputation.layout.get
        record_tool(Tool {
            name: "reputation.layout.get",
            title: "Read my Reputation layout",
            description: "Your own layout of Reputation here: the Overview's sections in your order and those you hid, and whether you skipped the Overview's and the Video testimonials page's get-started cards.",
            input: z::object([]),
            output: z::object([("sections", z::array(z::enumeration(&["reviews", "responses", "requests", "video-testimonials", "review-widgets", "qr-scans", "listings"]))), ("hidden", z::array(z::enumeration(&["reviews", "responses", "requests", "video-testimonials", "review-widgets", "qr-scans", "listings"]))), ("getStartedSkipped", z::boolean()), ("videoGetStartedSkipped", z::boolean())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A User's own layout.") },
            examples: vec![json!({  })],
            handler: handler(layout_get),
            ..Tool::default()
        }),
        // reputation.layout.set
        record_tool(Tool {
            name: "reputation.layout.set",
            title: "Change my Reputation layout",
            description: "Changes your own layout of Reputation here: the Overview's sections in your order (sections, every one you name in order, the rest after), those you hide (hidden), and whether you skipped the Overview's or the Video testimonials page's get-started card.",
            input: z::object([("sections", z::array(z::enumeration(&["reviews", "responses", "requests", "video-testimonials", "review-widgets", "qr-scans", "listings"])).max(7).optional()), ("hidden", z::array(z::enumeration(&["reviews", "responses", "requests", "video-testimonials", "review-widgets", "qr-scans", "listings"])).max(7).optional()), ("getStartedSkipped", z::boolean().optional()), ("videoGetStartedSkipped", z::boolean().optional())]),
            output: z::object([("sections", z::array(z::enumeration(&["reviews", "responses", "requests", "video-testimonials", "review-widgets", "qr-scans", "listings"]))), ("hidden", z::array(z::enumeration(&["reviews", "responses", "requests", "video-testimonials", "review-widgets", "qr-scans", "listings"]))), ("getStartedSkipped", z::boolean()), ("videoGetStartedSkipped", z::boolean())]),
            tables: vec!["reputation_layouts"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A User's own layout.") },
            examples: vec![json!({ "sections": ["requests", "reviews"], "hidden": ["listings"] }), json!({ "getStartedSkipped": true }), json!({ "videoGetStartedSkipped": true })],
            handler: handler(layout_set),
            ..Tool::default()
        }),
    ]
}

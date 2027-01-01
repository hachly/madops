// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, database_now};
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, same_value};
use madops_base::record::schemas::list_param;
use madops_base::record::util::{EXAMPLE_ID, iso};
use madops_base::record::{Place, configuration, db_of, invalid, not_found, place_of, record_tool};
use madops_base::seams::declared::Done;
use madops_base::seams::declared::conversations::{TemplateAsk, TemplateForReview, TemplateStatus, channel_provider_for};
use madops_base::shared::js::trim;
use madops_base::shared::templates::{TemplateCard, card_matches, template_card, template_list_input_with, text_preview};
use madops_base::shared::whatsapp::is_whatsapp_language;
use madops_base::shared::words::name_fallback;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, UndoRule, handler, WhenPaused};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::deps::deps_of;
use crate::objects::{TEMPLATE, change_object, load_object, log_object};
use crate::schemas::{button, card, header, id, template, variable};
use crate::store::MODULE;
use crate::tools::channels::{account_key, channel_account_row, json_map, reports_for};
use crate::util::{Row, get, id_of, jp, one_of, p, rows_of, s, str_of, text};
use madops_base::json::string_of as given;

const SUBMITTED: &str = "whatsapp-templates.submitted";

fn place_ids(place: &Place) -> [madops_base::db::Param; 2] {
    [p(place.sub_account_id.as_str()), p(place.account_id.as_str())]
}

fn or_empty(value: &Value) -> Value {
    if value.is_null() { json!([]) } else { value.clone() }
}

fn template_out(row: &Row) -> Value {
    let category = get(row, "category");
    let purpose = if category.as_str() == Some("marketing") { "marketing".to_owned() } else { format!("informational:{}", str_of(category)) };
    json!({
        "id": id_of(row),
        "channelAccountId": s(row, "channel_account_id"),
        "name": s(row, "name"),
        "category": category,
        "purpose": purpose,
        "language": s(row, "language"),
        "nameFallback": name_fallback(&s(row, "language")),
        "status": get(row, "status"),
        "rejectionReason": get(row, "rejection_reason"),
        "categoryChanged": madops_base::js::truthy(get(row, "category_changed")),
        "header": get(row, "header"),
        "body": s(row, "body"),
        "variables": or_empty(get(row, "variables")),
        "buttons": or_empty(get(row, "buttons")),
        "cards": or_empty(get(row, "cards")),
    })
}

fn row_card(row: &Row) -> TemplateCard {
    TemplateCard {
        id: id_of(row),
        kind: "whatsapp".to_owned(),
        name: s(row, "name"),
        description: None,
        category: Some(s(row, "category")),
        tags: vec![s(row, "language"), s(row, "status")],
        source: "saved".to_owned(),
        updated_at: iso(get(row, "created_at")),
        preview: text_preview(Some(&s(row, "body"))),
        saved: None,
    }
}

static USED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{[\s\x{FEFF}]*([A-Za-z0-9_]+)[\s\x{FEFF}]*\}\}").expect("variable pattern"));

fn check_values(body: &str, variables: &[Value], cards: Option<&[Value]>) -> Result<(), Error> {
    let mut used: Vec<String> = Vec::new();
    for found in USED.captures_iter(body) {
        let name = found.get(1).map_or("", |m| m.as_str()).to_owned();
        if !used.contains(&name) {
            used.push(name);
        }
    }
    for name in &used {
        if !variables.iter().any(|v| v.get("name").and_then(Value::as_str) == Some(name.as_str())) {
            return Err(invalid("variables", format!("The body uses {{{{{name}}}}}, which is not among the variables; add it with a sample value.")).into());
        }
    }
    for (i, v) in variables.iter().enumerate() {
        let blank = v.get("sample").and_then(Value::as_str).is_none_or(|sample| trim(sample).is_empty());
        if blank {
            let name = v.get("name").map(str_of).unwrap_or_default();
            return Err(invalid(&format!("variables.{i}.sample"), format!("The variable {{{{{name}}}}} has no sample value; the provider's review needs one.")).into());
        }
    }
    if let Some(cards) = cards.filter(|c| !c.is_empty()) {
        if cards.len() < 2 || cards.len() > 10 {
            return Err(invalid("cards", format!("A carousel has 2 to 10 cards, not {}.", cards.len())).into());
        }
        let layout = |c: &Value| -> Vec<Value> { c.get("buttons").and_then(Value::as_array).map_or_else(Vec::new, |b| b.iter().map(|b| b.get("kind").cloned().unwrap_or(Value::Null)).collect()) };
        let first = layout(&cards[0]);
        if cards.iter().any(|c| layout(c) != first) {
            return Err(invalid("cards", "Every card needs the same buttons, in the same order.").into());
        }
    }
    Ok(())
}

async fn name_free(db: &Db, place: &Place, account_id: &str, name: &str, language: &str) -> Result<(), Error> {
    let [sub, account] = place_ids(place);
    let clash = one_of(
        db,
        "SELECT 1 FROM whatsapp_templates WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND name = $4 AND language = $5 AND deleted_at IS NULL",
        &[sub, account, p(account_id), p(name), p(language)],
    )
    .await?;
    if clash.is_some() {
        return Err(invalid("name", format!("The name {name} is taken on this WhatsApp number in {language}.")).into());
    }
    Ok(())
}

fn submitted(ctx: &Ctx, row: &Row) {
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(TEMPLATE.kind.to_owned()),
        record_id: Some(id_of(row)),
        ..BusinessEventInput::new(SUBMITTED, json_map(json!({ "templateId": id_of(row), "channelAccountId": s(row, "channel_account_id"), "name": s(row, "name") })))
    });
}

fn list_of(input: &Value, key: &str) -> Option<Vec<Value>> {
    input.get(key).and_then(Value::as_array).cloned()
}

fn categories() -> z::Schema {
    z::enumeration(&["utility", "marketing", "authentication"])
}

fn values() -> Vec<(&'static str, z::Schema)> {
    vec![
        ("name", z::string().regex("^[a-z0-9_]+$", None).max(512.0)),
        ("category", categories()),
        (
            "language",
            z::string()
                .min(2.0)
                .max(15.0)
                .super_refine(|code, ctx| {
                    let code = code.as_str().unwrap_or("");
                    if !is_whatsapp_language(code) {
                        ctx.add_issue(z::Issue::custom(format!(
                            "WhatsApp has no template language \"{code}\": use its code, such as ka for Georgian, en_GB for English (UK), de for German or pt_PT for Portuguese (Portugal)."
                        )));
                    }
                })
                .default(json!("en")),
        ),
        ("header", header().optional()),
        ("body", z::string().min(1.0).max(1024.0)),
        ("variables", z::array(variable()).max(20.0).default(json!([]))),
        ("buttons", z::array(button()).max(10.0).default(json!([]))),
        ("cards", z::array(card()).max(10.0).optional()),
    ]
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let account = channel_account_row(db, &place, &given(&input, "channelAccountId").unwrap_or_default(), false).await?;
    if s(&account, "channel") != "whatsapp" {
        return Err(invalid("channelAccountId", format!("{} is not a WhatsApp number.", s(&account, "name"))).into());
    }
    let body = given(&input, "body").unwrap_or_default();
    let variables = list_of(&input, "variables").unwrap_or_default();
    let cards = list_of(&input, "cards");
    check_values(&body, &variables, cards.as_deref())?;
    let name = given(&input, "name").unwrap_or_default();
    let language = given(&input, "language").unwrap_or_default();
    name_free(db, &place, &id_of(&account), &name, &language).await?;
    let submit = input.get("submit") == Some(&Value::Bool(true));
    let header = match input.get("header") {
        Some(h) if madops_base::js::truthy(h) => jp(h),
        _ => madops_base::db::Param::Null,
    };
    let [sub, acct] = place_ids(&place);
    let row = one_of(
        db,
        "INSERT INTO whatsapp_templates (sub_account_id, account_id, id, channel_account_id, name, category, language, status, header, body, variables, buttons, cards)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9::jsonb, $10, $11::jsonb, $12::jsonb, $13::jsonb) RETURNING *",
        &[
            sub,
            acct,
            p(new_id()),
            p(id_of(&account)),
            p(name.as_str()),
            p(given(&input, "category").unwrap_or_default()),
            p(language.as_str()),
            p(if submit { "pending" } else { "draft" }),
            header,
            p(body.as_str()),
            jp(&json!(variables)),
            jp(&or_empty(input.get("buttons").unwrap_or(&Value::Null))),
            jp(&json!(cards.unwrap_or_default())),
        ],
    )
    .await?
    .ok_or_else(|| Error::other("a new template came back empty"))?;
    log_object(&ctx, &TEMPLATE, None, &row);
    if submit {
        submitted(&ctx, &row);
    }
    Ok(template_out(&row))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = load_object(db, &place, &TEMPLATE, &given(&input, "id").unwrap_or_default(), true).await?;
    let Some(row) = row.filter(|r| get(r, "deleted_at").is_null()) else { return Err(not_found().into()) };
    let current = s(&row, "status");
    if current != "draft" && current != "rejected" && current != "pending" {
        return Err(invalid("id", format!("This template is {current}; only a draft, rejected or pending template can be changed. Add a new one instead.")).into());
    }
    let body = given(&input, "body").unwrap_or_else(|| s(&row, "body"));
    let variables = list_of(&input, "variables").unwrap_or_else(|| get(&row, "variables").as_array().cloned().unwrap_or_default());
    check_values(&body, &variables, None)?;
    let mut set = Map::new();
    if let Some(new_body) = input.get("body") {
        if new_body != get(&row, "body") {
            set.insert("body".into(), new_body.clone());
        }
    }
    for (key, column) in [("variables", "variables"), ("buttons", "buttons"), ("header", "header")] {
        if let Some(value) = input.get(key) {
            set.insert(column.into(), value.clone());
        }
    }
    let status = if input.get("submit") == Some(&Value::Bool(true)) { "pending".to_owned() } else { current.clone() };
    if get(&row, "status").as_str() != Some(status.as_str()) {
        set.insert("status".into(), json!(status));
        set.insert("rejection_reason".into(), Value::Null);
    }
    let same = set.iter().all(|(column, value)| same_value(get(&row, column), value));
    if set.is_empty() || same {
        return Ok(kept(&ctx, template_out(&row)));
    }
    let after = change_object(&ctx, db, &place, &TEMPLATE, &row, &set).await?;
    if status == "pending" {
        submitted(&ctx, &after);
    }
    Ok(template_out(&after))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = load_object(db, &place, &TEMPLATE, &given(&input, "id").unwrap_or_default(), true).await?;
    let Some(row) = row.filter(|r| get(r, "deleted_at").is_null()) else { return Err(not_found().into()) };
    let mut set = Map::new();
    set.insert("deleted_at".into(), json!(iso_ms(database_now(db).await?)));
    Ok(template_out(&change_object(&ctx, db, &place, &TEMPLATE, &row, &set).await?))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let statuses = list_of(&input, "status").map(|l| l.iter().map(str_of).collect::<Vec<_>>());
    let [sub, account] = place_ids(&place);
    let found = rows_of(
        db,
        "SELECT * FROM whatsapp_templates WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND ($3::uuid IS NULL OR channel_account_id = $3)
           AND ($4::text[] IS NULL OR status = ANY ($4::text[])) ORDER BY name, language, id",
        &[sub, account, p(given(&input, "channelAccountId")), statuses.as_ref().map_or(madops_base::db::Param::Null, |l| crate::util::arr(l))],
    )
    .await?;
    let query = given(&input, "query");
    let category = given(&input, "category");
    let source = given(&input, "source");
    let mut templates = Vec::new();
    let mut cards = Vec::new();
    for row in &found {
        let card = row_card(row);
        if card_matches(&card, query.as_deref(), category.as_deref(), source.as_deref()) {
            templates.push(template_out(row));
            cards.push(serde_json::to_value(&card).map_err(|e| Error::other(e.to_string()))?);
        }
    }
    Ok(json!({ "templates": templates, "cards": cards, "nextCursor": null }))
}

async fn review(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let account = channel_account_row(db, &place, &given(&input, "channelAccountId").unwrap_or_default(), false).await?;
    if !reports_for(db, &place, &ctx, &account).await? {
        return Err(not_found().into());
    }
    let outcome = given(&input, "outcome").unwrap_or_default();
    let reason = given(&input, "reason");
    let category = given(&input, "category");
    if (outcome == "rejected" || outcome == "paused") && reason.is_none() {
        return Err(invalid("reason", format!("A {outcome} review needs the provider's reason.")).into());
    }
    if outcome == "category-changed" && category.is_none() {
        return Err(invalid("category", "A change of category needs the new category.").into());
    }
    let name = given(&input, "name").unwrap_or_default();
    let language = given(&input, "language").unwrap_or_default();
    let [sub, acct] = place_ids(&place);
    let row = one_of(
        db,
        "SELECT * FROM whatsapp_templates WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND name = $4 AND language = $5 AND deleted_at IS NULL FOR UPDATE",
        &[sub, acct, p(id_of(&account)), p(name.as_str()), p(language.as_str())],
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    let mut set = Map::new();
    match outcome.as_str() {
        "approved" => {
            set.insert("status".into(), json!("approved"));
            set.insert("rejection_reason".into(), Value::Null);
        }
        "rejected" | "paused" => {
            set.insert("status".into(), json!(outcome));
            set.insert("rejection_reason".into(), json!(reason));
        }
        _ => {
            let changed = category.as_deref() != get(&row, "category").as_str() || madops_base::js::truthy(get(&row, "category_changed"));
            set.insert("category".into(), json!(category));
            set.insert("category_changed".into(), json!(changed));
        }
    }
    if set.iter().all(|(column, value)| same_value(get(&row, column), value)) {
        return Ok(template_out(&row));
    }
    let after = change_object(&ctx, db, &place, &TEMPLATE, &row, &set).await?;
    ctx.activity.event(BusinessEventInput::new(
        "whatsapp-templates.reviewed",
        json_map(json!({ "templateId": id_of(&row), "channelAccountId": id_of(&account), "name": name, "outcome": outcome, "reason": reason, "category": s(&after, "category") })),
    ));
    Ok(template_out(&after))
}

fn parsed<T: serde::de::DeserializeOwned + Default>(value: &Value) -> T {
    if value.is_null() { T::default() } else { serde_json::from_value(value.clone()).unwrap_or_default() }
}

async fn submit(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = match (given(&input, "recordKind"), given(&input, "recordId")) {
        (Some(kind), Some(record_id)) if kind == TEMPLATE.kind => load_object(db, &place, &TEMPLATE, &record_id, true).await?,
        _ => None,
    };
    let row = match row {
        Some(r) if get(&r, "deleted_at").is_null() && s(&r, "status") == "pending" => r,
        other => return Ok(kept(&ctx, json!({ "status": other.as_ref().map_or_else(|| "gone".to_owned(), |r| s(r, "status")) }))),
    };
    let [sub, acct] = place_ids(&place);
    let account = one_of(db, "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[sub, acct, crate::util::pv(get(&row, "channel_account_id"))]).await?;
    let provider = match &account {
        Some(account) if deps.can("whatsapp", "submitTemplate").await? => channel_provider_for(&deps.providers().await?, "whatsapp", &s(account, "sub_account_id")),
        _ => None,
    };
    let (Some(account), Some(provider)) = (account.filter(|a| get(a, "deleted_at").is_null()), provider) else {
        return Ok(kept(&ctx, json!({ "status": "pending" })));
    };
    let key = account_key(db, &account).await?;
    let request = TemplateAsk {
        account: text(&account, "external_id").unwrap_or_default(),
        key,
        template: TemplateForReview {
            name: s(&row, "name"),
            language: s(&row, "language"),
            category: s(&row, "category"),
            header: if get(&row, "header").is_null() { None } else { serde_json::from_value(get(&row, "header").clone()).ok() },
            body: s(&row, "body"),
            variables: parsed(get(&row, "variables")),
            buttons: parsed(get(&row, "buttons")),
            cards: parsed(get(&row, "cards")),
        },
    };
    let Some(answer) = provider.submit_template(&request).await else { return Ok(kept(&ctx, json!({ "status": "pending" }))) };
    let (status, reason) = match answer? {
        Done::Not(refused) => ("rejected", Some(refused.reason)),
        Done::Ok(reviewed) => match reviewed.status {
            TemplateStatus::Pending => return Ok(kept(&ctx, json!({ "status": "pending" }))),
            TemplateStatus::Approved => ("approved", reviewed.reason),
            TemplateStatus::Rejected => ("rejected", reviewed.reason),
        },
    };
    let mut set = Map::new();
    set.insert("status".into(), json!(status));
    set.insert("rejection_reason".into(), if status == "rejected" { json!(reason) } else { Value::Null });
    let after = change_object(&ctx, db, &place, &TEMPLATE, &row, &set).await?;
    ctx.activity.event(BusinessEventInput::new(
        "whatsapp-templates.reviewed",
        json_map(json!({ "templateId": id_of(&row), "channelAccountId": s(&row, "channel_account_id"), "name": s(&row, "name"), "outcome": status, "reason": reason, "category": s(&after, "category") })),
    ));
    Ok(json!({ "status": s(&after, "status") }))
}

fn settings() -> Permission {
    Permission { module: MODULE, action: RoleAction::ManageSettings }
}

fn not_undone() -> UndoRule {
    UndoRule::none("A template's review is the provider's decision; a later review changes it.")
}

#[allow(clippy::too_many_lines)]
pub fn tools() -> Vec<Tool> {
    let mut create_input = vec![("channelAccountId", id())];
    create_input.extend(values());
    create_input.push(("submit", z::boolean().default(json!(true))));
    vec![
        record_tool(Tool {
            name: "whatsapp-templates.create",
            title: "Add a WhatsApp template",
            description: "Adds a message template to a WhatsApp number and, unless submit is false, sends it for the provider's review. language is Meta's code for it (ka for Georgian, en_GB, de, fr, pt_PT and so on); a name can have one template per language. Every variable needs a sample value. Its category sets its Purpose (marketing, or informational) and what Meta charges for each delivered one in the person's country.",
            input: z::object(create_input),
            output: template(),
            tables: vec!["whatsapp_templates"],
            action_class: ActionClass::Reversible,
            permission: settings(),
            copy: configuration(),
            examples: vec![
                json!({ "channelAccountId": EXAMPLE_ID, "name": "order_ready", "category": "utility", "body": "Hi {{1}}, your order is ready", "variables": [{ "name": "1", "sample": "Ada" }] }),
                json!({ "channelAccountId": EXAMPLE_ID, "name": "order_ready", "category": "utility", "language": "ka", "body": "გამარჯობა {{1}}, თქვენი შეკვეთა მზადაა", "variables": [{ "name": "1", "sample": "ნინო" }] }),
            ],
            handler: handler(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "whatsapp-templates.update",
            title: "Change a WhatsApp template",
            description: "Changes a draft or rejected template, or one still under review (the new version goes for review instead); submit sends it for review again.",
            input: z::object([
                ("id", id()),
                ("body", z::string().min(1.0).max(1024.0).optional()),
                ("variables", z::array(variable()).max(20.0).optional()),
                ("buttons", z::array(button()).max(10.0).optional()),
                ("header", header().optional()),
                ("submit", z::boolean().default(json!(true))),
            ]),
            output: template(),
            tables: vec!["whatsapp_templates"],
            action_class: ActionClass::Reversible,
            permission: settings(),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "body": "Hello {{1}}, your order is ready", "variables": [{ "name": "1", "sample": "Ada" }] })],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "whatsapp-templates.delete",
            title: "Delete a WhatsApp template",
            description: "Deletes a template. Undo brings it back with its review status.",
            input: z::object([("id", id())]),
            output: template(),
            tables: vec!["whatsapp_templates"],
            action_class: ActionClass::Reversible,
            takes_away: TakesAway::Yes,
            permission: settings(),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "whatsapp-templates.list",
            title: "List WhatsApp templates",
            description: "The Sub-account's WhatsApp templates, optionally of one number and in chosen review statuses, also as template cards (cards: category is utility, marketing or authentication; tags its language and review status).",
            input: template_list_input_with([("channelAccountId", id().optional()), ("status", list_param(z::string()).optional())]),
            output: z::object([("templates", z::array(template())), ("cards", z::array(template_card())), ("nextCursor", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            copy: configuration(),
            examples: vec![json!({}), json!({ "status": ["approved"] })],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "whatsapp-templates.review.report",
            title: "Report a template's review",
            description: "The provider's review of a submitted template, or its later change of category or pause, as the provider's signed event reports it. The template's status, reason and Purpose follow: a move to marketing makes its Purpose marketing and marks it as changed.",
            input: z::object([
                ("channelAccountId", id()),
                ("name", z::string().min(1.0)),
                ("language", z::string().default(json!("en"))),
                ("outcome", z::enumeration(&["approved", "rejected", "paused", "category-changed"])),
                ("reason", z::string().trim().min(1.0).optional()),
                ("category", categories().optional()),
            ]),
            output: template(),
            tables: vec!["whatsapp_templates"],
            action_class: ActionClass::Compensatable,
            undo: not_undone(),
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            principals: vec![PrincipalKind::Provider],
            examples: vec![json!({ "channelAccountId": EXAMPLE_ID, "name": "order_ready", "outcome": "approved" })],
            handler: handler(review),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "whatsapp-templates.submit",
            title: "Send a template for the provider's review",
            description: "The platform's own job: a WhatsApp template someone sent for review goes to the provider, with its number's own token. A refusal at once marks it rejected with the provider's reason; the provider's later decision comes as its signed event.",
            input: event_job_input(),
            output: z::object([("status", z::string())]),
            tables: vec!["whatsapp_templates"],
            action_class: ActionClass::Compensatable,
            undo: not_undone(),
            permission: settings(),
            principals: vec![PrincipalKind::System],
            on_events: vec![SUBMITTED],
            when_paused: Some(WhenPaused::Hold),
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": SUBMITTED, "recordKind": TEMPLATE.kind, "recordId": EXAMPLE_ID })],
            handler: handler(submit),
            ..Tool::default()
        }),
    ]
}

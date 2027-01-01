// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, js_number, same_value};
use madops_base::record::{EXAMPLE_ID, changed, db_of, not_found, one, place_of, record_tool, text};
use madops_base::shared::js::trim;
use madops_base::shared::url::{WEB_SCHEMES, safe_url};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, TakesAway, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::schemas::{affiliate_program, commission_input, duration, id, level, rate_step};
use crate::store::{
    MODULE, PROGRAM_KIND, ProgramRow, ProgramState, change_program, insert_program, js_round, list_programs, load_program, num, number_value, program_state_of, strings, unique, with_place,
};

pub const PROGRAM_COPY: CopyRule = CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A program names its own Sub-account's products and Offers and pays its own Contacts.") };

pub struct Problem {
    pub path: String,
    pub message: String,
}

pub fn refuse(problems: &[Problem]) -> Error {
    let message = problems.iter().map(|p| p.message.as_str()).collect::<Vec<_>>().join(" ");
    let message = if message.is_empty() { "Not valid.".to_owned() } else { message };
    ToolError::new(ErrorCode::InvalidInput, message).with_fields(problems.iter().map(|p| FieldProblem { path: p.path.clone(), message: p.message.clone() }).collect()).into()
}

fn problem(problems: &mut Vec<Problem>, path: impl Into<String>, message: impl Into<String>) {
    problems.push(Problem { path: path.into(), message: message.into() });
}

fn bps_of(percent: f64, path: &str, problems: &mut Vec<Problem>) -> f64 {
    if percent > 100.0 {
        problem(problems, path, format!("A percentage commission is at most 100%; {}% is more.", js_number(percent)));
    }
    let bps = js_round(percent * 100.0);
    if (bps - percent * 100.0).abs() > 1e-6 {
        problem(problems, path, "A percentage has at most two decimals, such as 12.5.");
    }
    bps
}

fn percent_of(bps: &Value) -> Value {
    number_value(num(bps) / 100.0)
}

fn name_schema() -> Schema {
    z::string().trim().min(1).max(200)
}

fn ids_schema() -> Schema {
    z::array(id()).max(500)
}

fn referral_window_schema() -> Schema {
    z::number().int().min(1).max(365)
}

fn landing_url_schema() -> Schema {
    z::string().max(2048).nullable()
}

fn waiting_days_schema() -> Schema {
    z::number().int().min(0).max(365)
}

fn levels_schema() -> Schema {
    z::array(level()).max(9)
}

fn rate_steps_schema() -> Schema {
    z::array(rate_step()).max(20)
}

fn get<'a>(input: &'a Value, key: &str) -> Option<&'a Value> {
    input.get(key)
}

fn state_from(input: &Value, before: Option<&ProgramState>) -> Result<ProgramState, Error> {
    let mut problems: Vec<Problem> = Vec::new();
    let commission = if let Some(c) = get(input, "commission") {
        let per = c.get("per").and_then(Value::as_str).unwrap_or("sale").to_owned();
        if c.get("type").and_then(Value::as_str) == Some("percent") {
            if c.get("percent").is_none() {
                problem(&mut problems, "commission.percent", "Give the percentage the program pays.");
            }
            let bps = bps_of(c.get("percent").map_or(0.0, num), "commission.percent", &mut problems);
            json!({ "type": "percent", "bps": number_value(bps), "per": per })
        } else {
            let amount = c.get("amount");
            if amount.is_none_or(|a| num(a.get("amountMicros").unwrap_or(&Value::Null)) <= 0.0) {
                problem(&mut problems, "commission.amount", "Give the fixed amount the program pays, more than zero.");
            }
            json!({
                "type": "fixed",
                "amountMicros": number_value(amount.and_then(|a| a.get("amountMicros")).map_or(0.0, num)),
                "currency": amount.and_then(|a| a.get("currency")).and_then(Value::as_str).unwrap_or("USD"),
                "per": per,
            })
        }
    } else if let Some(before) = before {
        before.commission.clone()
    } else {
        problem(&mut problems, "commission", "Choose the commission: a percentage or a fixed amount.");
        json!({ "type": "percent", "bps": 0, "per": "sale" })
    };
    let duration = if let Some(d) = get(input, "duration") {
        let kind = d.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind == "months" {
            if d.get("months").is_none() {
                problem(&mut problems, "duration.months", "Give how many months commissions last.");
            }
            json!({ "kind": "months", "months": number_value(d.get("months").map_or(1.0, num)) })
        } else {
            json!({ "kind": kind })
        }
    } else {
        before.map_or_else(|| json!({ "kind": "lifetime" }), |b| b.duration.clone())
    };
    let mut landing_url = before.and_then(|b| b.landing_url.clone());
    if let Some(given) = get(input, "landingUrl") {
        match given.as_str() {
            None => landing_url = None,
            Some(raw) if trim(raw).is_empty() => landing_url = None,
            Some(raw) => match safe_url(raw, WEB_SCHEMES) {
                None => problem(&mut problems, "landingUrl", "The landing page is an http or https address."),
                Some(url) => landing_url = Some(url),
            },
        }
    }
    let levels = match get(input, "levels").and_then(Value::as_array) {
        Some(levels) => Value::Array(
            levels.iter().enumerate().map(|(n, l)| json!({ "bps": number_value(bps_of(l.get("percent").map_or(0.0, num), &format!("levels.{n}.percent"), &mut problems)) })).collect(),
        ),
        None => before.map_or_else(|| json!([]), |b| b.levels.clone()),
    };
    let rate_steps = match get(input, "rateSteps").and_then(Value::as_array) {
        Some(steps) => {
            let mut sorted = steps.clone();
            sorted.sort_by(|a, b| num(a.get("afterSales").unwrap_or(&Value::Null)).total_cmp(&num(b.get("afterSales").unwrap_or(&Value::Null))));
            Value::Array(
                sorted
                    .iter()
                    .enumerate()
                    .map(|(n, s)| {
                        json!({
                            "afterSales": number_value(s.get("afterSales").map_or(0.0, num)),
                            "bps": number_value(bps_of(s.get("percent").map_or(0.0, num), &format!("rateSteps.{n}.percent"), &mut problems)),
                        })
                    })
                    .collect(),
            )
        }
        None => before.map_or_else(|| json!([]), |b| b.rate_steps.clone()),
    };
    let commission_type = commission.get("type").and_then(Value::as_str).unwrap_or("");
    if rate_steps.as_array().is_some_and(|s| !s.is_empty()) && commission_type != "percent" {
        problem(&mut problems, "rateSteps", "Rates that rise after a number of sales need a percentage commission.");
    }
    if commission_type == "percent" && commission.get("per").and_then(Value::as_str) == Some("contact") {
        problem(&mut problems, "commission.per", "A commission per new Contact is a fixed amount: a percentage needs a sale.");
    }
    let name = get(input, "name").and_then(Value::as_str).map(str::to_owned).or_else(|| before.map(|b| b.name.clone()));
    if name.is_none() {
        problem(&mut problems, "name", "Name the program.");
    }
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let product_ids = get(input, "productIds").map(strings).or_else(|| before.map(|b| b.product_ids.clone())).unwrap_or_default();
    let offer_ids = get(input, "offerIds").map(strings).or_else(|| before.map(|b| b.offer_ids.clone())).unwrap_or_default();
    Ok(ProgramState {
        name: name.unwrap_or_default(),
        product_ids: unique(product_ids),
        offer_ids: unique(offer_ids),
        commission,
        duration,
        referral_window_days: get(input, "referralWindowDays").map(crate::store::int).or_else(|| before.map(|b| b.referral_window_days)).unwrap_or(30),
        landing_url,
        waiting_days: get(input, "waitingDays").map(crate::store::int).or_else(|| before.map(|b| b.waiting_days)).unwrap_or(30),
        levels,
        rate_steps,
        deleted_at: before.and_then(|b| b.deleted_at.clone()),
    })
}

pub(super) fn commission_terms(row: &ProgramRow) -> Value {
    let c = &row.commission;
    let field = |k: &str| c.get(k).cloned().unwrap_or(Value::Null);
    if row.commission_type() == "percent" {
        json!({ "type": "percent", "percent": percent_of(&field("bps")), "amount": null, "per": field("per") })
    } else {
        json!({ "type": "fixed", "percent": null, "amount": { "amountMicros": field("amountMicros"), "currency": field("currency") }, "per": field("per") })
    }
}

pub async fn program_out(ctx: &Ctx, row: &ProgramRow) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let count = one(
        db_of(ctx)?,
        "SELECT count(*)::int AS n FROM affiliates WHERE sub_account_id = $1 AND account_id = $2 AND program_id = $3 AND status <> 'removed'",
        &with_place(&place, vec![text(&row.id)]),
    )
    .await?;
    let field = |v: &Value, k: &str| v.get(k).cloned().unwrap_or(Value::Null);
    let kind = row.duration_kind();
    Ok(json!({
        "id": row.id,
        "name": row.name,
        "productIds": row.product_ids,
        "offerIds": row.offer_ids,
        "commission": commission_terms(row),
        "duration": { "kind": kind, "months": if kind == "months" { field(&row.duration, "months") } else { Value::Null } },
        "referralWindowDays": row.referral_window_days,
        "landingUrl": row.landing_url,
        "waitingDays": row.waiting_days,
        "levels": row.levels().iter().map(|l| json!({ "percent": percent_of(&field(l, "bps")) })).collect::<Vec<_>>(),
        "rateSteps": row.rate_steps().iter().map(|s| json!({ "afterSales": field(s, "afterSales"), "percent": percent_of(&field(s, "bps")) })).collect::<Vec<_>>(),
        "affiliates": count.and_then(|r| r.i64("n")).unwrap_or(0),
        "createdAt": row.created_at,
    }))
}

fn input_id(input: &Value) -> &str {
    input.get("id").and_then(Value::as_str).unwrap_or("")
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let state = state_from(&input, None)?;
    let id = new_id();
    let row = insert_program(db, &place, &id, &state, &iso_ms(ctx.now())).await?;
    changed(&ctx, PROGRAM_KIND, &id, None, (&state.to_json(), row.version()));
    program_out(&ctx, &row).await
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = load_program(db, &place, input_id(&input), true).await?;
    let Some(row) = row.filter(|r| r.deleted_at.is_none()) else { return Err(not_found().into()) };
    let before = program_state_of(&row);
    let next = state_from(&input, Some(&before))?;
    if same_value(&next.to_json(), &before.to_json()) {
        let out = program_out(&ctx, &row).await?;
        return Ok(kept(&ctx, out));
    }
    change_program(&ctx, db, &place, &row, &next, &iso_ms(ctx.now())).await?;
    let fresh = load_program(db, &place, &row.id, false).await?.ok_or_else(|| Error::other(format!("program {} vanished during the call", row.id)))?;
    program_out(&ctx, &fresh).await
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = load_program(db, &place, input_id(&input), true).await?;
    let Some(row) = row.filter(|r| r.deleted_at.is_none()) else { return Err(not_found().into()) };
    let now = iso_ms(ctx.now());
    let next = ProgramState { deleted_at: Some(now.clone()), ..program_state_of(&row) };
    change_program(&ctx, db, &place, &row, &next, &now).await?;
    let fresh = load_program(db, &place, &row.id, false).await?.ok_or_else(|| Error::other(format!("program {} vanished during the call", row.id)))?;
    program_out(&ctx, &fresh).await
}

async fn hold(input: Value, ctx: Ctx) -> Result<Value, Error> {
    load_program(db_of(&ctx)?, &place_of(&ctx.tenant)?, input_id(&input), true).await?;
    Ok(json!({}))
}

async fn get_one(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = load_program(db_of(&ctx)?, &place_of(&ctx.tenant)?, input_id(&input), false).await?;
    let Some(row) = row.filter(|r| r.deleted_at.is_none()) else { return Err(not_found().into()) };
    program_out(&ctx, &row).await
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = list_programs(db_of(&ctx)?, &place_of(&ctx.tenant)?).await?;
    let mut programs = Vec::new();
    for row in &found {
        programs.push(program_out(&ctx, row).await?);
    }
    Ok(json!({ "programs": programs }))
}

pub fn tools() -> Vec<Tool> {
    let create = record_tool(Tool {
        name: "affiliate-programs.create",
        title: "Set up an affiliate program",
        description: "Sets up an affiliate program: the products or Offers it pays on (none named pays on every sale), the commission as a percentage (at most 100%) or a fixed amount per sale or per new Contact, how long commissions last (the first payment, a number of months, or as long as the customer pays), the referral window, the landing page, the days a commission waits before it can be paid (longer than the refund window, 30 by default), shares paid to the recruiters above (levels) and rates that rise after a number of sales (rateSteps).",
        input: z::object([
            ("name", name_schema()),
            ("productIds", ids_schema().optional()),
            ("offerIds", ids_schema().optional()),
            ("commission", commission_input()),
            ("duration", duration().optional()),
            ("referralWindowDays", referral_window_schema().optional()),
            ("landingUrl", z::string().max(2048).optional()),
            ("waitingDays", waiting_days_schema().optional()),
            ("levels", levels_schema().optional()),
            ("rateSteps", rate_steps_schema().optional()),
        ]),
        output: affiliate_program(),
        tables: vec!["affiliate_programs"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::ManageSettings },
        copy: PROGRAM_COPY,
        examples: vec![json!({ "name": "Partners", "productIds": [EXAMPLE_ID], "commission": { "type": "percent", "percent": 20 }, "duration": { "kind": "months", "months": 12 }, "referralWindowDays": 30 })],
        handler: handler(create),
        ..Tool::default()
    });
    let update = record_tool(Tool {
        name: "affiliate-programs.update",
        title: "Change an affiliate program",
        description: "Changes an affiliate program's products, commission, duration, referral window, landing page, waiting period, levels or rising rates. Changes apply to new commissions only; earlier ones keep their rate. Undo puts it back.",
        input: z::object([
            ("id", id()),
            ("name", name_schema().optional()),
            ("productIds", ids_schema().optional()),
            ("offerIds", ids_schema().optional()),
            ("commission", commission_input().optional()),
            ("duration", duration().optional()),
            ("referralWindowDays", referral_window_schema().optional()),
            ("landingUrl", landing_url_schema().optional()),
            ("waitingDays", waiting_days_schema().optional()),
            ("levels", levels_schema().optional()),
            ("rateSteps", rate_steps_schema().optional()),
        ]),
        output: affiliate_program(),
        tables: vec!["affiliate_programs"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::ManageSettings },
        copy: PROGRAM_COPY,
        examples: vec![json!({ "id": EXAMPLE_ID, "commission": { "type": "percent", "percent": 25 } }), json!({ "id": EXAMPLE_ID, "levels": [{ "percent": 5 }] })],
        handler: handler(update),
        ..Tool::default()
    });
    let remove = record_tool(Tool {
        name: "affiliate-programs.delete",
        title: "Delete an affiliate program",
        description: "Deletes an affiliate program: its links and coupons credit nothing new, and the commissions its affiliates earned stay owed. Undo brings it back.",
        input: z::object([("id", id())]),
        output: affiliate_program(),
        tables: vec!["affiliate_programs"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: Permission { module: MODULE, action: RoleAction::ManageSettings },
        copy: PROGRAM_COPY,
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(remove),
        ..Tool::default()
    });
    let hold = record_tool(Tool {
        name: "affiliate-programs.hold",
        title: "Hold an affiliate program for enrollment",
        description: "Use this to hold the affiliate program before a workflow step locks its enrolled Contact. Only the workflow runner uses it.",
        input: z::object([("id", id())]),
        output: z::object([]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: vec![PrincipalKind::Workflow],
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        nested_in: Some(vec!["workflows.steps.run"]),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(hold),
        ..Tool::default()
    });
    let get = record_tool(Tool {
        name: "affiliate-programs.get",
        title: "Read an affiliate program",
        description: "An affiliate program: its terms and how many affiliates it has.",
        input: z::object([("id", id())]),
        output: affiliate_program(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get_one),
        ..Tool::default()
    });
    let list = record_tool(Tool {
        name: "affiliate-programs.list",
        title: "List affiliate programs",
        description: "The Sub-account's affiliate programs, newest first.",
        input: z::object([]),
        output: z::object([("programs", z::array(affiliate_program()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    vec![create, update, remove, get, list, hold]
}

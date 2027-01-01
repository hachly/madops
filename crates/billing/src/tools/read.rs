// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::js::{node_base64, parse_int};
use madops_base::json::iso_ms;
use madops_base::record::{EXAMPLE_ID, call_reach, db_of, invalid, not_found, one, rows};
use madops_base::seams::payment_providers::CardFieldsRequest;
use madops_base::shared::money::{MAX_SAFE_INTEGER, format, to_locale_string_en};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Value, json};

use super::{
    PRINCIPALS, billing_tool, input_interval, input_text, paid_signup_reservations, period_for, plan_named, plural, require_on,
    runs_free, seen_by,
};
use crate::activity::{active_in, work_out};
use crate::core::{
    InvoiceRow, Row, billing_out, current_period, find_invoice, founding_of, invoice_out, invoice_seen,
    keep_tax_rate, money, on_plan, open_sub_accounts, over_limit, plan_ends_at, plan_out, provider_error, read_row,
    start_quote, trial_days_of,
};
use crate::deps::{Deps, deps};
use crate::plans::{
    Interval, PLAN_LIMITS, PlanConfig, founding_price_at, is_free, limit_of, offered, plan_above,
};
use crate::shapes;

pub fn keep_active_list() -> Tool {
    billing_tool(
        "billing.keep-active.list",
        "List the Sub-accounts open",
        "The Account's Sub-accounts open and not paused, by name: the ones a move to a Plan that holds fewer chooses among (billing.subscription.start's and billing.plan.change's keepActive). Readable while the Account is suspended, like the rest of billing.",
        z::object([]),
        z::object([(
            "subAccounts",
            z::array(z::object([("id", shapes::id()), ("name", z::string())])),
        )]),
        ActionClass::Read,
        vec![json!({})],
        handler(keep_active),
    )
}

async fn keep_active(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = rows(db_of(&ctx)?, "SELECT id::text AS id, name FROM sub_accounts WHERE account_id = tenancy.account_id() AND deleted_at IS NULL AND paused_at IS NULL ORDER BY name, id", &[]).await?;
    Ok(
        json!({ "subAccounts": found.iter().map(|r| json!({ "id": r.string("id"), "name": r.string("name") })).collect::<Vec<_>>() }),
    )
}

pub fn plans_list() -> Tool {
    billing_tool(
        "billing.plans.list",
        "List the Plans",
        "Lists the Plans on offer (but those that cost nothing, to an Account our Operator made paid): each one's monthly price and the founding price this Account pays instead (launchPrice: the price on the founding place it holds on that Plan, which applies whenever it is on that Plan, or, when it holds none there, the price of the place that Plan gives next, which it would take starting or moving to it; each Plan counts its own founding places, a place whose trial ended unpaid is given again first, and places paid for are given up once the Plan ends or the Account moves to Free), the active Sub-accounts it includes, its Sub-account limit, what each Sub-account may hold on it (Contacts, active workflows, Sites, Calendars), whether its Brands take their own domains or everything, whether it rebills usage, the minimum each extra active Sub-account pays (its usage through us counts toward it) and its trial (for an Account our Operator made paid, the days it gave). With a code, also the Plan not on offer that the code opens (the early Accounts' free Plan), to start or change to with that code. An install with no billing set up has none.",
        z::object([("code", z::string().trim().min(1).max(100).optional())]),
        z::object([("plans", z::array(shapes::plan()))]),
        ActionClass::Read,
        vec![json!({})],
        handler(plans),
    )
}

async fn next_places(
    deps: &crate::deps::Deps,
    listed: &[&PlanConfig],
) -> Result<Vec<(String, Option<i64>)>, Error> {
    let ids: Vec<String> = listed.iter().map(|p| p.id.clone()).collect();
    let found = deps.sql("SELECT p.id AS plan_id, billing.founding_next_place(p.id) AS place FROM unnest($1::text[]) AS p (id)", &[Param::array(&ids)]).await?;
    Ok(found
        .iter()
        .map(|r| (r.string("plan_id"), r.i64("place")))
        .collect())
}

fn next_of(next: &[(String, Option<i64>)], id: &str) -> Option<i64> {
    next.iter()
        .rev()
        .find(|(plan_id, _)| plan_id == id)
        .and_then(|(_, place)| *place)
}

async fn plans(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let row = read_row(db, &ctx.tenant.account_id).await?;
    let code = input_text(&input, "code");
    let listed: Vec<&PlanConfig> = deps
        .plans()
        .iter()
        .filter(|p| {
            (offered(p) || code.is_some_and(|c| p.code.as_deref() == Some(c)))
                && (row.operator_trial_days.is_none() || !is_free(p))
        })
        .collect();
    if listed.is_empty() {
        return Ok(json!({ "plans": [] }));
    }
    let held = rows(db, "SELECT plan_id, price_micros::text AS price, left_at IS NOT NULL AS left FROM billing.founding_places WHERE account_id = tenancy.account_id()", &[]).await?;
    let next = next_places(&deps, &listed).await?;
    let founding_for = |plan: &PlanConfig| -> Option<i64> {
        if let Some(place) = held.iter().find(|h| h.string("plan_id") == plan.id) {
            return if place.bool("left") == Some(true) {
                None
            } else {
                place.i64("price")
            };
        }
        if on_plan(&row) && row.plan_id.as_deref() == Some(plan.id.as_str()) {
            return None;
        }
        next_of(&next, &plan.id).and_then(|n| founding_price_at(plan, n))
    };
    Ok(
        json!({ "plans": listed.iter().map(|p| plan_out(p, founding_for(p), Some(trial_days_of(p, &row)))).collect::<Vec<_>>() }),
    )
}

pub fn card_fields() -> Tool {
    billing_tool(
        "billing.card-fields.get",
        "Open the card fields",
        "Where our payment provider's own card fields are, to show in a frame on the billing screen: the page asks the frame for a token (the CARD_FIELDS_* messages) and gives it to billing.payment-methods.set or billing.subscription.start. The card number never reaches us. Null on an install with no billing set up.",
        z::object([]),
        z::object([("url", z::string().nullable())]),
        ActionClass::Read,
        vec![json!({})],
        handler(card_fields_url),
    )
}

async fn card_fields_url(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    if deps.plans.is_none() {
        return Ok(json!({ "url": null }));
    }
    let fields = deps
        .provider
        .card_fields_or_refusal(CardFieldsRequest {
            provider_account_id: "platform".to_owned(),
            setup_id: String::new(),
        })
        .map_err(provider_error)?;
    Ok(json!({ "url": fields.url }))
}

pub fn get() -> Tool {
    billing_tool(
        "billing.get",
        "Get the Plan and billing",
        "The Account's Plan with us: its price, what it includes, the trial, the current period, the card on file (brand and last four digits), billing details, credit, an open invoice, and whether the Account is past due or suspended. mustStartPlan says a Plan must start before anything else (a self-serve sign-up, or an Account our Operator made paid, that has not started one; or a Plan that ended), so the app opens billing's Plans first. Enabled is false on an install with no billing set up.",
        z::object([]),
        shapes::billing().extend([("mustStartPlan", z::boolean())]),
        ActionClass::Read,
        vec![json!({})],
        handler(get_billing),
    )
}

async fn get_billing(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let row = read_row(db, &ctx.tenant.account_id).await?;
    let no_plan = deps.plans.is_some()
        && one(db, "SELECT billing.no_plan_refusal_here() AS refusal", &[])
            .await?
            .and_then(|r| r.str("refusal"))
            .is_some();
    let mut out = billing_out(&deps, &row);
    if let Value::Object(map) = &mut out {
        map.insert(
            "mustStartPlan".into(),
            Value::Bool(no_plan || row.suspended_for.as_deref() == Some("ended")),
        );
    }
    Ok(out)
}

pub fn estimate() -> Tool {
    billing_tool(
        "billing.estimate.get",
        "Estimate the next billing invoice",
        "What the invoice at the end of the period holding `at` (absent: the current one) charges so far, and how it was worked out: the Plan's price for the next period, the active Sub-accounts, the extra ones each owing the Plan's minimum less its usage (the included ones are those with the least usage), credit and tax. The totals are the whole Account's; extras lists only the Sub-accounts in your reach. With planId instead: what starting that Plan now would charge at once, by the month unless interval says year and leaving out a free trial, with credit and tax, and in unpaid the open invoices charged before it; for the Plan running, what starting it again costs once it has ended, before any credit. It starts and charges nothing.",
        z::object([
            ("at", shapes::instant().optional()),
            ("planId", z::string().min(1).optional()),
            ("interval", shapes::interval().optional()),
            ("code", z::string().trim().min(1).max(100).optional()),
        ]),
        shapes::estimate(),
        ActionClass::Read,
        vec![json!({})],
        handler(estimate_next),
    )
}

async fn estimate_next(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    require_on(&deps, "at")?;
    let db = db_of(&ctx)?;
    if let Some(plan_id) = input_text(&input, "planId") {
        let row = read_row(db, &ctx.tenant.account_id).await?;
        let running = deps.plan_of(row.plan_id.as_deref()).filter(|p| on_plan(&row) && p.id == plan_id);
        let (again, plan) = (running.is_some(), running.map_or_else(|| plan_named(&deps, plan_id, input_text(&input, "code")), Ok)?);
        return estimate_start(&deps, db, &row, plan, input_interval(&input).unwrap_or(Interval::Month), again).await;
    }
    let row = read_row(db, &ctx.tenant.account_id).await?;
    let period = period_for(&row, input_text(&input, "at"), deps.now())?;
    let current = current_period(&row);
    let ending = row.cancel_at.is_some() && current.is_some_and(|c| c.start == period.start);
    let w = work_out(&deps, db, &row, period, ending).await?;
    let reach = call_reach(db).await?;
    let m = |micros: i64| money(micros, &w.currency);
    Ok(json!({
        "periodStart": iso_ms(period.start),
        "periodEnd": iso_ms(period.end),
        "plan": plan_out(&w.plan, founding_of(&row), None),
        "planPrice": m(w.plan_price),
        "active": w.active.len(),
        "included": w.included,
        "extras": w.extras.iter().filter(|e| reach.has(&e.sub_account_id)).map(|e| json!({ "subAccountId": e.sub_account_id, "usage": m(e.usage), "owed": m(e.owed) })).collect::<Vec<_>>(),
        "extrasTotal": m(w.extras_total),
        "credit": m(w.credit),
        "subtotal": m(w.subtotal),
        "tax": m(w.tax),
        "total": m(w.total),
        "workings": w.workings,
    }))
}

async fn estimate_start(deps: &Deps, db: &Db, row: &Row, plan: &PlanConfig, interval: Interval, again: bool) -> Result<Value, Error> {
    if interval == Interval::Year && plan.annual_months.is_none() {
        return Err(invalid("interval", format!("The {} Plan is billed by the month only.", plan.name)).into());
    }
    let account_id = row.account_id.as_str();
    keep_tax_rate(deps, row).await?;
    let unpaid = if on_plan(row) && !(row.status == "active" && runs_free(deps, row)) {
        0
    } else {
        one(db, "SELECT coalesce(sum(greatest(total_micros, 0)), 0)::bigint AS owed FROM billing.invoices WHERE account_id = $1 AND status = 'open'", &[Param::from(account_id)])
            .await?
            .and_then(|r| r.i64("owed"))
            .unwrap_or(0)
    };
    let back_at = again.then(|| plan_ends_at(row).unwrap_or_else(|| deps.now()));
    let quote = deps.platform.database.system(|db| async move { start_quote(deps, &db, account_id, plan, interval, back_at).await }).await?;
    let m = |micros: i64| money(micros, &quote.currency);
    let credit: i64 = quote.lines.as_array().into_iter().flatten().filter(|l| l["kind"] == "credit").filter_map(|l| l["amount"]["amountMicros"].as_i64()).sum();
    Ok(json!({
        "periodStart": iso_ms(quote.period_start),
        "periodEnd": iso_ms(quote.period_end),
        "plan": plan_out(plan, None, None),
        "planPrice": m(quote.subtotal_micros - credit),
        "active": 0,
        "included": 0,
        "extras": [],
        "extrasTotal": m(0),
        "credit": m(-credit),
        "subtotal": m(quote.subtotal_micros),
        "tax": m(quote.tax_micros),
        "total": m(quote.total_micros),
        "unpaid": m(unpaid),
        "workings": [format!("Starting the {} Plan: {} with {} tax, a {}.", plan.name, format(quote.total_micros, &quote.currency), format(quote.tax_micros, &quote.currency), interval.as_str())],
    }))
}

pub fn active_list() -> Tool {
    billing_tool(
        "billing.active.list",
        "List active Sub-accounts",
        "The Sub-accounts active in the billing period holding `at` (absent: the current one): something was written in each during the period, by staff, agents, Apps or workflows, a message in or out, an appointment, a payment or paid usage. Each names when and what first made it active, and its usage through us. count is every active one, as the invoice bills them; the list names only those in your reach.",
        z::object([("at", shapes::instant().optional())]),
        z::object([
            ("periodStart", shapes::instant()),
            ("periodEnd", shapes::instant()),
            ("count", z::number().int()),
            ("subAccounts", z::array(shapes::active_sub_account())),
        ]),
        ActionClass::Read,
        vec![json!({})],
        handler(active),
    )
}

async fn active(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    require_on(&deps, "at")?;
    let db = db_of(&ctx)?;
    let row = read_row(db, &ctx.tenant.account_id).await?;
    let period = period_for(&row, input_text(&input, "at"), deps.now())?;
    let active = active_in(&deps, &row.account_id, &period).await?;
    let reach = call_reach(db).await?;
    Ok(json!({
        "periodStart": iso_ms(period.start),
        "periodEnd": iso_ms(period.end),
        "count": active.len(),
        "subAccounts": active.iter().filter(|a| reach.has(&a.sub_account_id)).map(|a| json!({
            "subAccountId": a.sub_account_id,
            "name": a.name,
            "firstActiveAt": iso_ms(a.first_active_at),
            "firstActivity": a.first_activity,
            "usage": money(a.usage_micros, &row.currency),
        })).collect::<Vec<_>>(),
    }))
}

pub fn invoices_list() -> Tool {
    billing_tool(
        "billing.invoices.list",
        "List the Account's billing invoices",
        "The Account's invoices from us, issued from `from` to `to` (dates, UTC), newest first.",
        shapes::page_input().extend([
            ("from", shapes::local_date().optional()),
            ("to", shapes::local_date().optional()),
        ]),
        z::object([
            ("invoices", z::array(shapes::invoice())),
            ("cursor", z::string().nullable()),
        ]),
        ActionClass::Read,
        vec![json!({})],
        handler(invoices),
    )
}

async fn invoices(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let from = input_text(&input, "from");
    let to = input_text(&input, "to");
    if let (Some(from), Some(to)) = (from, to)
        && madops_base::json::js_cmp(to, from).is_lt()
    {
        return Err(invalid(
            "to",
            format!("The range ends before it starts: {to} is before {from}."),
        )
        .into());
    }
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let offset = match input_text(&input, "cursor") {
        None => 0.0,
        Some(cursor) => parse_int(&String::from_utf8_lossy(&node_base64(cursor)), 10),
    };
    if !(0.0..=MAX_SAFE_INTEGER as f64).contains(&offset) {
        return Err(invalid("cursor", "That cursor is not one this list gave.").into());
    }
    let offset = offset as i64;
    let db = db_of(&ctx)?;
    let found = rows(
        db,
        "SELECT * FROM billing.invoices WHERE account_id = $1
            AND ($2::date IS NULL OR issued_at >= $2::date) AND ($3::date IS NULL OR issued_at < $3::date + 1)
          ORDER BY issued_at DESC, id DESC OFFSET $4 LIMIT $5",
        &[Param::from(ctx.tenant.account_id.as_str()), from.map_or(Param::Null, Param::from), to.map_or(Param::Null, Param::from), Param::from(offset), Param::from(limit + 1)],
    )
    .await?;
    let more = found.len() as i64 > limit;
    let reach = call_reach(db).await?;
    let invoices: Vec<Value> = found
        .iter()
        .take(limit.max(0) as usize)
        .map(|r| invoice_seen(invoice_out(&InvoiceRow::of(r)), &reach))
        .collect();
    let cursor = if more {
        Value::String(URL_SAFE_NO_PAD.encode((offset + limit).to_string()))
    } else {
        Value::Null
    };
    Ok(json!({ "invoices": invoices, "cursor": cursor }))
}

pub fn invoices_get() -> Tool {
    billing_tool(
        "billing.invoices.get",
        "Get a billing invoice",
        "One invoice from us: its number, period, lines, tax, total, who it is addressed to, every attempt to charge it, and its payment and receipt.",
        z::object([("id", shapes::id())]),
        shapes::invoice(),
        ActionClass::Read,
        vec![json!({ "id": EXAMPLE_ID })],
        handler(invoice),
    )
}

async fn invoice(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input_text(&input, "id").unwrap_or_default();
    let Some(found) = find_invoice(db_of(&ctx)?, &ctx.tenant.account_id, id, false).await? else {
        return Err(not_found().into());
    };
    seen_by(&ctx, &found).await
}

pub fn room() -> Tool {
    Tool {
        nested_in: Some(vec![
            "clients.create",
            "clients.resume",
            "handovers.accept",
            "handovers.offered",
            "activity-log.undo",
        ]),
        ..billing_tool(
            "billing.room.check",
            "Check the Plan has room for a Sub-account",
            "Whether the Account's Plan allows one more Sub-account open and not paused, and if not, how many it allows and which Plan allows more. Creating, resuming, accepting a handover and undoing a change that reopens a Sub-account ask it.",
            z::object([]),
            z::object([("ok", z::boolean()), ("message", z::string().nullable())]),
            ActionClass::Read,
            vec![json!({})],
            handler(room_check),
        )
    }
}

async fn room_check(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    if deps.plans.is_none() {
        return Ok(json!({ "ok": true, "message": null }));
    }
    let db = db_of(&ctx)?;
    madops_base::record::lock_key(db, &["billing.room", &ctx.tenant.account_id]).await?;
    let row = read_row(db, &ctx.tenant.account_id).await?;
    let plan = deps.plan_of(row.plan_id.as_deref());
    let Some(plan) = plan.filter(|_| on_plan(&row)) else {
        let refused = one(db, "SELECT billing.no_plan_refusal_here() AS m", &[])
            .await?
            .and_then(|r| r.str("m"));
        return Ok(json!({ "ok": refused.is_none(), "message": refused }));
    };
    let open = open_sub_accounts(db).await?;
    let reserved = paid_signup_reservations(db).await?;
    if reserved > 0
        && let Some(limit) = plan.sub_account_limit
        && open + reserved >= limit
    {
        let spaces = if reserved == 1 {
            "space is"
        } else {
            "spaces are"
        };
        return Ok(
            json!({ "ok": false, "message": format!("The {} Plan has no available workspace. {reserved} {spaces} reserved for paid sign-ups awaiting setup.", plan.name) }),
        );
    }
    let message = over_limit(&deps, plan, open + 1, true);
    Ok(json!({ "ok": message.is_none(), "message": message }))
}

pub fn signup_plans() -> Tool {
    Tool {
        principals: vec![PrincipalKind::Visitor],
        nested_in: Some(vec!["accounts.signup.check"]),
        ..billing_tool(
            "billing.signup.plans",
            "List the Plans a sign-up chooses from",
            "Part of the sign-up page's first read (accounts.signup.check): the Plans on offer, each as billing.plans.list answers it for an Account starting it now (launchPrice: the founding price its next place pays), with founding: how many places its open founding cohort has left of how many it has (null when it has none left, or none at all); cardFields, where our payment provider's card fields are, and cardProvider, which provider that is (such as stripe); and wallets, the script and public key that show the browser's wallets (Apple Pay, Google Pay) on the page itself, or null. Empty on an install with no billing set up.",
            z::object([]),
            z::object([
                (
                    "plans",
                    z::array(
                        shapes::plan().extend([(
                            "founding",
                            z::object([
                                ("left", z::number().int().nonnegative()),
                                ("of", z::number().int().positive()),
                            ])
                            .nullable(),
                        )]),
                    ),
                ),
                ("cardFields", z::string().nullable()),
                (
                    "wallets",
                    z::object([("script", z::string()), ("key", z::string())]).nullable(),
                ),
                ("cardProvider", z::string().nullable()),
            ]),
            ActionClass::Read,
            vec![json!({})],
            handler(signup_plan_list),
        )
    }
}

async fn signup_plan_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let listed: Vec<&PlanConfig> = deps.plans().iter().filter(|p| offered(p)).collect();
    if listed.is_empty() {
        return Ok(json!({ "plans": [], "cardFields": null, "wallets": null, "cardProvider": null }));
    }
    let card_fields = deps
        .provider
        .card_fields_or_refusal(CardFieldsRequest {
            provider_account_id: "platform".to_owned(),
            setup_id: String::new(),
        })
        .map_err(provider_error)?
        .url;
    let next = next_places(&deps, &listed).await?;
    let mut out = Vec::new();
    for plan in &listed {
        let place = next_of(&next, &plan.id);
        let index =
            place.and_then(|place| plan.founding.iter().position(|c| c.through_place >= place));
        let mut founding = Value::Null;
        if let Some(index) = index {
            let cohort = &plan.founding[index];
            let first = if index == 0 {
                1
            } else {
                plan.founding.get(index - 1).map_or(0, |c| c.through_place) + 1
            };
            let taken = deps
                .sql("SELECT count(*)::int AS n FROM billing.founding_places WHERE plan_id = $1 AND place BETWEEN $2 AND $3", &[Param::from(plan.id.as_str()), Param::from(first), Param::from(cohort.through_place)])
                .await?
                .first()
                .and_then(|r| r.i64("n"))
                .unwrap_or(0);
            let of = cohort.through_place - first + 1;
            if of - taken > 0 {
                founding = json!({ "left": of - taken, "of": of });
            }
        }
        let mut shown = plan_out(plan, place.and_then(|p| founding_price_at(plan, p)), None);
        if let Value::Object(map) = &mut shown {
            map.insert("founding".into(), founding);
        }
        out.push(shown);
    }
    let wallets = match deps.provider.wallets() {
        Some(Some(w)) => json!({ "script": w.script, "key": w.key }),
        _ => Value::Null,
    };
    Ok(json!({ "plans": out, "cardFields": card_fields, "wallets": wallets, "cardProvider": deps.provider.id() }))
}

pub const LIMITED_BY_PLAN: [&str; 25] = [
    "client-plans.room.check",
    "workflows.publish",
    "workflows.rollback",
    "workflows.ab-tests.end",
    "sites.projects.create",
    "sites.projects.upload",
    "sites.projects.copy",
    "sites.projects.generate",
    "sites.generations.step",
    "sites.projects.restore",
    "calendars.create",
    "calendars.duplicate",
    "calendars.restore",
    "brands.domains.add",
    "brands.email-domain.set",
    "brands.create",
    "brands.css.set",
    "brands.wording.set",
    "brands.system-emails.set",
    "rebilling.set",
    "clients.bulk.start",
    "clients.bulk.step",
    "own-providers.connect",
    "own-providers.list",
    "activity-log.undo",
];

pub fn limits() -> Tool {
    let mut principals = PRINCIPALS.to_vec();
    principals.push(PrincipalKind::Workflow);
    principals.push(PrincipalKind::LiveAiAgent);
    Tool {
        scope: ToolScope::Either,
        principals,
        nested_in: Some(LIMITED_BY_PLAN.to_vec()),
        ..billing_tool(
            "billing.limits.check",
            "Read a limit of the Account's Plan",
            "A limit of the Account's Plan, for a tool adding what it limits: how many Contacts, active workflows (published or paused), Sites (websites, funnels, stores) or Calendars a Sub-account may hold, or whether a Brand may take its own domains, the rest of a Brand (another Brand, its CSS, wording and system emails), rebilling, or a Sub-account's own carrier (its Twilio or Telnyx account) (0 when the Plan has none of it); null for no limit. With it, the refusal once the limit is reached, naming the limit and the Plan on offer that allows more. Nothing is limited on no Plan or on an install with no billing set up. Only the tools that add these ask it.",
            z::object([("limit", z::enumeration(&PLAN_LIMITS))]),
            z::object([
                ("limit", z::number().int().nullable()),
                ("message", z::string().nullable()),
            ]),
            ActionClass::Read,
            vec![json!({ "limit": "contacts" })],
            handler(limit_check),
        )
    }
}

async fn limit_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let Some(plans) = deps.plans.as_deref() else {
        return Ok(json!({ "limit": null, "message": null }));
    };
    let found = deps.sql("SELECT plan_id AS id FROM billing.accounts WHERE account_id = $1 AND status IN ('trialing', 'active', 'past_due')", &[Param::from(ctx.tenant.account_id.as_str())]).await?;
    let id = found.first().and_then(|r| r.str("id"));
    let Some(plan) = deps.plan_of(id.as_deref()) else {
        return Ok(json!({ "limit": null, "message": null }));
    };
    let which = input_text(&input, "limit").unwrap_or_default();
    let limit = limit_of(plan, which);
    Ok(json!({ "limit": limit, "message": limit.map(|n| limit_words(plans, plan, which, n)) }))
}

fn counted(n: i64, word: &str) -> String {
    format!("{} {word}{}", to_locale_string_en(n as f64), plural(n))
}

pub fn limit_words(plans: &[PlanConfig], plan: &PlanConfig, limit: &str, n: i64) -> String {
    let above = plan_above(plans, limit, n);
    let next = above.filter(|a| a.id != plan.id);
    let allows = |p: &PlanConfig| match limit_of(p, limit) {
        None => "which has no limit".to_owned(),
        Some(m) => format!("which allows {}", to_locale_string_en(m as f64)),
    };
    let upgrade = |to: &str| match next {
        None => "No Plan on offer allows more.".to_owned(),
        Some(next) => format!("Upgrade to the {} Plan, {}, {to}.", next.name, allows(next)),
    };
    let has = |to: &str| match next {
        None => "No Plan on offer has it.".to_owned(),
        Some(next) => format!("Upgrade to the {} Plan {to}.", next.name),
    };
    let name = &plan.name;
    match limit {
        "contacts" => format!(
            "The {name} Plan allows {} in a Sub-account, and the limit is reached. {}",
            counted(n, "Contact"),
            upgrade("to add more")
        ),
        "active-workflows" => format!(
            "The {name} Plan allows {} (published or paused), and the limit is reached. {} Or unpublish one first.",
            counted(n, "active workflow"),
            upgrade("to publish more")
        ),
        "sites" => format!(
            "The {name} Plan allows {} (a website, funnel or store) in a Sub-account, and the limit is reached. {}",
            counted(n, "Site"),
            upgrade("to add more")
        ),
        "calendars" => format!(
            "The {name} Plan allows {} in a Sub-account, and the limit is reached. {}",
            counted(n, "Calendar"),
            upgrade("to add more")
        ),
        "brand-domains" => format!(
            "Your own domains for a Brand are not on the {name} Plan. {}",
            has("to add them")
        ),
        "branding" => format!(
            "Another Brand, and a Brand's own CSS, wording and system emails, are not on the {name} Plan. {}",
            has("to use them")
        ),
        "rebilling" => format!(
            "Rebilling usage to clients is not on the {name} Plan. {}",
            has("to rebill with your markup")
        ),
        _ => format!(
            "Your own Twilio or Telnyx account is not on the {name} Plan: texts and calls go through ours, paid from the Wallet. {}",
            has("to connect your own carrier")
        ),
    }
}

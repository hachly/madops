// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::kit::{NewPublicToken, add_public_token, bearer_text, new_bearer};
use madops_base::record::{Place, place_zone};
use madops_base::shared::wall_clock::date_of;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, TakesAway, Tool, UndoRule, VisitorEntry, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::card_link_store::business_name;
use crate::checkout_theme::{business_logo, business_logo_schema, page_theme, page_theme_schema};
use crate::common::{db_of, lock_under, not_found, page_links, pay_tool, place_of, visitor_page_on};
use crate::deps::{Deps, deps};
use crate::money::money;
use crate::schemas::{local_date, money_schema};
use crate::store::subscription_row;
use crate::tools::subscriptions::{at_of, coming_charge, end_with_period, product_name, stopped, trial_runs};
use crate::util::{is_null, st};

const TRIAL_TOKEN: &str = "payments.trial";

pub async fn trial_link(ctx: &Ctx, deps: &Deps, place: &Place, subscription_id: &str, ends: i64) -> Result<String, Error> {
    let value = format!("{subscription_id}.{}", new_bearer());
    let token = add_public_token(db_of(ctx)?, &NewPublicToken { kind: TRIAL_TOKEN.into(), value: Some(value), expires_at: Some(ends), plain: false }).await?;
    Ok(page_links(deps, place).await?.trial(&token))
}

fn waits(row: &Value) -> bool {
    st(row, "status") == "paused" && at_of(row, "starts_at") == at_of(row, "current_period_end")
}

async fn trial_of(ctx: &Ctx, place: &Place, input: &Value, lock: bool) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let token = st(input, "token");
    let id = token.split('.').next().unwrap_or_default().to_owned();
    let read = || subscription_row(db, place, &id, lock, None);
    let row = if lock { lock_under(ctx, place, "subscription", &[id.clone()], read, &[], &[]).await? } else { read().await? };
    let shown = |row: &Value| is_null(row, "moved_to_id") && !is_null(row, "checkout_id") && (stopped(row) || trial_runs(row, ctx.now()) || waits(row));
    row.filter(shown).ok_or_else(|| not_found().into())
}

async fn page_out(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let cancelled = stopped(row);
    let due = if cancelled || waits(row) { None } else { coming_charge(ctx, deps, place, row).await.ok().flatten().filter(|(_, due)| due.total > 0) };
    let charge = match due {
        None => Value::Null,
        Some((price, due)) => json!({ "on": date_of(at_of(row, "current_period_end"), &place_zone(db, place).await?), "amount": money(due.total, &st(&price, "currency")) }),
    };
    Ok(json!({
        "business": business_name(db, place).await?,
        "businessLogoUrl": business_logo(ctx, db, place).await?,
        "theme": page_theme(ctx, db, place).await?,
        "product": product_name(db, place, row).await?.unwrap_or_default(),
        "cancelled": cancelled,
        "charge": charge,
    }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = trial_of(&ctx, &place, &input, false).await?;
    page_out(&ctx, &deps, &place, &row).await
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = trial_of(&ctx, &place, &input, true).await?;
    if stopped(&row) {
        let out = page_out(&ctx, &deps, &place, &row).await?;
        return Ok(kept(&ctx, out));
    }
    let ending = end_with_period(&ctx, &place, &row).await?;
    page_out(&ctx, &deps, &place, &ending).await
}

fn page() -> Schema {
    z::object([
        ("business", z::string()),
        ("businessLogoUrl", business_logo_schema()),
        ("theme", page_theme_schema()),
        ("product", z::string()),
        ("cancelled", z::boolean()),
        ("charge", z::object([("on", local_date()), ("amount", money_schema())]).nullable().describe("The day the card is charged and how much; null once the trial is cancelled, while it is paused, or when nothing is due.")),
    ])
}

pub fn tools() -> Vec<Tool> {
    let input = || z::object([("token", bearer_text(z::string().min(1).max(200)))]);
    let examples = || vec![json!({ "token": "trial-token" })];
    vec![
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.trial-pages.get",
                title: "Open a free trial's page",
                description: "What the link in the reminder of a free trial shows its holder: the business, what the trial is of, the day the card is charged and how much, or that the trial is cancelled. It works until that day.",
                input: input(),
                output: page(),
                tables: vec![],
                action_class: ActionClass::Read,
                includes: crate::checkout_theme::BUSINESS_LOOK_CALLS.to_vec(),
                principals: vec![PrincipalKind::Visitor],
                visitor: Some(visitor_page_on(TRIAL_TOKEN, "token")),
                examples: examples(),
                handler: handler(get),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.trial-pages.cancel",
                title: "Cancel a free trial on its page",
                description: "The holder of the link in the reminder of a free trial cancels it: it stays open until its last day, and the card is not charged. Cancelled already, it stays so. Staff take it back with payments.subscriptions.keep.",
                input: input(),
                output: page(),
                tables: vec!["payments.subscriptions"],
                action_class: ActionClass::Compensatable,
                takes_away: TakesAway::Yes,
                undo: UndoRule::none("The customer cancelled it themselves; staff take it back with payments.subscriptions.keep until its last day."),
                includes: crate::checkout_theme::BUSINESS_LOOK_CALLS.to_vec(),
                principals: vec![PrincipalKind::Visitor],
                visitor: Some(VisitorEntry { own_object: true, ..visitor_page_on(TRIAL_TOKEN, "token") }),
                examples: examples(),
                handler: handler(cancel),
                ..Tool::default()
            },
        ),
    ]
}

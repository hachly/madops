// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::record::{EXAMPLE_ID, db_of, json_object, not_found, place_of, record_tool, text};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::schemas::id;
use crate::store::{MODULE, Take, load_affiliate, load_program, take_referenced, with_place};

pub const CLICK_TOOL: &str = "affiliates.clicks.record";
pub const LINK_CLICKED: &str = "affiliates.link.clicked";

async fn record(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let affiliate_id = input.get("affiliateId").and_then(Value::as_str).unwrap_or("").to_owned();
    let via = input.get("via").and_then(Value::as_str).unwrap_or("").to_owned();
    let scanner = input.get("scanner").and_then(Value::as_bool).unwrap_or(false);
    take_referenced(db, &place, Take { affiliates: std::slice::from_ref(&affiliate_id), ..Take::default() }).await?;
    let affiliate = load_affiliate(db, &place, &affiliate_id, false).await?;
    let Some(affiliate) = affiliate.filter(|a| a.deleted_at.is_none()) else { return Err(not_found().into()) };
    let program = load_program(db, &place, &affiliate.program_id, false).await?;
    let program_live = program.as_ref().is_some_and(|p| p.deleted_at.is_none());
    let live = program_live && affiliate.status == "active";
    let at = iso_ms(ctx.now());
    let click_id = new_id();
    db.query(
        "INSERT INTO affiliate_clicks (sub_account_id, account_id, id, affiliate_id, via, scanner, at) VALUES ($1, $2, $3, $4, $5, $6, $7)",
        &with_place(&place, vec![text(&click_id), text(&affiliate.id), text(&via), Param::from(scanner || !live), text(&at)]),
    )
    .await?;
    ctx.activity.event(BusinessEventInput::new(
        LINK_CLICKED,
        json_object(&json!({
            "clickId": click_id,
            "affiliateId": affiliate.id,
            "programId": affiliate.program_id,
            "affiliateContactId": affiliate.contact_id,
            "via": via,
            "counts": live && !scanner,
            "at": at,
        })),
    ));
    let landing_url = if program_live { program.and_then(|p| p.landing_url) } else { None };
    Ok(json!({ "landingUrl": landing_url, "live": program_live }))
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: CLICK_TOOL,
        title: "Record an opening of an affiliate's link",
        description: "The platform's own job, run by the referral link service for each opening of an affiliate's referral link (ref) or recruiting link (join): counts it (a link preview's or scanner's fetch apart) and answers the program's landing page, where the visitor goes on.",
        input: z::object([("affiliateId", id()), ("via", z::enumeration(&["ref", "join"])), ("scanner", z::boolean())]),
        output: z::object([("landingUrl", z::string().nullable()), ("live", z::boolean())]),
        tables: vec!["affiliate_clicks"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An opening happened; it is counted as it was."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "affiliateId": EXAMPLE_ID, "via": "ref", "scanner": false })],
        handler: handler(record),
        ..Tool::default()
    })]
}

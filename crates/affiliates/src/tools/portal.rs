// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::record::{Place, db_of, not_found, one, place_of, record_tool, rows, text};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::deps::{Deps, currency_here, first_names, links_of, totals_of};
use crate::schemas::{affiliate_status, commission_out, id, money, payout};
use crate::store::{AffiliateFilter, AffiliateRow, MODULE, int, list_affiliates, load_program, with_place};
use crate::tools::commissions::{CommissionFilter, Names, commissions_out, list_commissions};
use crate::tools::payouts::list_payouts;

fn referral() -> Schema {
    z::object([("firstName", z::string().nullable()), ("amount", money()), ("referredAt", z::string())])
}

fn portal_affiliate() -> Schema {
    z::object([
        ("id", id()),
        ("programName", z::string()),
        ("status", affiliate_status()),
        ("referralUrl", z::string()),
        ("recruitUrl", z::string()),
        ("coupon", z::string().nullable()),
        ("clicks", z::number().int()),
        ("sales", z::number().int()),
        ("owed", money()),
        ("paid", money()),
        ("referrals", z::array(referral())),
        ("commissions", z::array(commission_out())),
        ("payouts", z::array(payout())),
    ])
}

fn member_contact(ctx: &Ctx) -> Result<String, Error> {
    if ctx.tenant.principal.kind != PrincipalKind::Member {
        return Err(not_found().into());
    }
    Ok(ctx.tenant.principal.id.clone())
}

async fn referrals_of(db: &Db, place: &Place, affiliate_id: &str) -> Result<Vec<Value>, Error> {
    let found = rows(
        db,
        "SELECT r.contact_id, max(r.at) AS at, c.currency, sum(c.sale_micros)::text AS total
       FROM affiliate_referrals r
       LEFT JOIN affiliate_commissions c ON c.sub_account_id = r.sub_account_id AND c.account_id = r.account_id AND c.affiliate_id = r.affiliate_id
                                        AND c.customer_contact_id = r.contact_id AND c.level = 1 AND c.sale_key NOT LIKE 'contact:%' AND c.sale_key NOT LIKE '%:back:%'
      WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.affiliate_id = $3 AND r.contact_id IS NOT NULL
      GROUP BY r.contact_id, c.currency
      ORDER BY max(r.at) DESC, r.contact_id LIMIT 500",
        &with_place(place, vec![text(affiliate_id)]),
    )
    .await?;
    let ids: Vec<String> = found.iter().map(|r| r.string("contact_id")).collect();
    let names = first_names(db, place, &ids).await?;
    let currency = currency_here(db, place).await?;
    Ok(found
        .iter()
        .map(|r| {
            let amount = match (r.str("currency"), r.str("total")) {
                (Some(c), Some(total)) => json!({ "amountMicros": int(&json!(total)), "currency": c }),
                _ => json!({ "amountMicros": 0, "currency": currency }),
            };
            json!({
                "firstName": names.get(&r.string("contact_id")).cloned().flatten(),
                "amount": amount,
                "referredAt": r.string("at"),
            })
        })
        .collect())
}

async fn portal_out(ctx: &Ctx, deps: &Deps, affiliate: &AffiliateRow) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let program = load_program(db, &place, &affiliate.program_id, false).await?;
    let found = list_commissions(db, &place, CommissionFilter { affiliate_id: Some(&affiliate.id), ..CommissionFilter::default() }).await?;
    let commissions = commissions_out(ctx, &found, Names::All).await?;
    let links = links_of(deps, &place, affiliate).await;
    let clicks = one(
        db,
        "SELECT count(*)::int AS n FROM affiliate_clicks WHERE sub_account_id = $1 AND account_id = $2 AND affiliate_id = $3 AND via = 'ref' AND NOT scanner",
        &with_place(&place, vec![text(&affiliate.id)]),
    )
    .await?;
    let totals = totals_of(db, &place, std::slice::from_ref(&affiliate.id)).await?.remove(&affiliate.id);
    let currency = totals.as_ref().map_or_else(|| "USD".to_owned(), |t| t.currency.clone());
    let figure = |micros: i64| json!({ "amountMicros": micros, "currency": currency });
    Ok(json!({
        "id": affiliate.id,
        "programName": program.map(|p| p.name).unwrap_or_default(),
        "status": affiliate.status,
        "referralUrl": links.referral_url,
        "recruitUrl": links.recruit_url,
        "coupon": affiliate.coupon,
        "clicks": clicks.map_or(0, |r| int(&r.value("n"))),
        "sales": totals.as_ref().map_or(0, |t| t.sales),
        "owed": figure(totals.as_ref().map_or(0, |t| t.owed_micros)),
        "paid": figure(totals.as_ref().map_or(0, |t| t.paid_micros)),
        "referrals": referrals_of(db, &place, &affiliate.id).await?,
        "commissions": commissions,
        "payouts": list_payouts(db, &place, Some(std::slice::from_ref(&affiliate.id))).await?,
    }))
}

async fn get(_input: Value, ctx: Ctx, deps: Arc<Deps>) -> Result<Value, Error> {
    let contact_id = member_contact(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mine: Vec<AffiliateRow> = list_affiliates(db, &place, AffiliateFilter { contact_id: Some(&contact_id), ..AffiliateFilter::default() }).await?.into_iter().filter(|a| a.deleted_at.is_none()).collect();
    let mut out = Vec::new();
    for affiliate in &mine {
        out.push(portal_out(&ctx, &deps, affiliate).await?);
    }
    Ok(json!({ "affiliates": out }))
}

async fn referrals(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let contact_id = member_contact(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let ids = vec![input.get("affiliateId").and_then(Value::as_str).unwrap_or("").to_owned()];
    let found = list_affiliates(db, &place, AffiliateFilter { contact_id: Some(&contact_id), ids: Some(&ids), ..AffiliateFilter::default() }).await?;
    let Some(affiliate) = found.into_iter().next().filter(|a| a.deleted_at.is_none() && a.contact_id == contact_id) else { return Err(not_found().into()) };
    Ok(json!({ "referrals": referrals_of(db, &place, &affiliate.id).await? }))
}

pub fn tools(deps: &Arc<Deps>) -> Vec<Tool> {
    let get = record_tool(Tool {
        name: "affiliates.portal.get",
        title: "Open your affiliate tab",
        description: "A Member who is an affiliate reads their affiliate tab in the Client Portal: for each program, their referral and recruiting links, their coupon, the clicks on their link, their sales, what they are owed and were paid, the customers they referred (first names and what they paid), their commissions and their payouts. Never another affiliate's, and never a customer's email or phone.",
        input: z::object([]),
        output: z::object([("affiliates", z::array(portal_affiliate()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: vec![PrincipalKind::Member],
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({})],
        handler: with_deps!(deps, get),
        ..Tool::default()
    });
    let referrals = record_tool(Tool {
        name: "affiliates.portal.referrals",
        title: "List your referrals",
        description: "A Member who is an affiliate lists the customers one of their enrolments referred: first names and what they paid. Another affiliate's is not found.",
        input: z::object([("affiliateId", id())]),
        output: z::object([("referrals", z::array(referral()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: vec![PrincipalKind::Member],
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "affiliateId": "00000000-0000-7000-8000-000000000000" })],
        handler: madops_base::tool::handler(referrals),
        ..Tool::default()
    });
    vec![get, referrals]
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::cloud::{self, GET, LIST, PARTNERS, Page};
use madops_base::context::Ctx;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::json::parse_instant_ms;
use madops_base::record::invalid;
use madops_base::tool::{Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

pub fn tools() -> Vec<Tool> {
    let subscriptions = cloud::batch("cloud.billing.read", vec![LIST, GET],
        r#"SELECT id, "planId", "planName", "billingStatus", "trialEndsAt", "cancelAt", "pastDueSince", "suspendsAt", "lastFailedPaymentAt", "failedPayments", "billingChanges"
             FROM public.cloud_billing($1) JOIN public.cloud_billing_detail($1) USING (id)"#.into(),
        vec![
            ("planId", z::string().nullable()), ("planName", z::string().nullable()), ("billingStatus", z::string()), ("trialEndsAt", z::bounded_instant().nullable()),
            ("cancelAt", z::bounded_instant().nullable()), ("pastDueSince", z::bounded_instant().nullable()), ("suspendsAt", z::bounded_instant().nullable()),
            ("lastFailedPaymentAt", z::bounded_instant().nullable()),
            ("failedPayments", z::array(z::object([("at", z::bounded_instant()), ("reason", z::string())]))),
            ("billingChanges", z::array(z::object([("at", z::bounded_instant()), ("field", z::string()), ("from", z::string().nullable()), ("to", z::string().nullable())]))),
        ], false);
    let sums = z::object([
        ("currency", z::string().regex("^[A-Z]{3}$", None)),
        ("netMicros", z::number().int()), ("heldMicros", z::number().int()), ("paidMicros", z::number().int()),
    ]);
    let partner = z::object([
        ("id", z::uuid()), ("name", z::string()), ("status", z::enumeration(&["active","pending","suspended","terminated"])),
        ("clicks", z::number().int()), ("signups", z::number().int()), ("indirectSignups", z::number().int()), ("commissions", z::array(sums)),
    ]);
    let partners = Tool {
        name: PARTNERS,
        title: "List Cloud partners",
        description: "Use this to list partner Accounts by ID with clicks, direct and indirect sign-ups and commissions earned in a UTC period. Staff Operators only. The start is inclusive and the end exclusive. Net includes held and paid commissions across both tiers, less reversals, excluding rejected entries. Amounts are in micros per currency.",
        input: cloud::page_input(vec![("from", z::bounded_instant()), ("to", z::bounded_instant()), ("partnerId", z::uuid().optional())]),
        output: cloud::page_output(vec![("partners", z::array(partner))]),
        examples: vec![json!({"from": "2026-01-01T00:00:00Z", "to": "2026-02-01T00:00:00Z"})],
        handler: handler(list),
        ..cloud::operator()
    };
    vec![subscriptions, partners]
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let from = input["from"].as_str().unwrap_or_default();
    let to = input["to"].as_str().unwrap_or_default();
    if parse_instant_ms(from) >= parse_instant_ms(to) {
        return Err(invalid("to", "Choose an end after the start.").into());
    }
    let page = Page::new(&ctx, PARTNERS, &input).await?;
    let rows = ctx.db()?.query(
        "SELECT id, name, status, clicks, signups, indirect, currency, net, held, paid FROM public.cloud_partners($1,$2,$3,$4,$5) ORDER BY id, currency",
        &[Param::from(from), Param::from(to), Param::from(input["partnerId"].as_str()), Param::from(page.after.clone()), Param::from((page.limit + 1) as i64)]
    ).await?;
    let mut partners: Vec<Value> = Vec::new();
    for row in rows {
        let id = row.value("id");
        if partners.last().is_none_or(|p| p["id"] != id) {
            partners.push(json!({
                "id": id, "name": row.value("name"), "status": row.value("status"), "clicks": row.value("clicks"),
                "signups": row.value("signups"), "indirectSignups": row.value("indirect"), "commissions": []
            }));
        }
        if let Some(currency) = row.str("currency")
            && let Some(sums) = partners.last_mut().and_then(|p| p["commissions"].as_array_mut()) {
            sums.push(json!({ "currency": currency, "netMicros": row.i64("net"), "heldMicros": row.i64("held"), "paidMicros": row.i64("paid") }));
        }
    }
    Ok(page.answer("partners", partners))
}

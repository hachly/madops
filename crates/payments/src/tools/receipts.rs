// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::params;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::common::{Named, db_of, pay_tool, place_of, retake_under, sql_one};
use crate::deps::deps;
use crate::ledger::{RECEIPT_DUE, RECEIPT_KINDS, ReceiptAbout, receipt_for, send_receipt};
use crate::order_receipt::Receipt;
use crate::schemas::EXAMPLE_ID;
use crate::util::{s, st};

async fn receipt_to_send(ctx: &Ctx, about: ReceiptAbout<'_>) -> Result<Receipt, Error> {
    let db = db_of(ctx)?;
    let place = place_of(ctx)?;
    let kind = if about.kind == "order" { "order" } else { "payment" };
    let mut id = about.id.to_owned();
    if about.kind == "refund" {
        let refund = sql_one(
            db,
            "SELECT payment_id FROM payments.refunds WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), about.id],
        )
        .await?;
        let Some(refund) = refund else { return Ok(Receipt::Missing("No refund was made.")) };
        id = st(&refund, "payment_id");
    }
    let table = if kind == "order" { "orders" } else { "payments" };
    let sql = format!("SELECT id FROM payments.{table} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR SHARE");
    retake_under(
        ctx,
        &place,
        kind,
        std::slice::from_ref(&id),
        || async {
            db.query(&sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()]).await?;
            Ok(())
        },
        || async { Ok(Named { also: Vec::new(), changes: Vec::new() }) },
    )
    .await?;
    receipt_for(db, &place, about).await
}

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let kind = s(&input, "recordKind").and_then(|k| RECEIPT_KINDS.iter().find(|r| **r == k).copied());
    let (Some(kind), Some(record_id)) = (kind, s(&input, "recordId")) else {
        return Ok(kept(&ctx, json!({ "sent": false, "reason": "The event names no receipt." })));
    };
    let about = ReceiptAbout { kind, id: &record_id };
    let owed = receipt_to_send(&ctx, about).await?;
    let (contact_id, mut words) = match owed {
        Receipt::Missing(reason) => return Ok(kept(&ctx, json!({ "sent": false, "reason": reason }))),
        Receipt::Ready { contact_id, words } => (contact_id, words),
    };
    let review = if kind == "order" {
        let deps = deps(&ctx)?;
        crate::product_reviews::receipt_review_line(&deps, &ctx, &place_of(&ctx)?, &record_id).await?
    } else {
        None
    };
    if let Some(review) = review {
        words.body = format!("{}\n\n{review}", words.body);
    }
    let result = send_receipt(&ctx, about, contact_id, None, words).await?;
    Ok(if result.stored || ctx.activity.recorded() {
        json!({ "sent": result.sent, "reason": result.reason })
    } else {
        kept(&ctx, json!({ "sent": false, "reason": result.reason }))
    })
}

pub fn tools() -> Vec<Tool> {
    vec![pay_tool(
        RoleAction::View,
        Tool {
            name: "payments.receipts.send",
            title: "Send a receipt",
            description: "The platform's own job: sends the receipt a payer's call on a hosted page or the provider's event was owed for a payment, order or refund to its Contact by email, as the Sub-account, through conversations.send and its checks.",
            input: madops_base::kit::event_job_input(),
            output: z::object([("sent", z::boolean()), ("reason", z::string().nullable())]),
            tables: vec!["messages", "message_dispatches", "payments.order_review_links"],
            action_class: ActionClass::Irreversible,
            principals: vec![PrincipalKind::System],
            on_events: vec![RECEIPT_DUE],
            platform_calls: vec!["conversations.send"],
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": RECEIPT_DUE, "recordKind": "payment", "recordId": EXAMPLE_ID })],
            handler: handler(send),
            ..Tool::default()
        },
    )]
}

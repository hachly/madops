// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use base64::Engine;
use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::params;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, Tool, handler, WhenPaused};
use madops_base::z;
use serde_json::{Value, json};

use crate::common::{Named, contact_info, db_of, not_found, pay_tool, place_of, retake_under, sql_one};
use crate::deps::deps;
use crate::ledger::{ORDER_PLACED, RECEIPT_DUE, RECEIPT_KINDS, ReceiptAbout, receipt_for, receipt_payment, send_receipt};
use crate::order_receipt::{Receipt, said};
use crate::schemas::{EXAMPLE_ID, id};
use crate::tools::invoices::receipt_pdf;
use crate::util::{get, iso, s, st};

async fn receipt_to_send(ctx: &Ctx, about: ReceiptAbout<'_>) -> Result<Receipt, Error> {
    let db = db_of(ctx)?;
    let place = place_of(ctx)?;
    let kind = if matches!(about.kind, "order" | ORDER_PLACED) { "order" } else { "payment" };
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
    words.blocks.extend(review.map(said));
    let result = send_receipt(&ctx, about, contact_id, words).await?;
    Ok(if result.stored || ctx.activity.recorded() {
        json!({ "sent": result.sent, "reason": result.reason })
    } else {
        kept(&ctx, json!({ "sent": false, "reason": result.reason }))
    })
}

async fn read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let payment_id = st(&input, "paymentId");
    let Some(payment) = receipt_payment(db, &place, &payment_id).await?.filter(|p| st(p, "status") == "succeeded" && s(p, "contact_id").as_deref() == Some(ctx.tenant.principal.id.as_str())) else {
        return Err(not_found().into());
    };
    let order_id = s(&payment, "order_id");
    let about = order_id.as_deref().map_or(ReceiptAbout { kind: "payment", id: &payment_id }, |id| ReceiptAbout { kind: "order", id });
    let Receipt::Ready { contact_id, words } = receipt_for(db, &place, about).await? else { return Err(not_found().into()) };
    let customer = contact_info(db, &place, Some(&contact_id)).await?.map(|c| c.name).unwrap_or_default();
    let title = words.subject.clone();
    let deps = deps(&ctx)?;
    let bytes = receipt_pdf(&ctx, &deps, &place, &customer, iso(get(&payment, "created_at")).as_str().unwrap_or_default(), words).await?;
    Ok(json!({ "title": title, "pdfBase64": base64::engine::general_purpose::STANDARD.encode(bytes) }))
}

pub fn tools() -> Vec<Tool> {
    let read = pay_tool(
        RoleAction::View,
        Tool {
            name: "payments.receipts.get",
            title: "Download my receipt",
            description: "The receipt of one of a signed-in Member's own payments as a PDF, for them to keep: the business, the day it was paid, what it was for and the amount. Not found unless the payment is the Member's own and was received.",
            input: z::object([("paymentId", id())]),
            output: z::object([("title", z::string()), ("pdfBase64", z::string())]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::Member],
            portal_part: Some("invoices"),
            includes: vec!["brands.theme.get"],
            examples: vec![json!({ "paymentId": EXAMPLE_ID })],
            handler: handler(read),
            ..Tool::default()
        },
    );
    vec![read, pay_tool(
        RoleAction::View,
        Tool {
            name: "payments.receipts.send",
            title: "Send a receipt",
            description: "The platform's own job: sends the receipt a payer's call on a hosted page or the provider's event was owed for a payment, order or refund to its Contact by email, or by text when the Contact has no email address, as the Sub-account, through conversations.send and its checks.",
            input: madops_base::kit::event_job_input(),
            output: z::object([("sent", z::boolean()), ("reason", z::string().nullable())]),
            tables: vec!["messages", "message_dispatches", "payments.order_review_links", "payments.sequences"],
            action_class: ActionClass::Irreversible,
            principals: vec![PrincipalKind::System],
            on_events: vec![RECEIPT_DUE],
            when_paused: Some(WhenPaused::Hold),
            platform_calls: vec!["conversations.send"],
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": RECEIPT_DUE, "recordKind": "payment", "recordId": EXAMPLE_ID })],
            handler: handler(send),
            ..Tool::default()
        },
    )]
}

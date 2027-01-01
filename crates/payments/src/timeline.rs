// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::params;
use madops_base::record::{Place, TimelineEntry, TimelineSubject, may_do, place_today};
use madops_base::tool::RoleAction;
use serde_json::{Value, json};

use crate::common::{contact_info, db_of, sql_rows};
use crate::money::format;
use crate::pricing::closes;
use crate::store::{invoice_status, status_label};
use crate::tools::documents::{person_ids, seen_documents, status_of};
use crate::tools::sales::seen;
use crate::util::{arr, get, ids, js_string, ms_of, n, s, st};

pub const INVOICE_TIMELINE: &str = "payments-invoice";

async fn documents_about(ctx: &Ctx, place: &Place, id: &str) -> Result<Vec<TimelineEntry>, Error> {
    let rows = sql_rows(
        db_of(ctx)?,
        "SELECT d.id, d.title, d.status, d.record_id, d.expires_on, d.created_at FROM payments.documents d
      WHERE d.sub_account_id = $1 AND d.account_id = $2 AND d.deleted_at IS NULL
        AND (d.record_id = $3 OR EXISTS (SELECT 1 FROM payments.document_recipients r WHERE r.sub_account_id = d.sub_account_id AND r.account_id = d.account_id AND r.document_id = d.id AND r.contact_id = $3))
      ORDER BY d.created_at DESC, d.id DESC LIMIT 200",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await?;
    let visible = seen_documents(ctx, place, &rows).await?;
    let today = place_today(db_of(ctx)?, place, ctx.now()).await?;
    Ok(rows
        .iter()
        .filter(|r| visible.contains(&st(r, "id")))
        .map(|r| TimelineEntry {
            id: format!("signature:{}", st(r, "id")),
            type_: "document".to_owned(),
            at: madops_base::json::iso_ms(ms_of(get(r, "created_at")).unwrap_or(0)),
            ref_id: Some(st(r, "id")),
            field: None,
            summary: format!("{}: {}", st(r, "title"), status_label(&status_of(r, &today))),
        })
        .collect())
}

pub async fn payments_timeline(ctx: Ctx, place: Place, subject: TimelineSubject) -> Result<Vec<TimelineEntry>, Error> {
    let mut out = document_timeline(&ctx, &place, &subject).await?;
    let told: HashSet<Option<String>> = out.iter().map(|e| e.ref_id.clone()).collect();
    out.extend(invoice_timeline(ctx, place, subject).await?.into_iter().filter(|e| e.type_ != "document" || !told.contains(&e.ref_id)));
    Ok(out)
}

async fn document_timeline(ctx: &Ctx, place: &Place, subject: &TimelineSubject) -> Result<Vec<TimelineEntry>, Error> {
    if !subject.types.iter().any(|t| t == "document") || !may_do(ctx, place, "payments", RoleAction::View).await? {
        return Ok(Vec::new());
    }
    let db = db_of(ctx)?;
    let id = subject.record.id.as_str();
    let people = if subject.record.kind == "contact" { person_ids(db, place, id).await? } else { Vec::new() };
    let found = sql_rows(
        db,
        "SELECT d.id, d.record_id, d.title, e.contact_id, e.action, e.at, CASE WHEN r.contact_id <> r.id THEN r.shown_name END AS shown_name FROM payments.document_events e
       JOIN payments.documents d ON d.sub_account_id = e.sub_account_id AND d.account_id = e.account_id AND d.id = e.document_id AND d.deleted_at IS NULL
       JOIN payments.document_recipients r ON r.sub_account_id = e.sub_account_id AND r.account_id = e.account_id AND r.document_id = e.document_id AND r.contact_id = e.contact_id AND r.deleted_at IS NULL
      WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.action IN ('signed', 'approved', 'declined') AND (e.contact_id = ANY ($3::uuid[]) OR d.record_id = $4)
      ORDER BY e.at DESC LIMIT 200",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&people), id],
    )
    .await?;
    let seen = seen_documents(ctx, place, &found).await?;
    Ok(found
        .iter()
        .filter(|r| seen.contains(&st(r, "id")))
        .map(|r| TimelineEntry {
            id: format!("signed:{}:{}", st(r, "id"), st(r, "contact_id")),
            type_: "document".to_owned(),
            at: madops_base::json::iso_ms(ms_of(get(r, "at")).unwrap_or(0)),
            ref_id: Some(st(r, "id")),
            field: None,
            summary: match s(r, "shown_name") {
                Some(name) => format!("{name} {} {}", st(r, "action"), st(r, "title")),
                None => format!("{} {}", status_label(&st(r, "action")), st(r, "title")),
            },
        })
        .collect())
}

async fn estimate_answers(ctx: &Ctx, place: &Place, id: &str) -> Result<Vec<TimelineEntry>, Error> {
    let db = db_of(ctx)?;
    let rows = sql_rows(
        db,
        "SELECT id, number, state, total_micros, currency, recipients, answered_by, answered_at FROM payments.estimates
      WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND answered_at IS NOT NULL
        AND (recipients @> jsonb_build_array(jsonb_build_object('contactId', $3::text)) OR opportunity_id::text = $3::text)
      ORDER BY answered_at DESC, id DESC LIMIT 200",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await?;
    let sent_to = |r: &Value| arr(r, "recipients").iter().map(|x| s(x, "contactId")).collect::<Vec<_>>();
    let visible = seen(ctx, place, &rows.iter().flat_map(sent_to).collect::<Vec<_>>()).await?;
    let mut out = Vec::new();
    for r in rows.iter().filter(|r| sent_to(r).iter().flatten().all(|c| visible.has(c))) {
        let by = s(r, "answered_by").filter(|by| by != id);
        let name = contact_info(db, place, by.as_deref()).await?.map(|c| c.name).filter(|name| !name.is_empty());
        out.push(TimelineEntry {
            id: format!("estimate:{}", st(r, "id")),
            type_: "payment".to_owned(),
            at: madops_base::json::iso_ms(ms_of(get(r, "answered_at")).unwrap_or(0)),
            ref_id: Some(st(r, "id")),
            field: None,
            summary: format!("Estimate {}: {}{}, {}", st(r, "number"), status_label(&st(r, "state")), name.map(|name| format!(" by {name}")).unwrap_or_default(), format(n(r, "total_micros"), &st(r, "currency"))),
        });
    }
    Ok(out)
}

async fn invoice_timeline(ctx: Ctx, place: Place, subject: TimelineSubject) -> Result<Vec<TimelineEntry>, Error> {
    let has = |type_: &str| subject.types.iter().any(|t| t == type_);
    if !(has("payment") || has("document")) || !may_do(&ctx, &place, "payments", RoleAction::View).await? {
        return Ok(Vec::new());
    }
    let id = subject.record.id.as_str();
    let mut out = if has("document") { documents_about(&ctx, &place, id).await? } else { Vec::new() };
    if !has("payment") {
        return Ok(out);
    }
    out.extend(estimate_answers(&ctx, &place, id).await?);
    let rows = sql_rows(
        db_of(&ctx)?,
        "SELECT * FROM payments.invoices WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
       AND (contact_id = $3 OR company_id = $3 OR opportunity_id = $3)
     ORDER BY created_at DESC, id DESC LIMIT 200",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await?;
    let visible = seen(&ctx, &place, &rows.iter().map(|r| s(r, "contact_id")).collect::<Vec<_>>()).await?;
    let rows: Vec<Value> = rows.into_iter().filter(|r| visible.has(&st(r, "contact_id"))).collect();
    let moved = sql_rows(
        db_of(&ctx)?,
        "SELECT 'payment' AS what, p.id, p.invoice_id, p.amount_micros, p.currency, p.created_at FROM payments.payments p
      WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.invoice_id = ANY ($3::uuid[]) AND p.status = 'succeeded' AND NOT p.duplicate AND p.deleted_at IS NULL
     UNION ALL
     SELECT 'refund', r.id, p.invoice_id, r.amount_micros, r.currency, r.created_at FROM payments.refunds r
       JOIN payments.payments p ON p.sub_account_id = r.sub_account_id AND p.account_id = r.account_id AND p.id = r.payment_id
      WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.invoice_id = ANY ($3::uuid[]) AND NOT p.duplicate AND p.deleted_at IS NULL
        AND (r.status = 'succeeded' OR (r.status = 'pending' AND r.provider_refund_id IS NOT NULL)) AND r.deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&rows.iter().map(|r| st(r, "id")).collect::<Vec<_>>())],
    )
    .await?;
    let today = place_today(db_of(&ctx)?, &place, ctx.now()).await?;
    let entry = |what: &str, r: &Value, summary: String| {
        let row_id = st(r, "id");
        TimelineEntry {
            id: format!("{what}:{row_id}"),
            type_: "payment".to_owned(),
            at: madops_base::json::iso_ms(ms_of(get(r, "created_at")).unwrap_or(0)),
            ref_id: Some(row_id),
            field: None,
            summary,
        }
    };
    for r in &rows {
        let number = js_string(get(r, "number"));
        let mut before_refunds = r.clone();
        before_refunds["refunded_micros"] = json!(0);
        out.push(entry("invoice", r, format!("Invoice {number}: {}, {}", status_label(invoice_status(&before_refunds, &today)), format(n(r, "total_micros"), &st(r, "currency")))));
        if let Some(closed) = arr(r, "lines").iter().find(|l| closes(l)) {
            let at = json!({ "id": get(r, "id"), "created_at": get(r, "changed_at") });
            out.push(entry("closed", &at, format!("Closed: {} of invoice {number} is no longer due", format(-n(closed, "totalMicros"), &st(r, "currency")))));
        }
        for m in moved.iter().filter(|m| get(m, "invoice_id") == get(r, "id")) {
            let what = st(m, "what");
            out.push(entry(&what, m, format!("{} of {} for invoice {number}", status_label(&what), format(n(m, "amount_micros"), &st(m, "currency")))));
        }
    }
    Ok(out)
}

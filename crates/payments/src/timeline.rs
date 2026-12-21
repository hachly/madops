// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::params;
use madops_base::record::{Place, TimelineEntry, TimelineSubject, may_do};
use madops_base::tool::RoleAction;

use crate::common::{db_of, sql_rows};
use crate::money::format;
use crate::store::invoice_status;
use crate::tools::sales::seen;
use crate::util::{get, js_string, ms_of, n, s, st};

pub const INVOICE_TIMELINE: &str = "payments-invoice";

pub async fn invoice_timeline(ctx: Ctx, place: Place, subject: TimelineSubject) -> Result<Vec<TimelineEntry>, Error> {
    if !subject.types.iter().any(|t| t == "payment") {
        return Ok(Vec::new());
    }
    if !may_do(&ctx, &place, "payments", RoleAction::View).await? {
        return Ok(Vec::new());
    }
    let id = subject.record.id.as_str();
    let rows = sql_rows(
        db_of(&ctx)?,
        "SELECT * FROM payments.invoices WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND kind <> 'payment-link'
       AND (contact_id = $3 OR company_id = $3 OR opportunity_id = $3)
     ORDER BY created_at DESC, id DESC LIMIT 200",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await?;
    let visible = seen(&ctx, &place, &rows.iter().map(|r| s(r, "contact_id")).collect::<Vec<_>>()).await?;
    let now = ctx.now();
    Ok(rows
        .iter()
        .filter(|r| visible.has(&st(r, "contact_id")))
        .map(|r| {
            let row_id = st(r, "id");
            TimelineEntry {
                id: format!("invoice:{row_id}"),
                type_: "payment".to_owned(),
                at: madops_base::json::iso_ms(ms_of(get(r, "created_at")).unwrap_or(0)),
                ref_id: Some(row_id),
                field: None,
                summary: format!("Invoice {}: {}, {}", js_string(get(r, "number")), invoice_status(r, now), format(n(r, "total_micros"), &st(r, "currency"))),
            }
        })
        .collect())
}

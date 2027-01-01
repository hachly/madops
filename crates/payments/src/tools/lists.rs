// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::cursor::{list_key, read_position, write_position};
use madops_base::record::filter::{ListFields, QueryOptions, Sort, check_fields, check_operators, list_filter_env, query_records};
use madops_base::record::schemas::{FILTER, SORT, json_param, list_param};
use madops_base::record::kinds::with_theirs;
use madops_base::record::{Place, invalid, place_today};
use madops_base::record::smart_lists::{list_viewer, resolve_smart_list};
use madops_base::record::state::trashed_among;
use madops_base::tool::{ActionClass, RoleAction, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::common::{db_of, not_found, page_links, pay_tool, place_of, sql_one, sql_rows};
use crate::coupons::{COUPON_STATES, coupon_state};
use crate::deps::deps;
use crate::invoice_terms::{deposit_in, late_micros, parts_of};
use crate::invoicing::settings_out_schema;
use crate::listing::{Read, Sorted, contact_words, holds_words, in_range, list_input, moments_of, newest_after, page_of, read, sorted, Newest};
use crate::money::{exact, money, subtract};
use crate::records::{PRODUCT_KIND, product_rows_of};
use crate::schemas::{EXAMPLE_ID, coupon, estimate, estimate_status, gift_card_listed, id, instant, invoice, invoice_figures, invoice_schedule, invoice_status, local_date, page, page_input, payment_link, product, shipping_rate, subscription_listed, tax_rate};
use crate::store::{REFUNDING_BY_INVOICE_SQL, coupon_out, follow_items, invoice_out, payments_made, product_out, products_out, product_row, recurring_of, settings_out, shipping_out, sold_at, starting_orders, subscription_out, tax_rate_out, tax_rates};
use crate::tools::estimates::{end_links, estimate_out};
use crate::tools::invoices::schedule_out;
use crate::tools::money_tools::gift_listed;
use crate::tools::sales::{check_range, link_out, list_ids, seen};
use crate::util::{arr, b, day, get, ms_of, n, opt_i64, s, st};

fn subscription_status() -> Schema {
    z::enumeration(&["active", "paused", "past-due", "cancelled", "moving"])
}

fn field(path: &'static [&'static str]) -> Read {
    read(move |v| {
        let mut at = v;
        for key in path {
            at = get(at, key);
        }
        at.clone()
    })
}

fn invoice_sort() -> Vec<(&'static str, Read)> {
    vec![
        ("number", field(&["number"])),
        ("name", field(&["name"])),
        ("status", field(&["status"])),
        ("issuedOn", field(&["issuedOn"])),
        ("dueOn", field(&["nextDueOn"])),
        ("total", field(&["total", "amountMicros"])),
        ("amountDue", field(&["amountDue", "amountMicros"])),
        ("amountPaid", field(&["amountPaid", "amountMicros"])),
        ("createdAt", field(&["createdAt"])),
    ]
}

fn estimate_sort() -> Vec<(&'static str, Read)> {
    vec![
        ("number", field(&["number"])),
        ("status", field(&["status"])),
        ("total", field(&["total", "amountMicros"])),
        ("expiresOn", field(&["expiresOn"])),
        ("createdAt", field(&["createdAt"])),
    ]
}

fn subscription_sort() -> Vec<(&'static str, Read)> {
    vec![
        ("status", field(&["status"])),
        ("productName", field(&["productName"])),
        ("amount", field(&["unitAmount", "amountMicros"])),
        ("currentPeriodEnd", field(&["currentPeriodEnd"])),
        ("createdAt", field(&["createdAt"])),
    ]
}

fn coupon_sort() -> Vec<(&'static str, Read)> {
    vec![
        ("code", field(&["code"])),
        ("name", field(&["name"])),
        ("redemptions", field(&["redemptions"])),
        ("startsAt", field(&["startsAt"])),
        ("endsAt", field(&["endsAt"])),
        ("createdAt", field(&["createdAt"])),
    ]
}

fn link_sort() -> Vec<(&'static str, Read)> {
    vec![("name", field(&["name"])), ("active", read(|l| json!(if b(l, "active") { 1 } else { 0 }))), ("createdAt", field(&["createdAt"]))]
}

fn subscription_listed_out(s_row: &Value) -> Value {
    let mut out = subscription_out(s_row);
    let source = if !get(s_row, "checkout_id").is_null() {
        "checkout"
    } else if b(s_row, "l_moved") {
        "move"
    } else {
        "manual"
    };
    out["provider"] = get(s_row, "l_provider").clone();
    out["source"] = json!(source);
    let price = sold_at(s_row, get(s_row, "l_price").clone());
    out["productId"] = get(&price, "product_id").clone();
    out["productName"] = get(s_row, "l_product_name").clone();
    out["unitAmount"] = match s(&price, "currency") {
        Some(currency) => money(opt_i64(s_row, "unit_amount_micros").unwrap_or_else(|| n(&price, "amount_micros")), &currency),
        None => Value::Null,
    };
    out["recurring"] = recurring_of(&price);
    out["paymentsMade"] = json!(opt_i64(&price, "payments").map(|_| payments_made(s_row)));
    out
}

#[derive(Default)]
struct Total {
    sums: Vec<(String, i64)>,
    count: i64,
}

impl Total {
    fn include(&mut self, micros: i64, currency: &str, entries: i64) {
        match self.sums.iter_mut().find(|(c, _)| c == currency) {
            Some(slot) => slot.1 += micros,
            None => self.sums.push((currency.to_owned(), micros)),
        }
        self.count += entries;
    }

    fn result(&self) -> Result<Value, Error> {
        let mut totals = Vec::new();
        for (currency, micros) in &self.sums {
            totals.push(money(exact(*micros, currency, "amount")?, currency));
        }
        Ok(json!({ "count": self.count, "totals": totals }))
    }
}

fn figures(draft: &Total, due: &Total, overdue: &Total, received: &Total) -> Result<Value, Error> {
    Ok(json!({ "draft": draft.result()?, "due": due.result()?, "overdue": overdue.result()?, "received": received.result()? }))
}

fn include_owed(due: &mut Total, overdue: &mut Total, owed: i64, late: i64, currency: &str, entries: i64) {
    if late > 0 {
        overdue.include(late, currency, entries);
    }
    if owed > late {
        due.include(owed - late, currency, entries);
    }
}

fn micros_of(v: &Value) -> i64 {
    match v {
        Value::String(t) => t.parse::<f64>().unwrap_or(0.0) as i64,
        other => other.as_f64().unwrap_or(0.0) as i64,
    }
}

fn group_figures(groups: &[Value], today: &str) -> Result<Value, Error> {
    let (mut draft, mut due, mut overdue, mut received) = (Total::default(), Total::default(), Total::default(), Total::default());
    for g in groups {
        let unit = st(g, "unit");
        let entries = n(g, "entries");
        if !get(g, "drafted").is_null() {
            draft.include(micros_of(get(g, "drafted")), &unit, entries);
        }
        if !get(g, "received").is_null() {
            received.include(micros_of(get(g, "received")), &unit, entries);
        }
        if !get(g, "owed").is_null() && !get(g, "deadline").is_null() {
            let owed = micros_of(get(g, "owed"));
            let parts = get(g, "parts");
            let late = if parts.is_array() {
                late_micros(&parts_of(parts), micros_of(get(g, "covered")), today) * entries
            } else if day(get(g, "deadline")).as_str() < today {
                owed
            } else {
                0
            };
            include_owed(&mut due, &mut overdue, owed, late, &unit, entries);
        }
    }
    figures(&draft, &due, &overdue, &received)
}

fn out_figures(invoices: &[Value], today: &str) -> Result<Value, Error> {
    let (mut draft, mut due, mut overdue, mut received) = (Total::default(), Total::default(), Total::default(), Total::default());
    for i in invoices {
        let status = st(i, "status");
        if status == "draft" {
            draft.include(n(get(i, "total"), "amountMicros"), &st(get(i, "total"), "currency"), 1);
        }
        let amount_due = get(i, "amountDue");
        if status != "draft" && status != "void" && n(amount_due, "amountMicros") > 0 {
            let owed = n(amount_due, "amountMicros");
            let late = if get(i, "paymentSchedule").is_array() {
                let left = |p: &Value| n(get(p, "amount"), "amountMicros") - n(get(p, "paid"), "amountMicros");
                arr(i, "paymentSchedule").iter().filter(|p| st(p, "status") == "overdue").map(left).sum()
            } else if st(i, "dueOn").as_str() < today {
                owed
            } else {
                0
            };
            include_owed(&mut due, &mut overdue, owed, late, &st(amount_due, "currency"), 1);
        }
        let paid = get(i, "amountPaid");
        let refunded = get(i, "amountRefunded");
        let currency = st(paid, "currency");
        let kept = subtract((n(paid, "amountMicros"), &currency), (n(refunded, "amountMicros"), &st(refunded, "currency")), "amount")?;
        if kept > 0 {
            received.include(kept, &currency, 1);
        }
    }
    figures(&draft, &due, &overdue, &received)
}

static INVOICE_LIST: LazyLock<String> = LazyLock::new(|| {
    format!(
        "FROM payments.invoices i
  LEFT JOIN ({}) r ON r.invoice_id = i.id
  WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.deleted_at IS NULL
    AND ($3::uuid IS NULL OR i.contact_id = $3) AND ($4::uuid IS NULL OR i.subscription_id = $4)",
        *REFUNDING_BY_INVOICE_SQL
    )
});

static INVOICE_OVERVIEW: LazyLock<String> = LazyLock::new(|| {
    format!(
        "WITH ledger AS (
  SELECT i.id, date_trunc('milliseconds', i.created_at) AS made, i.currency AS unit,
    row_number() OVER (ORDER BY i.created_at DESC, i.id DESC) AS position,
    coalesce(r.refunding_micros, 0) AS refunding_micros,
    CASE WHEN i.state = 'draft' THEN i.total_micros END AS drafted,
    nullif(greatest(i.paid_micros - greatest(i.refunded_micros - coalesce(r.refunding_micros, 0), 0), 0), 0) AS received,
    CASE WHEN i.state = 'sent' AND i.total_micros > i.paid_micros + i.processing_micros THEN i.total_micros - i.paid_micros - i.processing_micros END AS owed,
    i.due_on AS deadline, i.payment_schedule AS parts,
    CASE WHEN i.payment_schedule IS NOT NULL THEN i.paid_micros + i.processing_micros ELSE 0 END AS covered
  {} AND i.kind <> 'payment-link'
), page AS (
  SELECT id FROM ledger
  WHERE $6::timestamptz IS NULL OR (made, id) < ($6, $7::uuid)
  ORDER BY made DESC, id DESC LIMIT $5
), included AS (
  SELECT p.id AS detail, unit, position, refunding_micros, drafted, received, owed,
    CASE WHEN owed IS NOT NULL THEN deadline END AS deadline,
    CASE WHEN owed IS NOT NULL THEN parts END AS parts,
    CASE WHEN owed IS NOT NULL THEN covered END AS covered
  FROM ledger l LEFT JOIN page p ON p.id = l.id
  WHERE p.id IS NOT NULL OR drafted IS NOT NULL OR received IS NOT NULL OR owed IS NOT NULL
), grouped AS (
  SELECT detail, unit, count(*)::int AS entries, min(position) AS position, max(refunding_micros) AS refunding_micros,
    sum(drafted) AS drafted, sum(received) AS received, sum(owed) AS owed, deadline, parts, covered
  FROM included
  GROUP BY detail, unit, drafted IS NULL, received IS NULL, deadline, parts, covered
)
SELECT d.*, g.*
FROM grouped g
LEFT JOIN (
  SELECT i.* FROM page p
  JOIN payments.invoices i ON i.sub_account_id = $1 AND i.account_id = $2 AND i.id = p.id
  LIMIT $5
) d ON d.id = g.detail
ORDER BY g.position",
        *INVOICE_LIST
    )
});

const SETTINGS_AMOUNTS: &str = "SELECT 1 FROM payments.settings s WHERE s.sub_account_id = $1 AND s.account_id = $2 AND (
  coalesce(s.late_fee_micros, 0) > 0
  OR s.invoicing #>> '{lateFee,kind}' = 'amount'
  OR jsonb_typeof(s.invoicing #> '{lateFee,maxMicros}') = 'number'
  OR s.invoicing #>> '{tips,kind}' = 'amount')";

const MONEY_TABLES: [&str; 13] = ["prices", "invoices", "estimates", "orders", "payments", "subscriptions", "checkouts", "carts", "links", "coupons", "gift_cards", "shipping_rates", "schedules"];

fn sorted_page(all: Vec<Value>, input: &Value, fields: &[(&str, Read)], list: &str, made: &str) -> Result<(Vec<Value>, Value), Error> {
    let Sorted { rows, order } = sorted(all, input.get("sort"), fields)?;
    let made = made.to_owned();
    let paged = page_of(&rows, input, list, |r| get(r, &made).clone(), false, order.as_ref())?;
    Ok((paged.rows, paged.cursor.map_or(Value::Null, Value::String)))
}

async fn with_disputes(db: &Db, place: &Place, mut invoices: Vec<Value>) -> Result<Vec<Value>, Error> {
    let ids: Vec<String> = invoices.iter().map(|i| st(i, "id")).collect();
    let lost = sql_rows(
        db,
        "SELECT DISTINCT p.invoice_id FROM payments.payments p JOIN payments.payment_disputes d ON d.sub_account_id = p.sub_account_id AND d.account_id = p.account_id AND d.payment_id = p.id AND d.stage = 'lost'
          WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.invoice_id = ANY ($3::uuid[]) AND NOT p.duplicate AND p.deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), ids],
    )
    .await?;
    for invoice in &mut invoices {
        invoice["disputeLost"] = json!(lost.iter().any(|l| get(l, "invoice_id") == get(invoice, "id")));
    }
    Ok(invoices)
}

async fn list_invoices(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let (from, to) = (s(&input, "from"), s(&input, "to"));
    check_range(from.as_deref(), to.as_deref())?;
    let today = place_today(db, &place, ctx.now()).await?;
    let contact_id = s(&input, "contactId");
    let subscription_id = s(&input, "subscriptionId");
    let query = s(&input, "query").filter(|q| !q.is_empty());
    let no_sort = get(&input, "sort").as_array().is_none_or(Vec::is_empty);
    if !ctx.visibility.only_assigned && query.is_none() && input.get("ids").is_none() && no_sort && s(&input, "status").filter(|v| !v.is_empty()).is_none() && from.as_deref().is_none_or(str::is_empty) && to.as_deref().is_none_or(str::is_empty) {
        let after = newest_after(&input, "payments.invoices")?;
        let at = match &after {
            Newest::Nothing => None,
            Newest::First => Some((None, None)),
            Newest::After { at, id } => Some((Some(iso_ms(*at)), Some(id.clone()))),
        };
        if let Some((at, after_id)) = at {
            let limit = get(&input, "limit").as_i64().unwrap_or(50) + 1;
            let groups = sql_rows(
                db,
                &INVOICE_OVERVIEW,
                params![place.sub_account_id.as_str(), place.account_id.as_str(), contact_id.clone(), subscription_id.clone(), limit, at, after_id],
            )
            .await?;
            let links = page_links(&deps, &place).await?;
            let detailed: Vec<Value> = groups.iter().filter(|r| !get(r, "id").is_null()).map(|r| invoice_out(&links, r, &today)).collect();
            let paged = page_of(&detailed, &input, "payments.invoices", |i| get(i, "createdAt").clone(), false, None)?;
            return Ok(json!({ "invoices": with_disputes(db, &place, paged.rows).await?, "cursor": paged.cursor, "figures": group_figures(&groups, &today)? }));
        }
    }
    let found = sql_rows(
        db,
        &format!(
            "SELECT i.id, i.contact_id, i.number, i.name, i.state, i.currency, i.total_micros, i.paid_micros, i.refunded_micros, i.processing_micros,
               i.issued_on, i.due_on, i.payment_schedule, i.created_at, coalesce(r.refunding_micros, 0) AS refunding_micros {}
         AND CASE WHEN $5::uuid[] IS NULL THEN i.kind <> 'payment-link' ELSE i.id = ANY ($5) END ORDER BY i.created_at DESC, i.id DESC",
            *INVOICE_LIST
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), contact_id.clone(), subscription_id.clone(), list_ids(&input, "ids")],
    )
    .await?;
    let contacts: Vec<Option<String>> = found.iter().map(|r| s(r, "contact_id")).collect();
    let visible = seen(&ctx, &place, &contacts).await?;
    let words = contact_words(&ctx, &place, &contacts, query.as_deref()).await?;
    let links = page_links(&deps, &place).await?;
    let shown: Vec<Value> = found
        .iter()
        .filter(|r| {
            let contact = st(r, "contact_id");
            let issued = day(get(r, "issued_on"));
            let said = words.of(Some(&contact));
            visible.has(&contact)
                && from.as_deref().is_none_or(|f| issued.as_str() >= f)
                && to.as_deref().is_none_or(|t| issued.as_str() <= t)
                && holds_words(query.as_deref(), &[s(r, "number").as_deref(), s(r, "name").as_deref(), said.as_deref()])
        })
        .map(|r| invoice_out(&links, r, &today))
        .collect();
    let status = s(&input, "status");
    let wanted: Vec<Value> = shown.iter().filter(|r| status.as_deref().is_none_or(|st_| r["status"].as_str() == Some(st_))).cloned().collect();
    let (page, cursor) = sorted_page(wanted, &input, &invoice_sort(), "payments.invoices", "createdAt")?;
    let ids: Vec<String> = page.iter().map(|i| st(i, "id")).collect();
    let whole = sql_rows(
        db,
        &format!("SELECT i.*, coalesce(r.refunding_micros, 0) AS refunding_micros {} AND i.id = ANY ($5::uuid[])\n         ORDER BY array_position($5::uuid[], i.id)", *INVOICE_LIST),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), contact_id, subscription_id, ids],
    )
    .await?;
    let invoices: Vec<Value> = whole.iter().map(|r| invoice_out(&links, r, &today)).collect();
    Ok(json!({ "invoices": with_disputes(db, &place, invoices).await?, "cursor": cursor, "figures": out_figures(&shown, &today)? }))
}

async fn sent_invoices(db: &Db, place: &Place, among: &str, ids: Vec<String>, after: Option<&str>) -> Result<Vec<Value>, Error> {
    sql_rows(
        db,
        &format!(
            "SELECT i.id, i.number, i.state, i.opportunity_id, i.created_at, i.total_micros, i.paid_micros, i.processing_micros, i.refunded_micros, i.payment_schedule,
                EXISTS (SELECT 1 FROM jsonb_array_elements(i.lines) l WHERE (l ->> 'closed')::boolean) AS closed,
                (SELECT max(p.created_at) FROM payments.payments p WHERE p.sub_account_id = i.sub_account_id AND p.invoice_id = i.id AND p.status = 'succeeded' AND p.deleted_at IS NULL) AS paid_at
               FROM payments.invoices i
              WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.deleted_at IS NULL AND i.kind <> 'proration' AND i.subscription_id IS NULL
                AND ({among}) AND ($4::timestamptz IS NULL OR i.created_at > $4)
              ORDER BY i.created_at DESC, i.id DESC"
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), crate::util::ids(&ids), after],
    )
    .await
}

async fn awaited(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx)?;
    let whole = st(&input, "part") == "all";
    let paid = |row: &Value, coming: bool| {
        let kept = if n(row, "refunded_micros") >= n(row, "paid_micros") { 0 } else { n(row, "paid_micros") };
        let covered = kept + if coming { n(row, "processing_micros") } else { 0 };
        if whole { covered >= n(row, "total_micros") } else { deposit_in(&parts_of(get(row, "payment_schedule")), covered) }
    };
    let own = match s(&input, "invoiceId") {
        Some(id) => sent_invoices(db, &place, "i.id = ANY ($3::uuid[])", vec![id], None).await?.pop(),
        None => None,
    };
    let over = |row: &Value| whole && b(row, "closed");
    let void = own.as_ref().filter(|row| st(row, "state") == "void" || over(row)).cloned();
    let after = void.as_ref().and_then(|row| s(row, "created_at"));
    let mut found: Vec<Value> = own.into_iter().filter(|_| void.is_none()).collect();
    let deal = void.as_ref().and_then(|row| s(row, "opportunity_id")).or_else(|| s(&input, "opportunityId"));
    if let (true, Some(deal)) = (found.is_empty(), deal) {
        found = sent_invoices(db, &place, "i.state = 'sent' AND i.opportunity_id = ANY ($3::uuid[])", vec![deal], after.as_deref()).await?;
    }
    if let (true, Some(contact_id)) = (found.is_empty(), s(&input, "contactId")) {
        let theirs = with_theirs(db, &place, &contact_id).await?;
        let since = ms_of(get(&input, "since"));
        let mut newest = true;
        found = sent_invoices(db, &place, "i.state = 'sent' AND (i.contact_id = ANY ($3::uuid[]) OR i.opportunity_id = ANY ($3::uuid[]))", theirs, after.as_deref()).await?;
        found.retain(|row| {
            let open = n(row, "paid_micros") < n(row, "total_micros");
            std::mem::take(&mut newest) && open || ms_of(get(row, "paid_at")) >= since
        });
    }
    found.retain(|row| !over(row));
    let all_or_any = |coming: bool| if whole { !found.is_empty() && found.iter().all(|row| paid(row, coming)) } else { found.iter().any(|row| paid(row, coming)) };
    let state = match (all_or_any(false), all_or_any(true)) {
        (true, _) => "paid",
        (_, true) => "on-its-way",
        _ if !found.is_empty() => "unpaid",
        _ if void.as_ref().is_some_and(over) => "closed",
        _ if void.is_some() => "voided",
        _ => "none",
    };
    let named = found.iter().find(|row| paid(row, true) != whole).or(found.first()).or(void.as_ref());
    Ok(json!({ "state": state, "number": named.map(|row| st(row, "number")) }))
}

async fn list_estimates(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let (from, before) = moments_of(&ctx, &input).await?;
    let mut found = sql_rows(
        db_of(&ctx)?,
        "SELECT * FROM payments.estimates WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
           AND ($3::text IS NULL OR recipients @> jsonb_build_array(jsonb_build_object('contactId', $3::text)))
           AND ($4::text IS NULL OR opportunity_id::text = $4::text)
         ORDER BY created_at DESC, id DESC",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), s(&input, "contactId"), s(&input, "opportunityId")],
    )
    .await?;
    end_links(db_of(&ctx)?, &place, &mut found).await?;
    let contacts: Vec<Option<String>> = found.iter().flat_map(|r| arr(r, "recipients").iter().map(|x| s(x, "contactId"))).collect();
    let visible = seen(&ctx, &place, &contacts).await?;
    let query = s(&input, "query");
    let words = contact_words(&ctx, &place, &contacts, query.as_deref()).await?;
    let links = page_links(&deps, &place).await?;
    let today = place_today(db_of(&ctx)?, &place, ctx.now()).await?;
    let status = s(&input, "status");
    let shown: Vec<Value> = found
        .iter()
        .filter(|r| {
            let recipients = arr(r, "recipients");
            let said: Vec<Option<String>> = recipients.iter().map(|x| words.of(s(x, "contactId").as_deref())).collect();
            let mut texts: Vec<Option<&str>> = vec![r["number"].as_str()];
            texts.extend(said.iter().map(Option::as_deref));
            recipients.iter().all(|x| visible.has(&st(x, "contactId"))) && holds_words(query.as_deref(), &texts)
        })
        .map(|r| estimate_out(&links, r, &today))
        .filter(|r| status.as_deref().is_none_or(|v| r["status"].as_str() == Some(v)) && in_range(r["createdAt"].as_str(), from.as_deref(), before.as_deref()))
        .collect();
    let (estimates, cursor) = sorted_page(shown, &input, &estimate_sort(), "payments.estimates", "createdAt")?;
    Ok(json!({ "estimates": estimates, "cursor": cursor }))
}

const LOW_STOCK: i64 = 5;

async fn low_stock(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let low = sql_rows(
        db_of(&ctx)?,
        "SELECT v.id, v.product_id, p.name, v.options, v.stock, (count(*) OVER ())::int AS total
           FROM payments.variants v JOIN payments.products p ON p.sub_account_id = v.sub_account_id AND p.account_id = v.account_id AND p.id = v.product_id
          WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.stock <= $3 AND v.deleted_at IS NULL AND p.deleted_at IS NULL AND p.trashed_at IS NULL
          ORDER BY v.stock, p.name, v.id LIMIT $4",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), LOW_STOCK, get(&input, "limit").as_i64().unwrap_or(50)],
    )
    .await?;
    Ok(json!({
        "count": low.first().map_or(0, |v| n(v, "total")),
        "variants": low.iter().map(|v| json!({ "id": get(v, "id"), "productId": get(v, "product_id"), "productName": get(v, "name"), "options": get(v, "options"), "stock": n(v, "stock") })).collect::<Vec<_>>(),
    }))
}

async fn list_products(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let mut filter: Option<Value> = input.get("filter").filter(|f| !f.is_null()).cloned();
    let mut sort: Vec<Value> = get(&input, "sort").as_array().cloned().unwrap_or_default();
    let smart_list_id = s(&input, "smartListId");
    let env = list_filter_env(db, &place, PRODUCT_KIND, &ctx, ListFields { filter: filter.as_ref(), columns: Vec::new(), sort: sort.iter().map(Sort::from_value).collect(), smart_list_id: smart_list_id.clone() }).await?;
    check_fields(&env, filter.as_ref(), &[], &sort.iter().map(Sort::from_value).collect::<Vec<_>>(), "filter")?;
    check_operators(&env, filter.as_ref(), "filter")?;
    if let Some(list_id) = &smart_list_id {
        let viewer = list_viewer(&ctx.tenant, Some(ctx.visibility.viewer_id.clone()));
        let resolved = resolve_smart_list(db, &place, list_id, &viewer, &ctx.visibility).await?;
        let Some(resolved) = resolved.filter(|r| r.list.kind == PRODUCT_KIND) else { return Err(not_found().into()) };
        if !resolved.broken.is_empty() {
            return Ok(json!({ "products": [], "count": 0, "cursor": null }));
        }
        if let Some(list_filter) = &resolved.list.filter {
            filter = Some(match filter {
                Some(f) => json!({ "all": [list_filter, f] }),
                None => list_filter.clone(),
            });
        }
        if sort.is_empty() {
            sort = resolved.list.sort.clone();
        }
    }
    if let Some(query) = s(&input, "query").filter(|q| !q.is_empty()) {
        let by_name = json!({ "field": "name", "op": "contains", "value": query });
        filter = Some(match filter {
            Some(f) => json!({ "all": [f, by_name] }),
            None => by_name,
        });
    }
    let trash = get(&input, "trash") == &json!(true);
    let key = list_key(&json!({ "kind": PRODUCT_KIND, "filter": filter, "sort": sort, "trash": trash, "smartListId": smart_list_id }));
    let position = read_position(s(&input, "cursor").as_deref(), &key)?;
    let result = query_records(
        db,
        &env,
        &ctx.visibility,
        &QueryOptions {
            filter: filter.as_ref(),
            sort: sort.iter().map(Sort::from_value).collect(),
            limit: Some(get(&input, "limit").as_i64().unwrap_or(50)),
            offset: Some(position.offset),
            as_of: position.as_of.clone(),
            trash,
            ..QueryOptions::default()
        },
    )
    .await?;
    if !result.broken.is_empty() {
        return Ok(json!({ "products": [], "count": 0, "cursor": null }));
    }
    let out = products_out(db, &place, &product_rows_of(db, &place, &result.ids).await?, Some(&ctx.visibility)).await?;
    let cursor = match &result.next {
        Some(next) => json!(write_position(next.offset, &key, &next.as_of.clone().unwrap_or_else(|| iso_ms(ctx.now())))),
        None => Value::Null,
    };
    Ok(json!({ "products": out, "count": result.count, "cursor": cursor }))
}

async fn get_product(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = match (s(&input, "id"), s(&input, "priceId")) {
        (Some(id), _) => id,
        (None, Some(price)) => sql_one(db, "SELECT product_id FROM payments.prices WHERE sub_account_id = $1 AND account_id = $2 AND id = $3::uuid AND deleted_at IS NULL", params![place.sub_account_id.as_str(), place.account_id.as_str(), price]).await?.map(|p| st(&p, "product_id")).ok_or_else(not_found)?,
        (None, None) => return Err(invalid("id", "Name the product, or one of its prices.").into()),
    };
    let row = product_row(db, &place, &id, false, get(&input, "trash") == &json!(true)).await?.ok_or_else(not_found)?;
    product_out(db, &place, &row, Some(&ctx.visibility)).await
}

async fn list_subscriptions(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let (from, before) = moments_of(&ctx, &input).await?;
    let found = sql_rows(
        db_of(&ctx)?,
        "SELECT s.*, a.provider AS l_provider, pd.name AS l_product_name, to_jsonb(pr) AS l_price,
                EXISTS (SELECT 1 FROM payments.subscriptions o WHERE o.sub_account_id = s.sub_account_id AND o.account_id = s.account_id AND o.moved_to_id = s.id) AS l_moved
           FROM payments.subscriptions s
           LEFT JOIN payments.accounts a ON a.account_id = s.account_id AND a.id = s.payment_account_id
           LEFT JOIN payments.prices pr ON pr.sub_account_id = s.sub_account_id AND pr.account_id = s.account_id AND pr.id = s.price_id
           LEFT JOIN payments.products pd ON pd.sub_account_id = pr.sub_account_id AND pd.account_id = pr.account_id AND pd.id = pr.product_id
          WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.deleted_at IS NULL
            AND ($3::text IS NULL OR s.status = $3) AND ($4::uuid IS NULL OR s.contact_id = $4)
          ORDER BY s.created_at DESC, s.id DESC",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), s(&input, "status"), s(&input, "contactId")],
    )
    .await?;
    let contacts: Vec<Option<String>> = found.iter().map(|r| s(r, "contact_id")).collect();
    let visible = seen(&ctx, &place, &contacts).await?;
    let query = s(&input, "query");
    let words = contact_words(&ctx, &place, &contacts, query.as_deref()).await?;
    let provider = s(&input, "provider");
    let source = s(&input, "source");
    let ids: Vec<String> = found.iter().map(|r| st(r, "id")).collect();
    let orders = starting_orders(db_of(&ctx)?, &place, &ids).await?;
    let all: Vec<Value> = found
        .iter()
        .filter(|r| visible.has(&st(r, "contact_id")))
        .map(|r| {
            let mut out = subscription_listed_out(r);
            out["orderId"] = orders.get(&st(r, "id")).cloned().unwrap_or(Value::Null);
            out
        })
        .filter(|l| {
            let said = words.of(l["contactId"].as_str());
            provider.as_deref().is_none_or(|p| l["provider"].as_str() == Some(p))
                && source.as_deref().is_none_or(|v| l["source"].as_str() == Some(v))
                && in_range(l["createdAt"].as_str(), from.as_deref(), before.as_deref())
                && holds_words(query.as_deref(), &[l["productName"].as_str(), said.as_deref()])
        })
        .collect();
    let (subscriptions, cursor) = sorted_page(all, &input, &subscription_sort(), "payments.subscriptions", "createdAt")?;
    Ok(json!({ "subscriptions": subscriptions, "cursor": cursor }))
}

async fn list_coupons(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let (from, before) = moments_of(&ctx, &input).await?;
    let found = sql_rows(
        db_of(&ctx)?,
        "SELECT * FROM payments.coupons WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
         ORDER BY created_at DESC, id DESC",
        params![place.sub_account_id.as_str(), place.account_id.as_str()],
    )
    .await?;
    let now = ctx.now();
    let status = s(&input, "status");
    let query = s(&input, "query");
    let all: Vec<Value> = found
        .iter()
        .filter(|c| match status.as_deref() {
            None => true,
            Some("inactive") => !b(c, "active"),
            Some(wanted) => coupon_state(c, now) == wanted,
        })
        .map(coupon_out)
        .filter(|c| in_range(c["createdAt"].as_str(), from.as_deref(), before.as_deref()) && holds_words(query.as_deref(), &[c["code"].as_str(), c["name"].as_str()]))
        .collect();
    let (coupons, cursor) = sorted_page(all, &input, &coupon_sort(), "payments.coupons", "createdAt")?;
    Ok(json!({ "coupons": coupons, "cursor": cursor }))
}

async fn list_links(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let (from, before) = moments_of(&ctx, &input).await?;
    let mut found = sql_rows(
        db_of(&ctx)?,
        "SELECT * FROM payments.links WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY created_at DESC, id DESC",
        params![place.sub_account_id.as_str(), place.account_id.as_str()],
    )
    .await?;
    follow_items(db_of(&ctx)?, &place, found.iter_mut().collect()).await?;
    let addresses = page_links(&deps, &place).await?;
    let active = get(&input, "active").as_bool();
    let query = s(&input, "query");
    let all: Vec<Value> = found
        .iter()
        .map(|r| link_out(&addresses, r))
        .filter(|l| active.is_none_or(|a| l["active"].as_bool() == Some(a)) && in_range(l["createdAt"].as_str(), from.as_deref(), before.as_deref()) && holds_words(query.as_deref(), &[l["name"].as_str()]))
        .collect();
    let (links, cursor) = sorted_page(all, &input, &link_sort(), "payments.links", "createdAt")?;
    Ok(json!({ "links": links, "cursor": cursor }))
}

async fn list_taxes(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let rates = tax_rates(db_of(&ctx)?, &place).await?;
    let paged = page_of(&rates, &input, "payments.taxes", |r| get(r, "created_at").clone(), true, None)?;
    Ok(json!({ "taxRates": paged.rows.iter().map(tax_rate_out).collect::<Vec<_>>(), "cursor": paged.cursor }))
}

async fn list_shipping(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let found = sql_rows(
        db_of(&ctx)?,
        "SELECT * FROM payments.shipping_rates WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY created_at DESC, id DESC",
        params![place.sub_account_id.as_str(), place.account_id.as_str()],
    )
    .await?;
    let paged = page_of(&found, &input, "payments.shipping", |r| get(r, "created_at").clone(), false, None)?;
    Ok(json!({ "shippingRates": paged.rows.iter().map(shipping_out).collect::<Vec<_>>(), "cursor": paged.cursor }))
}

async fn list_gift_cards(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let found = sql_rows(
        db_of(&ctx)?,
        "SELECT g.*, o.number AS order_number FROM payments.gift_cards g
           LEFT JOIN payments.orders o ON o.sub_account_id = g.sub_account_id AND o.account_id = g.account_id AND o.id = g.order_id
          WHERE g.sub_account_id = $1 AND g.account_id = $2 AND g.deleted_at IS NULL AND ($3::uuid IS NULL OR g.contact_id = $3)
         ORDER BY g.created_at DESC, g.id DESC",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), s(&input, "contactId")],
    )
    .await?;
    let contacts: Vec<Option<String>> = found.iter().map(|r| s(r, "contact_id")).collect();
    let visible = seen(&ctx, &place, &contacts).await?;
    let kept: Vec<Value> = found.into_iter().filter(|r| s(r, "contact_id").is_none_or(|c| visible.has(&c))).collect();
    let paged = page_of(&kept, &input, "payments.gift-cards", |r| get(r, "created_at").clone(), false, None)?;
    Ok(json!({ "giftCards": paged.rows.iter().map(gift_listed).collect::<Vec<_>>(), "cursor": paged.cursor }))
}

async fn list_schedules(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let found = sql_rows(
        db_of(&ctx)?,
        "SELECT s.*, i.issued_on AS last_issued_on, i.contact_id AS last_buyer
           FROM payments.schedules s
           LEFT JOIN payments.invoices i ON i.id = s.issued_invoice_ids[cardinality(s.issued_invoice_ids)]
             AND i.sub_account_id = s.sub_account_id AND i.account_id = s.account_id AND i.deleted_at IS NULL AND i.kind <> 'payment-link'
          WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.deleted_at IS NULL AND ($3::uuid IS NULL OR s.contact_id = $3)
          ORDER BY s.created_at DESC, s.id DESC",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), s(&input, "contactId")],
    )
    .await?;
    let ids: Vec<Option<String>> = found.iter().flat_map(|r| [s(r, "contact_id"), s(r, "last_buyer")]).collect();
    let visible = seen(&ctx, &place, &ids).await?;
    let kept: Vec<Value> = found.into_iter().filter(|r| visible.has(&st(r, "contact_id"))).collect();
    let paged = page_of(&kept, &input, "payments.invoices.schedules", |r| get(r, "created_at").clone(), false, None)?;
    let trashed = trashed_among(db_of(&ctx)?, &place, &paged.rows.iter().map(|r| st(r, "contact_id")).collect::<Vec<_>>()).await?;
    let schedules: Vec<Value> = paged
        .rows
        .iter()
        .map(|row| {
            let mut out = schedule_out(row);
            let last = match (get(row, "last_issued_on"), s(row, "last_buyer")) {
                (issued, Some(buyer)) if !issued.is_null() && visible.has(&buyer) => json!(day(issued)),
                _ => Value::Null,
            };
            out["lastIssuedOn"] = last;
            out["contactInTrash"] = json!(trashed.contains(&st(row, "contact_id")));
            out
        })
        .collect();
    Ok(json!({ "schedules": schedules, "cursor": paged.cursor }))
}

async fn get_settings(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    settings_out(db_of(&ctx)?, &place_of(&ctx)?).await
}

async fn money_held(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let checks: Vec<String> = MONEY_TABLES
        .iter()
        .map(|table| format!("EXISTS (SELECT 1 FROM payments.{table} WHERE sub_account_id = $1 AND account_id = $2{})", if *table == "coupons" { " AND amount_off_micros IS NOT NULL" } else { "" }))
        .collect();
    let held = sql_one(
        db_of(&ctx)?,
        &format!("SELECT {} OR EXISTS ({SETTINGS_AMOUNTS}) AS held", checks.join(" OR ")),
        params![place.sub_account_id.as_str(), place.account_id.as_str()],
    )
    .await?;
    Ok(json!({ "held": held.is_some_and(|h| h["held"] == json!(true)) }))
}

fn read_tool(name: &'static str, title: &'static str, description: &'static str, input: Schema, output: Schema, examples: Vec<Value>, h: madops_base::tool::Handler) -> Tool {
    pay_tool(RoleAction::View, Tool { name, title, description, input, output, tables: vec![], action_class: ActionClass::Read, examples, handler: h, ..Tool::default() })
}

pub fn tools() -> Vec<Tool> {
    let mut status_values: Vec<&'static str> = COUPON_STATES.to_vec();
    status_values.push("inactive");
    let mut invoices = read_tool(
        "payments.invoices.list",
        "List the business's invoices",
        "Use this to find invoices, newest first, by id (ids, which also finds the one behind a texted payment link), status, Contact, subscription (subscriptionId: the invoices its changes of price made) or invoice number. Returns each one's id, number, status, totals and the amount still due. An appointment not paid for has no invoice of its own accord: for who hasn't paid, read calendars.bookings.list with filter unpaid too, and name both. Also takes an issue date range (from, to), words in the number, the invoice's name or the Contact's name or email (query), and a sort by number, name, status, issuedOn, dueOn, total, amountDue, amountPaid or createdAt; figures count every invoice the other filters match, whatever the status asked.",
        list_input().extend([("ids", list_param(id()).optional()), ("status", invoice_status().optional()), ("contactId", id().optional()), ("subscriptionId", id().optional())]),
        page("invoices", invoice().extend([("disputeLost", z::boolean().describe("The payer's bank took a payment of this invoice back."))])).extend([("figures", invoice_figures())]),
        vec![json!({}), json!({ "status": "draft" }), json!({ "from": "2026-11-01", "to": "2026-11-30", "sort": [{ "field": "dueOn", "direction": "asc" }] })],
        handler(list_invoices),
    );
    invoices.mcp_core = true;
    invoices.asked_as = vec!["who hasn't paid", "unpaid invoices"];
    let mut estimates = read_tool(
        "payments.estimates.list",
        "List estimates",
        "Estimates, newest first, with their status, total, expiry and recipients, by status, Contact, Opportunity, the day they were made (from, to) or words in the number or a recipient's name or email; sort by number, status, total, expiresOn or createdAt. An estimate any of whose recipients a Role limited to assigned Records may not see is left out.",
        list_input().extend([("status", estimate_status().optional()), ("contactId", id().optional()), ("opportunityId", id().optional())]),
        page("estimates", estimate()),
        vec![json!({})],
        handler(list_estimates),
    );
    estimates.bearer = Some((vec!["estimates.recipients.url"], RoleAction::Send));
    let mut paid = read_tool(
        "payments.invoices.awaited",
        "Check an invoice a workflow waits for",
        "Use this to check whether the invoice a workflow waits for is paid, or its deposit. Only the workflow runner uses it.",
        z::object([
            ("part", z::enumeration(&["deposit", "all"])),
            ("invoiceId", id().optional()),
            ("opportunityId", id().optional()),
            ("contactId", id().optional()),
            ("since", instant()),
        ]),
        z::object([("state", z::enumeration(&["paid", "on-its-way", "unpaid", "voided", "closed", "none"])), ("number", z::string().nullable())]),
        vec![json!({ "part": "deposit", "invoiceId": EXAMPLE_ID, "since": "2026-11-01T09:00:00.000Z" })],
        handler(awaited),
    );
    paid.nested_in = Some(vec!["workflows.steps.run"]);
    vec![
        paid,
        invoices,
        estimates,
        read_tool(
            "payments.products.list",
            "List products",
            "The catalogue: products with their prices, variants, tags and custom fields, newest first, by name (any part, any case), by the filter and sort every Record list takes (name, description, price in micros, tags, custom fields), or by a smart list of products; trash=true lists the products in the trash instead.",
            page_input().extend([
                ("query", z::string().trim().max(100).optional()),
                ("trash", json_param(z::boolean()).optional()),
                ("filter", json_param(FILTER.clone()).optional()),
                ("sort", list_param(json_param(SORT.clone())).optional()),
                ("smartListId", id().optional()),
            ]),
            page("products", product()).extend([("count", z::number().int())]),
            vec![json!({}), json!({ "query": "retainer" }), json!({ "filter": { "field": "price", "op": "less_than", "value": 50_000_000 } })],
            handler(list_products),
        ),
        read_tool(
            "payments.products.get",
            "Read a product",
            "One product of the catalogue with its prices, variants, tags and custom fields, by its id or by the id of one of its prices (priceId); one in the trash only with trash=true.",
            z::object([("id", id().optional()), ("priceId", id().optional()), ("trash", json_param(z::boolean()).optional())]),
            product(),
            vec![json!({ "id": EXAMPLE_ID })],
            handler(get_product),
        ),
        read_tool(
            "payments.inventory.low",
            "List what is low on stock",
            "The variants with five or fewer left, sold out first, with their product and what is left of each; count says how many there are in all. A variant whose stock is not tracked is never low.",
            z::object([("limit", z::coerce_number().int().min(1).max(200).optional())]),
            z::object([
                ("count", z::number().int()),
                ("variants", z::array(z::object([("id", id()), ("productId", id()), ("productName", z::string()), ("options", z::record(z::string(), z::string())), ("stock", z::number().int())]))),
            ]),
            vec![json!({}), json!({ "limit": 5 })],
            handler(low_stock),
        ),
        read_tool(
            "payments.subscriptions.list",
            "List subscriptions",
            "Subscriptions, newest first, with their status and period end, the product and price each was sold at, its Payment account's provider, how it started (source: checkout, move or manual) and when; by status, Contact, provider, source, the day they started (from, to) or words in the product's name or the Contact's name or email; sort by status, productName, amount, currentPeriodEnd or createdAt. A Role limited to assigned Records shows only its Contacts' subscriptions.",
            list_input().extend([
                ("status", subscription_status().optional()),
                ("contactId", id().optional()),
                ("provider", z::string().trim().min(1).max(60).optional()),
                ("source", z::enumeration(&["checkout", "move", "manual"]).optional()),
            ]),
            page("subscriptions", subscription_listed()),
            vec![json!({}), json!({ "status": "active" })],
            handler(list_subscriptions),
        ),
        read_tool(
            "payments.coupons.list",
            "List coupons",
            "Coupons, newest first, with their code and name, what they take off, the products they apply to, their dates, limits and how many times they were used, and whether they are on; by code or name (any part, any case), where they stand now (status: expired once past their end; else scheduled while their start is still to come; else active when on, off when not; inactive is every one switched off, whatever its dates), or the day they were made (from, to); sort by code, name, redemptions, startsAt, endsAt or createdAt.",
            list_input().extend([("status", z::enumeration(&status_values).optional())]),
            page("coupons", coupon()),
            vec![json!({}), json!({ "query": "SPRING" })],
            handler(list_coupons),
        ),
        read_tool(
            "payments.links.list",
            "List payment links",
            "Payment links, newest first, with their name, page address, items, the Payment account they take payments on, whether they are on and when they were made; by name (any part, any case), whether they are on (active), or the day they were made (from, to); sort by name, active or createdAt.",
            list_input().extend([("active", json_param(z::boolean()).optional())]),
            page("links", payment_link()),
            vec![json!({})],
            handler(list_links),
        ),
        read_tool(
            "payments.taxes.list",
            "List tax rates",
            "Tax rates, in the order they were added, with their rate in basis points, the region of buyers they apply to and the products they cover. payments.settings.get answers them with the rest of the payment settings.",
            page_input(),
            page("taxRates", tax_rate()),
            vec![json!({})],
            handler(list_taxes),
        ),
        read_tool(
            "payments.shipping.list",
            "List shipping rates",
            "Shipping rates, newest first, with the countries they ship to, how they charge (flat, by weight, by order total or pickup), the amount, the free-shipping threshold and whether they are on.",
            page_input(),
            page("shippingRates", shipping_rate()),
            vec![json!({})],
            handler(list_shipping),
        ),
        read_tool(
            "payments.gift-cards.list",
            "List gift cards",
            "Gift cards, newest first, with the last 4 characters of their code (the code spends the card, so only payments.gift-cards.issue answers it, once), what they held and what is left, and the Contact they were issued to; by Contact. A Role limited to assigned Records shows no card issued to a Contact it does not see.",
            page_input().extend([("contactId", id().optional())]),
            page("giftCards", gift_card_listed()),
            vec![json!({})],
            handler(list_gift_cards),
        ),
        read_tool(
            "payments.invoices.schedules.list",
            "List recurring invoice schedules",
            "Recurring invoice schedules, newest first, with their Contact, lines, how often they issue, the next dates, the invoices issued so far and whether a saved card pays them; by Contact. A Role limited to assigned Records shows only its Contacts' schedules.",
            page_input().extend([("contactId", id().optional())]),
            page("schedules", invoice_schedule().extend([("lastIssuedOn", local_date().nullable()), ("contactInTrash", z::boolean())])),
            vec![json!({})],
            handler(list_schedules),
        ),
        read_tool(
            "payments.settings.get",
            "Read payment settings",
            "The payment settings as they stand: the Sub-account's currency (the one new prices, invoices and estimates are in, and a line given without one), whether prices include tax, automatic tax, the tax rates, invoice reminder days and the late fee, retries of failed renewals, the payment methods offered by default, guest checkout, whether gift cards are sold or still hold money (giftCards), and the invoice settings (invoicing: who the Sub-account invoices as, the sender, the title, terms, number prefix and due or expiry days new invoices and estimates start with, part payments and their minimum, the default late fee and tips, receipts, and which messages customers get and in what words). payments.settings.update changes them; the currency is chosen when the Sub-account is made.",
            z::object(Vec::<(&str, Schema)>::new()),
            settings_out_schema(),
            vec![json!({})],
            handler(get_settings),
        ),
        read_tool(
            "payments.money-held.get",
            "Check for anything priced or paid",
            "Whether this Sub-account holds anything priced or paid in its currency yet: a price, invoice, estimate, order, payment, subscription, checkout or cart, payment link, coupon worth an amount, gift card, shipping rate or invoice schedule, those in the trash too, or a late fee or tips of an amount in its payment settings. Its currency can change only while it holds none (clients.update asks this as part of itself).",
            z::object(Vec::<(&str, Schema)>::new()),
            z::object([("held", z::boolean())]),
            vec![json!({})],
            handler(money_held),
        ),
    ]
}

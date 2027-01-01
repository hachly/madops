// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use madops_base::context::{CallResult, Ctx};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::json::stringify;
use madops_base::params;
use madops_base::record::{Place, db_of};
use madops_base::tenant::PrincipalKind;
use serde_json::{Map, Value, json};

use crate::common::{record_event, sql_one, sql_rows};
use crate::deps::Deps;
use crate::ledger::{refund, refundable_micros};
use crate::manual_methods::awaits_by_hand;
use crate::money::format;
use crate::util::{arr, get, js_string, n, numf, s, st};

struct Report {
    tool: &'static str,
    found: &'static str,
    id_field: &'static str,
    takes_order: bool,
    takes_discount: bool,
    takes_payments: bool,
    record: bool,
    takes: Option<&'static str>,
    found_takes: Option<&'static str>,
}

fn report_of(kind: &str) -> Option<Report> {
    match kind {
        "calendars.booking" => Some(Report {
            tool: "calendars.bookings.payment.report",
            found: "calendars.bookings.payment.found",
            id_field: "bookingId",
            takes_order: false,
            takes_discount: true,
            takes_payments: true,
            record: true,
            takes: Some("calendars.bookings.payment.takes"),
            found_takes: Some("calendars.bookings.payment.found-takes"),
        }),
        "sites.submission" => Some(Report {
            tool: "sites.submissions.payment.report",
            found: "sites.submissions.payment.found",
            id_field: "submissionId",
            takes_order: true,
            takes_discount: false,
            takes_payments: false,
            record: false,
            takes: None,
            found_takes: None,
        }),
        _ => None,
    }
}

pub const REPORT_TOOLS: [&str; 3] = ["calendars.bookings.payment.report", "calendars.bookings.payment.takes", "sites.submissions.payment.report"];

fn charge_of(item: &Value) -> Option<&Value> {
    item.get("charge").filter(|c| !c.is_null())
}

pub struct Takes {
    pub records: Vec<String>,
    pub changes: Vec<String>,
}

pub async fn report_takes(ctx: &Ctx, checkouts: &[Value]) -> Result<Takes, Error> {
    let mut records = BTreeSet::new();
    let mut changes = BTreeSet::new();
    for checkout in checkouts {
        let mut refs: Vec<Value> = arr(checkout, "items").iter().filter_map(|i| charge_of(i).map(|c| get(c, "reference").clone())).collect();
        if let Some(reference) = checkout.get("reference").filter(|r| !r.is_null()) {
            refs.push(reference.clone());
        }
        for reference in &refs {
            let Some(to) = report_of(&st(reference, "kind")) else { continue };
            if !to.record {
                continue;
            }
            let tool = if ctx.tenant.principal.kind == PrincipalKind::System { to.found_takes } else { to.takes };
            let named = match tool {
                None => None,
                Some(tool) => {
                    let mut input = Map::new();
                    input.insert(to.id_field.into(), get(reference, "id").clone());
                    Some(ctx.tools().call(tool, Value::Object(input)).await?)
                }
            };
            match named {
                Some(CallResult::Ok { data, .. }) => {
                    for id in arr(&data, "bookingIds") {
                        changes.insert(js_string(id));
                    }
                    for id in arr(&data, "contactIds") {
                        records.insert(js_string(id));
                    }
                }
                _ => {
                    changes.insert(st(reference, "id"));
                }
            }
        }
    }
    Ok(Takes { records: records.into_iter().collect(), changes: changes.into_iter().collect() })
}

struct Owed {
    reference: Value,
    name: String,
    amount: (i64, String),
}

async fn order_payments(db: &Db, place: &Place, checkout: &Value, payment: &Value) -> Result<Vec<Value>, Error> {
    let Some(order_id) = s(checkout, "orderId").filter(|id| !id.is_empty()) else { return Ok(vec![payment.clone()]) };
    sql_rows(
        db,
        "SELECT * FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
            AND (id = $4 OR (order_id = $3 AND status = 'succeeded' AND NOT duplicate AND refunded_micros < amount_micros)) ORDER BY id FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id, st(payment, "id")],
    )
    .await
}

pub async fn report_paid(ctx: &Ctx, deps: &Deps, place: &Place, checkout: &Value, payment: Option<&Value>, total: Option<(i64, String)>) -> Result<(), Error> {
    let paid_by = match payment {
        Some(p) => order_payments(db_of(ctx)?, place, checkout, p).await?,
        None => Vec::new(),
    };
    let whole: (i64, String) = match payment {
        Some(p) => (paid_by.iter().map(|p| n(p, "amount_micros") - n(p, "fee_micros")).sum(), st(p, "currency")),
        None => total.unwrap_or((0, "USD".to_owned())),
    };
    let awaited = payment.is_some_and(awaits_by_hand);
    let charged: Vec<&Value> = arr(checkout, "items").iter().filter(|i| charge_of(i).is_some()).collect();
    let single = charged.len() <= 1;
    let mut owed: Vec<Owed> = Vec::new();
    for item in &charged {
        let c = charge_of(item).unwrap_or(&Value::Null);
        let amount = if single { whole.clone() } else { ((numf(get(c, "amountMicros")) * numf(get(item, "quantity"))) as i64, st(c, "currency")) };
        owed.push(Owed { reference: get(c, "reference").clone(), name: js_string(get(c, "name")), amount });
    }
    if let Some(reference) = checkout.get("reference").filter(|r| !r.is_null()) {
        if !owed.iter().any(|o| get(&o.reference, "kind") == get(reference, "kind") && get(&o.reference, "id") == get(reference, "id")) {
            owed.push(Owed { reference: reference.clone(), name: "this purchase".into(), amount: whole.clone() });
        }
    }
    for o in &owed {
        let Some(to) = report_of(&st(&o.reference, "kind")).filter(|to| !awaited || (to.takes_discount && single)) else { continue };
        let order_id = s(checkout, "orderId").filter(|id| !id.is_empty());
        let order = match &order_id {
            Some(order_id) => {
                sql_one(db_of(ctx)?, "SELECT o.total_micros, o.discount_micros, o.shipping_micros, o.lines, o.currency, (SELECT (l.agreed ->> 'amountMicros')::bigint FROM payments.checkouts c JOIN payments.card_links l ON l.sub_account_id = c.sub_account_id AND l.account_id = c.account_id AND l.id = c.card_link_id
                       WHERE c.sub_account_id = o.sub_account_id AND c.account_id = o.account_id AND c.id = o.checkout_id AND l.agreed -> 'reference' = $4::jsonb) AS card_for_micros,
                       (SELECT sum((l ->> 'discountMicros')::bigint)::bigint FROM jsonb_array_elements(o.lines) l WHERE l ->> 'productId' IS NOT NULL OR l ->> 'tax' IS NOT NULL) AS products_off_micros
                       FROM payments.orders o WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id.as_str(), stringify(&o.reference)]).await?
            }
            None => None,
        };
        let (amount_micros, currency) = (o.amount.0, o.amount.1.clone());
        let tool = if ctx.tenant.principal.kind == PrincipalKind::System { to.found } else { to.tool };
        let tell = |status: &'static str| {
            let mut input = Map::new();
            input.insert(to.id_field.into(), get(&o.reference, "id").clone());
            input.insert("checkoutId".into(), get(checkout, "id").clone());
            if let Some(p) = payment {
                input.insert("paymentId".into(), get(p, "id").clone());
                if to.takes_payments {
                    input.insert("paymentIds".into(), paid_by.iter().map(|p| get(p, "id").clone()).collect());
                }
            }
            if let Some(order_id) = order_id.as_ref().filter(|_| to.takes_order) {
                input.insert("orderId".into(), json!(order_id));
            }
            if let Some(order) = &order {
                let part = |micros: &str| json!({ "amountMicros": n(order, micros), "currency": get(order, "currency") });
                if to.takes_order {
                    input.insert("orderTotal".into(), part("total_micros"));
                }
                if to.takes_discount && single {
                    let listed: i64 = arr(order, "lines").iter().map(|line| n(line, "totalMicros")).sum();
                    let on_top = n(order, "total_micros") != listed - n(order, "discount_micros") + n(order, "shipping_micros");
                    let more: i64 = arr(order, "lines").iter().filter_map(|line| {
                        let taken = get(arr(checkout, "items").iter().find(|i| get(i, "lineId") == get(line, "id"))?, "taken");
                        let agreed = ["tax", "agreedTax", "taxMicros"].iter().any(|k| !get(taken, k).is_null());
                        agreed.then(|| n(taken, "amountMicros") + n(taken, "taxMicros") - n(line, "totalMicros") - if on_top { n(get(line, "tax"), "amountMicros") } else { 0 })
                    }).sum();
                    let off = |micros: &str| json!({ "amountMicros": (n(order, micros) + more).max(0), "currency": get(order, "currency") });
                    input.insert("discount".into(), off("discount_micros"));
                    if n(order, "products_off_micros") + more > 0 {
                        input.insert("discountOnProducts".into(), off("products_off_micros"));
                    }
                }
                if to.takes_payments && !get(order, "card_for_micros").is_null() {
                    input.insert("cardFor".into(), part("card_for_micros"));
                }
            }
            input.insert("status".into(), json!(status));
            input.insert("amount".into(), json!({ "amountMicros": amount_micros, "currency": currency }));
            async move { ctx.tools().call(tool, Value::Object(input)).await }
        };
        let data = match tell(if awaited { "awaited" } else { "paid" }).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(error) => {
                if error.code == ErrorCode::UnknownTool {
                    continue;
                }
                return Err(error.into());
            }
        };
        let refund_of = get(&data, "refund");
        let Some(reason) = refund_of.as_object().and_then(|r| r.get("reason")).cloned() else { continue };
        if amount_micros == 0 {
            continue;
        }
        let why = js_string(&reason);
        let mut left = amount_micros;
        let mut all_back = true;
        for payment in &paid_by {
            let payment_id = st(payment, "id");
            let part = left.min(refundable_micros(payment, 0));
            if part == 0 {
                continue;
            }
            left -= part;
            match refund(ctx, deps, place, payment, part, reason.as_str(), false).await {
                Ok(_) => {}
                Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => {
                    all_back = false;
                    let shown = format(part, &currency);
                    record_event(
                        ctx,
                        "payments.refund-failed",
                        None,
                        "payment",
                        &payment_id,
                        json!({
                            "paymentId": payment_id,
                            "reference": o.reference,
                            "attention": {
                                "key": format!("refund-failed:{payment_id}"),
                                "kind": "refund-failed",
                                "title": format!("A refund of {shown} for {} could not be made", o.name),
                                "detail": format!("{why} {}", error.message),
                                "about": { "kind": "payment", "id": payment_id },
                                "fix": { "label": "Retry the refund", "tool": "payments.refunds.create", "input": { "paymentId": payment_id }, "url": null },
                                "deadline": null,
                                "right": { "module": "payments", "action": "refund" },
                            },
                        }),
                    );
                }
                Err(error) => return Err(error),
            }
        }
        if !all_back {
            continue;
        }
        if let CallResult::Err(error) = tell("refunded").await? {
            if error.code != ErrorCode::UnknownTool {
                return Err(error.into());
            }
        }
    }
    Ok(())
}

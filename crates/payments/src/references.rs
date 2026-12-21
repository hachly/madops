// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use madops_base::context::{CallResult, Ctx};
use madops_base::error::{Error, ErrorCode};
use madops_base::record::Place;
use madops_base::tenant::PrincipalKind;
use serde_json::{Map, Value, json};

use crate::common::record_event;
use crate::deps::Deps;
use crate::ledger::refund;
use crate::money::format;
use crate::util::{arr, get, js_string, n, numf, s, st};

struct Report {
    tool: &'static str,
    found: &'static str,
    id_field: &'static str,
    takes_order: bool,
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
            record: true,
            takes: Some("calendars.bookings.payment.takes"),
            found_takes: Some("calendars.bookings.payment.found-takes"),
        }),
        "sites.submission" => Some(Report {
            tool: "sites.submissions.payment.report",
            found: "sites.submissions.payment.found",
            id_field: "submissionId",
            takes_order: true,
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

pub async fn report_paid(ctx: &Ctx, deps: &Deps, place: &Place, checkout: &Value, payment: Option<&Value>, total: Option<(i64, String)>) -> Result<(), Error> {
    let whole: (i64, String) = match payment {
        Some(p) => (n(p, "amount_micros") - n(p, "fee_micros"), st(p, "currency")),
        None => total.unwrap_or((0, "USD".to_owned())),
    };
    let charged: Vec<&Value> = arr(checkout, "items").iter().filter(|i| charge_of(i).is_some()).collect();
    let single = charged.len() == 1;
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
        let Some(to) = report_of(&st(&o.reference, "kind")) else { continue };
        let (amount_micros, currency) = (o.amount.0, o.amount.1.clone());
        let tool = if ctx.tenant.principal.kind == PrincipalKind::System { to.found } else { to.tool };
        let tell = |status: &'static str| {
            let mut input = Map::new();
            input.insert(to.id_field.into(), get(&o.reference, "id").clone());
            input.insert("checkoutId".into(), get(checkout, "id").clone());
            if let Some(p) = payment {
                input.insert("paymentId".into(), get(p, "id").clone());
            }
            if let Some(order_id) = s(checkout, "orderId").filter(|id| !id.is_empty()) {
                if to.takes_order {
                    input.insert("orderId".into(), json!(order_id));
                }
            }
            input.insert("status".into(), json!(status));
            input.insert("amount".into(), json!({ "amountMicros": amount_micros, "currency": currency }));
            async move { ctx.tools().call(tool, Value::Object(input)).await }
        };
        let data = match tell("paid").await? {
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
        let Some(payment) = payment else { continue };
        if amount_micros == 0 {
            continue;
        }
        let why = js_string(&reason);
        let payment_id = st(payment, "id");
        match refund(ctx, deps, place, payment, amount_micros, reason.as_str()).await {
            Ok(_) => {}
            Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => {
                let shown = format(amount_micros, &currency);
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
                            "detail": format!("{why} The provider refused the refund: {}", error.message),
                            "about": { "kind": "payment", "id": payment_id },
                            "fix": { "label": "Retry the refund", "tool": "payments.refunds.create", "input": { "paymentId": payment_id }, "url": null },
                            "deadline": null,
                            "right": { "module": "payments", "action": "refund" },
                        },
                    }),
                );
                continue;
            }
            Err(error) => return Err(error),
        };
        if let CallResult::Err(error) = tell("refunded").await? {
            if error.code != ErrorCode::UnknownTool {
                return Err(error.into());
            }
        }
    }
    Ok(())
}

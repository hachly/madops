// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::ids::new_id;
use madops_base::params;
use madops_base::record::{EXAMPLE_ID, Place};
use madops_base::runtime::CallOptions;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Surface, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::common::{db_of, place_of, record_event, sql_one, sql_rows};
use crate::ledger::{came_from, invoice_share, is_new_money};
use crate::money::{allot, share};
use crate::pricing::{closes, counts};
use crate::util::{arr, b, get, iso, n, st};

pub const COUNTED: &str = "payments.sale.counted";
pub const WORKER: &str = "payments.net-sales";
const COUNT_WAITING: &str = "payments.sales.count";
const BATCH: usize = 100;
const EACH_PASS: i64 = 2_000;
pub const COUNT_EVERY_MS: u64 = 60_000;

const WAITING: &str = "status = 'succeeded' AND deleted_at IS NULL AND (sale IS NULL OR (sale ->> 'refunded')::bigint IS DISTINCT FROM refunded_micros)";

const PAYMENT: &str = "SELECT p.*, i.opportunity_id,
       coalesce(o.lines, i.lines, jsonb_build_array(jsonb_build_object('productId', coalesce(p.sale #>> '{items,0,productId}', r.product_id::text), 'quantity', s.quantity, 'totalMicros', p.amount_micros - p.tax_micros))) AS lines,
       coalesce(o.tax_micros, i.tax_micros, p.tax_micros) AS sold_tax, coalesce(o.total_micros, i.total_micros, p.amount_micros) AS sold_total,
       coalesce(o.discount_micros, 0) AS discount, coalesce(o.shipping_micros, 0) AS shipping, o.id IS NOT NULL AS ordered,
       CASE WHEN i.id IS NOT NULL THEN NOT EXISTS (SELECT 1 FROM payments.payments q WHERE q.sub_account_id = p.sub_account_id AND q.invoice_id = p.invoice_id AND q.id <> p.id AND (q.sale ->> 'units')::boolean)
            WHEN o.id IS NOT NULL THEN p.method <> 'gift-card' OR p.amount_micros >= o.total_micros
            WHEN CASE WHEN s.terms ->> 'priceId' = r.id::text THEN s.terms ->> 'payments' ELSE r.payments::text END IS NOT NULL THEN coalesce((p.sale ->> 'units')::boolean, s.renewals = 0 AND s.checkout_id IS NULL)
            ELSE r.id IS NOT NULL END AS holds_units,
       (SELECT coalesce(jsonb_agg(to_jsonb(x) ORDER BY x.at, x.id), '[]'::jsonb) FROM (
          SELECT f.id::text AS id, f.created_at AS at, CASE WHEN f.status = 'failed' OR f.deleted_at IS NOT NULL THEN 0 ELSE f.amount_micros - f.fee_micros END AS micros
            FROM payments.refunds f WHERE f.sub_account_id = p.sub_account_id AND f.account_id = p.account_id AND f.payment_id = p.id
          UNION ALL
          SELECT 'dispute:' || d.payment_id || ':' || d.dispute_id, d.updated_at, d.amount_micros
            FROM payments.payment_disputes d WHERE d.sub_account_id = p.sub_account_id AND d.account_id = p.account_id AND d.payment_id = p.id AND d.stage = 'lost') x) AS went_back
  FROM payments.payments p
  LEFT JOIN payments.orders o ON o.sub_account_id = p.sub_account_id AND o.account_id = p.account_id AND o.id = p.order_id
  LEFT JOIN payments.invoices i ON i.sub_account_id = p.sub_account_id AND i.account_id = p.account_id AND i.id = p.invoice_id
  LEFT JOIN payments.subscriptions s ON s.sub_account_id = p.sub_account_id AND s.account_id = p.account_id AND s.id = p.subscription_id AND o.id IS NULL AND i.id IS NULL
  LEFT JOIN payments.prices r ON r.sub_account_id = s.sub_account_id AND r.account_id = s.account_id AND r.id = s.price_id
 WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3";

struct Sold {
    product_id: Value,
    quantity: i64,
    micros: i64,
    paid: i64,
    refunds: Vec<(String, i64)>,
}

impl Sold {
    fn returned(&self, refund_id: &str, currency: &str) -> Result<(i64, i64, i64), Error> {
        let Some(at) = self.refunds.iter().position(|(id, _)| id == refund_id) else { return Ok((0, 0, 0)) };
        let (count, before) = (self.refunds[at].1, self.refunds[..at].iter().map(|(_, count)| count).sum::<i64>());
        let part = |of: i64| Ok::<i64, Error>(share(of, before + count, self.quantity.max(1), currency)? - share(of, before, self.quantity.max(1), currency)?);
        Ok((count, part(self.micros)?, part(self.paid)?))
    }
}

fn sold_lines(p: &Value, currency: &str) -> Result<Vec<Sold>, Error> {
    let lines: Vec<&Value> = arr(p, "lines").iter().filter(|l| counts(l)).collect();
    let totals: Vec<i64> = lines.iter().map(|l| n(l, "totalMicros")).collect();
    let ordered = b(p, "ordered");
    let off = if ordered && lines.iter().all(|l| get(l, "discountMicros").is_null()) { allot(n(p, "discount"), &totals, currency)? } else { lines.iter().map(|l| if ordered { n(l, "discountMicros") } else { 0 }).collect() };
    let tax_inside = !ordered || totals.iter().sum::<i64>() - n(p, "discount") + n(p, "shipping") == n(p, "sold_total");
    Ok(lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let tax = n(l, "taxMicros") + n(get(l, "tax"), "amountMicros");
            let micros = totals[i] - off[i] - if tax_inside { tax } else { 0 };
            let refunds = arr(l, "refunds").iter().filter(|r| !b(r, "failed")).map(|r| (st(r, "id"), n(r, "quantity"))).collect();
            Sold { product_id: get(l, "productId").clone(), quantity: n(l, "quantity"), micros, paid: micros + tax, refunds }
        })
        .collect())
}

pub async fn count_sale(ctx: &Ctx, place: &Place, payment_id: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let Some(p) = sql_one(db, PAYMENT, params![place.sub_account_id.as_str(), place.account_id.as_str(), payment_id]).await? else { return Ok(()) };
    let succeeded = st(&p, "status") == "succeeded" && get(&p, "deleted_at").is_null();
    if !succeeded && get(&p, "sale").is_null() {
        return Ok(());
    }
    let currency = st(&p, "currency");
    let taken = if succeeded && !b(&p, "duplicate") { invoice_share(&p) } else { 0 };
    let closed = |key: &str| arr(&p, "lines").iter().filter(|l| closes(l)).map(|l| n(l, key)).sum::<i64>();
    let (tax, total) = (n(&p, "sold_tax") - closed("taxMicros"), (n(&p, "sold_total") - closed("totalMicros")).max(1));
    let units = taken > 0 && b(&p, "holds_units");
    let lines = sold_lines(&p, &currency)?;
    let mut steps = vec![(payment_id.to_owned(), iso(get(&p, "created_at")), taken)];
    let mut left = taken;
    for back in arr(&p, "went_back") {
        left = (left - n(back, "micros")).max(0);
        steps.push((st(back, "id"), iso(get(back, "at")), left));
    }
    let net = |left: i64, (tax, of): (i64, i64)| Ok::<i64, Error>(left - share(left, tax, of.max(1), &currency)?);
    let mut taxed = (tax, total);
    let alone = taken >= total;
    let mut money = Vec::new();
    let mut items = Vec::new();
    let mut was = 0;
    let mut kept = vec![0; lines.len()];
    let (mut came_to, mut of) = (lines.iter().map(|l| l.micros).collect::<Vec<i64>>(), total - tax);
    for (id, at, left) in steps {
        let before = net(was, taxed)?;
        let back = lines.iter().map(|l| l.returned(&id, &currency)).collect::<Result<Vec<_>, Error>>()?;
        let paid: i64 = back.iter().map(|(_, _, paid)| paid).sum();
        if paid > 0 {
            let named = paid.min(was - left);
            for (i, (_, worth, _)) in back.iter().enumerate() {
                let off = share(*worth, named, paid, &currency)?;
                came_to[i] = kept[i] - if alone { off.min(kept[i]) } else { off };
            }
            let tax_back = share(back.iter().map(|(_, worth, paid)| paid - worth).sum(), named, paid, &currency)?;
            taxed = ((was - before - tax_back).clamp(0, was - named), was - named);
            of = net(was - named, taxed)?;
        }
        let after = net(left, taxed)?;
        let given = if is_new_money(&p) { 0 } else { left - was };
        money.push(json!({ "id": id, "at": at, "micros": after - before - given }));
        for (i, line) in lines.iter().enumerate() {
            let now = share(after, came_to[i], of.max(1), &currency)?;
            let all_back = units && was > 0 && left == 0 && (alone || paid == 0);
            let gone = if all_back { line.quantity - line.refunds.iter().map(|(_, count)| count).sum::<i64>() } else { 0 };
            let sold = if units && was == 0 && left > 0 { line.quantity } else { 0 };
            if line.product_id.is_string() {
                let returned = if was > 0 { back[i].0 } else { 0 };
                items.push(json!({ "id": format!("{id}:{i}"), "at": at, "productId": line.product_id, "quantity": sold - gone - returned, "micros": now - kept[i] }));
            }
            kept[i] = now;
        }
        was = left;
    }
    for gone in arr(get(&p, "sale"), "items") {
        if !items.iter().any(|item| get(item, "id") == get(gone, "id")) {
            items.push(json!({ "id": get(gone, "id"), "at": get(gone, "at"), "productId": get(gone, "productId"), "quantity": 0, "micros": 0 }));
        }
    }
    let sale = json!({ "refunded": n(&p, "refunded_micros"), "units": units, "money": money, "items": items });
    if &sale == get(&p, "sale") {
        return Ok(());
    }
    db.execute(
        "UPDATE payments.payments SET sale = $4::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), payment_id, madops_base::json::stringify(&sale)],
    )
    .await?;
    record_event(
        ctx,
        COUNTED,
        Some(&place.sub_account_id),
        "payment",
        payment_id,
        json!({
            "paymentId": payment_id,
            "contactId": get(&p, "contact_id"),
            "currency": currency,
            "isNewMoney": is_new_money(&p),
            "opportunityId": get(&p, "opportunity_id"),
            "from": came_from(db, place, &p).await?,
            "money": money,
            "items": items,
        }),
    );
    Ok(())
}

pub async fn count_invoice(ctx: &Ctx, place: &Place, invoice_id: &str) -> Result<(), Error> {
    let paid = sql_rows(
        db_of(ctx)?,
        "SELECT id FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND invoice_id = $3 AND sale IS NOT NULL ORDER BY created_at, id",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), invoice_id],
    )
    .await?;
    for row in &paid {
        count_sale(ctx, place, &st(row, "id")).await?;
    }
    Ok(())
}

async fn count_waiting(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let ids: Vec<String> = arr(&input, "paymentIds").iter().filter_map(Value::as_str).map(str::to_owned).collect();
    let waiting = sql_rows(
        db_of(&ctx)?,
        "SELECT id FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) FOR UPDATE SKIP LOCKED",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), ids],
    )
    .await?;
    for row in &waiting {
        count_sale(&ctx, &place, &st(row, "id")).await?;
    }
    Ok(json!({ "counted": waiting.len() }))
}

pub fn tools() -> Vec<Tool> {
    vec![Tool {
        name: COUNT_WAITING,
        title: "Count payments in net sales",
        description: "The platform's own job: counts the payments whose sale, refunds or lost disputes net sales does not hold yet.",
        tables: vec!["payments.payments", "payments.refunds", "payments.payment_disputes", "payments.orders", "payments.invoices", "payments.subscriptions", "payments.prices", "payments.checkouts"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("It only tells Reporting what was sold; no payment changes."),
        permission: Permission { module: "payments", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("It only tells Reporting what was sold; a copy holds no payments.") },
        examples: vec![json!({ "paymentIds": [EXAMPLE_ID] })],
        input: z::object([("paymentIds", z::array(z::uuid()).min(1).max(BATCH))]),
        output: z::object([("counted", z::number().int())]),
        handler: handler(count_waiting),
        ..Tool::default()
    }]
}

pub async fn count_once(platform: Platform) -> Result<(), Error> {
    let sql = format!("SELECT account_id, sub_account_id, id FROM payments.payments WHERE {WAITING} AND engine.place_frozen(account_id, sub_account_id) IS NULL ORDER BY created_at DESC LIMIT $1");
    let waiting = platform.database.system(|db| async move { Ok(db.query(&sql, params![EACH_PASS]).await?) }).await?;
    let mut places: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for row in waiting {
        places.entry((row.string("account_id"), row.string("sub_account_id"))).or_default().push(row.string("id"));
    }
    for ((account_id, sub_account_id), payments) in places {
        let mut left: Vec<&[String]> = payments.chunks(BATCH).rev().collect();
        while let Some(some) = left.pop() {
            let tenant = TenantContext::new(account_id.clone(), Some(sub_account_id.clone()), Principal::new(PrincipalKind::System, WORKER), 1);
            let mut call = CallOptions::new(tenant, Surface::Workflow);
            call.operation_id = Some(json!(format!("{WORKER}-{}", new_id())));
            if let Err(error) = platform.runtime().run(COUNT_WAITING, json!({ "paymentIds": some }), call).await.into_result() {
                if let [payment] = some {
                    report_error(WORKER, &format!("payment {payment} of {sub_account_id} can't be counted: {}: {}", error.code.as_str(), error.message));
                } else {
                    left.extend(some.chunks(1).rev());
                }
            }
        }
    }
    Ok(())
}

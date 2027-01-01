// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::json::js_number;
use madops_base::params;
use madops_base::record::{Place, place_country};
use madops_base::record::country::place_language;
use madops_base::shared::words::{counted, long_day, money_said, number_said, words, words_in};
use serde_json::Value;

use crate::common::sql_one;
use crate::deliveries::delivery_facts;
use crate::manual_methods::{AWAITS_BY_HAND_SQL, manual_methods};
use crate::tax::Rate;
use madops_base::shared::email_layout::EmailBlock;
use crate::util::{arr, filled, get, is_null, n, num, numf, s, st};

pub struct Words {
    pub language: &'static str,
    pub subject: String,
    pub blocks: Vec<EmailBlock>,
    pub delivery: Option<EmailBlock>,
    pub about: Option<(String, String)>,
}

pub fn said(text: impl Into<String>) -> EmailBlock {
    EmailBlock::Text { text: text.into() }
}

pub fn every_said(language: &str, amount: String, line: &Value) -> String {
    let recurring = get(line, "recurring");
    let key = match st(recurring, "interval").as_str() {
        _ if recurring.is_null() => return amount,
        "day" => "server.money.everyDay",
        "week" => "server.money.everyWeek",
        "month" => "server.money.everyMonth",
        _ => "server.money.everyYear",
    };
    counted(language, key, n(recurring, "every").unsigned_abs(), &[("amount", &amount)])
}

pub fn payments_words(language: &str, line: &Value, currency: &str, country: Option<&str>) -> String {
    payments_words_on(language, line, currency, |day| long_day(language, day, country))
}

pub fn payments_words_on(language: &str, line: &Value, currency: &str, day_said: impl Fn(&str) -> String) -> String {
    let pays = get(line, "pays");
    let price = |key: &str| money_said(language, n(pays, key), currency);
    let trial = s(get(line, "trial"), "paysFrom");
    let next = s(get(line, "opens"), "renewsOn").filter(|_| trial.is_none());
    let today = next.is_some();
    let day = trial.or(next).map(|day| day_said(&day));
    let left = n(pays, "payments") - i64::from(today);
    let (first, then) = (price("firstMicros"), every_said(language, price("thenMicros"), line));
    let key = match (left, &day) {
        (..=0, None) => return then,
        (..=0, _) => "server.pays.from",
        (1, None) => "server.pays.onceToday",
        (1, _) => "server.pays.once",
        (_, None) => "server.pays.several",
        _ => "server.pays.severalFrom",
    };
    let each = if left > 1 { every_said(language, first.clone(), line) } else { first.clone() };
    let said = counted(language, key, left.unsigned_abs(), &[("first", &each), ("then", &then), ("day", &day.unwrap_or_default())]);
    if today { words(language, "server.pays.today", &[("first", &first), ("rest", &said)]) } else { said }
}

#[derive(Clone, Copy, Default, PartialEq)]
pub struct PaidParts {
    pub gift_card: i64,
    pub fee: i64,
}

impl PaidParts {
    fn besides_gift_card(self, total: i64) -> i64 {
        total + self.fee - self.gift_card
    }
}

pub async fn paid_parts(db: &Db, place: &Place, order_id: &str) -> Result<PaidParts, Error> {
    let found = sql_one(
        db,
        "SELECT coalesce(sum(amount_micros) FILTER (WHERE method = 'gift-card'), 0)::text AS gift, coalesce(sum(fee_micros), 0)::text AS fee FROM payments.payments
          WHERE sub_account_id = $1 AND account_id = $2 AND order_id = $3 AND status <> 'failed' AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id],
    )
    .await?;
    Ok(found.map_or_else(PaidParts::default, |f| PaidParts { gift_card: n(&f, "gift"), fee: n(&f, "fee") }))
}

fn order_rows(language: &str, order: &Value, paid: PaidParts, rest_key: &str, country: Option<&str>) -> EmailBlock {
    let c = st(order, "currency");
    let money = |micros: i64| money_said(language, micros, &c);
    let say = |key: &str| words(language, key, &[]);
    let total = n(order, "total_micros");
    let discount = n(order, "discount_micros");
    let tax = n(order, "tax_micros");
    let shipping = if is_null(order, "shipping_micros") { None } else { Some(n(order, "shipping_micros")) };
    let lines = arr(order, "lines");
    let subtotal: i64 = lines.iter().map(|l| n(l, "totalMicros")).sum();
    let mut rows: Vec<(String, String)> = lines
        .iter()
        .map(|l| {
            let quantity = numf(get(l, "quantity"));
            let payments = n(get(l, "recurring"), "payments");
            let times = if quantity == 1.0 { String::new() } else { format!("{} × ", number_said(language, &js_number(quantity))) };
            let pays = get(l, "pays");
            let once = discount == 0 && n(pays, "firstMicros") != n(pays, "thenMicros");
            let price = match get(l, "trial") {
                Value::Null if payments > 0 => counted(language, "server.receipt.firstOfPayments", payments.unsigned_abs(), &[("price", &money(n(l, "totalMicros")))]),
                Value::Null if once => money(n(l, "totalMicros")),
                Value::Null => every_said(language, money(n(l, "totalMicros")), l),
                trial => counted(language, "server.order.trial", n(trial, "days").unsigned_abs(), &[("payments", &payments_words(language, l, &c, country))]),
            };
            let day = |key: &str| s(get(l, "opens"), key).map(|day| long_day(language, &day, country));
            let said = match (day("on"), day("renewsOn")) {
                (Some(on), Some(next)) => words(language, "server.order.opensRenews", &[("price", &price), ("day", &on), ("next", &next)]),
                (Some(on), None) => words(language, "server.order.opens", &[("price", &price), ("day", &on)]),
                _ => price,
            };
            (format!("{times}{}", crate::util::js_string(get(l, "description"))), said)
        })
        .collect();
    if discount > 0 || shipping.is_some() || tax > 0 {
        rows.push((say("server.money.subtotal"), money(subtotal)));
    }
    if discount > 0 {
        let label = s(order, "coupon_code").map_or_else(|| say("server.money.discount"), |code| words(language, "server.money.discountCode", &[("code", &code)]));
        rows.push((label, format!("-{}", money(discount))));
    }
    if crate::util::b(order, "pickup") {
        rows.push((say("server.money.pickedUp"), say("server.money.noShipping")));
    } else if let Some(shipping) = shipping {
        rows.push((say("server.money.shipping"), if shipping == 0 { say("server.money.shippingFree") } else { money(shipping) }));
    }
    if tax > 0 {
        let included = total == subtotal - discount + shipping.unwrap_or(0);
        let mut by_rate: Vec<(String, i64)> = Vec::new();
        for line_tax in lines.iter().map(|l| get(l, "tax")).chain(arr(order, "delivery_tax")) {
            if !madops_base::js::truthy(line_tax) || num(get(line_tax, "amountMicros")) == 0 {
                continue;
            }
            let label = format!("{}, {}", crate::util::js_string(get(line_tax, "label")), format_args!("{}%", number_said(language, &js_number(Rate::kept(get(line_tax, "rateBps"), get(line_tax, "ratePpm")).percent()))));
            let amount = num(get(line_tax, "amountMicros"));
            match by_rate.iter_mut().find(|(k, _)| *k == label) {
                Some((_, sum)) => *sum += amount,
                None => by_rate.push((label, amount)),
            }
        }
        let itemised = by_rate.iter().map(|(_, a)| a).sum::<i64>() == tax;
        let (plain, rated) = if included { ("server.money.taxIncluded", "server.money.taxRateIncluded") } else { ("server.money.tax", "server.money.taxRate") };
        if itemised {
            for (label, amount) in &by_rate {
                rows.push((words(language, rated, &[("rate", label)]), money(*amount)));
            }
        } else {
            rows.push((say(plain), money(tax)));
        }
    }
    rows.push((say("server.money.total"), money(total)));
    if paid.gift_card > 0 {
        rows.push((say("server.money.giftCard"), format!("-{}", money(paid.gift_card))));
    }
    if paid.fee > 0 {
        rows.push((say("server.money.fee"), money(paid.fee)));
    }
    if paid != PaidParts::default() {
        rows.push((say(rest_key), money(paid.besides_gift_card(total))));
    }
    EmailBlock::Rows { rows }
}

fn delivery_rows(language: &str, order: &Value, country: Option<&str>) -> Option<EmailBlock> {
    if crate::util::b(order, "pickup") {
        return None;
    }
    let to = delivery_facts(get(order, "customer"), !is_null(order, "shipping_micros"), false);
    let row = |key: &str, value: Option<String>| value.map(|value| (words(language, key, &[]), value));
    let rows: Vec<(String, String)> = [
        row("server.delivery.to", filled(&to, "deliveryName")),
        row("server.delivery.address", filled(&to, "deliveryAddress")),
        row("server.delivery.day", filled(&to, "deliveryDay").map(|day| long_day(language, &day, country))),
        row("server.delivery.card", filled(&to, "deliveryNote")),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!rows.is_empty()).then_some(EmailBlock::Rows { rows })
}

fn order_receipt_words(language: &'static str, order: &Value, paid: PaidParts, country: Option<&str>) -> Words {
    let number = st(order, "number");
    let total = n(order, "total_micros");
    let received = money_said(language, paid.besides_gift_card(total), &st(order, "currency"));
    let trial = arr(order, "lines").iter().find(|l| total == 0 && !is_null(l, "trial"));
    let opens = trial.and_then(|l| s(get(l, "opens"), "on")).map(|on| long_day(language, &on, country));
    let head = match (trial, &opens) {
        (None, _) if paid.gift_card > 0 && paid.besides_gift_card(total) == 0 => "server.order.placed",
        (None, _) => "server.receipt.orderReceived",
        (_, None) => "server.receipt.trialStarted",
        _ => "server.receipt.trialStarts",
    };
    let bought = arr(order, "lines").iter().map(|l| crate::util::js_string(get(l, "description"))).collect::<Vec<_>>().join(", ");
    let values = [("number", number.as_str()), ("amount", received.as_str()), ("day", opens.as_deref().unwrap_or_default())];
    let mut blocks = vec![said(words(language, head, &values)), order_rows(language, order, paid, "server.money.paid", country)];
    blocks.extend(arr(order, "gifts").iter().map(|gift| {
        let on = s(gift, "sendOn").map(|day| long_day(language, &day, country));
        let key = if on.is_some() { "server.receipt.giftOn" } else { "server.receipt.gift" };
        said(words(language, key, &[("name", &st(gift, "name")), ("day", on.as_deref().unwrap_or_default())]))
    }));
    Words { language, subject: words(language, "server.receipt.orderSubject", &values), blocks, delivery: delivery_rows(language, order, country), about: (head == "server.receipt.orderReceived").then_some((bought, received)) }
}

fn placed_words(language: &'static str, order: &Value, paid: PaidParts, waiting: &Value, instructions: &str, country: Option<&str>) -> Words {
    let number = st(order, "number");
    let how = match st(waiting, "method").as_str() {
        "bank-transfer" => "server.order.payByTransfer",
        "check" => "server.order.payByCheque",
        _ => "server.order.payByCash",
    };
    let pay = words_in(language, country, how, &[("amount", &money_said(language, n(waiting, "amount_micros"), &st(order, "currency")))]);
    let say = |key: &str| words(language, key, &[("number", &number)]);
    let told = [Some(said(say("server.order.placed"))), Some(said(pay)), Some(instructions.trim()).filter(|i| !i.is_empty()).map(said), Some(order_rows(language, order, paid, "server.money.amountDue", country))];
    Words { language, subject: say("server.order.placedSubject"), blocks: told.into_iter().flatten().collect(), delivery: delivery_rows(language, order, country), about: None }
}

pub enum Receipt {
    Ready { contact_id: String, words: Words },
    Missing(&'static str),
}

async fn order_told(db: &Db, place: &Place, order_id: &str) -> Result<Option<Value>, Error> {
    sql_one(
        db,
        "SELECT o.number, o.contact_id, o.lines, o.currency, o.shipping_micros, o.pickup, o.discount_micros, o.tax_micros, o.delivery_tax, o.total_micros, o.coupon_code,
                (SELECT k.customer -> 'gifts' FROM payments.checkouts k WHERE k.sub_account_id = o.sub_account_id AND k.account_id = o.account_id AND k.id = o.checkout_id AND o.source IS DISTINCT FROM 'upsell') AS gifts,
                (SELECT k.customer || coalesce(o.delivery, '{}') FROM payments.checkouts k WHERE k.sub_account_id = o.sub_account_id AND k.account_id = o.account_id AND k.id = o.checkout_id) AS customer
           FROM payments.orders o
          WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = $3 AND o.deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id],
    )
    .await
}

pub async fn order_placed(db: &Db, place: &Place, order_id: &str) -> Result<Receipt, Error> {
    let Some(order) = order_told(db, place, order_id).await? else { return Ok(Receipt::Missing("The order is gone.")) };
    let Some(contact_id) = s(&order, "contact_id") else { return Ok(Receipt::Missing("The order names no Contact.")) };
    let waiting = sql_one(
        db,
        &format!("SELECT p.method, p.amount_micros FROM payments.payments p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.order_id = $3 AND p.deleted_at IS NULL AND {AWAITS_BY_HAND_SQL} LIMIT 1"),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id],
    )
    .await?;
    let Some(waiting) = waiting else { return Ok(Receipt::Missing("The order waits for no payment.")) };
    let method = st(&waiting, "method");
    let instructions = manual_methods(db, place, false).await?.iter().find(|m| st(m, "method") == method).map(|m| st(m, "instructions")).unwrap_or_default();
    Ok(Receipt::Ready { contact_id, words: placed_words(place_language(db, place).await?, &order, paid_parts(db, place, order_id).await?, &waiting, &instructions, place_country(db, place).await?.as_deref()) })
}

pub async fn order_receipt(db: &Db, place: &Place, order_id: &str) -> Result<Receipt, Error> {
    let Some(order) = order_told(db, place, order_id).await? else { return Ok(Receipt::Missing("The order is gone.")) };
    let Some(contact_id) = s(&order, "contact_id") else { return Ok(Receipt::Missing("The order names no Contact.")) };
    let paid = paid_parts(db, place, order_id).await?;
    let words = order_receipt_words(place_language(db, place).await?, &order, paid, place_country(db, place).await?.as_deref());
    Ok(Receipt::Ready { contact_id, words })
}

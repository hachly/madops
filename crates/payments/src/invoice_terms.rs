// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::ToolError;
use madops_base::shared::wall_clock::{add_days, add_months, start_of_day};
use madops_base::shared::words::words;
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::common::invalid;
use crate::money::{allot, format, is_whole_minor, money, share};
use crate::schemas::{fee_every, line_money_input, local_date};
use crate::util::{get, num, opt_i64, s};

fn has(value: &Value, key: &str) -> bool {
    value.get(key).is_some_and(|v| !v.is_null())
}

pub fn in_currency(given: &Value, currency: &str, path: &str) -> Result<i64, ToolError> {
    if let Some(other) = s(given, "currency") {
        if other != currency {
            return Err(invalid(path, format!("This invoice is in {currency}, so that amount cannot be in {other}.")));
        }
    }
    let amount = num(get(given, "amountMicros"));
    if amount < 0 || !is_whole_minor(amount, currency) {
        return Err(invalid(path, "Give an amount of 0 or more in whole units of the currency's smallest unit, such as cents."));
    }
    Ok(amount)
}

pub fn discount_input() -> Schema {
    z::object([("amount", line_money_input().optional()), ("bps", z::whole_number_in(Some(1.0), Some(10_000.0)).optional())])
        .refine(|v| has(v, "amount") != has(v, "bps"), "Give an amount or bps, one of them.")
}

pub fn discount_stored(given: Option<&Value>) -> Option<Value> {
    let given = given.filter(|g| !g.is_null())?;
    Some(if has(given, "bps") {
        json!({ "kind": "percent", "bps": num(get(given, "bps")) })
    } else {
        json!({ "kind": "amount", "amountMicros": num(get(get(given, "amount"), "amountMicros")) })
    })
}

pub fn discount_given(stored: Option<&Value>) -> Option<Value> {
    let stored = stored.filter(|v| !v.is_null())?;
    Some(if s(stored, "kind").as_deref() == Some("percent") {
        json!({ "bps": num(get(stored, "bps")) })
    } else {
        json!({ "amount": { "amountMicros": num(get(stored, "amountMicros")) } })
    })
}

pub fn discount_out(stored: Option<&Value>, currency: &str) -> Value {
    let Some(stored) = stored.filter(|v| !v.is_null()) else { return Value::Null };
    if s(stored, "kind").as_deref() == Some("percent") {
        json!({ "amount": null, "bps": num(get(stored, "bps")) })
    } else {
        json!({ "amount": money(num(get(stored, "amountMicros")), currency), "bps": null })
    }
}

pub fn discount_off(given: &Value, base_micros: i64, currency: &str, path: &str) -> Result<i64, ToolError> {
    if has(given, "bps") {
        return share(base_micros, num(get(given, "bps")), 10_000, currency);
    }
    let zero = json!({ "amountMicros": 0 });
    let amount = if has(given, "amount") { get(given, "amount") } else { &zero };
    let off = in_currency(amount, currency, &format!("{path}.amount"))?;
    if off > base_micros {
        return Err(invalid(
            format!("{path}.amount"),
            format!("The discount ({}) is more than the lines come to ({}).", format(off, currency), format(base_micros, currency)),
        ));
    }
    Ok(off)
}

pub fn tips_input() -> Schema {
    z::object([
        ("percentBps", z::array(z::whole_number_in(Some(1.0), Some(10_000.0))).min(1.0).max(3.0).optional()),
        ("amounts", z::array(line_money_input()).min(1.0).max(3.0).optional()),
    ])
    .refine(|v| has(v, "percentBps") != has(v, "amounts"), "Give percentBps or amounts, one of them.")
}

pub fn tips_stored(given: Option<&Value>, currency: &str, path: &str) -> Result<Option<Value>, ToolError> {
    let Some(given) = given.filter(|g| !g.is_null()) else { return Ok(None) };
    if has(given, "percentBps") {
        return Ok(Some(json!({ "kind": "percent", "values": get(given, "percentBps").clone() })));
    }
    let mut values = Vec::new();
    for (i, a) in crate::util::arr(given, "amounts").iter().enumerate() {
        values.push(in_currency(a, currency, &format!("{path}.amounts.{i}"))?);
    }
    for (i, v) in values.iter().enumerate() {
        if *v == 0 {
            return Err(invalid(format!("{path}.amounts.{i}"), "A tip is more than nothing."));
        }
    }
    Ok(Some(json!({ "kind": "amount", "values": values })))
}

fn values_of(stored: &Value) -> Vec<i64> {
    crate::util::arr(stored, "values").iter().map(num).collect()
}

pub fn tips_given(stored: Option<&Value>) -> Option<Value> {
    let stored = stored.filter(|v| !v.is_null())?;
    Some(if s(stored, "kind").as_deref() == Some("percent") {
        json!({ "percentBps": values_of(stored) })
    } else {
        json!({ "amounts": values_of(stored).into_iter().map(|v| json!({ "amountMicros": v })).collect::<Vec<_>>() })
    })
}

pub fn tips_out(stored: Option<&Value>, currency: &str) -> Value {
    let Some(stored) = stored.filter(|v| !v.is_null()) else { return Value::Null };
    if s(stored, "kind").as_deref() == Some("percent") {
        json!({ "percentBps": values_of(stored), "amounts": null })
    } else {
        json!({ "percentBps": null, "amounts": values_of(stored).into_iter().map(|v| money(v, currency)).collect::<Vec<_>>() })
    }
}

pub fn tip_of(stored: Option<&Value>, index: i64, paying_micros: i64, currency: &str, path: &str) -> Result<i64, ToolError> {
    let stored = stored.filter(|v| !v.is_null());
    let values = stored.map(values_of).unwrap_or_default();
    let value = usize::try_from(index).ok().and_then(|i| values.get(i).copied());
    let (Some(stored), Some(value)) = (stored, value) else {
        return Err(invalid(
            path,
            match stored {
                None => "This invoice takes no tips.".to_owned(),
                Some(_) => format!("This invoice offers {} tip {}; pick one by its position, from 0.", values.len(), if values.len() == 1 { "value" } else { "values" }),
            },
        ));
    };
    if s(stored, "kind").as_deref() == Some("percent") { share(paying_micros, value, 10_000, currency) } else { Ok(value) }
}

pub fn part_input() -> Schema {
    z::object([("dueOn", local_date()), ("amount", line_money_input().optional()), ("bps", z::whole_number_in(Some(1.0), Some(10_000.0)).optional())])
}

pub fn payment_schedule_input() -> Schema {
    z::array(part_input()).min(2.0).max(24.0)
}

#[derive(Clone, Debug)]
pub struct StoredPart {
    pub id: String,
    pub due_on: String,
    pub amount_micros: i64,
    pub fee_micros: i64,
    pub bps: Option<i64>,
}

impl StoredPart {
    pub fn of(value: &Value) -> Self {
        Self {
            id: s(value, "id").unwrap_or_default(),
            due_on: s(value, "dueOn").unwrap_or_default(),
            amount_micros: num(get(value, "amountMicros")),
            fee_micros: num(get(value, "feeMicros")),
            bps: opt_i64(value, "bps"),
        }
    }

    pub fn json(&self) -> Value {
        json!({ "id": self.id, "dueOn": self.due_on, "amountMicros": self.amount_micros, "feeMicros": self.fee_micros, "bps": self.bps })
    }
}

pub fn parts_of(value: &Value) -> Vec<StoredPart> {
    value.as_array().map(|a| a.iter().map(StoredPart::of).collect()).unwrap_or_default()
}

pub fn parts_json(parts: &[StoredPart]) -> Value {
    Value::Array(parts.iter().map(StoredPart::json).collect())
}

pub fn parts_stored(given: &[Value], total_micros: i64, currency: &str, issued_on: &str, path: &str) -> Result<Vec<StoredPart>, ToolError> {
    let shares = given.iter().all(|p| has(p, "bps") && !has(p, "amount"));
    let amounts = given.iter().all(|p| has(p, "amount") && !has(p, "bps"));
    if !shares && !amounts {
        return Err(invalid(path, "Give every part an amount, or every part bps: one way for the whole schedule."));
    }
    for (i, p) in given.iter().enumerate() {
        let due = s(p, "dueOn").unwrap_or_default();
        if due.as_str() < issued_on {
            return Err(invalid(format!("{path}.{i}.dueOn"), format!("A part cannot be due ({due}) before the invoice is issued ({issued_on}).")));
        }
        if i > 0 {
            let before = s(&given[i - 1], "dueOn").unwrap_or_default();
            if due <= before {
                return Err(invalid(format!("{path}.{i}.dueOn"), "Each part is due after the one before it."));
            }
        }
    }
    let split: Vec<i64> = if shares {
        let bps: Vec<i64> = given.iter().map(|p| num(get(p, "bps"))).collect();
        let sum: i64 = bps.iter().sum();
        if sum != 10_000 {
            return Err(invalid(path, format!("The parts' shares come to {sum} basis points; they must come to 10000 (100%).")));
        }
        allot(total_micros, &bps, currency)?
    } else {
        let mut split = Vec::new();
        for (i, p) in given.iter().enumerate() {
            split.push(in_currency(get(p, "amount"), currency, &format!("{path}.{i}.amount"))?);
        }
        let sum: i64 = split.iter().sum();
        if sum != total_micros {
            return Err(invalid(path, format!("The parts come to {}, and the invoice to {}: they must be the same.", format(sum, currency), format(total_micros, currency))));
        }
        split
    };
    for (i, v) in split.iter().enumerate() {
        if *v <= 0 {
            return Err(invalid(format!("{path}.{i}"), "Each part asks for more than nothing."));
        }
    }
    Ok(given
        .iter()
        .enumerate()
        .map(|(i, p)| StoredPart {
            id: madops_base::ids::new_id(),
            due_on: s(p, "dueOn").unwrap_or_default(),
            amount_micros: split.get(i).copied().unwrap_or(0),
            fee_micros: 0,
            bps: if shares { Some(num(get(p, "bps"))) } else { None },
        })
        .collect())
}

pub fn parts_given(parts: &[StoredPart]) -> Vec<Value> {
    parts
        .iter()
        .map(|p| match p.bps {
            None => json!({ "dueOn": p.due_on, "amount": { "amountMicros": p.amount_micros } }),
            Some(bps) => json!({ "dueOn": p.due_on, "bps": bps }),
        })
        .collect()
}

pub fn parts_for(parts: &[StoredPart], total_micros: i64, currency: &str, issued_on: &str, path: &str) -> Result<Vec<StoredPart>, ToolError> {
    let again = parts_stored(&parts_given(parts), total_micros, currency, issued_on, path)?;
    Ok(again.into_iter().enumerate().map(|(i, mut p)| {
        if let Some(old) = parts.get(i) {
            p.id = old.id.clone();
        }
        p
    }).collect())
}

#[derive(Clone, Debug)]
pub struct PartState {
    pub part: StoredPart,
    pub owed_micros: i64,
    pub covered_micros: i64,
}

pub fn part_states(parts: &[StoredPart], covered_micros: i64) -> Vec<PartState> {
    let mut left = covered_micros;
    parts
        .iter()
        .map(|p| {
            let owed = p.amount_micros + p.fee_micros;
            let covered = owed.min(left.max(0));
            left -= covered;
            PartState { part: p.clone(), owed_micros: owed, covered_micros: covered }
        })
        .collect()
}

pub fn parts_spread(parts: &[StoredPart], covered_micros: i64, change_micros: i64) -> Option<Vec<StoredPart>> {
    let mut states = part_states(parts, covered_micros);
    let mut less = (-change_micros).max(0);
    if let Some(last) = states.last_mut() {
        last.part.amount_micros += change_micros.max(0);
    } else {
        less = 0;
    }
    for p in states.iter_mut().rev() {
        let off = less.min(p.owed_micros - p.covered_micros).min(p.part.amount_micros);
        p.part.amount_micros -= off;
        less -= off;
    }
    (less == 0).then(|| {
        let left = states.into_iter().map(|p| StoredPart { bps: if change_micros == 0 { p.part.bps } else { None }, ..p.part });
        left.filter(|p| p.amount_micros + p.fee_micros > 0).collect()
    })
}

pub fn parts_closed(parts: &[StoredPart], covered_micros: i64) -> Vec<StoredPart> {
    part_states(parts, covered_micros)
        .into_iter()
        .filter(|p| p.covered_micros > 0)
        .map(|p| if p.covered_micros == p.owed_micros { p.part } else { StoredPart { amount_micros: p.covered_micros, fee_micros: 0, bps: None, ..p.part } })
        .collect()
}

pub fn has_deposit(parts: &[StoredPart]) -> bool {
    parts.len() == 2 || parts.first().is_some_and(|first| parts.iter().any(|p| (p.amount_micros - first.amount_micros).abs() * 100 > first.amount_micros))
}

pub fn part_name(language: &str, parts: &[StoredPart], at: usize) -> String {
    if at == 0 && has_deposit(parts) { words(language, "server.pdf.deposit", &[]) } else { words(language, "server.pdf.partN", &[("n", &(at + 1).to_string())]) }
}

pub fn parts_paid(parts: &[StoredPart], before: i64, after: i64) -> Vec<String> {
    let was = part_states(parts, before);
    part_states(parts, after).iter().enumerate().filter(|(i, now)| now.covered_micros > was[*i].covered_micros).map(|(i, _)| part_name("en", parts, i)).collect()
}

pub fn deposit_in(parts: &[StoredPart], covered_micros: i64) -> bool {
    covered_micros > 0 && parts.first().is_none_or(|p| covered_micros >= p.amount_micros)
}

fn part_status(p: &PartState, today: &str, open: bool) -> &'static str {
    if p.covered_micros >= p.owed_micros {
        return "paid";
    }
    if open && p.part.due_on.as_str() < today {
        return "overdue";
    }
    if p.covered_micros > 0 {
        return "partly-paid";
    }
    if !open || p.part.due_on.as_str() > today { "upcoming" } else { "due" }
}

pub fn parts_out(parts: &[StoredPart], covered_micros: i64, currency: &str, today: &str, open: bool) -> Vec<Value> {
    part_states(parts, covered_micros)
        .iter()
        .enumerate()
        .map(|(i, p)| {
            json!({
                "id": p.part.id,
                "deposit": i == 0 && has_deposit(parts),
                "dueOn": p.part.due_on,
                "amount": money(p.owed_micros, currency),
                "fee": money(p.part.fee_micros, currency),
                "bps": p.part.bps,
                "paid": money(p.covered_micros, currency),
                "status": part_status(p, today, open),
            })
        })
        .collect()
}

pub fn next_part_due(parts: &[StoredPart], covered_micros: i64) -> Option<String> {
    part_states(parts, covered_micros).into_iter().find(|p| p.covered_micros < p.owed_micros).map(|p| p.part.due_on)
}

pub fn late_micros(parts: &[StoredPart], covered_micros: i64, today: &str) -> i64 {
    part_states(parts, covered_micros).iter().filter(|p| p.part.due_on.as_str() < today).map(|p| p.owed_micros - p.covered_micros).sum()
}

pub fn part_amounts(parts: &[StoredPart], covered_micros: i64, today: &str) -> (i64, Vec<i64>) {
    let mut ends = Vec::new();
    let mut through = 0;
    let mut now = 0;
    for p in part_states(parts, covered_micros) {
        let left = p.owed_micros - p.covered_micros;
        if left == 0 {
            continue;
        }
        through += left;
        ends.push(through);
        if p.part.due_on.as_str() <= today || now == 0 {
            now = through;
        }
    }
    (now, ends)
}

fn fee_terms() -> [(&'static str, Schema); 3] {
    [
        ("graceDays", z::whole_number_in(Some(0.0), Some(365.0)).default(json!(0))),
        ("every", fee_every().nullable().optional()),
        ("max", line_money_input().nullable().optional()),
    ]
}

pub fn late_fee_input() -> Schema {
    let [g, e, m] = fee_terms();
    let [g2, e2, m2] = fee_terms();
    z::discriminated_union(
        "kind",
        vec![
            z::object([("kind", z::literal("none"))]),
            z::object([("kind", z::literal("amount")), ("amount", line_money_input()), g, e, m]),
            z::object([("kind", z::literal("percent")), ("bps", z::whole_number_in(Some(1.0), Some(10_000.0))), g2, e2, m2]),
        ],
    )
}

pub fn late_fee_stored(given: Option<&Value>, currency: &str, path: &str) -> Result<Option<Value>, ToolError> {
    let Some(given) = given.filter(|g| !g.is_null()) else { return Ok(None) };
    let kind = s(given, "kind").unwrap_or_default();
    if kind == "none" {
        return Ok(Some(json!({ "kind": "none" })));
    }
    let max = match given.get("max") {
        None | Some(Value::Null) => Value::Null,
        Some(m) => json!(in_currency(m, currency, &format!("{path}.max"))?),
    };
    let every = given.get("every").cloned().unwrap_or(Value::Null);
    let grace = given.get("graceDays").cloned().unwrap_or(Value::Null);
    if kind == "percent" {
        return Ok(Some(json!({ "kind": "percent", "bps": num(get(given, "bps")), "graceDays": grace, "every": every, "maxMicros": max })));
    }
    let amount_micros = in_currency(get(given, "amount"), currency, &format!("{path}.amount"))?;
    if amount_micros == 0 {
        return Err(invalid(format!("{path}.amount"), "A late fee is more than nothing; give kind \"none\" for no late fee."));
    }
    Ok(Some(json!({ "kind": "amount", "amountMicros": amount_micros, "graceDays": grace, "every": every, "maxMicros": max })))
}

fn max_of(stored: &Value) -> Option<i64> {
    opt_i64(stored, "maxMicros")
}

fn every_of(stored: &Value) -> Value {
    stored.get("every").cloned().unwrap_or(Value::Null)
}

pub fn late_fee_given(stored: Option<&Value>) -> Option<Value> {
    let stored = stored.filter(|v| !v.is_null())?;
    let kind = s(stored, "kind").unwrap_or_default();
    if kind == "none" {
        return Some(json!({ "kind": "none" }));
    }
    let max = max_of(stored).map_or(Value::Null, |m| json!({ "amountMicros": m }));
    let grace = num(get(stored, "graceDays"));
    Some(if kind == "percent" {
        json!({ "kind": "percent", "bps": num(get(stored, "bps")), "graceDays": grace, "every": every_of(stored), "max": max })
    } else {
        json!({ "kind": "amount", "amount": { "amountMicros": num(get(stored, "amountMicros")) }, "graceDays": grace, "every": every_of(stored), "max": max })
    })
}

pub fn late_fee_out(stored: Option<&Value>, currency: &str) -> Value {
    let Some(stored) = stored.filter(|v| !v.is_null()) else { return Value::Null };
    let kind = s(stored, "kind").unwrap_or_default();
    json!({
        "kind": kind,
        "amount": if kind == "amount" { money(num(get(stored, "amountMicros")), currency) } else { Value::Null },
        "bps": if kind == "percent" { json!(num(get(stored, "bps"))) } else { Value::Null },
        "graceDays": num(get(stored, "graceDays")),
        "every": every_of(stored),
        "max": max_of(stored).map_or(Value::Null, |m| money(m, currency)),
    })
}

#[derive(Clone, Debug)]
pub struct FeeEvery {
    pub count: i64,
    pub month: bool,
}

#[derive(Clone, Debug)]
pub struct FeePolicy {
    pub flat_micros: Option<i64>,
    pub bps: Option<i64>,
    pub first_day: i64,
    pub every: Option<FeeEvery>,
    pub max_micros: Option<i64>,
}

pub fn policy_of(stored: &Value) -> Option<FeePolicy> {
    let kind = s(stored, "kind").unwrap_or_default();
    if kind == "none" {
        return None;
    }
    let every = match stored.get("every") {
        Some(e @ Value::Object(_)) => Some(FeeEvery { count: num(get(e, "count")), month: s(e, "unit").as_deref() == Some("month") }),
        _ => None,
    };
    Some(FeePolicy {
        flat_micros: if kind == "amount" { Some(num(get(stored, "amountMicros"))) } else { None },
        bps: if kind == "percent" { Some(num(get(stored, "bps"))) } else { None },
        first_day: num(get(stored, "graceDays")) + 1,
        every,
        max_micros: max_of(stored),
    })
}

pub fn fee_at(policy: &FeePolicy, due_on: &str, k: i64, zone: &str) -> Option<i64> {
    let first = add_days(due_on, policy.first_day);
    if k == 0 {
        return Some(start_of_day(&first, zone));
    }
    let every = policy.every.as_ref()?;
    Some(start_of_day(&if every.month { add_months(&first, every.count * k) } else { add_days(&first, every.count * k) }, zone))
}

pub struct DueFee {
    pub amount_micros: i64,
    pub fee_no: i64,
}

pub struct FeeDue {
    pub fee: Option<DueFee>,
    pub next: Option<i64>,
}

pub fn fee_due(policy: &FeePolicy, due_on: &str, position: i64, remaining_micros: i64, room_micros: Option<i64>, now: i64, zone: &str, currency: &str) -> Result<FeeDue, ToolError> {
    let none = || FeeDue { fee: None, next: None };
    if remaining_micros <= 0 || room_micros.is_some_and(|r| r <= 0) {
        return Ok(none());
    }
    let mut k = position;
    let Some(first) = fee_at(policy, due_on, k, zone) else { return Ok(none()) };
    if first > now {
        return Ok(FeeDue { fee: None, next: Some(first) });
    }
    for _ in 0..3660 {
        match fee_at(policy, due_on, k + 1, zone) {
            Some(after) if after <= now => k += 1,
            _ => break,
        }
    }
    let mut amount_micros = match policy.flat_micros {
        Some(flat) => flat,
        None => share(remaining_micros, policy.bps.unwrap_or(0), 10_000, currency)?,
    };
    if let Some(room) = room_micros {
        amount_micros = amount_micros.min(room);
    }
    if amount_micros <= 0 {
        return Ok(none());
    }
    let spent = room_micros.is_some_and(|room| room - amount_micros <= 0);
    Ok(FeeDue { fee: Some(DueFee { amount_micros, fee_no: k }), next: if spent { None } else { fee_at(policy, due_on, k + 1, zone) } })
}

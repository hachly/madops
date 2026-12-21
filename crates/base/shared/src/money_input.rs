// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_schema::{self as z, Ctx, Issue, Schema, Value};
use serde_json::Map;

use crate::money::{MAX_SAFE_INTEGER, micros_of_amount};

pub const CURRENCY_CODE_SOURCE: &str = "^[A-Z]{3}$";
pub const CURRENCY_CODE_MESSAGE: &str = "a currency code of three capital letters, such as USD";

pub fn is_currency_code(text: &str) -> bool {
    text.len() == 3 && text.bytes().all(|b| b.is_ascii_uppercase())
}

pub const MONEY_INPUT_SAID: &str = "Money: amount in dollars (or the currency's own unit), such as 49.99, or amountMicros in millionths, such as 49990000; with its currency.";
pub const MONEY_INPUT_ANY_SAID: &str = "Money: amount in dollars (or the currency's own unit), such as 49.99, or amountMicros in millionths, such as 49990000; currency may be left out.";
pub const MONEY_INPUT_WORDS: [&str; 2] = [MONEY_INPUT_SAID, MONEY_INPUT_ANY_SAID];

#[derive(Clone, Default)]
pub struct MoneyInputRules {
    pub currency: Option<Schema>,
    pub min: Option<i64>,
    pub max: Option<i64>,
}

pub fn currency_code() -> Schema {
    z::string().regex(CURRENCY_CODE_SOURCE, Some(CURRENCY_CODE_MESSAGE))
}

pub fn micros_of_given_amount(amount: f64, currency: Option<&str>, rules: &MoneyInputRules) -> Result<i64, String> {
    let micros = micros_of_amount(amount, currency, "amount").map_err(|e| e.message)?;
    if let Some(min) = rules.min
        && micros < min
    {
        return Err(if min == 0 { "An amount here is 0 or more.".to_owned() } else { "That amount is below the least allowed here.".to_owned() });
    }
    if let Some(max) = rules.max
        && micros > max
    {
        return Err("That amount is above the most allowed here.".to_owned());
    }
    Ok(micros)
}

fn shapes(currency: Schema, rules: &MoneyInputRules) -> Schema {
    let min = rules.min.unwrap_or(-MAX_SAFE_INTEGER);
    let max = rules.max.unwrap_or(MAX_SAFE_INTEGER);
    z::union(vec![
        z::object([("amountMicros", z::number().int().min(min).max(max)), ("currency", currency.clone())]),
        z::object([("amount", z::number()), ("currency", currency)]),
    ])
}

fn micros_of(given: &Map<String, Value>, rules: &MoneyInputRules, ctx: &mut Ctx) -> Option<Value> {
    if let Some(micros) = given.get("amountMicros") {
        return Some(micros.clone());
    }
    let amount = given.get("amount").and_then(Value::as_f64).unwrap_or(f64::NAN);
    match micros_of_given_amount(amount, given.get("currency").and_then(Value::as_str), rules) {
        Ok(micros) => Some(Value::from(micros)),
        Err(message) => {
            ctx.add_issue(Issue::custom(message).at("amount"));
            None
        }
    }
}

pub fn money_input(rules: MoneyInputRules) -> Schema {
    let currency = rules.currency.clone().unwrap_or_else(currency_code);
    shapes(currency, &rules)
        .transform_with(move |given, ctx| {
            let given = given?;
            let given = given.as_object()?;
            let micros = micros_of(given, &rules, ctx)?;
            let mut out = Map::new();
            out.insert("amountMicros".to_owned(), micros);
            out.insert("currency".to_owned(), given.get("currency").cloned().unwrap_or(Value::Null));
            Some(Value::Object(out))
        })
        .describe(MONEY_INPUT_SAID)
}

pub fn money_input_any_currency(rules: MoneyInputRules) -> Schema {
    let currency = rules.currency.clone().unwrap_or_else(currency_code).optional();
    shapes(currency, &rules)
        .transform_with(move |given, ctx| {
            let given = given?;
            let given = given.as_object()?;
            let micros = micros_of(given, &rules, ctx)?;
            let mut out = Map::new();
            out.insert("amountMicros".to_owned(), micros);
            if let Some(currency) = given.get("currency") {
                out.insert("currency".to_owned(), currency.clone());
            }
            Some(Value::Object(out))
        })
        .describe(MONEY_INPUT_ANY_SAID)
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::words::{money_said, number_said, words as said};
use serde_json::{Value, json};

use super::{GREY, Job, LINE, RenderError, js_number, list, stack, text, words};

fn money(language: &str, amount: &Value) -> String {
    money_said(language, amount["amountMicros"].as_f64().unwrap_or_default() as i64, text(&amount["currency"]))
}

fn rate(value: f64) -> String {
    if value.fract() == 0.0 {
        return js_number(value);
    }
    let abs = value.abs();
    let tie = abs.fract() * 32.0 % 2.0 == 1.0;
    let rounded = if tie && abs.next_up() - abs < 0.0001 { (abs * 10_000.0).round() / 10_000.0 } else { format!("{abs:.4}").parse().unwrap_or(abs) };
    js_number(rounded.copysign(value))
}

pub(super) fn row_rules(rows: usize) -> Vec<f64> {
    let mut rules = vec![0.5; rows + 1];
    rules[0] = 0.0;
    rules
}

impl Job<'_> {
    pub(super) fn line_items(&self) -> Result<Value, RenderError> {
        let items = list(&self.data["lines"]);
        self.reserve(items.len().saturating_mul(2048))?;
        let money = |amount: &Value| words(&money(self.language, amount));
        let head = ["item", "quantity", "unitPrice", "amount"]
            .into_iter()
            .enumerate()
            .map(|(i, label)| json!({"text":words(&self.say(label,&[])),"bold":true,"alignment":if i==0 {"left"}else{"right"},"color":"#ffffff","fillColor":self.primary()}))
            .collect();
        let mut rows = vec![Value::Array(head)];
        for line in items {
            let name = text(&line["name"]);
            let description = text(&line["description"]);
            self.reserve(name.len() + description.len())?;
            let item =
                if description.is_empty() { json!({"text":words(name)}) } else { json!({"stack":[{"text":words(name)},{"text":words(description),"fontSize":8,"color":GREY}]}) };
            rows.push(json!([
                item,
                {"text":number_said(self.language,&js_number(line["quantity"].as_f64().unwrap_or_default())),"alignment":"right"},
                {"text":money(&line["unitPrice"]),"alignment":"right"},
                {"text":money(&line["amount"]),"alignment":"right"},
            ]));
        }
        if items.is_empty() {
            rows.push(json!([{"text":words(&self.say("noLines",&[])),"colSpan":4,"color":GREY},"","",""]));
        }
        let mut part = json!({
            "table":{"headerRows":1,"dontBreakRows":true,"widths":["*","auto","auto","auto"]},
            "layout":{"hLineWidth":row_rules(rows.len()),"vLineWidth":0,"hLineColor":LINE,"paddingTop":7,"paddingBottom":7,"paddingLeft":6,"paddingRight":6},
            "margin":[0,8,0,8],
        });
        part["table"]["body"] = Value::Array(rows);
        Ok(part)
    }

    pub(super) fn totals(&self) -> Result<Option<Value>, RenderError> {
        let totals = &self.data["totals"];
        if totals.is_null() {
            return Ok(None);
        }
        let language = self.language;
        let money = |amount: &Value| money(language, amount);
        let own = |key: &str| said(language, &format!("server.money.{key}"), &[]);
        let row = |label: &str, value: String, bold: bool| {
            json!([
                {"text":words(label),"alignment":"right","bold":bold},
                {"text":words(&value),"alignment":"right","bold":bold},
            ])
        };
        let nonzero = |name: &str| totals[name]["amountMicros"].as_f64().unwrap_or_default() != 0.0;
        let mut body = vec![row(&own("subtotal"), money(&totals["subtotal"]), false)];
        if nonzero("discount") {
            body.push(row(&own("discount"), format!("-{}", money(&totals["discount"])), false));
        }
        let taxes = list(&totals["taxes"]);
        self.reserve(taxes.len().saturating_mul(1024))?;
        for tax in taxes {
            let name = text(&tax["name"]);
            self.reserve(name.len())?;
            let percent = format!("{}%", number_said(language, &rate(tax["rate"].as_f64().unwrap_or_default())));
            let of = if tax["base"].is_null() { percent } else { said(language, "server.money.taxBase", &[("rate", &percent), ("base", &money(&tax["base"]))]) };
            body.push(row(&format!("{name} ({of})"), money(&tax["amount"]), false));
        }
        body.push(row(&own("total"), money(&totals["total"]), true));
        for (name, label) in [("paid", own("paid")), ("refunded", self.say("refunded", &[]))] {
            if nonzero(name) {
                body.push(row(&label, money(&totals[name]), false));
            }
        }
        if !totals["amountDue"].is_null() {
            body.push(row(&own("amountDue"), money(&totals["amountDue"]), true));
        }
        let mut block = json!({
            "columns":[{"width":"*","text":""},{"width":"auto","table":{"widths":["auto","auto"]},"layout":"noBorders"}],
            "margin":[0,8,0,8],
        });
        block["columns"][1]["table"]["body"] = Value::Array(body);
        let parts = list(&totals["parts"]);
        let note = text(&totals["tipsNote"]);
        if parts.is_empty() && note.is_empty() {
            return Ok(Some(block));
        }
        let mut schedule = vec![block];
        if !parts.is_empty() {
            schedule.push(json!({"text":words(&self.say("schedule",&[])),"bold":true,"margin":[0,8,0,4]}));
            let payments: Vec<_> = parts
                .iter()
                .map(|part| {
                    json!([
                        {"text":words(text(&part["label"]))},
                        {"text":words(text(&part["dueOn"])),"alignment":"right"},
                        {"text":words(&money(&part["amount"])),"alignment":"right"},
                    ])
                })
                .collect();
            schedule.push(json!({
                "table":{"widths":["*","auto","auto"],"body":payments},
                "layout":{"hLineWidth":row_rules(parts.len()),"vLineWidth":0,"hLineColor":LINE,"paddingTop":4,"paddingBottom":4},
            }));
        }
        if !note.is_empty() {
            schedule.push(json!({"text":words(note),"color":GREY,"margin":[0,8,0,8]}));
        }
        Ok(Some(stack(schedule)))
    }
}

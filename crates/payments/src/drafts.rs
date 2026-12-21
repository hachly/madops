// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::json::same_value;
use madops_base::record::Place;
use madops_base::z::Schema;
use serde_json::{Value, json};

use crate::common::{db_of, invalid, log_place, snap_place, table_of};
use crate::deps::Deps;
use crate::pricing::{Priced, price_lines};
use crate::schemas::{id, line_input};
use crate::tax::{TaxBookOptions, contact_buyer, tax_book};
use crate::util::{get, s};

pub fn draft_line() -> Schema {
    line_input().extend([("id", id().optional()), ("taxRateId", id().nullable().optional())])
}

pub struct DraftSale<'a> {
    pub contact_id: &'a str,
    pub payment_account_id: Option<&'a str>,
    pub automatic_tax: Option<bool>,
    pub discount: Option<&'a Value>,
}

pub async fn draft_lines(ctx: &Ctx, deps: &Deps, place: &Place, sale: DraftSale<'_>, given: Option<&[Value]>, document: &str, current: &[Value], currency: Option<&str>) -> Result<Option<Priced>, Error> {
    let Some(given) = given else { return Ok(None) };
    if given.is_empty() {
        return Err(invalid("lines", format!("{document} needs at least one line.")).into());
    }
    let db = db_of(ctx)?;
    let lines: Vec<Value> = given
        .iter()
        .map(|line| {
            let Value::Object(map) = line else { return line.clone() };
            let mut rest = map.clone();
            let given_rate = rest.remove("taxRateId");
            let rate = match given_rate {
                None => {
                    let line_id = s(line, "id");
                    current.iter().find(|l| line_id.is_some() && s(l, "id") == line_id).map(|l| get(l, "taxRateId").clone()).filter(|r| !r.is_null()).unwrap_or(Value::Null)
                }
                Some(r) => r,
            };
            if !rate.is_null() {
                rest.insert("taxRateId".into(), rate);
            }
            Value::Object(rest)
        })
        .collect();
    let buyer = contact_buyer(db, place, Some(sale.contact_id)).await?;
    let book = tax_book(db, place, TaxBookOptions { deps: Some(deps), payment_account_id: sale.payment_account_id, automatic: sale.automatic_tax, ..Default::default() }).await?;
    Ok(Some(price_lines(db, place, &lines, &buyer, &book, "lines", sale.discount, currency).await?))
}

pub fn same_lines(priced: Option<&Priced>, lines: &[Value]) -> bool {
    priced.is_none_or(|p| same_value(&json!(p.lines), &json!(lines)))
}

pub async fn change_draft(ctx: &Ctx, kind: &str, place: &Place, id: &str, columns: Vec<(&str, Param)>) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let before = snap_place(db, kind, place, id).await?;
    let sets: Vec<String> = columns.iter().enumerate().map(|(i, (name, _))| format!("{name} = ${}", i + 4)).collect();
    let sql = format!(
        "UPDATE payments.{} SET {}, version = version + 1\n      WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        table_of(kind),
        sets.join(", ")
    );
    let mut params: Vec<Param> = vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id)];
    params.extend(columns.into_iter().map(|(_, p)| p));
    db.query(&sql, &params).await?;
    log_place(ctx, kind, place, id, before.as_ref()).await?;
    Ok(())
}

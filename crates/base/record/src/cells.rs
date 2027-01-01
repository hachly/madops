// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use indexmap::IndexMap;
use madops_base_core::db::Db;
use madops_base_core::error::Error;
use madops_base_core::json::JsonObject;
use madops_base_schema as z;
use madops_base_shared::js;
use madops_base_shared::wall_clock::{DateOrder, Written, date_order_of, written_date};
use serde_json::Value;

use crate::country::place_country;
use crate::fields::FieldDef;
use crate::util::Place;

pub static DATE_ORDER: LazyLock<z::Schema> = LazyLock::new(|| {
    z::enumeration(&["dmy", "mdy"]).optional().describe(
        "How the file writes a date with the day and the month in either order, such as 03/11/2026: dmy (day first, 3 November) or mdy (month first, March 11). Absent: as the Sub-account's country writes dates; without one, such a date is not taken.",
    )
});

const YES: [&str; 14] = ["true", "yes", "y", "1", "x", "ja", "oui", "si", "sí", "sì", "sim", "да", "так", "نعم"];
const NO: [&str; 11] = ["false", "no", "n", "0", "nein", "non", "nee", "não", "нет", "ні", "لا"];

pub fn yes_or_no(text: &str) -> Option<bool> {
    let word = js::to_lower(js::trim(text));
    if YES.contains(&word.as_str()) { Some(true) } else { NO.contains(&word.as_str()).then_some(false) }
}

#[derive(Clone, Copy, Debug)]
pub struct CellReader {
    pub order: Option<DateOrder>,
}

impl CellReader {
    pub fn new(given: Option<&Value>, country: Option<&str>) -> Self {
        let order = match given.and_then(Value::as_str) {
            Some("dmy") => Some(DateOrder::Dmy),
            Some("mdy") => Some(DateOrder::Mdy),
            _ => date_order_of(country),
        };
        CellReader { order }
    }

    pub async fn load(db: &Db, place: &Place, given: Option<&Value>) -> Result<Self, Error> {
        Ok(Self::new(given, place_country(db, place).await?.as_deref()))
    }

    pub fn date(&self, cell: &str) -> Result<String, String> {
        match written_date(cell, self.order) {
            Some(Written::Date(date)) => Ok(date.to_string()),
            Some(Written::Ambiguous) => {
                Err("it reads as a date with the day or the month first, and neither the import nor this Sub-account's country says which (give it as YYYY-MM-DD)".to_owned())
            }
            None => {
                let hint = match self.order {
                    Some(DateOrder::Dmy) => " or DD/MM/YYYY",
                    Some(DateOrder::Mdy) => " or MM/DD/YYYY",
                    _ => "",
                };
                Err(format!("not a date (give it as YYYY-MM-DD{hint})"))
            }
        }
    }

    pub fn value(&self, def: &FieldDef, cell: &str) -> Value {
        match def.type_.as_str() {
            "date" => Value::String(self.date(cell).unwrap_or_else(|_| cell.to_owned())),
            "single-choice" => Value::String(def.typed_choice(cell)),
            "multiple-choice" => Value::Array(def.typed_choices(cell).into_iter().map(Value::String).collect()),
            "checkbox" => yes_or_no(cell).map_or_else(|| Value::String(cell.to_owned()), Value::Bool),
            _ => Value::String(cell.to_owned()),
        }
    }

    pub fn values(&self, defs: &[FieldDef], cells: &IndexMap<String, String>) -> JsonObject {
        cells
            .iter()
            .map(|(key, cell)| {
                let def = defs.iter().find(|d| &d.key == key && d.deleted_at.is_none());
                (key.clone(), def.map_or_else(|| Value::String(cell.clone()), |def| self.value(def, cell)))
            })
            .collect()
    }
}

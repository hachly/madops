// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};

use madops_base_core::context::Ctx;
use madops_base_core::db::{Db, Param, Row};
use madops_base_core::error::{Error, ToolError};
use madops_base_core::js::date_read;
use madops_base_core::json::{JsonObject, iso_ms, num, same_value, stringify};
use madops_base_core::visibility::RecordVisibility;
use madops_base_shared::js;
use madops_base_shared::local_time::{SANE_YEARS, in_sane_years};
use madops_base_shared::wall_clock::{Written, instant_at, is_local_date, is_time_zone, written_date};
use madops_base_shared::{MoneyTextErrorReason, number_format_of};
use serde_json::{Map, Value, json};

use crate::cells::yes_or_no;
use crate::choices::names_nothing;
use crate::country::PlaceMoneyText;
use crate::helpers::{can_parse_url, js_date_parse};
use crate::merge_fields::{is_money, merge_text};
use crate::util::{Place, derived_id, invalid, json_object, row_iso, row_version, rows, text};

pub const FIELD_TYPES: [&str; 16] = [
    "text",
    "long-text",
    "number",
    "money",
    "date",
    "checkbox",
    "single-choice",
    "multiple-choice",
    "phone",
    "email",
    "link",
    "file",
    "calculated",
    "datetime",
    "users",
    "rich-text",
];

#[derive(Clone, Debug, PartialEq)]
pub struct FieldDef {
    pub id: String,
    pub key: String,
    pub kind: String,
    pub name: String,
    pub type_: String,
    pub folder_id: String,
    pub required: bool,
    pub options: Vec<String>,
    pub option_images: Value,
    pub former_options: JsonObject,
    pub money: Option<PlaceMoneyText>,
    pub zone: String,
    pub formula: Option<Value>,
    pub condition: Option<Value>,
    pub deleted_at: Option<String>,
    pub version: i64,
}

impl FieldDef {
    pub fn formula_op(&self) -> Option<&str> {
        self.formula.as_ref()?.get("op")?.as_str()
    }

    pub fn formula_ids(&self) -> Vec<String> {
        self.formula.as_ref().and_then(|f| f.get("fieldIds")).and_then(Value::as_array).map_or_else(Vec::new, |ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect())
    }

    pub fn condition_field_id(&self) -> Option<&str> {
        self.condition.as_ref()?.get("fieldId")?.as_str()
    }

    pub fn option_called(&self, text: &str) -> Option<String> {
        let wanted = js::to_lower(js::trim(text));
        let called = |name: &str| js::to_lower(name) == wanted;
        self.options.iter().find(|o| called(o)).cloned().or_else(|| {
            let (_, now) = self.former_options.iter().find(|(old, _)| called(old))?;
            now.as_str().filter(|now| self.options.iter().any(|o| o == now)).map(str::to_owned)
        })
    }

    pub fn takes_currency(&self, currency: &str) -> bool {
        currency.is_empty() || self.money.as_ref().is_none_or(|m| m.currency.is_empty() || m.currency == currency)
    }

    pub fn number_in(&self, text: &str) -> Result<f64, Option<String>> {
        if js::trim(text).is_empty() {
            return Err(None);
        }
        let plain = Some(js::number(text)).filter(|n| n.is_finite());
        if let Some(n) = plain.filter(|_| self.type_ != "money") {
            return Ok(n);
        }
        let reader = self.money.clone().unwrap_or_else(|| PlaceMoneyText { currency: String::new(), format: number_format_of(None) });
        match reader.read(text) {
            Ok(micros) => Ok(micros as f64 / 1e6),
            Err(error) => plain.ok_or((error.reason == MoneyTextErrorReason::Currency && self.type_ == "money").then_some(error.message)),
        }
    }

    fn own_time(&self, text: &str) -> Option<String> {
        let (at, false) = date_read(text).filter(|_| text.contains(':'))? else { return None };
        let wall = iso_ms(at);
        in_sane_years(&wall).then(|| iso_ms(instant_at(&wall[..10], &wall[11..19], &self.zone) + at.rem_euclid(1000)))
    }

    pub fn asked_value(&self, value: &Value) -> Value {
        match value {
            Value::Array(items) => Value::Array(items.iter().map(|item| self.asked_value(item)).collect()),
            Value::String(text) if index_type_of(&self.type_) == "number" => self.number_in(text).map_or_else(|_| value.clone(), num),
            Value::String(text) if self.type_ == "datetime" => self.own_time(text).map_or_else(|| value.clone(), Value::String),
            Value::String(text) => self.option_called(text).map_or_else(|| value.clone(), Value::String),
            _ => value.clone(),
        }
    }
}

pub fn index_type_of(type_: &str) -> &'static str {
    match type_ {
        "number" | "money" | "calculated" => "number",
        "date" | "datetime" => "date",
        "checkbox" => "boolean",
        _ => "text",
    }
}

pub fn field_out(def: &FieldDef) -> Value {
    let mut out = json!({
        "id": def.id,
        "key": def.key,
        "kind": def.kind,
        "name": def.name,
        "type": def.type_,
        "folderId": def.folder_id,
        "required": def.required,
        "options": def.options,
        "optionImages": def.option_images,
        "formula": def.formula.clone().unwrap_or(Value::Null),
        "condition": def.condition.clone().unwrap_or(Value::Null),
    });
    if !def.former_options.is_empty() {
        out["formerOptions"] = Value::Object(def.former_options.clone());
    }
    out
}

pub fn field_snapshot(def: &FieldDef) -> Value {
    let mut out = field_out(def);
    if let Value::Object(map) = &mut out {
        map.remove("formerOptions");
        map.insert("deletedAt".into(), def.deleted_at.clone().map_or(Value::Null, Value::String));
    }
    out
}

pub const FIELD_COLUMNS: &str = "id, key, kind, name, type, folder_id, required, options, option_images, former_options, formula, condition, deleted_at, version,
     CASE WHEN type IN ('money', 'datetime') THEN (SELECT jsonb_build_object('currency', c.currency, 'country', c.country, 'zone', c.time_zone) FROM client_settings c
       WHERE c.sub_account_id = field_definitions.sub_account_id AND c.account_id = field_definitions.account_id) END AS place";

pub fn to_def(row: &Row) -> FieldDef {
    let nonnull = |v: Value| if v.is_null() { None } else { Some(v) };
    let settings = json_object(&row.value("place"));
    let place = |key: &str| settings.get(key).and_then(Value::as_str);
    FieldDef {
        id: row.string("id"),
        key: row.string("key"),
        kind: row.string("kind"),
        name: row.string("name"),
        type_: row.string("type"),
        folder_id: row.string("folder_id"),
        required: row.bool("required").unwrap_or(false),
        options: row.value("options").as_array().map_or_else(Vec::new, |o| o.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
        option_images: nonnull(row.value("option_images")).unwrap_or_else(|| Value::Object(Map::new())),
        former_options: json_object(&row.value("former_options")),
        money: (row.string("type") == "money").then(|| PlaceMoneyText { currency: place("currency").unwrap_or("USD").to_owned(), format: number_format_of(place("country")) }),
        zone: place("zone").filter(|zone| is_time_zone(zone)).unwrap_or("UTC").to_owned(),
        formula: nonnull(row.value("formula")),
        condition: nonnull(row.value("condition")),
        deleted_at: row_iso(row, "deleted_at"),
        version: row_version(row, "version"),
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LoadFields {
    pub deleted: bool,
    pub lock: bool,
}

pub async fn load_fields(db: &Db, place: &Place, kind: Option<&str>, options: LoadFields) -> Result<Vec<FieldDef>, Error> {
    let sql = format!(
        "SELECT {FIELD_COLUMNS} FROM field_definitions
     WHERE sub_account_id = $1 AND account_id = $2 AND ($3::text IS NULL OR kind = $3) {}
     ORDER BY created_at, id {}",
        if options.deleted { "" } else { "AND deleted_at IS NULL" },
        if options.lock { "FOR UPDATE" } else { "" }
    );
    let found = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), Param::from(kind.map(str::to_owned))]).await?;
    Ok(found.iter().map(to_def).collect())
}

pub async fn load_field(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<FieldDef>, Error> {
    let sql = format!("SELECT {FIELD_COLUMNS} FROM field_definitions WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" });
    let found = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
    Ok(found.first().map(to_def))
}

pub fn default_folder_id(place: &Place, kind: &str) -> String {
    derived_id(&["field-folder", &place.account_id, &place.sub_account_id, kind])
}

pub const DEFAULT_FOLDER_NAME: &str = "General";

pub async fn ensure_default_folder(db: &Db, place: &Place, kind: &str) -> Result<String, Error> {
    let id = default_folder_id(place, kind);
    db.query(
        "INSERT INTO field_folders (sub_account_id, account_id, id, kind, name, position, is_default)
     VALUES ($1, $2, $3, $4, $5, 0, true) ON CONFLICT DO NOTHING",
        &[text(&place.sub_account_id), text(&place.account_id), text(&id), text(kind), text(DEFAULT_FOLDER_NAME)],
    )
    .await?;
    Ok(id)
}

pub fn hidden_keys(defs: &[FieldDef], visibility: &RecordVisibility) -> BTreeSet<String> {
    let mut hidden = madops_base_shared::with_other_forms_set(visibility.hidden_fields.iter());
    let by_id: HashMap<&str, &FieldDef> = defs.iter().map(|d| (d.id.as_str(), d)).collect();
    let mut grew = true;
    while grew {
        grew = false;
        for def in defs {
            if hidden.contains(&def.key) {
                continue;
            }
            let mut from = def.formula_ids();
            if def.condition.is_some() {
                from.push(def.condition_field_id().unwrap_or("").to_owned());
            }
            if from.iter().any(|id| by_id.get(id.as_str()).is_some_and(|d| hidden.contains(&d.key))) {
                hidden.insert(def.key.clone());
                grew = true;
            }
        }
    }
    hidden
}

pub async fn hidden_file_fields(ctx: &Ctx, place: &Place, kind: &str) -> Result<BTreeSet<String>, Error> {
    if ctx.visibility.hidden_fields.is_empty() {
        return Ok(BTreeSet::new());
    }
    let defs = load_fields(crate::util::db_of(ctx)?, place, Some(kind), LoadFields { deleted: true, lock: false }).await?;
    let hidden = hidden_keys(&defs, &ctx.visibility);
    Ok(defs.iter().filter(|d| hidden.contains(&d.key)).map(|d| d.id.clone()).collect())
}

fn type_words(type_: &str) -> &'static str {
    match type_ {
        "text" => "text",
        "long-text" => "long text",
        "number" => "number",
        "money" => "money",
        "date" => "date",
        "checkbox" => "checkbox",
        "single-choice" => "single choice",
        "multiple-choice" => "multiple choice",
        "phone" => "phone",
        "email" => "email",
        "link" => "link",
        "file" => "file",
        "calculated" => "calculated",
        "datetime" => "date and time",
        "users" => "team members",
        "rich-text" => "formatted text",
        _ => "undefined",
    }
}

fn article(word: &str) -> &'static str {
    if word.starts_with(['a', 'e', 'i', 'o', 'u']) { "an" } else { "a" }
}

pub(crate) fn is_id_shaped(text: &str) -> bool {
    text.len() == 36 && text.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

pub fn check_value(def: &FieldDef, value: &Value, path: &str) -> Result<Value, ToolError> {
    let word = type_words(&def.type_);
    let refuse = |detail: String| invalid(path, format!("{} is {} {} field: {}", def.name, article(word), word, detail));
    if def.type_ == "calculated" {
        return Err(invalid(path, format!("{} is calculated from other fields, so it is read-only.", def.name)));
    }
    if value.is_null() {
        return Ok(Value::Null);
    }
    match def.type_.as_str() {
        "text" | "long-text" | "rich-text" => {
            let Value::String(text) = value else { return Err(refuse("give text.".into())) };
            if js::len16(text) > if def.type_ == "text" { 2048 } else { 50_000 } {
                return Err(refuse("the text is too long.".into()));
            }
            Ok(value.clone())
        }
        "number" | "money" => {
            let n = match value {
                Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
                Value::String(s) => match def.number_in(s) {
                    Ok(n) => n,
                    Err(Some(why)) => return Err(refuse(why)),
                    Err(None) => f64::NAN,
                },
                _ => f64::NAN,
            };
            if !n.is_finite() {
                return Err(refuse(format!("{} is not a number{}.", stringify(value), if def.type_ == "money" { ", so it is not an amount of money" } else { "" })));
            }
            Ok(num(n))
        }
        "date" => {
            let ok = value.as_str().is_some_and(|t| is_local_date(&js::slice(t, 0, Some(10))) && js_date_parse(t).is_some());
            if !ok {
                return Err(refuse("give a date such as 2026-11-04.".into()));
            }
            let t = value.as_str().unwrap_or("");
            if !in_sane_years(t) {
                return Err(refuse(format!("give a date between the years {} and {}, such as 2026-11-04.", SANE_YEARS.from, SANE_YEARS.to)));
            }
            Ok(Value::String(js::slice(t, 0, Some(10))))
        }
        "checkbox" => match value {
            Value::Bool(_) => Ok(value.clone()),
            _ => Err(refuse("give true or false.".into())),
        },
        "single-choice" => match value.as_str().and_then(|text| def.option_called(text)) {
            Some(found) => Ok(Value::String(found)),
            None => Err(refuse(format!("{} is not one of its options: {}.", stringify(value), def.options.join(", ")))),
        },
        "multiple-choice" => {
            let list = match value {
                Value::Array(items) => items.clone(),
                Value::String(text) => def.choices(text).into_iter().map(Value::String).collect(),
                other => vec![other.clone()],
            };
            let mut out: Vec<String> = Vec::new();
            for item in &list {
                let Some(found) = item.as_str().and_then(|text| def.option_called(text)) else {
                    return Err(refuse(format!("{} is not one of its options: {}.", stringify(item), def.options.join(", "))));
                };
                if !out.contains(&found) {
                    out.push(found);
                }
            }
            Ok(json!(out))
        }
        "email" => match value.as_str() {
            Some(t) if madops_base_shared::is_email_shaped(js::trim(t)) => Ok(Value::String(js::to_lower(js::trim(t)))),
            _ => Err(refuse("give an email address.".into())),
        },
        "phone" => match value.as_str() {
            Some(t) if t.chars().filter(char::is_ascii_digit).count() >= 6 => Ok(Value::String(js::trim(t).to_owned())),
            _ => Err(refuse("give a phone number.".into())),
        },
        "link" => match value.as_str() {
            Some(t) if can_parse_url(t) => Ok(value.clone()),
            _ => Err(refuse("give a web address.".into())),
        },
        "file" => match value.as_str() {
            Some(t) if is_id_shaped(t) => Ok(value.clone()),
            _ => Err(refuse("give a file id from records.files.upload.".into())),
        },
        "datetime" => {
            let shaped = |t: &str| {
                let b = t.as_bytes();
                b.len() >= 16
                    && b[..4].iter().all(u8::is_ascii_digit)
                    && b[4] == b'-'
                    && b[5..7].iter().all(u8::is_ascii_digit)
                    && b[7] == b'-'
                    && b[8..10].iter().all(u8::is_ascii_digit)
                    && b[10] == b'T'
                    && b[11..13].iter().all(u8::is_ascii_digit)
                    && b[13] == b':'
                    && b[14..16].iter().all(u8::is_ascii_digit)
            };
            let parsed = value.as_str().filter(|t| shaped(t) && is_local_date(&js::slice(t, 0, Some(10)))).and_then(js_date_parse);
            let Some(at) = parsed else { return Err(refuse("give a date and time such as 2026-11-04T15:30:00Z.".into())) };
            if !in_sane_years(value.as_str().unwrap_or("")) {
                return Err(refuse(format!("give a date and time between the years {} and {}, such as 2026-11-04T15:30:00Z.", SANE_YEARS.from, SANE_YEARS.to)));
            }
            Ok(Value::String(value.as_str().and_then(|t| def.own_time(t)).unwrap_or_else(|| iso_ms(at))))
        }
        "users" => {
            let list = match value {
                Value::Array(items) => items.clone(),
                other => vec![other.clone()],
            };
            let mut out: Vec<String> = Vec::new();
            for item in &list {
                match item.as_str() {
                    Some(t) if is_id_shaped(t) => {
                        if !out.iter().any(|o| o == t) {
                            out.push(t.to_owned());
                        }
                    }
                    _ => return Err(refuse("give User ids from users.list.".into())),
                }
            }
            if out.len() > 50 {
                return Err(refuse("give at most 50 team members.".into()));
            }
            Ok(json!(out))
        }
        _ => Ok(Value::Null),
    }
}

#[derive(Clone, Debug)]
enum Input {
    Stored(String),
    Step(usize),
}

#[derive(Clone, Debug)]
struct Calculation {
    id: String,
    op: String,
    field_ids: Vec<String>,
    inputs: Vec<Input>,
    pending: usize,
    next: Vec<usize>,
    value: Option<f64>,
}

#[derive(Clone, Debug)]
struct Plan {
    fields: Vec<Calculation>,
    order: Vec<usize>,
}

fn calculations(defs: &[FieldDef]) -> Option<Plan> {
    let mut fields: Vec<Calculation> = Vec::new();
    for field in defs {
        if field.type_ != "calculated" || field.formula.is_none() {
            continue;
        }
        fields.push(Calculation {
            id: field.id.clone(),
            op: field.formula_op().unwrap_or("").to_owned(),
            field_ids: field.formula_ids(),
            inputs: Vec::new(),
            pending: 0,
            next: Vec::new(),
            value: None,
        });
    }
    if fields.is_empty() {
        return None;
    }
    let mut by_id: HashMap<String, usize> = HashMap::new();
    for (i, field) in fields.iter().enumerate() {
        by_id.insert(field.id.clone(), i);
    }
    let mut order: Vec<usize> = Vec::new();
    for step in 0..fields.len() {
        if fields[step].op != "days-between" {
            for id in fields[step].field_ids.clone() {
                match by_id.get(&id) {
                    Some(&input) => {
                        fields[step].inputs.push(Input::Step(input));
                        fields[input].next.push(step);
                        fields[step].pending += 1;
                    }
                    None => fields[step].inputs.push(Input::Stored(id)),
                }
            }
        }
        if fields[step].pending == 0 {
            order.push(step);
        }
    }
    let mut at = 0;
    while at < order.len() {
        let step = order[at];
        for next in fields[step].next.clone() {
            fields[next].pending -= 1;
            if fields[next].pending == 0 {
                order.push(next);
            }
        }
        at += 1;
    }
    Some(Plan { fields, order })
}

fn calculate(plan: &Plan, step: usize, values: &JsonObject) -> Option<f64> {
    let field = &plan.fields[step];
    if field.op == "days-between" {
        let a = field.field_ids.first().and_then(|id| values.get(id));
        let b = field.field_ids.get(1).and_then(|id| values.get(id));
        let (Some(Value::String(a)), Some(Value::String(b))) = (a, b) else { return None };
        let (Some(start), Some(end)) = (js_date_parse(a), js_date_parse(b)) else { return None };
        return Some(((end - start) as f64 / 86_400_000.0 + 0.5).floor());
    }
    let mut result = 0.0;
    let mut first = true;
    for input in &field.inputs {
        let n = match input {
            Input::Stored(id) => values.get(id).and_then(|v| if v.is_number() { v.as_f64() } else { None }),
            Input::Step(i) => plan.fields[*i].value,
        };
        let n = n.filter(|n| n.is_finite())?;
        result = if field.op == "sum" {
            result + n
        } else if first {
            n
        } else {
            result - n
        };
        first = false;
    }
    Some(result)
}

fn evaluate(plan: &mut Option<Plan>, stored: &JsonObject) -> JsonObject {
    let mut out = stored.clone();
    let Some(plan) = plan else { return out };
    for field in &plan.fields {
        out.shift_remove(&field.id);
    }
    for at in 0..plan.order.len() {
        let step = plan.order[at];
        plan.fields[step].value = calculate(plan, step, &out);
    }
    for field in &plan.fields {
        out.insert(field.id.clone(), field.value.map_or(Value::Null, num));
    }
    out
}

pub fn with_calculated(defs: &[FieldDef], stored: &JsonObject) -> JsonObject {
    evaluate(&mut calculations(defs), stored)
}

pub fn values_by_key(defs: &[FieldDef], stored: &JsonObject, hidden: &BTreeSet<String>) -> JsonObject {
    let all = with_calculated(defs, stored);
    let mut out = JsonObject::new();
    for def in defs {
        if def.deleted_at.is_some() || hidden.contains(&def.key) {
            continue;
        }
        out.insert(def.key.clone(), all.get(&def.id).cloned().unwrap_or(Value::Null));
    }
    out
}

fn filled(def: &FieldDef, value: &Value) -> Option<Value> {
    let kind = def.type_.as_str();
    if ["multiple-choice", "users"].contains(&kind) {
        return match value.as_str() {
            Some(text) if names_nothing(text) => None,
            _ => Some(value.clone()),
        };
    }
    if value.as_object().is_some_and(Map::is_empty) {
        return None;
    }
    let bought = merge_text(value, None).filter(|names| kind != "checkbox" && !names.is_empty()).map_or(Value::Bool(true), Value::String);
    let one = match value.as_array().map(Vec::as_slice) {
        Some([]) => return None,
        Some(items) if items.iter().all(|item| item.get("priceId").is_some()) => &bought,
        Some([only]) => only,
        _ => value,
    };
    let text = |value: &Value| merge_text(value, None).filter(|text| !text.is_empty());
    if ["text", "long-text", "rich-text"].contains(&kind) {
        return Some(text(one).map_or_else(|| value.clone(), Value::String));
    }
    if one.as_str().is_some_and(|text| js::trim(text).is_empty()) {
        return None;
    }
    let turned = match (kind, one) {
        ("checkbox", _) => text(one).as_deref().and_then(yes_or_no).map(Value::Bool),
        ("number" | "money", _) => is_money(one).map(|(micros, currency)| if def.takes_currency(currency) { num(micros / 1e6) } else { json!(format!("{currency} {}", js::number_string(micros / 1e6))) }),
        ("date", Value::String(written)) if !is_local_date(&js::slice(written, 0, Some(10))) => match written_date(written, None) {
            Some(Written::Date(date)) => Some(Value::String(date.to_string())),
            _ => None,
        },
        (_, Value::Number(_) | Value::Bool(_)) => text(one).map(Value::String),
        _ => None,
    };
    Some(turned.unwrap_or_else(|| one.clone()))
}

pub fn filled_values(defs: &[FieldDef], given: &JsonObject) -> JsonObject {
    let def = |key: &String| defs.iter().find(|d| &d.key == key && d.deleted_at.is_none());
    given.iter().filter_map(|(key, value)| def(key).map_or_else(|| Some(value.clone()), |def| filled(def, value)).map(|value| (key.clone(), value))).collect()
}

pub fn apply_values(defs: &[FieldDef], stored: &JsonObject, given: &JsonObject, hidden: &BTreeSet<String>, path: &str) -> Result<JsonObject, ToolError> {
    let mut next = stored.clone();
    for (key, value) in given {
        let def = defs.iter().find(|d| &d.key == key && d.deleted_at.is_none());
        let Some(def) = def.filter(|_| !hidden.contains(key)) else {
            return Err(invalid(format!("{path}.{key}"), format!("There is no field \"{key}\".")));
        };
        let checked = check_value(def, value, &format!("{path}.{key}"))?;
        if checked.is_null() {
            next.shift_remove(&def.id);
        } else {
            next.insert(def.id.clone(), checked);
        }
    }
    Ok(next)
}

fn matches_condition(condition: &Value, values: &JsonObject) -> bool {
    let field = condition.get("fieldId").and_then(Value::as_str).unwrap_or("");
    let value = values.get(field);
    match condition.get("op").and_then(Value::as_str) {
        Some("is") => same_value(value.unwrap_or(&Value::Null), condition.get("value").unwrap_or(&Value::Null)),
        Some("not_empty") => match value {
            None | Some(Value::Null) => false,
            Some(Value::String(s)) => !s.is_empty(),
            Some(Value::Array(a)) => !a.is_empty(),
            Some(_) => true,
        },
        Some("more_than") => match (value.and_then(Value::as_f64), condition.get("value").and_then(Value::as_f64)) {
            (Some(a), Some(b)) => a > b,
            _ => false,
        },
        _ => false,
    }
}

pub fn check_required(defs: &[FieldDef], values: &JsonObject, path: &str, before: Option<&JsonObject>) -> Result<(), ToolError> {
    let mut computed: Option<JsonObject> = None;
    let empty = |value: Option<&Value>| matches!(value, None | Some(Value::Null)) || value.and_then(Value::as_str) == Some("");
    for def in defs {
        if !def.required || def.deleted_at.is_some() || def.type_ == "calculated" {
            continue;
        }
        if let Some(condition) = &def.condition {
            let all = computed.get_or_insert_with(|| with_calculated(defs, values));
            if !matches_condition(condition, all) {
                continue;
            }
        }
        let excused = match before {
            Some(before) => empty(before.get(&def.id)),
            None => def.type_ == "file",
        };
        if !excused && empty(values.get(&def.id)) {
            return Err(invalid(format!("{path}.{}", def.key), format!("{} is required.", def.name)));
        }
    }
    Ok(())
}

pub(crate) const INDEX_UNITS: usize = 2_000;
pub(crate) const INDEX_BYTES: usize = 2_048;

pub fn index_text(value: &str) -> String {
    if js::len16(value) * 3 <= INDEX_BYTES {
        return value.to_owned();
    }
    let mut units = 0;
    let mut cut = value.len();
    for (at, c) in value.char_indices() {
        if units + c.len_utf16() > INDEX_UNITS {
            cut = at;
            break;
        }
        units += c.len_utf16();
    }
    let text = &value[..cut];
    if text.len() <= INDEX_BYTES {
        return text.to_owned();
    }
    let mut end = 0;
    for (at, c) in text.char_indices() {
        if at + c.len_utf8() > INDEX_BYTES {
            break;
        }
        end = at + c.len_utf8();
    }
    text[..end].to_owned()
}

fn index_value(def: &FieldDef, value: Option<&Value>) -> Vec<(&'static str, Value)> {
    let Some(value) = value.filter(|v| !v.is_null()) else { return Vec::new() };
    match index_type_of(&def.type_) {
        "number" => value.as_f64().filter(|n| n.is_finite() && value.is_number()).map_or_else(Vec::new, |_| vec![("number", value.clone())]),
        "date" => value.as_str().map_or_else(Vec::new, |t| vec![("date", Value::String(js::slice(t, 0, Some(10))))]),
        "boolean" => if value.is_boolean() { vec![("boolean", value.clone())] } else { Vec::new() },
        _ => {
            let list = match value {
                Value::Array(items) => items.clone(),
                other => vec![other.clone()],
            };
            list.iter().filter_map(Value::as_str).map(|t| ("text", Value::String(index_text(t)))).collect()
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoredFields {
    pub id: String,
    pub fields: JsonObject,
}

pub async fn reindex(db: &Db, place: &Place, kind: &str, records: &[StoredFields], defs: &[FieldDef]) -> Result<(), Error> {
    if records.is_empty() {
        return Ok(());
    }
    let live: Vec<FieldDef> = defs.iter().filter(|d| d.deleted_at.is_none() && d.kind == kind).cloned().collect();
    let ids: Vec<String> = records.iter().map(|r| r.id.clone()).collect();
    db.query(
        "DELETE FROM custom_field_index WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND record_id = ANY ($4::uuid[])",
        &[text(&place.sub_account_id), text(&place.account_id), text(kind), Param::array(&ids)],
    )
    .await?;
    let mut values: Vec<Value> = Vec::new();
    let mut plan = calculations(&live);
    for record in records {
        let all = evaluate(&mut plan, &record.fields);
        for def in &live {
            for (position, (slot, v)) in index_value(def, all.get(&def.id)).into_iter().enumerate() {
                let pick = |name: &str| if slot == name { v.clone() } else { Value::Null };
                values.push(json!({
                    "field_id": def.id,
                    "record_id": record.id,
                    "position": position,
                    "index_type": index_type_of(&def.type_),
                    "value_text": pick("text"),
                    "value_number": pick("number"),
                    "value_date": pick("date"),
                    "value_boolean": pick("boolean"),
                }));
            }
        }
    }
    if values.is_empty() {
        return Ok(());
    }
    db.query(
        "INSERT INTO custom_field_index (sub_account_id, account_id, field_id, record_id, position, kind, index_type,
       value_text, value_number, value_date, value_boolean)
     SELECT $1, $2, x.field_id, x.record_id, x.position, $3, x.index_type, x.value_text, x.value_number, x.value_date, x.value_boolean
     FROM jsonb_to_recordset($4::jsonb) AS x(field_id uuid, record_id uuid, position smallint, index_type text,
       value_text text, value_number numeric, value_date date, value_boolean boolean)",
        &[text(&place.sub_account_id), text(&place.account_id), text(kind), Param::json(&Value::Array(values))],
    )
    .await?;
    Ok(())
}

pub async fn reindex_field(db: &Db, place: &Place, kind: &str, defs: &[FieldDef]) -> Result<(), Error> {
    let stored = rows(
        db,
        "SELECT s.record_id, s.fields FROM record_state s WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.kind = $3 AND s.fields <> '{}'",
        &[text(&place.sub_account_id), text(&place.account_id), text(kind)],
    )
    .await?;
    let all: Vec<StoredFields> = stored.iter().map(|r| StoredFields { id: r.string("record_id"), fields: json_object(&r.value("fields")) }).collect();
    for chunk in all.chunks(1000) {
        reindex(db, place, kind, chunk, defs).await?;
    }
    Ok(())
}

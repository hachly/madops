// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify};
use madops_base::record::csv::{CsvRowsOptions, csv_rows};
use madops_base::record::invalid;
use madops_base::shared::email::is_email;
use madops_base::shared::js::is_space;
use madops_base::shared::wall_clock::{is_local_date, start_of_day};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::util::{js_trim, migrator};

pub const IMPORT_KIND: &str = "import";
pub const IMPORT_FINISHED: &str = "platform.import.finished";
pub const REMOVABLE_MS: i64 = 30 * 86_400_000;
pub const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_ROWS: usize = 50_000;
pub const ROW_KINDS: [&str; 6] = ["message", "call", "booking", "payment", "order", "opt-out"];

fn undefined_if_blank(v: Option<Value>) -> Option<Value> {
    match v {
        Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        other => other,
    }
}

fn when() -> z::Schema {
    z::preprocess(
        |value, _| match &value {
            Some(Value::String(s)) if !js_trim(s).is_empty() => match date_parse(js_trim(s)) {
                Some(at) => Some(json!(iso_ms(at))),
                None => value,
            },
            _ => value,
        },
        z::with_sane_years(z::iso_datetime(z::IsoOptions { offset: true, local: false, precision: None }).message("Give a date and time, such as 2026-03-04T15:30:00Z."), "a date and time", None),
    )
}

fn text(max: usize) -> z::Schema {
    z::string().trim().max(max)
}

fn optional_text(max: usize) -> z::Schema {
    z::preprocess(|v, _| undefined_if_blank(v), text(max).optional())
}

fn contact_ref() -> z::Schema {
    z::object([
        ("email", z::preprocess(|v, _| undefined_if_blank(v), text(320).optional())),
        ("phone", optional_text(40)),
        ("name", optional_text(200)),
    ])
    .refine(|c: &Value| c.get("email").is_some() || c.get("phone").is_some(), "Name the Contact by email or phone.")
    .refine_with(
        |c| c.is_none_or(|c| c.get("phone").is_some() || c.get("email").and_then(Value::as_str).is_none_or(is_email)),
        z::RefineParams { message: Some("This is not an email address.".into()), path: vec!["email".into()], ..z::RefineParams::default() },
    )
}

fn channel(fallback: Option<&'static str>) -> z::Schema {
    z::preprocess(
        move |v, _| match &v {
            Some(Value::String(s)) if !js_trim(s).is_empty() => Some(json!(js_trim(s).to_lowercase())),
            _ => fallback.map(|f| json!(f)),
        },
        if fallback.is_some() { z::string().regex("^[a-z][a-z0-9-]*$", None) } else { z::string().regex("^[a-z][a-z0-9-]*$", None).optional() },
    )
}

fn direction() -> z::Schema {
    z::preprocess(|v, _| undefined_if_blank(v), z::enumeration(&["inbound", "outbound"]).default("inbound"))
}

fn numeric(v: Option<Value>) -> Option<Value> {
    match v {
        Some(Value::String(s)) if !js_trim(&s).is_empty() => Some(z::number_value(z::string_to_number(&s))),
        other => other,
    }
}

fn currency() -> z::Schema {
    z::preprocess(
        |v, _| match v {
            Some(Value::String(s)) => Some(json!(js_trim(&s).to_uppercase())),
            other => other,
        },
        z::string().regex("^[A-Z]{3}$", Some("Give the currency as its three-letter code, such as USD.")),
    )
}

fn row_shape(kind: &str) -> z::Schema {
    match kind {
        "message" => z::object([
            ("contact", contact_ref()),
            ("channel", channel(Some("email"))),
            ("direction", direction()),
            (
                "body",
                z::preprocess(
                    |v, _| match v {
                        Some(Value::Null) => Some(json!("")),
                        other => other,
                    },
                    z::string().max(20_000).default(""),
                ),
            ),
            ("subject", optional_text(500)),
            ("at", when()),
            ("id", optional_text(200)),
        ]),
        "call" => z::object([
            ("contact", contact_ref()),
            ("direction", direction()),
            ("at", when()),
            (
                "seconds",
                z::preprocess(
                    |v, _| match undefined_if_blank(v) {
                        Some(Value::String(s)) => Some(z::number_value(z::string_to_number(&s))),
                        other => other,
                    },
                    z::number().int().nonnegative().optional(),
                ),
            ),
            ("outcome", optional_text(200)),
            ("from", optional_text(200)),
            ("to", optional_text(200)),
            ("id", optional_text(200)),
        ]),
        "booking" => z::object([
            ("contact", contact_ref()),
            ("calendar", text(200).min(1).message("Name the calendar the booking was on.")),
            ("startsAt", when()),
            ("endsAt", z::preprocess(|v, _| undefined_if_blank(v), when().optional())),
            ("title", optional_text(500)),
            ("status", optional_text(100)),
            ("id", optional_text(200)),
        ]),
        "payment" => z::object([
            ("contact", contact_ref()),
            ("amount", z::preprocess(|v, _| numeric(v), z::number().message("Give the amount paid, such as 49.99.").positive().max(1e9))),
            ("currency", currency()),
            ("paidAt", when()),
            ("description", optional_text(500)),
            ("number", optional_text(100)),
            ("id", optional_text(200)),
        ]),
        "order" => z::object([
            ("contact", contact_ref()),
            ("number", optional_text(40)),
            ("placedAt", when()),
            ("currency", currency()),
            (
                "lines",
                z::array(z::object([
                    ("name", text(500).min(1).message("Name what was bought.")),
                    (
                        "quantity",
                        z::preprocess(
                            |v, _| match v {
                                None | Some(Value::Null) => Some(json!(1)),
                                Some(Value::String(s)) if s.is_empty() => Some(json!(1)),
                                Some(Value::String(s)) => Some(z::number_value(z::string_to_number(&s))),
                                other => other,
                            },
                            z::number().int().min(1).max(1_000_000),
                        ),
                    ),
                    ("amount", z::preprocess(|v, _| numeric(v), z::number().message("Give the price of one, such as 49.99.").nonnegative().max(1e9))),
                ]))
                .min(1)
                .message("An order has at least one line.")
                .max(200),
            ),
            ("id", optional_text(200)),
        ]),
        _ => z::object([
            ("contact", contact_ref()),
            ("channel", channel(None)),
            ("at", z::preprocess(|v, _| undefined_if_blank(v), when().optional())),
            ("note", optional_text(1000)),
        ]),
    }
}

#[derive(Clone, Debug)]
pub struct ReadRow {
    pub kind: &'static str,
    pub data: Option<Value>,
    pub problem: Option<String>,
    pub line: usize,
}

fn kind_name(kind: &str) -> &'static str {
    ROW_KINDS.iter().copied().find(|k| *k == kind).unwrap_or("message")
}

fn read_row(kind: &str, raw: &Value, zone: &str) -> (&'static str, Option<Value>, Option<String>) {
    let kind = kind_name(kind);
    let mut raw = raw.clone();
    for (_, at) in raw.as_object_mut().into_iter().flatten().filter(|(key, _)| matches!(key.as_str(), "at" | "startsAt" | "paidAt" | "placedAt")) {
        if let Some(start) = at.as_str().map(js_trim).filter(|day| is_local_date(day)).map(|day| start_of_day(day, zone)) {
            *at = json!(iso_ms(start));
        }
    }
    match z::bounding_dates(|| row_shape(kind).parse(&raw)) {
        Ok(data) => (kind, Some(data), None),
        Err(issues) => {
            let problem = match issues.first() {
                Some(issue) => {
                    let path: Vec<String> = issue
                        .path
                        .iter()
                        .map(|p| match p {
                            z::PathItem::Key(k) => k.clone(),
                            z::PathItem::Index(i) => i.to_string(),
                        })
                        .collect();
                    let where_ = if path.is_empty() { String::new() } else { format!("{}: ", path.join(".")) };
                    format!("{where_}{}", issue.message)
                }
                None => "This row is not one we can read.".into(),
            };
            (kind, None, Some(problem))
        }
    }
}

pub struct ReadFile {
    pub format: &'static str,
    pub source: Option<String>,
    pub rows: Vec<ReadRow>,
}

const HISTORY_BATCH: i64 = 512;
const JSON_LISTS: [(&str, &str); 6] = [("messages", "message"), ("calls", "call"), ("bookings", "booking"), ("payments", "payment"), ("orders", "order"), ("optOuts", "opt-out")];

fn read_json(content: &str, zone: &str) -> Result<ReadFile, Error> {
    let Ok(parsed) = serde_json::from_str::<Value>(content) else { return Err(invalid("file", "This JSON file cannot be read: it is not valid JSON.").into()) };
    let Value::Object(file) = parsed else {
        return Err(invalid("file", "A history file in JSON is one object: { \"format\": \"history\", \"version\": 1, \"messages\": [...], ... }.").into());
    };
    if file.get("format").and_then(Value::as_str) != Some("history") {
        return Err(invalid("file", format!("We read history files whose \"format\" is \"history\"; this one says {}.", stringify(file.get("format").unwrap_or(&Value::Null)))).into());
    }
    if file.get("version").and_then(Value::as_f64) != Some(1.0) {
        return Err(invalid("file", format!("We read version 1 of the history format; this file is version {}.", stringify(file.get("version").unwrap_or(&Value::Null)))).into());
    }
    let mut rows = Vec::new();
    for (list, kind) in JSON_LISTS {
        let Some(items) = file.get(list) else { continue };
        let Value::Array(items) = items else { return Err(invalid("file", format!("\"{list}\" in a history file is a list.")).into()) };
        for item in items {
            let (kind, data, problem) = read_row(kind, item, zone);
            rows.push(ReadRow { kind, data, problem, line: rows.len() + 1 });
        }
    }
    let source = match file.get("source") {
        Some(Value::String(s)) if !js_trim(s).is_empty() => Some(String::from_utf16_lossy(&js_trim(s).encode_utf16().take(200).collect::<Vec<u16>>())),
        _ => None,
    };
    Ok(ReadFile { format: "json", source, rows })
}

fn header(name: &str) -> String {
    js_trim(name).to_lowercase().chars().filter(|c| !(is_space(*c) || *c == '_' || *c == '-')).collect()
}

fn csv_type(key: &str) -> Option<&'static str> {
    Some(match key {
        "message" => "message",
        "call" => "call",
        "booking" | "appointment" => "booking",
        "payment" => "payment",
        "order" => "order",
        "optout" => "opt-out",
        _ => return None,
    })
}

fn csv_row(columns: &HashMap<String, usize>, cells: &[String], zone: &str) -> (&'static str, Option<Value>, Option<String>) {
    let at = |name: &str| -> Option<String> {
        let value = columns.get(name).and_then(|i| cells.get(*i)).map(|c| js_trim(c).to_owned());
        value.filter(|v| !v.is_empty())
    };
    let type_text = at("type");
    let Some(kind) = csv_type(&header(type_text.as_deref().unwrap_or(""))) else {
        return ("message", None, Some(format!("type: \"{}\" is not one we read; use message, call, booking, payment, order or opt-out.", type_text.unwrap_or_default())));
    };
    let put = |map: &mut Map<String, Value>, key: &str, value: Option<String>| {
        if let Some(value) = value {
            map.insert(key.into(), json!(value));
        }
    };
    let mut contact = Map::new();
    put(&mut contact, "email", at("email"));
    put(&mut contact, "phone", at("phone"));
    put(&mut contact, "name", at("name"));
    let mut raw = Map::new();
    raw.insert("contact".into(), Value::Object(contact));
    let either = |names: &[&str]| names.iter().find_map(|n| at(n));
    match kind {
        "message" => {
            put(&mut raw, "channel", at("channel"));
            put(&mut raw, "direction", at("direction"));
            put(&mut raw, "body", at("body"));
            put(&mut raw, "subject", at("subject"));
            put(&mut raw, "at", either(&["at", "date"]));
            put(&mut raw, "id", at("id"));
        }
        "call" => {
            put(&mut raw, "direction", at("direction"));
            put(&mut raw, "at", either(&["at", "date"]));
            put(&mut raw, "seconds", either(&["seconds", "duration"]));
            put(&mut raw, "outcome", at("outcome"));
            put(&mut raw, "from", at("from"));
            put(&mut raw, "to", at("to"));
            put(&mut raw, "id", at("id"));
        }
        "booking" => {
            put(&mut raw, "calendar", at("calendar"));
            put(&mut raw, "startsAt", either(&["startsat", "at", "date"]));
            put(&mut raw, "endsAt", at("endsat"));
            put(&mut raw, "title", at("title"));
            put(&mut raw, "status", at("status"));
            put(&mut raw, "id", at("id"));
        }
        "payment" => {
            put(&mut raw, "amount", at("amount"));
            put(&mut raw, "currency", at("currency"));
            put(&mut raw, "paidAt", either(&["paidat", "at", "date"]));
            put(&mut raw, "description", at("description"));
            put(&mut raw, "number", at("number"));
            put(&mut raw, "id", at("id"));
        }
        "order" => {
            put(&mut raw, "number", at("number"));
            put(&mut raw, "placedAt", either(&["placedat", "at", "date"]));
            put(&mut raw, "currency", at("currency"));
            let mut line = Map::new();
            put(&mut line, "name", either(&["item", "description"]));
            put(&mut line, "quantity", at("quantity"));
            put(&mut line, "amount", at("amount"));
            raw.insert("lines".into(), json!([Value::Object(line)]));
            put(&mut raw, "id", at("id"));
        }
        _ => {
            put(&mut raw, "channel", at("channel"));
            put(&mut raw, "at", either(&["at", "date"]));
            put(&mut raw, "note", at("note"));
        }
    }
    read_row(kind, &Value::Object(raw), zone)
}

fn read_csv(content: &[u8], zone: &str) -> Result<ReadFile, Error> {
    let mut columns: Option<HashMap<String, usize>> = None;
    let mut rows: Vec<ReadRow> = Vec::new();
    let mut reader = csv_rows(content, Some(HISTORY_BATCH), CsvRowsOptions::default());
    loop {
        match reader.next() {
            Ok(Some(mut batch)) => {
                if columns.is_none() {
                    let mut made = HashMap::new();
                    let first = if batch.is_empty() { Vec::new() } else { batch.remove(0) };
                    for (i, name) in first.iter().map(|n| header(n)).enumerate() {
                        made.entry(name).or_insert(i);
                    }
                    columns = Some(made);
                }
                if let Some(columns) = &columns {
                    if columns.contains_key("type") {
                        for cells in &batch {
                            let (kind, data, problem) = csv_row(columns, cells, zone);
                            rows.push(ReadRow { kind, data, problem, line: rows.len() + 1 });
                        }
                    }
                }
            }
            Ok(None) => break,
            Err(_) => {
                columns = None;
                break;
            }
        }
    }
    let Some(columns) = columns else { return Err(invalid("file", "This CSV file cannot be read: it has no header row.").into()) };
    if !columns.contains_key("type") {
        return Err(invalid("file", "A history file in CSV has a \"type\" column naming each row: message, call, booking, payment, order or opt-out.").into());
    }
    Ok(ReadFile { format: "csv", source: None, rows })
}

fn format_of(name: &str, content: &[u8]) -> String {
    if let Some(dot) = name.rfind('.') {
        let ext = &name[dot + 1..];
        if (1..=10).contains(&ext.len()) && ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return ext.to_uppercase();
        }
    }
    if content.len() >= 4 && &content[..4] == b"PK\x03\x04" { "a ZIP archive".into() } else { "this kind of file".into() }
}

fn has_extension(lower: &str) -> bool {
    lower.rfind('.').is_some_and(|dot| {
        let ext = &lower[dot + 1..];
        !ext.is_empty() && ext.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

fn names_type(line: &str) -> bool {
    line.split(',').any(|cell| {
        let t = cell.trim_matches(is_space);
        let t = t.strip_prefix('"').unwrap_or(t);
        let t = t.strip_suffix('"').unwrap_or(t);
        t.eq_ignore_ascii_case("type")
    })
}

pub fn read_history_file(name: &str, content: &[u8], zone: &str) -> Result<ReadFile, Error> {
    if content.is_empty() {
        return Err(invalid("file", "The file is empty.").into());
    }
    if content.len() > MAX_FILE_BYTES {
        return Err(invalid("file", format!("The file is larger than {} MB; split it into smaller files.", MAX_FILE_BYTES / 1024 / 1024)).into());
    }
    let lower = name.to_lowercase();
    let head = String::from_utf8_lossy(&content[..content.len().min(64)]).into_owned();
    let start = head.strip_prefix('\u{FEFF}').unwrap_or(&head).trim_start_matches(is_space).to_owned();
    let first_line = start.split('\n').next().unwrap_or("").trim_end_matches('\r');
    let file = if lower.ends_with(".json") || (!has_extension(&lower) && start.starts_with('{')) {
        let text = String::from_utf8_lossy(content).into_owned();
        read_json(text.strip_prefix('\u{FEFF}').unwrap_or(&text), zone)?
    } else if lower.ends_with(".csv") || (!has_extension(&lower) && names_type(first_line)) {
        read_csv(content, zone)?
    } else {
        return Err(invalid("file", format!("We do not read {} files. Export the history as JSON (format \"history\", version 1) or as CSV with a \"type\" column.", format_of(name, content))).into());
    };
    if file.rows.is_empty() {
        return Err(invalid("file", "The file holds no messages, calls, bookings, payments, orders or opt-outs.").into());
    }
    if file.rows.len() > MAX_ROWS {
        return Err(invalid("file", format!("The file holds {} rows; one import takes at most {MAX_ROWS}. Split it into smaller files.", file.rows.len())).into());
    }
    let (mut rows, opt_outs): (Vec<ReadRow>, Vec<ReadRow>) = file.rows.into_iter().partition(|r| r.kind != "opt-out");
    rows.extend(opt_outs);
    Ok(ReadFile { rows, ..file })
}

struct ImportJobs(Platform);

#[async_trait]
impl madops_base::permission::Source<madops_base::permission::ImportJob> for ImportJobs {
    async fn find(&self, tenant: &madops_base::tenant::TenantContext) -> Result<Option<madops_base::permission::ImportJob>, Error> {
        let id = &tenant.principal.id;
        if tenant.principal.kind != madops_base::tenant::PrincipalKind::Import || id.len() != 36 || !id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            return Ok(None);
        }
        let m = migrator(&self.0).await?;
        let found = m
            .query(
                "SELECT sub_account_id, data->'status' AS status FROM platform_objects WHERE account_id = $1 AND id = $2::uuid AND kind = $3 AND deleted_at IS NULL",
                &[Param::from(tenant.account_id.as_str()), Param::from(id.as_str()), Param::from(IMPORT_KIND)],
            )
            .await?;
        let Some(row) = found.first() else { return Ok(None) };
        let Some(sub_account_id) = row.str("sub_account_id").filter(|s| !s.is_empty()) else { return Ok(None) };
        Ok(Some(madops_base::permission::ImportJob { sub_account_id, running: row.value("status") == json!("running"), permission_version: 1 }))
    }
}

pub fn provide_import_source(platform: &Platform) {
    platform.seams.put::<dyn madops_base::permission::Source<madops_base::permission::ImportJob>>(Arc::new(ImportJobs(platform.clone())));
}

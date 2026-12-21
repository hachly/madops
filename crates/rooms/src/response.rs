// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::json::stringify;
use madops_base::seams::rooms::CreatedRoom;
use madops_base::shared::js::big_int;
use serde_json::Value;

fn invalid(field: &str, value: &Value) -> String {
    let description = match value {
        Value::Array(_) => "array".to_owned(),
        Value::Object(_) => "object".to_owned(),
        _ => stringify(value),
    };
    format!("cannot decode {field} from JSON: {description}")
}

fn message<'a>(value: &'a Value, name: &str) -> Result<&'a Value, String> {
    if !value.is_object() {
        return Err(invalid(&format!("message livekit.{name}"), value));
    }
    Ok(value)
}

fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str, String> {
    match value {
        Value::Null => Ok(""),
        Value::String(s) => Ok(s),
        _ => Err(invalid(&format!("field livekit.{field}"), value)),
    }
}

fn repeated<'a>(value: &'a Value, field: &str) -> Result<&'a [Value], String> {
    match value {
        Value::Null => Ok(&[]),
        Value::Array(items) if items.iter().any(Value::is_null) => Err(invalid(&format!("field livekit.{field}"), &Value::Null)),
        Value::Array(items) => Ok(items),
        _ => Err(invalid(&format!("field livekit.{field}"), value)),
    }
}

pub fn created(value: &Value) -> Result<CreatedRoom, String> {
    let room = message(value, "Room")?;
    Ok(CreatedRoom {
        room: text(&room["name"], "Room.name")?.into(),
    })
}

#[derive(PartialEq)]
pub enum Status {
    Writing,
    Complete,
    Other,
}

fn status(value: &Value) -> Result<Status, String> {
    match value {
        Value::Null => Ok(Status::Writing),
        Value::String(s) => Ok(match s.as_str() {
            "EGRESS_COMPLETE" => Status::Complete,
            "EGRESS_FAILED" | "EGRESS_ABORTED" | "EGRESS_LIMIT_REACHED" => Status::Other,
            _ => Status::Writing,
        }),
        Value::Number(n) if n.as_f64().is_some_and(|n| n.fract() == 0.0) => Ok(match n.as_u64() {
            Some(0..=2) => Status::Writing,
            Some(3) => Status::Complete,
            _ => Status::Other,
        }),
        _ => Err(invalid("enum livekit.EgressStatus", value)),
    }
}

fn duration(value: &Value) -> Result<i64, String> {
    if value.is_null() {
        return Ok(0);
    }
    let problem = || invalid("field livekit.FileInfo.duration", value);
    match value {
        Value::String(_) | Value::Number(_) => {
            let number = big_int(value).ok_or_else(|| {
                let reason = if let Some(s) = value.as_str() {
                    format!("Cannot convert {s} to a BigInt")
                } else {
                    format!(
                        "The number {} cannot be converted to a BigInt because it is not an integer",
                        stringify(value)
                    )
                };
                format!("{}: {reason}", problem())
            })?;
            i64::try_from(number).map_err(|_| format!("{}: int64 invalid: {number}", problem()))
        }
        _ => Err(problem()),
    }
}

pub struct File {
    pub filename: String,
    pub duration: i64,
}

pub struct Egress {
    pub id: String,
    pub status: Status,
    pub files: Vec<File>,
}

pub fn egress(value: &Value) -> Result<Egress, String> {
    let item = message(value, "EgressInfo")?;
    let id = item.get("egressId").unwrap_or(&item["egress_id"]);
    let results = item.get("fileResults").unwrap_or(&item["file_results"]);
    let mut entry = Egress {
        id: text(id, "EgressInfo.egress_id")?.into(),
        status: status(&item["status"])?,
        files: Vec::new(),
    };
    for result in repeated(results, "EgressInfo.file_results")? {
        let file = message(result, "FileInfo")?;
        entry.files.push(File {
            filename: text(&file["filename"], "FileInfo.filename")?.into(),
            duration: duration(&file["duration"])?,
        });
    }
    Ok(entry)
}

pub fn listed(value: &Value) -> Result<Vec<Egress>, String> {
    let list = message(value, "ListEgressResponse")?;
    repeated(&list["items"], "ListEgressResponse.items")?.iter().map(egress).collect()
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::record::{db_of, rows};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::from_source::{LeftOut, kept_said};
use super::history::{REMOVABLE_MS, ROW_KINDS};
use crate::sources::port::{SOURCE_KINDS, SOURCES, source_title};
use crate::store::PlatformObject;
use crate::util::{id, instant};

const PROBLEMS: usize = 50;

fn count() -> z::Schema {
    z::object([("made", z::number().int()), ("updated", z::number().int()), ("unchanged", z::number().int()), ("skipped", z::number().int())])
}

pub fn import_schema() -> z::Schema {
    let kinds: Vec<&str> = ROW_KINDS.iter().chain(SOURCE_KINDS.iter()).copied().collect();
    z::object([
        ("id", id()),
        ("status", z::enumeration(&["running", "finished", "removed", "stopped"])),
        ("source", z::string().nullable()),
        ("fileName", z::string()),
        ("format", z::enumeration(&["json", "csv", "api"])),
        ("total", z::number().int()),
        ("written", z::number().int()),
        ("skipped", z::number().int()),
        (
            "byKind",
            z::object([
                ("message", z::number().int()),
                ("call", z::number().int()),
                ("booking", z::number().int()),
                ("payment", z::number().int()),
                ("order", z::number().int()),
                ("optOut", z::number().int()),
            ]),
        ),
        (
            "problems",
            z::array(z::object([
                ("row", z::number().int()),
                ("kind", z::enumeration(&kinds)),
                ("reason", z::string()),
                ("sourceId", z::string().nullable().optional()),
                ("name", z::string().nullable().optional()),
            ])),
        ),
        ("startedBy", id().nullable()),
        ("startedAt", instant()),
        ("finishedAt", instant().nullable()),
        ("removableUntil", instant().nullable()),
        ("removedAt", instant().nullable()),
        ("origin", z::enumeration(&["file", "api"]).optional()),
        ("connectionId", id().nullable().optional()),
        ("sourceName", z::enumeration(SOURCES.as_slice()).nullable().optional()),
        ("business", z::object([("id", z::string()), ("name", z::string())]).nullable().optional()),
        ("phase", z::enumeration(&SOURCE_KINDS).nullable().optional()),
        (
            "records",
            z::object([("company", count()), ("contact", count()), ("opportunity", count()), ("appointment", count()), ("note", count()), ("task", count()), ("message", count()), ("call", count()), ("recording", count())]).nullable().optional(),
        ),
        ("notes", z::array(z::string()).optional()),
        ("waiting", z::object([("reason", z::string()), ("until", instant())]).nullable().optional()),
    ])
}

fn field(d: &Value, key: &str) -> Value {
    d.get(key).cloned().unwrap_or(Value::Null)
}

pub async fn import_out(ctx: &Ctx, imp: &PlatformObject) -> Result<Value, Error> {
    let d = &imp.data;
    let by_kind = d.get("byKind").cloned().unwrap_or_else(|| json!({}));
    let by = |kind: &str| by_kind.get(kind).cloned().filter(|v| !v.is_null()).unwrap_or(json!(0));
    let status = d.get("status").and_then(Value::as_str).unwrap_or("");
    let finished_at = d.get("finishedAt").and_then(Value::as_str);
    let removable_until = match finished_at {
        Some(at) if status == "finished" => date_parse(at).map_or(Value::Null, |ms| json!(iso_ms(ms + REMOVABLE_MS))),
        _ => Value::Null,
    };
    let mut out = Map::new();
    out.insert("id".into(), json!(imp.id));
    out.insert("status".into(), field(d, "status"));
    out.insert("source".into(), field(d, "source"));
    out.insert("fileName".into(), field(d, "fileName"));
    out.insert("format".into(), field(d, "format"));
    out.insert("total".into(), field(d, "total"));
    out.insert("written".into(), field(d, "written"));
    out.insert("skipped".into(), field(d, "skipped"));
    out.insert("byKind".into(), json!({ "message": by("message"), "call": by("call"), "booking": by("booking"), "payment": by("payment"), "order": by("order"), "optOut": by("opt-out") }));
    out.insert("startedBy".into(), field(d, "startedBy"));
    out.insert("startedAt".into(), field(d, "startedAt"));
    out.insert("finishedAt".into(), field(d, "finishedAt"));
    out.insert("removableUntil".into(), removable_until);
    out.insert("removedAt".into(), field(d, "removedAt"));
    let Some(api) = d.get("api").filter(|a| !a.is_null()) else {
        let problems = rows(
            db_of(ctx)?,
            "SELECT line, kind, reason FROM platform_import_rows
        WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND import_id = $2 AND reason IS NOT NULL ORDER BY outcome, line LIMIT $3",
            &[Param::from(imp.sub_account_id.clone()), Param::from(imp.id.as_str()), Param::from(PROBLEMS as i64)],
        )
        .await?;
        let problems: Vec<Value> = problems.iter().map(|p| json!({ "row": p.value("line"), "kind": p.value("kind"), "reason": p.value("reason") })).collect();
        out.insert("problems".into(), json!(problems));
        out.insert("origin".into(), json!("file"));
        return Ok(Value::Object(out));
    };
    let counts = api.get("counts").cloned().unwrap_or_else(|| json!({}));
    let count_of = |kind: &str| {
        let mut c = Map::new();
        c.insert("made".into(), json!(0));
        c.insert("updated".into(), json!(0));
        c.insert("unchanged".into(), json!(0));
        c.insert("skipped".into(), json!(0));
        if let Some(Value::Object(given)) = counts.get(kind) {
            for (k, v) in given {
                c.insert(k.clone(), v.clone());
            }
        }
        Value::Object(c)
    };
    let source_name = api.get("sourceName").and_then(Value::as_str).unwrap_or("");
    let source = match d.get("source") {
        None | Some(Value::Null) => json!(source_title(source_name)),
        Some(given) => given.clone(),
    };
    out.insert("source".into(), source);
    let problems: Vec<Value> = api
        .get("problems")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .take(PROBLEMS)
                .enumerate()
                .map(|(i, p)| {
                    let mut m = Map::new();
                    m.insert("row".into(), json!(i + 1));
                    m.insert("kind".into(), field(p, "kind"));
                    m.insert("reason".into(), field(p, "reason"));
                    for key in ["sourceId", "name"] {
                        if let Some(v) = p.get(key) {
                            m.insert(key.into(), v.clone());
                        }
                    }
                    Value::Object(m)
                })
                .collect()
        })
        .unwrap_or_default();
    out.insert("problems".into(), json!(problems));
    out.insert("origin".into(), json!("api"));
    out.insert("connectionId".into(), field(api, "connectionId"));
    out.insert("sourceName".into(), field(api, "sourceName"));
    out.insert("business".into(), field(api, "business"));
    let phase = if status == "running" {
        let at = api.get("phase").and_then(Value::as_u64).unwrap_or(0) as usize;
        api.get("kinds").and_then(Value::as_array).and_then(|k| k.get(at)).cloned().unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    out.insert("phase".into(), phase);
    out.insert(
        "records".into(),
        json!({ "company": count_of("company"), "contact": count_of("contact"), "opportunity": count_of("opportunity"), "appointment": count_of("appointment"), "note": count_of("note"), "task": count_of("task"), "message": count_of("message"), "call": count_of("call"), "recording": count_of("recording") }),
    );
    let mut notes: Vec<Value> = api.get("notes").and_then(Value::as_array).cloned().unwrap_or_default();
    let left_out: Vec<LeftOut> = api.get("leftOut").cloned().and_then(|l| serde_json::from_value(l).ok()).unwrap_or_default();
    notes.extend(left_out.iter().map(|l| json!(l.said())));
    notes.extend(api.get("keptHere").and_then(Value::as_object).and_then(kept_said).map(|said| json!(said)));
    out.insert("notes".into(), json!(notes));
    out.insert("waiting".into(), field(api, "waiting"));
    Ok(Value::Object(out))
}

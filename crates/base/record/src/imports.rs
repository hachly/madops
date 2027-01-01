// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use indexmap::IndexMap;
use madops_base_core::context::Ctx;
use madops_base_core::db::{Db, Param};
use madops_base_core::error::{Error, ToolError};
use madops_base_core::json::{JsonObject, stringify};
use madops_base_schema as z;
use madops_base_shared::js;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::attachments::{CreatedBy, FileOwner, FilePut, OwnedFile, add_owned_file};
use crate::csv::{CsvIndex, CsvRows, CsvRowsOptions, NotCsv, csv_file, csv_index, csv_rows, parse_csv};
use crate::fields::{FieldDef, StoredFields, reindex};
use crate::helpers::node_base64;
use crate::state::{RecordUndoTarget, Restored};
use crate::util::{Place, acting_user, db_of, invalid, one, place_of, text};

pub fn not_csv_file(file_name: &str) -> ToolError {
    invalid("contentBase64", format!("{file_name} is not a CSV file; save it as CSV UTF-8 (comma-separated values) and try again."))
}

pub fn no_rows_in(file_name: &str) -> ToolError {
    invalid("contentBase64", format!("{file_name} has no rows under its header, so there is nothing to import."))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowResult {
    pub row: i64,
    pub reason: Option<String>,
}

pub fn nothing_imported(file_name: &str, results: &[RowResult]) -> ToolError {
    let rows = results.iter().map(|r| format!("row {}: {}", r.row, r.reason.as_deref().unwrap_or_default())).collect::<Vec<_>>().join(" ");
    invalid("contentBase64", format!("No row of {file_name} could be imported: {}", js::slice(&rows, 0, Some(2000))))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportTable {
    pub header: Vec<String>,
    pub lines: Vec<Vec<String>>,
}

const LINES_ABOVE: usize = 10;

fn from_names(content: &[u8]) -> &[u8] {
    let (mut at, mut above) = (0, 0);
    for line in content.split_inclusive(|b| *b == b'\n').take(LINES_ABOVE) {
        let Some(rows) = parse_csv(line, true) else { return content };
        let cells = rows.into_iter().next().unwrap_or_default();
        let filled = cells.iter().filter(|c| !js::trim(c).is_empty()).count();
        if filled > 1 {
            return if filled > 2 || above == 0 || above == cells.len() { &content[at..] } else { content };
        }
        at += line.len();
        if filled == 1 {
            above = cells.len();
        }
    }
    content
}

pub fn import_table(content: &[u8]) -> Option<ImportTable> {
    let mut parsed = parse_csv(from_names(content), true)?.into_iter();
    let header = parsed.next().unwrap_or_default();
    Some(ImportTable { header, lines: parsed.collect() })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirstImportBatch {
    pub header: Vec<String>,
    pub lines: Vec<Vec<String>>,
    pub count: i64,
    pub ends: Option<Vec<usize>>,
}

pub fn first_import_batch(content: &[u8], size: Option<i64>) -> Option<FirstImportBatch> {
    let whole = content.len();
    let content = from_names(content);
    let above = whole - content.len();
    let index: Option<CsvIndex> = size.and_then(|size| csv_index(content, size));
    let table = import_table(match &index {
        Some(index) => &content[..index.ends[1].min(content.len())],
        None => content,
    })?;
    let count = index.as_ref().map_or(table.lines.len() as i64, |i| i.count);
    Some(FirstImportBatch { header: table.header, lines: table.lines, count, ends: index.map(|i| i.ends.iter().map(|end| end + above).collect()) })
}

pub fn read_import_file(file_name: &str, content_base64: &str) -> Result<ImportTable, ToolError> {
    let Some(table) = import_table(&node_base64(content_base64)) else { return Err(not_csv_file(file_name)) };
    if table.lines.is_empty() {
        return Err(no_rows_in(file_name));
    }
    Ok(table)
}

pub struct ImportBatches {
    file_name: String,
    rows: CsvRows,
}

impl ImportBatches {
    pub fn next(&mut self) -> Result<Option<Vec<Vec<String>>>, ToolError> {
        self.rows.next().map_err(|NotCsv| not_csv_file(&self.file_name))
    }
}

pub fn import_batches(file_name: &str, content: &[u8], size: i64, column: Option<usize>) -> ImportBatches {
    ImportBatches { file_name: file_name.to_owned(), rows: csv_rows(from_names(content), Some(size), CsvRowsOptions { plain_data: true, column }) }
}

pub fn column_index(header: &[String], column: &str) -> Result<usize, ToolError> {
    let found = header.iter().position(|h| h == column).or_else(|| header.iter().position(|h| js::trim(h) == js::trim(column)));
    found.ok_or_else(|| {
        let names: Vec<&str> = header.iter().map(|h| js::trim(h)).filter(|h| !h.is_empty()).take(100).collect();
        invalid(format!("mapping.{column}"), format!("The file has no column \"{column}\". Its columns: {}.", names.join(", ")))
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MappedColumn {
    pub index: usize,
    pub field: Option<String>,
    pub key: Option<String>,
}

pub struct ColumnTargets<'a> {
    pub standard: &'a [&'a str],
    pub custom: &'a (dyn Fn(&str) -> bool + Send + Sync),
    pub hidden: &'a (dyn Fn(&str) -> bool + Send + Sync),
    pub unknown: Option<&'a (dyn Fn(&str) -> String + Send + Sync)>,
}

pub fn mapped_column(header: &[String], column: &str, target: &str, targets: &ColumnTargets<'_>) -> Result<MappedColumn, ToolError> {
    let index = column_index(header, column)?;
    let unknown = || invalid(format!("mapping.{column}"), targets.unknown.map_or_else(|| format!("There is no field \"{target}\"."), |u| u(target)));
    if (targets.hidden)(target) {
        return Err(unknown());
    }
    if targets.standard.contains(&target) {
        return Ok(MappedColumn { index, field: Some(target.to_owned()), key: None });
    }
    if (targets.custom)(target) {
        return Ok(MappedColumn { index, field: None, key: Some(target.to_owned()) });
    }
    Err(unknown())
}

pub fn mapped_columns(header: &[String], mapping: &Map<String, Value>, targets: &ColumnTargets<'_>) -> Result<Vec<MappedColumn>, ToolError> {
    let mut columns = Vec::new();
    for column in crate::helpers::js_keys(mapping) {
        let Some(target) = mapping[column].as_str() else { continue };
        columns.push(mapped_column(header, column, target, targets)?);
    }
    Ok(columns)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowCells {
    pub given: IndexMap<String, String>,
    pub custom: IndexMap<String, String>,
}

pub fn row_cells(cells: &[String], columns: &[MappedColumn]) -> RowCells {
    let mut out = RowCells::default();
    for c in columns {
        let value = js::trim(cells.get(c.index).map_or("", String::as_str));
        if value.is_empty() {
            continue;
        }
        if let Some(field) = &c.field {
            out.given.insert(field.clone(), value.to_owned());
        } else if let Some(key) = &c.key {
            out.custom.insert(key.clone(), value.to_owned());
        }
    }
    out
}

pub fn row_reason(error: Error) -> Result<String, Error> {
    match error {
        Error::Tool(error) => {
            let fields = error.fields.clone().unwrap_or_default();
            Ok(match fields.as_slice() {
                [] => error.message,
                [first, rest @ ..] if !rest.is_empty() && rest.iter().all(|f| f.message == first.message) => first.message.clone(),
                _ => fields.iter().map(|f| format!("{}: {}", f.path, f.message)).collect::<Vec<_>>().join(" "),
            })
        }
        other => Err(other),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RejectedRow {
    pub row: i64,
    pub reason: Option<String>,
    pub cells: Vec<String>,
}

pub struct RejectedFile<'a> {
    pub owner_kind: &'a str,
    pub owner_id: &'a str,
    pub file_name: &'a str,
    pub header: &'a [String],
    pub rows: &'a [RejectedRow],
    pub reason_last: bool,
}

static CSV_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.csv$").expect("csv suffix"));

pub async fn add_rejected_file(ctx: &Ctx, files: &dyn FilePut, file: RejectedFile<'_>) -> Result<Option<String>, Error> {
    if file.rows.is_empty() {
        return Ok(None);
    }
    let mut header: Vec<String> = if file.reason_last { file.header.to_vec() } else { vec!["row".to_owned(), "reason".to_owned()] };
    if file.reason_last {
        header.push("reason".to_owned());
    } else {
        header.extend(file.header.iter().cloned());
    }
    let content = csv_file(&header, file.rows, |r| {
        let reason = r.reason.clone().unwrap_or_default();
        if file.reason_last {
            r.cells.iter().cloned().chain([reason]).collect()
        } else {
            [r.row.to_string(), reason].into_iter().chain(r.cells.iter().cloned()).collect()
        }
    });
    let place = place_of(&ctx.tenant)?;
    let added = add_owned_file(
        db_of(ctx)?,
        &place,
        files,
        OwnedFile {
            owner_kind: file.owner_kind,
            owner_id: file.owner_id,
            name: &format!("{}-rejected.csv", CSV_SUFFIX.replace(file.file_name, "")),
            content_type: "text/csv",
            content: &content,
            created_by: CreatedBy { kind: ctx.tenant.principal.kind.as_str().to_owned(), id: ctx.tenant.principal.id.clone() },
        },
    )
    .await?;
    Ok(Some(added.id))
}

pub struct ImportFileOwner {
    pub table: String,
}

#[async_trait]
impl FileOwner for ImportFileOwner {
    async fn can_open(&self, ctx: &Ctx, place: &Place, owner_id: &str, _file_id: Option<&str>) -> Result<bool, Error> {
        let job = one(
            db_of(ctx)?,
            &format!("SELECT created_by_kind, created_by_id, created_for FROM {} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", self.table),
            &[text(&place.sub_account_id), text(&place.account_id), text(owner_id)],
        )
        .await?;
        let Some(job) = job else { return Ok(false) };
        let principal = &ctx.tenant.principal;
        if job.string("created_by_kind") == principal.kind.as_str() && job.string("created_by_id") == principal.id {
            return Ok(true);
        }
        Ok(acting_user(&ctx.tenant).is_some_and(|user| job.str("created_for").as_deref() == Some(user.as_str())))
    }
}

pub fn import_file_owner(table: &str) -> Arc<dyn FileOwner> {
    Arc::new(ImportFileOwner { table: table.to_owned() })
}

pub const IMPORT_LINE_VERSION: i64 = 1;

pub struct ImportLineTarget {
    pub table: String,
}

#[async_trait]
impl RecordUndoTarget for ImportLineTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(
            db,
            &format!("SELECT id FROM {} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", self.table),
            &[text(&place.sub_account_id), text(&place.account_id), text(record_id)],
        )
        .await?;
        Ok(row.map(|_| IMPORT_LINE_VERSION))
    }

    async fn restore(&self, _db: &Db, _place: &Place, _record_id: &str, _state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        Ok(Restored { version: IMPORT_LINE_VERSION, also_changed: None, put: None })
    }
}

pub fn import_line_target(table: &str) -> Arc<dyn RecordUndoTarget> {
    Arc::new(ImportLineTarget { table: table.to_owned() })
}

pub const IMPORT_UNDONE_SQL: &str = "public.activity_undone(i.account_id, i.entry_id)";

#[derive(Clone, Debug, PartialEq)]
pub struct AddedRecord {
    pub id: String,
    pub fields: JsonObject,
}

pub async fn set_added_state(db: &Db, place: &Place, kind: &str, added: &[AddedRecord], defs: &[FieldDef], owner: Option<&str>) -> Result<bool, Error> {
    let valued: Vec<&AddedRecord> = added.iter().filter(|a| !a.fields.is_empty()).collect();
    if !valued.is_empty() {
        let payload = Value::Array(valued.iter().map(|a| json!({ "record_id": a.id, "fields": a.fields })).collect());
        db.execute(
            "UPDATE record_state s SET fields = x.fields FROM jsonb_to_recordset($3::jsonb) AS x(record_id uuid, fields jsonb)
       WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.record_id = x.record_id",
            &[text(&place.sub_account_id), text(&place.account_id), text(stringify(&payload))],
        )
        .await?;
        let stored: Vec<StoredFields> = valued.iter().map(|a| StoredFields { id: a.id.clone(), fields: a.fields.clone() }).collect();
        reindex(db, place, kind, &stored, defs).await?;
    }
    if let Some(owner) = owner {
        db.execute(
            "UPDATE record_state SET owner_id = $3 WHERE sub_account_id = $1 AND account_id = $2 AND record_id = ANY ($4::uuid[])",
            &[text(&place.sub_account_id), text(&place.account_id), text(owner), Param::from(added.iter().map(|a| a.id.clone()).collect::<Vec<_>>())],
        )
        .await?;
    }
    Ok(!valued.is_empty())
}

pub fn import_counts() -> Vec<(&'static str, z::Schema)> {
    vec![("rows", z::number().int()), ("added", z::number().int()), ("updated", z::number().int()), ("rejected", z::number().int())]
}

pub static IMPORT_STATUS: LazyLock<z::Schema> = LazyLock::new(|| z::enumeration(&["queued", "running", "finished"]));

pub static IMPORT_OUTCOME: LazyLock<z::Schema> = LazyLock::new(|| z::enumeration(&["added", "updated", "rejected"]));

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::runtime::operations::operation_token;
use madops_base::context::{Ctx, NestedCallOptions};
use madops_base::error::{Error, ErrorCode};
use madops_base::js::js_keys;
use madops_base::json::js_cmp;
use madops_base::record::{ColumnTargets, invalid, mapped_columns, read_import_file, row_cells, row_reason};
use madops_base::shared::js::{len16, to_lower, trim};
use serde_json::{Map, Value, json};

pub const FIELDS: &[&str] = &["name", "category", "address", "city", "phone", "email", "website"];
pub const MAX_BYTES: usize = 1024 * 1024;

pub async fn import(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let content = input["contentBase64"].as_str().unwrap_or_default();
    let padding = content.bytes().rev().take(2).take_while(|b| *b == b'=').count();
    if (len16(content) - padding) * 3 / 4 > MAX_BYTES {
        return Err(invalid("contentBase64", "Choose a CSV of 1 MiB or less.").into());
    }
    let file = read_import_file(input["fileName"].as_str().unwrap_or_default(), content)?;
    let count = file.lines.len();
    if count > 100 {
        return Err(invalid("contentBase64", "Import up to 100 businesses at a time.").into());
    }
    if file.header.iter().map(|h| trim(h)).collect::<HashSet<_>>().len() != file.header.len() {
        return Err(invalid("mapping", "Give each CSV column a distinct header before mapping it.").into());
    }
    let mut mapping = Map::new();
    if let Some(given) = input["mapping"].as_object() {
        for column in js_keys(given) {
            mapping.insert(trim(column).into(), given[column].clone());
        }
    }
    let columns = mapped_columns(
        &file.header,
        &mapping,
        &ColumnTargets {
            standard: FIELDS,
            custom: &|_| false,
            hidden: &|_| false,
            unknown: None,
        },
    )?;
    let targets: HashSet<_> = columns.iter().filter_map(|c| c.field.as_deref()).collect();
    if !targets.contains("name") {
        return Err(invalid("mapping", "Map a column to Business name.").into());
    }
    if targets.len() != columns.len() {
        return Err(invalid("mapping", "Map each prospect field to one column only.").into());
    }
    let mut businesses = Vec::with_capacity(count);
    for (index, cells) in file.lines.iter().enumerate() {
        let given = row_cells(cells, &columns).given;
        let folded = |field: &str| given.get(field).map(|s| to_lower(s)).unwrap_or_default();
        let lock = format!("{}:{}", folded("name"), folded("city"));
        businesses.push((lock, index + 2, given));
    }
    businesses.sort_by(|a, b| js_cmp(&a.0, &b.0).then(a.1.cmp(&b.1)));
    let mut rejections = Vec::new();
    for (_, row, given) in businesses {
        let options = NestedCallOptions {
            key: Some(format!("row-{row}")),
            ..Default::default()
        };
        let fields = given.into_iter().map(|(k, v)| (k, Value::String(v))).collect();
        let answer = ctx.tools().call_with("prospects.create", Value::Object(fields), options).await?;
        if let Err(error) = answer.into_result() {
            if error.code != ErrorCode::InvalidInput {
                return Err(error.into());
            }
            rejections.push(json!({"row":row,"reason":row_reason(error.into())?}));
        }
    }
    rejections.sort_by_key(|r| r["row"].as_u64());
    if !ctx.activity.recorded() {
        ctx.activity.keep();
    }
    let id = ctx
        .operation_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| Error::other("A prospect import requires a write operation."))?;
    Ok(json!({
        "id":operation_token(&ctx.tenant, id),"status":"finished","rows":count,"added":count-rejections.len(),"updated":0,
        "rejected":rejections.len(),"rejectedFileId":null,"rejections":rejections
    }))
}

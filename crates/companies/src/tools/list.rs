// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::indexmap::IndexSet;
use madops_base::record::{
    FILTER, ID, LIST_COUNT, ListFields, QueryOptions, SORT, Sort, check_fields, check_operators, db_of, joined_away, joined_schema, json_param, linked_columns, list_counting, list_filter_env, list_key,
    list_param, list_viewer, not_found, place_of, query_records, read_position, record_tool, resolve_smart_list, write_list_position,
};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolNeed, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::schemas::COMPANY;
use crate::store::{KIND, ReadOptions, Source, read_companies};
use madops_base::json::strings;

const DEFAULT_LIMIT: i64 = 50;

fn unique(list: Vec<String>) -> Vec<String> {
    list.into_iter().collect::<IndexSet<_>>().into_iter().collect()
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let trash = input.get("trash") == Some(&Value::Bool(true));
    let input_filter = input.get("filter").filter(|f| !f.is_null());
    let input_sort: Vec<Value> = input.get("sort").and_then(Value::as_array).cloned().unwrap_or_default();
    let input_sorts: Vec<Sort> = input_sort.iter().map(Sort::from_value).collect();
    let input_columns = strings(input.get("columns"));
    let smart_list_id = input.get("smartListId").and_then(Value::as_str).map(str::to_owned);
    let env = list_filter_env(db, &place, KIND, &ctx, ListFields { filter: input_filter, columns: input_columns.clone(), sort: input_sorts.clone(), smart_list_id: smart_list_id.clone() }).await?;
    let mut filter: Option<Value> = input_filter.cloned();
    let mut sort: Vec<Value> = input_sort.clone();
    let mut columns = input_columns.clone();
    let mut broken: Vec<String> = Vec::new();
    if let Some(list_id) = &smart_list_id {
        let viewer = list_viewer(&ctx.tenant, Some(ctx.visibility.viewer_id.clone()));
        let resolved = resolve_smart_list(db, &place, list_id, &viewer, &ctx.visibility).await?;
        let Some(resolved) = resolved.filter(|r| r.list.kind == KIND) else { return Err(not_found().into()) };
        let resolved = resolved.readable(&env)?;
        broken.extend(resolved.broken.iter().cloned());
        if let Some(saved) = resolved.list.filter.clone().filter(|f| !f.is_null()) {
            filter = Some(match filter {
                Some(f) => json!({ "all": [saved, f] }),
                None => saved,
            });
        }
        if sort.is_empty() {
            sort = resolved.list.sort.clone();
        }
        let mut merged = resolved.list.columns.clone();
        merged.extend(columns);
        columns = unique(merged);
    }
    broken.extend(check_fields(&env, input_filter, &input_columns, &input_sorts, "filter")?);
    check_operators(&env, input_filter, "filter")?;
    let key = list_key(&json!({ "filter": filter, "sort": sort, "trash": trash, "smartListId": smart_list_id }));
    let position = read_position(input.get("cursor").and_then(Value::as_str), &key)?;
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(DEFAULT_LIMIT);
    let options = QueryOptions {
        filter: filter.as_ref(),
        sort: sort.iter().map(Sort::from_value).collect(),
        limit: Some(limit),
        position: Some(position),
        trash,
        uncounted: list_counting(input.get("count").and_then(Value::as_bool)),
        ..QueryOptions::default()
    };
    let result = query_records(db, &env, &ctx.visibility, &options).await?;
    if !broken.is_empty() || !result.broken.is_empty() {
        return Ok(json!({ "companies": [], "count": 0, "cursor": null }));
    }
    let extra = linked_columns(db, &env, &result.ids, &columns).await?;
    let mut companies = read_companies(db, &place, Source::Ids(&result.ids), &ctx.visibility, ReadOptions { fields: Some(&env.defs), columns: &columns, extra: Some(&extra) }).await?;
    if trash {
        let joined = joined_away(&ctx, db, &place, &result.ids).await?;
        for company in &mut companies {
            if let Some(kept) = company["id"].as_str().and_then(|id| joined.get(id)) {
                company["mergedInto"] = kept.clone();
            }
        }
    }
    let cursor = result.next.as_ref().map(|next| write_list_position(next, &key));
    Ok(json!({ "companies": companies, "count": result.count, "cursor": cursor }))
}

pub fn list_tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "companies.list",
        title: "List Companies",
        description: "Companies matching a filter (conditions in all/any groups), sorted, a page at a time, with the count of every match the caller may see. Fields: name, domain, phone, email, city, ownerId, followerIds, tags, createdAt, custom field keys, and a linked Record's field as \"linked.<kind or label>.<field>\", such as linked.contact.tags. Columns add fields to each row's fields. trash lists the trash instead, which needs delete in Companies.",
        input: z::object([
            ("filter", json_param(FILTER.clone()).optional()),
            ("sort", list_param(json_param(SORT.clone())).optional()),
            ("columns", list_param(z::string()).optional()),
            ("smartListId", ID.clone().optional()),
            ("trash", z::query_boolean().optional()),
            ("cursor", z::string().optional()),
            ("limit", z::coerce_number().int().min(1).max(500).optional()),
            ("count", LIST_COUNT.clone()),
        ]),
        output: z::object([("companies", z::array(COMPANY.clone().extend([("mergedInto", joined_schema())]))), ("count", z::number().int()), ("cursor", z::string().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "companies", action: RoleAction::View },
        needs: vec![ToolNeed { action: RoleAction::Delete, module: None, for_: "the trash", when: Some(Arc::new(|input: &Value| input.get("trash") == Some(&Value::Bool(true)))) }],
        examples: vec![json!({}), json!({ "filter": { "field": "city", "op": "is", "value": "Paris" }, "sort": [{ "field": "name", "direction": "asc" }], "limit": 20 })],
        handler: handler(list),
        ..Tool::default()
    })]
}

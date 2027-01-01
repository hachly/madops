// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::record::{
    FILTER, ID, LIST_COUNT, ListFields, PRINCIPALS, QueryOptions, SORT, Sort, check_fields, check_operators, db_of, invalid, joined_away, joined_schema, json_param, linked_columns, list_counting, list_filter_env, list_key,
    list_param, list_viewer, not_found, place_of, query_records, read_position, record_tool, resolve_smart_list, rows, text, write_list_position,
};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolNeed, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::schemas::contact;
use crate::store::{KIND, read_contacts};

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 500;

fn strings_of(input: &Value, key: &str) -> Option<Vec<String>> {
    input.get(key).and_then(Value::as_array).map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

fn unique(items: impl IntoIterator<Item = String>) -> Vec<String> {
    items.into_iter().collect::<IndexSet<String>>().into_iter().collect()
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let trash = input.get("trash") == Some(&Value::Bool(true));
    let input_filter = input.get("filter").filter(|f| !f.is_null());
    let input_sort: Vec<Value> = input.get("sort").and_then(Value::as_array).cloned().unwrap_or_default();
    let input_columns = strings_of(&input, "columns").unwrap_or_default();
    let smart_list_id = input.get("smartListId").and_then(Value::as_str).map(str::to_owned);
    let input_sorts: Vec<Sort> = input_sort.iter().map(Sort::from_value).collect();
    let env = list_filter_env(db, &place, KIND, &ctx, ListFields { filter: input_filter, columns: input_columns.clone(), sort: input_sorts.clone(), smart_list_id: smart_list_id.clone() }).await?;
    let mut filter: Option<Value> = input_filter.cloned();
    let mut sort: Vec<Value> = input_sort.clone();
    let mut columns: Vec<String> = input_columns.clone();
    let mut broken_fields: Vec<String> = Vec::new();
    if let Some(list_id) = &smart_list_id {
        let viewer = list_viewer(&ctx.tenant, Some(ctx.visibility.viewer_id.clone()));
        let resolved = resolve_smart_list(db, &place, list_id, &viewer, &ctx.visibility).await?;
        let Some(resolved) = resolved.filter(|r| r.list.kind == KIND) else { return Err(not_found().into()) };
        broken_fields.extend(resolved.broken.iter().cloned());
        if let Some(saved) = resolved.list.filter.clone().filter(|f| !f.is_null()) {
            filter = Some(match filter {
                Some(f) => json!({ "all": [saved, f] }),
                None => saved,
            });
        }
        if sort.is_empty() {
            sort = resolved.list.sort.clone();
        }
        columns = unique(resolved.list.columns.iter().cloned().chain(columns));
    }
    broken_fields.extend(check_fields(&env, input_filter, &input_columns, &input_sorts, "filter")?);
    check_operators(&env, input_filter, "filter")?;
    let asked_ids = strings_of(&input, "ids");
    if asked_ids.as_ref().is_some_and(|ids| ids.len() as i64 > MAX_LIMIT) {
        return Err(invalid("ids", format!("Ask for at most {MAX_LIMIT} ids at once, one page of the list.")).into());
    }
    let ids = asked_ids.map(unique);
    let cursor = input.get("cursor").and_then(Value::as_str);
    if ids.is_some() && cursor.is_some() {
        return Err(invalid("cursor", "A list by ids answers in one page, so it takes no cursor.").into());
    }
    if ids.as_ref().is_some_and(Vec::is_empty) {
        return Ok(json!({ "contacts": [], "count": 0, "cursor": null, "broken": [] }));
    }
    let key = list_key(&json!({ "filter": filter, "sort": sort, "trash": trash, "smartListId": smart_list_id }));
    let position = read_position(cursor, &key)?;
    let limit = match &ids {
        Some(ids) => ids.len() as i64,
        None => input.get("limit").and_then(Value::as_i64).unwrap_or(DEFAULT_LIMIT),
    };
    let erased: Vec<String> = if trash {
        rows(db, "SELECT id FROM contacts WHERE sub_account_id = $1 AND account_id = $2 AND erased_at IS NOT NULL", &[text(&place.sub_account_id), text(&place.account_id)])
            .await?
            .iter()
            .map(|r| r.string("id"))
            .collect()
    } else {
        Vec::new()
    };
    let options = QueryOptions {
        filter: filter.as_ref(),
        sort: sort.iter().map(Sort::from_value).collect(),
        limit: Some(limit),
        position: Some(position),
        trash,
        ids: ids.clone(),
        exclude: erased,
        uncounted: list_counting(input.get("count").and_then(Value::as_bool)),
        ..QueryOptions::default()
    };
    let mut result = query_records(db, &env, &ctx.visibility, &options).await?;
    if let Some(ids) = &ids {
        let found: IndexSet<&String> = result.ids.iter().collect();
        result.ids = ids.iter().filter(|id| found.contains(id)).cloned().collect();
        result.next = None;
    }
    let broken: Vec<Value> = unique(broken_fields.into_iter().chain(result.broken.iter().cloned()))
        .into_iter()
        .map(|field| json!({ "field": field, "reason": format!("The field {field} was deleted, so the list shows no Contacts until the condition is changed.") }))
        .collect();
    if !broken.is_empty() {
        return Ok(json!({ "contacts": [], "count": 0, "cursor": null, "broken": broken }));
    }
    let extra = linked_columns(db, &env, &result.ids, &columns).await?;
    let joined = if trash { joined_away(&ctx, db, &place, &result.ids).await? } else { IndexMap::new() };
    let contacts: Vec<Value> = read_contacts(db, &place, &result.ids, &ctx.visibility, &columns, Some(&env.defs))
        .await?
        .into_iter()
        .map(|mut c| {
            let id = c.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            if let Some(linked) = extra.get(&id) {
                let mut fields = c.get("fields").and_then(Value::as_object).cloned().unwrap_or_default();
                for (k, v) in linked {
                    fields.insert(k.clone(), v.clone());
                }
                c["fields"] = Value::Object(fields);
            }
            if let Some(kept) = joined.get(&id) {
                c["mergedInto"] = kept.clone();
            }
            c
        })
        .collect();
    let next = result.next.as_ref().map(|n| write_list_position(n, &key));
    Ok(json!({ "contacts": contacts, "count": result.count, "cursor": next, "broken": [] }))
}

pub fn list_tools() -> Vec<Tool> {
    let list = record_tool(Tool {
        name: "contacts.list",
        title: "List Contacts",
        asked_as: vec!["find contacts", "find customers", "find leads", "look up people", "new leads"],
        description: "Use this to find Contacts with a filter of field conditions, or by a smart list, sorted and a page at a time, or to read many Contacts at once by their ids. Returns each Contact's id, name, emails and phones, and the count of every match.",
        input: z::object([
            ("filter", json_param(FILTER.clone()).optional().describe("A condition such as {\"field\": \"email\", \"op\": \"contains\", \"value\": \"@acme.com\"}, or {\"all\": [...]} or {\"any\": [...]} groups of them.")),
            ("sort", list_param(json_param(SORT.clone())).optional()),
            ("columns", list_param(z::string()).optional()),
            ("smartListId", ID.clone().optional()),
            ("ids", list_param(ID.clone()).optional().describe("Only these Contacts (at most 500), answered in the order asked, in one page; ones you cannot see are left out.")),
            ("trash", z::boolean().optional()),
            ("cursor", z::string().optional()),
            ("limit", z::coerce_number().int().min(1).max(MAX_LIMIT).optional()),
            ("count", LIST_COUNT.clone()),
        ]),
        output: z::object([
            ("contacts", z::array(contact().extend([("mergedInto", joined_schema())]))),
            ("count", z::number().int()),
            ("cursor", z::string().nullable()),
            ("broken", z::array(z::object([("field", z::string()), ("reason", z::string())]))),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        needs: vec![ToolNeed { action: RoleAction::Delete, module: None, for_: "the trash", when: Some(Arc::new(|input: &Value| input.get("trash") == Some(&Value::Bool(true)))) }],
        examples: vec![json!({}), json!({ "filter": { "field": "city", "op": "is", "value": "Paris" }, "sort": [{ "field": "lastName", "direction": "asc" }], "limit": 20 })],
        mcp_core: true,
        principals: PRINCIPALS.iter().copied().chain([PrincipalKind::Provider]).collect(),
        handler: handler(list),
        ..Tool::default()
    });
    vec![list]
}

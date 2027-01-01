// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use indexmap::IndexSet;
use madops_base_core::context::Ctx;
use madops_base_core::db::{Db, Row};
use madops_base_core::error::{Error, ToolError};
use madops_base_core::tenant::{PrincipalKind, TenantContext, acting_user_of};
use madops_base_core::visibility::RecordVisibility;
use madops_base_shared::js;
use serde_json::{Value, json};

use crate::filter::{FilterEnv, FilterEnvOptions, Reader, Sort, check_fields, filter_env, filter_fields, is_blank, is_linked_field, names_field, saved_filter_env};
use crate::util::{Place, db_of, invalid, iso, one, row_version, text};

#[derive(Clone, Debug, PartialEq)]
pub struct SmartListRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub owner_id: String,
    pub filter: Option<Value>,
    pub columns: Vec<String>,
    pub sort: Vec<Value>,
    pub shared_user_ids: Vec<String>,
    pub shared_sub_account: bool,
    pub deleted_at: Option<String>,
    pub version: i64,
}

pub const SMART_LIST_COLUMNS: &str = "id, name, kind, owner_id, filter, columns, sort, shared_user_ids, shared_sub_account, deleted_at, version";

fn strings(value: &Value) -> Vec<String> {
    value.as_array().map_or_else(Vec::new, |items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

pub fn to_smart_list(row: &Row) -> SmartListRow {
    let mut shared = strings(&row.value("shared_user_ids"));
    shared.sort_by(|a, b| js::cmp16(a, b));
    SmartListRow {
        id: row.string("id"),
        name: row.string("name"),
        kind: row.string("kind"),
        owner_id: row.string("owner_id"),
        filter: Some(row.value("filter")).filter(|f| !f.is_null()),
        columns: strings(&row.value("columns")),
        sort: row.value("sort").as_array().cloned().unwrap_or_default(),
        shared_user_ids: shared,
        shared_sub_account: row.bool("shared_sub_account").unwrap_or(false),
        deleted_at: iso(&row.value("deleted_at")),
        version: row_version(row, "version"),
    }
}

pub fn list_out(l: &SmartListRow) -> Value {
    json!({
        "id": l.id,
        "name": l.name,
        "kind": l.kind,
        "ownerId": l.owner_id,
        "filter": l.filter,
        "columns": l.columns,
        "sort": l.sort,
        "sharedWith": { "userIds": l.shared_user_ids, "subAccount": l.shared_sub_account },
        "deletedAt": l.deleted_at,
    })
}

pub async fn fields_read(ctx: &Ctx, place: &Place, kind: &str) -> Result<Option<FilterEnv>, Error> {
    match filter_env(db_of(ctx)?, place, kind, Reader::Context(ctx), FilterEnvOptions::default()).await {
        Ok(env) => Ok(Some(saved_filter_env(&env))),
        Err(Error::Tool(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn filter_read(env: Option<&FilterEnv>, filter: &Value) -> Value {
    if let Some((key, items)) = ["all", "any"].into_iter().find_map(|key| Some((key, filter.get(key)?.as_array()?))) {
        return json!({ key: items.iter().map(|part| filter_read(env, part)).collect::<Vec<_>>() });
    }
    let mut out = filter.clone();
    if let Some(field) = filter.get("field").and_then(Value::as_str)
        && !env.is_some_and(|env| names_field(env, field))
        && let Some(condition) = out.as_object_mut()
    {
        condition.remove("value");
    }
    out
}

pub fn without_value(filter: &Value) -> Vec<&Value> {
    if let Some(items) = ["all", "any"].into_iter().find_map(|key| filter.get(key)?.as_array()) {
        return items.iter().flat_map(without_value).collect();
    }
    let compares = filter.get("field").is_some() && !matches!(filter.get("op").and_then(Value::as_str), Some("empty" | "not_empty" | "overdue"));
    let lacks = filter.get("value").is_none_or(|value| !value.is_null() && is_blank(Some(value)));
    (compares && lacks).then_some(filter).into_iter().collect()
}

pub async fn load_smart_list(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<SmartListRow>, Error> {
    let row = one(
        db,
        &format!("SELECT {SMART_LIST_COLUMNS} FROM smart_lists WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" }),
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    Ok(row.as_ref().map(to_smart_list))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListViewer {
    User(String),
    Platform,
    Nobody,
}

pub fn list_viewer(tenant: &TenantContext, viewer_id: Option<Option<String>>) -> ListViewer {
    let viewer = viewer_id.unwrap_or_else(|| acting_user_of(&tenant.principal).map(str::to_owned));
    if tenant.principal.kind == PrincipalKind::System {
        return ListViewer::Platform;
    }
    viewer.map_or(ListViewer::Nobody, ListViewer::User)
}

pub fn sees_list(list: &SmartListRow, viewer: &ListViewer) -> bool {
    if list.deleted_at.is_some() {
        return false;
    }
    match viewer {
        ListViewer::Nobody => list.shared_sub_account,
        ListViewer::Platform => true,
        ListViewer::User(v) => list.owner_id == *v || list.shared_sub_account || list.shared_user_ids.contains(v),
    }
}

pub struct ResolvedSmartList {
    pub list: SmartListRow,
    pub broken: Vec<String>,
}

impl ResolvedSmartList {
    pub fn readable(mut self, env: &FilterEnv) -> Result<Self, ToolError> {
        let env = &saved_filter_env(env);
        if self.broken.is_empty() && check_fields(env, self.list.filter.as_ref(), &[], &[], "filter").is_err() {
            return Err(invalid("smartListId", "This list uses details your Role hides."));
        }
        self.list.columns.retain(|c| !is_linked_field(c) || check_fields(env, None, std::slice::from_ref(c), &[], "filter").is_ok());
        self.list.sort.retain(|s| {
            let sort = Sort::from_value(s);
            !is_linked_field(&sort.field) || check_fields(env, None, &[], &[sort], "filter").is_ok()
        });
        Ok(self)
    }
}

pub async fn resolve_smart_list(db: &Db, place: &Place, id: &str, viewer: &ListViewer, visibility: &RecordVisibility) -> Result<Option<ResolvedSmartList>, Error> {
    let Some(list) = load_smart_list(db, place, id, false).await? else { return Ok(None) };
    if !sees_list(&list, viewer) {
        return Ok(None);
    }
    let env = filter_env(db, place, &list.kind, Reader::Visibility(visibility), FilterEnvOptions::default()).await?;
    let columns: Vec<String> = list.columns.iter().filter(|c| !env.hidden.contains(*c)).cloned().collect();
    let sort: Vec<Value> = list.sort.iter().filter(|s| !env.hidden.contains(&Sort::from_value(s).field)).cloned().collect();
    let hidden_conditions: Vec<String> = filter_fields(list.filter.as_ref()).into_iter().filter(|f| env.hidden.contains(f)).collect();
    let sorts: Vec<Sort> = sort.iter().map(Sort::from_value).collect();
    let mut broken = check_fields(&env, if hidden_conditions.is_empty() { list.filter.as_ref() } else { None }, &columns, &sorts, "filter")?;
    broken.extend(hidden_conditions);
    Ok(Some(ResolvedSmartList { list: SmartListRow { columns, sort, ..list }, broken: broken.into_iter().collect::<IndexSet<_>>().into_iter().collect() }))
}

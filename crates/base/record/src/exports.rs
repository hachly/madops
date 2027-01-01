// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use madops_base_core::context::Ctx;
use madops_base_core::error::{Error, NeedsPerson};
use madops_base_core::tool::{RoleAction, SensitiveKind};
use madops_base_shared::js;
use serde_json::{Map, Value, json};

use crate::access::may_do;
use crate::attachments::FileOwner;
use crate::fields::{LoadFields, hidden_keys, load_fields};
use crate::util::{Place, acting_user, db_of, forbidden, one, text};

pub const EXPORT_KINDS: [&str; 10] = [
    "agent-log-export",
    "booking-export",
    "company-export",
    "contact-data-export",
    "contact-export",
    "conversation-export",
    "opportunity-export",
    "payment-export",
    "report-export",
    "sites-submissions-export",
];
pub const EXPORT_DAYS: i64 = 30;

pub fn export_is_over() -> String {
    format!("This export is over: its file is kept for {EXPORT_DAYS} days. Make the export again to get a new one.")
}

pub fn needs_export_approval(n: usize, one: &str, many: &str) -> Error {
    let what = if n == 1 { one } else { many };
    NeedsPerson { kind: SensitiveKind::BulkExport, message: format!("This exports {n} {what}, so a person must approve it."), count: Some(n as u64), cost: None, later: false }.into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeldKeys {
    Every,
    Keys(Vec<String>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportHolds {
    pub fields: IndexMap<String, HeldKeys>,
    pub views: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MadeBy {
    pub kind: Option<String>,
    pub id: Option<String>,
    pub for_user: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportFound {
    pub made_by: Option<MadeBy>,
    pub holds: Option<ExportHolds>,
}

fn sorted_unique(items: &[String]) -> Vec<String> {
    let mut out: Vec<String> = items.iter().cloned().collect::<IndexSet<_>>().into_iter().collect();
    out.sort_by(|a, b| js::cmp16(a, b));
    out
}

pub fn holds_json(holds: &ExportHolds) -> Value {
    let mut fields = Map::new();
    for (kind, keys) in &holds.fields {
        fields.insert(
            kind.clone(),
            match keys {
                HeldKeys::Every => Value::String("every".to_owned()),
                HeldKeys::Keys(keys) => json!(sorted_unique(keys)),
            },
        );
    }
    json!({ "fields": fields, "views": sorted_unique(holds.views.as_deref().unwrap_or_default()) })
}

pub fn read_holds(value: &Value) -> Option<ExportHolds> {
    let object = value.as_object()?;
    let fields = object.get("fields")?.as_object()?;
    let mut out = IndexMap::new();
    for key in crate::helpers::js_keys(fields) {
        let keys = &fields[key];
        if keys.as_str() == Some("every") {
            out.insert(key.clone(), HeldKeys::Every);
        } else if let Some(list) = keys.as_array().filter(|l| l.iter().all(Value::is_string)) {
            out.insert(key.clone(), HeldKeys::Keys(list.iter().filter_map(Value::as_str).map(str::to_owned).collect()));
        } else {
            return None;
        }
    }
    let views = object.get("views").and_then(Value::as_array).map_or_else(Vec::new, |v| v.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    Some(ExportHolds { fields: out, views: Some(views) })
}

const RUN_AGAIN: &str = "so it cannot be opened. Run a new export.";

pub async fn require_export_seen(ctx: &Ctx, place: &Place, holds: Option<&ExportHolds>) -> Result<(), Error> {
    let Some(holds) = holds else {
        if !ctx.visibility.hidden_fields.is_empty() {
            return Err(forbidden(format!("This export may hold a field your Role hides now, {RUN_AGAIN}"), None).into());
        }
        return Ok(());
    };
    let db = db_of(ctx)?;
    for (kind, keys) in &holds.fields {
        if matches!(keys, HeldKeys::Keys(k) if k.is_empty()) {
            continue;
        }
        let hidden = hidden_keys(&load_fields(db, place, Some(kind), LoadFields::default()).await?, &ctx.visibility);
        let shows_hidden = match keys {
            HeldKeys::Every => !hidden.is_empty(),
            HeldKeys::Keys(keys) => keys.iter().any(|key| hidden.contains(key)),
        };
        if shows_hidden {
            return Err(forbidden(format!("This export holds a column your Role no longer lets you see, {RUN_AGAIN}"), None).into());
        }
    }
    for module in holds.views.as_deref().unwrap_or_default() {
        if !may_do(ctx, place, module, RoleAction::View).await? {
            return Err(forbidden(format!("This export holds figures from {module}, which your Role no longer lets you view, {RUN_AGAIN}"), None).into());
        }
    }
    Ok(())
}

async fn limited_since(ctx: &Ctx, place: &Place, owner_id: &str) -> Result<bool, Error> {
    let Some(user_id) = &ctx.visibility.viewer_id else { return Ok(false) };
    let found = one(
        db_of(ctx)?,
        "SELECT 1 FROM owned_files f WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.owner_id = $3 AND f.created_at < (
         SELECT greatest(a.assigned_at, r.updated_at) FROM (
           SELECT 0 AS n, assigned_at, role_id FROM sub_account_user_roles WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $4
           UNION ALL SELECT 1, assigned_at, role_id FROM account_user_roles WHERE account_id = $2 AND user_id = $4) a
         LEFT JOIN roles r ON r.account_id = $2 AND r.id = a.role_id ORDER BY a.n LIMIT 1) LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(owner_id), text(user_id)],
    )
    .await?;
    Ok(found.is_some())
}

fn made_by_caller(ctx: &Ctx, made_by: &MadeBy) -> bool {
    let principal = &ctx.tenant.principal;
    if let (Some(kind), Some(id)) = (&made_by.kind, &made_by.id)
        && kind == principal.kind.as_str()
        && *id == principal.id
    {
        return true;
    }
    acting_user(&ctx.tenant).is_some_and(|user| made_by.for_user.as_deref() == Some(user.as_str()))
}

#[async_trait]
pub trait FindExport: Send + Sync {
    async fn find(&self, ctx: &Ctx, place: &Place, owner_id: &str) -> Result<Option<ExportFound>, Error>;
}

pub struct ExportOwner {
    pub module: String,
    pub action: RoleAction,
    pub find: Arc<dyn FindExport>,
}

#[async_trait]
impl FileOwner for ExportOwner {
    async fn can_open(&self, ctx: &Ctx, place: &Place, owner_id: &str, _file_id: Option<&str>) -> Result<bool, Error> {
        let Some(found) = self.find.find(ctx, place, owner_id).await? else { return Ok(false) };
        if let Some(made_by) = &found.made_by
            && !made_by_caller(ctx, made_by)
        {
            return Ok(false);
        }
        if !may_do(ctx, place, &self.module, self.action).await? {
            return Ok(true);
        }
        require_export_seen(ctx, place, found.holds.as_ref()).await?;
        if ctx.visibility.only_assigned && limited_since(ctx, place, owner_id).await? {
            return Err(forbidden(format!("This export may hold Records your Role no longer lets you see, {RUN_AGAIN}"), None).into());
        }
        Ok(true)
    }

    fn right(&self) -> Option<(String, RoleAction)> {
        Some((self.module.clone(), self.action))
    }
}

pub fn export_owner(module: &str, action: RoleAction, find: Arc<dyn FindExport>) -> Arc<dyn FileOwner> {
    Arc::new(ExportOwner { module: module.to_owned(), action, find })
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use indexmap::IndexMap;
use madops_base_core::context::{CallResult, Ctx, NestedCallOptions};
use madops_base_core::db::{Db, Param, Row};
use madops_base_core::error::{Error, ErrorCode, ToolError};
use madops_base_core::tool::RoleAction;
use madops_base_schema::{self as z, Schema};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::access::{may_do, user_in_sub_account};
use crate::hooks::unseen_objects;
use crate::merge_fields::{booking_host, merge_key};
use crate::state::UndoPlace;
use crate::util::{Place, db_of, not_found, rows, text};

pub type ReferenceInput = Arc<dyn Fn(&str) -> Map<String, Value> + Send + Sync>;
pub type ReferenceFound = Arc<dyn Fn(&Value, &str) -> bool + Send + Sync>;
pub type ReferenceNext = Arc<dyn Fn(&Value) -> Option<Map<String, Value>> + Send + Sync>;

#[async_trait]
pub trait FindReference: Send + Sync {
    async fn find(&self, db: &Db, place: &UndoPlace, id: &str) -> Result<bool, Error>;
}

#[derive(Clone)]
pub enum ReferenceLookup {
    Tool { tool: String, input: Option<ReferenceInput>, found: Option<ReferenceFound>, next: Option<ReferenceNext> },
    Staff,
    Find(Arc<dyn FindReference>),
}

#[derive(Clone)]
pub struct ObjectReference {
    pub path: String,
    pub id: String,
    pub label: String,
    pub lookup: ReferenceLookup,
}

impl AsRef<ObjectReference> for ObjectReference {
    fn as_ref(&self) -> &ObjectReference {
        self
    }
}

pub struct UnresolvedReference<'r, R> {
    pub reference: &'r R,
    pub message: String,
    pub hidden: bool,
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) if (first as u32) <= 0xffff => first.to_uppercase().chain(chars).collect(),
        _ => text.to_owned(),
    }
}

const MOST_PAGES: usize = 50;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    Ok,
    Missing,
    Hidden,
    Skip,
}

pub async fn unresolved_references<'r, R: AsRef<ObjectReference>>(ctx: &Ctx, references: &'r [R]) -> Result<Vec<UnresolvedReference<'r, R>>, Error> {
    let Some(db) = ctx.db.as_ref() else {
        return Err(Error::other("unresolvedReferences reads the call's tenant transaction; give the runtime a database."));
    };
    let place = UndoPlace { account_id: ctx.tenant.account_id.clone(), sub_account_id: ctx.tenant.sub_account_id.clone() };
    let mut read: HashMap<String, Found> = HashMap::new();
    let mut out = Vec::new();
    for item in references {
        let reference = item.as_ref();
        let id = reference.id.as_str();
        let found = match &reference.lookup {
            ReferenceLookup::Tool { tool, input, found: matches, next } => {
                let key = format!("{tool}\u{0}{id}");
                if let Some(known) = read.get(&key).filter(|_| matches.is_none()) {
                    *known
                } else {
                    let mut given: Option<Map<String, Value>> = Some(match input {
                        Some(input) => input(id),
                        None => json!({ "id": id }).as_object().cloned().unwrap_or_default(),
                    });
                    let mut found = Found::Missing;
                    let mut page = 0;
                    while let Some(body) = given.take() {
                        if page >= MOST_PAGES {
                            break;
                        }
                        let call_key = if page == 0 { reference.path.clone() } else { format!("{}.{page}", reference.path) };
                        let result = ctx.tools().call_with(tool, Value::Object(body), NestedCallOptions { key: Some(call_key), ..Default::default() }).await?;
                        let data = match result {
                            CallResult::Err(error) => {
                                found = match error.code {
                                    ErrorCode::NotFound | ErrorCode::InvalidInput => Found::Missing,
                                    ErrorCode::Forbidden => Found::Hidden,
                                    _ => Found::Skip,
                                };
                                break;
                            }
                            CallResult::Ok { data, .. } => data,
                        };
                        if matches.as_ref().is_none_or(|m| m(&data, id)) {
                            found = Found::Ok;
                            break;
                        }
                        given = next.as_ref().and_then(|n| n(&data));
                        if given.is_some() && page == MOST_PAGES - 1 {
                            found = Found::Skip;
                        }
                        page += 1;
                    }
                    if matches.is_none() {
                        read.insert(key, found);
                    }
                    found
                }
            }
            ReferenceLookup::Staff => {
                if staff_works_in(db, &place, id).await? {
                    Found::Ok
                } else {
                    Found::Missing
                }
            }
            ReferenceLookup::Find(finder) => {
                if finder.find(db, &place, id).await? {
                    Found::Ok
                } else {
                    Found::Missing
                }
            }
        };
        let place_word = if place.sub_account_id.is_none() { "this Account" } else { "this Sub-account" };
        if found == Found::Missing {
            out.push(UnresolvedReference {
                reference: item,
                message: format!("{} named at {} is not in {place_word}, or was deleted; choose another.", capital(&reference.label), reference.path),
                hidden: false,
            });
        }
        if found == Found::Hidden {
            out.push(UnresolvedReference { reference: item, message: format!("Your Role may not read {} named at {}, so it cannot be used here.", reference.label, reference.path), hidden: true });
        }
    }
    Ok(out)
}

static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("uuid pattern"));

async fn staff_works_in(db: &Db, place: &UndoPlace, user_id: &str) -> Result<bool, Error> {
    if !UUID.is_match(user_id) {
        return Ok(false);
    }
    if let Some(sub_account_id) = &place.sub_account_id {
        return Ok(user_in_sub_account(db, &Place::new(sub_account_id.clone(), place.account_id.clone()), user_id).await?.ok);
    }
    let found = rows(db, "SELECT 1 FROM users WHERE account_id = $1 AND id = $2 AND deactivated_at IS NULL", &[text(&place.account_id), text(user_id)]).await?;
    Ok(!found.is_empty())
}

pub const WORKFLOW_USAGE: &str = "workflows.usage.find";
const INSERTED_IN: [(&str, &str, &str); 3] =
    [("conversations.snippets.list", "snippets", "snippet"), ("email-templates.list", "templates", "email-template"), ("sites.projects.list", "projects", "form")];
pub const USED_BY_READS: [&str; 4] = [WORKFLOW_USAGE, INSERTED_IN[0].0, INSERTED_IN[1].0, INSERTED_IN[2].0];

pub static INSERTS: LazyLock<Schema> =
    LazyLock::new(|| z::string().min(1).max(200).optional().describe("Only those that fill in this custom field or custom value: contact.<its key> or custom_values.<its id>."));

pub fn inserts_pattern(field: &str) -> String {
    let (of, key) = field.split_once('.').unwrap_or(("", field));
    let of = if of == "contact" { "(contact|record)" } else { of };
    let key = merge_key(key).split('_').map(regex::escape).collect::<Vec<_>>().join("[-_ ]?");
    format!(r"\m{of}\.(fields\.)?{key}($|[^[:alnum:]_-])")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowUse {
    pub id: String,
    pub name: String,
}

impl WorkflowUse {
    pub fn to_json(&self) -> Value {
        json!({ "kind": "workflow", "id": self.id, "name": self.name })
    }
}

pub fn uses_seen(found: CallResult) -> Result<Option<Value>, Error> {
    match found {
        CallResult::Ok { data, .. } => Ok(Some(data)),
        CallResult::Err(error) if matches!(error.code, ErrorCode::Forbidden | ErrorCode::ClosedToSurface | ErrorCode::UnknownTool | ErrorCode::NotFound) => Ok(None),
        CallResult::Err(_) => Err(ToolError::new(ErrorCode::Internal, "We couldn't check where this is used. Try again.").into()),
    }
}

pub async fn workflows_using(ctx: &Ctx, kind: &str, reference: &str) -> Result<Vec<WorkflowUse>, Error> {
    let found = ctx.tools().call(WORKFLOW_USAGE, json!({ "kind": kind, "ref": reference })).await?;
    let Some(data) = uses_seen(found)? else { return Ok(Vec::new()) };
    let mut uses: IndexMap<String, String> = IndexMap::new();
    for item in data.get("uses").and_then(Value::as_array).into_iter().flatten() {
        let field = |name: &str| item.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
        uses.insert(field("workflowId"), field("workflowName"));
    }
    Ok(uses.into_iter().map(|(id, name)| WorkflowUse { id, name }).collect())
}

pub async fn used_by(ctx: &Ctx, kind: &str, reference: &str, inserts: Option<&str>) -> Result<Vec<Value>, Error> {
    let mut out: Vec<Value> = workflows_using(ctx, kind, reference).await?.iter().map(WorkflowUse::to_json).collect();
    let Some(field) = inserts else { return Ok(out) };
    for (tool, key, kind) in INSERTED_IN {
        let Some(found) = uses_seen(ctx.tools().call(tool, json!({ "inserts": field })).await?)? else { continue };
        out.extend(found[key].as_array().into_iter().flatten().map(|one| json!({ "kind": kind, "id": one["id"], "name": one["name"] })));
    }
    Ok(out)
}

static IDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}").expect("uuid pattern"));

pub async fn hidden_calendars_in(ctx: &Ctx, place: &Place, named: &str) -> Result<HashMap<String, String>, Error> {
    let ids: Vec<(String, String)> = IDS.find_iter(named).map(|id| ("calendar".to_owned(), id.as_str().to_owned())).collect();
    if ids.is_empty() || !may_do(ctx, place, "calendars", RoleAction::View).await? {
        return Ok(HashMap::new());
    }
    let hidden: Vec<String> = unseen_objects(ctx, Some(place), &ids).await?.into_iter().collect();
    let sql = "SELECT id, slug FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'calendar' AND deleted_at IS NULL AND id = ANY ($3::uuid[])";
    let found = if hidden.is_empty() { Vec::new() } else { rows(db_of(ctx)?, sql, &[text(&place.sub_account_id), text(&place.account_id), Param::array(&hidden)]).await? };
    let origin = if found.is_empty() { None } else { booking_host(ctx, place).await? }.map_or_else(String::new, |host| format!("https://{host}"));
    Ok(found.iter().map(|r| (r.string("id"), format!("{origin}/book/{}", r.string("slug")))).collect())
}

pub async fn limited_to_others(ctx: &Ctx, account: &str, sub: Option<&str>) -> Result<Vec<(&'static str, String)>, Error> {
    let place = sub.map(|sub| Place::new(sub.to_owned(), account.to_owned()));
    let mut admin = Vec::new();
    for module in ["calendars", "opportunities"] {
        admin.push(match &place {
            Some(place) => may_do(ctx, place, module, RoleAction::ManageSettings).await?,
            None => ctx.services.may_do(module, RoleAction::ManageSettings).await?,
        });
    }
    let sql = "SELECT 'Calendar' AS kind, id, created_at FROM calendar_objects
        WHERE account_id = $1 AND ($2::uuid IS NULL OR sub_account_id = $2) AND kind = 'calendar' AND jsonb_typeof(data->'visibleTo') = 'array'
          AND NOT $4::boolean AND NOT coalesce(data->'visibleTo' ? $3 OR data#>'{assignment,userIds}' ? $3, false)
        UNION ALL SELECT 'pipeline', id, created_at FROM pipelines
        WHERE account_id = $1 AND ($2::uuid IS NULL OR sub_account_id = $2) AND visible_to IS NOT NULL AND NOT $5::boolean AND NOT coalesce($3 = ANY (visible_to::text[]), false)";
    let found = rows(db_of(ctx)?, sql, &[text(account), Param::from(sub), Param::from(ctx.visibility.viewer_id.clone()), Param::from(admin[0]), Param::from(admin[1])]).await?;
    let counts = |r: &&Row| ctx.visibility.is_limited(&r.string("id"), r.ms("created_at").unwrap_or(0));
    Ok(found.iter().filter(counts).map(|r| (if r.string("kind") == "pipeline" { "pipeline" } else { "Calendar" }, r.string("id"))).collect())
}

pub async fn refuse_new_hidden_calendars(ctx: &Ctx, place: &Place, before: &Value, now: &Value) -> Result<(), Error> {
    let (before, hidden) = (before.to_string(), hidden_calendars_in(ctx, place, &now.to_string()).await?);
    if hidden.keys().all(|id| before.contains(id)) { Ok(()) } else { Err(not_found().into()) }
}

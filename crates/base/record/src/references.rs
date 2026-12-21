// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use indexmap::IndexMap;
use madops_base_core::context::{CallResult, Ctx, NestedCallOptions};
use madops_base_core::db::Db;
use madops_base_core::error::{Error, ErrorCode};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::access::user_in_sub_account;
use crate::state::UndoPlace;
use crate::util::{Place, rows, text};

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
                if let Some(known) = read.get(&key) {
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
                    read.insert(key, found);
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
            });
        }
        if found == Found::Hidden {
            out.push(UnresolvedReference { reference: item, message: format!("Your Role may not read {} named at {}, so it cannot be used here.", reference.label, reference.path) });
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

pub async fn workflows_using(ctx: &Ctx, kind: &str, reference: &str) -> Result<Vec<WorkflowUse>, Error> {
    let found = ctx.tools().call(WORKFLOW_USAGE, json!({ "kind": kind, "ref": reference })).await?;
    let CallResult::Ok { data, .. } = found else { return Ok(Vec::new()) };
    let mut uses: IndexMap<String, String> = IndexMap::new();
    for item in data.get("uses").and_then(Value::as_array).into_iter().flatten() {
        let field = |name: &str| item.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
        uses.insert(field("workflowId"), field("workflowName"));
    }
    Ok(uses.into_iter().map(|(id, name)| WorkflowUse { id, name }).collect())
}

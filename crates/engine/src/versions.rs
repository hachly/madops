// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::clock::SharedClock;
use madops_base::db::{Database, Db, Param, Row, TxOptions};
use madops_base::error::Error;
use madops_base::ids::{is_uuid, new_id};
use madops_base::json::stringify;
use madops_base::params;
use madops_base::permission::{
    Covered, PublisherGrant, Source, StepGrant, WorkflowAiStep, WorkflowIdentity,
    put_published_workflows,
};
use madops_base::roles::{BUILT_IN_ROLE_VERSION, RoleRef, find_role, is_built_in_role};
use madops_base::seams::engine::{AgentTools, PublishInput, PublishedVersion, WorkflowPublisher};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::visibility::PublishedLimits;
use serde_json::{Value, json};

use crate::definition::{Program, compile, parse};

struct Publisher;
#[async_trait]
impl WorkflowPublisher for Publisher {
    async fn publish_workflow_version(
        &self,
        db: &Db,
        input: &PublishInput,
    ) -> Result<PublishedVersion, Error> {
        let definition = parse(&json!(input.definition))?;
        let workflow_id = input.workflow_id.clone().unwrap_or_else(new_id);
        let id = new_id();
        let mut authority = json!(input.publisher_role);
        if let Some(grant) = &input.publisher_grant {
            authority["grant"] = json!(grant)
        }
        let row=db.query_opt("SELECT engine.publish_version($1, $2, $3, $4, $5, $6) AS version, tenancy.account_id() AS account_id, tenancy.sub_account_id() AS sub_account_id",
            params![&workflow_id,&id,Param::json(&definition),definition["trigger"]["event"].as_str(),Param::json(&authority),input.publisher_user_id.as_ref()]).await?
            .ok_or_else(||Error::other("the engine made no version"))?;
        Ok(PublishedVersion {
            id,
            workflow_id,
            version: row.i64("version").unwrap_or_default(),
            account_id: row.string("account_id"),
            sub_account_id: row.str("sub_account_id"),
            definition,
            publisher_role: input.publisher_role.clone(),
            publisher_user_id: input.publisher_user_id.clone(),
            publisher_grant: input.publisher_grant.clone(),
        })
    }
}

pub struct Version {
    pub id: String,
    pub workflow: String,
    pub account: String,
    pub sub: Option<String>,
    pub program: Program,
    pub role: RoleRef,
    pub user: Option<String>,
    pub grant: Option<PublisherGrant>,
    pub limits: PublishedLimits,
}

fn finish_after_last_wait(mut definition: Value) -> Value {
    const FINISH: &str = "finish__timer";
    let Some(steps) = definition["steps"].as_array_mut() else { return definition };
    let mut finish = Value::Null;
    for n in 0..steps.len() {
        if steps[n]["kind"] != "wait" || !steps[n]["next"].is_null() {
            continue;
        }
        let Some(asked) = steps.iter().find(|s| s["next"] == steps[n]["id"] && s["input"]["stepId"].is_string()) else { continue };
        finish = json!({"id":FINISH,"kind":"tool","tool":asked["tool"],"input":{"enrollmentId":asked["input"]["enrollmentId"],"stepId":null},"next":null});
        steps[n]["next"] = json!(FINISH);
    }
    if !finish.is_null() {
        steps.push(finish);
    }
    definition
}

impl Version {
    fn read(row: &Row) -> Result<Self, Error> {
        let program = compile(&finish_after_last_wait(parse(&row.value("definition"))?))?;
        let authority = row.value("publisher_role");
        let role = if let Some(name) = authority["builtIn"]
            .as_str()
            .filter(|b| is_built_in_role(b))
        {
            RoleRef::BuiltIn(name.into())
        } else if let Some(id) = authority["roleId"].as_str().filter(|id| is_uuid(id)) {
            RoleRef::RoleId(id.into())
        } else {
            return Err(Error::other(format!(
                "not a Role reference: {}",
                stringify(&authority)
            )));
        };
        let user = row.str("publisher_user_id");
        let grant = match &authority["grant"] {
            g if g.is_object() || g.is_array() => {
                let Some((kind, id)) = g["kind"]
                    .as_str()
                    .and_then(PrincipalKind::parse)
                    .zip(g["id"].as_str().filter(|s| !s.is_empty()))
                else {
                    return Err(Error::other(format!(
                        "not a Grant reference: {}",
                        stringify(g)
                    )));
                };
                Some(PublisherGrant {
                    kind,
                    id: id.into(),
                    sponsor_id: user.clone(),
                })
            }
            _ => None,
        };
        let limits = serde_json::from_value(row.value("definition")["builder"]["limits"].clone())
            .unwrap_or_else(|_| PublishedLimits {
                at: row.ms("published_at").unwrap_or(0),
                hidden: Vec::new(),
            });
        Ok(Self {
            id: row.string("id"),
            workflow: row.string("workflow_id"),
            account: row.string("account_id"),
            sub: row.str("sub_account_id"),
            program,
            role,
            user,
            grant,
            limits,
        })
    }

    fn acts_here(&self, t: &TenantContext) -> bool {
        t.sub_account_id.is_some() && (self.sub.is_none() || self.sub == t.sub_account_id)
    }

    fn identity(&self, t: &TenantContext) -> WorkflowIdentity {
        WorkflowIdentity {
            publisher_role: self.role.clone(),
            sub_account_id: self.sub.clone().or_else(|| t.sub_account_id.clone()),
            publisher_user_id: self.user.clone(),
            grant: self.grant.clone(),
            limits: Some(self.limits.clone()),
        }
    }

    pub async fn permission_version(
        &self,
        p: &Platform,
        sub: Option<String>,
    ) -> Result<i64, Error> {
        if matches!(self.role, RoleRef::BuiltIn(_)) {
            return Ok(BUILT_IN_ROLE_VERSION);
        }
        let tenant = TenantContext::new(
            &self.account,
            sub,
            Principal::new(PrincipalKind::Workflow, &self.workflow),
            BUILT_IN_ROLE_VERSION,
        );
        p.database
            .with_tenant(&tenant, &TxOptions::default(), |db| async move {
                Ok(find_role(&db, &self.role)
                    .await?
                    .map_or(BUILT_IN_ROLE_VERSION, |r| r.version))
            })
            .await
    }
}

type VersionsById = HashMap<String, Arc<Version>>;
#[derive(Default)]
struct Cache {
    loaded: VersionsById,
    current: HashMap<String, (i64, Option<String>)>,
}
impl Cache {
    fn known(&self, id: &str, account: &str) -> Option<Arc<Version>> {
        self.loaded.get(id).filter(|v| v.account == account).cloned()
    }
    fn remember(&mut self, v: Arc<Version>) -> Arc<Version> {
        if let Some(known) = self.known(&v.id, &v.account) {
            return known;
        }
        if self.loaded.len() >= 10_000 {
            self.loaded.clear()
        }
        self.loaded.insert(v.id.clone(), v.clone());
        v
    }
}

pub struct Versions {
    db: Database,
    clock: SharedClock,
    cache: Mutex<Cache>,
    compiling: tokio::sync::Mutex<()>,
}

pub fn provide(p: &Platform) {
    let versions = Arc::new(Versions {
        db: p.database.clone(),
        clock: p.clock.clone(),
        cache: Default::default(),
        compiling: Default::default(),
    });
    p.seams.put::<dyn WorkflowPublisher>(Arc::new(Publisher));
    put_published_workflows(&p.seams, versions.clone());
    p.seams.put::<dyn Source<WorkflowAiStep>>(versions.clone());
    p.seams.put(versions);
}

pub fn versions(p: &Platform) -> Arc<Versions> {
    p.seams.find::<Versions>().expect("workflow versions")
}

const COLUMNS: &str = "id, workflow_id, version, account_id, sub_account_id, definition, publisher_role, publisher_user_id, published_at";

impl Versions {
    fn cache(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    async fn read_versions(&self, rows: Vec<Row>) -> Result<Vec<Arc<Version>>, Error> {
        let known: Vec<_> = {
            let cache = self.cache();
            rows.iter().map(|row| cache.known(&row.string("id"), &row.string("account_id"))).collect()
        };
        if known.iter().all(Option::is_some) {
            return Ok(known.into_iter().flatten().collect());
        }
        tokio::task::spawn_blocking(move || {
            rows.iter().zip(known).map(|(row, hit)| match hit {
                Some(v) => Ok(v),
                None => Version::read(row).map(Arc::new),
            }).collect()
        })
        .await
        .map_err(|e| Error::other(e.to_string()))?
    }

    pub async fn load(&self, ids: HashSet<(String, String)>) -> Result<VersionsById, Error> {
        let mut out = HashMap::new();
        let mut missing = Vec::new();
        {
            let cache = self.cache();
            for (id, account) in ids {
                if let Some(v) = cache.known(&id, &account) {
                    out.insert(id, v);
                } else {
                    missing.push(id)
                }
            }
        }
        if !missing.is_empty() {
            let db = Database::borrow(&self.db.migrator).await?;
            let rows = db
                .query(
                    &format!(
                        "SELECT {COLUMNS} FROM engine.workflow_version WHERE id = ANY($1::uuid[])"
                    ),
                    params![missing],
                )
                .await?;
            drop(db);
            let _compiling = self.compiling.lock().await;
            let versions = self.read_versions(rows).await?;
            let mut cache = self.cache();
            for v in versions {
                out.insert(v.id.clone(), cache.remember(v));
            }
        }
        Ok(out)
    }
    pub async fn refresh(&self, account: &str, ids: Vec<String>) -> Result<VersionsById, Error> {
        let mut out = HashMap::new();
        if ids.is_empty() {
            return Ok(out);
        }
        let db = Database::borrow(&self.db.migrator).await?;
        let rows = db
            .query(
                &format!(
                    "SELECT DISTINCT ON (workflow_id) {COLUMNS} FROM engine.workflow_version
        WHERE account_id = $1 AND workflow_id = ANY($2::uuid[]) ORDER BY workflow_id, version DESC"
                ),
                params![account, &ids],
            )
            .await?;
        drop(db);
        let now = self.clock.now();
        let _compiling = self.compiling.lock().await;
        let versions = self.read_versions(rows).await?;
        let mut cache = self.cache();
        for id in ids {
            cache.current.insert(format!("{account}/{id}"), (now, None));
        }
        for version in versions {
            let v = cache.remember(version);
            cache.current.insert(
                format!("{account}/{}", v.workflow),
                (now, Some(v.id.clone())),
            );
            out.insert(v.workflow.clone(), v);
        }
        Ok(out)
    }
    pub async fn current(&self, account: &str, id: &str) -> Result<Option<Arc<Version>>, Error> {
        if !is_uuid(id) {
            return Ok(None);
        }
        {
            let cache = self.cache();
            if let Some((at, version)) = cache.current.get(&format!("{account}/{id}"))
                && self.clock.now() - at < 1000
            {
                match version {
                    None => return Ok(None),
                    Some(key) => {
                        if let Some(v) = cache.known(key, account) {
                            return Ok(Some(v));
                        }
                    }
                }
            }
        }
        Ok(self.refresh(account, vec![id.into()]).await?.remove(id))
    }
}

#[async_trait]
impl Source<WorkflowIdentity> for Versions {
    async fn find(&self, t: &TenantContext) -> Result<Option<WorkflowIdentity>, Error> {
        if t.principal.kind != PrincipalKind::Workflow {
            return Ok(None);
        }
        let Some(v) = self.current(&t.account_id, &t.principal.id).await? else {
            return Ok(None);
        };
        let copy = t.workflow_contact_copy.is_some()
            && v.sub.is_none()
            && t.sub_account_id.is_none()
            && t.principal.on_behalf_of.is_some()
            && t.principal.on_behalf_of == v.user;
        Ok((copy || v.acts_here(t)).then(|| v.identity(t)))
    }
}

#[async_trait]
impl Source<WorkflowAiStep> for Versions {
    async fn find(&self, t: &TenantContext) -> Result<Option<WorkflowAiStep>, Error> {
        if t.principal.kind != PrincipalKind::WorkflowAiStep {
            return Ok(None);
        }
        let Some((id, step)) = t.principal.id.split_once('/') else {
            return Ok(None);
        };
        let Some(v) = self.current(&t.account_id, id).await? else {
            return Ok(None);
        };
        if !v.acts_here(t) {
            return Ok(None);
        }
        let Some(agent) = v
            .program
            .indices
            .get(step)
            .and_then(|i| v.program.steps[*i].agent.as_ref())
        else {
            return Ok(None);
        };
        let workflow = v.identity(t);
        let grant = StepGrant {
            id: t.principal.id.clone(),
            sub_accounts: Covered::Only(workflow.sub_account_id.iter().cloned().collect()),
            tools: match &agent.tools {
                AgentTools::All(_) => Covered::All,
                AgentTools::Named(names) => Covered::Only(names.clone()),
            },
            expires_at: None,
            revoked: false,
            spending_left_micros: agent.spending_cap_micros.flatten(),
            acts_at_once: agent.acts_at_once,
        };
        Ok(Some(WorkflowAiStep { workflow, grant }))
    }
}

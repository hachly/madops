// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::db::{Database, Db, Param, Row};
use madops_base::error::{Error, KeyEnded};
use madops_base::identity::crypto::sha256_hex;
use madops_base::identity::authenticate::{ClientQuery, KeyHomes, SecretQuery};
use madops_base::seams::declared::brands::require_brands;
use madops_base::identity::{Credential, CredentialEnded, CredentialFound, CredentialLookup};
use madops_base::permission::{AppInstall, CarriedKinds, Covered, OperatorAccess, OperatorSource, RoleRef, Source};
use madops_base::js::date_parse as js_date_parse;
use madops_base::roles::Rights;
use madops_base::tenant::TenantContext;
use madops_base::tool::{ROLE_ACTIONS, RoleAction, SensitiveKind, Surface};
use serde_json::Value;

use crate::util::{uuid_shaped, value_uuid_shaped};
use crate::access::common::strings as text_list;

struct Seams {
    platform: Platform,
}

pub fn provide(platform: &Platform) {
    let seams = Arc::new(Seams { platform: platform.clone() });
    platform.seams.put::<dyn CredentialLookup>(Arc::new(Credentials(seams.clone())));
    platform.seams.put::<dyn KeyHomes>(Arc::new(Homes(seams.clone())));
    platform.seams.add::<dyn Source<AppInstall>>(Arc::new(Apps(seams.clone())));
    platform.seams.put::<dyn CarriedKinds>(seams.clone());
    platform.seams.put::<dyn OperatorSource>(Arc::new(Operators(seams)));
}

fn truthy_text(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|text| !text.is_empty())
}

fn nullish_or<'a>(first: Option<&'a Value>, second: Option<&'a Value>) -> Option<&'a Value> {
    first.filter(|v| !v.is_null()).or(second)
}

fn built_in_ref(built_in: Option<&str>) -> Option<RoleRef> {
    built_in.filter(|b| matches!(*b, "owner" | "admin" | "user")).map(|b| RoleRef::BuiltIn(b.to_owned()))
}

fn rights_of(value: Option<&Value>) -> Rights {
    let mut rights = Rights::new();
    if let Some(Value::Object(modules)) = value {
        for (module, actions) in modules {
            let list = rights.entry(module.clone()).or_default();
            for action in actions.as_array().into_iter().flatten().filter_map(Value::as_str) {
                if let Some(action) = RoleAction::parse(action) {
                    list.push(action);
                }
            }
        }
    }
    rights
}

impl Seams {
    fn now(&self) -> i64 {
        self.platform.now()
    }

    async fn db(&self) -> Result<Db, Error> {
        Ok(Database::borrow(&self.platform.database.migrator).await?)
    }

    async fn rows(&self, sql: &str, params: &[Param]) -> Result<Vec<Row>, Error> {
        Ok(self.db().await?.query(sql, params).await?)
    }

    fn expired(&self, at: Option<&Value>) -> bool {
        match at {
            Some(Value::Null) => false,
            Some(Value::String(text)) => js_date_parse(text).is_some_and(|ms| ms <= self.now()),
            _ => false,
        }
    }

    async fn capping_role(&self, account_id: &str, sub_account_id: Option<&str>, role_id: Option<&Value>, approver: Option<&Value>) -> Result<Option<RoleRef>, Error> {
        if let Some(id) = truthy_text(role_id) {
            return Ok(Some(RoleRef::RoleId(id.to_owned())));
        }
        let Some(approver) = value_uuid_shaped(approver) else { return Ok(None) };
        let found = self
            .rows(
                "SELECT built_in FROM sub_account_user_roles WHERE account_id = $1 AND sub_account_id = $2 AND user_id = $3
       UNION ALL
       SELECT built_in FROM account_user_roles WHERE account_id = $1 AND user_id = $3
       LIMIT 1",
                &[Param::from(account_id), sub_account_id.map_or(Param::Null, Param::from), Param::from(approver)],
            )
            .await?;
        Ok(built_in_ref(found.first().and_then(|r| r.str("built_in")).as_deref()))
    }

    async fn place_role(&self, account_id: &str, sub_account_id: Option<&str>, role_id: Option<&Value>, approver: Option<&Value>) -> Result<Option<RoleRef>, Error> {
        let (Some(_), Some(sub_account_id), Some(approver)) = (truthy_text(role_id), sub_account_id, value_uuid_shaped(approver)) else { return Ok(None) };
        let found = self
            .rows(
                "SELECT built_in, role_id FROM sub_account_user_roles WHERE account_id = $1 AND sub_account_id = $2 AND user_id = $3",
                &[Param::from(account_id), Param::from(sub_account_id), Param::from(approver)],
            )
            .await?;
        let Some(here) = found.first() else { return Ok(None) };
        if let Some(role_id) = here.str("role_id") {
            return Ok(Some(RoleRef::RoleId(role_id)));
        }
        Ok(built_in_ref(here.str("built_in").as_deref()))
    }

    async fn version_of(&self, account_id: &str, role_id: Option<&Value>) -> Result<Option<i64>, Error> {
        let Some(role_id) = truthy_text(role_id) else { return Ok(Some(1)) };
        let found = self.rows("SELECT version FROM roles WHERE account_id = $1 AND id = $2 AND deleted_at IS NULL", &[Param::from(account_id), Param::from(role_id)]).await?;
        Ok(found.first().and_then(|r| r.i64("version")))
    }

    fn sensitive_tools(&self, kinds: &[String]) -> Vec<String> {
        self.platform
            .runtime()
            .registry()
            .tools()
            .iter()
            .filter(|tool| tool.sensitive.as_ref().is_some_and(|s| kinds.iter().any(|k| k == s.kind.as_str())))
            .map(|tool| tool.name.to_owned())
            .collect()
    }

    fn every_right(&self) -> Rights {
        self.platform.runtime().registry().tools().iter().map(|tool| (tool.permission.module.to_owned(), ROLE_ACTIONS.to_vec())).collect()
    }
}

#[async_trait]
impl CarriedKinds for Seams {
    async fn of_app(&self, developer_app_id: &str) -> Result<Option<Vec<String>>, Error> {
        let found = self.rows("SELECT data->'scopes' AS scopes FROM platform_objects WHERE kind = 'developer-app' AND id::text = $1 AND deleted_at IS NULL", &[Param::from(developer_app_id)]).await?;
        Ok(found.first().and_then(|row| text_list(Some(&row.value("scopes")))).map(|scopes| from_scopes(&scopes).1))
    }

    fn spends(&self, tools: &[String]) -> bool {
        self.sensitive_tools(&[SensitiveKind::MoneyAboveCap.as_str().to_owned()]).iter().any(|name| tools.contains(name))
    }

    async fn of_workflow(&self, tenant: &TenantContext, workflow_id: &str) -> Result<Vec<String>, Error> {
        let found = self
            .rows(
                "SELECT DISTINCT tool FROM (
           SELECT draft AS definition FROM workflows WHERE account_id = $1 AND id::text = $2
           UNION ALL SELECT definition FROM workflow_versions WHERE account_id = $1 AND workflow_id::text = $2
         ) w, jsonb_array_elements(w.definition->'steps') step, jsonb_array_elements_text(step->'agent'->'tools') tool
         WHERE step->>'kind' = 'ai' AND step->>'task' = 'agent'",
                &[Param::from(tenant.account_id.as_str()), Param::from(workflow_id)],
            )
            .await?;
        Ok(found.iter().map(|row| row.string("tool")).collect())
    }

    async fn stops_asking(&self, tenant: &TenantContext, workflow_id: &str, version: Option<i64>) -> Result<bool, Error> {
        let found = self
            .rows(
                "SELECT 1 FROM workflows w
         JOIN LATERAL (SELECT definition FROM workflow_versions v WHERE v.account_id = w.account_id AND v.workflow_id = w.id ORDER BY v.number DESC LIMIT 1) live ON true
         JOIN LATERAL (SELECT w.draft AS definition WHERE $3::int IS NULL
           UNION ALL SELECT definition FROM workflow_versions v WHERE v.account_id = w.account_id AND v.workflow_id = w.id AND v.number = $3::int) next ON true,
         jsonb_array_elements(live.definition->'steps') had, jsonb_array_elements(next.definition->'steps') step
         WHERE w.account_id = $1 AND w.id::text = $2 AND step->>'id' = had->>'id' AND had->>'task' = 'agent' AND step->>'task' = 'agent'
           AND step->>'approvals' = 'at-once' AND had->>'approvals' IS DISTINCT FROM 'at-once' LIMIT 1",
                &[Param::from(tenant.account_id.as_str()), Param::from(workflow_id), Param::from(version)],
            )
            .await?;
        Ok(!found.is_empty())
    }

    fn beyond(&self, held: &[String], named: Option<Vec<String>>) -> bool {
        let held: HashSet<&str> = held.iter().map(String::as_str).collect();
        match named {
            Some(named) => named.iter().any(|name| !held.contains(name.as_str())),
            None => self.platform.runtime().registry().tools().iter().any(|tool| !held.contains(tool.name)),
        }
    }

    async fn connected(&self, tenant: &TenantContext, client_id: &str) -> Result<bool, Error> {
        let found = self
            .rows(
                "SELECT 1 FROM platform_objects WHERE account_id = $1 AND kind = 'grant' AND user_id::text = $2 AND data->>'clientId' = $3 AND data->>'status' = 'active' AND deleted_at IS NULL LIMIT 1",
                &[Param::from(tenant.account_id.as_str()), Param::from(tenant.principal.on_behalf_of.as_deref()), Param::from(client_id)],
            )
            .await?;
        Ok(client_id == Surface::InAppAssistant.as_str() || !found.is_empty())
    }
}

fn from_scopes(scopes: &[String]) -> (Rights, Vec<String>) {
    let mut rights = Rights::new();
    let mut sensitive = Vec::new();
    for scope in scopes {
        let mut parts = scope.split('.');
        let module = parts.next().unwrap_or("");
        let action = parts.next().unwrap_or("");
        if module == "sensitive" {
            sensitive.push(action.to_owned());
        } else {
            let list = rights.entry(module.to_owned()).or_default();
            if let Some(action) = RoleAction::parse(action) {
                list.push(action);
            }
        }
    }
    (rights, sensitive)
}

fn sub_accounts_of(data: &Value) -> Option<Vec<String>> {
    text_list(data.get("subAccountIds"))
}

struct Credentials(Arc<Seams>);

#[async_trait]
impl CredentialLookup for Credentials {
    async fn find(&self, query: &SecretQuery) -> Result<Option<CredentialFound>, Error> {
        let seams = &self.0;
        let hash = query.secret_hash.as_str();
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Ok(None);
        }
        let found = seams
            .rows(
                "SELECT id, kind, data FROM platform_objects
           WHERE account_id = $1 AND kind IN ('key', 'app') AND deleted_at IS NULL
             AND (data->>'secretHash' = $2 OR data->>'credentialHash' = $2
                  OR (data->>'previousSecretHash' = $2 AND (data->>'previousValidUntil')::timestamptz > now()))",
                &[Param::from(query.account_id.as_str()), Param::from(hash)],
            )
            .await?;
        if found.len() != 1 {
            return Ok(None);
        }
        let row = &found[0];
        let data = row.value("data");
        let status = data.get("status").and_then(Value::as_str);
        if row.string("kind") == "key" {
            if status == Some("revoked") {
                return Ok(Some(CredentialFound::Ended(CredentialEnded { ended: KeyEnded::Revoked })));
            }
            if status == Some("active") && seams.expired(data.get("expiresAt")) {
                return Ok(Some(CredentialFound::Ended(CredentialEnded { ended: KeyEnded::Expired })));
            }
            if status != Some("active") || data.get("heldSince").is_some() {
                return Ok(None);
            }
        } else if status == Some("uninstalled") {
            return Ok(None);
        }
        let permission_version = seams.version_of(&query.account_id, data.get("cappedByRoleId")).await?;
        Ok(Some(CredentialFound::Live(Credential { app_id: row.string("id"), sub_account_ids: sub_accounts_of(&data), permission_version: permission_version.unwrap_or(1) })))
    }

    async fn find_client(&self, query: &ClientQuery) -> Option<Result<Option<Credential>, Error>> {
        Some(self.client(query).await)
    }
}

impl Credentials {
    async fn client(&self, query: &ClientQuery) -> Result<Option<Credential>, Error> {
        let seams = &self.0;
        let found = seams
            .rows(
                "SELECT a.id, a.data FROM platform_objects a
             JOIN platform_objects d ON d.kind = 'developer-app' AND d.deleted_at IS NULL AND d.data->>'clientId' = $2
              AND d.id::text = a.data->>'developerAppId'
              AND d.account_id = CASE WHEN a.data->>'kind' = 'marketplace' AND jsonb_typeof(a.data->'developerAccountId') = 'string'
                                      THEN (a.data->>'developerAccountId')::uuid ELSE a.account_id END
            WHERE a.account_id = $1 AND a.kind = 'app' AND a.deleted_at IS NULL AND a.data->>'status' IS DISTINCT FROM 'uninstalled'
            ORDER BY a.id",
                &[Param::from(query.account_id.as_str()), Param::from(query.client_id.as_str())],
            )
            .await?;
        if found.is_empty() {
            return Ok(None);
        }
        let brand_subs: BTreeSet<String> = seams
            .rows(
                "SELECT id FROM sub_accounts WHERE account_id = $1 AND brand_id = $2 AND deleted_at IS NULL",
                &[Param::from(query.account_id.as_str()), Param::from(query.brand_id.as_str())],
            )
            .await?
            .iter()
            .map(|r| r.string("id"))
            .collect();
        let apps: Vec<(String, Value)> = found.iter().map(|r| (r.string("id"), r.value("data"))).collect();
        let here: Vec<&(String, Value)> = apps
            .iter()
            .filter(|(_, data)| match data.get("subAccountIds") {
                Some(Value::Null) => true,
                other => text_list(other).is_some_and(|ids| ids.iter().any(|id| brand_subs.contains(id))),
            })
            .collect();
        let whole = here.iter().find(|(_, data)| data.get("subAccountIds") == Some(&Value::Null)).copied();
        let only = if here.len() == 1 { Some(here[0]) } else { None };
        let chosen = match &query.sub_account_id {
            None => only.or(whole),
            Some(sub) => here.iter().find(|(_, data)| text_list(data.get("subAccountIds")).is_some_and(|ids| ids.contains(sub))).copied().or(whole).or(only),
        };
        let Some((id, data)) = chosen else { return Ok(None) };
        let permission_version = seams.version_of(&query.account_id, data.get("cappedByRoleId")).await?;
        Ok(Some(Credential { app_id: id.clone(), sub_account_ids: sub_accounts_of(data), permission_version: permission_version.unwrap_or(1) }))
    }
}

struct Homes(Arc<Seams>);

#[async_trait]
impl KeyHomes for Homes {
    async fn of_key(&self, key: &str, sub_account_id: Option<&str>) -> Result<Option<String>, Error> {
        let found = self
            .0
            .rows(
                "SELECT account_id, data -> 'subAccountIds' AS subs FROM platform_objects
           WHERE kind = 'key' AND deleted_at IS NULL AND (data->>'secretHash' = $1 OR data->>'previousSecretHash' = $1)",
                &[Param::from(sha256_hex(key).as_str())],
            )
            .await?;
        let [row] = found.as_slice() else { return Ok(None) };
        let account_id = row.string("account_id");
        let brands = require_brands(&self.0.platform.seams)?;
        if let Some(named) = sub_account_id
            && let Some(host) = brands.app_host(&account_id, Some(named), true).await?
        {
            return Ok(Some(host));
        }
        let own = text_list(Some(&row.value("subs"))).unwrap_or_default();
        if own.is_empty() {
            return brands.app_host(&account_id, None, true).await;
        }
        for id in &own {
            if let Some(host) = brands.app_host(&account_id, Some(id), true).await? {
                return Ok(Some(host));
            }
        }
        Ok(None)
    }

    async fn of_sub_account(&self, id: &str) -> Result<Option<String>, Error> {
        if !uuid_shaped(id) {
            return Ok(None);
        }
        let found = self.0.rows("SELECT account_id FROM sub_accounts WHERE id = $1 AND deleted_at IS NULL", &[Param::from(id)]).await?;
        let Some(row) = found.first() else { return Ok(None) };
        require_brands(&self.0.platform.seams)?.app_host(&row.string("account_id"), Some(id), true).await
    }
}

struct Operators(Arc<Seams>);

#[async_trait]
impl Source<OperatorAccess> for Operators {
    async fn find(&self, tenant: &TenantContext) -> Result<Option<OperatorAccess>, Error> {
        let seams = &self.0;
        let found = seams
            .rows(
                "SELECT data FROM platform_objects
            WHERE account_id = $1 AND kind = 'operator-access' AND deleted_at IS NULL
              AND data->>'operatorId' = $2 AND data->>'status' IN ('approved', 'revoked')
            ORDER BY updated_at DESC, id DESC",
                &[Param::from(tenant.account_id.as_str()), Param::from(tenant.principal.id.as_str())],
            )
            .await?;
        let rows: Vec<Value> = found.iter().map(|r| r.value("data")).collect();
        let all: Vec<String> = if tenant.sub_account_id.is_none() {
            seams
                .rows("SELECT id FROM sub_accounts WHERE account_id = $1 AND deleted_at IS NULL", &[Param::from(tenant.account_id.as_str())])
                .await?
                .iter()
                .map(|r| r.string("id"))
                .collect()
        } else {
            Vec::new()
        };
        let ids = |data: &Value| text_list(data.get("subAccountIds")).unwrap_or_default();
        let whole = |data: &Value| {
            let held = ids(data);
            !all.is_empty() && all.iter().all(|id| held.contains(id))
        };
        let reaches = |data: &Value| match &tenant.sub_account_id {
            None => whole(data),
            Some(sub) => ids(data).contains(sub),
        };
        let status = |data: &Value| data.get("status").and_then(Value::as_str).map(str::to_owned);
        let live = rows.iter().find(|data| status(data).as_deref() == Some("approved") && reaches(data) && !seams.expired(data.get("expiresAt")));
        let Some(chosen) = live.or_else(|| rows.iter().find(|data| reaches(data))).or_else(|| rows.first()) else { return Ok(None) };
        Ok(Some(OperatorAccess {
            sub_account_ids: ids(chosen),
            covers_account: whole(chosen),
            mode: if chosen.get("scope").and_then(Value::as_str) == Some("read-write") { "change" } else { "read" }.to_owned(),
            expires_at: chosen.get("expiresAt").and_then(Value::as_str).and_then(js_date_parse).unwrap_or(i64::MAX),
            revoked: status(chosen).as_deref() == Some("revoked"),
            permission_version: 1,
        }))
    }
}

#[async_trait]
impl OperatorSource for Operators {
    async fn install_own(&self, account_id: &str) -> Result<bool, Error> {
        let found = self.0.rows("SELECT tenancy.install_account_id() = $1::uuid AS staff", &[Param::from(account_id)]).await?;
        Ok(found.first().and_then(|r| r.bool("staff")) == Some(true))
    }
}

struct Apps(Arc<Seams>);

#[async_trait]
impl Source<AppInstall> for Apps {
    async fn find(&self, tenant: &TenantContext) -> Result<Option<AppInstall>, Error> {
        let seams = &self.0;
        let moved_away = |approved_in: Option<&Value>| approved_in.is_some_and(|v| v.as_str() != Some(tenant.account_id.as_str()));
        if !uuid_shaped(&tenant.principal.id) {
            return Ok(None);
        }
        let found = seams
            .rows(
                "SELECT id, kind, data FROM platform_objects WHERE account_id = $1 AND id = $2 AND kind IN ('key', 'app') AND deleted_at IS NULL",
                &[Param::from(tenant.account_id.as_str()), Param::from(tenant.principal.id.as_str())],
            )
            .await?;
        let Some(row) = found.first() else { return Ok(None) };
        let id = row.string("id");
        let data = row.value("data");
        let sub = tenant.sub_account_id.as_deref();
        let capped = data.get("cappedByRoleId");
        let sub_accounts = match sub_accounts_of(&data) {
            Some(ids) => Covered::Only(ids),
            None => Covered::All,
        };
        let status = data.get("status").and_then(Value::as_str);
        if row.string("kind") == "key" {
            let approver = nullish_or(data.get("approvedBy"), data.get("createdBy"));
            let Some(installer_role) = seams.capping_role(&tenant.account_id, sub, capped, approver).await? else { return Ok(None) };
            let here = seams.place_role(&tenant.account_id, sub, capped, approver).await?;
            let rights = if data.get("kind").and_then(Value::as_str) == Some("master") { seams.every_right() } else { rights_of(data.get("rights")) };
            let kinds = text_list(data.get("sensitive")).unwrap_or_default();
            return Ok(Some(AppInstall {
                id,
                installer_role,
                place_role: here,
                scopes: rights,
                sensitive_tools: seams.sensitive_tools(&kinds),
                sensitive_kinds: Some(kinds),
                sub_accounts,
                expires_at: match data.get("expiresAt") {
                    Some(Value::Null) => None,
                    other => other.and_then(Value::as_str).and_then(js_date_parse),
                },
                revoked: status != Some("active") || data.get("heldSince").is_some() || moved_away(data.get("approvedIn")),
            }));
        }
        let approver = nullish_or(data.get("approvedBy"), data.get("installedBy"));
        let Some(installer_role) = seams.capping_role(&tenant.account_id, sub, capped, approver).await? else { return Ok(None) };
        let here = seams.place_role(&tenant.account_id, sub, capped, approver).await?;
        let (rights, sensitive) = from_scopes(&text_list(data.get("scopes")).unwrap_or_default());
        Ok(Some(AppInstall {
            id,
            installer_role,
            place_role: here,
            scopes: rights,
            sensitive_tools: seams.sensitive_tools(&sensitive),
            sensitive_kinds: Some(sensitive),
            sub_accounts,
            expires_at: None,
            revoked: status != Some("active") || moved_away(data.get("approvedIn")),
        }))
    }
}

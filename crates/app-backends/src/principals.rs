// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::identity::authenticate::SecretQuery;
use madops_base::identity::{ScopedCredential, ScopedCredentialLookup, ScopedHolder};
use madops_base::json::iso_ms;
use madops_base::permission::{AppInstall, Covered, MemberAccess, RoleRef, Source};
use madops_base::tenant::{PrincipalKind, TenantContext};
use madops_base::tool::RoleAction;
use regex::Regex;

use crate::tools::users::SESSION_TOOLS;

static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("a fixed pattern"));
static HASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{64}$").expect("a fixed pattern"));

pub struct Sessions(pub Platform);

#[async_trait]
impl ScopedCredentialLookup for Sessions {
    async fn find(&self, query: &SecretQuery) -> Result<Option<ScopedCredential>, Error> {
        if !HASH.is_match(&query.secret_hash) || !UUID.is_match(&query.account_id) || !UUID.is_match(&query.brand_id) {
            return Ok(None);
        }
        let params = vec![Param::from(query.account_id.as_str()), Param::from(query.brand_id.as_str()), Param::from(query.secret_hash.as_str()), Param::from(iso_ms(self.0.now()))];
        let rows = self
            .0
            .database
            .system(move |db| async move {
                Ok(db
                    .query(
                        "SELECT s.user_id, u.permission_version::text AS permission_version, s.sub_account_id, s.project_id, s.expires_at
             FROM app_backend_sessions s
             JOIN app_backend_users u ON u.sub_account_id = s.sub_account_id AND u.account_id = s.account_id AND u.id = s.user_id AND u.status = 'active'
             JOIN sub_accounts a ON a.id = s.sub_account_id AND a.account_id = s.account_id AND a.brand_id = $2 AND a.deleted_at IS NULL
             JOIN sites_projects p ON p.sub_account_id = s.sub_account_id AND p.account_id = s.account_id AND p.id = s.project_id
              AND p.live IS NOT NULL AND p.deleted_at IS NULL AND p.purged_at IS NULL
            WHERE s.account_id = $1 AND s.session_sha256 = $3 AND s.ended_at IS NULL AND s.expires_at > $4",
                        &params,
                    )
                    .await?)
            })
            .await?;
        let Some(row) = rows.first() else { return Ok(None) };
        Ok(Some(ScopedCredential {
            sub_account_id: row.string("sub_account_id"),
            tools: SESSION_TOOLS.iter().map(|t| (*t).to_owned()).collect(),
            object: row.string("project_id"),
            expires_at: row.ms("expires_at").unwrap_or(0),
            origin: None,
            holder: ScopedHolder::Member { member_id: row.string("user_id"), permission_version: row.i64("permission_version").unwrap_or(0) },
        }))
    }
}

pub struct Members(pub Platform);

#[async_trait]
impl Source<MemberAccess> for Members {
    async fn find(&self, tenant: &TenantContext) -> Result<Option<MemberAccess>, Error> {
        if tenant.principal.kind != PrincipalKind::Member || !UUID.is_match(&tenant.principal.id) {
            return Ok(None);
        }
        let params = vec![Param::from(tenant.account_id.as_str()), Param::from(tenant.principal.id.as_str())];
        let rows = self
            .0
            .database
            .system(move |db| async move {
                Ok(db.query("SELECT sub_account_id, status, permission_version::text AS permission_version FROM app_backend_users WHERE account_id = $1 AND id = $2", &params).await?)
            })
            .await?;
        let Some(row) = rows.first() else { return Ok(None) };
        Ok(Some(MemberAccess { sub_account_id: row.string("sub_account_id"), active: row.string("status") == "active", permission_version: row.i64("permission_version").unwrap_or(0) }))
    }
}

pub struct Apps(pub Platform);

#[async_trait]
impl Source<AppInstall> for Apps {
    async fn find(&self, tenant: &TenantContext) -> Result<Option<AppInstall>, Error> {
        if !UUID.is_match(&tenant.principal.id) {
            return Ok(None);
        }
        let params = vec![Param::from(tenant.account_id.as_str()), Param::from(tenant.principal.id.as_str())];
        let rows = self
            .0
            .database
            .system(move |db| async move {
                Ok(db
                    .query(
                        "SELECT b.app_id, b.sub_account_id, b.app_role,
                  (p.deleted_at IS NOT NULL OR p.purged_at IS NOT NULL) AS trashed
             FROM app_backends b JOIN sites_projects p ON p.sub_account_id = b.sub_account_id AND p.account_id = b.account_id AND p.id = b.project_id
            WHERE b.account_id = $1 AND b.app_id = $2",
                        &params,
                    )
                    .await?)
            })
            .await?;
        let Some(row) = rows.first() else { return Ok(None) };
        let role = row.value("app_role");
        if role.is_null() {
            return Ok(None);
        }
        let Ok(installer_role) = serde_json::from_value::<RoleRef>(role.clone()) else {
            return Err(Error::other(format!("app {} holds a role of another shape: {role}", row.string("app_id"))));
        };
        Ok(Some(AppInstall {
            id: row.string("app_id"),
            installer_role,
            place_role: None,
            scopes: BTreeMap::from([("sites".to_owned(), vec![RoleAction::View, RoleAction::Create])]),
            sensitive_tools: Vec::new(),
            sensitive_kinds: None,
            sub_accounts: Covered::Only(vec![row.string("sub_account_id")]),
            expires_at: None,
            revoked: row.bool("trashed").unwrap_or(false),
        }))
    }
}

pub fn provide(platform: &Platform) {
    platform.seams.add::<dyn ScopedCredentialLookup>(Arc::new(Sessions(platform.clone())));
    platform.seams.add::<dyn Source<MemberAccess>>(Arc::new(Members(platform.clone())));
    platform.seams.add::<dyn Source<AppInstall>>(Arc::new(Apps(platform.clone())));
}

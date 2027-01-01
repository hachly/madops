// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, OnceLock};

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::error::Error;
use madops_base::json::js_cmp;
use madops_base::params;
use madops_base::permission::{AppInstall, Covered, RoleRef, Source};
use madops_base::seams::declared::brands::brands;
use madops_base::seams::declared::sites::RepositoryShape;
use madops_base::seams::networks::{SignIn, SignInConfirmation, SignInOptions, create_sign_in};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::RoleAction;
use regex::Regex;
use serde_json::Value;

use crate::format::{FileKind, Files, MANIFEST_FILE, file_kind, manifest_of, visible_file};

pub const GIT_CALLBACK_PATH: &str = "/sites/git/callback";

pub struct ProjectShape;

impl RepositoryShape for ProjectShape {
    fn holds(&self, path: &str) -> bool {
        path == MANIFEST_FILE || (visible_file(path) && file_kind(path).is_some())
    }

    fn bytes(&self, path: &str) -> bool {
        file_kind(path) == Some(FileKind::Asset)
    }
}

pub const PROJECT_SHAPE: ProjectShape = ProjectShape;

pub fn repository_files(files: &Files) -> Files {
    let mut out: Files = files.iter().filter(|(path, _)| visible_file(path)).map(|(path, content)| (path.clone(), content.clone())).collect();
    out.insert(MANIFEST_FILE.to_owned(), Value::String(manifest_of(files)));
    out
}

pub fn text_files(files: &Files) -> impl Iterator<Item = (String, String)> + '_ {
    files.iter().map(|(path, content)| (path.clone(), content.as_str().unwrap_or("").to_owned()))
}

pub fn files_of(files: Vec<(String, String)>) -> Files {
    files.into_iter().map(|(path, content)| (path, Value::String(content))).collect()
}

pub fn merge_files(base: &Files, ours: &Files, theirs: &Files) -> (Files, Vec<String>) {
    let mut paths: Vec<&String> = Vec::new();
    for path in base.keys().chain(ours.keys()).chain(theirs.keys()) {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    let mut merged = Files::new();
    let mut conflicts: Vec<String> = Vec::new();
    for path in paths {
        let (b, o, t) = (base.get(path), ours.get(path), theirs.get(path));
        let mut pick = t;
        if o == t || t == b {
            pick = o;
        } else if o != b {
            conflicts.push(path.clone());
        }
        if let Some(pick) = pick {
            merged.insert(path.clone(), pick.clone());
        }
    }
    conflicts.sort_by(|a, b| js_cmp(a, b));
    (merged, conflicts)
}

pub fn connection_ref(repository: &str, branch: &str) -> String {
    format!("{repository}@{branch}")
}

static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("uuid"));

const LINK_APP_SQL: &str = "SELECT l.sub_account_id::text, l.status, l.publish_on_push, r.built_in, r.role_id::text
           FROM sites_git_links l
           LEFT JOIN users u ON u.id = l.linked_by AND u.deactivated_at IS NULL
           LEFT JOIN LATERAL (
             SELECT built_in, role_id FROM (
               SELECT built_in, role_id, 0 AS rank FROM sub_account_user_roles WHERE account_id = l.account_id AND sub_account_id = l.sub_account_id AND user_id = l.linked_by
               UNION ALL
               SELECT built_in, role_id, 1 AS rank FROM account_user_roles WHERE account_id = l.account_id AND user_id = l.linked_by
             ) x WHERE u.id IS NOT NULL ORDER BY rank LIMIT 1
           ) r ON true
          WHERE l.account_id = $1 AND l.app_id = $2";

pub struct LinkApps {
    pub platform: Platform,
}

#[async_trait]
impl Source<AppInstall> for LinkApps {
    async fn find(&self, tenant: &TenantContext) -> Result<Option<AppInstall>, Error> {
        if tenant.principal.kind != PrincipalKind::App || !UUID.is_match(&tenant.principal.id) || !UUID.is_match(&tenant.account_id) {
            return Ok(None);
        }
        let (account, app) = (tenant.account_id.clone(), tenant.principal.id.clone());
        let rows = self.platform.database.system(move |db| async move { Ok(db.query(LINK_APP_SQL, params![&account, &app]).await?) }).await?;
        let Some(row) = rows.first() else { return Ok(None) };
        let role = match (row.str("role_id"), row.str("built_in")) {
            (Some(role_id), _) => Some(RoleRef::RoleId(role_id)),
            (None, Some(built_in)) if matches!(built_in.as_str(), "owner" | "admin" | "user") => Some(RoleRef::BuiltIn(built_in)),
            _ => None,
        };
        let publishing = row.bool("publish_on_push").unwrap_or(false);
        let actions = if publishing { vec![RoleAction::View, RoleAction::Edit, RoleAction::Publish] } else { vec![RoleAction::View, RoleAction::Edit] };
        Ok(Some(AppInstall {
            id: tenant.principal.id.clone(),
            installer_role: role.clone().unwrap_or_else(|| RoleRef::BuiltIn("user".to_owned())),
            place_role: None,
            scopes: BTreeMap::from([("sites".to_owned(), actions)]),
            sensitive_tools: Vec::new(),
            sensitive_kinds: None,
            sub_accounts: Covered::Only(vec![row.string("sub_account_id")]),
            expires_at: None,
            revoked: row.string("status") != "linked" || role.is_none(),
        }))
    }
}

pub fn app_tenant(account_id: &str, sub_account_id: &str, app_id: &str) -> TenantContext {
    TenantContext {
        account_id: account_id.to_owned(),
        sub_account_id: Some(sub_account_id.to_owned()),
        principal: Principal { kind: PrincipalKind::App, id: app_id.to_owned(), on_behalf_of: None },
        permission_version: 1,
        brand_id: None,
        staff_mcp: false,
        workflow_contact_copy: None,
        talking_to: None,
        answering: None,
        contact_proven: None,
        started_on: None,
        limited_to: None,
        work: None,
        caused_at: None,
    }
}

pub async fn link_stands(platform: &Platform, account_id: &str, sub_account_id: &str, app_id: &str) -> Result<bool, Error> {
    let apps = LinkApps { platform: platform.clone() };
    let found = apps.find(&app_tenant(account_id, sub_account_id, app_id)).await?;
    Ok(found.is_some_and(|app| !app.revoked))
}

pub fn link_apps(platform: &Platform) -> Arc<dyn Source<AppInstall>> {
    Arc::new(LinkApps { platform: platform.clone() })
}

static PLATFORM: OnceLock<Platform> = OnceLock::new();
static SIGN_IN: OnceLock<Arc<dyn SignIn>> = OnceLock::new();

pub fn set_platform(platform: &Platform) {
    let _ = PLATFORM.set(platform.clone());
}

pub fn platform_of() -> Option<&'static Platform> {
    PLATFORM.get()
}

fn sign_in_confirmation(platform: &Platform) -> Option<SignInConfirmation> {
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        return Some(Arc::new(move |ask| {
            let bridge = bridge.clone();
            Box::pin(async move { madops_base::harness::bridged(bridge.as_ref(), "fakes/git/confirmation", &ask).await })
        }));
    }
    brands(&platform.seams).map(|b| b.sign_in_confirmation())
}

pub fn sign_in_of(platform: &Platform) -> Result<Arc<dyn SignIn>, Error> {
    if let Some(made) = SIGN_IN.get() {
        return Ok(made.clone());
    }
    let options = SignInOptions {
        key: platform.key("git-sign-in")?.to_vec(),
        hook_base: platform.settings()?.hook_base.clone(),
        clock: platform.clock.clone(),
        purpose: Some("git".to_owned()),
        path: Some(GIT_CALLBACK_PATH.to_owned()),
        result_key: None,
        confirmation: sign_in_confirmation(platform),
    };
    let made = create_sign_in(&platform.seams, options)?;
    Ok(SIGN_IN.get_or_init(|| made).clone())
}

pub fn git_sign_in(ctx: &madops_base::context::Ctx) -> Result<Arc<dyn SignIn>, Error> {
    sign_in_of(&crate::deps::deps(ctx)?.platform)
}

pub async fn callback(platform: &Platform, request: madops_base::front::Incoming) -> madops_base::front::Answer {
    let sign_in = match sign_in_of(platform) {
        Ok(sign_in) => sign_in,
        Err(error) => return axum::response::IntoResponse::into_response((axum::http::StatusCode::INTERNAL_SERVER_ERROR, error.to_string())),
    };
    let mut built = axum::http::Request::builder().method(request.method.clone()).uri(request.url.as_str());
    for (name, value) in &request.headers {
        built = built.header(name, value);
    }
    let body = request.body.clone().map(axum::body::Body::from).unwrap_or_else(axum::body::Body::empty);
    match built.body(body) {
        Ok(asked) => sign_in.callback(asked).await,
        Err(error) => axum::response::IntoResponse::into_response((axum::http::StatusCode::BAD_REQUEST, error.to_string())),
    }
}

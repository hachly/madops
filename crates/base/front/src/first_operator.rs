// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base_core::context::CallResult;
use madops_base_core::db::Database;
use madops_base_core::error::{Error, ErrorCode};
use madops_base_core::tenant::TenantContext;
use madops_base_core::tool::Surface;
use madops_base_runtime::CallOptions;
use regex::Regex;
use serde_json::{Value, json};

use crate::compose::Composed;
use crate::config::Config;
use crate::install::ensure_install;

pub const FIRST_OPERATOR_PRINCIPAL: &str = "install-first-operator";

static KEY_SHA256: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9a-f]{64}$").expect("key digest"));

fn trimmed(value: Option<&str>) -> String {
    crate::log::js_trim(value.unwrap_or("")).to_owned()
}

pub async fn first_operator(composed: &Composed, config: &Config) -> Result<Value, Error> {
    let email = trimmed(config.env("MADOS_FIRST_OPERATOR_EMAIL")).to_lowercase();
    if email.is_empty() {
        return Ok(json!({ "outcome": "skipped" }));
    }
    let key_sha256 = trimmed(config.env("MADOS_FIRST_OPERATOR_KEY_SHA256")).to_lowercase();
    if !KEY_SHA256.is_match(&key_sha256) {
        return Err(Error::other("first operator: MADOS_FIRST_OPERATOR_KEY_SHA256 must be the SHA-256 (64 hex digits) of a key you made, given with MADOS_FIRST_OPERATOR_EMAIL"));
    }
    let host = trimmed(config.app_hosts.first().map(String::as_str)).to_lowercase();
    if host.is_empty() {
        return Err(Error::other("first operator: MADOS_APP_HOSTS names no host for the install's own Account"));
    }
    let staff = {
        let db = Database::borrow(&composed.platform.database.migrator).await?;
        db.query("SELECT 1 FROM users u JOIN accounts a ON a.id = u.account_id WHERE a.kind = 'install' AND u.deactivated_at IS NULL LIMIT 1", &[]).await?
    };
    if !staff.is_empty() {
        return Ok(json!({ "outcome": "closed", "host": host }));
    }
    let install = ensure_install(composed, &host).await?;
    let tenant: TenantContext = serde_json::from_value(json!({
        "accountId": install.account_id,
        "subAccountId": null,
        "brandId": install.brand_id,
        "principal": { "kind": "operator", "id": FIRST_OPERATOR_PRINCIPAL },
        "permissionVersion": 1,
    }))
    .map_err(|e| Error::other(e.to_string()))?;
    let mut options = CallOptions::new(tenant, Surface::Rest);
    options.operation_id = Some(Value::String(uuid::Uuid::new_v4().to_string()));
    match composed.platform.runtime().run("operators.invite", json!({ "email": email, "keySha256": key_sha256 }), options).await {
        CallResult::Ok { .. } => Ok(json!({ "outcome": "invited", "host": host })),
        CallResult::Err(error) if error.code == ErrorCode::Forbidden => Ok(json!({ "outcome": "closed", "host": host })),
        CallResult::Err(error) => Err(Error::other(format!("first operator: operators.invite answered {}: {}", error.code.as_str(), error.message))),
    }
}

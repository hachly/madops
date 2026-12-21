// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use madops_base_core::error::Error;
use serde_json::{Map, Value, json};

use super::client::{Extra, Fail, NO_EXTRA, ZitadelClient, instance_domain, instance_host};
use super::lock::SignInLock;
use crate::crypto::{hex, random_bytes, sha256_hex};
use crate::hosts::{ClientSurface, HostClient, HostClients, HostKind};

pub const LOCKOUT_AFTER: i64 = 5;
pub const STAFF_PROJECT: &str = "staffproject";
pub const PORTAL_PROJECT: &str = "portalproject";
pub const CALLBACK_PATH: &str = "/sign-in/callback";
pub const CLI_REDIRECT: &str = "http://127.0.0.1/callback";
pub const MCP_CALLBACK_PATH: &str = "/oauth/mcp/callback";

fn hashed(text: &str, length: usize) -> String {
    sha256_hex(text)[..length].to_owned()
}

pub fn portal_org_id(portal_id: &str) -> String {
    format!("portal{}", hashed(&portal_id.to_lowercase(), 32))
}

pub fn application_id(host: &str, surface: &str) -> String {
    format!("{surface}{}", hashed(host, 40))
}

fn mcp_application_id(host: &str, key: &str) -> String {
    format!("mcp{}", hashed(&format!("{host}\n{key}"), 40))
}

fn mcp_application_name(host: &str, key: &str) -> String {
    format!("mcp {host} {}", hashed(key, 24))
}

pub fn oidc_lifetimes() -> Value {
    json!({
        "accessTokenLifetime": "3600s",
        "idTokenLifetime": "3600s",
        "refreshTokenIdleExpiration": format!("{}s", 30 * 24 * 3600),
        "refreshTokenExpiration": format!("{}s", 90 * 24 * 3600),
    })
}

pub fn idempotent(step: Result<Value, Fail>) -> Result<(), Fail> {
    match step {
        Ok(_) => Ok(()),
        Err(Fail::Zitadel(error)) if error.already_exists() || error.unchanged() => Ok(()),
        Err(other) => Err(other),
    }
}

pub fn gone(step: Result<Value, Fail>) -> Result<(), Fail> {
    match step {
        Ok(_) => Ok(()),
        Err(Fail::Zitadel(error)) if error.not_found() || error.status == 400 => Ok(()),
        Err(other) => Err(other),
    }
}

fn org(org: &str) -> Extra<'_> {
    Extra { org: Some(org), public_host: None }
}

fn listed(answer: &Value) -> Vec<Value> {
    answer.get("result").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn text_at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a str> {
    path.iter().try_fold(value, |at, key| at.get(*key))?.as_str()
}

fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => madops_base_core::json::stringify(&Value::Number(number.clone())),
        Value::Array(_) | Value::Object(_) => "[object Object]".to_owned(),
    }
}

#[async_trait]
pub trait SignInHosts: Send + Sync {
    async fn add(&self, account_id: &str, host: &str, kind: HostKind) -> Result<HostClients, Error>;
    async fn remove(&self, account_id: &str, host: &str) -> Result<(), Error>;
}

#[async_trait]
pub trait Instances: SignInHosts {
    async fn ensure(&self, account_id: &str) -> Result<String, Fail>;
    async fn staff_org(&self, account_id: &str) -> Result<String, Fail>;
    async fn portal_org(&self, account_id: &str, portal_id: &str) -> Result<String, Fail>;
    async fn mcp_client(&self, account_id: &str, host: &str, key: &str) -> Result<String, Fail>;
    async fn remove_mcp_client(&self, account_id: &str, host: &str, key: &str) -> Result<(), Fail>;
}

pub struct ZitadelInstances {
    zitadel: Arc<ZitadelClient>,
    lock: SignInLock,
    ids: Mutex<HashMap<String, String>>,
    staff_orgs: Mutex<HashMap<String, String>>,
    ready: Mutex<HashSet<String>>,
    portals: Mutex<HashSet<String>>,
}

fn held<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn zitadel_instances(zitadel: Arc<ZitadelClient>, lock: SignInLock) -> ZitadelInstances {
    ZitadelInstances {
        zitadel,
        lock,
        ids: Mutex::new(HashMap::new()),
        staff_orgs: Mutex::new(HashMap::new()),
        ready: Mutex::new(HashSet::new()),
        portals: Mutex::new(HashSet::new()),
    }
}

const KEEP: [&str; 11] = [
    "passwordlessType",
    "defaultRedirectUri",
    "passwordCheckLifetime",
    "externalLoginCheckLifetime",
    "mfaInitSkipLifetime",
    "secondFactorCheckLifetime",
    "multiFactorCheckLifetime",
    "allowDomainDiscovery",
    "disableLoginWithEmail",
    "disableLoginWithPhone",
    "forceMfaLocalOnly",
];

impl ZitadelInstances {
    async fn find_instance(&self, account_id: &str) -> Result<Option<String>, Fail> {
        let found = self
            .zitadel
            .call(None, "POST", "/system/v1/instances/_search", Some(&json!({ "queries": [{ "domainQuery": { "domains": [instance_host(account_id)] } }] })), NO_EXTRA)
            .await?;
        Ok(listed(&found).first().and_then(|r| r.get("id")).and_then(Value::as_str).map(str::to_owned))
    }

    async fn opaque_org_domain(&self, host: &str, org_id: &str) -> Result<(), Fail> {
        let domain = format!("o{org_id}.invalid");
        idempotent(self.zitadel.call(Some(host), "POST", "/management/v1/orgs/me/domains", Some(&json!({ "domain": domain })), org(org_id)).await)?;
        idempotent(self.zitadel.call(Some(host), "POST", &format!("/management/v1/orgs/me/domains/{domain}/_set_primary"), Some(&json!({})), org(org_id)).await)?;
        let answer = self.zitadel.call(Some(host), "POST", "/management/v1/orgs/me/domains/_search", Some(&json!({})), org(org_id)).await?;
        for other in listed(&answer) {
            let name = other.get("domainName").cloned().unwrap_or(Value::Null);
            if name.as_str() != Some(domain.as_str()) {
                let path = format!("/management/v1/orgs/me/domains/{}", urlencoding_component(&js_string(&name)));
                gone(self.zitadel.call(Some(host), "DELETE", &path, None, org(org_id)).await)?;
            }
        }
        Ok(())
    }

    async fn configure(&self, account_id: &str) -> Result<(), Fail> {
        let at = instance_host(account_id);
        let org_id = self.staff_org(account_id).await?;
        let z = &self.zitadel;
        idempotent(
            z.call(
                Some(&at),
                "PUT",
                "/admin/v1/policies/domain",
                Some(&json!({ "userLoginMustBeDomain": true, "validateOrgDomains": false, "smtpSenderAddressMatchesInstanceDomain": false })),
                NO_EXTRA,
            )
            .await,
        )?;
        let answer = z.call(Some(&at), "GET", "/admin/v1/policies/login", None, NO_EXTRA).await?;
        let current = match answer.get("policy") {
            Some(Value::Object(current)) => current.clone(),
            Some(Value::Array(_)) => Map::new(),
            other => {
                let shown = other.map_or_else(|| "undefined".to_owned(), js_string);
                return Err(Fail::other(format!("Cannot use 'in' operator to search for 'passwordlessType' in {shown}")));
            }
        };
        let mut policy = Map::new();
        for key in KEEP {
            if let Some(value) = current.get(key) {
                policy.insert(key.to_owned(), value.clone());
            }
        }
        for (key, value) in [
            ("allowUsernamePassword", true),
            ("allowExternalIdp", true),
            ("allowRegister", false),
            ("forceMfa", false),
            ("ignoreUnknownUsernames", true),
            ("hidePasswordReset", true),
        ] {
            policy.insert(key.to_owned(), Value::Bool(value));
        }
        idempotent(z.call(Some(&at), "PUT", "/admin/v1/policies/login", Some(&Value::Object(policy)), NO_EXTRA).await)?;
        idempotent(z.call(Some(&at), "PUT", "/admin/v1/policies/password/lockout", Some(&json!({ "maxPasswordAttempts": 0, "maxOtpAttempts": LOCKOUT_AFTER })), NO_EXTRA).await)?;
        idempotent(
            z.call(
                Some(&at),
                "PUT",
                "/admin/v1/policies/password/complexity",
                Some(&json!({ "minLength": 8, "hasUppercase": false, "hasLowercase": false, "hasNumber": false, "hasSymbol": false })),
                NO_EXTRA,
            )
            .await,
        )?;
        idempotent(z.call(Some(&at), "PUT", "/admin/v1/settings/oidc", Some(&oidc_lifetimes()), NO_EXTRA).await)?;
        self.opaque_org_domain(&at, &org_id).await?;
        for (project_id, name) in [(STAFF_PROJECT, "Staff"), (PORTAL_PROJECT, "Client portals")] {
            idempotent(
                z.rpc(
                    &at,
                    "zitadel.project.v2.ProjectService/CreateProject",
                    &json!({ "organizationId": org_id, "projectId": project_id, "name": name, "projectRoleAssertion": false, "authorizationRequired": false, "projectAccessRequired": true }),
                )
                .await,
            )?;
        }
        Ok(())
    }

    async fn ensure_now(&self, account_id: &str) -> Result<String, Fail> {
        let known = held(&self.ids).get(account_id).cloned();
        let id = match known {
            Some(id) => Some(id),
            None => self.find_instance(account_id).await?,
        };
        let id = match id {
            Some(id) => id,
            None => {
                let made = self
                    .zitadel
                    .call(
                        None,
                        "POST",
                        "/system/v1/instances/_create",
                        Some(&json!({
                            "instanceName": account_id,
                            "firstOrgName": "Staff",
                            "customDomain": instance_host(account_id),
                            "defaultLanguage": "en",
                            "machine": { "userName": "provisioner", "name": "provisioner" },
                        })),
                        NO_EXTRA,
                    )
                    .await?;
                made.get("instanceId").map(js_string).unwrap_or_else(|| "undefined".to_owned())
            }
        };
        held(&self.ids).insert(account_id.to_owned(), id.clone());
        if !held(&self.ready).contains(account_id) {
            let mut attempt: u64 = 0;
            loop {
                match self.configure(account_id).await {
                    Ok(()) => break,
                    Err(fail) => {
                        let settling = fail.zitadel().is_some_and(|e| e.status >= 500 || e.not_found());
                        if !settling || attempt >= 20 {
                            return Err(fail);
                        }
                        tokio::time::sleep(Duration::from_millis(250 * (attempt + 1).min(4))).await;
                    }
                }
                attempt += 1;
            }
            held(&self.ready).insert(account_id.to_owned());
        }
        Ok(id)
    }

    async fn client(&self, account_id: &str, host: &str, surface: ClientSurface, mcp: Option<&str>) -> Result<HostClient, Fail> {
        let at = instance_host(account_id);
        let project_id = if surface == ClientSurface::Portal { PORTAL_PROJECT } else { STAFF_PROJECT };
        let id = match mcp {
            None => application_id(host, surface.as_str()),
            Some(key) => mcp_application_id(host, key),
        };
        let native = surface == ClientSurface::Cli;
        let redirect_uris = if mcp.is_some() {
            vec![format!("https://{host}{MCP_CALLBACK_PATH}")]
        } else if native {
            vec![CLI_REDIRECT.to_owned()]
        } else {
            vec![format!("https://{host}{CALLBACK_PATH}")]
        };
        let post_logout: Vec<String> = if native || mcp.is_some() { vec![] } else { vec![format!("https://{host}/")] };
        let mut grants = vec!["OIDC_GRANT_TYPE_AUTHORIZATION_CODE", "OIDC_GRANT_TYPE_REFRESH_TOKEN"];
        if native {
            grants.push("OIDC_GRANT_TYPE_DEVICE_CODE");
        }
        let oidc = json!({
            "redirectUris": redirect_uris,
            "postLogoutRedirectUris": post_logout,
            "responseTypes": ["OIDC_RESPONSE_TYPE_CODE"],
            "grantTypes": grants,
            "applicationType": if native { "OIDC_APP_TYPE_NATIVE" } else { "OIDC_APP_TYPE_USER_AGENT" },
            "authMethodType": "OIDC_AUTH_METHOD_TYPE_NONE",
            "accessTokenType": "OIDC_TOKEN_TYPE_JWT",
        });
        let name = match mcp {
            None => format!("{} {host}", surface.as_str()),
            Some(key) => mcp_application_name(host, key),
        };
        let create = |application_id: String| {
            let body = json!({ "projectId": project_id, "applicationId": application_id, "name": name, "oidcConfiguration": oidc });
            let at = at.clone();
            async move {
                match self.zitadel.rpc(&at, "zitadel.application.v2.ApplicationService/CreateApplication", &body).await {
                    Ok(made) => Ok(text_at(&made, &["oidcConfiguration", "clientId"]).map(str::to_owned)),
                    Err(Fail::Zitadel(error)) if error.already_exists() => Ok(None),
                    Err(other) => Err(other),
                }
            }
        };
        let mut client_id = create(id.clone()).await?;
        if client_id.is_none() {
            match self.zitadel.rpc(&at, "zitadel.application.v2.ApplicationService/GetApplication", &json!({ "applicationId": id })).await {
                Ok(found) => client_id = text_at(&found, &["application", "oidcConfiguration", "clientId"]).map(str::to_owned),
                Err(Fail::Zitadel(error)) if error.not_found() => {}
                Err(other) => return Err(other),
            }
        }
        if client_id.is_none() {
            let staff = self.staff_org(account_id).await?;
            let answer = self
                .zitadel
                .call(
                    Some(&at),
                    "POST",
                    &format!("/management/v1/projects/{project_id}/apps/_search"),
                    Some(&json!({ "queries": [{ "nameQuery": { "name": name, "method": "TEXT_QUERY_METHOD_EQUALS" } }] })),
                    org(&staff),
                )
                .await?;
            let found = listed(&answer).into_iter().find(|a| a.get("name").and_then(Value::as_str) == Some(name.as_str()));
            client_id = match found.as_ref().and_then(|a| text_at(a, &["oidcConfig", "clientId"])) {
                Some(found) => Some(found.to_owned()),
                None => create(format!("{id}r{}", hex(&random_bytes(6)))).await?,
            };
        }
        let Some(client_id) = client_id else {
            return Err(Fail::other(format!("Zitadel gave no client id for the {} client on {host}", surface.as_str())));
        };
        Ok(HostClient { surface, client_id, audience: project_id.to_owned() })
    }

    async fn add_host(&self, account_id: &str, host: &str, kind: HostKind) -> Result<HostClients, Fail> {
        let id = self.ensure(account_id).await?;
        let domain = instance_domain(host);
        if let Err(fail) = self.zitadel.call(None, "POST", &format!("/system/v1/instances/{id}/domains"), Some(&json!({ "domain": domain })), NO_EXTRA).await {
            if !fail.zitadel().is_some_and(super::client::ZitadelError::already_exists) {
                return Err(fail);
            }
            let holder = self
                .zitadel
                .call(None, "POST", "/system/v1/instances/_search", Some(&json!({ "queries": [{ "domainQuery": { "domains": [domain] } }] })), NO_EXTRA)
                .await?;
            if listed(&holder).first().and_then(|r| r.get("id")).and_then(Value::as_str) != Some(id.as_str()) {
                return Err(Fail::other(format!("{host} already answers for another Account's sign-in")));
            }
        }
        if kind == HostKind::Portal {
            return Ok(vec![self.client(account_id, host, ClientSurface::Portal, None).await?]);
        }
        Ok(vec![self.client(account_id, host, ClientSurface::Web, None).await?, self.client(account_id, host, ClientSurface::Cli, None).await?])
    }

    async fn search_apps(&self, at: &str, project_id: &str, name: &str, method: &str, org_id: &str) -> Result<Vec<Value>, Fail> {
        let answer = self
            .zitadel
            .call(
                Some(at),
                "POST",
                &format!("/management/v1/projects/{project_id}/apps/_search"),
                Some(&json!({ "queries": [{ "nameQuery": { "name": name, "method": method } }] })),
                org(org_id),
            )
            .await?;
        Ok(listed(&answer))
    }

    async fn delete_apps(&self, at: &str, project_id: &str, app_ids: Vec<String>) -> Result<(), Fail> {
        for app_id in app_ids {
            gone(self.zitadel.rpc(at, "zitadel.application.v2.ApplicationService/DeleteApplication", &json!({ "projectId": project_id, "applicationId": app_id })).await)?;
        }
        Ok(())
    }

    async fn remove_host(&self, account_id: &str, host: &str) -> Result<(), Fail> {
        let known = held(&self.ids).get(account_id).cloned();
        let id = match known {
            Some(id) => id,
            None => match self.find_instance(account_id).await? {
                Some(id) => id,
                None => return Ok(()),
            },
        };
        let at = instance_host(account_id);
        let org_id = self.staff_org(account_id).await?;
        for surface in [ClientSurface::Web, ClientSurface::Cli, ClientSurface::Portal] {
            let project_id = if surface == ClientSurface::Portal { PORTAL_PROJECT } else { STAFF_PROJECT };
            let name = format!("{} {host}", surface.as_str());
            let found = self.search_apps(&at, project_id, &name, "TEXT_QUERY_METHOD_EQUALS", &org_id).await?;
            let mut app_ids = vec![application_id(host, surface.as_str())];
            for app in found {
                if app.get("name").and_then(Value::as_str) == Some(name.as_str()) {
                    push_unique(&mut app_ids, app.get("id").map(js_string).unwrap_or_else(|| "undefined".to_owned()));
                }
            }
            self.delete_apps(&at, project_id, app_ids).await?;
        }
        let prefix = format!("mcp {host} ");
        let assistants = self.search_apps(&at, STAFF_PROJECT, &prefix, "TEXT_QUERY_METHOD_STARTS_WITH", &org_id).await?;
        for app in assistants {
            if app.get("name").and_then(Value::as_str).is_some_and(|n| n.starts_with(&prefix)) {
                let app_id = app.get("id").map(js_string).unwrap_or_else(|| "undefined".to_owned());
                gone(self.zitadel.rpc(&at, "zitadel.application.v2.ApplicationService/DeleteApplication", &json!({ "projectId": STAFF_PROJECT, "applicationId": app_id })).await)?;
            }
        }
        let path = format!("/system/v1/instances/{id}/domains/{}", urlencoding_component(&instance_domain(host)));
        gone(self.zitadel.call(None, "DELETE", &path, None, NO_EXTRA).await)
    }
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}

pub fn urlencoding_component(text: &str) -> String {
    const KEEP: &[u8] = b"-_.!~*'()";
    let mut out = String::new();
    for byte in text.as_bytes() {
        if byte.is_ascii_alphanumeric() || KEEP.contains(byte) {
            out.push(char::from(*byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[async_trait]
impl Instances for ZitadelInstances {
    async fn ensure(&self, account_id: &str) -> Result<String, Fail> {
        if let Some(known) = held(&self.ids).get(account_id).cloned().filter(|k| !k.is_empty()) {
            if held(&self.ready).contains(account_id) {
                return Ok(known);
            }
        }
        self.lock.run(&format!("zitadel-instance:{account_id}"), || self.ensure_now(account_id)).await
    }

    async fn staff_org(&self, account_id: &str) -> Result<String, Fail> {
        if let Some(known) = held(&self.staff_orgs).get(account_id).cloned() {
            return Ok(known);
        }
        let mut attempt = 0;
        loop {
            match self.zitadel.call(Some(&instance_host(account_id)), "GET", "/admin/v1/orgs/default", None, NO_EXTRA).await {
                Ok(answer) => {
                    let Some(id) = answer.get("org").and_then(|o| o.get("id")) else {
                        return Err(Fail::other("Cannot read properties of undefined (reading 'id')"));
                    };
                    let id = js_string(id);
                    held(&self.staff_orgs).insert(account_id.to_owned(), id.clone());
                    return Ok(id);
                }
                Err(fail) => {
                    if !fail.zitadel().is_some_and(super::client::ZitadelError::not_found) || attempt >= 40 {
                        return Err(fail);
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
            attempt += 1;
        }
    }

    async fn portal_org(&self, account_id: &str, portal_id: &str) -> Result<String, Fail> {
        let org_id = portal_org_id(portal_id);
        if held(&self.portals).contains(&org_id) {
            return Ok(org_id);
        }
        self.ensure(account_id).await?;
        let at = instance_host(account_id);
        idempotent(self.zitadel.call(Some(&at), "POST", "/v2/organizations", Some(&json!({ "name": format!("Portal {}", hashed(portal_id, 12)), "organizationId": org_id })), NO_EXTRA).await)?;
        self.opaque_org_domain(&at, &org_id).await?;
        idempotent(self.zitadel.rpc(&at, "zitadel.project.v2.ProjectService/CreateProjectGrant", &json!({ "projectId": PORTAL_PROJECT, "grantedOrganizationId": org_id })).await)?;
        held(&self.portals).insert(org_id.clone());
        Ok(org_id)
    }

    async fn mcp_client(&self, account_id: &str, host: &str, key: &str) -> Result<String, Fail> {
        self.ensure(account_id).await?;
        Ok(self.client(account_id, host, ClientSurface::Web, Some(key)).await?.client_id)
    }

    async fn remove_mcp_client(&self, account_id: &str, host: &str, key: &str) -> Result<(), Fail> {
        let at = instance_host(account_id);
        let name = mcp_application_name(host, key);
        let org_id = self.staff_org(account_id).await?;
        let found = self.search_apps(&at, STAFF_PROJECT, &name, "TEXT_QUERY_METHOD_EQUALS", &org_id).await?;
        let mut app_ids = vec![mcp_application_id(host, key)];
        for app in found {
            if app.get("name").and_then(Value::as_str) == Some(name.as_str()) {
                push_unique(&mut app_ids, app.get("id").map(js_string).unwrap_or_else(|| "undefined".to_owned()));
            }
        }
        self.delete_apps(&at, STAFF_PROJECT, app_ids).await
    }
}

#[async_trait]
impl SignInHosts for ZitadelInstances {
    async fn add(&self, account_id: &str, host: &str, kind: HostKind) -> Result<HostClients, Error> {
        Ok(self.add_host(account_id, host, kind).await?)
    }

    async fn remove(&self, account_id: &str, host: &str) -> Result<(), Error> {
        Ok(self.remove_host(account_id, host).await?)
    }
}

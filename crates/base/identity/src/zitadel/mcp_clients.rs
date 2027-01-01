// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use madops_base_core::clock::SharedClock;
use madops_base_core::db::{Database, Param, Row};
use madops_base_core::error::Error;
use madops_base_core::params;
use regex::Regex;
use reqwest::Url;
use serde_json::{Map, Value, json};

use super::client::Fail;
pub use super::instances::MCP_CALLBACK_PATH;
use super::instances::Instances;
use crate::crypto::{hmac_sha256, node_base64, random_b64url, same_bytes, sha256_hex};
use crate::jwt::b64url;
use crate::request::js_host;

pub const MCP_REGISTER_PATH: &str = "/oauth/mcp/register";
pub const MCP_PATHS: &[&str] = &[MCP_REGISTER_PATH, MCP_CALLBACK_PATH];

const REGISTERED_PREFIX: &str = "mcp_";
const STATE_MS: i64 = 30 * 60_000;
const DOCUMENT_MS: i64 = 5 * 60_000;

#[derive(Clone, Debug, PartialEq)]
pub struct OutsideAnswer {
    pub status: u16,
    pub json: Value,
}

#[async_trait]
pub trait OutsideRead: Send + Sync {
    async fn read(&self, url: &str) -> Result<OutsideAnswer, Error>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpClient {
    pub account_id: String,
    pub host: String,
    pub client_id: String,
    pub name: String,
    pub redirect_uris: Vec<String>,
    pub registered: bool,
    pub service_client_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpRefusal {
    pub error: String,
    pub description: String,
    pub status: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientDocument {
    pub name: String,
    pub redirect_uris: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpState {
    pub sign_in: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub state: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Registered {
    pub status: u16,
    pub body: Value,
}

pub struct Redeemed {
    pub grant_id: Option<String>,
}

pub struct SignInStart<'a> {
    pub id: &'a str,
    pub host: &'a str,
    pub client_id: &'a str,
    pub redirect_uri: &'a str,
    pub auth_request: Option<&'a str>,
    pub state: Option<&'a str>,
}

fn refusal(error: &str, description: &str) -> McpRefusal {
    McpRefusal { error: error.to_owned(), description: description.to_owned(), status: None }
}

fn js_hash_empty(url: &Url) -> bool {
    url.fragment().is_none_or(str::is_empty)
}

fn js_search(url: &Url) -> String {
    match url.query() {
        Some(query) if !query.is_empty() => format!("?{query}"),
        _ => String::new(),
    }
}

fn no_credentials(url: &Url) -> bool {
    url.username().is_empty() && url.password().is_none_or(str::is_empty)
}

fn js_len(text: &str) -> usize {
    madops_base_shared::js::len16(text)
}

pub fn metadata_address(client_id: &str) -> Option<Url> {
    if !client_id.starts_with("https://") || js_len(client_id) > 2000 {
        return None;
    }
    let url = Url::parse(client_id).ok()?;
    if !js_hash_empty(&url) || !no_credentials(&url) || url.path() == "/" || url.as_str() != client_id {
        return None;
    }
    if url.path().split('/').any(|part| part == "." || part == "..") {
        return None;
    }
    Some(url)
}

const UNSAFE_SCHEMES: [&str; 11] = ["javascript", "data", "file", "blob", "about", "vbscript", "filesystem", "view-source", "ws", "wss", "ftp"];
const LOOPBACK: [&str; 3] = ["localhost", "127.0.0.1", "[::1]"];

fn hostname(url: &Url) -> String {
    url.host_str().unwrap_or_default().to_owned()
}

pub fn redirect_allowed(uri: &str) -> bool {
    static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z][a-z0-9+.-]*$").expect("scheme pattern"));
    if js_len(uri) > 2000 {
        return false;
    }
    let Ok(url) = Url::parse(uri) else { return false };
    if !js_hash_empty(&url) || !no_credentials(&url) {
        return false;
    }
    match url.scheme() {
        "https" => true,
        "http" => LOOPBACK.contains(&hostname(&url).as_str()),
        scheme => SCHEME.is_match(scheme) && !UNSAFE_SCHEMES.contains(&scheme),
    }
}

pub fn redirect_matches<S: AsRef<str>>(registered: &[S], given: &str) -> bool {
    if registered.iter().any(|uri| uri.as_ref() == given) {
        return true;
    }
    let Ok(asked) = Url::parse(given) else { return false };
    if asked.scheme() != "http" || !LOOPBACK.contains(&hostname(&asked).as_str()) || !js_hash_empty(&asked) {
        return false;
    }
    registered.iter().any(|uri| {
        Url::parse(uri.as_ref()).is_ok_and(|known| known.scheme() == "http" && hostname(&known) == hostname(&asked) && known.path() == asked.path() && js_search(&known) == js_search(&asked))
    })
}

pub fn plain_name(value: &Value) -> Option<String> {
    static CONTROL: LazyLock<Regex> = LazyLock::new(|| Regex::new("[\\x{0000}-\\x{001f}\\x{007f}]+").expect("control pattern"));
    let text = value.as_str()?;
    let replaced = CONTROL.replace_all(text, " ");
    let name = madops_base_shared::js::slice(madops_base_shared::js::trim(&replaced), 0, Some(100));
    if name.is_empty() { None } else { Some(name) }
}

fn signs_in_public(doc: &Map<String, Value>) -> bool {
    let method = doc.get("token_endpoint_auth_method");
    let methods = doc.get("token_endpoint_auth_methods_supported");
    method.is_none() || method == Some(&json!("none")) || methods.and_then(Value::as_array).is_some_and(|m| m.contains(&json!("none")))
}

pub fn redirects_of(value: &Value) -> Option<Vec<String>> {
    let list = value.as_array()?;
    if list.is_empty() || list.len() > 10 {
        return None;
    }
    let uris: Vec<&str> = list.iter().filter_map(Value::as_str).collect();
    if uris.len() != list.len() || !uris.iter().all(|u| redirect_allowed(u)) {
        return None;
    }
    let mut unique: Vec<String> = Vec::new();
    for uri in uris {
        if !unique.iter().any(|u| u == uri) {
            unique.push(uri.to_owned());
        }
    }
    Some(unique)
}

fn client_of(row: &Row) -> Result<McpClient, Error> {
    Ok(McpClient {
        account_id: row.string("account_id"),
        host: row.string("host"),
        client_id: row.string("client_id"),
        name: row.string("name"),
        redirect_uris: row.get::<Vec<String>>("redirect_uris")?,
        registered: row.bool("registered").unwrap_or(false),
        service_client_id: row.str("service_client_id"),
    })
}

const SELECT: &str = "SELECT account_id, host, client_id, name, redirect_uris, registered, service_client_id FROM identity.mcp_clients";

pub struct McpClientsOptions {
    pub database: Database,
    pub instances: Arc<dyn Instances>,
    pub outside: Option<Arc<dyn OutsideRead>>,
    pub seal_key: Vec<u8>,
    pub clock: SharedClock,
}

pub struct McpClients {
    database: Database,
    instances: Arc<dyn Instances>,
    outside: Option<Arc<dyn OutsideRead>>,
    clock: SharedClock,
    state_key: Vec<u8>,
    documents: Mutex<HashMap<String, (i64, Result<ClientDocument, McpRefusal>)>>,
}

pub fn mcp_clients(options: McpClientsOptions) -> McpClients {
    let state_key = hmac_sha256(&options.seal_key, b"mcp-sign-in-state");
    McpClients { database: options.database, instances: options.instances, outside: options.outside, clock: options.clock, state_key, documents: Mutex::new(HashMap::new()) }
}

pub fn mcp_server_metadata(host: &str, upstream: &Map<String, Value>) -> Value {
    let methods: Vec<&str> = upstream.get("token_endpoint_auth_methods_supported").and_then(Value::as_array).map(|m| m.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let mut supported = vec!["none"];
    supported.extend(methods.into_iter().filter(|m| *m != "none" && *m != "private_key_jwt"));
    json!({
        "registration_endpoint": format!("https://{host}{MCP_REGISTER_PATH}"),
        "client_id_metadata_document_supported": true,
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": supported,
        "authorization_response_iss_parameter_supported": true,
    })
}

impl McpClients {
    fn now(&self) -> i64 {
        self.clock.now()
    }

    async fn query(&self, sql: &str, params: &[Param]) -> Result<Vec<Row>, Error> {
        let db = Database::borrow(&self.database.migrator).await?;
        Ok(db.query(sql, params).await?)
    }

    async fn execute(&self, sql: &str, params: &[Param]) -> Result<u64, Error> {
        let db = Database::borrow(&self.database.migrator).await?;
        Ok(db.execute(sql, params).await?)
    }

    async fn account_of(&self, host: &str) -> Result<Option<String>, Error> {
        let rows = self.query("SELECT account_id, kind FROM identity.host_brand($1)", params![host]).await?;
        Ok(rows.first().filter(|r| r.str("kind").as_deref() == Some("app")).map(|r| r.string("account_id")))
    }

    async fn read_document(&self, url: &Url) -> Result<ClientDocument, McpRefusal> {
        let href = url.as_str().to_owned();
        let now = self.now();
        if let Some((at, read)) = self.documents.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&href) {
            if now - at < DOCUMENT_MS {
                return read.clone();
            }
        }
        let read = match &self.outside {
            None => Err(refusal("invalid_client", "this server reads no client metadata documents")),
            Some(outside) => {
                let answer = outside.read(&href).await.ok();
                let doc = answer.as_ref().filter(|a| a.status == 200).and_then(|a| match &a.json {
                    Value::Object(map) => Some(map.clone()),
                    Value::Array(items) => Some(items.iter().enumerate().map(|(i, v)| (i.to_string(), v.clone())).collect()),
                    _ => None,
                });
                match doc {
                    None => Err(refusal("invalid_client", "the client metadata document could not be read")),
                    Some(doc) => {
                        let redirect_uris = redirects_of(doc.get("redirect_uris").unwrap_or(&Value::Null));
                        if doc.get("client_id").and_then(Value::as_str) != Some(href.as_str()) {
                            Err(refusal("invalid_client", "the client metadata document's client_id is not its own address"))
                        } else if let Some(redirect_uris) = redirect_uris {
                            if signs_in_public(&doc) {
                                Ok(ClientDocument { name: plain_name(doc.get("client_name").unwrap_or(&Value::Null)).unwrap_or_else(|| js_host(url)), redirect_uris })
                            } else {
                                Err(refusal("invalid_client", "only public clients (token_endpoint_auth_method none) sign in here"))
                            }
                        } else {
                            Err(refusal(
                                "invalid_client",
                                "the client metadata document names no redirect_uris this server takes (https, http on the loopback, or an app's own scheme)",
                            ))
                        }
                    }
                }
            }
        };
        let mut documents = self.documents.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if documents.len() > 1_000 {
            documents.clear();
        }
        documents.insert(href, (self.now(), read.clone()));
        read
    }

    async fn sweep(&self, account_id: &str, host: &str) -> Result<(), Error> {
        let rows = self
            .query(
                "SELECT c.client_id, c.service_client_id FROM identity.mcp_clients c
        WHERE c.account_id = $1 AND c.host = $2 AND c.used_at IS NULL AND c.created_at < now() - interval '1 day'
          AND NOT EXISTS (SELECT 1 FROM identity.mcp_sign_ins s WHERE s.host = c.host AND s.client_id = c.client_id)
        ORDER BY c.created_at LIMIT 5",
                params![account_id, host],
            )
            .await?;
        for row in rows {
            let client_id = row.string("client_id");
            let removed: Result<(), Error> = async {
                if row.str("service_client_id").is_some() {
                    self.instances.remove_mcp_client(account_id, host, &client_id).await?;
                }
                self.execute("DELETE FROM identity.mcp_clients WHERE account_id = $1 AND host = $2 AND client_id = $3 AND used_at IS NULL", params![account_id, host, client_id.as_str()])
                    .await?;
                Ok(())
            }
            .await;
            let _ = removed;
        }
        Ok(())
    }

    pub fn ours(&self, client_id: &str) -> bool {
        client_id.starts_with(REGISTERED_PREFIX) || metadata_address(client_id).is_some()
    }

    pub async fn for_sign_in(&self, host: &str, client_id: &str, may_add: impl FnOnce() -> bool + Send) -> Result<Result<McpClient, McpRefusal>, Error> {
        let Some(account_id) = self.account_of(host).await? else {
            return Ok(Err(refusal("invalid_request", "assistants sign in on an app host")));
        };
        let Some(address) = metadata_address(client_id) else {
            let rows = self.query(&format!("{SELECT} WHERE account_id = $1 AND host = $2 AND client_id = $3 AND registered"), params![account_id.as_str(), host, client_id]).await?;
            return match rows.first() {
                Some(row) => Ok(Ok(client_of(row)?)),
                None => Ok(Err(refusal("invalid_client", "the client is not registered here; register it again"))),
            };
        };
        let known = self.query("SELECT 1 FROM identity.mcp_clients WHERE account_id = $1 AND host = $2 AND client_id = $3", params![account_id.as_str(), host, client_id]).await?;
        if known.is_empty() && !may_add() {
            return Ok(Err(McpRefusal { error: "slow_down".into(), description: "too many new assistants here; try again in a minute".into(), status: Some(429) }));
        }
        if known.is_empty() {
            self.sweep(&account_id, host).await?;
        }
        let read = match self.read_document(&address).await {
            Ok(read) => read,
            Err(refused) => return Ok(Err(refused)),
        };
        let rows = self
            .query(
                "INSERT INTO identity.mcp_clients (account_id, host, client_id, name, redirect_uris, registered) VALUES ($1, $2, $3, $4, $5, false)
         ON CONFLICT (account_id, host, client_id) DO UPDATE SET name = EXCLUDED.name, redirect_uris = EXCLUDED.redirect_uris
         RETURNING account_id, host, client_id, name, redirect_uris, registered, service_client_id",
                &[account_id.as_str().into(), host.into(), client_id.into(), read.name.as_str().into(), Param::array(&read.redirect_uris)],
            )
            .await?;
        let row = rows.first().ok_or_else(|| Error::other("the MCP client was not kept"))?;
        Ok(Ok(client_of(row)?))
    }

    pub async fn kept(&self, host: &str, client_id: &str) -> Result<Option<McpClient>, Error> {
        let Some(account_id) = self.account_of(host).await? else { return Ok(None) };
        let rows = self.query(&format!("{SELECT} WHERE account_id = $1 AND host = $2 AND client_id = $3"), params![account_id.as_str(), host, client_id]).await?;
        let Some(row) = rows.first() else { return Ok(None) };
        self.execute("UPDATE identity.mcp_clients SET used_at = now() WHERE account_id = $1 AND host = $2 AND client_id = $3", params![account_id.as_str(), host, client_id]).await?;
        Ok(Some(client_of(row)?))
    }

    pub async fn stands_in(&self, client_id: &str) -> Result<bool, Error> {
        Ok(!self.query("SELECT 1 FROM identity.mcp_clients WHERE service_client_id = $1", params![client_id]).await?.is_empty())
    }

    pub async fn began(&self, sign_in: SignInStart<'_>) -> Result<(), Error> {
        self.execute("DELETE FROM identity.mcp_sign_ins WHERE host = $1 AND created_at < now() - interval '1 hour'", params![sign_in.host]).await?;
        self.execute(
            "INSERT INTO identity.mcp_sign_ins (id, host, client_id, redirect_uri, auth_request, client_state) VALUES ($1, $2, $3, $4, $5, $6)",
            &[sign_in.id.into(), sign_in.host.into(), sign_in.client_id.into(), sign_in.redirect_uri.into(), sign_in.auth_request.into(), sign_in.state.into()],
        )
        .await?;
        Ok(())
    }

    pub async fn describe(&self, client_id: &str) -> Result<ClientDocument, McpRefusal> {
        let Some(address) = metadata_address(client_id) else {
            return Err(refusal("invalid_client", "the client is not registered here; register it again"));
        };
        self.read_document(&address).await
    }

    pub async fn stand_in(&self, host: &str, front_client_id: &str, name: &str, redirect_uri: &str) -> Result<Option<McpClient>, Error> {
        let Some(account_id) = self.account_of(host).await? else { return Ok(None) };
        let client_id = format!("{REGISTERED_PREFIX}{}", random_b64url(24));
        self.execute(
            "INSERT INTO identity.mcp_clients (account_id, host, client_id, name, redirect_uris, registered, front_client_id) VALUES ($1, $2, $3, $4, $5, true, $6)
         ON CONFLICT (account_id, host, front_client_id) WHERE front_client_id IS NOT NULL DO UPDATE SET name = EXCLUDED.name, redirect_uris = EXCLUDED.redirect_uris",
            &[account_id.as_str().into(), host.into(), client_id.as_str().into(), name.into(), Param::array(&[redirect_uri]), front_client_id.into()],
        )
        .await?;
        let rows = self.query(&format!("{SELECT} WHERE account_id = $1 AND host = $2 AND front_client_id = $3"), params![account_id.as_str(), host, front_client_id]).await?;
        rows.first().map(client_of).transpose()
    }

    pub async fn landed(&self, id: &str, host: &str, code: &str) -> Result<(), Error> {
        self.execute("UPDATE identity.mcp_sign_ins SET code_sha256 = $3 WHERE id = $1 AND host = $2 AND code_sha256 IS NULL", params![id, host, sha256_hex(code).as_str()]).await?;
        Ok(())
    }

    pub async fn redeem(&self, host: &str, client_id: &str, redirect_uri: &str, code: &str) -> Result<Option<Redeemed>, Error> {
        let rows = self
            .query(
                "DELETE FROM identity.mcp_sign_ins WHERE code_sha256 = $1 AND host = $2 AND client_id = $3 AND redirect_uri = $4 AND created_at > now() - interval '30 minutes' RETURNING grant_id",
                params![sha256_hex(code).as_str(), host, client_id, redirect_uri],
            )
            .await?;
        Ok(rows.first().map(|row| Redeemed { grant_id: row.str("grant_id") }))
    }

    pub async fn bind(&self, host: &str, session: &str, grant_id: &str) -> Result<(), Error> {
        self.execute("INSERT INTO identity.grant_sessions (host, session, grant_id) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING", params![host, session, grant_id]).await?;
        Ok(())
    }

    pub async fn service(&self, client: &McpClient) -> Result<String, Fail> {
        if let Some(id) = &client.service_client_id {
            return Ok(id.clone());
        }
        let made = self.instances.mcp_client(&client.account_id, &client.host, &client.client_id).await?;
        self.execute(
            "UPDATE identity.mcp_clients SET service_client_id = $4 WHERE account_id = $1 AND host = $2 AND client_id = $3",
            params![client.account_id.as_str(), client.host.as_str(), client.client_id.as_str(), made.as_str()],
        )
        .await?;
        Ok(made)
    }

    pub async fn register(&self, host: &str, metadata: &Value) -> Result<Registered, Error> {
        let bad = |description: &str| Registered { status: 400, body: json!({ "error": "invalid_client_metadata", "error_description": description }) };
        let Some(account_id) = self.account_of(host).await? else {
            return Ok(Registered { status: 404, body: json!({ "error": "not_found", "error_description": "assistants register on an app host" }) });
        };
        let Some(doc) = metadata.as_object() else { return Ok(bad("send the client metadata as a JSON object")) };
        let Some(redirect_uris) = redirects_of(doc.get("redirect_uris").unwrap_or(&Value::Null)) else {
            return Ok(Registered {
                status: 400,
                body: json!({ "error": "invalid_redirect_uri", "error_description": "name 1 to 10 redirect_uris, each https, http on the loopback (localhost, 127.0.0.1) or an app's own scheme" }),
            });
        };
        let grants: Vec<Value> = doc.get("grant_types").and_then(Value::as_array).cloned().unwrap_or_else(|| vec![json!("authorization_code")]);
        if !grants.iter().all(|g| g == "authorization_code" || g == "refresh_token") {
            return Ok(bad("only the authorization_code and refresh_token grants are offered"));
        }
        let name = plain_name(doc.get("client_name").unwrap_or(&Value::Null)).unwrap_or_else(|| "An assistant".to_owned());
        self.sweep(&account_id, host).await?;
        let client_id = format!("{REGISTERED_PREFIX}{}", random_b64url(24));
        self.execute(
            "INSERT INTO identity.mcp_clients (account_id, host, client_id, name, redirect_uris, registered) VALUES ($1, $2, $3, $4, $5, true)",
            &[account_id.as_str().into(), host.into(), client_id.as_str().into(), name.as_str().into(), Param::array(&redirect_uris)],
        )
        .await?;
        Ok(Registered {
            status: 201,
            body: json!({
                "client_id": client_id,
                "client_id_issued_at": self.now().div_euclid(1000),
                "client_name": name,
                "redirect_uris": redirect_uris,
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none",
            }),
        })
    }

    pub fn seal(&self, sign_in: &str, host: &str, client_id: &str, redirect_uri: &str, state: Option<&str>) -> String {
        let value = json!({ "i": sign_in, "h": host, "c": client_id, "r": redirect_uri, "s": state, "e": self.now() + STATE_MS });
        let body = b64url(madops_base_core::json::stringify(&value).as_bytes());
        let mac = b64url(&hmac_sha256(&self.state_key, body.as_bytes()));
        format!("{body}.{mac}")
    }

    pub fn open(&self, sealed: &str, host: &str) -> Option<McpState> {
        let mut parts = sealed.split('.');
        let body = parts.next().unwrap_or("");
        let mac = parts.next().unwrap_or("");
        let expected = hmac_sha256(&self.state_key, body.as_bytes());
        let given = node_base64(mac);
        if given.len() != expected.len() || !same_bytes(&given, &expected) {
            return None;
        }
        let bytes = node_base64(body);
        let value: Value = serde_json::from_str(&String::from_utf8_lossy(&bytes)).ok()?;
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        if value.get("h").and_then(Value::as_str) != Some(host) {
            return None;
        }
        let (Some(sign_in), Some(client_id), Some(redirect_uri), Some(expires)) = (text("i"), text("c"), text("r"), value.get("e").and_then(Value::as_f64)) else {
            return None;
        };
        if expires < self.now() as f64 {
            return None;
        }
        Some(McpState { sign_in, client_id, redirect_uri, state: text("s") })
    }
}

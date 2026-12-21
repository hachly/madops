// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue, Method};
use madops_base_core::clock::SharedClock;
use madops_base_core::db::{Database, Param, Row};
use madops_base_core::error::Error;
use madops_base_core::params;
use madops_base_shared::product_name;
use regex::Regex;
use reqwest::Url;
use serde_json::{Value, json};

use super::instances::urlencoding_component;
use super::mcp_clients::{MCP_CALLBACK_PATH, MCP_REGISTER_PATH, McpClients, metadata_address, plain_name, redirect_matches, redirects_of};
use super::passthrough::{Answer, Form, SignInPassThrough, headers_of, latin1_value, oauth_error, plain, status};
use crate::authenticate::{FRONT_ACCESS_PREFIX, FrontToken, js_decode};
use crate::crypto::{hmac_sha256, random_b64url, same_bytes, sha256, sha256_hex};
use crate::jwt::{b64url, decode_jwt};
use crate::request::{Request, js_host};

pub type FrontBinding = FrontToken;

const REFRESH_PREFIX: &str = "mfr_";
const CLIENT_PREFIX: &str = "mfc_";
const CODE_PREFIX: &str = "mfk_";
const BROWSER_COOKIE: &str = "__Host-mados-mcp";
const WORKSPACE_COOKIE: &str = "__Host-mados-mcp-workspace";
const REQUEST_MINUTES: i64 = 30;
const CODE_MINUTES: i64 = 10;
const ACCESS_SECONDS: i64 = 3600;
const REFRESH_DAYS: i64 = 90;
const REUSE_GRACE_SECONDS: i64 = 30;
const PER_MINUTE: u32 = 60;

const NOT_REGISTERED: &str = "This assistant is not registered here. Add the connector again.";
const ENDED: &str = "This sign-in has ended. Connect the assistant again from where you started.";

fn token(prefix: &str) -> String {
    format!("{prefix}{}", random_b64url(32))
}

fn challenge_of(verifier: &str) -> String {
    b64url(&sha256(verifier.as_bytes()))
}

fn same_text(a: &str, b: &str) -> Result<bool, Error> {
    if madops_base_shared::js::len16(a) != madops_base_shared::js::len16(b) {
        return Ok(false);
    }
    if a.len() != b.len() {
        return Err(Error::other("Input buffers must have the same byte length"));
    }
    Ok(same_bytes(a.as_bytes(), b.as_bytes()))
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' | '<' | '>' | '"' | '\'' => out.push_str(&format!("&#{};", u32::from(c))),
            other => out.push(other),
        }
    }
    out
}

fn json_answer(code: u16, body: &Value, extra: &[(&str, &str)]) -> Answer {
    let mut pairs = vec![("content-type", "application/json"), ("cache-control", "no-store")];
    for (name, value) in extra {
        if let Some(at) = pairs.iter().position(|(n, _)| n == name) {
            pairs[at].1 = value;
        } else {
            pairs.push((name, value));
        }
    }
    Answer { status: status(code), headers: headers_of(&pairs), body: Some(Bytes::from(madops_base_core::json::stringify(body))) }
}

fn error_answer(code: u16, error: &str, description: &str) -> Answer {
    oauth_error(code, error, description, &[])
}

fn redirect(code: u16, location: &str) -> Answer {
    plain(code, None, &[("location", location), ("cache-control", "no-store"), ("referrer-policy", "no-referrer")])
}

fn cookies(request: &Request) -> HashMap<String, String> {
    let mut found = HashMap::new();
    for part in request.header("cookie").unwrap_or_default().split(';') {
        if let Some(at) = part.find('=').filter(|at| *at > 0) {
            found.insert(madops_base_shared::js::trim(&part[..at]).to_owned(), madops_base_shared::js::trim(&part[at + 1..]).to_owned());
        }
    }
    found
}

fn single<'a>(params: &'a Form, key: &str) -> Option<&'a str> {
    let values = params.get_all(key);
    if values.len() == 1 { values.first().copied() } else { None }
}

fn body_text(request: &Request) -> String {
    String::from_utf8_lossy(request.body.as_deref().unwrap_or_default()).into_owned()
}

fn ms_text(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|t| t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()).unwrap_or_default()
}

fn set_query(url: &mut Url, pairs: &[(&str, &str)]) {
    let mut form = Form::parse(url.query().unwrap_or(""));
    for (key, value) in pairs {
        form.set(key, value);
    }
    let text = form.serialize();
    url.set_query(if text.is_empty() { None } else { Some(&text) });
}

struct Who {
    name: String,
    redirect_uris: Vec<String>,
    domain: Option<String>,
}

struct Found {
    host: String,
    account_id: String,
    brand_id: String,
}

pub struct McpFrontDoorOptions {
    pub database: Database,
    pub host: String,
    pub app_host: Option<String>,
    pub signup_host: Option<String>,
    pub neutral_domain: Option<String>,
    pub openai_apps_challenge: Option<String>,
    pub mcp: Arc<McpClients>,
    pub pass_through: Arc<SignInPassThrough>,
    pub seal_key: Vec<u8>,
    pub clock: SharedClock,
}

pub struct McpFrontDoor {
    pub host: String,
    issuer: String,
    callback: String,
    form_key: Vec<u8>,
    options: McpFrontDoorOptions,
    minute: Mutex<HashMap<String, (i64, u32)>>,
}

pub fn mcp_front_door(options: McpFrontDoorOptions) -> McpFrontDoor {
    let issuer = format!("https://{}", options.host);
    McpFrontDoor {
        host: options.host.clone(),
        callback: format!("{issuer}{MCP_CALLBACK_PATH}"),
        issuer,
        form_key: hmac_sha256(&options.seal_key, b"mcp-front-door-form"),
        options,
        minute: Mutex::new(HashMap::new()),
    }
}

impl McpFrontDoor {
    fn now(&self) -> i64 {
        self.options.clock.now()
    }

    fn flooded(&self, key: &str, limit: u32) -> bool {
        let window = self.now().div_euclid(60_000);
        let mut minute = self.minute.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = match minute.get(key) {
            Some((seen, count)) if *seen == window => count + 1,
            _ => 1,
        };
        minute.insert(key.to_owned(), (window, count));
        if minute.len() > 50_000 {
            minute.clear();
        }
        count > limit
    }

    fn form_token(&self, request_id: &str, browser: &str) -> String {
        b64url(&hmac_sha256(&self.form_key, format!("{request_id}\n{browser}").as_bytes()))
    }

    fn resource_of(&self, pathname: &str, tools: Option<&str>) -> String {
        let surface = match tools {
            Some(t @ ("lean" | "code")) => format!("?tools={t}"),
            _ => String::new(),
        };
        if pathname == "/mcp" {
            return format!("{}/mcp{surface}", self.issuer);
        }
        if surface.is_empty() { self.issuer.clone() } else { format!("{}/{surface}", self.issuer) }
    }

    fn canonical(&self, given: &str) -> Option<String> {
        for path in ["/", "/mcp"] {
            for tools in [None, Some("lean"), Some("code")] {
                if self.resource_of(path, tools) == given {
                    return Some(given.to_owned());
                }
            }
        }
        if given == format!("{}/", self.issuer) {
            return Some(self.issuer.clone());
        }
        None
    }

    async fn query(&self, sql: &str, params: &[Param]) -> Result<Vec<Row>, Error> {
        let db = Database::borrow(&self.options.database.migrator).await?;
        Ok(db.query(sql, params).await?)
    }

    async fn execute(&self, sql: &str, params: &[Param]) -> Result<u64, Error> {
        let db = Database::borrow(&self.options.database.migrator).await?;
        Ok(db.execute(sql, params).await?)
    }

    fn protected_resource(&self, url: &Url) -> Answer {
        let path = if url.path().ends_with("/mcp") { "/mcp" } else { "/" };
        let tools = Form::parse(url.query().unwrap_or("")).get("tools").map(str::to_owned);
        json_answer(
            200,
            &json!({ "resource": self.resource_of(path, tools.as_deref()), "authorization_servers": [self.issuer], "bearer_methods_supported": ["header"], "scopes_supported": ["offline_access"] }),
            &[("cache-control", "public, max-age=300")],
        )
    }

    fn authorization_server(&self) -> Answer {
        let issuer = &self.issuer;
        json_answer(
            200,
            &json!({
                "issuer": issuer,
                "authorization_endpoint": format!("{issuer}/oauth/v2/authorize"),
                "token_endpoint": format!("{issuer}/oauth/v2/token"),
                "revocation_endpoint": format!("{issuer}/oauth/v2/revoke"),
                "registration_endpoint": format!("{issuer}{MCP_REGISTER_PATH}"),
                "response_types_supported": ["code"],
                "grant_types_supported": ["authorization_code", "refresh_token"],
                "code_challenge_methods_supported": ["S256"],
                "token_endpoint_auth_methods_supported": ["none"],
                "revocation_endpoint_auth_methods_supported": ["none"],
                "scopes_supported": ["offline_access"],
                "client_id_metadata_document_supported": true,
                "authorization_response_iss_parameter_supported": true,
            }),
            &[("cache-control", "public, max-age=300")],
        )
    }

    async fn register(&self, request: &Request, client_address: Option<&str>) -> Result<Answer, Error> {
        if self.flooded(&format!("register {}", client_address.unwrap_or("unknown")), 20) {
            return Ok(error_answer(429, "slow_down", "too many registrations; try again in a minute"));
        }
        let text = body_text(request);
        let body: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).unwrap_or(Value::Null);
        let Some(doc) = body.as_object() else { return Ok(error_answer(400, "invalid_client_metadata", "send the client metadata as a JSON object")) };
        let Some(redirect_uris) = redirects_of(doc.get("redirect_uris").unwrap_or(&Value::Null)) else {
            return Ok(error_answer(400, "invalid_redirect_uri", "name 1 to 10 redirect_uris, each https, http on the loopback (localhost, 127.0.0.1) or an app's own scheme"));
        };
        let grants: Vec<Value> = doc.get("grant_types").and_then(Value::as_array).cloned().unwrap_or_else(|| vec![json!("authorization_code")]);
        if !grants.iter().all(|g| g == "authorization_code" || g == "refresh_token") {
            return Ok(error_answer(400, "invalid_client_metadata", "only the authorization_code and refresh_token grants are offered"));
        }
        let name = plain_name(doc.get("client_name").unwrap_or(&Value::Null)).unwrap_or_else(|| "An assistant".to_owned());
        let client_id = token(CLIENT_PREFIX);
        self.execute(
            "INSERT INTO identity.front_clients (client_id, name, redirect_uris, registered) VALUES ($1, $2, $3, true)",
            &[client_id.as_str().into(), name.as_str().into(), Param::array(&redirect_uris)],
        )
        .await?;
        Ok(json_answer(
            201,
            &json!({
                "client_id": client_id,
                "client_id_issued_at": self.now().div_euclid(1000),
                "client_name": name,
                "redirect_uris": redirect_uris,
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none",
            }),
            &[],
        ))
    }

    async fn client(&self, client_id: &str) -> Result<Result<Who, String>, Error> {
        if client_id.starts_with(CLIENT_PREFIX) {
            let rows = self.query("SELECT name, redirect_uris FROM identity.front_clients WHERE client_id = $1", params![client_id]).await?;
            return match rows.first() {
                Some(row) => Ok(Ok(Who { name: row.string("name"), redirect_uris: row.get::<Vec<String>>("redirect_uris")?, domain: None })),
                None => Ok(Err(NOT_REGISTERED.to_owned())),
            };
        }
        let Some(address) = metadata_address(client_id) else { return Ok(Err(NOT_REGISTERED.to_owned())) };
        match self.options.mcp.describe(client_id).await {
            Ok(read) => Ok(Ok(Who { name: read.name, redirect_uris: read.redirect_uris, domain: Some(js_host(&address)) })),
            Err(refused) => Ok(Err(refused.description)),
        }
    }

    fn page(&self, code: u16, title: &str, body: &str, set_cookies: &[String]) -> Answer {
        let mut headers = headers_of(&[
            ("content-type", "text/html; charset=utf-8"),
            ("cache-control", "no-store"),
            ("content-security-policy", "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'"),
            ("referrer-policy", "same-origin"),
            ("x-frame-options", "DENY"),
        ]);
        for cookie in set_cookies {
            headers.append("set-cookie", latin1_value(cookie));
        }
        let html = format!(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{}</title><style>
body{{margin:0;font:14px/1.5 Inter,system-ui,-apple-system,sans-serif;color:#101828;background:#f9fafb;display:flex;min-height:100vh;align-items:center;justify-content:center}}
main{{background:#fff;border:1px solid #eaecf0;border-radius:12px;padding:32px;width:min(400px,calc(100vw - 48px))}}
h1{{font-size:18px;font-weight:600;margin:0 0 8px}}p{{margin:0 0 16px;color:#475467}}label{{display:block;font-weight:500;margin:0 0 6px}}
input{{box-sizing:border-box;width:100%;padding:9px 12px;font:inherit;border:1px solid #d0d5dd;border-radius:8px}}
button{{margin-top:16px;width:100%;padding:9px 12px;font:inherit;font-weight:600;color:#fff;background:#155eef;border:0;border-radius:8px;cursor:pointer}}
.error{{color:#b42318;margin:8px 0 0}}.small{{font-size:12px;color:#667085;margin:16px 0 0}}</style></head><body><main>{body}</main></body></html>",
            escape(title)
        );
        Answer { status: status(code), headers, body: Some(Bytes::from(html)) }
    }

    fn failed(&self, message: &str) -> Answer {
        self.page(400, "Connect an assistant", &format!("<h1>This connection can't go on</h1><p>{}</p>", escape(message)), &[])
    }

    fn picker(&self, id: &str, browser: &str, who: &Who, redirect_uri: &str, workspace: &str, error: Option<&str>, set_cookies: &[String]) -> Answer {
        let returns_to = match Url::parse(redirect_uri) {
            Ok(url) => {
                let host = js_host(&url);
                if host.is_empty() { format!("{}:", url.scheme()) } else { host }
            }
            Err(_) => redirect_uri.to_owned(),
        };
        let signup = match self.options.signup_host.as_deref().filter(|h| !h.is_empty()) {
            None => String::new(),
            Some(signup) => {
                let google = match self.options.app_host.as_deref().filter(|h| !h.is_empty()) {
                    Some(app) => format!(
                        "Signed up with Google? <a href=\"https://{}/sign-in/social?provider=google&amp;connect={}\">Continue with Google</a>.",
                        escape(app),
                        escape(id)
                    ),
                    None => String::new(),
                };
                format!("<p>No Account yet? <a href=\"https://{}/sign-up?plan=free&amp;connect={}\">Create a free one</a>. {google}</p>", escape(signup), escape(id))
            }
        };
        let product = product_name(None);
        let named = match &who.domain {
            None => format!("{} named itself; {product} has not checked it.", who.name),
            Some(domain) => format!("From {domain}."),
        };
        let body = format!(
            "<h1>Connect {} to {}</h1>
<form method=\"post\" action=\"/oauth/mcp/workspace\"><input type=\"hidden\" name=\"request\" value=\"{}\"><input type=\"hidden\" name=\"form\" value=\"{}\">
<label for=\"workspace\">Sign-in address</label><input id=\"workspace\" name=\"workspace\" autocomplete=\"url\" autocapitalize=\"none\" spellcheck=\"false\" required maxlength=\"253\" placeholder=\"youragency.{}\" value=\"{}\">
{}<button type=\"submit\">Continue</button></form>
{signup}
<p class=\"small\">{} It returns to {}.</p>",
            escape(&who.name),
            escape(&product),
            escape(id),
            escape(&self.form_token(id, browser)),
            escape(self.options.neutral_domain.as_deref().unwrap_or("example.com")),
            escape(workspace),
            error.map_or_else(String::new, |e| format!("<p class=\"error\">{}</p>", escape(e))),
            escape(&named),
            escape(&returns_to),
        );
        self.page(if error.is_none() { 200 } else { 400 }, "Connect an assistant", &body, set_cookies)
    }

    async fn authorize(&self, request: &Request, url: &Url, client_address: Option<&str>) -> Result<Answer, Error> {
        static CHALLENGE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z0-9_-]{43,128}$").expect("challenge"));
        static BROWSER: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z0-9_-]{43}$").expect("browser"));
        static REMEMBERED: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z0-9.-]{1,253}$").expect("remembered"));
        if self.flooded(&format!("authorize {}", client_address.unwrap_or("unknown")), PER_MINUTE) {
            return Ok(self.failed("Too many sign-ins from here. Try again in a minute."));
        }
        let params = Form::parse(url.query().unwrap_or(""));
        let client_id = single(&params, "client_id").unwrap_or("").to_owned();
        let who = match self.client(&client_id).await? {
            Ok(who) => who,
            Err(refused) => return Ok(self.failed(&refused)),
        };
        let redirect_uri = single(&params, "redirect_uri").unwrap_or("").to_owned();
        let parsed = Url::parse(&redirect_uri).ok();
        if !redirect_matches(&who.redirect_uris, &redirect_uri) || parsed.as_ref().is_none_or(|u| !u.username().is_empty() || u.password().is_some_and(|p| !p.is_empty())) {
            return Ok(self.failed("The assistant asked to return to an address it didn't register."));
        }
        let issuer = self.issuer.clone();
        let back = |error: &str, description: &str| {
            let mut to = parsed.clone().expect("checked above");
            let mut pairs = vec![("error", error), ("error_description", description)];
            let state = single(&params, "state");
            if let Some(state) = state {
                pairs.push(("state", state));
            }
            pairs.push(("iss", issuer.as_str()));
            set_query(&mut to, &pairs);
            redirect(302, to.as_str())
        };
        let challenge = single(&params, "code_challenge").unwrap_or("").to_owned();
        if single(&params, "response_type") != Some("code") {
            return Ok(back("unsupported_response_type", "only the authorization code flow is offered"));
        }
        if single(&params, "code_challenge_method") != Some("S256") || !CHALLENGE.is_match(&challenge) {
            return Ok(back("invalid_request", "send one S256 code_challenge"));
        }
        let asked = params.get_all("resource");
        if asked.len() > 1 {
            return Ok(back("invalid_target", "name one resource"));
        }
        let resource = if asked.is_empty() { Some(self.issuer.clone()) } else { self.canonical(asked[0]) };
        let Some(resource) = resource else {
            return Ok(back("invalid_target", &format!("the resource is not served here; use {}", self.issuer)));
        };
        let state = single(&params, "state").map(str::to_owned);
        if state.as_deref().is_some_and(|s| madops_base_shared::js::len16(s) > 2000) {
            return Ok(back("invalid_request", "the state is too long"));
        }
        let jar = cookies(request);
        let known = jar.get(BROWSER_COOKIE).cloned();
        let browser = known.clone().filter(|k| BROWSER.is_match(k)).unwrap_or_else(|| random_b64url(32));
        let id = random_b64url(24);
        self.execute("DELETE FROM identity.front_requests WHERE created_at < now() - interval '1 day'", &[]).await?;
        self.execute(
            "INSERT INTO identity.front_requests (id, client_id, redirect_uri, client_state, code_challenge, resource, browser_sha256) VALUES ($1, $2, $3, $4, $5, $6, $7)",
            &[
                id.as_str().into(),
                client_id.as_str().into(),
                redirect_uri.as_str().into(),
                state.as_deref().into(),
                challenge.as_str().into(),
                resource.as_str().into(),
                sha256_hex(&browser).as_str().into(),
            ],
        )
        .await?;
        let remembered = js_decode(jar.get(WORKSPACE_COOKIE).map_or("", String::as_str), "").ok_or_else(|| Error::other("URI malformed"))?;
        let workspace = if REMEMBERED.is_match(&remembered) { remembered } else { String::new() };
        let set_cookies = if known.as_deref() == Some(browser.as_str()) { vec![] } else { vec![format!("{BROWSER_COOKIE}={browser}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=31536000")] };
        Ok(self.picker(&id, &browser, &who, &redirect_uri, &workspace, None, &set_cookies))
    }

    async fn workspace_host(&self, given: &str) -> Result<Option<Found>, Error> {
        static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z0-9](?:[a-z0-9.-]{0,251}[a-z0-9])?$").expect("name"));
        static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new("^https://").expect("scheme"));
        static TRAILING: LazyLock<Regex> = LazyLock::new(|| Regex::new("/+$").expect("trailing"));
        let lowered = madops_base_shared::js::to_lower(madops_base_shared::js::trim(given));
        let stripped = TRAILING.replace(&SCHEME.replace(&lowered, ""), "").into_owned();
        let mut name = stripped.strip_suffix('.').map_or(stripped.clone(), str::to_owned);
        if !NAME.is_match(&name) || name.contains("..") {
            return Ok(None);
        }
        if !name.contains('.') {
            let Some(neutral) = &self.options.neutral_domain else { return Ok(None) };
            name = format!("{name}.{neutral}");
        }
        if name == self.host {
            return Ok(None);
        }
        let rows = self.query("SELECT account_id, brand_id, kind, account_id = tenancy.install_account_id() AS staff FROM identity.host_brand($1)", params![name.as_str()]).await?;
        let Some(row) = rows.first() else { return Ok(None) };
        if row.str("kind").as_deref() != Some("app") || (row.bool("staff") == Some(true) && !madops_base_core::staff_mcp::enabled()) {
            return Ok(None);
        }
        Ok(Some(Found { host: name, account_id: row.string("account_id"), brand_id: row.string("brand_id") }))
    }

    async fn open_request(&self, id: &str) -> Result<Option<Row>, Error> {
        Ok(self
            .query(&format!("SELECT * FROM identity.front_requests WHERE id = $1 AND host IS NULL AND created_at > now() - make_interval(mins => {REQUEST_MINUTES})"), params![id])
            .await?
            .into_iter()
            .next())
    }

    async fn choose_workspace(&self, request: &Request, client_address: Option<&str>) -> Result<Answer, Error> {
        if let Some(origin) = request.header("origin") {
            if origin != "null" && origin != self.issuer {
                return Ok(self.failed("Open the connection again from your assistant."));
            }
        }
        let form = Form::parse(&body_text(request));
        let id = single(&form, "request").unwrap_or("").to_owned();
        let browser = cookies(request).get(BROWSER_COOKIE).cloned().unwrap_or_default();
        let row = self.open_request(&id).await?;
        let Some(row) = row else { return Ok(self.failed(ENDED)) };
        if !same_text(&row.string("browser_sha256"), &sha256_hex(&browser))? || !same_text(single(&form, "form").unwrap_or(""), &self.form_token(&row.string("id"), &browser))? {
            return Ok(self.failed(ENDED));
        }
        let who = match self.client(&row.string("client_id")).await? {
            Ok(who) => who,
            Err(refused) => return Ok(self.failed(&refused)),
        };
        let typed = madops_base_shared::js::slice(single(&form, "workspace").unwrap_or(""), 0, Some(300));
        let slow = self.flooded(&format!("workspace {}", client_address.unwrap_or("unknown")), 20);
        let found = if slow { None } else { self.workspace_host(&typed).await? };
        let Some(found) = found else {
            let error = if slow { "Too many tries. Wait a minute and try again." } else { "There's no workspace at that address. Check it and try again." };
            return Ok(self.picker(&row.string("id"), &browser, &who, &row.string("redirect_uri"), &typed, Some(error), &[]));
        };
        self.upstream(&row, &who.name, &found).await
    }

    async fn upstream(&self, row: &Row, name: &str, found: &Found) -> Result<Answer, Error> {
        let Some(stand_in) = self.options.mcp.stand_in(&found.host, &row.string("client_id"), name, &self.callback).await? else {
            return Ok(self.failed("There's no Account at that address."));
        };
        let verifier = random_b64url(32);
        let count = self
            .execute(
                "UPDATE identity.front_requests SET host = $2, account_id = $3, brand_id = $4, upstream_verifier = $5 WHERE id = $1 AND host IS NULL",
                params![row.string("id").as_str(), found.host.as_str(), found.account_id.as_str(), found.brand_id.as_str(), verifier.as_str()],
            )
            .await?;
        if count == 0 {
            return Ok(self.failed(ENDED));
        }
        let mut to = Url::parse(&format!("https://{}/oauth/v2/authorize", found.host)).map_err(|_| Error::other("Invalid URL"))?;
        let challenge = challenge_of(&verifier);
        let id = row.string("id");
        set_query(
            &mut to,
            &[
                ("client_id", stand_in.client_id.as_str()),
                ("redirect_uri", self.callback.as_str()),
                ("response_type", "code"),
                ("scope", "openid"),
                ("code_challenge", challenge.as_str()),
                ("code_challenge_method", "S256"),
                ("state", id.as_str()),
            ],
        );
        let mut answer = redirect(303, to.as_str());
        answer.headers.append("set-cookie", latin1_value(&format!("{WORKSPACE_COOKIE}={}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=31536000", urlencoding_component(&found.host))));
        Ok(answer)
    }

    async fn continue_to(&self, request: &Request, url: &Url, client_address: Option<&str>) -> Result<Answer, Error> {
        let params = Form::parse(url.query().unwrap_or(""));
        let browser = cookies(request).get(BROWSER_COOKIE).cloned().unwrap_or_default();
        let Some(row) = self.open_request(single(&params, "request").unwrap_or("")).await? else { return Ok(self.failed(ENDED)) };
        if !same_text(&row.string("browser_sha256"), &sha256_hex(&browser))? {
            return Ok(self.failed(ENDED));
        }
        let who = match self.client(&row.string("client_id")).await? {
            Ok(who) => who,
            Err(refused) => return Ok(self.failed(&refused)),
        };
        let found = if self.flooded(&format!("workspace {}", client_address.unwrap_or("unknown")), 20) { None } else { self.workspace_host(single(&params, "workspace").unwrap_or("")).await? };
        let Some(found) = found else {
            return Ok(self.picker(&row.string("id"), &browser, &who, &row.string("redirect_uri"), "", Some("That Account isn't ready yet. Enter its address to go on."), &[]));
        };
        self.upstream(&row, &who.name, &found).await
    }

    async fn landed(&self, request: &Request, url: &Url) -> Result<Answer, Error> {
        let params = Form::parse(url.query().unwrap_or(""));
        let id = single(&params, "state").unwrap_or("").to_owned();
        let row = self
            .query(
                &format!("SELECT * FROM identity.front_requests WHERE id = $1 AND host IS NOT NULL AND code_sha256 IS NULL AND created_at > now() - make_interval(mins => {REQUEST_MINUTES})"),
                params![id.as_str()],
            )
            .await?
            .into_iter()
            .next();
        let browser = cookies(request).get(BROWSER_COOKIE).cloned().unwrap_or_default();
        let Some(row) = row else { return Ok(self.failed(ENDED)) };
        let (Some(host), Some(verifier)) = (row.str("host"), row.str("upstream_verifier")) else { return Ok(self.failed(ENDED)) };
        if !same_text(&row.string("browser_sha256"), &sha256_hex(&browser))? {
            return Ok(self.failed(ENDED));
        }
        if single(&params, "iss") != Some(format!("https://{host}").as_str()) {
            return Ok(self.failed("This sign-in came back from somewhere else. Connect the assistant again."));
        }
        let mut back = Url::parse(&row.string("redirect_uri")).map_err(|_| Error::other("Invalid URL"))?;
        let mut base_pairs: Vec<(String, String)> = Vec::new();
        if let Some(state) = row.str("client_state") {
            base_pairs.push(("state".into(), state));
        }
        base_pairs.push(("iss".into(), self.issuer.clone()));
        let pairs: Vec<(&str, &str)> = base_pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        set_query(&mut back, &pairs);
        let row_id = row.string("id");
        let finish_id = row_id.clone();
        let finish = |mut back: Url| async move {
            self.execute("DELETE FROM identity.front_requests WHERE id = $1 AND code_sha256 IS NULL", params![finish_id.as_str()]).await?;
            set_query(&mut back, &[("error", "access_denied"), ("error_description", "the sign-in did not finish")]);
            Ok::<_, Error>(redirect(302, back.as_str()))
        };
        let code = single(&params, "code").map(str::to_owned);
        let Some(code) = code.filter(|_| params.get("error").is_none()) else { return finish(back).await };
        let client_id = row.string("client_id");
        let name = match self.client(&client_id).await? {
            Ok(who) => who.name,
            Err(_) => "An assistant".to_owned(),
        };
        let Some(stand_in) = self.options.mcp.stand_in(&host, &client_id, &name, &self.callback).await? else { return finish(back).await };
        let mut form = Form::default();
        for (key, value) in [("grant_type", "authorization_code"), ("code", code.as_str()), ("redirect_uri", self.callback.as_str()), ("client_id", stand_in.client_id.as_str()), ("code_verifier", verifier.as_str())] {
            form.append(key, value);
        }
        let mut headers = HeaderMap::new();
        headers.insert("content-type", HeaderValue::from_static("application/x-www-form-urlencoded"));
        headers.insert("accept", HeaderValue::from_static("application/json"));
        let exchange_url = Url::parse(&format!("https://{host}/oauth/v2/token")).map_err(|_| Error::other("Invalid URL"))?;
        let exchange = Request { method: Method::POST, url: exchange_url, headers, peer: None, body: Some(Bytes::from(form.serialize())) };
        let exchanged = self.options.pass_through.answer(&exchange, &host).await?;
        let body = if exchanged.ok() { exchanged.json().ok() } else { None };
        let subject = body.as_ref().and_then(|b| b.get("access_token")).and_then(Value::as_str).and_then(decode_jwt).and_then(|claims| match claims.get("sub") {
            None | Some(Value::Null) => None,
            Some(Value::String(sub)) => Some(sub.clone()),
            Some(other) => Some(madops_base_core::json::stringify(other)),
        });
        let Some(subject) = subject else { return finish(back).await };
        let approved = self
            .query("SELECT user_id, grant_id, identity.subject_user($2, $3) = user_id AS same FROM identity.front_requests WHERE id = $1", params![row_id.as_str(), host.as_str(), subject.as_str()])
            .await?;
        if approved.first().and_then(|r| r.bool("same")) != Some(true) || approved.first().and_then(|r| r.str("grant_id")).is_none() {
            return finish(back).await;
        }
        let issued = token(CODE_PREFIX);
        self.execute("UPDATE identity.front_requests SET code_sha256 = $2, approved_at = now() WHERE id = $1 AND code_sha256 IS NULL", params![row_id.as_str(), sha256_hex(&issued).as_str()]).await?;
        set_query(&mut back, &[("code", issued.as_str())]);
        Ok(redirect(302, back.as_str()))
    }

    async fn tokens(&self, family: &str, client_id: &str, resource: &str, binding: &FrontBinding) -> Result<Answer, Error> {
        let access = token(FRONT_ACCESS_PREFIX);
        let refresh = token(REFRESH_PREFIX);
        let insert = "INSERT INTO identity.front_tokens (token_sha256, kind, family, client_id, resource, host, account_id, brand_id, user_id, grant_id, signed_in_at, expires_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, now() + make_interval(secs => $12))";
        let signed_in = ms_text(binding.signed_in_at);
        for (value, kind, seconds) in [(&access, "access", ACCESS_SECONDS), (&refresh, "refresh", REFRESH_DAYS * 86_400)] {
            self.execute(
                insert,
                &[
                    sha256_hex(value).as_str().into(),
                    kind.into(),
                    family.into(),
                    client_id.into(),
                    resource.into(),
                    binding.host.as_str().into(),
                    binding.account_id.as_str().into(),
                    binding.brand_id.as_str().into(),
                    binding.user_id.as_str().into(),
                    binding.grant_id.as_str().into(),
                    signed_in.as_str().into(),
                    seconds.to_string().as_str().into(),
                ],
            )
            .await?;
        }
        Ok(json_answer(200, &json!({ "access_token": access, "token_type": "Bearer", "expires_in": ACCESS_SECONDS, "refresh_token": refresh, "scope": "offline_access" }), &[]))
    }

    async fn exchange(&self, request: &Request, client_address: Option<&str>) -> Result<Answer, Error> {
        static VERIFIER: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z0-9._~-]{43,128}$").expect("verifier"));
        let form = Form::parse(&body_text(request));
        let client_id = single(&form, "client_id").unwrap_or("").to_owned();
        if client_id.is_empty() {
            return Ok(error_answer(401, "invalid_client", "name the client_id"));
        }
        if self.flooded(&format!("token {} {client_id}", client_address.unwrap_or("unknown")), PER_MINUTE) {
            return Ok(error_answer(429, "slow_down", "too many requests for this client; try again in a minute"));
        }
        let asked = form.get_all("resource");
        if asked.len() > 1 {
            return Ok(error_answer(400, "invalid_target", "name one resource"));
        }
        let resource = if asked.is_empty() { None } else { self.canonical(asked[0]) };
        if asked.len() == 1 && resource.is_none() {
            return Ok(error_answer(400, "invalid_target", &format!("the resource is not served here; use {}", self.issuer)));
        }
        let grant = single(&form, "grant_type");
        if grant == Some("authorization_code") {
            let code = single(&form, "code").unwrap_or("");
            let verifier = single(&form, "code_verifier").unwrap_or("");
            let rows = self
                .query(&format!("DELETE FROM identity.front_requests WHERE code_sha256 = $1 AND approved_at > now() - make_interval(mins => {CODE_MINUTES}) RETURNING *"), params![sha256_hex(code).as_str()])
                .await?;
            let fails = || error_answer(400, "invalid_grant", "the code was not given to this client at this redirect_uri, or is used or old; sign in again");
            let Some(row) = rows.first() else { return Ok(fails()) };
            let redirect_uri = row.string("redirect_uri");
            if row.string("client_id") != client_id || redirect_uri != single(&form, "redirect_uri").unwrap_or(&redirect_uri) {
                return Ok(fails());
            }
            if !VERIFIER.is_match(verifier) || !same_text(&challenge_of(verifier), &row.string("code_challenge"))? {
                return Ok(fails());
            }
            let (Some(host), Some(account_id), Some(brand_id), Some(user_id), Some(grant_id), Some(approved_at)) =
                (row.str("host"), row.str("account_id"), row.str("brand_id"), row.str("user_id"), row.str("grant_id"), row.ms("approved_at"))
            else {
                return Ok(fails());
            };
            if client_id.starts_with(CLIENT_PREFIX) {
                self.execute("UPDATE identity.front_clients SET used_at = now() WHERE client_id = $1", params![client_id.as_str()]).await?;
            }
            let binding = FrontBinding { client_id: client_id.clone(), host, account_id, brand_id, user_id, grant_id, signed_in_at: approved_at };
            return self.tokens(&row.string("id"), &client_id, &row.string("resource"), &binding).await;
        }
        if grant == Some("refresh_token") {
            let presented = single(&form, "refresh_token").unwrap_or("").to_owned();
            let rows = self.query("SELECT * FROM identity.front_tokens WHERE token_sha256 = $1 AND kind = 'refresh'", params![sha256_hex(&presented).as_str()]).await?;
            let fails = || error_answer(400, "invalid_grant", "the refresh token is not valid; sign in again");
            let Some(row) = rows.first() else { return Ok(fails()) };
            if row.string("client_id") != client_id || row.ms("expires_at").unwrap_or(0) <= self.now() {
                return Ok(fails());
            }
            let family = row.string("family");
            if let Some(revoked_at) = row.ms("revoked_at") {
                if self.now() - revoked_at > REUSE_GRACE_SECONDS * 1000 {
                    self.execute("UPDATE identity.front_tokens SET revoked_at = coalesce(revoked_at, now()), expires_at = least(expires_at, now()) WHERE family = $1", params![family.as_str()]).await?;
                    return Ok(fails());
                }
            }
            let host = row.string("host");
            let here = self.query("SELECT account_id, brand_id, kind, account_id = tenancy.install_account_id() AS staff FROM identity.host_brand($1)", params![host.as_str()]).await?;
            let Some(place) = here.first() else { return Ok(fails()) };
            if place.str("kind").as_deref() != Some("app")
                || (place.bool("staff") == Some(true) && !madops_base_core::staff_mcp::enabled())
                || place.string("account_id") != row.string("account_id")
                || place.string("brand_id") != row.string("brand_id")
            {
                return Ok(fails());
            }
            self.execute("UPDATE identity.front_tokens SET revoked_at = now() WHERE token_sha256 = $1 AND revoked_at IS NULL", params![sha256_hex(&presented).as_str()]).await?;
            self.execute("DELETE FROM identity.front_tokens WHERE expires_at < now() - interval '1 day'", &[]).await?;
            let binding = FrontBinding {
                client_id: client_id.clone(),
                host,
                account_id: row.string("account_id"),
                brand_id: row.string("brand_id"),
                user_id: row.string("user_id"),
                grant_id: row.string("grant_id"),
                signed_in_at: row.ms("signed_in_at").unwrap_or(0),
            };
            return self.tokens(&family, &client_id, &row.string("resource"), &binding).await;
        }
        Ok(error_answer(400, "unsupported_grant_type", "authorization_code or refresh_token"))
    }

    async fn revoke(&self, request: &Request) -> Result<Answer, Error> {
        let form = Form::parse(&body_text(request));
        let presented = single(&form, "token").unwrap_or("").to_owned();
        let client_id = single(&form, "client_id").unwrap_or("").to_owned();
        let hashed = sha256_hex(&presented);
        let rows = self.query("SELECT family, client_id, kind FROM identity.front_tokens WHERE token_sha256 = $1", params![hashed.as_str()]).await?;
        if let Some(row) = rows.first().filter(|r| client_id.is_empty() || r.string("client_id") == client_id) {
            if row.str("kind").as_deref() == Some("refresh") {
                self.execute("UPDATE identity.front_tokens SET revoked_at = coalesce(revoked_at, now()), expires_at = least(expires_at, now()) WHERE family = $1", params![row.string("family").as_str()])
                    .await?;
            } else {
                self.execute("UPDATE identity.front_tokens SET revoked_at = now() WHERE token_sha256 = $1 AND revoked_at IS NULL", params![hashed.as_str()]).await?;
            }
        }
        Ok(plain(200, None, &[("cache-control", "no-store")]))
    }

    pub fn is_mcp(&self, pathname: &str) -> bool {
        pathname == "/" || pathname == "/mcp"
    }

    pub async fn fetch(&self, request: &Request, client_address: Option<&str>) -> Result<axum::response::Response, Error> {
        Ok(self.answer(request, client_address).await?.into_response())
    }

    pub async fn answer(&self, request: &Request, client_address: Option<&str>) -> Result<Answer, Error> {
        let url = request.url.clone();
        let path = url.path();
        let method = &request.method;
        let read = *method == Method::GET || *method == Method::HEAD;
        let refuse = |allow: Option<&str>| match allow {
            Some(allow) => plain(405, None, &[("allow", allow)]),
            None => plain(405, None, &[]),
        };
        if path == "/.well-known/oauth-protected-resource" || path == "/.well-known/oauth-protected-resource/mcp" {
            return Ok(if read { self.protected_resource(&url) } else { refuse(None) });
        }
        if let Some(challenge) = self.options.openai_apps_challenge.as_deref().filter(|c| !c.is_empty() && path == "/.well-known/openai-apps-challenge") {
            return Ok(if read { plain(200, Some(challenge), &[("content-type", "text/plain; charset=utf-8")]) } else { refuse(None) });
        }
        if path == "/.well-known/oauth-authorization-server" {
            return Ok(if read { self.authorization_server() } else { refuse(None) });
        }
        if path == MCP_REGISTER_PATH {
            return if *method == Method::POST { self.register(request, client_address).await } else { Ok(refuse(Some("POST"))) };
        }
        if path == "/oauth/v2/authorize" {
            return if *method == Method::GET { self.authorize(request, &url, client_address).await } else { Ok(refuse(Some("GET"))) };
        }
        if path == "/oauth/mcp/workspace" {
            return if *method == Method::POST { self.choose_workspace(request, client_address).await } else { Ok(refuse(Some("POST"))) };
        }
        if path == "/oauth/mcp/continue" {
            return if *method == Method::GET { self.continue_to(request, &url, client_address).await } else { Ok(refuse(Some("GET"))) };
        }
        if path == MCP_CALLBACK_PATH {
            return if *method == Method::GET { self.landed(request, &url).await } else { Ok(refuse(Some("GET"))) };
        }
        if path == "/oauth/v2/token" {
            return if *method == Method::POST { self.exchange(request, client_address).await } else { Ok(refuse(Some("POST"))) };
        }
        if path == "/oauth/v2/revoke" {
            return if *method == Method::POST { self.revoke(request).await } else { Ok(refuse(Some("POST"))) };
        }
        if read && request.header("accept").unwrap_or_default().contains("text/html") {
            if let Some(app_host) = &self.options.app_host {
                return Ok(plain(302, None, &[("location", &format!("https://{app_host}/")), ("cache-control", "no-store")]));
            }
        }
        Ok(json_answer(404, &json!({ "error": "not_found" }), &[]))
    }

    pub fn challenge(&self, url: &Url) -> String {
        let path = if url.path() == "/mcp" { "/mcp" } else { "" };
        let surface = match Form::parse(url.query().unwrap_or("")).get("tools") {
            Some(t @ ("lean" | "code")) => format!("?tools={t}"),
            _ => String::new(),
        };
        format!("Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource{path}{surface}\"", self.issuer)
    }

    pub async fn find(&self, presented: &str) -> Result<Option<FrontBinding>, Error> {
        if !presented.starts_with(FRONT_ACCESS_PREFIX) {
            return Ok(None);
        }
        let rows = self
            .query("SELECT * FROM identity.front_tokens WHERE token_sha256 = $1 AND kind = 'access' AND revoked_at IS NULL AND expires_at > now()", params![sha256_hex(presented).as_str()])
            .await?;
        Ok(rows.first().map(|row| FrontBinding {
            client_id: row.string("client_id"),
            host: row.string("host"),
            account_id: row.string("account_id"),
            brand_id: row.string("brand_id"),
            user_id: row.string("user_id"),
            grant_id: row.string("grant_id"),
            signed_in_at: row.ms("signed_in_at").unwrap_or(0),
        }))
    }
}

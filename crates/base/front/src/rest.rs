// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, LazyLock, Mutex};

use axum::http::header::{ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_EXPOSE_HEADERS};
use axum::http::{HeaderValue, Method};
use indexmap::IndexMap;
use madops_base_core::context::{CallResult, VisitorPage};
use madops_base_core::error::{Error, ErrorCode, KeyEnded, ToolError, unauthenticated};
use madops_base_core::tenant::{PrincipalKind, TenantContext};
use madops_base_core::tool::{IngressAddress, IngressRequest, Surface, Tool, ToolScope};
use madops_base_identity::{Authenticate, Authenticated, SignedIn};
use madops_base_record::{country::place_language, place_of};
use madops_base_runtime::{CallOptions, Runtime};
use madops_base_schema::{PART_OF_REFUSED, names_part_of};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::paths::PathPattern;
use crate::reply::{Answer, Reply};
use crate::{Incoming, origin_host};

pub const OPERATION_ID_HEADER: &str = "Operation-Id";
pub const APPROVAL_ID_HEADER: &str = "Approval-Id";
pub const SUB_ACCOUNT_HEADER: &str = "Sub-Account-Id";
pub const VISITOR_SESSION_HEADER: &str = "Visitor-Session";
const PAGE_LANGUAGE_HEADER: &str = "Content-Language";
const PAGE_LANGUAGE_MS: i64 = 60_000;
pub const KEY_QUOTA: (i64, i64) = (100, 10);
pub const VISITOR_QUOTA_ADDRESS: (i64, i64) = (600, 60);
pub const VISITOR_QUOTA_HOST: (i64, i64) = (20_000, 60);
pub const VISITOR_QUOTA_MESSAGE: &str = "Too many requests, try again shortly.";
const ORIGIN_REFUSED: &str = "This cannot be called from a page on";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestRoute {
    pub method: Method,
    pub path: String,
}

pub fn rest_route(tool: &Tool) -> RestRoute {
    RestRoute { method: if tool.changes() { Method::POST } else { Method::GET }, path: format!("/{}", tool.name.split('.').collect::<Vec<_>>().join("/")) }
}

fn refused_for_origin(error: &ToolError) -> bool {
    error.code == ErrorCode::Forbidden && error.message.starts_with(ORIGIN_REFUSED)
}

fn for_people(tools: &madops_base_runtime::Registry, mut error: ToolError) -> ToolError {
    static NAMES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z][a-z0-9-]*(?:\.[a-z][a-z0-9-]*)+").expect("tool names"));
    static BRACKETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\([^()]*\)").expect("brackets"));
    let said = |text: &str| {
        let open = BRACKETS.replace_all(text, |found: &regex::Captures<'_>| if NAMES.find_iter(&found[0]).any(|name| tools.get(name.as_str()).is_some()) { String::new() } else { found[0].to_owned() });
        NAMES.replace_all(&open, |found: &regex::Captures<'_>| tools.get(&found[0]).map_or_else(|| found[0].to_owned(), |tool| format!("“{}”", tool.title))).into_owned()
    };
    error.message = said(&error.message);
    for field in error.fields.iter_mut().flatten() {
        field.message = said(&field.message);
    }
    error
}

#[derive(Clone)]
enum Served {
    Tool(Arc<Tool>),
    FormOn(Arc<Tool>),
    Ingress(Arc<Tool>),
}

pub type HostOf = Arc<dyn Fn(&Incoming) -> String + Send + Sync>;

pub struct Received {
    pub surface: Surface,
    pub request: IngressRequest,
}

pub async fn receive(runtime: &Runtime, name: &str, input: Value, options: Received) -> CallResult {
    runtime.receive(name, input, madops_base_runtime::ReceiveOptions { surface: Some(options.surface), request: Some(options.request) }).await
}

struct AddressRoute {
    pattern: PathPattern,
    tool: Arc<Tool>,
    address: IngressAddress,
}

pub struct Rest {
    runtime: Runtime,
    authenticate: Arc<Authenticate>,
    host_of: HostOf,
    routes: HashMap<(Method, String), Served>,
    addresses: Vec<AddressRoute>,
    preflighted: BTreeMap<String, bool>,
    key_paths: BTreeSet<String>,
    turnstile_paths: BTreeSet<String>,
    parsers: Mutex<HashMap<&'static str, Arc<QueryParser>>>,
    languages: Mutex<HashMap<String, (i64, &'static str)>>,
    link_key: Option<Vec<u8>>,
}

static INVALID_JSON: LazyLock<Value> = LazyLock::new(|| json!({ "\u{0}invalid json": true }));

impl Rest {
    pub fn new(runtime: Runtime, authenticate: Arc<Authenticate>, host_of: HostOf) -> Self {
        let mut rest = Self { runtime: runtime.clone(), authenticate, host_of, routes: HashMap::new(), addresses: Vec::new(), preflighted: BTreeMap::new(), key_paths: BTreeSet::new(), turnstile_paths: BTreeSet::new(), parsers: Mutex::new(HashMap::new()), languages: Mutex::new(HashMap::new()), link_key: None };
        for tool in runtime.registry().tools() {
            let route = rest_route(tool);
            if tool.ingress.is_some() {
                rest.routes.entry((Method::POST, route.path.clone())).or_insert_with(|| Served::Ingress(tool.clone()));
                if let Some(address) = tool.ingress.as_ref().and_then(|ingress| ingress.address.clone()) {
                    rest.addresses.push(AddressRoute { pattern: PathPattern::of(address.path), tool: tool.clone(), address });
                }
                continue;
            }
            rest.routes.entry((route.method.clone(), route.path.clone())).or_insert_with(|| Served::Tool(tool.clone()));
            if tool.principals.contains(&PrincipalKind::App) {
                rest.key_paths.insert(route.path.clone());
            }
            if tool.visitor.as_ref().is_some_and(|v| v.turnstile) {
                rest.turnstile_paths.insert(route.path.clone());
            }
            if tool.visitor.is_some() {
                rest.preflight(&route.path, false);
            }
            if tool.limited_object.is_some() {
                rest.preflight(&route.path, true);
            }
            let page = tool.visitor.as_ref().filter(|v| v.host).and_then(|v| v.form_on).and_then(|on| runtime.registry().get(on));
            if let Some(page) = page {
                if !page.changes() && tool.changes() {
                    let path = rest_route(&page).path;
                    rest.preflight(&path, false);
                    rest.routes.entry((Method::POST, path)).or_insert_with(|| Served::FormOn(tool.clone()));
                }
            }
        }
        for tool in runtime.registry().tools().iter().filter(|tool| !tool.changes() && tool.ingress.is_none()) {
            rest.routes.entry((Method::POST, rest_route(tool).path)).or_insert_with(|| Served::Tool(tool.clone()));
        }
        rest
    }

    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    pub fn with_link_key(mut self, key: Option<Vec<u8>>) -> Self {
        self.link_key = key;
        self
    }

    async fn tool_link(&self, key: &[u8], token: &str, request: &Incoming) -> Result<Answer, Error> {
        let now = self.runtime.now();
        let link = madops_base_kit::read_tool_link(key, token, now);
        let tool = link.as_ref().and_then(|link| self.runtime.registry().get(&link.tool));
        if link.is_none() && madops_base_kit::tool_link_expired(key, token, now) {
            return Ok(Reply::default().error(&ToolError::new(ErrorCode::NotFound, "This link expired. Ask for a new one where you got it.")));
        }
        let (Some(link), Some(tool)) = (link, tool) else {
            return Ok(Reply::default().error(&ToolError::new(ErrorCode::NotFound, "This link does not open anything, or it expired.")));
        };
        if tool.changes() {
            return Ok(Reply::default().error(&ToolError::new(ErrorCode::NotFound, "This link does not open anything, or it expired.")));
        }
        let mut asked = request.clone();
        asked.method = Method::GET;
        asked.body = None;
        asked.headers.remove(SUB_ACCOUNT_HEADER);
        if let Some(sub_account) = &link.sub_account_id {
            if let Ok(value) = axum::http::HeaderValue::from_str(sub_account) {
                asked.headers.insert(SUB_ACCOUNT_HEADER, value);
            }
        }
        let signed_in = self.authenticate.authenticate(&asked).await?;
        let auth = match signed_in {
            SignedIn::Caller(caller) => caller,
            refused => {
                let mut reply = Reply::default();
                reply.header("WWW-Authenticate", "Bearer error=\"invalid_token\"");
                let error = match refused {
                    SignedIn::KeyEnded(why) => madops_base_core::error::key_ended(why),
                    _ => unauthenticated(),
                };
                return Ok(reply.error(&error));
            }
        };
        let options = CallOptions::new(auth.tenant.clone(), auth.surface);
        Ok(send_result(Reply::default(), self.runtime.run(tool.name, Value::Object(link.input.clone()), options).await, false))
    }

    fn preflight(&mut self, path: &str, scoped: bool) {
        let known = self.preflighted.get(path).copied();
        self.preflighted.insert(path.to_owned(), scoped || known == Some(true));
    }

    fn cross_origin(&self, request: &Incoming) -> Option<String> {
        let origin = request.header("origin").filter(|o| !o.is_empty())?;
        let host = origin_host(&origin);
        if host.is_some_and(|h| h == (self.host_of)(request).to_lowercase()) { None } else { Some(origin) }
    }

    pub async fn answer(&self, request: &Incoming) -> Option<Answer> {
        let path = crate::paths::route_path(request.url.path());
        if request.method == Method::OPTIONS {
            let Some(scoped) = self.preflighted.get(path.as_ref()).copied() else {
                return self.key_paths.contains(path.as_ref()).then(key_preflight);
            };
            let origin = self.cross_origin(request);
            let mut reply = Reply::default();
            if let Some(origin) = origin {
                reply.header("Access-Control-Allow-Origin", origin);
                reply.header("Access-Control-Allow-Methods", "GET, POST");
                let allowed = if scoped {
                    format!("content-type, {VISITOR_SESSION_HEADER}, authorization, {SUB_ACCOUNT_HEADER}, {OPERATION_ID_HEADER}")
                } else {
                    format!("content-type, {VISITOR_SESSION_HEADER}, {OPERATION_ID_HEADER}{}", if self.turnstile_paths.contains(path.as_ref()) { ", Turnstile-Response" } else { "" })
                };
                reply.header("Access-Control-Allow-Headers", allowed);
                reply.header("Access-Control-Max-Age", "600");
                reply.header("Vary", "Origin");
            }
            return Some(reply.empty(204));
        }
        let method = if request.method == Method::HEAD { Method::GET } else { request.method.clone() };
        let Some(served) = self.routes.get(&(method.clone(), path.to_string())).cloned() else {
            if request.method == Method::GET || request.method == Method::HEAD {
                let key = self.link_key.as_ref()?;
                let token = path.strip_prefix(madops_base_kit::TOOL_LINK_PATH).filter(|t| !t.is_empty() && !t.contains('/'))?;
                let token = crate::paths::route_param(token);
                return Some(match self.tool_link(key, &token, request).await {
                    Ok(answer) => answer,
                    Err(error) => crate::handler_failed(&error),
                });
            }
            if request.method != Method::POST {
                return None;
            }
            let (route, params) = self.addresses.iter().find_map(|route| route.pattern.matches_decoded(&path).map(|params| (route, params)))?;
            return Some(self.at_address(route, params, request).await);
        };
        Some(match served {
            Served::Tool(tool) => {
                let get = method == Method::GET;
                let input = if get { self.from_query(&tool, request) } else { body_input(request) };
                self.serve(&tool, request, input).await
            }
            Served::FormOn(tool) => {
                let body = body_input(request);
                let input = match body {
                    Value::Object(posted) if Value::Object(posted.clone()) != *INVALID_JSON => {
                        let mut merged = match self.from_query(&tool, request) {
                            Value::Object(query) => query,
                            _ => Map::new(),
                        };
                        merged.extend(posted);
                        Value::Object(merged)
                    }
                    other => other,
                };
                self.serve(&tool, request, input).await
            }
            Served::Ingress(tool) => {
                let body = body_text(request);
                let input = if crate::log::js_trim(&body).is_empty() {
                    Value::Object(Map::new())
                } else {
                    match parse_json(&body) {
                        Some(input) => input,
                        None => return Some(Reply::default().error(&unauthenticated())),
                    }
                };
                let received = Received { surface: Surface::Rest, request: IngressRequest { body: Some(body), headers: lowered_headers(request), now: None } };
                send_result(Reply::default(), receive(&self.runtime, tool.name, input, received).await, false)
            }
        })
    }

    async fn at_address(&self, route: &AddressRoute, params: BTreeMap<String, String>, request: &Incoming) -> Answer {
        let body = body_text(request);
        let Some(parsed) = parse_json(&body) else { return Reply::default().error(&ToolError::invalid("The body is not JSON.")) };
        if let Some(exists) = &route.address.exists {
            match exists(&params).await {
                Ok(true) => {}
                Ok(false) => return Reply::default().error(&ToolError::new(ErrorCode::NotFound, "Not found.")),
                Err(error) => return crate::handler_failed(&error),
            }
        }
        let input = (route.address.input)(&params, &parsed);
        let received = Received { surface: Surface::Rest, request: IngressRequest { body: Some(body), headers: lowered_headers(request), now: None } };
        send_result(Reply::default(), receive(&self.runtime, route.tool.name, input, received).await, false)
    }

    fn from_query(&self, tool: &Arc<Tool>, request: &Incoming) -> Value {
        let parser = {
            let mut parsers = self.parsers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            parsers.entry(tool.name).or_insert_with(|| Arc::new(QueryParser::of(tool))).clone()
        };
        parser.input(request.url.query().unwrap_or(""))
    }

    async fn serve(&self, tool: &Arc<Tool>, request: &Incoming, input: Value) -> Answer {
        let mut answer = match self.serve_inner(tool, request, input).await {
            Ok(answer) => answer,
            Err(error) => crate::handler_failed(&error),
        };
        if madops_base_identity::carries_key(request) {
            answer.headers_mut().insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
            answer.headers_mut().insert(ACCESS_CONTROL_EXPOSE_HEADERS, HeaderValue::from_static(OPERATION_ID_HEADER));
        }
        answer
    }

    async fn serve_inner(&self, tool: &Arc<Tool>, request: &Incoming, input: Value) -> Result<Answer, Error> {
        let mut reply = Reply::default();
        let anonymous = tool.visitor.is_some() && !request.has_header("authorization");
        let signed_in = if anonymous { None } else { Some(self.authenticate.authenticate(request).await?) };
        let auth: Option<Authenticated> = match &signed_in {
            Some(SignedIn::Caller(caller)) => Some((**caller).clone()),
            _ => None,
        };
        let embed = if tool.limited_object.is_none() || anonymous {
            None
        } else if let Some(auth) = &auth {
            scoped_origin(tool, &auth.tenant, self.cross_origin(request))
        } else {
            self.cross_origin(request)
        };
        if let Some(embed) = embed {
            reply.header("Access-Control-Allow-Origin", embed);
            reply.header("Vary", "Origin");
        }
        let kind = auth.as_ref().map(|a| a.tenant.principal.kind);
        if madops_base_runtime::hidden::answers_as_missing(tool, kind) {
            return Ok(self.no_route(reply, request, kind));
        }
        if !anonymous && auth.is_none() {
            let elsewhere = signed_in == Some(SignedIn::KeyEnded(KeyEnded::SubAccount));
            reply.header("WWW-Authenticate", if elsewhere { "Bearer error=\"insufficient_scope\"" } else { "Bearer error=\"invalid_token\"" });
            let error = match &signed_in {
                Some(SignedIn::KeyEnded(why)) => madops_base_core::error::key_ended(*why),
                _ => unauthenticated(),
            };
            return Ok(reply.error(&error));
        }
        let query_keys = request.url.query_pairs().map(|(k, _)| k.into_owned()).collect::<Vec<_>>();
        if request.headers.keys().any(|k| names_part_of(k.as_str())) || query_keys.iter().any(|k| names_part_of(k)) {
            return Ok(reply.error(&ToolError::invalid(PART_OF_REFUSED)));
        }
        if input == *INVALID_JSON {
            return Ok(reply.error(&if anonymous { unauthenticated() } else { ToolError::invalid("The request body is not valid JSON.") }));
        }
        let visitor = if anonymous { self.visitor_of(tool, request, &input).await? } else { None };
        let Some(caller) = auth.clone().or_else(|| visitor.clone()) else { return Ok(reply.error(&unauthenticated())) };
        if let Some(session) = &caller.visitor_session {
            reply.header(VISITOR_SESSION_HEADER, session.clone());
        }
        let refused = match &visitor {
            Some(visitor) => self.over_visitor_quota(&visitor.tenant, &(self.host_of)(request), visitor.client_address.as_deref()).await?,
            None => self.over_key_quota(&caller.tenant).await?,
        };
        if let Some(refused) = refused {
            return Ok(reply.error(&refused));
        }
        let origin = if visitor.is_some() { self.cross_origin(request) } else { None };
        let page_host = if visitor.is_some() && tool.visitor.as_ref().is_some_and(|v| v.turnstile) {
            match &origin {
                None => Some((self.host_of)(request)),
                Some(origin) => origin_host(origin),
            }
        } else {
            None
        };
        let mut options = CallOptions::new(caller.tenant.clone(), caller.surface);
        if let Some(host) = page_host {
            let hostname = reqwest::Url::parse(&format!("https://{host}")).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or(host);
            options.visitor_page = Some(VisitorPage { hostname, response: request.header("Turnstile-Response") });
        }
        options.origin = origin.clone();
        options.operation_id = request.header(OPERATION_ID_HEADER).map(Value::String);
        options.approval_id = request.header(APPROVAL_ID_HEADER);
        options.client_address = caller.client_address.clone();
        options.client_place = caller.client_place.clone();
        options.client_agent = caller.client_agent.clone();
        #[cfg(feature = "harness")]
        crate::harness::lose_commit(&mut options, tool.name);
        let result = self.runtime.run(tool.name, input, options).await;
        if let CallResult::Err(error) = &result {
            if madops_base_runtime::hidden::is_unknown_tool(error, tool.name) {
                return Ok(self.no_route(reply, request, Some(caller.tenant.principal.kind)));
            }
        }
        if let Some(origin) = origin {
            if !matches!(&result, CallResult::Err(error) if refused_for_origin(error)) {
                reply.header("Access-Control-Allow-Origin", origin);
                reply.header("Access-Control-Expose-Headers", VISITOR_SESSION_HEADER);
                reply.header("Vary", "Origin");
            }
        }
        if let Some(language) = self.page_language(&caller.tenant).await {
            reply.header(PAGE_LANGUAGE_HEADER, language);
        }
        let result = match result {
            CallResult::Err(error) if visitor.is_some() || caller.surface == Surface::Web => CallResult::Err(for_people(self.runtime.registry(), error)),
            other => other,
        };
        if auth.is_some() && request.method == Method::GET && tool.name.ends_with(".list") {
            return Ok(send_list_result(reply, result, visitor.is_some(), request.header("Accept-Encoding")).await);
        }
        Ok(send_result(reply, result, visitor.is_some()))
    }

    pub fn no_route(&self, reply: Reply, request: &Incoming, kind: Option<PrincipalKind>) -> Answer {
        let path = crate::paths::route_path(request.url.path());
        let name = path.split('/').filter(|p| !p.is_empty()).collect::<Vec<_>>().join(".");
        let closest = self.runtime.registry().closest(&name, 4, kind);
        let same = self.runtime.registry().get(&name).filter(|_| closest.contains(&name)).map(|tool| rest_route(&tool).method).filter(|method| *method != request.method);
        let suggestions: Vec<String> = closest
            .into_iter()
            .filter(|candidate| *candidate != name || same.is_some())
            .take(3)
            .map(|candidate| match self.runtime.registry().get(&candidate) {
                Some(tool) => {
                    let route = rest_route(&tool);
                    format!("{} {}", route.method, route.path)
                }
                None => candidate,
            })
            .collect();
        let error = ToolError::new(ErrorCode::UnknownTool, format!("There is no route {} {path}.{}", request.method, same.map(|method| format!(" Call it with {method}.")).unwrap_or_default())).with_suggestions(suggestions);
        reply.error(&error)
    }

    async fn over_key_quota(&self, tenant: &TenantContext) -> Result<Option<ToolError>, Error> {
        if tenant.principal.kind != PrincipalKind::App {
            return Ok(None);
        }
        let (calls, seconds) = KEY_QUOTA;
        let Some(wait) = self.runtime.take_key_quota(tenant, calls, seconds).await? else { return Ok(None) };
        let mut error = ToolError::new(
            ErrorCode::QuotaExceeded,
            format!("This key used its quota of {calls} calls every {seconds} seconds in this Sub-account. Try again in {wait} second{}.", if wait == 1 { "" } else { "s" }),
        );
        error.retry_after_seconds = Some(wait as u64);
        Ok(Some(error))
    }

    async fn over_visitor_quota(&self, tenant: &TenantContext, host: &str, address: Option<&str>) -> Result<Option<ToolError>, Error> {
        if tenant.principal.kind != PrincipalKind::Visitor {
            return Ok(None);
        }
        let mut waits = Vec::new();
        if let Some(address) = address.filter(|a| !a.is_empty()) {
            waits.extend(self.runtime.take_visitor_quota(tenant, &format!("a:{host}:{address}"), VISITOR_QUOTA_ADDRESS.0, VISITOR_QUOTA_ADDRESS.1).await?);
        }
        waits.extend(self.runtime.take_visitor_quota(tenant, &format!("h:{host}"), VISITOR_QUOTA_HOST.0, VISITOR_QUOTA_HOST.1).await?);
        if waits.is_empty() {
            return Ok(None);
        }
        let mut error = ToolError::new(ErrorCode::QuotaExceeded, VISITOR_QUOTA_MESSAGE);
        error.retry_after_seconds = Some(waits.into_iter().fold(1, i64::max) as u64);
        Ok(Some(error))
    }

    async fn page_language(&self, tenant: &TenantContext) -> Option<&'static str> {
        let customer = matches!(tenant.principal.kind, PrincipalKind::Visitor | PrincipalKind::Member) && tenant.sub_account_id.is_some();
        let database = self.runtime.database().filter(|_| customer)?;
        let place = place_of(tenant).ok()?;
        let (key, now) = (place.sub_account_id.clone(), self.runtime.now());
        let known = self.languages.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key).copied();
        if let Some((_, language)) = known.filter(|(at, _)| now - at < PAGE_LANGUAGE_MS) {
            return Some(language);
        }
        let language = database.system(move |db| async move { place_language(&db, &place).await }).await.ok()?;
        let mut languages = self.languages.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if languages.len() > 10_000 {
            languages.clear();
        }
        languages.insert(key, (now, language));
        Some(language)
    }

    async fn visitor_of(&self, tool: &Tool, request: &Incoming, input: &Value) -> Result<Option<Authenticated>, Error> {
        let Some(entry) = tool.visitor.as_ref() else { return Ok(None) };
        if !tool.principals.contains(&PrincipalKind::Visitor) {
            return Ok(None);
        }
        let given = if input.is_null() { Value::Object(Map::new()) } else { input.clone() };
        let data = tool.input.parse(&given).unwrap_or(given);
        let as_rest = |visitor: Authenticated| Authenticated { surface: Surface::Rest, ..visitor };
        if entry.host {
            if tool.scope == ToolScope::SubAccount {
                return Ok(None);
            }
            let visitor = self.authenticate.host_visitor(request, entry.portal_host).await?;
            let Some(visitor) = visitor else { return Ok(None) };
            if visitor.tenant.principal.kind != PrincipalKind::Visitor || visitor.tenant.sub_account_id.is_some() || !visitor.tenant.principal.id.starts_with("host:") {
                return Ok(None);
            }
            return Ok(Some(as_rest(visitor)));
        }
        let token = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (entry.token)(&data))).ok().flatten();
        let Some(token) = token.filter(|t| !t.value.is_empty()) else { return Ok(None) };
        let visitor = self.authenticate.visitor(request, &token).await?;
        let Some(visitor) = visitor else { return Ok(None) };
        if visitor.tenant.principal.kind != PrincipalKind::Visitor || visitor.tenant.sub_account_id.is_none() {
            return Ok(None);
        }
        Ok(Some(as_rest(visitor)))
    }
}

fn key_preflight() -> Answer {
    let mut reply = Reply::default();
    reply.header("Access-Control-Allow-Origin", "*");
    reply.header("Access-Control-Allow-Methods", "GET, POST");
    reply.header("Access-Control-Allow-Headers", format!("Authorization, Content-Type, {SUB_ACCOUNT_HEADER}, {OPERATION_ID_HEADER}, {APPROVAL_ID_HEADER}"));
    reply.header("Access-Control-Max-Age", "600");
    reply.empty(204)
}

fn scoped_origin(tool: &Tool, tenant: &TenantContext, origin: Option<String>) -> Option<String> {
    let limited = tenant.limited_to.as_ref()?;
    let wanted = limited.origin.as_ref()?;
    let origin = origin?;
    if !limited.tools.iter().any(|t| t == tool.name) {
        return None;
    }
    if origin.to_lowercase() == wanted.to_lowercase() { Some(origin) } else { None }
}

pub fn body_text(request: &Incoming) -> String {
    let bytes = request.body.as_deref().unwrap_or(&[]);
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF".as_slice()).unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn parse_json(text: &str) -> Option<Value> {
    serde_json::from_str::<Value>(text).ok().map(madops_base_core::json::normalize_numbers)
}

pub fn lowered_headers(request: &Incoming) -> BTreeMap<String, String> {
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in &request.headers {
        let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
        let name = name.as_str().to_lowercase();
        if name == "set-cookie" {
            headers.insert(name, value);
            continue;
        }
        headers.entry(name).and_modify(|kept| {
            kept.push_str(", ");
            kept.push_str(&value);
        }).or_insert(value);
    }
    headers
}

fn body_input(request: &Incoming) -> Value {
    let text = body_text(request);
    if crate::log::js_trim(&text).is_empty() {
        return Value::Object(Map::new());
    }
    parse_json(&text).unwrap_or_else(|| INVALID_JSON.clone())
}

async fn send_list_result(mut reply: Reply, result: CallResult, visitor: bool, accept: Option<String>) -> Answer {
    let CallResult::Ok { data, operation } = result else { return send_result(reply, result, visitor) };
    if let Some(operation) = &operation {
        reply.header(OPERATION_ID_HEADER, operation.id.clone());
    }
    let operation = match operation {
        Some(info) if visitor => json!({ "id": info.id }),
        Some(info) => serde_json::to_value(info).unwrap_or(Value::Null),
        None => Value::Null,
    };
    let mut answer = Map::new();
    answer.insert("data".into(), data);
    answer.insert("operation".into(), operation);
    let body = madops_base_core::json::stringify(&Value::Object(answer));
    reply.header("Content-Type", "application/json");
    if body.encode_utf16().count() >= 2048 {
        reply.append("Vary", "Accept-Encoding");
        let encoded = match accept.as_deref() {
            Some(accept) if !accept.is_empty() => crate::web::encode_json(body.clone(), accept).await,
            _ => None,
        };
        if let Some((encoding, data)) = encoded {
            reply.header("Content-Encoding", encoding);
            return reply.body(200, None, data);
        }
    }
    reply.body(200, None, body.into_bytes())
}

pub fn send_result(mut reply: Reply, result: CallResult, visitor: bool) -> Answer {
    match result {
        CallResult::Err(error) => reply.error(&error),
        CallResult::Ok { data, operation } => {
            if let Some(operation) = &operation {
                reply.header(OPERATION_ID_HEADER, operation.id.clone());
            }
            let operation = match operation {
                Some(info) if visitor => json!({ "id": info.id }),
                Some(info) => serde_json::to_value(info).unwrap_or(Value::Null),
                None => Value::Null,
            };
            let mut answer = Map::new();
            answer.insert("data".into(), data);
            answer.insert("operation".into(), operation);
            reply.json(200, &Value::Object(answer))
        }
    }
}

struct QueryParser {
    fields: Map<String, Value>,
    required: BTreeSet<String>,
    lists: BTreeSet<String>,
}

static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-?(0|[1-9]\d*)(\.\d+)?([eE][+-]?\d+)?$").expect("number pattern"));

impl QueryParser {
    fn of(tool: &Tool) -> Self {
        let schema = tool.input.json_schema();
        let fields = schema.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
        let required = schema.get("required").and_then(Value::as_array).map(|r| r.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
        let lists = fields.iter().filter(|(_, schema)| is_list(schema)).map(|(key, _)| key.clone()).collect();
        Self { fields, required, lists }
    }

    fn input(&self, query: &str) -> Value {
        let mut grouped = IndexMap::<_, Vec<_>>::new();
        for (key, value) in form_urlencoded::parse(query.as_bytes()) {
            grouped.entry(key).or_default().push(value);
        }
        let mut input = Map::new();
        for (key, values) in grouped {
            if key == "__proto__" {
                continue;
            }
            let key = key.into_owned();
            let schema = self.fields.get(&key);
            let list = self.lists.contains(&key);
            if list && values.len() == 1 && values[0].is_empty() {
                input.insert(key, Value::Array(Vec::new()));
                continue;
            }
            let types = schema.map(|schema| if list { types_of(&items_of(schema)) } else { types_of(std::slice::from_ref(schema)) });
            let typed: Vec<Value> = values.into_iter().map(|value| match &types {
                None => Value::String(value.into_owned()),
                Some(types) => query_value(types, &value),
            }).collect();
            let one = typed.len() == 1 && !list;
            input.insert(key, if one { typed.into_iter().next().unwrap_or(Value::Null) } else { Value::Array(typed) });
        }
        for key in &self.lists {
            if self.required.contains(key) && !input.contains_key(key) {
                input.insert(key.clone(), Value::Array(Vec::new()));
            }
        }
        Value::Object(input)
    }
}

fn types_of(schemas: &[Value]) -> BTreeSet<String> {
    let mut types = BTreeSet::new();
    for schema in schemas {
        match schema.get("type") {
            Some(Value::String(one)) => {
                types.insert(one.clone());
            }
            Some(Value::Array(many)) => types.extend(many.iter().filter_map(Value::as_str).map(str::to_owned)),
            _ => {}
        }
        if schema.get("enum").is_some_and(Value::is_array) {
            types.insert("string".into());
        }
        for key in ["anyOf", "oneOf", "allOf"] {
            if let Some(Value::Array(choices)) = schema.get(key) {
                types.extend(types_of(choices));
            }
        }
    }
    types
}

fn items_of(schema: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(items) = schema.get("items").filter(|i| i.is_object()) {
        out.push(items.clone());
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(Value::Array(choices)) = schema.get(key) {
            for choice in choices {
                out.extend(items_of(choice));
            }
        }
    }
    if out.is_empty() { vec![schema.clone()] } else { out }
}

fn query_value(types: &BTreeSet<String>, value: &str) -> Value {
    if types.contains("string") {
        return Value::String(value.to_owned());
    }
    if types.contains("boolean") {
        if value == "true" || value == "1" {
            return Value::Bool(true);
        }
        if value == "false" || value == "0" {
            return Value::Bool(false);
        }
    }
    if (types.contains("number") || types.contains("integer")) && NUMBER.is_match(value) {
        if let Ok(number) = value.parse::<f64>() {
            return madops_base_core::json::num(number);
        }
    }
    if types.contains("null") && value == "null" {
        return Value::Null;
    }
    Value::String(value.to_owned())
}

fn is_list(schema: &Value) -> bool {
    schema.get("type").and_then(Value::as_str) == Some("array")
        || schema.get("type").and_then(Value::as_array).is_some_and(|t| t.iter().any(|v| v.as_str() == Some("array")))
        || ["anyOf", "oneOf"].iter().any(|key| schema.get(*key).and_then(Value::as_array).is_some_and(|choices| choices.iter().any(is_list)))
}

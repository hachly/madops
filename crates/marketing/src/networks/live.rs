// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use madops_base::seams::code_runtime::Network;
use madops_base::seams::engine::{LookupResult, SendResult};
use madops_base::seams::networks::SignIn;
use serde_json::{Map, Value, json};

use super::grants::{Grant, Keeper, RefreshPolicy, Tokens};
use super::http::{CallError, TroubleKind};
use super::stages::Stages;
use super::variants::ImageVariants;
use crate::providers::Provider;

pub type Now = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn graph_next(body: &Map<String, Value>) -> Option<String> {
    let paging = body.get("paging")?.as_object()?;
    let after = paging.get("cursors").and_then(Value::as_object).and_then(|c| c.get("after"));
    match (paging.get("next"), after) {
        (Some(Value::String(_)), Some(Value::String(after))) if !after.is_empty() => Some(after.clone()),
        _ => None,
    }
}

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "harness", derive(serde::Deserialize), serde(rename_all = "camelCase"))]
pub struct AppCredentials {
    pub client_id: String,
    pub client_secret: String,
    #[cfg_attr(feature = "harness", serde(default))]
    pub comments: bool,
}

#[derive(Clone)]
pub struct AdapterDeps {
    pub network: Arc<dyn Network>,
    pub keeper: Keeper,
    pub sign_in: Arc<dyn SignIn>,
    pub stages: Stages,
    pub now: Now,
    pub variants: Option<Arc<dyn ImageVariants>>,
}

#[derive(Clone)]
pub struct AdDeps {
    pub network: Arc<dyn Network>,
    pub keeper: Keeper,
    pub sign_in: Arc<dyn SignIn>,
    pub now: Now,
}

pub struct Ordered<T> {
    keys: Vec<String>,
    values: HashMap<String, T>,
}

impl<T> Default for Ordered<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Ordered<T> {
    pub fn new() -> Self {
        Self { keys: Vec::new(), values: HashMap::new() }
    }

    pub fn insert(&mut self, key: String, value: T) {
        if !self.values.contains_key(&key) {
            self.keys.push(key.clone());
        }
        self.values.insert(key, value);
    }

    pub fn slot(&mut self, key: &str) -> &mut T
    where
        T: Default,
    {
        if !self.values.contains_key(key) {
            self.keys.push(key.to_owned());
        }
        self.values.entry(key.to_owned()).or_default()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn has(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    pub fn take(&mut self, key: &str) -> Option<T> {
        let value = self.values.remove(key)?;
        self.keys.retain(|k| k != key);
        Some(value)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &T)> {
        self.keys.iter().filter_map(|k| self.values.get(k).map(|v| (k, v)))
    }

    pub fn get(&self, key: &str) -> Option<&T> {
        self.values.get(key)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.keys.iter().filter_map(|k| self.values.get(k))
    }

    pub fn into_values(mut self) -> Vec<T> {
        self.keys.iter().filter_map(|k| self.values.remove(k)).collect()
    }
}

pub fn read_to_of(posts: &[Value], more: bool) -> Option<String> {
    if !more {
        return None;
    }
    let mut oldest: Option<i64> = None;
    for p in posts {
        if let Some(at) = p["publishedAt"].as_str().and_then(madops_base::js::date_parse)
            && oldest.is_none_or(|o| at < o)
        {
            oldest = Some(at);
        }
    }
    Some(madops_base::json::iso_ms(oldest.unwrap_or(8_640_000_000_000_000)))
}

pub fn with_read_to(mut answer: Map<String, Value>, posts: &[Value], more: bool) -> Value {
    if let Some(read_to) = read_to_of(posts, more) {
        answer.insert("readTo".into(), json!(read_to));
    }
    Value::Object(answer)
}

pub const POST_PAGES: usize = 5;

pub struct PostsPage {
    pub items: Vec<Map<String, Value>>,
    pub next: Option<String>,
}

pub struct Listed {
    pub items: Vec<Map<String, Value>>,
    pub more: bool,
}

pub async fn paged_posts<R, Fut>(
    mut read: R,
    size: usize,
    id_of: impl Fn(&Map<String, Value>) -> Option<String>,
    time_of: impl Fn(&Map<String, Value>) -> Option<i64>,
    since: Option<&str>,
    pages: usize,
) -> Result<Listed, CallError>
where
    R: FnMut(Option<String>) -> Fut,
    Fut: std::future::Future<Output = Result<PostsPage, CallError>>,
{
    let mut items = Vec::new();
    let mut ids: HashSet<String> = HashSet::new();
    let until = since.and_then(madops_base::js::date_parse);
    let mut cursor: Option<String> = None;
    let mut page = 1;
    loop {
        let got = read(cursor.clone()).await?;
        let mut added = 0;
        let mut oldest: Option<i64> = None;
        let count = got.items.len();
        for item in got.items {
            let id = id_of(&item);
            if let Some(id) = &id {
                if ids.contains(id) {
                    continue;
                }
                ids.insert(id.clone());
            }
            if let Some(at) = time_of(&item)
                && oldest.is_none_or(|o| at < o)
            {
                oldest = Some(at);
            }
            items.push(item);
            added += 1;
        }
        let Some(next) = got.next else { return Ok(Listed { items, more: count >= size }) };
        let reached = match (until, oldest) {
            (None, _) => true,
            (Some(until), Some(oldest)) => oldest <= until,
            (Some(_), None) => false,
        };
        if page >= pages || added == 0 || reached {
            return Ok(Listed { items, more: true });
        }
        cursor = Some(next);
        page += 1;
    }
}

pub type Renew = Arc<dyn Fn() -> BoxFuture<'static, Result<Tokens, CallError>> + Send + Sync>;

#[derive(Clone)]
pub struct Access {
    pub grant: Grant,
    pub tokens: Tokens,
    pub renew: Renew,
}

impl Access {
    pub async fn renew(&self) -> Result<Tokens, CallError> {
        (self.renew)().await
    }
}

pub struct Committed {
    pub result: SendResult,
    pub url: Option<String>,
    pub processing: bool,
}

impl Committed {
    pub fn of(result: SendResult) -> Self {
        Self { result, url: None, processing: false }
    }
}

pub type Remember = Arc<dyn Fn(Map<String, Value>) -> BoxFuture<'static, Result<(), CallError>> + Send + Sync>;

#[derive(Clone)]
pub struct CommitContext {
    pub may_write: Arc<dyn Fn() -> bool + Send + Sync>,
    pub remember: Remember,
}

impl CommitContext {
    pub fn may_write(&self) -> bool {
        (self.may_write)()
    }

    pub async fn remember(&self, state: Map<String, Value>) -> Result<(), CallError> {
        (self.remember)(state).await
    }
}

pub enum Found {
    Lookup(LookupResult),
    At { provider_id: String, url: String },
}

#[async_trait]
pub trait LiveNetwork: Provider {
    fn facts(&self) -> Value;
    fn policy(&self) -> Arc<dyn RefreshPolicy>;
    async fn stage(&self, access: &Access, reference: &str, payload: &Value) -> Result<Value, CallError>;
    fn stage_seconds(&self, payload: &Value) -> f64;
    async fn commit(&self, access: &Access, reference: &str, staged: &Value, payload: &Value, context: &CommitContext) -> Result<Committed, CallError>;
    async fn find(&self, access: &Access, reference: &str, state: &Map<String, Value>, payload: Option<&Value>, since: i64) -> Result<Found, CallError>;
    fn comments(&self) -> bool {
        false
    }
    async fn comment(&self, _access: &Access, _reference: &str, _post_id: &str, _text: &str) -> Result<String, CallError> {
        Err(super::http::plain("network.comment is not a function"))
    }
}

pub fn name_of(network: &dyn LiveNetwork) -> String {
    network.facts()["name"].as_str().unwrap_or("").to_owned()
}

pub fn label_of(network: &dyn LiveNetwork) -> String {
    network.facts()["label"].as_str().unwrap_or("").to_owned()
}

pub const RESTAGE: &str = "restage";

fn retry_of(seconds: Option<i64>) -> Option<f64> {
    seconds.map(|s| s as f64)
}

pub fn before_write(error: &CallError) -> SendResult {
    match error {
        CallError::Trouble(t) => match t.kind {
            TroubleKind::Revoked => SendResult::Refused { reason: t.message.clone(), code: Some("revoked".into()) },
            TroubleKind::Throttled => SendResult::Throttled { retry_after_seconds: retry_of(t.retry_after_seconds) },
            TroubleKind::Unavailable => SendResult::Unavailable { retry_after_seconds: retry_of(t.retry_after_seconds), reason: None },
            _ => SendResult::Refused { reason: t.message.clone(), code: t.code.clone() },
        },
        CallError::Unreached(_) => SendResult::Unavailable { retry_after_seconds: None, reason: None },
        CallError::Other(other) => SendResult::Refused { reason: other.to_string(), code: None },
    }
}

pub fn after_write(error: &CallError) -> SendResult {
    match error {
        CallError::Trouble(t) if t.kind == TroubleKind::Unavailable => SendResult::Uncertain,
        CallError::Trouble(_) => before_write(error),
        CallError::Unreached(u) if u.before => before_write(error),
        _ => SendResult::Uncertain,
    }
}

pub async fn system_rows(database: &madops_base::db::Database, sql: &str, params: &[madops_base::db::Param]) -> Result<Vec<madops_base::db::Row>, CallError> {
    let (sql, params) = (sql.to_owned(), params.to_vec());
    database.system(|db| async move { Ok(db.query(&sql, &params).await?) }).await.map_err(CallError::Other)
}

pub fn json_param(value: &Value) -> madops_base::db::Param {
    madops_base::db::Param::Text(madops_base::json::stringify(value))
}

pub fn arg(args: &[Value], at: usize) -> Value {
    args.get(at).cloned().unwrap_or(Value::Null)
}

pub fn arg_str(args: &[Value], at: usize) -> String {
    args.get(at).and_then(Value::as_str).unwrap_or("").to_owned()
}

pub fn arg_opt(args: &[Value], at: usize) -> Option<String> {
    args.get(at).and_then(Value::as_str).map(str::to_owned)
}

pub fn grant_place(context: &Value) -> super::grants::GrantPlace {
    let place = &context["place"];
    super::grants::GrantPlace { account_id: place["accountId"].as_str().unwrap_or("").to_owned(), sub_account_id: place["subAccountId"].as_str().unwrap_or("").to_owned() }
}

pub fn sign_in_place(place: &Value) -> Result<madops_base::seams::networks::SignInPlace, crate::providers::Thrown> {
    serde_json::from_value(place.clone()).map_err(|error| crate::providers::Thrown::error(format!("The sign-in place is not valid: {error}")))
}

pub fn check_state(sign_in: &dyn SignIn, args: &[Value], name: &str) -> Value {
    json!(serde_json::from_value::<madops_base::seams::networks::SignInPlace>(arg(args, 1)).is_ok_and(|place| sign_in.check(&arg_str(args, 0), &place, name, None)))
}

pub fn url_pathname(url: &str) -> String {
    let cut_query = |text: &str| text.split(['?', '#']).next().unwrap_or("").to_owned();
    let scheme_end = url.find(':').filter(|at| {
        let scheme = &url[..*at];
        !scheme.is_empty() && scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    let rest = match scheme_end {
        Some(at) => &url[at + 1..],
        None => url,
    };
    if let Some(after) = rest.strip_prefix("//") {
        let path_at = after.find(['/', '?', '#']).unwrap_or(after.len());
        let path = cut_query(&after[path_at..]);
        return if path.is_empty() { "/".into() } else { path };
    }
    if scheme_end.is_some() {
        return cut_query(rest);
    }
    let path = cut_query(rest);
    if path.starts_with('/') { path } else { format!("/{path}") }
}

pub fn problem(message: impl Into<String>) -> Value {
    json!({ "field": "media", "message": message.into() })
}

pub fn figures_value(figures: &[(&str, f64)]) -> Value {
    let mut out = Map::new();
    for (key, value) in figures {
        out.insert((*key).to_owned(), crate::objects::js_number_value(*value));
    }
    Value::Object(out)
}

pub fn not_written() -> Committed {
    Committed::of(SendResult::NotWritten)
}

pub fn sent(provider_id: Option<String>) -> Committed {
    Committed::of(SendResult::Sent { provider_id, recipient: None })
}

pub fn lookup_found(found: bool) -> Found {
    Found::Lookup(LookupResult::Bool(found))
}

pub fn lookup_id(provider_id: String) -> Found {
    Found::Lookup(LookupResult::ProviderId(provider_id))
}

pub fn lookup_unknown() -> Found {
    Found::Lookup(LookupResult::Null)
}

pub fn quiet_find(result: Result<Found, CallError>) -> Result<Found, CallError> {
    match result {
        Err(CallError::Trouble(_) | CallError::Unreached(_)) => Ok(lookup_unknown()),
        other => other,
    }
}

pub const JS_SPACE: &str = "\\t\\n\\x0B\\x0C\\r \\u{a0}\\u{1680}\\u{2000}-\\u{200a}\\u{2028}\\u{2029}\\u{202f}\\u{205f}\\u{3000}\\u{feff}";

pub fn multipart(fields: &[(&str, String)], file: Option<(&str, &str, &[u8])>) -> (String, Vec<u8>) {
    let boundary = format!("----formdata-undici-0{}", rand::random::<u64>() % 100_000_000_000);
    let mut body: Vec<u8> = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    }
    if let Some((name, filename, bytes)) = file {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((high * 16 + low) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn query_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            (percent_decode(&key.replace('+', " ")), percent_decode(&value.replace('+', " ")))
        })
        .collect()
}

pub fn with_params(href: &str, set: &[(&str, String)]) -> String {
    let (rest, hash) = match href.find('#') {
        Some(at) => (&href[..at], &href[at..]),
        None => (href, ""),
    };
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut params = query_pairs(query);
    for (key, value) in set {
        super::http::set_pair(&mut params, key, value.clone());
    }
    let search = super::http::search_string(&params);
    format!("{path}{}{hash}", if search.is_empty() { String::new() } else { format!("?{search}") })
}

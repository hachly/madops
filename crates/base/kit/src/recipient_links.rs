// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{HeaderValue, Method, Request, Response, StatusCode, header};
use futures::future::BoxFuture;
use madops_base_core::db::{Database, Param};
use madops_base_core::error::Error;
use madops_base_core::urls;
use madops_base_shared::html::html_language;
use serde_json::Value;
use madops_base_core::js::encode_uri_component;
use madops_base_core::js::truthy;

const ANY_FORM_BYTES: usize = 16 * 1024;
const NOT_VALID: &str = "This link is not valid. Open it again from the email.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkOutcome {
    pub ok: bool,
    pub said: String,
    pub language: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkRequest {
    pub url: String,
}

pub type LinkAct = Arc<dyn Fn(LinkRequest, String, String) -> BoxFuture<'static, LinkOutcome> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkView {
    pub ask: String,
    pub said: Option<String>,
    pub choices: Vec<(String, String)>,
    pub language: &'static str,
}

pub type LinkDescribe = Arc<dyn Fn(LinkRequest, String) -> BoxFuture<'static, Result<LinkView, String>> + Send + Sync>;

#[derive(Clone)]
pub struct RecipientLink {
    pub path: String,
    pub ask: String,
    pub choices: Vec<(String, String)>,
    pub one_click: bool,
    pub act: LinkAct,
    pub describe: Option<LinkDescribe>,
}

pub type Api = Arc<dyn Fn(Request<Body>) -> BoxFuture<'static, Response<Body>> + Send + Sync>;

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' | '<' | '>' | '"' | '\'' => out.push_str(&format!("&#{};", c as u32)),
            _ => out.push(c),
        }
    }
    out
}

fn page(language: &str, title: &str, body: &str, status: u16) -> Response<Body> {
    let html = format!(
        "<!doctype html><html {}><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta name=\"robots\" content=\"noindex\"><title>{}</title>\n<style>body{{font-family:system-ui,-apple-system,sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem;color:#1f2328;line-height:1.5;overflow-wrap:anywhere}}button{{font:inherit;padding:.6rem 1rem;margin:.25rem .5rem .25rem 0;border-radius:6px;border:1px solid #8c959f;background:#f6f8fa;cursor:pointer}}button:first-of-type{{background:#1f2328;color:#fff;border-color:#1f2328}}</style></head><body><!--email_off-->{body}<!--/email_off--></body></html>",
        html_language(language),
        escape(title)
    );
    let mut response = Response::new(Body::from(html));
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    response
}

fn empty(status: u16) -> Response<Body> {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
    response
}

fn absolute_url(request: &Request<Body>) -> Option<url::Url> {
    let uri = request.uri();
    if uri.scheme().is_some() {
        return url::Url::parse(&uri.to_string()).ok();
    }
    let host = request.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("localhost");
    url::Url::parse(&format!("http://{host}{uri}")).ok()
}

fn is_json(request: &Request<Body>) -> bool {
    request.headers().get(header::CONTENT_TYPE).and_then(|h| h.to_str().ok()).unwrap_or_default().to_lowercase().contains("application/json")
}

fn first(pairs: &[(String, String)], name: &str) -> Option<String> {
    pairs.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone())
}

#[derive(Clone)]
pub struct RecipientLinks {
    links: Vec<RecipientLink>,
}

pub fn recipient_links(links: Vec<RecipientLink>) -> RecipientLinks {
    let mut kept: Vec<RecipientLink> = Vec::new();
    for link in links {
        match kept.iter_mut().find(|k| k.path == link.path) {
            Some(slot) => *slot = link,
            None => kept.push(link),
        }
    }
    RecipientLinks { links: kept }
}

impl RecipientLinks {
    fn link_at(&self, path: &str) -> Option<&RecipientLink> {
        self.links.iter().find(|link| link.path == path)
    }

    pub fn matches(&self, request: &Request<Body>) -> bool {
        let Some(url) = absolute_url(request) else { return false };
        let Some(link) = self.link_at(url.path()) else { return false };
        let method = request.method();
        method == Method::GET || method == Method::HEAD || (method == Method::POST && (!is_json(request) || (link.one_click && url.query_pairs().any(|(key, _)| key == "token"))))
    }

    pub async fn fetch(&self, request: Request<Body>) -> Response<Body> {
        let Some(url) = absolute_url(&request) else { return page("en", "Not found", "<p>Not found.</p>", 404) };
        let Some(link) = self.link_at(url.path()) else { return page("en", "Not found", "<p>Not found.</p>", 404) };
        let asked: Vec<(String, String)> = url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
        let token = first(&asked, "token").unwrap_or_default();
        let method = request.method().clone();
        if method == Method::GET || method == Method::HEAD {
            if token.is_empty() {
                return page("en", "Link not valid", &format!("<p>{}</p>", escape(NOT_VALID)), 400);
            }
            let view = match &link.describe {
                None => LinkView { ask: link.ask.clone(), said: None, choices: link.choices.clone(), language: "en" },
                Some(describe) => match describe(LinkRequest { url: url.to_string() }, token.clone()).await {
                    Ok(view) => view,
                    Err(message) => return page("en", "Link not valid", &format!("<p>{}</p>", escape(&message)), 400),
                },
            };
            let buttons: String = view
                .choices
                .iter()
                .filter(|(value, _)| link.choices.iter().any(|(allowed, _)| allowed == value))
                .map(|(value, label)| format!("<button type=\"submit\" name=\"choice\" value=\"{}\">{}</button>", escape(value), escape(label)))
                .collect();
            let said = view.said.as_deref().map_or_else(String::new, |said| format!("<p>{}</p>", escape(said)));
            let action = format!("{}?token={}", url.path(), encode_uri_component(&token));
            let form = if buttons.is_empty() { String::new() } else { format!("<form method=\"post\" action=\"{}\">{buttons}</form>", escape(&action)) };
            return page(view.language, &view.ask, &format!("<h1>{}</h1>{said}{form}", escape(&view.ask)), 200);
        }
        let to = LinkRequest { url: url.to_string() };
        let Ok(body) = to_bytes(request.into_body(), if link.one_click { ANY_FORM_BYTES } else { usize::MAX }).await else { return empty(413) };
        let form: Vec<(String, String)> = form_urlencoded::parse(&body).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
        if link.one_click && (first(&form, "List-Unsubscribe").as_deref() == Some("One-Click") || first(&form, "choice").is_none()) {
            if token.is_empty() {
                return empty(400);
            }
            let choice = link.choices.first().map(|(value, _)| value.clone()).unwrap_or_default();
            let done = (link.act)(to, token, choice).await;
            return empty(if done.ok { 200 } else { 400 });
        }
        let choice = first(&form, "choice").unwrap_or_default();
        if token.is_empty() || !link.choices.iter().any(|(value, _)| *value == choice) {
            return page("en", "Link not valid", &format!("<p>{}</p>", escape(NOT_VALID)), 400);
        }
        let done = (link.act)(to, token, choice).await;
        let title = match (done.language, done.ok) {
            ("en", true) => "Done",
            ("en", false) => "Not done",
            _ => done.said.as_str(),
        };
        page(done.language, title, &format!("<p>{}</p>", escape(&done.said)), if done.ok { 200 } else { 400 })
    }
}

pub async fn account_now(database: &Database, sub_account_id: &str) -> Result<Option<String>, Error> {
    let db = Database::borrow(&database.migrator).await?;
    let row = db.query_opt("SELECT account_id::text AS id FROM public.sub_accounts WHERE id = $1", &[Param::from(sub_account_id)]).await?;
    Ok(row.and_then(|r| r.str("id")))
}

pub enum VisitorAnswer {
    Ok(Value),
    Refused(String),
}

pub async fn as_visitor(api: &Api, request: &LinkRequest, route: &str, input: &Value) -> VisitorAnswer {
    let target = urls::url_join(&request.url, route).unwrap_or_else(|| route.to_owned());
    let mut sent = Request::new(Body::from(serde_json::to_string(input).unwrap_or_default()));
    *sent.method_mut() = Method::POST;
    if let Ok(uri) = target.parse() {
        *sent.uri_mut() = uri;
    }
    sent.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    answered(api(sent).await).await
}

async fn answered(answer: Response<Body>) -> VisitorAnswer {
    let status = answer.status();
    let bytes = to_bytes(answer.into_body(), usize::MAX).await.unwrap_or_default();
    let body: Option<Value> = serde_json::from_slice(&bytes).ok();
    let data = body.as_ref().and_then(|b| b.get("data")).filter(|d| truthy(d));
    if status.is_success() {
        if let Some(data) = data {
            return VisitorAnswer::Ok(data.clone());
        }
    }
    if status == StatusCode::UNAUTHORIZED {
        return VisitorAnswer::Refused(NOT_VALID.to_owned());
    }
    let message = body.as_ref().and_then(|b| b.get("error")).and_then(|e| e.get("message")).and_then(Value::as_str).unwrap_or(NOT_VALID);
    VisitorAnswer::Refused(message.to_owned())
}

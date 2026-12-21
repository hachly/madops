// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::json::iso_ms;
use madops_base::z::value_string;
use serde_json::{Map, Value, json};

use super::google::{CallFn, GoogleOptions, GoogleSignIn, google_sign_in};
use super::grants::{KeepInput, Opened, RefreshPolicy, Tokens, fingerprint};
use super::http::{Answer, Call, CallError, Caller, Method, Trouble, TroubleKind, cut, kind_of, kind_of_status, obj, pairs, refusal_of, retry_after, search_string, str, thrown_of, trouble};
use super::live::{
    Access, AdapterDeps, AppCredentials, CommitContext, Committed, Found, LiveNetwork, POST_PAGES, PostsPage, after_write, arg, arg_opt, arg_str, check_state, grant_place, lookup_found, not_written, paged_posts, problem,
    quiet_find, sent, sign_in_place, with_params, with_read_to,
};
use super::threads::extension;
use crate::objects::js_trim;
use crate::providers::{Provider, Thrown};

const NAME: &str = "google-business";
const LABEL: &str = "Google Business Profile";
const SCOPE: &str = "https://www.googleapis.com/auth/business.manage";
const ACCOUNTS: &str = "https://mybusinessaccountmanagement.googleapis.com/v1";
const INFO: &str = "https://mybusinessbusinessinformation.googleapis.com/v1";
const POSTS: &str = "https://mybusiness.googleapis.com/v4";
const ACTIONS: [&str; 6] = ["LEARN_MORE", "BOOK", "ORDER", "SHOP", "SIGN_UP", "CALL"];
const PROFILE_URL: &str = "https://business.google.com/";
const MAX_PHOTO_BYTES: f64 = 5.0 * 1024.0 * 1024.0;

fn failure(answer: &Answer, what: &str) -> Trouble {
    let body = answer.json();
    let body = obj(&body);
    let raw = body.get("error").cloned().unwrap_or(Value::Null);
    let e = obj(&raw).clone();
    let reason = match &raw {
        Value::String(raw) => raw.clone(),
        _ => e
            .get("details")
            .and_then(Value::as_array)
            .and_then(|list| obj(list.first().unwrap_or(&Value::Null)).get("reason").and_then(|v| str(v)).map(str::to_owned))
            .or_else(|| e.get("status").and_then(|v| str(v)).map(str::to_owned))
            .unwrap_or_else(|| answer.status.to_string()),
    };
    let said = body.get("error_description").and_then(|v| str(v)).or_else(|| e.get("message").and_then(|v| str(v))).map_or_else(|| format!("answered {}", answer.status), str::to_owned);
    let later = retry_after(answer);
    let made = |kind: TroubleKind, message: String, retry: Option<i64>| Trouble::new(kind, message).with_code(Some(reason.clone())).with_retry_after(retry);
    if reason == "invalid_grant" || answer.status == 401 || reason == "UNAUTHENTICATED" {
        return made(TroubleKind::Revoked, format!("{LABEL} no longer accepts this sign-in ({said}). Connect it again."), later);
    }
    if answer.status == 429 || reason == "RESOURCE_EXHAUSTED" {
        return made(TroubleKind::Throttled, format!("{LABEL}'s rate limit was reached; it goes again later."), Some(later.unwrap_or(120)));
    }
    if answer.status >= 500 {
        return made(TroubleKind::Unavailable, format!("{LABEL} failed on its side: {said}"), later);
    }
    if answer.status == 404 {
        return made(TroubleKind::Gone, format!("{LABEL} has no such post or location any more."), later);
    }
    made(kind_of_status(answer.status), format!("{LABEL} refused {what}: {said}"), later)
}

async fn answered(http: &Caller, c: Call, what: &str) -> Result<Map<String, Value>, CallError> {
    let answer = http(c).await?;
    if (200..300).contains(&answer.status) {
        return Ok(obj(&answer.json()).clone());
    }
    Err(CallError::Trouble(failure(&answer, what)))
}

fn action(options: Option<&Value>) -> String {
    match options.and_then(|o| o.get("callToAction")).and_then(Value::as_str).map(str::to_uppercase) {
        Some(given) if ACTIONS.contains(&given.as_str()) => given,
        _ => "LEARN_MORE".into(),
    }
}

pub struct GoogleBusiness {
    app: AppCredentials,
    deps: AdapterDeps,
    http: Caller,
    google: GoogleSignIn,
    policy: Arc<dyn RefreshPolicy>,
}

impl GoogleBusiness {
    fn now(&self) -> i64 {
        (self.deps.now)()
    }

    async fn get(&self, url: &str, token: &str, what: &str) -> Result<Map<String, Value>, CallError> {
        let mut c = Call::new(Method::Get, url);
        c.headers = vec![("authorization".into(), format!("Bearer {token}"))];
        answered(&self.http, c, what).await
    }

    async fn access_of(&self, reference: &str) -> Result<String, CallError> {
        match self.deps.keeper.tokens(reference, self.policy.clone(), true).await? {
            Opened::Ready { tokens, .. } => Ok(tokens.access),
            Opened::Refreshing => Err(trouble(TroubleKind::Unavailable, "The sign-in is being renewed.")),
        }
    }

    async fn all(&self, url: &str, field: &str, token: &str, what: &str) -> Result<Vec<Map<String, Value>>, CallError> {
        let Some(parsed) = madops_base::front::start::whatwg_url(url) else {
            return Err(super::http::plain(format!("Invalid URL: {url}")));
        };
        let mut items = Vec::new();
        let mut page: Option<String> = None;
        for _ in 0..20 {
            let at = match &page {
                Some(page) => with_params(&parsed.href, &[("pageToken", page.clone())]),
                None => parsed.href.clone(),
            };
            let got = self.get(&at, token, what).await?;
            for item in got.get(field).and_then(Value::as_array).into_iter().flatten() {
                items.push(obj(item).clone());
            }
            page = got.get("nextPageToken").and_then(|v| str(v)).map(str::to_owned);
            if page.is_none() {
                break;
            }
        }
        Ok(items)
    }

    async fn recent_page(&self, token: &str, reference: &str, page_token: Option<String>) -> Result<PostsPage, CallError> {
        let mut query = pairs(&[("pageSize", "20".into())]);
        if let Some(page_token) = page_token {
            query.push(("pageToken".into(), page_token));
        }
        let got = self.get(&format!("{POSTS}/{reference}/localPosts?{}", search_string(&query)), token, "reading the location's posts").await?;
        let items = got.get("localPosts").and_then(Value::as_array).map(|d| d.iter().map(|x| obj(x).clone()).collect()).unwrap_or_default();
        Ok(PostsPage { items, next: got.get("nextPageToken").and_then(|v| str(v)).map(str::to_owned) })
    }

    fn check(&self, version: &Value) -> Value {
        let mut problems = Vec::new();
        for m in version["media"].as_array().cloned().unwrap_or_default() {
            if m["kind"].as_str() != Some("image") {
                continue;
            }
            let name = m["name"].as_str().unwrap_or("");
            let what = if name.is_empty() { "The photo" } else { name };
            if extension(name, m["url"].as_str().unwrap_or("")).is_some_and(|e| !["jpg", "jpeg", "png"].contains(&e.as_str())) {
                problems.push(problem(format!("{LABEL} takes JPEG or PNG photos; {what} is not one.")));
            }
            if m["bytes"].as_f64().is_some_and(|b| b > MAX_PHOTO_BYTES) {
                problems.push(problem(format!("{LABEL} takes photos up to 5 MB; {what} is larger.")));
            }
        }
        let given = version.get("options").and_then(|o| o.get("callToAction")).filter(|g| !g.is_null());
        if let Some(given) = given {
            if !given.as_str().is_some_and(|g| ACTIONS.contains(&g.to_uppercase().as_str())) {
                problems.push(json!({ "field": "options", "key": "callToAction", "message": format!("{LABEL}'s button is one of {}.", ACTIONS.join(", ")) }));
            }
            if value_string(given).to_uppercase() != "CALL" && version["link"].is_null() {
                problems.push(json!({ "field": "options", "key": "callToAction", "message": format!("{LABEL}'s {} button needs the post's link.", value_string(given)) }));
            }
        }
        Value::Array(problems)
    }

    async fn connect(&self, code: &str, context: &Value) -> Result<Value, CallError> {
        let first = self.google.exchange(code, context["state"].as_str()).await?;
        let scopes: Vec<&str> = first.extra("scope").unwrap_or("").split(' ').collect();
        let rights: Vec<&str> = if scopes.contains(&SCOPE) { vec!["read", "publish"] } else { Vec::new() };
        let owners = self.all(&format!("{ACCOUNTS}/accounts?pageSize=20"), "accounts", &first.access, "reading the business accounts").await?;
        let mut accounts: Vec<(String, String)> = Vec::new();
        for owner in &owners {
            let Some(account) = owner.get("name").and_then(|v| str(v)) else { continue };
            let query = pairs(&[("readMask", "name,title,storefrontAddress".into()), ("pageSize", "100".into())]);
            for l in self.all(&format!("{INFO}/{account}/locations?{}", search_string(&query)), "locations", &first.access, "reading the account's locations").await? {
                let Some(location) = l.get("name").and_then(|v| str(v)) else { continue };
                let place = obj(l.get("storefrontAddress").unwrap_or(&Value::Null)).get("locality").and_then(|v| str(v)).map(str::to_owned);
                let title = l.get("title").and_then(|v| str(v)).unwrap_or(location);
                accounts.push((format!("{account}/{location}"), format!("{title}{}", place.map_or_else(String::new, |p| format!(" ({p})")))));
            }
        }
        if accounts.is_empty() {
            return Ok(json!({ "ok": false, "reason": "This Google account manages no business location." }));
        }
        let listed: Vec<Value> = accounts.iter().map(|(r, n)| json!({ "ref": r, "name": n })).collect();
        if !rights.contains(&"publish") {
            return Ok(json!({ "ok": true, "accounts": listed, "token": "none", "rights": rights }));
        }
        let mut names: Vec<String> = owners.iter().map(|o| o.get("name").and_then(|v| str(v)).unwrap_or("").to_owned()).collect();
        names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        let subject = names.first().cloned().unwrap_or_default();
        let place = grant_place(context);
        let Some(refresh) = self.google.lasting(&first, &place, &subject).await? else {
            return Ok(json!({ "ok": false, "reason": "Google did not hand back a lasting sign-in. Remove this app's access in the Google account's security settings, then connect again." }));
        };
        let tokens = Tokens { refresh: Some(refresh), ..first };
        let token = self.deps.keeper.keep(&place, KeepInput { network: NAME.into(), subject, refs: accounts.iter().map(|(r, _)| r.clone()).collect(), tokens, app: fingerprint(&self.app.client_id) }).await?;
        Ok(json!({ "ok": true, "accounts": listed, "token": token, "rights": rights }))
    }

    async fn posts(&self, token: &str, reference: &str, since: Option<&str>) -> Result<Value, CallError> {
        let access = self.access_of(token).await?;
        let listed = paged_posts(
            |page_token| self.recent_page(&access, reference, page_token),
            20,
            |p| p.get("name").and_then(|v| str(v)).map(str::to_owned),
            |p| madops_base::js::date_parse(p.get("createTime").and_then(|v| str(v)).unwrap_or("")),
            since,
            POST_PAGES,
        )
        .await?;
        let mut out = Vec::new();
        let mut failed = Vec::new();
        for p in &listed.items {
            let Some(id) = p.get("name").and_then(|v| str(v)) else { continue };
            if p.get("state").and_then(|v| str(v)) == Some("REJECTED") {
                failed.push(json!({ "sentAs": id, "reason": format!("{LABEL} rejected the post after its review.") }));
                continue;
            }
            out.push(json!({
                "id": id,
                "text": p.get("summary").and_then(|v| str(v)).unwrap_or(""),
                "url": p.get("searchUrl").and_then(|v| str(v)).unwrap_or(PROFILE_URL),
                "publishedAt": p.get("createTime").and_then(|v| str(v)).map_or_else(|| iso_ms(self.now()), str::to_owned),
                "figures": {},
            }));
        }
        let mut answer = Map::new();
        answer.insert("ok".into(), json!(true));
        answer.insert("posts".into(), json!(out));
        answer.insert("failed".into(), json!(failed));
        Ok(with_read_to(answer, &out, listed.more))
    }
}

#[async_trait]
impl Provider for GoogleBusiness {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        Ok(match method {
            "signIn.authorize" => {
                let place = sign_in_place(&arg(&args, 0))?;
                json!(self.google.authorize(&place, args.get(1).and_then(Value::as_str)))
            }
            "signIn.checkState" => check_state(self.deps.sign_in.as_ref(), &args, NAME),
            "check" => self.check(&arg(&args, 0)),
            "connect" => {
                let context = arg(&args, 1);
                if !madops_base::js::truthy(&context) {
                    return Ok(json!({ "ok": false, "reason": format!("Connect {LABEL} through its sign-in link.") }));
                }
                self.connect(&arg_str(&args, 0), &context).await.unwrap_or_else(|error| refusal_of(&error, LABEL))
            }
            "remove" => {
                let removed: Result<(), CallError> = async {
                    let access = self.access_of(&arg_str(&args, 0)).await?;
                    let mut c = Call::new(Method::Delete, format!("{POSTS}/{}", arg_str(&args, 2)));
                    c.headers = vec![("authorization".into(), format!("Bearer {access}"))];
                    answered(&self.http, c, "deleting the post").await?;
                    Ok(())
                }
                .await;
                match removed {
                    Ok(()) => json!({ "ok": true }),
                    Err(error) if kind_of(&error) == Some(TroubleKind::Gone) => json!({ "ok": true }),
                    Err(error) => refusal_of(&error, LABEL),
                }
            }
            "posts" => self.posts(&arg_str(&args, 0), &arg_str(&args, 1), arg_opt(&args, 2).as_deref()).await.unwrap_or_else(|error| refusal_of(&error, LABEL)),
            "postUrl" => json!(PROFILE_URL),
            "revoke" => {
                let google = self.google.clone();
                self.deps.keeper.release(&arg_str(&args, 0), |tokens: Tokens| async move { google.give_back(&tokens).await }).await.map_err(thrown_of)?;
                Value::Null
            }
            other => return Err(Thrown::error(format!("{NAME} has no method {other}"))),
        })
    }
}

#[async_trait]
impl LiveNetwork for GoogleBusiness {
    fn facts(&self) -> Value {
        json!({
            "name": NAME,
            "label": LABEL,
            "kind": "business-profile",
            "signInUrl": "https://accounts.google.com/o/oauth2/v2/auth",
            "rules": { "maxText": 1500, "maxImages": 1, "maxVideos": 0, "maxVideoSeconds": null, "maxBytes": null, "needsMedia": false, "firstComment": false },
            "closedToOutsideAgents": true,
            "keeps": { "refreshDays": 30, "disconnectedDays": 29 },
            "outsideAgentsDraftOnly": false,
            "figures": [],
            "competitors": false,
            "methods": ["signIn.authorize", "signIn.checkState", "check", "connect", "remove", "posts", "postUrl", "revoke"],
        })
    }

    fn policy(&self) -> Arc<dyn RefreshPolicy> {
        self.policy.clone()
    }

    fn stage_seconds(&self, _payload: &Value) -> f64 {
        5.0
    }

    async fn stage(&self, _access: &Access, _reference: &str, _payload: &Value) -> Result<Value, CallError> {
        Ok(json!({}))
    }

    async fn commit(&self, access: &Access, reference: &str, _staged: &Value, payload: &Value, context: &CommitContext) -> Result<Committed, CallError> {
        let photo = payload["media"].as_array().and_then(|m| m.iter().find(|m| m["kind"].as_str() == Some("image")).cloned());
        let options = payload.get("options").filter(|o| !o.is_null());
        let button = action(options);
        let mut body = Map::new();
        body.insert("languageCode".into(), json!(options.and_then(|o| o.get("languageCode")).and_then(Value::as_str).unwrap_or("en")));
        body.insert("summary".into(), json!(cut(payload["text"].as_str().unwrap_or(""), 1500)));
        body.insert("topicType".into(), json!("STANDARD"));
        match payload["link"].as_str() {
            Some(link) => {
                body.insert("callToAction".into(), json!({ "actionType": button, "url": link }));
            }
            None if button == "CALL" => {
                body.insert("callToAction".into(), json!({ "actionType": "CALL" }));
            }
            None => {}
        }
        if let Some(photo) = photo {
            body.insert("media".into(), json!([{ "mediaFormat": "PHOTO", "sourceUrl": photo["url"] }]));
        }
        context.remember(Map::new()).await?;
        if !context.may_write() {
            return Ok(not_written());
        }
        let mut c = Call::new(Method::Post, format!("{POSTS}/{reference}/localPosts"));
        c.headers = vec![("authorization".into(), format!("Bearer {}", access.tokens.access))];
        c.json = Some(Value::Object(body));
        c.timeout_ms = Some(10_000);
        match answered(&self.http, c, "publishing the post").await {
            Ok(made) => {
                let id = made.get("name").and_then(|v| str(v)).filter(|id| !id.is_empty()).map(str::to_owned);
                Ok(Committed { url: Some(made.get("searchUrl").and_then(|v| str(v)).unwrap_or(PROFILE_URL).to_owned()), ..sent(id) })
            }
            Err(error) => Ok(Committed::of(after_write(&error))),
        }
    }

    async fn find(&self, access: &Access, reference: &str, _state: &Map<String, Value>, payload: Option<&Value>, since: i64) -> Result<Found, CallError> {
        let found: Result<Found, CallError> = async {
            let text = payload.map(|p| js_trim(&cut(p["text"].as_str().unwrap_or(""), 1500)));
            for p in self.recent_page(&access.tokens.access, reference, None).await?.items {
                let at = madops_base::js::date_parse(p.get("createTime").and_then(|v| str(v)).unwrap_or(""));
                let Some(id) = p.get("name").and_then(|v| str(v)) else { continue };
                if !at.is_some_and(|at| at >= since - 60_000) {
                    continue;
                }
                if text.as_ref().is_none_or(|text| js_trim(p.get("summary").and_then(|v| str(v)).unwrap_or("")) == *text) {
                    return Ok(Found::At { provider_id: id.to_owned(), url: p.get("searchUrl").and_then(|v| str(v)).unwrap_or(PROFILE_URL).to_owned() });
                }
            }
            Ok(lookup_found(false))
        }
        .await;
        quiet_find(found)
    }
}

pub fn google_business(app: AppCredentials, deps: AdapterDeps) -> Arc<GoogleBusiness> {
    let http = super::http::caller_for(deps.network.clone(), &["oauth2.googleapis.com", "mybusinessaccountmanagement.googleapis.com", "mybusinessbusinessinformation.googleapis.com", "mybusiness.googleapis.com"]);
    let call_http = http.clone();
    let call: CallFn = Arc::new(move |c: Call, what: String| {
        let http = call_http.clone();
        Box::pin(async move { answered(&http, c, &what).await })
    });
    let google = google_sign_in(GoogleOptions {
        app: app.clone(),
        name: NAME.into(),
        label: LABEL.into(),
        scopes: vec![SCOPE.into()],
        sign_in: deps.sign_in.clone(),
        keeper: deps.keeper.clone(),
        now: deps.now.clone(),
        call,
        http: http.clone(),
    });
    let policy = google.policy();
    Arc::new(GoogleBusiness { app, deps, http, google, policy })
}

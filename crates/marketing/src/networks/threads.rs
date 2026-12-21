// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::json::{iso_ms, js_number};
use madops_base::seams::declared::records::FilePlace;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::grants::{KeepInput, Opened, RefreshPolicy, Tokens, fingerprint};
use super::http::{Answer, Call, CallError, Caller, Method, Trouble, TroubleKind, cut, kind_of, kind_of_status, num, obj, pairs, pause, refusal_of, retry_after, search_string, str, thrown_of, trouble};
use super::live::{
    Access, AdapterDeps, AppCredentials, CommitContext, Committed, Found, LiveNetwork, POST_PAGES, PostsPage, RESTAGE, after_write, arg, arg_opt, arg_str, check_state, figures_value, graph_next, grant_place, lookup_found,
    lookup_id, not_written, paged_posts, problem, quiet_find, sent, sign_in_place, url_pathname, with_read_to,
};
use super::variants::JpegOptions;
use crate::providers::{Provider, Thrown};

const NAME: &str = "threads";
const LABEL: &str = "Threads";
const SCOPES: [&str; 3] = ["threads_basic", "threads_content_publish", "threads_manage_insights"];
const DAY_MS: i64 = 86_400_000;
const POLL_MS: u64 = 10_000;
const MAX_IMAGE_BYTES: f64 = 8.0 * 1024.0 * 1024.0;
const MAX_VIDEO_BYTES: f64 = 1024.0 * 1024.0 * 1024.0;

static EXT_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)\\.([a-z0-9]{2,5})$").expect("ext"));
static EXT_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)\\.([a-z0-9]{2,5})(?:\\?|#|$)").expect("ext url"));
static PERMALINK: LazyLock<Regex> = LazyLock::new(|| Regex::new("threads\\.(?:net|com)/(@[A-Za-z0-9._]+/post/[A-Za-z0-9_-]+)").expect("permalink"));
static EXPIRED: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)expired").expect("expired"));
static HASH_END: LazyLock<Regex> = LazyLock::new(|| Regex::new("#_$").expect("hash"));

pub fn extension(name: &str, url: &str) -> Option<String> {
    if let Some(m) = EXT_NAME.captures(name) {
        return Some(m[1].to_lowercase());
    }
    EXT_URL.captures(&url_pathname(url)).map(|m| m[1].to_lowercase())
}

struct Core {
    api: String,
    http: Caller,
    now: super::live::Now,
}

fn failure(answer: &Answer, what: &str) -> Trouble {
    let body = answer.json();
    let e = obj(obj(&body).get("error").unwrap_or(&Value::Null));
    let code = e.get("code").and_then(num);
    let sub = e.get("error_subcode").and_then(num);
    let said = e.get("error_user_msg").and_then(|v| str(v)).or_else(|| e.get("message").and_then(|v| str(v))).map_or_else(|| format!("answered {}", answer.status), str::to_owned);
    let reason = format!("{LABEL} refused {what}: {said}");
    let coded = match (sub, code) {
        (Some(sub), _) => js_number(sub),
        (None, None) => answer.status.to_string(),
        (None, Some(code)) => js_number(code),
    };
    let later = retry_after(answer);
    let made = |kind: TroubleKind, message: String, retry: Option<i64>| Trouble::new(kind, message).with_code(Some(coded.clone())).with_retry_after(retry);
    let sub_in = |list: &[f64]| sub.is_some_and(|s| list.contains(&s));
    if code == Some(190.0) || sub_in(&[458.0, 460.0, 463.0, 467.0]) {
        return made(TroubleKind::Revoked, format!("{LABEL} no longer accepts this profile's sign-in ({said}). Connect it again."), later);
    }
    if code.is_some_and(|c| [4.0, 17.0, 32.0, 613.0].contains(&c)) {
        return made(TroubleKind::Throttled, format!("{LABEL}'s rate limit was reached; it goes again later."), Some(later.unwrap_or(900)));
    }
    if sub == Some(4_279_009.0) || code == Some(1.0) || code == Some(2.0) {
        return made(TroubleKind::Unavailable, reason, Some(later.unwrap_or(30)));
    }
    if sub_in(&[2_207_051.0, 4_279_013.0]) {
        return made(TroubleKind::Refused, format!("{LABEL} is restricting this profile's posts: {said}"), later);
    }
    if code.is_none() {
        return made(kind_of_status(answer.status), reason, later);
    }
    made(TroubleKind::Refused, reason, later)
}

impl Core {
    async fn call(&self, c: Call, what: &str) -> Result<Map<String, Value>, CallError> {
        let answer = (self.http)(c).await?;
        let body = obj(&answer.json()).clone();
        if (200..300).contains(&answer.status) && !body.contains_key("error") {
            return Ok(body);
        }
        Err(CallError::Trouble(failure(&answer, what)))
    }

    async fn get(&self, path: &str, token: &str, query: &[(&str, String)], what: &str, timeout_ms: Option<u64>) -> Result<Map<String, Value>, CallError> {
        let mut all = pairs(query);
        all.push(("access_token".into(), token.to_owned()));
        let mut c = Call::new(Method::Get, format!("{}{path}?{}", self.api, search_string(&all)));
        c.timeout_ms = timeout_ms;
        self.call(c, what).await
    }

    async fn post(&self, path: &str, token: &str, form: &[(&str, String)], what: &str, timeout_ms: Option<u64>) -> Result<Map<String, Value>, CallError> {
        let mut all = pairs(form);
        all.push(("access_token".into(), token.to_owned()));
        let mut c = Call::new(Method::Post, format!("{}{path}", self.api));
        c.form = Some(all);
        c.timeout_ms = timeout_ms;
        self.call(c, what).await
    }

    fn long_lived(&self, body: &Map<String, Value>) -> Result<Tokens, CallError> {
        let access = body.get("access_token").and_then(|v| str(v));
        let seconds = body.get("expires_in").and_then(num);
        let (Some(access), Some(seconds)) = (access, seconds) else {
            return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} handed back an incomplete sign-in.")));
        };
        let at = (self.now)() + (seconds * 1000.0) as i64;
        Ok(Tokens { access: access.to_owned(), refresh: None, expires_at: Some(at), refresh_expires_at: Some(at), extra: None })
    }
}

struct Policy(Arc<Core>);

#[async_trait]
impl RefreshPolicy for Policy {
    fn label(&self) -> String {
        LABEL.into()
    }

    fn app(&self) -> Option<String> {
        None
    }

    fn due(&self, tokens: &Tokens, at: i64) -> bool {
        tokens.expires_at.is_some_and(|e| e - at < 7 * DAY_MS)
    }

    async fn refresh(&self, tokens: &Tokens) -> Result<Tokens, CallError> {
        let query = pairs(&[("grant_type", "th_refresh_token".into()), ("access_token", tokens.access.clone())]);
        let mut c = Call::new(Method::Get, format!("https://graph.threads.net/refresh_access_token?{}", search_string(&query)));
        c.timeout_ms = Some(20_000);
        let got = self.0.call(c, "renewing the sign-in").await?;
        self.0.long_lived(&got)
    }
}

pub struct Threads {
    app: AppCredentials,
    deps: AdapterDeps,
    core: Arc<Core>,
    policy: Arc<dyn RefreshPolicy>,
}

fn post_id(id: &str, permalink: Option<&str>) -> String {
    match permalink.and_then(|p| PERMALINK.captures(p)) {
        Some(m) => format!("{id}~{}", m.get(1).map_or("", |g| g.as_str())),
        None => id.to_owned(),
    }
}

fn data(body: &Map<String, Value>) -> Vec<Map<String, Value>> {
    body.get("data").and_then(Value::as_array).map(|d| d.iter().map(|x| obj(x).clone()).collect()).unwrap_or_default()
}

fn item(m: &Value) -> Vec<(&'static str, String)> {
    let url = m["url"].as_str().unwrap_or("").to_owned();
    if m["kind"].as_str() == Some("image") { vec![("media_type", "IMAGE".into()), ("image_url", url)] } else { vec![("media_type", "VIDEO".into()), ("video_url", url)] }
}

impl Threads {
    fn now(&self) -> i64 {
        (self.deps.now)()
    }

    async fn tokens_of(&self, reference: &str) -> Result<Tokens, CallError> {
        match self.deps.keeper.tokens(reference, self.policy.clone(), true).await? {
            Opened::Ready { tokens, .. } => Ok(tokens),
            Opened::Refreshing => Err(trouble(TroubleKind::Unavailable, "The sign-in is being renewed.")),
        }
    }

    async fn ready(&self, token: &str, container: &str, first: u64) -> Result<(), CallError> {
        let mut wait = first;
        loop {
            pause(wait, None).await.map_err(CallError::Other)?;
            let status = self.core.get(&format!("/{container}"), token, &[("fields", "status,error_message".into())], "checking the post's media", None).await?;
            let code = status.get("status").and_then(|v| str(v)).unwrap_or("");
            if code == "FINISHED" || code == "PUBLISHED" {
                return Ok(());
            }
            if code == "ERROR" || code == "EXPIRED" {
                let said = status.get("error_message").and_then(|v| str(v)).unwrap_or(code);
                return Err(CallError::Trouble(Trouble::new(TroubleKind::Refused, format!("{LABEL} could not take the post's media: {said}.")).with_code(Some(format!("container-{}", code.to_lowercase())))));
            }
            wait = POLL_MS;
        }
    }

    async fn recent_page(&self, token: &str, reference: &str, limit: usize, cursor: Option<String>) -> Result<PostsPage, CallError> {
        let mut query = vec![("fields", "id,text,permalink,timestamp,media_type".to_owned()), ("limit", limit.to_string())];
        if let Some(cursor) = cursor {
            query.push(("after", cursor));
        }
        let got = self.core.get(&format!("/{reference}/threads"), token, &query, "reading the profile's posts", None).await?;
        Ok(PostsPage { items: data(&got), next: graph_next(&got) })
    }

    fn check(&self, version: &Value) -> Value {
        let media = version["media"].as_array().cloned().unwrap_or_default();
        let mut problems = Vec::new();
        if media.len() > 20 {
            problems.push(problem(format!("{LABEL} takes at most 20 items in one post.")));
        }
        let variants = self.deps.variants.is_some();
        for m in &media {
            let name = m["name"].as_str().unwrap_or("");
            let what = if name.is_empty() { "A file" } else { name };
            let ext = extension(name, m["url"].as_str().unwrap_or(""));
            let bytes = m["bytes"].as_f64();
            if m["kind"].as_str() == Some("image") {
                if !variants && ext.as_deref().is_some_and(|e| !["jpg", "jpeg", "png"].contains(&e)) {
                    problems.push(problem(format!("{LABEL} takes JPEG or PNG images only; {what} is not one.")));
                }
                if bytes.is_some_and(|b| b > if variants { 40.0 * 1024.0 * 1024.0 } else { MAX_IMAGE_BYTES }) {
                    problems.push(problem(format!("{LABEL} takes images up to {} MB; {what} is larger.", if variants { 40 } else { 8 })));
                }
            } else {
                if ext.as_deref().is_some_and(|e| !["mp4", "mov"].contains(&e)) {
                    problems.push(problem(format!("{LABEL} takes MP4 or MOV videos only; {what} is not one.")));
                }
                if bytes.is_some_and(|b| b > MAX_VIDEO_BYTES) {
                    problems.push(problem(format!("{LABEL} takes videos up to 1 GB; {what} is larger.")));
                }
            }
        }
        Value::Array(problems)
    }

    async fn connect(&self, code: &str, context: &Value) -> Result<Value, CallError> {
        let redirect = self.deps.sign_in.redirect_uri(NAME);
        let mut c = Call::new(Method::Post, "https://graph.threads.net/oauth/access_token");
        c.form = Some(pairs(&[
            ("client_id", self.app.client_id.clone()),
            ("client_secret", self.app.client_secret.clone()),
            ("grant_type", "authorization_code".into()),
            ("redirect_uri", redirect),
            ("code", HASH_END.replace(code, "").into_owned()),
        ]));
        c.timeout_ms = Some(30_000);
        let exchanged = self.core.call(c, "the sign-in").await?;
        let Some(short) = exchanged.get("access_token").and_then(|v| str(v)) else {
            return Ok(json!({ "ok": false, "reason": format!("{LABEL} handed back no token.") }));
        };
        let query = pairs(&[("grant_type", "th_exchange_token".into()), ("client_secret", self.app.client_secret.clone()), ("access_token", short.to_owned())]);
        let mut c = Call::new(Method::Get, format!("https://graph.threads.net/access_token?{}", search_string(&query)));
        c.timeout_ms = Some(30_000);
        let tokens = self.core.long_lived(&self.core.call(c, "the long-lived sign-in").await?)?;
        let me = self.core.get("/me", &tokens.access, &[("fields", "id,username,name".into())], "reading the profile", None).await?;
        let (Some(reference), Some(username)) = (me.get("id").and_then(|v| str(v)), me.get("username").and_then(|v| str(v))) else {
            return Ok(json!({ "ok": false, "reason": format!("{LABEL} did not say which profile signed in.") }));
        };
        let token = self
            .deps
            .keeper
            .keep(&grant_place(context), KeepInput { network: NAME.into(), subject: reference.to_owned(), refs: vec![reference.to_owned()], tokens, app: fingerprint(&self.app.client_id) })
            .await?;
        Ok(json!({ "ok": true, "accounts": [{ "ref": reference, "name": format!("@{username}") }], "token": token, "rights": ["read", "publish"] }))
    }

    async fn posts(&self, token: &str, reference: &str, since: Option<&str>) -> Result<Value, CallError> {
        let access = self.tokens_of(token).await?.access;
        let listed = paged_posts(
            |cursor| self.recent_page(&access, reference, 20, cursor),
            20,
            |m| m.get("id").and_then(|v| str(v)).map(str::to_owned),
            |m| madops_base::js::date_parse(m.get("timestamp").and_then(|v| str(v)).unwrap_or("")),
            since,
            POST_PAGES,
        )
        .await?;
        let mut out = Vec::new();
        for m in &listed.items {
            let Some(id) = m.get("id").and_then(|v| str(v)) else { continue };
            let published_at = m.get("timestamp").and_then(|v| str(v)).map_or_else(|| iso_ms(self.now()), str::to_owned);
            let mut figures: Vec<(&str, f64)> = Vec::new();
            if madops_base::js::date_parse(&published_at).is_some_and(|at| self.now() - at < 30 * DAY_MS) {
                match self.core.get(&format!("/{id}/insights"), &access, &[("metric", "views,likes,replies,reposts,quotes".into())], "reading a post's figures", None).await {
                    Ok(got) => {
                        let mut values: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
                        for entry in data(&got) {
                            let name = entry.get("name").and_then(|v| str(v));
                            let total = obj(entry.get("total_value").unwrap_or(&Value::Null)).get("value").and_then(num);
                            let first = entry.get("values").and_then(Value::as_array).and_then(|v| obj(v.first().unwrap_or(&Value::Null)).get("value").and_then(num));
                            let value = match (total, entry.get("values").is_some_and(Value::is_array)) {
                                (Some(total), _) => Some(total),
                                (None, true) => first,
                                (None, false) => None,
                            };
                            if let (Some(name), Some(value)) = (name, value) {
                                values.insert(name.to_owned(), value);
                            }
                        }
                        if let Some(views) = values.get("views") {
                            figures.push(("impressions", *views));
                        }
                        if let Some(likes) = values.get("likes") {
                            figures.push(("likes", *likes));
                        }
                        if let Some(replies) = values.get("replies") {
                            figures.push(("comments", *replies));
                        }
                        let (reposts, quotes) = (values.get("reposts"), values.get("quotes"));
                        if reposts.is_some() || quotes.is_some() {
                            figures.push(("shares", reposts.copied().unwrap_or(0.0) + quotes.copied().unwrap_or(0.0)));
                        }
                    }
                    Err(error) if kind_of(&error) == Some(TroubleKind::Revoked) => return Err(error),
                    Err(_) => {}
                }
            }
            let permalink = m.get("permalink").and_then(|v| str(v));
            out.push(json!({
                "id": post_id(id, permalink),
                "sentAs": id,
                "text": m.get("text").and_then(|v| str(v)).unwrap_or(""),
                "url": permalink.unwrap_or("https://www.threads.net/"),
                "publishedAt": published_at,
                "figures": figures_value(&figures),
            }));
        }
        let mut answer = Map::new();
        answer.insert("ok".into(), json!(true));
        answer.insert("posts".into(), json!(out));
        Ok(with_read_to(answer, &out, listed.more))
    }
}

fn facts() -> Value {
    json!({
        "name": NAME,
        "label": LABEL,
        "kind": "profile",
        "signInUrl": "https://threads.net/oauth/authorize",
        "rules": { "maxText": 500, "maxImages": 20, "maxVideos": 20, "maxVideoSeconds": 300, "maxBytes": null, "needsMedia": false, "firstComment": false },
        "closedToOutsideAgents": false,
        "outsideAgentsDraftOnly": false,
        "figures": ["impressions", "likes", "comments", "shares"],
        "competitors": false,
        "methods": ["signIn.authorize", "signIn.checkState", "check", "connect", "remove", "posts", "postUrl", "revoke"],
    })
}

#[async_trait]
impl Provider for Threads {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        Ok(match method {
            "signIn.authorize" => {
                let place = sign_in_place(&arg(&args, 0))?;
                let state = self.deps.sign_in.state(&place, NAME, args.get(1).and_then(Value::as_str), None);
                let query = pairs(&[
                    ("client_id", self.app.client_id.clone()),
                    ("redirect_uri", self.deps.sign_in.redirect_uri(NAME)),
                    ("response_type", "code".into()),
                    ("scope", SCOPES.join(",")),
                    ("state", state),
                ]);
                json!(format!("https://threads.net/oauth/authorize?{}", search_string(&query)))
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
            "remove" => json!({ "ok": false, "reason": format!("{LABEL} does not let this app delete posts; delete it in the Threads app.") }),
            "posts" => self.posts(&arg_str(&args, 0), &arg_str(&args, 1), arg_opt(&args, 2).as_deref()).await.unwrap_or_else(|error| refusal_of(&error, LABEL)),
            "postUrl" => {
                let id = arg_str(&args, 1);
                json!(match id.split('~').nth(1) {
                    None => "https://www.threads.net/".to_owned(),
                    Some(path) => format!("https://www.threads.net/{path}"),
                })
            }
            "revoke" => {
                self.deps.keeper.release(&arg_str(&args, 0), |_| async { Ok(()) }).await.map_err(thrown_of)?;
                Value::Null
            }
            other => return Err(Thrown::error(format!("{NAME} has no method {other}"))),
        })
    }
}

#[async_trait]
impl LiveNetwork for Threads {
    fn facts(&self) -> Value {
        facts()
    }

    fn policy(&self) -> Arc<dyn RefreshPolicy> {
        self.policy.clone()
    }

    fn stage_seconds(&self, payload: &Value) -> f64 {
        let media = payload["media"].as_array().map_or(0, Vec::len);
        let videos = payload["media"].as_array().into_iter().flatten().filter(|m| m["kind"].as_str() == Some("video")).count();
        if media > 1 {
            10.0 * media as f64
        } else if videos > 0 {
            40.0
        } else {
            5.0
        }
    }

    async fn stage(&self, access: &Access, reference: &str, payload: &Value) -> Result<Value, CallError> {
        let token = access.renew().await?.access;
        let limit = self.core.get(&format!("/{reference}/threads_publishing_limit"), &token, &[("fields", "quota_usage,config".into())], "reading the daily posting limit", None).await?;
        let quota = data(&limit).into_iter().next().unwrap_or_default();
        let used = quota.get("quota_usage").and_then(num);
        let total = obj(quota.get("config").unwrap_or(&Value::Null)).get("quota_total").and_then(num);
        if let (Some(used), Some(total)) = (used, total)
            && used >= total
        {
            return Err(CallError::Trouble(
                Trouble::new(TroubleKind::Throttled, format!("{LABEL} allows {} posts a day for this profile, and they are used; it goes once the day's count allows.", js_number(total))).with_retry_after(Some(3600)),
            ));
        }
        let text = cut(payload["text"].as_str().unwrap_or(""), 500);
        let given = payload["media"].as_array().cloned().unwrap_or_default();
        let media: Vec<Value> = match &self.deps.variants {
            Some(variants) => {
                let place = FilePlace { account_id: access.grant.place.account_id.clone(), sub_account_id: access.grant.place.sub_account_id.clone() };
                futures::future::try_join_all(given.iter().map(|m| {
                    let (variants, place) = (variants.clone(), &place);
                    async move {
                        if m["kind"].as_str() != Some("image") {
                            return Ok(m.clone());
                        }
                        let url = variants.jpeg(place, m["url"].as_str().unwrap_or(""), JpegOptions { max_bytes: MAX_IMAGE_BYTES as usize, keep: vec!["png".into()] }).await?;
                        let mut changed = m.clone();
                        changed["url"] = json!(url);
                        Ok::<Value, CallError>(changed)
                    }
                }))
                .await?
            }
            None => given,
        };
        let wait_of = |m: &Value| if m["kind"].as_str() == Some("video") { 10_000 } else { 2_000 };
        if media.len() <= 1 {
            let form: Vec<(&str, String)> = match media.first() {
                Some(m) => {
                    let mut form = item(m);
                    form.push(("text", text));
                    form
                }
                None => {
                    let mut form = vec![("media_type", "TEXT".to_owned()), ("text", text)];
                    if let Some(link) = payload["link"].as_str() {
                        form.push(("link_attachment", link.to_owned()));
                    }
                    form
                }
            };
            let made = self.core.post(&format!("/{reference}/threads"), &token, &form, "the post's container", None).await?;
            let Some(container) = made.get("id").and_then(|v| str(v)).map(str::to_owned) else {
                return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} made no container for the post.")));
            };
            self.ready(&token, &container, media.first().map_or(2_000, wait_of)).await?;
            return Ok(json!({ "container": container }));
        }
        let mut children = Vec::new();
        for m in &media {
            let mut form = item(m);
            form.push(("is_carousel_item", "true".into()));
            let made = self.core.post(&format!("/{reference}/threads"), &token, &form, "a carousel item's container", None).await?;
            let Some(child) = made.get("id").and_then(|v| str(v)).map(str::to_owned) else {
                return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} made no container for a carousel item.")));
            };
            self.ready(&token, &child, wait_of(m)).await?;
            children.push(child);
        }
        let made = self.core.post(&format!("/{reference}/threads"), &token, &[("media_type", "CAROUSEL".into()), ("children", children.join(",")), ("text", text)], "the carousel", None).await?;
        let Some(container) = made.get("id").and_then(|v| str(v)).map(str::to_owned) else {
            return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} made no container for the carousel.")));
        };
        self.ready(&token, &container, 2_000).await?;
        Ok(json!({ "container": container }))
    }

    async fn commit(&self, access: &Access, reference: &str, staged: &Value, _payload: &Value, context: &CommitContext) -> Result<Committed, CallError> {
        let container = staged["container"].as_str().unwrap_or("").to_owned();
        let mut state = Map::new();
        state.insert("container".into(), json!(container));
        context.remember(state).await?;
        if !context.may_write() {
            return Ok(not_written());
        }
        let published = match self.core.post(&format!("/{reference}/threads_publish"), &access.tokens.access, &[("creation_id", container)], "publishing the post", Some(10_000)).await {
            Ok(published) => published,
            Err(CallError::Trouble(t)) if EXPIRED.is_match(&t.message) => {
                return Err(CallError::Trouble(Trouble::new(TroubleKind::Unavailable, t.message.clone()).with_code(Some(RESTAGE.into()))));
            }
            Err(error) => return Ok(Committed::of(after_write(&error))),
        };
        let Some(id) = published.get("id").and_then(|v| str(v)).map(str::to_owned) else { return Ok(sent(None)) };
        let query = pairs(&[("fields", "permalink".into()), ("access_token", access.tokens.access.clone())]);
        let mut c = Call::new(Method::Get, format!("{}/{id}?{}", self.core.api, search_string(&query)));
        c.timeout_ms = Some(800);
        let permalink = match self.core.call(c, "reading the post's link").await {
            Ok(got) => got.get("permalink").and_then(|v| str(v)).map(str::to_owned),
            Err(_) => None,
        };
        Ok(sent(Some(post_id(&id, permalink.as_deref()))))
    }

    async fn find(&self, access: &Access, reference: &str, state: &Map<String, Value>, payload: Option<&Value>, since: i64) -> Result<Found, CallError> {
        let found: Result<Found, CallError> = async {
            let token = &access.tokens.access;
            let container = state.get("container").and_then(|v| str(v));
            if let Some(container) = container {
                let status = self.core.get(&format!("/{container}"), token, &[("fields", "status".into())], "checking the post's media", None).await?;
                if status.get("status").and_then(|v| str(v)) != Some("PUBLISHED") {
                    return Ok(lookup_found(false));
                }
            }
            let text = payload.map(|p| crate::objects::js_trim(p["text"].as_str().unwrap_or("")));
            for m in self.recent_page(token, reference, 10, None).await?.items {
                let at = madops_base::js::date_parse(m.get("timestamp").and_then(|v| str(v)).unwrap_or(""));
                let Some(id) = m.get("id").and_then(|v| str(v)) else { continue };
                if !at.is_some_and(|at| at >= since - 60_000) {
                    continue;
                }
                if text.as_ref().is_none_or(|t| crate::objects::js_trim(m.get("text").and_then(|v| str(v)).unwrap_or("")) == *t) {
                    return Ok(lookup_id(post_id(id, m.get("permalink").and_then(|v| str(v)))));
                }
            }
            Ok(lookup_found(container.is_some()))
        }
        .await;
        quiet_find(found)
    }
}

pub fn threads(app: AppCredentials, deps: AdapterDeps, version: Option<&str>) -> Arc<Threads> {
    let core = Arc::new(Core {
        api: format!("https://graph.threads.net/{}", version.unwrap_or("v1.0")),
        http: super::http::caller_for(deps.network.clone(), &["graph.threads.net"]),
        now: deps.now.clone(),
    });
    let policy: Arc<dyn RefreshPolicy> = Arc::new(Policy(core.clone()));
    Arc::new(Threads { app, deps, core, policy })
}

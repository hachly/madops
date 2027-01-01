// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::json::{iso_ms, js_number, stringify};
use madops_base::seams::networks::app_secret_proof;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::grants::{KeepInput, Opened, RefreshPolicy, Tokens, fingerprint};
use super::http::{Answer, Call, CallError, Caller, Method, Trouble, TroubleKind, Unreached, cut, kind_of, kind_of_status, num, obj, pairs, refusal_of, retry_after, search_string, str, thrown_of, trouble};
use super::live::{
    Access, AdapterDeps, AppCredentials, CommitContext, Committed, Found, LiveNetwork, POST_PAGES, PostsPage, after_write, arg, arg_opt, arg_str, check_state, graph_next, grant_place, lookup_found, lookup_id, lookup_unknown,
    not_written, paged_posts, problem, quiet_find, sign_in_place, with_params, with_read_to,
};
use super::stages::StageChange;
use super::threads::extension;
use crate::objects::{js_number_value, js_trim};
use crate::providers::{Provider, Thrown};
use crate::networks::data;

const NAME: &str = "facebook";
const LABEL: &str = "Facebook";
const SCOPES: [&str; 8] = ["pages_show_list", "pages_manage_posts", "pages_read_engagement", "read_insights", "business_management", "instagram_basic", "instagram_content_publish", "instagram_manage_insights"];
const MESSAGING_SCOPES: [&str; 3] = ["pages_messaging", "pages_manage_metadata", "instagram_manage_messages"];
pub const POSTING_ONLY: [&str; 2] = ["pages_manage_posts", "instagram_content_publish"];
const DAY_MS: i64 = 86_400_000;
const MAX_PHOTO_BYTES: f64 = 4.0 * 1024.0 * 1024.0;
const PHOTO_TYPES: [&str; 10] = ["jpg", "jpeg", "png", "gif", "tif", "tiff", "heif", "heic", "webp", "bmp"];
const POST_FIELDS: &str = "id,message,permalink_url,created_time,attachments{media_type,target{id}},shares,reactions.summary(total_count).limit(0),comments.summary(total_count).limit(0)";

static POST_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9]+_[0-9]+$").expect("post id"));
static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9]+$").expect("digits"));

struct Core {
    graph: String,
    http: Caller,
    secret: String,
}

fn failure(answer: &Answer, what: &str) -> Trouble {
    let body = answer.json();
    let e = obj(obj(&body).get("error").unwrap_or(&Value::Null)).clone();
    let code = e.get("code").and_then(num);
    let sub = e.get("error_subcode").and_then(num);
    let said = e.get("error_user_msg").and_then(|v| str(v)).or_else(|| e.get("message").and_then(|v| str(v))).map_or_else(|| format!("answered {}", answer.status), str::to_owned);
    let reason = format!("{LABEL} refused {what}: {said}");
    let coded = code.map_or_else(|| answer.status.to_string(), js_number);
    let later = retry_after(answer);
    let made = |kind: TroubleKind, message: String, retry: Option<i64>| Trouble::new(kind, message).with_code(Some(coded.clone())).with_retry_after(retry);
    if sub == Some(492.0) {
        return made(TroubleKind::Revoked, format!("The person who connected this Page no longer has a role on it ({said}). Somebody who has one has to connect it."), later);
    }
    if code == Some(190.0) || code == Some(102.0) || sub.is_some_and(|s| [458.0, 459.0, 460.0, 463.0, 464.0, 467.0].contains(&s)) {
        return made(TroubleKind::Revoked, format!("{LABEL} no longer accepts this Page's sign-in ({said}). Connect it again."), later);
    }
    if code.is_some_and(|c| [4.0, 17.0, 32.0, 613.0, 80001.0].contains(&c)) {
        return made(TroubleKind::Throttled, format!("{LABEL}'s rate limit was reached; it goes again later."), Some(later.unwrap_or(900)));
    }
    if code == Some(368.0) {
        return made(TroubleKind::Throttled, format!("{LABEL} is holding posts from this Page for now: {said}"), Some(3600));
    }
    if code == Some(1.0) || code == Some(2.0) {
        return made(TroubleKind::Unavailable, format!("{LABEL} failed on its side: {said}"), Some(later.unwrap_or(60)));
    }
    if code == Some(100.0) && sub == Some(33.0) {
        return made(TroubleKind::Gone, format!("{LABEL} has no such post or Page any more."), later);
    }
    if code == Some(506.0) {
        return made(TroubleKind::Refused, format!("{LABEL} refused the post as a duplicate of one the Page just made."), later);
    }
    if code == Some(10.0) || code == Some(200.0) {
        return made(TroubleKind::Refused, format!("{LABEL} does not allow this with the Page's sign-in here ({said}); connect the Page again and allow posting."), later);
    }
    if code.is_none() {
        return made(kind_of_status(answer.status), reason, later);
    }
    made(TroubleKind::Refused, reason, later)
}

impl Core {
    fn credentials(&self, token: &str) -> Vec<(&'static str, String)> {
        vec![("access_token", token.to_owned()), ("appsecret_proof", app_secret_proof(&self.secret, token))]
    }

    async fn call(&self, c: Call, what: &str) -> Result<Map<String, Value>, CallError> {
        let answer = (self.http)(c).await?;
        let body = obj(&answer.json()).clone();
        if (200..300).contains(&answer.status) && !body.contains_key("error") {
            return Ok(body);
        }
        Err(CallError::Trouble(failure(&answer, what)))
    }

    fn joined(&self, query: &[(&str, String)], token: &str) -> String {
        let mut all = pairs(query);
        for (key, value) in self.credentials(token) {
            super::http::set_pair(&mut all, key, value);
        }
        search_string(&all)
    }

    async fn get(&self, path: &str, token: &str, query: &[(&str, String)], what: &str, timeout_ms: Option<u64>) -> Result<Map<String, Value>, CallError> {
        let mut c = Call::new(Method::Get, format!("{}{path}?{}", self.graph, self.joined(query, token)));
        c.timeout_ms = timeout_ms;
        self.call(c, what).await
    }

    async fn bare(&self, path: &str, query: &[(&str, String)], what: &str) -> Result<Map<String, Value>, CallError> {
        let mut c = Call::new(Method::Get, format!("{}{path}?{}", self.graph, search_string(&pairs(query))));
        c.timeout_ms = Some(30_000);
        self.call(c, what).await
    }

    async fn post(&self, path: &str, token: &str, form: &[(&str, String)], what: &str, timeout_ms: Option<u64>) -> Result<Map<String, Value>, CallError> {
        let mut all = pairs(form);
        for (key, value) in self.credentials(token) {
            super::http::set_pair(&mut all, key, value);
        }
        let mut c = Call::new(Method::Post, format!("{}{path}", self.graph));
        c.form = Some(all);
        c.timeout_ms = timeout_ms;
        self.call(c, what).await
    }
}

struct Policy {
    app: String,
}

#[async_trait]
impl RefreshPolicy for Policy {
    fn label(&self) -> String {
        LABEL.into()
    }

    fn app(&self) -> Option<String> {
        Some(self.app.clone())
    }

    fn due(&self, _tokens: &Tokens, _at: i64) -> bool {
        false
    }

    async fn refresh(&self, _tokens: &Tokens) -> Result<Tokens, CallError> {
        Err(trouble(TroubleKind::Revoked, format!("{LABEL}'s sign-in cannot be renewed here. Connect the Page again.")))
    }
}

pub struct Facebook {
    app: AppCredentials,
    messaging: bool,
    deps: AdapterDeps,
    version: String,
    core: Arc<Core>,
    policy: Arc<dyn RefreshPolicy>,
}

fn page_token(tokens: &Tokens, page: &str) -> Result<String, CallError> {
    tokens
        .extra(&format!("page:{page}"))
        .map(str::to_owned)
        .ok_or_else(|| trouble(TroubleKind::Revoked, format!("{LABEL}'s sign-in here no longer covers this Page. Connect it again.")))
}

fn url_of(page: &str, id: &str) -> String {
    let (owner, item) = if id.contains('_') {
        let mut parts = id.split('_');
        (parts.next().unwrap_or(page).to_owned(), parts.next().unwrap_or(id).to_owned())
    } else {
        (page.to_owned(), id.to_owned())
    };
    format!("https://www.facebook.com/{owner}/posts/{item}")
}

fn video_of(p: &Map<String, Value>) -> Option<String> {
    let attachments = obj(p.get("attachments").unwrap_or(&Value::Null)).clone();
    for a in data(&attachments) {
        let kind = a.get("media_type").and_then(|v| str(v));
        if kind == Some("video") || kind == Some("reel") {
            return obj(a.get("target").unwrap_or(&Value::Null)).get("id").and_then(|v| str(v)).map(str::to_owned);
        }
    }
    None
}

struct Page {
    id: String,
    name: String,
    token: String,
}

impl Facebook {
    fn now(&self) -> i64 {
        (self.deps.now)()
    }

    async fn opened(&self, reference: &str) -> Result<(super::grants::Grant, Tokens), CallError> {
        match self.deps.keeper.tokens(reference, self.policy.clone(), true).await? {
            Opened::Ready { grant, tokens } => Ok((grant, tokens)),
            Opened::Refreshing => Err(trouble(TroubleKind::Unavailable, "The sign-in is being renewed.")),
        }
    }

    async fn pages_of(&self, user_token: &str) -> Result<Vec<Page>, CallError> {
        let mut pages: super::live::Ordered<Page> = super::live::Ordered::default();
        let mut url = Some(format!("{}/me/accounts?{}", self.core.graph, self.core.joined(&[("fields", "id,name,access_token,tasks".into()), ("limit", "100".into())], user_token)));
        let mut page = 0;
        while let Some(at) = url.take() {
            if page >= 20 {
                break;
            }
            page += 1;
            let mut c = Call::new(Method::Get, at);
            c.timeout_ms = Some(30_000);
            let got = self.core.call(c, "reading the Pages shared").await?;
            for p in data(&got) {
                let id = p.get("id").and_then(|v| str(v));
                let token = p.get("access_token").and_then(|v| str(v));
                let tasks: Option<Vec<String>> = p.get("tasks").and_then(Value::as_array).map(|t| t.iter().filter_map(Value::as_str).map(str::to_owned).collect());
                let (Some(id), Some(token)) = (id, token) else { continue };
                if tasks.as_ref().is_some_and(|t| !t.iter().any(|t| t == "CREATE_CONTENT") && !t.iter().any(|t| t == "MANAGE")) {
                    continue;
                }
                pages.insert(id.to_owned(), Page { id: id.to_owned(), name: p.get("name").and_then(|v| str(v)).unwrap_or(id).to_owned(), token: token.to_owned() });
            }
            let Some(next) = obj(got.get("paging").unwrap_or(&Value::Null)).get("next").and_then(|v| str(v)).map(str::to_owned) else { break };
            let Some(parsed) = madops_base::front::start::whatwg_url(&next) else {
                return Err(super::http::plain(format!("Invalid URL: {next}")));
            };
            if !parsed.href.starts_with("https://graph.facebook.com/") {
                break;
            }
            url = Some(with_params(&parsed.href, &self.core.credentials(user_token)));
        }
        Ok(pages.into_values())
    }

    async fn linked_instagram(&self, pages: &[Page]) -> Result<Vec<(String, String, String)>, CallError> {
        let mut out: super::live::Ordered<(String, String, String)> = super::live::Ordered::default();
        for page in pages {
            let got = match self.core.get(&format!("/{}", page.id), &page.token, &[("fields", "instagram_business_account{id,username,name,profile_picture_url}".into())], "reading the Page's Instagram account", Some(30_000)).await {
                Ok(got) => got,
                Err(error) if kind_of(&error) == Some(TroubleKind::Revoked) => return Err(error),
                Err(_) => continue,
            };
            let ig = obj(got.get("instagram_business_account").unwrap_or(&Value::Null)).clone();
            let Some(reference) = ig.get("id").and_then(|v| str(v)).map(str::to_owned) else { continue };
            if out.contains(&reference) {
                continue;
            }
            let name = match ig.get("username").and_then(|v| str(v)) {
                Some(username) => format!("@{username}"),
                None => ig.get("name").and_then(|v| str(v)).unwrap_or(&reference).to_owned(),
            };
            out.insert(reference.clone(), (reference, name, page.id.clone()));
        }
        Ok(out.into_values())
    }

    async fn recent_page(&self, token: &str, page: &str, limit: usize, cursor: Option<String>) -> Result<PostsPage, CallError> {
        let mut query = vec![("fields", POST_FIELDS.to_owned()), ("limit", limit.to_string())];
        if let Some(cursor) = cursor {
            query.push(("after", cursor));
        }
        let got = self.core.get(&format!("/{page}/published_posts"), token, &query, "reading the Page's posts", None).await?;
        Ok(PostsPage { items: data(&got), next: graph_next(&got) })
    }

    fn check(&self, version: &Value) -> Value {
        let mut problems = Vec::new();
        let media = version["media"].as_array().cloned().unwrap_or_default();
        let videos = media.iter().filter(|m| m["kind"].as_str() == Some("video")).count();
        if videos > 0 && media.len() > videos {
            problems.push(problem(format!("{LABEL} takes photos or one video in a post, not both.")));
        }
        for m in &media {
            if m["kind"].as_str() != Some("image") {
                continue;
            }
            let name = m["name"].as_str().unwrap_or("");
            let what = if name.is_empty() { "A photo" } else { name };
            if extension(name, m["url"].as_str().unwrap_or("")).is_some_and(|e| !PHOTO_TYPES.contains(&e.as_str())) {
                problems.push(problem(format!("{LABEL} takes JPEG, PNG, GIF, TIFF, HEIF or WebP photos; {what} is not one.")));
            }
            if m["bytes"].as_f64().is_some_and(|b| b > MAX_PHOTO_BYTES) {
                problems.push(problem(format!("{LABEL} takes photos up to 4 MB; {what} is larger.")));
            }
        }
        if videos > 0 && version["firstComment"].as_str().is_some_and(|c| !js_trim(c).is_empty()) {
            problems.push(json!({ "field": "firstComment", "message": format!("{LABEL} takes a first comment on text and photo posts, not on a video.") }));
        }
        match version.get("options").and_then(|o| o.get("title")) {
            None | Some(Value::Null) => {}
            Some(Value::String(_)) if videos > 0 => {}
            Some(_) => problems.push(json!({ "field": "options", "key": "title", "message": format!("{LABEL}'s title is text, for a post with a video.") })),
        }
        Value::Array(problems)
    }

    async fn connect(&self, code: &str, context: &Value) -> Result<Value, CallError> {
        let exchanged = self
            .core
            .bare(
                "/oauth/access_token",
                &[("client_id", self.app.client_id.clone()), ("client_secret", self.app.client_secret.clone()), ("redirect_uri", self.deps.sign_in.redirect_uri(NAME)), ("code", code.to_owned())],
                "the sign-in",
            )
            .await?;
        let Some(short) = exchanged.get("access_token").and_then(|v| str(v)).map(str::to_owned) else {
            return Ok(json!({ "ok": false, "reason": format!("{LABEL} handed back no token.") }));
        };
        let long = self
            .core
            .bare(
                "/oauth/access_token",
                &[("grant_type", "fb_exchange_token".into()), ("client_id", self.app.client_id.clone()), ("client_secret", self.app.client_secret.clone()), ("fb_exchange_token", short)],
                "the long-lived sign-in",
            )
            .await?;
        let Some(user) = long.get("access_token").and_then(|v| str(v)).map(str::to_owned) else {
            return Ok(json!({ "ok": false, "reason": format!("{LABEL} handed back no long-lived token.") }));
        };
        let seconds = long.get("expires_in").and_then(num);
        let mut answer = self.finish(user.clone(), seconds, context, None).await?;
        if answer.get("ok") == Some(&json!(true)) {
            answer["shared"] = json!({ "provider": "meta", "app": self.app.client_id, "token": user });
        }
        Ok(answer)
    }

    async fn finish(&self, user: String, seconds: Option<f64>, context: &Value, wanted: Option<&[String]>) -> Result<Value, CallError> {
        let permissions = self.core.get("/me/permissions", &user, &[], "reading what the sign-in granted", None).await?;
        let granted: Vec<String> = data(&permissions).iter().filter(|p| p.get("status") == Some(&json!("granted"))).map(|p| p.get("permission").and_then(|v| str(v)).unwrap_or("").to_owned()).collect();
        let me = self.core.get("/me", &user, &[("fields", "id,name".into())], "reading who signed in", None).await?;
        let Some(subject) = me.get("id").and_then(|v| str(v)).map(str::to_owned) else {
            return Ok(json!({ "ok": false, "reason": format!("{LABEL} did not say who signed in.") }));
        };
        let pages = self.pages_of(&user).await?;
        if pages.is_empty() {
            return Ok(json!({ "ok": false, "reason": "The sign-in shared no Page this person can post to. Sign in again and choose the Pages to connect." }));
        }
        let has = |p: &str| granted.iter().any(|g| g == p);
        let mut rights = vec!["read"];
        if has("pages_manage_posts") {
            rights.push("publish");
        }
        let mut instagram = if rights.contains(&"publish") && has("instagram_basic") && has("instagram_content_publish") { self.linked_instagram(&pages).await? } else { Vec::new() };
        let mut chosen: Vec<&Page> = pages.iter().collect();
        if let Some(wanted) = wanted {
            chosen.retain(|p| wanted.contains(&p.id));
            instagram.retain(|(r, _, _)| wanted.contains(r));
        }
        let mut accounts: Vec<Value> = chosen.iter().map(|p| json!({ "ref": p.id, "name": p.name })).collect();
        accounts.extend(instagram.iter().map(|(r, n, _)| json!({ "ref": r, "name": n, "network": "instagram" })));
        if !rights.contains(&"publish") || accounts.is_empty() {
            return Ok(json!({ "ok": true, "accounts": accounts, "token": "none", "rights": rights }));
        }
        let mut extra = Map::new();
        extra.insert("scope".into(), json!(granted.join(",")));
        for p in &pages {
            extra.insert(format!("page:{}", p.id), json!(p.token));
        }
        for (r, _, page) in &instagram {
            extra.insert(format!("ig:{r}"), json!(page));
        }
        let mut refs: Vec<String> = chosen.iter().map(|p| p.id.clone()).collect();
        refs.extend(instagram.iter().map(|(r, _, _)| r.clone()));
        let tokens = Tokens { access: user, refresh: None, expires_at: seconds.map(|s| self.now() + (s * 1000.0) as i64), refresh_expires_at: None, extra: Some(extra) };
        let token = self.deps.keeper.keep(&grant_place(context), KeepInput { network: NAME.into(), subject, refs, tokens, app: fingerprint(&self.app.client_id) }).await?;
        Ok(json!({ "ok": true, "accounts": accounts, "token": token, "rights": rights }))
    }

    async fn posts(&self, token: &str, reference: &str, since: Option<&str>) -> Result<Value, CallError> {
        let (grant, tokens) = self.opened(token).await?;
        let access = page_token(&tokens, reference)?;
        let mut out: super::live::Ordered<Value> = super::live::Ordered::default();
        let mut by_video: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        let listed = paged_posts(
            |cursor| self.recent_page(&access, reference, 20, cursor),
            20,
            |p| p.get("id").and_then(|v| str(v)).map(str::to_owned),
            |p| madops_base::js::date_parse(p.get("created_time").and_then(|v| str(v)).unwrap_or("")),
            since,
            POST_PAGES,
        )
        .await?;
        for p in &listed.items {
            let Some(id) = p.get("id").and_then(|v| str(v)) else { continue };
            let published_at = p.get("created_time").and_then(|v| str(v)).map_or_else(|| iso_ms(self.now()), str::to_owned);
            let mut figures = Map::new();
            let summary_of = |key: &str| obj(obj(p.get(key).unwrap_or(&Value::Null)).get("summary").unwrap_or(&Value::Null)).get("total_count").and_then(num);
            if let Some(likes) = summary_of("reactions") {
                figures.insert("likes".into(), js_number_value(likes));
            }
            if let Some(comments) = summary_of("comments") {
                figures.insert("comments".into(), js_number_value(comments));
            }
            figures.insert("shares".into(), js_number_value(obj(p.get("shares").unwrap_or(&Value::Null)).get("count").and_then(num).unwrap_or(0.0)));
            if madops_base::js::date_parse(&published_at).is_some_and(|at| self.now() - at < 30 * DAY_MS) {
                match self.core.get(&format!("/{id}/insights"), &access, &[("metric", "post_media_view,post_total_media_view_unique,post_clicks".into())], "reading a post's figures", None).await {
                    Ok(insights) => {
                        for entry in data(&insights) {
                            let value = entry.get("values").and_then(Value::as_array).and_then(|v| obj(v.first().unwrap_or(&Value::Null)).get("value").and_then(num));
                            let Some(value) = value else { continue };
                            match entry.get("name").and_then(|v| str(v)) {
                                Some("post_media_view") => {
                                    figures.insert("impressions".into(), js_number_value(value));
                                }
                                Some("post_total_media_view_unique") => {
                                    figures.insert("reach".into(), js_number_value(value));
                                }
                                Some("post_clicks") => {
                                    figures.insert("clicks".into(), js_number_value(value));
                                }
                                _ => {}
                            }
                        }
                    }
                    Err(error) if kind_of(&error) == Some(TroubleKind::Revoked) => return Err(error),
                    Err(_) => {}
                }
            }
            let parts: Vec<f64> = ["likes", "comments", "shares", "clicks"].iter().filter_map(|k| figures.get(*k).and_then(Value::as_f64)).collect();
            if !parts.is_empty() {
                figures.insert("engagement".into(), js_number_value(parts.iter().sum()));
            }
            let video = video_of(p);
            let mut item = Map::new();
            item.insert("id".into(), json!(id));
            if let Some(video) = &video {
                item.insert("sentAs".into(), json!(video));
            }
            item.insert("text".into(), json!(p.get("message").and_then(|v| str(v)).unwrap_or("")));
            item.insert("url".into(), json!(p.get("permalink_url").and_then(|v| str(v)).map_or_else(|| url_of(reference, id), str::to_owned)));
            item.insert("publishedAt".into(), json!(published_at));
            item.insert("figures".into(), Value::Object(figures));
            out.insert(id.to_owned(), Value::Object(item));
            if let Some(video) = video {
                by_video.insert(video, id.to_owned());
            }
        }
        let from_list: Vec<Value> = out.values().cloned().collect();
        let mut failed = Vec::new();
        let stages = self.deps.stages.open(&grant.place, NAME, reference).await.map_err(CallError::Other)?;
        for stage in stages {
            if let Some(post_id) = by_video.get(&stage.sent_as) {
                if stage.status == "processing" {
                    self.deps.stages.mark(&stage.id, StageChange::Published { post_id: Some(post_id.clone()) }).await.map_err(CallError::Other)?;
                }
                continue;
            }
            let mut status = stage.status.clone();
            let mut reason = stage.reason.clone();
            if status == "processing" {
                match self.core.get(&format!("/{}", stage.sent_as), &access, &[("fields", "status".into())], "reading the video's progress", None).await {
                    Ok(got) => {
                        let v = obj(got.get("status").unwrap_or(&Value::Null)).clone();
                        let said = v.get("video_status").and_then(|v| str(v));
                        if said == Some("error") || said == Some("expired") {
                            let phase = obj(v.get("processing_phase").unwrap_or(&Value::Null)).clone();
                            let why = phase.get("errors").and_then(Value::as_array).and_then(|e| obj(e.first().unwrap_or(&Value::Null)).get("message").and_then(|v| str(v)).map(str::to_owned));
                            status = "failed".into();
                            let said = format!("{LABEL} could not finish the video{}", why.map_or_else(|| ".".to_owned(), |w| format!(": {w}")));
                            self.deps.stages.mark(&stage.id, StageChange::Failed { reason: said.clone() }).await.map_err(CallError::Other)?;
                            reason = Some(said);
                        }
                    }
                    Err(error) if kind_of(&error) == Some(TroubleKind::Revoked) => return Err(error),
                    Err(error) if kind_of(&error) == Some(TroubleKind::Gone) => {
                        status = "failed".into();
                        let said = format!("{LABEL} no longer has the video.");
                        self.deps.stages.mark(&stage.id, StageChange::Failed { reason: said.clone() }).await.map_err(CallError::Other)?;
                        reason = Some(said);
                    }
                    Err(_) => {}
                }
            }
            if status == "failed" {
                failed.push(json!({ "sentAs": stage.sent_as, "reason": reason.unwrap_or_else(|| format!("{LABEL} could not finish the video.")) }));
                continue;
            }
            out.insert(
                stage.sent_as.clone(),
                json!({ "id": stage.sent_as, "sentAs": stage.sent_as, "text": "", "url": format!("https://www.facebook.com/{reference}/videos/{}", stage.sent_as), "publishedAt": iso_ms(stage.created_at), "figures": {} }),
            );
        }
        let mut posts = out.into_values();
        posts.sort_by(|a, b| madops_base::collate::locale_compare(b["publishedAt"].as_str().unwrap_or(""), a["publishedAt"].as_str().unwrap_or("")));
        let mut answer = Map::new();
        answer.insert("ok".into(), json!(true));
        answer.insert("posts".into(), json!(posts));
        answer.insert("failed".into(), json!(failed));
        Ok(with_read_to(answer, &from_list, listed.more))
    }

    async fn revoke(&self, reference: &str) -> Result<(), CallError> {
        let core = self.core.clone();
        let given_back: Vec<String> = if self.messaging { POSTING_ONLY.iter().map(|p| format!("/me/permissions/{p}")).collect() } else { vec!["/me/permissions".to_owned()] };
        self.deps
            .keeper
            .release(reference, |tokens: Tokens| async move {
                let query = search_string(&pairs(&core.credentials(&tokens.access)));
                for path in given_back {
                    let mut c = Call::new(Method::Delete, format!("{}{path}?{query}", core.graph));
                    c.timeout_ms = Some(15_000);
                    let answer = (core.http)(c).await?;
                    if answer.status >= 400 && failure(&answer, "giving back the sign-in").kind != TroubleKind::Revoked {
                        return Err(CallError::Trouble(failure(&answer, "giving back the sign-in")));
                    }
                }
                Ok(())
            })
            .await
    }
}

#[async_trait]
impl Provider for Facebook {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        Ok(match method {
            "signIn.authorize" => {
                let place = sign_in_place(&arg(&args, 0))?;
                let state = self.deps.sign_in.state(&place, NAME, args.get(1).and_then(Value::as_str), None);
                let mut scopes: Vec<&str> = SCOPES.to_vec();
                if self.app.comments {
                    scopes.push("pages_manage_engagement");
                }
                if self.messaging {
                    scopes.extend(MESSAGING_SCOPES);
                }
                let mut asked = vec![
                    ("client_id", self.app.client_id.clone()),
                    ("redirect_uri", self.deps.sign_in.redirect_uri(NAME)),
                    ("response_type", "code".into()),
                    ("scope", scopes.join(",")),
                    ("state", state),
                ];
                if self.messaging {
                    asked.push(("auth_type", "rerequest".into()));
                }
                let query = pairs(&asked);
                json!(format!("https://www.facebook.com/{}/dialog/oauth?{}", self.version, search_string(&query)))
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
            "adopt" => {
                let context = arg(&args, 2);
                if !madops_base::js::truthy(&context) || arg_str(&args, 1) != self.app.client_id {
                    return Ok(json!({ "ok": false, "reason": format!("That sign-in was for another {LABEL} app.") }));
                }
                let wanted: Vec<String> = arg(&args, 3).as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
                self.finish(arg_str(&args, 0), None, &context, Some(&wanted)).await.unwrap_or_else(|error| refusal_of(&error, LABEL))
            }
            "remove" => {
                let removed: Result<(), CallError> = async {
                    let (_, tokens) = self.opened(&arg_str(&args, 0)).await?;
                    let token = page_token(&tokens, &arg_str(&args, 1))?;
                    let query = search_string(&pairs(&self.core.credentials(&token)));
                    self.core.call(Call::new(Method::Delete, format!("{}/{}?{query}", self.core.graph, arg_str(&args, 2))), "deleting the post").await?;
                    Ok(())
                }
                .await;
                match removed {
                    Ok(()) => json!({ "ok": true }),
                    Err(error) => refusal_of(&error, LABEL),
                }
            }
            "posts" => self.posts(&arg_str(&args, 0), &arg_str(&args, 1), arg_opt(&args, 2).as_deref()).await.unwrap_or_else(|error| refusal_of(&error, LABEL)),
            "postUrl" => {
                let (reference, id) = (arg_str(&args, 0), arg_str(&args, 1));
                json!(if POST_ID.is_match(&id) {
                    url_of(&reference, &id)
                } else if DIGITS.is_match(&id) {
                    format!("https://www.facebook.com/{reference}/videos/{id}")
                } else {
                    format!("https://www.facebook.com/{reference}")
                })
            }
            "revoke" => {
                self.revoke(&arg_str(&args, 0)).await.map_err(thrown_of)?;
                Value::Null
            }
            other => return Err(Thrown::error(format!("{NAME} has no method {other}"))),
        })
    }
}

#[async_trait]
impl LiveNetwork for Facebook {
    fn facts(&self) -> Value {
        json!({
            "name": NAME,
            "label": LABEL,
            "kind": "page",
            "signInUrl": "https://www.facebook.com/dialog/oauth",
            "rules": { "maxText": 63_206, "maxImages": 10, "maxVideos": 1, "maxVideoSeconds": 14_400, "maxBytes": null, "needsMedia": false, "firstComment": self.app.comments },
            "closedToOutsideAgents": false,
            "outsideAgentsDraftOnly": false,
            "figures": ["impressions", "reach", "engagement", "likes", "comments", "shares", "clicks"],
            "competitors": false,
            "methods": ["signIn.authorize", "signIn.checkState", "check", "connect", "adopt", "remove", "posts", "postUrl", "revoke"],
        })
    }

    fn policy(&self) -> Arc<dyn RefreshPolicy> {
        self.policy.clone()
    }

    fn stage_seconds(&self, payload: &Value) -> f64 {
        let images = payload["media"].as_array().map_or(0, |m| m.iter().filter(|m| m["kind"].as_str() == Some("image")).count());
        (4.0 * images as f64).max(5.0)
    }

    async fn stage(&self, access: &Access, reference: &str, payload: &Value) -> Result<Value, CallError> {
        let token = page_token(&access.tokens, reference)?;
        let mut photos = Vec::new();
        for m in payload["media"].as_array().cloned().unwrap_or_default() {
            if m["kind"].as_str() != Some("image") {
                continue;
            }
            let made = self.core.post(&format!("/{reference}/photos"), &token, &[("url", m["url"].as_str().unwrap_or("").to_owned()), ("published", "false".into())], "a photo of the post", Some(60_000)).await?;
            let Some(id) = made.get("id").and_then(|v| str(v)).map(str::to_owned) else {
                return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} kept no photo for the post.")));
            };
            photos.push(id);
        }
        Ok(json!({ "photos": photos }))
    }

    async fn commit(&self, access: &Access, reference: &str, staged: &Value, payload: &Value, context: &CommitContext) -> Result<Committed, CallError> {
        let token = page_token(&access.tokens, reference)?;
        let media = payload["media"].as_array().cloned().unwrap_or_default();
        let video = media.iter().find(|m| m["kind"].as_str() == Some("video")).cloned();
        let text = payload["text"].as_str().unwrap_or("").to_owned();
        let mut state = Map::new();
        state.insert("kind".into(), json!(if video.is_some() { "video" } else { "feed" }));
        context.remember(state).await?;
        if !context.may_write() {
            return Ok(not_written());
        }
        let written: Result<Committed, CallError> = async {
            if let Some(video) = video {
                let title = payload.get("options").and_then(|o| o.get("title")).and_then(Value::as_str).map(js_trim).unwrap_or_default();
                let mut form = vec![("file_url", video["url"].as_str().unwrap_or("").to_owned()), ("description", text.clone()), ("published", "true".to_owned())];
                if !title.is_empty() {
                    form.push(("title", cut(&title, 255)));
                }
                let made = self.core.post(&format!("/{reference}/videos"), &token, &form, "publishing the video", Some(10_000)).await?;
                return Ok(match made.get("id").and_then(|v| str(v)) {
                    None => super::live::sent(None),
                    Some(id) => Committed { processing: true, ..super::live::sent(Some(id.to_owned())) },
                });
            }
            let photos = staged["photos"].as_array().cloned().unwrap_or_default();
            let link = payload["link"].as_str();
            let message = match link {
                Some(link) if !photos.is_empty() && !text.contains(link) => format!("{text}{}{link}", if text.is_empty() { "" } else { "\n\n" }),
                _ => text.clone(),
            };
            let mut form = vec![("message", message), ("published", "true".to_owned()), ("fields", "id,permalink_url".to_owned())];
            if !photos.is_empty() {
                form.push(("attached_media", stringify(&json!(photos.iter().map(|id| json!({ "media_fbid": id })).collect::<Vec<_>>()))));
            }
            if let Some(link) = link
                && photos.is_empty()
            {
                form.push(("link", link.to_owned()));
            }
            let made = self.core.post(&format!("/{reference}/feed"), &token, &form, "publishing the post", Some(10_000)).await?;
            Ok(super::live::sent(made.get("id").and_then(|v| str(v)).map(str::to_owned)))
        }
        .await;
        Ok(written.unwrap_or_else(|error| Committed::of(after_write(&error))))
    }

    fn comments(&self) -> bool {
        self.app.comments
    }

    async fn comment(&self, access: &Access, reference: &str, post_id: &str, text: &str) -> Result<String, CallError> {
        if !self.app.comments {
            return Err(super::http::plain("network.comment is not a function"));
        }
        let made = self.core.post(&format!("/{post_id}/comments"), &page_token(&access.tokens, reference)?, &[("message", cut(text, 8000))], "the first comment", Some(15_000)).await?;
        made.get("id").and_then(|v| str(v)).map(str::to_owned).ok_or_else(|| CallError::Unreached(Unreached::new(format!("{LABEL} named no comment for it."), false)))
    }

    async fn find(&self, access: &Access, reference: &str, state: &Map<String, Value>, payload: Option<&Value>, since: i64) -> Result<Found, CallError> {
        let video = state.get("kind").and_then(Value::as_str) == Some("video");
        let found: Result<Found, CallError> = async {
            let token = page_token(&access.tokens, reference)?;
            let text = payload.map(|p| js_trim(p["text"].as_str().unwrap_or("")));
            for p in self.recent_page(&token, reference, 15, None).await?.items {
                let at = madops_base::js::date_parse(p.get("created_time").and_then(|v| str(v)).unwrap_or(""));
                let Some(id) = p.get("id").and_then(|v| str(v)) else { continue };
                if !at.is_some_and(|at| at >= since - 60_000) {
                    continue;
                }
                let message = js_trim(p.get("message").and_then(|v| str(v)).unwrap_or(""));
                if text.as_ref().is_none_or(|text| message == *text || message.starts_with(text.as_str())) {
                    return Ok(lookup_id(if video { video_of(&p).unwrap_or_else(|| id.to_owned()) } else { id.to_owned() }));
                }
            }
            Ok(if video && self.now() - since < 60 * 60_000 { lookup_unknown() } else { lookup_found(false) })
        }
        .await;
        quiet_find(found)
    }
}

pub fn facebook(app: AppCredentials, deps: AdapterDeps, version: Option<&str>) -> Arc<Facebook> {
    facebook_for(app, false, deps, version)
}

pub fn facebook_for(app: AppCredentials, messaging: bool, deps: AdapterDeps, version: Option<&str>) -> Arc<Facebook> {
    let version = version.unwrap_or("v24.0").to_owned();
    let core = Arc::new(Core { graph: format!("https://graph.facebook.com/{version}"), http: super::http::caller_for(deps.network.clone(), &["graph.facebook.com"]), secret: app.client_secret.clone() });
    let policy: Arc<dyn RefreshPolicy> = Arc::new(Policy { app: fingerprint(&app.client_id) });
    Arc::new(Facebook { app, messaging, deps, version, core, policy })
}

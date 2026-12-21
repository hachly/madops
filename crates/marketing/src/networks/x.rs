// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use base64::Engine;
use madops_base::js::encode_uri_component;
use madops_base::json::{iso_ms, js_number};
use regex::Regex;
use serde_json::{Map, Value, json};

use super::grants::{KeepInput, Opened, RefreshPolicy, Tokens, fingerprint};
use super::http::{Answer, Call, CallError, Caller, Method, Trouble, TroubleKind, Unreached, kind_of, kind_of_status, num, obj, pairs, pause, refusal_of, retry_after, search_string, str, thrown_of, trouble};
use super::live::{
    Access, AdapterDeps, AppCredentials, CommitContext, Committed, Found, JS_SPACE, LiveNetwork, PostsPage, after_write, arg, arg_opt, arg_str, check_state, figures_value, grant_place, lookup_found, lookup_id,
    multipart, not_written, paged_posts, problem, quiet_find, sent, sign_in_place, with_read_to,
};
use super::media::{MediaReader, media_reader};
use super::threads::extension;
use crate::objects::js_trim;
use crate::providers::{Provider, Thrown};

const NAME: &str = "x";
const LABEL: &str = "X";
const API: &str = "https://api.x.com/2";
const SCOPES: [&str; 5] = ["tweet.read", "tweet.write", "users.read", "offline.access", "media.write"];
const MAX_WEIGHT: usize = 280;
const URL_WEIGHT: usize = 23;
const READ_EVERY_MS: i64 = 6 * 60 * 60_000;
const SEGMENT: usize = 4 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
const MAX_GIF_BYTES: usize = 15 * 1024 * 1024;
const MAX_VIDEO_BYTES: usize = 512 * 1024 * 1024;

static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("(?i)https?://[^{JS_SPACE}<>\"]+")).expect("link"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("[{JS_SPACE}]+")).expect("spaces"));
static PICTOGRAPHIC: LazyLock<Regex> = LazyLock::new(|| Regex::new("\\p{Extended_Pictographic}|[\\u{1F1E6}-\\u{1F1FF}]").expect("pictographic"));
static MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[\\p{M}\\u{200D}\\u{FE00}-\\u{FE0F}\\u{1F3FB}-\\u{1F3FF}\\u{E0020}-\\u{E007F}]$").expect("mark"));
static TOKEN_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)token").expect("token"));
static DUPLICATE: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)duplicate").expect("duplicate"));
static GRANT_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new("[ ,]+").expect("split"));
static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9]+$").expect("digits"));

fn weight_of(point: u32) -> usize {
    if point <= 4351 || (8192..=8205).contains(&point) || (8208..=8223).contains(&point) || (8242..=8247).contains(&point) { 1 } else { 2 }
}

fn clusters(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut joined = false;
    let mut regional_open = false;
    for ch in text.chars() {
        let regional = ('\u{1F1E6}'..='\u{1F1FF}').contains(&ch);
        let extends = MARK.is_match(ch.encode_utf8(&mut [0; 4]));
        let pairs_regional = regional && regional_open;
        match out.last_mut() {
            Some(last) if extends || joined || pairs_regional => last.push(ch),
            _ => out.push(ch.to_string()),
        }
        regional_open = regional && !pairs_regional;
        joined = ch == '\u{200D}';
    }
    out
}

pub fn weighted_length(text: &str) -> usize {
    let mut total = 0;
    let plain = LINK.replace_all(text, |_: &regex::Captures| {
        total += URL_WEIGHT;
        String::new()
    });
    for segment in clusters(&plain) {
        if PICTOGRAPHIC.is_match(&segment) {
            total += 2;
        } else {
            total += segment.chars().map(|c| weight_of(c as u32)).sum::<usize>();
        }
    }
    total
}

fn without_links(text: &str) -> String {
    js_trim(&SPACES.replace_all(&LINK.replace_all(text, ""), " "))
}

fn text_of(payload: &Value) -> String {
    let text = payload["text"].as_str().unwrap_or("");
    match payload["link"].as_str() {
        Some(link) if !text.contains(link) => format!("{text}{}{link}", if text.is_empty() { "" } else { " " }),
        _ => text.to_owned(),
    }
}

struct Core {
    http: Caller,
    basic: String,
    client_id: String,
    now: super::live::Now,
}

impl Core {
    fn failure(&self, answer: &Answer, what: &str) -> Trouble {
        let body = answer.json();
        let body = obj(&body);
        let first = obj(body.get("errors").and_then(Value::as_array).and_then(|e| e.first()).unwrap_or(&Value::Null));
        let said = ["detail"]
            .iter()
            .find_map(|k| body.get(*k).and_then(|v| str(v)))
            .or_else(|| first.get("message").and_then(|v| str(v)))
            .or_else(|| body.get("error_description").and_then(|v| str(v)))
            .or_else(|| body.get("title").and_then(|v| str(v)))
            .map_or_else(|| format!("answered {}", answer.status), str::to_owned);
        let code = body
            .get("error")
            .and_then(|v| str(v))
            .or_else(|| body.get("type").and_then(|v| str(v)))
            .map(str::to_owned)
            .unwrap_or_else(|| first.get("code").and_then(num).map_or_else(|| answer.status.to_string(), js_number));
        let reset = answer.headers.get("x-rate-limit-reset").and_then(|r| num(&json!(r)));
        let later = retry_after(answer).or_else(|| reset.map(|r| ((r - (self.now)() as f64 / 1000.0).ceil() as i64).max(1)));
        let made = |kind: TroubleKind, message: String, retry: Option<i64>| Trouble::new(kind, message).with_code(Some(code.clone())).with_retry_after(retry);
        if answer.status == 401 || code == "invalid_grant" || (code == "invalid_request" && TOKEN_WORD.is_match(&said)) {
            return made(TroubleKind::Revoked, format!("{LABEL} no longer accepts this account's sign-in ({said}). Connect it again."), later);
        }
        if answer.status == 429 {
            return made(TroubleKind::Throttled, format!("{LABEL}'s rate limit was reached; it goes again later."), Some(later.unwrap_or(900)));
        }
        if DUPLICATE.is_match(&said) {
            return made(TroubleKind::Refused, format!("{LABEL} refused the post as a duplicate of a recent one."), later);
        }
        if answer.status >= 500 {
            return made(TroubleKind::Unavailable, format!("{LABEL} failed on its side: {said}"), later);
        }
        made(kind_of_status(answer.status), format!("{LABEL} refused {what}: {said}"), later)
    }

    async fn call(&self, c: Call, what: &str) -> Result<Map<String, Value>, CallError> {
        let answer = (self.http)(c).await?;
        if (200..300).contains(&answer.status) {
            return Ok(obj(&answer.json()).clone());
        }
        Err(CallError::Trouble(self.failure(&answer, what)))
    }

    async fn api(&self, method: Method, path: &str, token: &str, what: &str, more: impl FnOnce(&mut Call)) -> Result<Map<String, Value>, CallError> {
        let mut c = Call::new(method, format!("{API}{path}"));
        more(&mut c);
        let mut headers = vec![("authorization".to_owned(), format!("Bearer {token}"))];
        headers.append(&mut c.headers);
        c.headers = headers;
        self.call(c, what).await
    }

    fn tokens_from(&self, body: &Map<String, Value>, previous: Option<String>) -> Result<Tokens, CallError> {
        let access = body.get("access_token").and_then(|v| str(v));
        let seconds = body.get("expires_in").and_then(num);
        let (Some(access), Some(seconds)) = (access, seconds) else {
            return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} handed back an incomplete sign-in.")));
        };
        let mut extra = Map::new();
        extra.insert("scope".into(), json!(body.get("scope").and_then(|v| str(v)).unwrap_or("")));
        Ok(Tokens {
            access: access.to_owned(),
            refresh: body.get("refresh_token").and_then(|v| str(v)).map(str::to_owned).or(previous),
            expires_at: Some((self.now)() + (seconds * 1000.0) as i64),
            refresh_expires_at: None,
            extra: Some(extra),
        })
    }

    async fn token(&self, form: &[(&str, String)], what: &str) -> Result<Map<String, Value>, CallError> {
        let mut c = Call::new(Method::Post, format!("{API}/oauth2/token"));
        c.headers = vec![("authorization".into(), self.basic.clone())];
        let mut all = pairs(form);
        all.push(("client_id".into(), self.client_id.clone()));
        c.form = Some(all);
        c.timeout_ms = Some(20_000);
        self.call(c, what).await
    }
}

struct Policy {
    core: Arc<Core>,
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

    fn due(&self, tokens: &Tokens, at: i64) -> bool {
        tokens.expires_at.is_some_and(|e| e - at < 10 * 60_000)
    }

    async fn refresh(&self, tokens: &Tokens) -> Result<Tokens, CallError> {
        let Some(refresh) = tokens.refresh.clone() else {
            return Err(trouble(TroubleKind::Revoked, format!("{LABEL}'s sign-in can no longer be renewed. Connect the account again.")));
        };
        let got = self.core.token(&[("grant_type", "refresh_token".into()), ("refresh_token", refresh.clone())], "renewing the sign-in").await?;
        self.core.tokens_from(&got, Some(refresh))
    }
}

pub struct X {
    app: AppCredentials,
    deps: AdapterDeps,
    core: Arc<Core>,
    policy: Arc<dyn RefreshPolicy>,
    reader: MediaReader,
    last_read: Mutex<HashMap<String, i64>>,
}

fn media_limit(kind: &str, gif: bool) -> (usize, &'static str) {
    if kind == "video" {
        (MAX_VIDEO_BYTES, "videos up to 512 MB")
    } else if gif {
        (MAX_GIF_BYTES, "GIFs up to 15 MB")
    } else {
        (MAX_IMAGE_BYTES, "images up to 5 MB")
    }
}

fn data_of(body: &Map<String, Value>) -> Map<String, Value> {
    obj(body.get("data").unwrap_or(&Value::Null)).clone()
}

impl X {
    fn now(&self) -> i64 {
        (self.deps.now)()
    }

    async fn tokens_of(&self, reference: &str) -> Result<Tokens, CallError> {
        match self.deps.keeper.tokens(reference, self.policy.clone(), true).await? {
            Opened::Ready { tokens, .. } => Ok(tokens),
            Opened::Refreshing => Err(trouble(TroubleKind::Unavailable, "The sign-in is being renewed.")),
        }
    }

    async fn upload(&self, access: &str, m: &Value, name: &str) -> Result<String, CallError> {
        let kind = m["kind"].as_str().unwrap_or("");
        let url = m["url"].as_str().unwrap_or("");
        let gif = kind == "image" && extension(name, url).as_deref() == Some("gif");
        let file = self.reader.measure(url, Some("A media file's address")).await?;
        let (limit, said) = media_limit(kind, gif);
        if file.total > limit {
            return Err(trouble(TroubleKind::Refused, format!("{LABEL} takes {said}.")));
        }
        let given = js_trim(file.content_type.split(';').next().unwrap_or(""));
        let media_type = if given.is_empty() { if kind == "video" { "video/mp4".to_owned() } else { "image/jpeg".to_owned() } } else { given };
        let category = if kind == "video" {
            "tweet_video"
        } else if gif {
            "tweet_gif"
        } else {
            "tweet_image"
        };
        let started = data_of(
            &self
                .core
                .api(Method::Post, "/media/upload/initialize", access, "starting a media file's upload", |c| {
                    c.json = Some(json!({ "media_type": media_type, "total_bytes": file.total, "media_category": category }));
                    c.timeout_ms = Some(30_000);
                })
                .await?,
        );
        let Some(id) = started.get("id").and_then(|v| str(v)).map(str::to_owned) else {
            return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} gave no media to upload into.")));
        };
        let mut at = 0;
        let mut index = 0;
        while at < file.total {
            let part = self.reader.part(&file, at, file.total.min(at + SEGMENT)).await?;
            let (content_type, bytes) = multipart(&[("segment_index", index.to_string())], Some(("media", "media", &part)));
            self.core
                .api(Method::Post, &format!("/media/upload/{id}/append"), access, "uploading a media file", |c| {
                    c.bytes = Some(bytes);
                    c.headers = vec![("content-type".into(), content_type)];
                    c.timeout_ms = Some(300_000);
                })
                .await?;
            at += SEGMENT;
            index += 1;
        }
        let finalized = self.core.api(Method::Post, &format!("/media/upload/{id}/finalize"), access, "finishing a media file's upload", |c| c.timeout_ms = Some(60_000)).await?;
        let mut info = obj(data_of(&finalized).get("processing_info").unwrap_or(&Value::Null)).clone();
        loop {
            let state = info.get("state").and_then(|v| str(v));
            match state {
                None | Some("succeeded") => return Ok(id),
                Some("failed") => {
                    let message = obj(info.get("error").unwrap_or(&Value::Null)).get("message").and_then(|v| str(v)).map(str::to_owned);
                    return Err(trouble(TroubleKind::Refused, format!("{LABEL} could not process a media file{}", message.map_or_else(|| ".".to_owned(), |m| format!(": {m}")))));
                }
                Some(_) => {}
            }
            let wait = info.get("check_after_secs").and_then(num).unwrap_or(5.0).max(1.0).min(60.0);
            pause((wait * 1000.0) as u64, None).await.map_err(CallError::Other)?;
            let query = pairs(&[("command", "STATUS".into()), ("media_id", id.clone())]);
            let got = self.core.api(Method::Get, &format!("/media/upload?{}", search_string(&query)), access, "checking a media file", |_| {}).await?;
            info = obj(data_of(&got).get("processing_info").unwrap_or(&Value::Null)).clone();
        }
    }

    async fn recent_page(&self, access: &str, reference: &str, count: usize, next: Option<String>) -> Result<PostsPage, CallError> {
        let mut query = pairs(&[("max_results", count.to_string()), ("tweet.fields", "created_at,public_metrics".into()), ("exclude", "retweets,replies".into())]);
        if let Some(next) = next {
            query.push(("pagination_token".into(), next));
        }
        let got = self.core.api(Method::Get, &format!("/users/{reference}/tweets?{}", search_string(&query)), access, "reading the account's posts", |_| {}).await?;
        let items = got.get("data").and_then(Value::as_array).map(|d| d.iter().map(|x| obj(x).clone()).collect()).unwrap_or_default();
        Ok(PostsPage { items, next: obj(got.get("meta").unwrap_or(&Value::Null)).get("next_token").and_then(|v| str(v)).map(str::to_owned) })
    }

    fn check(&self, version: &Value) -> Value {
        let mut problems = Vec::new();
        let version_text = version["text"].as_str().unwrap_or("");
        let text = match version["link"].as_str() {
            Some(link) if !version_text.contains(link) => format!("{version_text} {link}"),
            _ => version_text.to_owned(),
        };
        let weight = weighted_length(&text);
        if weight > MAX_WEIGHT {
            problems.push(json!({ "field": "text", "message": format!("{LABEL} takes 280 by its count (links count 23, emoji and most non-Latin characters 2); this version counts {weight}.") }));
        }
        let media = version["media"].as_array().cloned().unwrap_or_default();
        let gif_of = |m: &Value| m["kind"].as_str() == Some("image") && extension(m["name"].as_str().unwrap_or(""), m["url"].as_str().unwrap_or("")).as_deref() == Some("gif");
        let videos = media.iter().filter(|m| m["kind"].as_str() == Some("video")).count();
        let gifs = media.iter().filter(|m| gif_of(m)).count();
        if (videos > 0 || gifs > 0) && media.len() > 1 {
            problems.push(problem(format!("{LABEL} takes up to 4 images, or one GIF or video, in a post.")));
        }
        if let Some(comment) = version["firstComment"].as_str()
            && !js_trim(comment).is_empty()
            && weighted_length(comment) > MAX_WEIGHT
        {
            problems.push(json!({ "field": "firstComment", "message": format!("{LABEL} takes a reply of 280 by its count; this one counts {}.", weighted_length(comment)) }));
        }
        for m in &media {
            let name = m["name"].as_str().unwrap_or("");
            let what = if name.is_empty() { "A file" } else { name };
            let (limit, said) = media_limit(m["kind"].as_str().unwrap_or(""), gif_of(m));
            if m["bytes"].as_f64().is_some_and(|b| b > limit as f64) {
                problems.push(problem(format!("{LABEL} takes {said}; {what} is larger.")));
            }
        }
        Value::Array(problems)
    }

    async fn connect(&self, code: &str, context: &Value) -> Result<Value, CallError> {
        let state = context["state"].as_str().unwrap_or("");
        let form = [("grant_type", "authorization_code".to_owned()), ("code", code.to_owned()), ("redirect_uri", self.deps.sign_in.redirect_uri(NAME)), ("code_verifier", self.deps.sign_in.verifier(state))];
        let tokens = self.core.tokens_from(&self.core.token(&form, "the sign-in").await?, None)?;
        let granted: Vec<String> = GRANT_SPLIT.split(tokens.extra("scope").unwrap_or("")).filter(|s| !s.is_empty()).map(str::to_owned).collect();
        let me = data_of(&self.core.api(Method::Get, "/users/me?user.fields=username,name", &tokens.access, "reading who signed in", |_| {}).await?);
        let (Some(reference), Some(username)) = (me.get("id").and_then(|v| str(v)), me.get("username").and_then(|v| str(v))) else {
            return Ok(json!({ "ok": false, "reason": format!("{LABEL} did not say which account signed in.") }));
        };
        let mut rights = vec!["read"];
        if granted.is_empty() || granted.iter().any(|g| g == "tweet.write") {
            rights.push("publish");
        }
        let accounts = json!([{ "ref": reference, "name": format!("@{username}") }]);
        if !rights.contains(&"publish") {
            return Ok(json!({ "ok": true, "accounts": accounts, "token": "none", "rights": rights }));
        }
        let token = self
            .deps
            .keeper
            .keep(&grant_place(context), KeepInput { network: NAME.into(), subject: reference.to_owned(), refs: vec![reference.to_owned()], tokens, app: fingerprint(&self.app.client_id) })
            .await?;
        Ok(json!({ "ok": true, "accounts": accounts, "token": token, "rights": rights }))
    }

    async fn posts(&self, token: &str, reference: &str, since: Option<&str>) -> Value {
        let last = super::http::lock_read(&self.last_read).get(reference).copied();
        if last.is_some_and(|last| self.now() - last < READ_EVERY_MS) {
            return json!({ "ok": false, "reason": format!("{LABEL}'s posts are read every six hours, as X charges for each read.") });
        }
        let read: Result<Value, CallError> = async {
            let access = self.tokens_of(token).await?.access;
            let listed = paged_posts(
                |next| self.recent_page(&access, reference, 20, next),
                20,
                |t| t.get("id").and_then(|v| str(v)).map(str::to_owned),
                |t| madops_base::js::date_parse(t.get("created_at").and_then(|v| str(v)).unwrap_or("")),
                since,
                2,
            )
            .await?;
            let mut out = Vec::new();
            for t in &listed.items {
                let Some(id) = t.get("id").and_then(|v| str(v)) else { continue };
                let metrics = obj(t.get("public_metrics").unwrap_or(&Value::Null));
                let mut figures: Vec<(&str, f64)> = Vec::new();
                for (to, from) in [("impressions", "impression_count"), ("likes", "like_count"), ("comments", "reply_count")] {
                    if let Some(v) = metrics.get(from).and_then(num) {
                        figures.push((to, v));
                    }
                }
                if metrics.contains_key("retweet_count") || metrics.contains_key("quote_count") {
                    figures.push(("shares", metrics.get("retweet_count").and_then(num).unwrap_or(0.0) + metrics.get("quote_count").and_then(num).unwrap_or(0.0)));
                }
                out.push(json!({
                    "id": id,
                    "text": t.get("text").and_then(|v| str(v)).unwrap_or(""),
                    "url": format!("https://x.com/i/status/{id}"),
                    "publishedAt": t.get("created_at").and_then(|v| str(v)).map_or_else(|| iso_ms(self.now()), str::to_owned),
                    "figures": figures_value(&figures),
                }));
            }
            super::http::lock_read(&self.last_read).insert(reference.to_owned(), self.now());
            let mut answer = Map::new();
            answer.insert("ok".into(), json!(true));
            answer.insert("posts".into(), json!(out));
            Ok(with_read_to(answer, &out, listed.more))
        }
        .await;
        read.unwrap_or_else(|error| refusal_of(&error, LABEL))
    }

    async fn revoke(&self, reference: &str) -> Result<(), CallError> {
        let core = self.core.clone();
        self.deps
            .keeper
            .release(reference, |tokens: Tokens| async move {
                let mut c = Call::new(Method::Post, format!("{API}/oauth2/revoke"));
                c.headers = vec![("authorization".into(), core.basic.clone())];
                c.form = Some(match &tokens.refresh {
                    None => pairs(&[("token", tokens.access.clone()), ("token_type_hint", "access_token".into()), ("client_id", core.client_id.clone())]),
                    Some(refresh) => pairs(&[("token", refresh.clone()), ("token_type_hint", "refresh_token".into()), ("client_id", core.client_id.clone())]),
                });
                c.timeout_ms = Some(15_000);
                let answer = (core.http)(c).await?;
                if answer.status >= 400 && core.failure(&answer, "giving back the sign-in").kind != TroubleKind::Revoked {
                    return Err(CallError::Trouble(core.failure(&answer, "giving back the sign-in")));
                }
                Ok(())
            })
            .await
    }
}

fn facts() -> Value {
    json!({
        "name": NAME,
        "label": LABEL,
        "kind": "profile",
        "signInUrl": "https://x.com/i/oauth2/authorize",
        "rules": { "maxText": 25_000, "maxImages": 4, "maxVideos": 1, "maxVideoSeconds": 140, "maxBytes": null, "needsMedia": false, "firstComment": true },
        "closedToOutsideAgents": false,
        "outsideAgentsDraftOnly": false,
        "figures": ["impressions", "likes", "comments", "shares"],
        "competitors": false,
        "methods": ["signIn.authorize", "signIn.checkState", "check", "connect", "remove", "posts", "postUrl", "revoke"],
    })
}

#[async_trait]
impl Provider for X {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        Ok(match method {
            "signIn.authorize" => {
                let place = sign_in_place(&arg(&args, 0))?;
                let state = self.deps.sign_in.state(&place, NAME, args.get(1).and_then(Value::as_str), None);
                let query = pairs(&[
                    ("response_type", "code".into()),
                    ("client_id", self.app.client_id.clone()),
                    ("redirect_uri", self.deps.sign_in.redirect_uri(NAME)),
                    ("scope", SCOPES.join(" ")),
                    ("code_challenge", self.deps.sign_in.challenge(&state)),
                    ("code_challenge_method", "S256".into()),
                ]);
                let mut query = query;
                query.insert(4, ("state".into(), state));
                json!(format!("https://x.com/i/oauth2/authorize?{}", search_string(&query)))
            }
            "signIn.checkState" => check_state(self.deps.sign_in.as_ref(), &args, NAME),
            "check" => self.check(&arg(&args, 0)),
            "connect" => {
                let context = arg(&args, 1);
                if !madops_base::js::truthy(&context) || context.get("state") == Some(&Value::Null) {
                    return Ok(json!({ "ok": false, "reason": format!("Connect {LABEL} through its sign-in link.") }));
                }
                self.connect(&arg_str(&args, 0), &context).await.unwrap_or_else(|error| refusal_of(&error, LABEL))
            }
            "remove" => {
                let removed: Result<(), CallError> = async {
                    let access = self.tokens_of(&arg_str(&args, 0)).await?.access;
                    self.core.api(Method::Delete, &format!("/tweets/{}", arg_str(&args, 2)), &access, "deleting the post", |_| {}).await?;
                    Ok(())
                }
                .await;
                match removed {
                    Ok(()) => json!({ "ok": true }),
                    Err(error) if kind_of(&error) == Some(TroubleKind::Gone) => json!({ "ok": true }),
                    Err(error) => refusal_of(&error, LABEL),
                }
            }
            "posts" => self.posts(&arg_str(&args, 0), &arg_str(&args, 1), arg_opt(&args, 2).as_deref()).await,
            "postUrl" => {
                let id = arg_str(&args, 1);
                json!(if DIGITS.is_match(&id) { format!("https://x.com/i/status/{id}") } else { "https://x.com/".to_owned() })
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
impl LiveNetwork for X {
    fn facts(&self) -> Value {
        facts()
    }

    fn policy(&self) -> Arc<dyn RefreshPolicy> {
        self.policy.clone()
    }

    fn stage_seconds(&self, payload: &Value) -> f64 {
        let media = payload["media"].as_array().cloned().unwrap_or_default();
        if media.iter().any(|m| m["kind"].as_str() == Some("video")) { 45.0 } else { (4.0 * media.len() as f64).max(5.0) }
    }

    async fn stage(&self, access: &Access, _reference: &str, payload: &Value) -> Result<Value, CallError> {
        let mut media_ids = Vec::new();
        for (i, m) in payload["media"].as_array().cloned().unwrap_or_default().iter().enumerate() {
            let current = access.renew().await?.access;
            let name = payload["details"][i]["name"].as_str().unwrap_or("").to_owned();
            media_ids.push(self.upload(&current, m, &name).await?);
        }
        Ok(json!({ "mediaIds": media_ids }))
    }

    async fn commit(&self, access: &Access, _reference: &str, staged: &Value, payload: &Value, context: &CommitContext) -> Result<Committed, CallError> {
        let ids = staged["mediaIds"].as_array().cloned().unwrap_or_default();
        let mut body = Map::new();
        body.insert("text".into(), json!(text_of(payload)));
        if !ids.is_empty() {
            body.insert("media".into(), json!({ "media_ids": ids }));
        }
        context.remember(Map::new()).await?;
        if !context.may_write() {
            return Ok(not_written());
        }
        match self
            .core
            .api(Method::Post, "/tweets", &access.tokens.access, "publishing the post", |c| {
                c.json = Some(Value::Object(body));
                c.timeout_ms = Some(10_000);
            })
            .await
        {
            Ok(made) => Ok(sent(data_of(&made).get("id").and_then(|v| str(v)).map(str::to_owned))),
            Err(error) => Ok(Committed::of(after_write(&error))),
        }
    }

    fn comments(&self) -> bool {
        true
    }

    async fn comment(&self, access: &Access, _reference: &str, post_id: &str, text: &str) -> Result<String, CallError> {
        let made = self
            .core
            .api(Method::Post, "/tweets", &access.tokens.access, "the first comment", |c| {
                c.json = Some(json!({ "text": text, "reply": { "in_reply_to_tweet_id": post_id } }));
                c.timeout_ms = Some(15_000);
            })
            .await?;
        data_of(&made).get("id").and_then(|v| str(v)).map(str::to_owned).ok_or_else(|| CallError::Unreached(Unreached::new(format!("{LABEL} named no reply for it."), false)))
    }

    async fn find(&self, access: &Access, reference: &str, _state: &Map<String, Value>, payload: Option<&Value>, since: i64) -> Result<Found, CallError> {
        let found: Result<Found, CallError> = async {
            let text = payload.map(|p| without_links(&text_of(p)));
            for t in self.recent_page(&access.tokens.access, reference, 10, None).await?.items {
                let id = t.get("id").and_then(|v| str(v));
                let at = madops_base::js::date_parse(t.get("created_at").and_then(|v| str(v)).unwrap_or(""));
                let Some(id) = id else { continue };
                if !at.is_some_and(|at| at >= since - 60_000) {
                    continue;
                }
                if text.as_ref().is_none_or(|text| without_links(t.get("text").and_then(|v| str(v)).unwrap_or("")) == *text) {
                    return Ok(lookup_id(id.to_owned()));
                }
            }
            Ok(lookup_found(false))
        }
        .await;
        quiet_find(found)
    }
}

pub fn x(app: AppCredentials, deps: AdapterDeps) -> Arc<X> {
    let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", encode_uri_component(&app.client_id), encode_uri_component(&app.client_secret))));
    let core = Arc::new(Core { http: super::http::caller_for(deps.network.clone(), &["api.x.com"]), basic, client_id: app.client_id.clone(), now: deps.now.clone() });
    let policy: Arc<dyn RefreshPolicy> = Arc::new(Policy { core: core.clone(), app: fingerprint(&app.client_id) });
    let reader = media_reader(deps.network.clone(), None);
    Arc::new(X { app, deps, core, policy, reader, last_read: Mutex::new(HashMap::new()) })
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use base64::Engine;
use madops_base::json::{iso_ms, js_number};
use regex::Regex;
use serde_json::{Map, Value, json};

use super::grants::{KeepInput, Opened, RefreshPolicy, Tokens, fingerprint};
use super::http::{Answer, Call, CallError, Caller, Method, Trouble, TroubleKind, cut, kind_of, kind_of_status, num, obj, pairs, pause, refusal_of, retry_after, search_string, str, thrown_of, trouble};
use super::live::{
    Access, AdapterDeps, AppCredentials, CommitContext, Committed, Found, LiveNetwork, POST_PAGES, PostsPage, after_write, arg, arg_opt, arg_str, check_state, figures_value, grant_place, lookup_found, lookup_id, not_written,
    paged_posts, problem, quiet_find, sent, sign_in_place, with_read_to,
};
use super::media::{MediaReader, media_reader};
use super::threads::extension;
use crate::objects::js_trim;
use crate::providers::{Provider, Thrown};

const NAME: &str = "pinterest";
const LABEL: &str = "Pinterest";
const API: &str = "https://api.pinterest.com/v5";
const SCOPES: [&str; 4] = ["boards:read", "pins:read", "pins:write", "user_accounts:read"];
const DAY_MS: i64 = 86_400_000;
const MAX_IMAGE_BYTES: f64 = 20.0 * 1024.0 * 1024.0;
const MAX_VIDEO_BYTES: usize = 512 * 1024 * 1024;
const IMAGE_TYPES: [&str; 8] = ["jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff"];

static LINE_BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new("\\r\\n|\\r|\\n").expect("break"));
static CR_LF: LazyLock<Regex> = LazyLock::new(|| Regex::new("[\\r\\n]").expect("crlf"));
static UPLOAD_HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new("^pinterest-media-upload(?:-[a-z0-9-]+)?\\.s3(?:[.-][a-z0-9-]+)*\\.amazonaws\\.com$").expect("host"));
static ZONED: LazyLock<Regex> = LazyLock::new(|| Regex::new("[+-][0-9][0-9]:?[0-9][0-9]$").expect("zone"));
static GRANT_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new("[ ,]+").expect("split"));
static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9]+$").expect("digits"));

struct SignedForm {
    boundary: String,
    head: Vec<u8>,
    tail: Vec<u8>,
}

fn signed_form(fields: &Map<String, Value>, content_type: &str) -> SignedForm {
    let boundary = format!("madops-{}", uuid::Uuid::new_v4());
    let name = |value: &str| LINE_BREAK.replace_all(value, "%0D%0A").replace('"', "%22");
    let value = |text: &str| LINE_BREAK.replace_all(text, "\r\n").into_owned();
    let mut head = String::new();
    for (key, field) in fields {
        if let Value::String(field) = field {
            head.push_str(&format!("--{boundary}\r\ncontent-disposition: form-data; name=\"{}\"\r\n\r\n{}\r\n", name(key), value(field)));
        }
    }
    head.push_str(&format!("--{boundary}\r\ncontent-disposition: form-data; name=\"file\"; filename=\"video\"\r\ncontent-type: {}\r\n\r\n", CR_LF.replace_all(content_type, "")));
    let tail = format!("\r\n--{boundary}--\r\n").into_bytes();
    SignedForm { boundary, head: head.into_bytes(), tail }
}

fn upload_host(url: &str) -> Result<String, CallError> {
    let Some(parsed) = madops_base::front::start::whatwg_url(url) else {
        return Err(plain_type_error(url));
    };
    if !UPLOAD_HOST.is_match(&parsed.hostname) {
        return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} gave an upload address we do not send to.")));
    }
    Ok(parsed.hostname)
}

fn plain_type_error(url: &str) -> CallError {
    super::http::plain(format!("Invalid URL: {url}"))
}

fn pin_time(at: Option<&str>) -> Option<i64> {
    let at = at?;
    if at.ends_with('Z') || ZONED.is_match(at) { madops_base::js::date_parse(at) } else { madops_base::js::date_parse(&format!("{at}Z")) }
}

fn day(at: i64) -> String {
    iso_ms(at).chars().take(10).collect()
}

fn items(body: &Map<String, Value>) -> Vec<Map<String, Value>> {
    body.get("items").and_then(Value::as_array).map(|d| d.iter().map(|x| obj(x).clone()).collect()).unwrap_or_default()
}

struct Core {
    http: Caller,
    basic: String,
    now: super::live::Now,
}

impl Core {
    fn failure(&self, answer: &Answer, what: &str, refreshing: bool) -> Trouble {
        let body = answer.json();
        let body = obj(&body);
        let said = body.get("message").and_then(|v| str(v)).or_else(|| body.get("error_description").and_then(|v| str(v))).map_or_else(|| format!("answered {}", answer.status), str::to_owned);
        let code = body.get("code").and_then(num).map_or_else(|| answer.status.to_string(), js_number);
        let later = retry_after(answer);
        let made = |kind: TroubleKind, message: String, code: String, retry: Option<i64>| Trouble::new(kind, message).with_code(Some(code)).with_retry_after(retry);
        if refreshing && answer.status == 401 {
            return made(TroubleKind::Unavailable, format!("{LABEL} refused this server's app renewing a sign-in ({said}); fix its client id and secret."), "invalid_client".into(), later);
        }
        if answer.status == 401 || (refreshing && answer.status == 400) {
            return made(TroubleKind::Revoked, format!("{LABEL} no longer accepts this sign-in ({said}). Connect it again."), code, later);
        }
        if answer.status == 429 {
            return made(TroubleKind::Throttled, format!("{LABEL}'s rate limit was reached; it goes again later."), code, Some(later.unwrap_or(600)));
        }
        if answer.status >= 500 {
            return made(TroubleKind::Unavailable, format!("{LABEL} failed on its side: {said}"), code, later);
        }
        if answer.status == 404 {
            return made(TroubleKind::Gone, format!("{LABEL} has no such Pin or board any more."), code, later);
        }
        made(kind_of_status(answer.status), format!("{LABEL} refused {what}: {said}"), code, later)
    }

    async fn call(&self, c: Call, what: &str, refreshing: bool) -> Result<Map<String, Value>, CallError> {
        let answer = (self.http)(c).await?;
        if (200..300).contains(&answer.status) {
            return Ok(obj(&answer.json()).clone());
        }
        Err(CallError::Trouble(self.failure(&answer, what, refreshing)))
    }

    async fn api(&self, method: Method, path: &str, token: &str, what: &str, more: impl FnOnce(&mut Call)) -> Result<Map<String, Value>, CallError> {
        let mut c = Call::new(method, format!("{API}{path}"));
        more(&mut c);
        let mut headers = vec![("authorization".to_owned(), format!("Bearer {token}"))];
        headers.append(&mut c.headers);
        c.headers = headers;
        self.call(c, what, false).await
    }

    fn tokens_from(&self, body: &Map<String, Value>, previous: Option<String>) -> Result<Tokens, CallError> {
        let access = body.get("access_token").and_then(|v| str(v));
        let seconds = body.get("expires_in").and_then(num);
        let (Some(access), Some(seconds)) = (access, seconds) else {
            return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} handed back an incomplete sign-in.")));
        };
        let now = (self.now)();
        let mut extra = Map::new();
        extra.insert("scope".into(), json!(body.get("scope").and_then(|v| str(v)).unwrap_or("")));
        Ok(Tokens {
            access: access.to_owned(),
            refresh: body.get("refresh_token").and_then(|v| str(v)).map(str::to_owned).or(previous),
            expires_at: Some(now + (seconds * 1000.0) as i64),
            refresh_expires_at: body.get("refresh_token_expires_in").and_then(num).map(|s| now + (s * 1000.0) as i64),
            extra: Some(extra),
        })
    }

    async fn token_call(&self, form: &[(&str, String)], what: &str, refreshing: bool) -> Result<Map<String, Value>, CallError> {
        let mut c = Call::new(Method::Post, format!("{API}/oauth/token"));
        c.headers = vec![("authorization".into(), self.basic.clone())];
        c.form = Some(pairs(form));
        c.timeout_ms = Some(20_000);
        self.call(c, what, refreshing).await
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
        tokens.expires_at.is_some_and(|e| e - at < 2 * DAY_MS)
    }

    async fn refresh(&self, tokens: &Tokens) -> Result<Tokens, CallError> {
        let Some(refresh) = tokens.refresh.clone() else {
            return Err(trouble(TroubleKind::Revoked, format!("{LABEL}'s sign-in can no longer be renewed. Connect it again.")));
        };
        if tokens.refresh_expires_at.is_some_and(|at| at <= (self.core.now)()) {
            return Err(trouble(TroubleKind::Revoked, format!("{LABEL}'s sign-in has ended. Connect it again.")));
        }
        let got = self.core.token_call(&[("grant_type", "refresh_token".into()), ("refresh_token", refresh.clone()), ("continuous_refresh", "true".into())], "renewing the sign-in", true).await?;
        self.core.tokens_from(&got, Some(refresh))
    }
}

pub struct Pinterest {
    app: AppCredentials,
    deps: AdapterDeps,
    core: Arc<Core>,
    policy: Arc<dyn RefreshPolicy>,
    reader: MediaReader,
}

impl Pinterest {
    fn now(&self) -> i64 {
        (self.deps.now)()
    }

    async fn tokens_of(&self, reference: &str) -> Result<Tokens, CallError> {
        match self.deps.keeper.tokens(reference, self.policy.clone(), true).await? {
            Opened::Ready { tokens, .. } => Ok(tokens),
            Opened::Refreshing => Err(trouble(TroubleKind::Unavailable, "The sign-in is being renewed.")),
        }
    }

    async fn boards_of(&self, access: &str) -> Result<Vec<(String, String)>, CallError> {
        let mut boards = Vec::new();
        let mut bookmark: Option<String> = None;
        for _ in 0..20 {
            let mut query = pairs(&[("page_size", "100".into())]);
            if let Some(b) = &bookmark {
                query.push(("bookmark".into(), b.clone()));
            }
            let got = self.core.api(Method::Get, &format!("/boards?{}", search_string(&query)), access, "reading the boards", |_| {}).await?;
            for b in items(&got) {
                if let Some(id) = b.get("id").and_then(|v| str(v)) {
                    boards.push((id.to_owned(), b.get("name").and_then(|v| str(v)).unwrap_or(id).to_owned()));
                }
            }
            bookmark = got.get("bookmark").and_then(|v| str(v)).map(str::to_owned);
            if bookmark.is_none() {
                break;
            }
        }
        Ok(boards)
    }

    async fn pins_page(&self, access: &str, board: &str, count: usize, bookmark: Option<String>) -> Result<PostsPage, CallError> {
        let mut query = pairs(&[("page_size", count.to_string())]);
        if let Some(b) = bookmark {
            query.push(("bookmark".into(), b));
        }
        let got = self.core.api(Method::Get, &format!("/boards/{board}/pins?{}", search_string(&query)), access, "reading the board's Pins", |_| {}).await?;
        let next = got.get("bookmark").and_then(|v| str(v)).filter(|n| !n.is_empty()).map(str::to_owned);
        Ok(PostsPage { items: items(&got), next })
    }

    async fn upload_video(&self, access: &str, url: &str) -> Result<String, CallError> {
        let registered = self.core.api(Method::Post, "/media", access, "starting the video's upload", |c| c.json = Some(json!({ "media_type": "video" }))).await?;
        let media = registered.get("media_id").and_then(|v| str(v)).map(str::to_owned);
        let target = registered.get("upload_url").and_then(|v| str(v)).map(str::to_owned);
        let (Some(media), Some(target)) = (media, target) else {
            return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} gave no upload for the video.")));
        };
        let file = self.reader.measure(url, Some("The video's address")).await?;
        if file.total > MAX_VIDEO_BYTES {
            return Err(trouble(TroubleKind::Refused, format!("{LABEL} takes videos up to {} MB here.", MAX_VIDEO_BYTES / 1024 / 1024)));
        }
        let form = signed_form(obj(registered.get("upload_parameters").unwrap_or(&Value::Null)), &file.content_type);
        let mut body = vec![0u8; form.head.len() + file.total + form.tail.len()];
        body[..form.head.len()].copy_from_slice(&form.head);
        MediaReader::into(&self.reader, &file, &mut body, form.head.len()).await?;
        let tail_at = form.head.len() + file.total;
        body[tail_at..].copy_from_slice(&form.tail);
        let host = upload_host(&target)?;
        let mut c = Call::new(Method::Post, target);
        c.headers = vec![("content-type".into(), format!("multipart/form-data; boundary={}", form.boundary))];
        c.bytes = Some(body);
        c.timeout_ms = Some(600_000);
        let sent = super::http::caller_for(self.deps.network.clone(), &[host.as_str()])(c).await?;
        if !(200..300).contains(&sent.status) {
            return Err(trouble(if sent.status >= 500 { TroubleKind::Unavailable } else { TroubleKind::Refused }, format!("{LABEL}'s upload refused the video ({}).", sent.status)));
        }
        let mut wait = 5_000;
        loop {
            pause(wait, None).await.map_err(CallError::Other)?;
            let got = self.core.api(Method::Get, &format!("/media/{media}"), access, "checking the video", |_| {}).await?;
            match got.get("status").and_then(|v| str(v)) {
                Some("succeeded") => return Ok(media),
                Some("failed") => return Err(trouble(TroubleKind::Refused, format!("{LABEL} could not process the video."))),
                _ => {}
            }
            wait = 15_000;
        }
    }

    fn check(&self, version: &Value) -> Value {
        let mut problems = Vec::new();
        let media = version["media"].as_array().cloned().unwrap_or_default();
        let videos = media.iter().filter(|m| m["kind"].as_str() == Some("video")).count();
        if videos > 0 && media.len() > 1 {
            problems.push(problem(format!("{LABEL} takes images or one video in a Pin, not both.")));
        }
        if videos == 0 && media.len() > 5 {
            problems.push(problem(format!("{LABEL} takes at most 5 images in a carousel Pin.")));
        }
        for m in &media {
            if m["kind"].as_str() != Some("image") {
                continue;
            }
            let name = m["name"].as_str().unwrap_or("");
            let what = if name.is_empty() { "An image" } else { name };
            if extension(name, m["url"].as_str().unwrap_or("")).is_some_and(|e| !IMAGE_TYPES.contains(&e.as_str())) {
                problems.push(problem(format!("{LABEL} takes JPEG, PNG, WebP, GIF, BMP or TIFF images; {what} is not one.")));
            }
            if m["bytes"].as_f64().is_some_and(|b| b > MAX_IMAGE_BYTES) {
                problems.push(problem(format!("{LABEL} takes images up to 20 MB; {what} is larger.")));
            }
        }
        match version.get("options").and_then(|o| o.get("title")) {
            None | Some(Value::Null) => {}
            Some(Value::String(title)) if title.chars().count() <= 100 => {}
            Some(_) => problems.push(json!({ "field": "options", "key": "title", "message": format!("{LABEL}'s title is text of at most 100 characters.") })),
        }
        Value::Array(problems)
    }

    async fn connect(&self, code: &str, context: &Value) -> Result<Value, CallError> {
        let form = [("grant_type", "authorization_code".to_owned()), ("code", code.to_owned()), ("redirect_uri", self.deps.sign_in.redirect_uri(NAME)), ("continuous_refresh", "true".into())];
        let tokens = self.core.tokens_from(&self.core.token_call(&form, "the sign-in", false).await?, None)?;
        let granted: Vec<String> = GRANT_SPLIT.split(tokens.extra("scope").unwrap_or("")).filter(|s| !s.is_empty()).map(str::to_owned).collect();
        let user = self.core.api(Method::Get, "/user_account", &tokens.access, "reading who signed in", |_| {}).await?;
        let Some(username) = user.get("username").and_then(|v| str(v)).map(str::to_owned) else {
            return Ok(json!({ "ok": false, "reason": format!("{LABEL} did not say who signed in.") }));
        };
        let boards = self.boards_of(&tokens.access).await?;
        if boards.is_empty() {
            return Ok(json!({ "ok": false, "reason": format!("This {LABEL} account has no board to post to. Make a board on Pinterest, then connect again.") }));
        }
        let mut rights = vec!["read"];
        if granted.is_empty() || granted.iter().any(|g| g == "pins:write") {
            rights.push("publish");
        }
        let accounts: Vec<Value> = boards.iter().map(|(id, name)| json!({ "ref": id, "name": format!("{name} ({username})") })).collect();
        if !rights.contains(&"publish") {
            return Ok(json!({ "ok": true, "accounts": accounts, "token": "none", "rights": rights }));
        }
        let subject = user.get("id").and_then(|v| str(v)).map_or_else(|| username.clone(), str::to_owned);
        let token = self
            .deps
            .keeper
            .keep(&grant_place(context), KeepInput { network: NAME.into(), subject, refs: boards.iter().map(|(id, _)| id.clone()).collect(), tokens, app: fingerprint(&self.app.client_id) })
            .await?;
        Ok(json!({ "ok": true, "accounts": accounts, "token": token, "rights": rights }))
    }

    async fn posts(&self, token: &str, reference: &str, since: Option<&str>) -> Result<Value, CallError> {
        let access = self.tokens_of(token).await?.access;
        let listed = paged_posts(
            |bookmark| self.pins_page(&access, reference, 25, bookmark),
            25,
            |p| p.get("id").and_then(|v| str(v)).map(str::to_owned),
            |p| pin_time(p.get("created_at").and_then(|v| str(v))),
            since,
            POST_PAGES,
        )
        .await?;
        let mut out = Vec::new();
        for p in &listed.items {
            let Some(id) = p.get("id").and_then(|v| str(v)) else { continue };
            let published_at = p.get("created_at").and_then(|v| str(v)).map_or_else(|| iso_ms(self.now()), str::to_owned);
            let mut figures: Vec<(&str, f64)> = Vec::new();
            let created = pin_time(Some(&published_at));
            if created.is_some_and(|c| self.now() - c < 30 * DAY_MS) {
                let query = pairs(&[("start_date", day(self.now() - 29 * DAY_MS)), ("end_date", day(self.now())), ("metric_types", "IMPRESSION,PIN_CLICK,OUTBOUND_CLICK,SAVE".into())]);
                match self.core.api(Method::Get, &format!("/pins/{id}/analytics?{}", search_string(&query)), &access, "reading a Pin's figures", |_| {}).await {
                    Ok(got) => {
                        let all = obj(got.get("all").unwrap_or(&Value::Null));
                        let summary = obj(all.get("summary_metrics").unwrap_or(&Value::Null));
                        if let Some(impressions) = summary.get("IMPRESSION").and_then(num) {
                            figures.push(("impressions", impressions));
                        }
                        if summary.contains_key("PIN_CLICK") || summary.contains_key("OUTBOUND_CLICK") {
                            figures.push(("clicks", summary.get("PIN_CLICK").and_then(num).unwrap_or(0.0) + summary.get("OUTBOUND_CLICK").and_then(num).unwrap_or(0.0)));
                        }
                        if let Some(saves) = summary.get("SAVE").and_then(num) {
                            figures.push(("shares", saves));
                        }
                    }
                    Err(error) if kind_of(&error) == Some(TroubleKind::Revoked) => return Err(error),
                    Err(_) => {}
                }
            }
            out.push(json!({
                "id": id,
                "text": p.get("description").and_then(|v| str(v)).unwrap_or(""),
                "url": format!("https://www.pinterest.com/pin/{id}/"),
                "publishedAt": iso_ms(created.unwrap_or_else(|| self.now())),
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
        "kind": "page",
        "signInUrl": "https://www.pinterest.com/oauth/",
        "rules": { "maxText": 800, "maxImages": 5, "maxVideos": 1, "maxVideoSeconds": 900, "maxBytes": null, "needsMedia": true, "firstComment": false },
        "closedToOutsideAgents": false,
        "outsideAgentsDraftOnly": false,
        "figures": ["impressions", "clicks", "shares"],
        "competitors": false,
        "methods": ["signIn.authorize", "signIn.checkState", "check", "connect", "remove", "posts", "postUrl", "revoke"],
    })
}

#[async_trait]
impl Provider for Pinterest {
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
                json!(format!("https://www.pinterest.com/oauth/?{}", search_string(&query)))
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
                    let access = self.tokens_of(&arg_str(&args, 0)).await?.access;
                    self.core.api(Method::Delete, &format!("/pins/{}", arg_str(&args, 2)), &access, "deleting the Pin", |_| {}).await?;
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
            "postUrl" => {
                let id = arg_str(&args, 1);
                json!(if DIGITS.is_match(&id) { format!("https://www.pinterest.com/pin/{id}/") } else { "https://www.pinterest.com/".to_owned() })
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
impl LiveNetwork for Pinterest {
    fn facts(&self) -> Value {
        facts()
    }

    fn policy(&self) -> Arc<dyn RefreshPolicy> {
        self.policy.clone()
    }

    fn stage_seconds(&self, payload: &Value) -> f64 {
        if payload["media"].as_array().is_some_and(|m| m.iter().any(|m| m["kind"].as_str() == Some("video"))) { 60.0 } else { 5.0 }
    }

    async fn stage(&self, access: &Access, _reference: &str, payload: &Value) -> Result<Value, CallError> {
        let media = payload["media"].as_array().cloned().unwrap_or_default();
        if media.is_empty() {
            return Err(trouble(TroubleKind::Refused, format!("{LABEL} needs an image or a video for a Pin.")));
        }
        let video = match media.iter().find(|m| m["kind"].as_str() == Some("video")) {
            Some(video) => json!(self.upload_video(&access.renew().await?.access, video["url"].as_str().unwrap_or("")).await?),
            None => Value::Null,
        };
        Ok(json!({ "video": video }))
    }

    async fn commit(&self, access: &Access, reference: &str, staged: &Value, payload: &Value, context: &CommitContext) -> Result<Committed, CallError> {
        let text = payload["text"].as_str().unwrap_or("");
        let given = payload.get("options").and_then(|o| o.get("title")).and_then(Value::as_str).filter(|g| !js_trim(g).is_empty());
        let title = cut(&js_trim(&given.map_or_else(|| js_trim(js_trim(text).split('\n').next().unwrap_or("")), js_trim)), 100);
        let images: Vec<&Value> = payload["media"].as_array().map(|m| m.iter().filter(|m| m["kind"].as_str() == Some("image")).collect()).unwrap_or_default();
        let source = match staged["video"].as_str() {
            Some(video) => json!({ "source_type": "video_id", "media_id": video, "cover_image_key_frame_time": 0 }),
            None if images.len() == 1 => {
                let mut source = Map::new();
                source.insert("source_type".into(), json!("image_url"));
                if let Some(url) = images[0].get("url") {
                    source.insert("url".into(), url.clone());
                }
                Value::Object(source)
            }
            None => json!({ "source_type": "multiple_image_urls", "items": images.iter().map(|m| json!({ "url": m["url"] })).collect::<Vec<_>>() }),
        };
        let mut body = Map::new();
        body.insert("board_id".into(), json!(reference));
        body.insert("description".into(), json!(cut(text, 800)));
        if !title.is_empty() {
            body.insert("title".into(), json!(title));
        }
        if let Some(link) = payload["link"].as_str() {
            body.insert("link".into(), json!(link));
        }
        body.insert("media_source".into(), source);
        let mut state = Map::new();
        state.insert("board".into(), json!(reference));
        context.remember(state).await?;
        if !context.may_write() {
            return Ok(not_written());
        }
        match self
            .core
            .api(Method::Post, "/pins", &access.tokens.access, "publishing the Pin", |c| {
                c.json = Some(Value::Object(body));
                c.timeout_ms = Some(10_000);
            })
            .await
        {
            Ok(made) => Ok(sent(made.get("id").and_then(|v| str(v)).map(str::to_owned))),
            Err(error) => Ok(Committed::of(after_write(&error))),
        }
    }

    async fn find(&self, access: &Access, reference: &str, _state: &Map<String, Value>, payload: Option<&Value>, since: i64) -> Result<Found, CallError> {
        let found: Result<Found, CallError> = async {
            let text = payload.map(|p| js_trim(&cut(p["text"].as_str().unwrap_or(""), 800)));
            for p in self.pins_page(&access.tokens.access, reference, 15, None).await?.items {
                let id = p.get("id").and_then(|v| str(v));
                let at = pin_time(Some(p.get("created_at").and_then(|v| str(v)).unwrap_or("")));
                let Some(id) = id else { continue };
                if !at.is_some_and(|at| at >= since - 60_000) {
                    continue;
                }
                if text.as_ref().is_none_or(|text| js_trim(p.get("description").and_then(|v| str(v)).unwrap_or("")) == *text) {
                    return Ok(lookup_id(id.to_owned()));
                }
            }
            Ok(lookup_found(false))
        }
        .await;
        quiet_find(found)
    }
}

pub fn pinterest(app: AppCredentials, deps: AdapterDeps) -> Arc<Pinterest> {
    let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", app.client_id, app.client_secret)));
    let core = Arc::new(Core { http: super::http::caller_for(deps.network.clone(), &["api.pinterest.com"]), basic, now: deps.now.clone() });
    let policy: Arc<dyn RefreshPolicy> = Arc::new(Policy { core: core.clone(), app: fingerprint(&app.client_id) });
    let reader = media_reader(deps.network.clone(), None);
    Arc::new(Pinterest { app, deps, core, policy, reader })
}

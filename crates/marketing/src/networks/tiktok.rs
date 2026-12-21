// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::json::iso_ms;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::grants::{KeepInput, Opened, RefreshPolicy, Tokens, fingerprint};
use super::http::{Answer, Call, CallError, Caller, Method, Trouble, TroubleKind, cut, kind_of, kind_of_status, num, obj, pairs, refusal_of, retry_after, search_string, str, thrown_of, trouble};
use super::live::{
    Access, AdapterDeps, AppCredentials, CommitContext, Committed, Found, LiveNetwork, POST_PAGES, PostsPage, after_write, arg, arg_opt, arg_str, check_state, figures_value, grant_place, lookup_found, lookup_id, lookup_unknown,
    not_written, paged_posts, problem, quiet_find, sent, sign_in_place, url_pathname, with_read_to,
};
use super::stages::StageChange;
use crate::objects::js_trim;
use crate::providers::{Provider, Thrown};

const NAME: &str = "tiktok";
const LABEL: &str = "TikTok";
const SCOPES: [&str; 6] = ["user.info.basic", "user.info.profile", "user.info.stats", "video.publish", "video.upload", "video.list"];
const API: &str = "https://open.tiktokapis.com/v2";
const MAX_VIDEO_TITLE: usize = 2200;
const MAX_PHOTO_TITLE: usize = 90;
const LEVELS: [&str; 4] = ["PUBLIC_TO_EVERYONE", "MUTUAL_FOLLOW_FRIENDS", "FOLLOWER_OF_CREATOR", "SELF_ONLY"];
const LEVEL_LABELS: [&str; 4] = ["Everyone", "Friends", "Followers", "Only me"];
const MAX_DESCRIPTION: usize = 4000;
const MAX_PHOTOS: usize = 35;
const MAX_PHOTO_BYTES: f64 = 20.0 * 1024.0 * 1024.0;
const FLAGS: [&str; 6] = ["disableComment", "disableDuet", "disableStitch", "brandContentToggle", "brandOrganicToggle", "autoAddMusic"];

static EXT_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)\\.([a-z0-9]{2,5})$").expect("ext"));
static TRAILING_SLASHES: LazyLock<Regex> = LazyLock::new(|| Regex::new("/+$").expect("slashes"));
static LONG_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9]{15,}$").expect("id"));

fn settings() -> Value {
    json!([
        {
            "key": "privacyLevel",
            "label": "Who can watch",
            "kind": "choice",
            "choices": LEVELS.iter().zip(LEVEL_LABELS).map(|(value, label)| json!({ "value": value, "label": label })).collect::<Vec<_>>(),
            "unset": "Only me, until a person chooses who can watch (TikTok's rule)",
            "help": "TikTok offers each account its own choices; one this account does not offer is refused as the post goes.",
        },
        { "key": "disableComment", "label": "Turn off comments", "kind": "switch", "unsetValue": false, "unset": "As the account's own TikTok settings say" },
        { "key": "disableDuet", "label": "Turn off duets", "kind": "switch", "unsetValue": false, "unset": "As the account's own TikTok settings say", "media": "video" },
        { "key": "disableStitch", "label": "Turn off stitches", "kind": "switch", "unsetValue": false, "unset": "As the account's own TikTok settings say", "media": "video" },
        { "key": "brandContentToggle", "label": "Paid partnership (branded content)", "kind": "switch", "unsetValue": false, "unset": "Not branded content", "help": "Branded content cannot be seen by only the account." },
        { "key": "brandOrganicToggle", "label": "Promotes your own business", "kind": "switch", "unsetValue": false, "unset": "Not marked as promoting your business" },
        { "key": "autoAddMusic", "label": "Add music automatically", "kind": "switch", "unsetValue": false, "unset": "No music added", "media": "image" },
        { "key": "title", "label": "Title", "kind": "text", "unset": "A video has none; photos take the post's first line", "help": format!("Photos: at most {MAX_PHOTO_TITLE} characters. A video's title goes before its words.") },
    ])
}

fn photo_type(name: &str, url: &str) -> Option<bool> {
    let ext = EXT_NAME.captures(name).map(|m| m[1].to_lowercase()).or_else(|| EXT_NAME.captures(&url_pathname(url)).map(|m| m[1].to_lowercase())).unwrap_or_default();
    if ext.is_empty() {
        return None;
    }
    Some(["jpg", "jpeg", "webp"].contains(&ext.as_str()))
}

fn failure(answer: &Answer, what: &str) -> Trouble {
    let body = answer.json();
    let body = obj(&body);
    let e = obj(body.get("error").unwrap_or(&Value::Null)).clone();
    let code = e.get("code").and_then(|v| str(v)).or_else(|| body.get("error").and_then(|v| str(v))).map_or_else(|| answer.status.to_string(), str::to_owned);
    let said = e.get("message").and_then(|v| str(v)).or_else(|| body.get("error_description").and_then(|v| str(v))).map_or_else(|| format!("answered {}", answer.status), str::to_owned);
    let later = retry_after(answer);
    let made = |kind: TroubleKind, message: String, retry: Option<i64>| Trouble::new(kind, message).with_code(Some(code.clone())).with_retry_after(retry);
    if ["access_token_invalid", "invalid_grant", "scope_not_authorized", "scope_permission_missed"].contains(&code.as_str()) {
        return made(TroubleKind::Revoked, format!("{LABEL} no longer accepts this account's sign-in ({said}). Connect it again."), later);
    }
    if code == "rate_limit_exceeded" {
        return made(TroubleKind::Throttled, format!("{LABEL}'s rate limit was reached; it goes again later."), Some(later.unwrap_or(60)));
    }
    if ["spam_risk_too_many_posts", "reached_active_user_cap", "spam_risk_too_many_pending_share"].contains(&code.as_str()) {
        return made(TroubleKind::Throttled, format!("{LABEL} is not taking posts from this account for now: {said}"), Some(3600));
    }
    if code == "url_ownership_unverified" {
        return made(TroubleKind::Refused, format!("{LABEL} takes media only from a verified address; use a file from the media library."), later);
    }
    if code == "internal_error" {
        return made(TroubleKind::Unavailable, format!("{LABEL} failed on its side: {said}"), later);
    }
    made(if code == answer.status.to_string() { kind_of_status(answer.status) } else { TroubleKind::Refused }, format!("{LABEL} refused {what}: {said}"), later)
}

struct Core {
    http: Caller,
    app: AppCredentials,
    now: super::live::Now,
}

impl Core {
    async fn call(&self, c: Call, what: &str) -> Result<Map<String, Value>, CallError> {
        let answer = (self.http)(c).await?;
        let body = obj(&answer.json()).clone();
        let code = obj(body.get("error").unwrap_or(&Value::Null)).get("code").and_then(|v| str(v)).map(str::to_owned);
        let oauth_error = body.get("error").is_some_and(Value::is_string);
        if (200..300).contains(&answer.status) && !oauth_error && code.as_deref().is_none_or(|c| c == "ok") {
            return Ok(body);
        }
        Err(CallError::Trouble(failure(&answer, what)))
    }

    async fn api(&self, path: &str, token: &str, body: Value, what: &str, query: &[(&str, String)], timeout_ms: Option<u64>) -> Result<Map<String, Value>, CallError> {
        let search = if query.is_empty() { String::new() } else { format!("?{}", search_string(&pairs(query))) };
        let mut c = Call::new(Method::Post, format!("{API}{path}{search}"));
        c.headers = vec![("authorization".into(), format!("Bearer {token}"))];
        c.json = Some(body);
        c.timeout_ms = timeout_ms;
        self.call(c, what).await
    }

    fn tokens_of(&self, body: &Map<String, Value>) -> Result<Tokens, CallError> {
        let access = body.get("access_token").and_then(|v| str(v));
        let refresh = body.get("refresh_token").and_then(|v| str(v));
        let expires = body.get("expires_in").and_then(num);
        let (Some(access), Some(refresh), Some(expires)) = (access, refresh, expires) else {
            return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} handed back an incomplete sign-in.")));
        };
        let now = (self.now)();
        let mut extra = Map::new();
        extra.insert("scope".into(), json!(body.get("scope").and_then(|v| str(v)).unwrap_or("")));
        extra.insert("openId".into(), json!(body.get("open_id").and_then(|v| str(v)).unwrap_or("")));
        Ok(Tokens {
            access: access.to_owned(),
            refresh: Some(refresh.to_owned()),
            expires_at: Some(now + (expires * 1000.0) as i64),
            refresh_expires_at: body.get("refresh_expires_in").and_then(num).map(|s| now + (s * 1000.0) as i64),
            extra: Some(extra),
        })
    }

    async fn token_form(&self, form: &[(&str, String)], what: &str, timeout_ms: u64) -> Result<Map<String, Value>, CallError> {
        let mut c = Call::new(Method::Post, format!("{API}/oauth/token/"));
        c.form = Some(pairs(form));
        c.timeout_ms = Some(timeout_ms);
        self.call(c, what).await
    }
}

struct Policy(Arc<Core>);

#[async_trait]
impl RefreshPolicy for Policy {
    fn label(&self) -> String {
        LABEL.into()
    }

    fn app(&self) -> Option<String> {
        Some(fingerprint(&self.0.app.client_id))
    }

    fn due(&self, tokens: &Tokens, at: i64) -> bool {
        tokens.expires_at.is_some_and(|e| e - at < 30 * 60_000)
    }

    async fn refresh(&self, tokens: &Tokens) -> Result<Tokens, CallError> {
        let Some(refresh) = tokens.refresh.clone() else {
            return Err(trouble(TroubleKind::Revoked, format!("{LABEL}'s sign-in can no longer be renewed. Connect the account again.")));
        };
        if tokens.refresh_expires_at.is_some_and(|at| at <= (self.0.now)()) {
            return Err(trouble(TroubleKind::Revoked, format!("{LABEL}'s sign-in lasts a year and has ended. Connect the account again.")));
        }
        let app = &self.0.app;
        let body = self
            .0
            .token_form(&[("client_key", app.client_id.clone()), ("client_secret", app.client_secret.clone()), ("grant_type", "refresh_token".into()), ("refresh_token", refresh)], "renewing the sign-in", 20_000)
            .await?;
        self.0.tokens_of(&body)
    }
}

#[derive(Clone, Default)]
pub struct TikTokOptions {
    pub verified_media: Vec<String>,
}

pub struct TikTok {
    app: AppCredentials,
    deps: AdapterDeps,
    core: Arc<Core>,
    policy: Arc<dyn RefreshPolicy>,
    verified: Vec<String>,
}

fn post_of(v: &Map<String, Value>, sent_as: Option<&str>, now: i64) -> Option<Value> {
    let id = v.get("id").and_then(|x| str(x))?;
    let mut figures: Vec<(&str, f64)> = Vec::new();
    for (to, from) in [("impressions", "view_count"), ("likes", "like_count"), ("comments", "comment_count"), ("shares", "share_count")] {
        if let Some(value) = v.get(from).and_then(num) {
            figures.push((to, value));
        }
    }
    let created = v.get("create_time").and_then(num);
    let mut post = Map::new();
    post.insert("id".into(), json!(id));
    if let Some(sent_as) = sent_as {
        post.insert("sentAs".into(), json!(sent_as));
    }
    post.insert("text".into(), json!(v.get("video_description").and_then(|x| str(x)).or_else(|| v.get("title").and_then(|x| str(x))).unwrap_or("")));
    post.insert("url".into(), json!(v.get("share_url").and_then(|x| str(x)).unwrap_or("https://www.tiktok.com/")));
    post.insert("publishedAt".into(), json!(iso_ms(created.map_or(now, |c| (c * 1000.0) as i64))));
    post.insert("figures".into(), figures_value(&figures));
    Some(Value::Object(post))
}

impl TikTok {
    fn now(&self) -> i64 {
        (self.deps.now)()
    }

    fn unverified(&self, url: &str) -> bool {
        !self.verified.is_empty() && !self.verified.iter().any(|origin| url.starts_with(&format!("{origin}/")))
    }

    async fn videos_page(&self, token: &str, count: usize, cursor: Option<String>) -> Result<PostsPage, CallError> {
        let mut body = Map::new();
        body.insert("max_count".into(), json!(count));
        if let Some(cursor) = cursor {
            body.insert("cursor".into(), crate::objects::js_number_value(crate::objects::number(&json!(cursor))));
        }
        let got = self
            .core
            .api("/video/list/", token, Value::Object(body), "reading the account's posts", &[("fields", "id,create_time,share_url,video_description,title,like_count,comment_count,share_count,view_count".into())], None)
            .await?;
        let data = obj(got.get("data").unwrap_or(&Value::Null)).clone();
        let next = data.get("cursor").and_then(num);
        let items = data.get("videos").and_then(Value::as_array).map(|d| d.iter().map(|x| obj(x).clone()).collect()).unwrap_or_default();
        Ok(PostsPage { items, next: if data.get("has_more") == Some(&json!(true)) { next.map(madops_base::json::js_number) } else { None } })
    }

    fn check(&self, version: &Value) -> Value {
        let mut problems = Vec::new();
        let media = version["media"].as_array().cloned().unwrap_or_default();
        let images: Vec<&Value> = media.iter().filter(|m| m["kind"].as_str() == Some("image")).collect();
        let has_video = media.iter().any(|m| m["kind"].as_str() == Some("video"));
        if !images.is_empty() && has_video {
            problems.push(problem(format!("{LABEL} takes photos or one video in a post, never both.")));
        }
        for m in &images {
            let name = m["name"].as_str().unwrap_or("");
            let what = if name.is_empty() { "A photo" } else { name };
            if photo_type(name, m["url"].as_str().unwrap_or("")) == Some(false) {
                problems.push(problem(format!("{LABEL} takes JPEG or WebP photos only; {what} is not one.")));
            }
            if m["bytes"].as_f64().is_some_and(|b| b > MAX_PHOTO_BYTES) {
                problems.push(problem(format!("{LABEL} takes photos up to 20 MB; {what} is larger.")));
            }
        }
        if !images.is_empty() && version["text"].as_str().unwrap_or("").chars().count() > MAX_DESCRIPTION {
            problems.push(json!({ "field": "text", "message": format!("{LABEL} takes photo descriptions up to {MAX_DESCRIPTION} characters.") }));
        }
        for m in &media {
            if self.unverified(m["url"].as_str().unwrap_or("")) {
                let name = m["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("a file");
                problems.push(problem(format!("{LABEL} takes media only from the media library (a verified address); {name} is elsewhere.")));
            }
        }
        let empty = Value::Object(Map::new());
        let o = version.get("options").filter(|o| !o.is_null()).unwrap_or(&empty);
        let level = o.get("privacyLevel").filter(|l| !l.is_null());
        if let Some(level) = level
            && !level.as_str().is_some_and(|l| LEVELS.contains(&js_trim(l).to_uppercase().as_str()))
        {
            problems.push(json!({ "field": "options", "key": "privacyLevel", "message": format!("{LABEL}'s privacy level is one of {}.", LEVELS.join(", ")) }));
        }
        for key in FLAGS {
            if o.get(key).is_some_and(|v| !v.is_null() && !v.is_boolean()) {
                problems.push(json!({ "field": "options", "key": key, "message": format!("{LABEL}'s {key} is true or false.") }));
            }
        }
        if o.get("brandContentToggle") == Some(&json!(true)) && level.and_then(Value::as_str).is_some_and(|l| js_trim(l).to_uppercase() == "SELF_ONLY") {
            problems.push(json!({ "field": "options", "key": "privacyLevel", "message": format!("Branded content on {LABEL} cannot be private; choose another privacy level.") }));
        }
        match o.get("title") {
            None | Some(Value::Null) => {}
            Some(Value::String(title)) if images.is_empty() || title.chars().count() <= MAX_PHOTO_TITLE => {}
            Some(_) => {
                let more = if images.is_empty() { String::new() } else { format!(" of at most {MAX_PHOTO_TITLE} characters for photos") };
                problems.push(json!({ "field": "options", "key": "title", "message": format!("{LABEL}'s title is text{more}.") }));
            }
        }
        match o.get("videoCoverTimestampMs") {
            None | Some(Value::Null) => {}
            Some(Value::Number(n)) if n.as_f64().is_some_and(|n| n >= 0.0) => {}
            Some(_) => problems.push(json!({ "field": "options", "key": "videoCoverTimestampMs", "message": format!("{LABEL}'s cover frame is a number of milliseconds into the video.") })),
        }
        Value::Array(problems)
    }

    async fn connect(&self, code: &str, context: &Value) -> Result<Value, CallError> {
        let body = self
            .core
            .token_form(
                &[
                    ("client_key", self.app.client_id.clone()),
                    ("client_secret", self.app.client_secret.clone()),
                    ("code", code.to_owned()),
                    ("grant_type", "authorization_code".into()),
                    ("redirect_uri", self.deps.sign_in.redirect_uri(NAME)),
                ],
                "the sign-in",
                30_000,
            )
            .await?;
        let tokens = self.core.tokens_of(&body)?;
        let scopes: Vec<String> = tokens.extra("scope").unwrap_or("").split(',').map(js_trim).collect();
        let mut c = Call::new(Method::Get, format!("{API}/user/info/?fields=open_id,display_name,username"));
        c.headers = vec![("authorization".into(), format!("Bearer {}", tokens.access))];
        let profile = (self.core.http)(c).await?;
        let read = obj(&profile.json()).clone();
        let code_said = obj(read.get("error").unwrap_or(&Value::Null)).get("code").and_then(|v| str(v)).unwrap_or("ok").to_owned();
        if profile.status != 200 || code_said != "ok" {
            return Err(CallError::Trouble(failure(&profile, "reading the account's profile")));
        }
        let user = obj(obj(read.get("data").unwrap_or(&Value::Null)).get("user").unwrap_or(&Value::Null)).clone();
        let reference = user.get("open_id").and_then(|v| str(v)).map(str::to_owned).or_else(|| tokens.extra("openId").map(str::to_owned)).unwrap_or_default();
        if reference.is_empty() {
            return Ok(json!({ "ok": false, "reason": format!("{LABEL} did not say which account signed in.") }));
        }
        let name = match user.get("username").and_then(|v| str(v)) {
            Some(username) => format!("@{username}"),
            None => user.get("display_name").and_then(|v| str(v)).unwrap_or(LABEL).to_owned(),
        };
        let accounts = json!([{ "ref": reference, "name": name }]);
        let mut rights = Vec::new();
        if scopes.iter().any(|s| s == "video.list") {
            rights.push("read");
        }
        if scopes.iter().any(|s| s == "video.publish") {
            rights.push("publish");
        }
        if !rights.contains(&"publish") {
            return Ok(json!({ "ok": true, "accounts": accounts, "token": "none", "rights": rights }));
        }
        let token = self.deps.keeper.keep(&grant_place(context), KeepInput { network: NAME.into(), subject: reference.clone(), refs: vec![reference], tokens, app: fingerprint(&self.app.client_id) }).await?;
        Ok(json!({ "ok": true, "accounts": accounts, "token": token, "rights": rights }))
    }

    async fn posts(&self, token: &str, reference: &str, since: Option<&str>) -> Result<Value, CallError> {
        let (grant, tokens) = match self.deps.keeper.tokens(token, self.policy.clone(), true).await? {
            Opened::Ready { grant, tokens } => (grant, tokens),
            Opened::Refreshing => return Err(trouble(TroubleKind::Unavailable, "The sign-in is being renewed.")),
        };
        let access = tokens.access;
        let paged = paged_posts(
            |cursor| self.videos_page(&access, 20, cursor),
            20,
            |v| v.get("id").and_then(|x| str(x)).map(str::to_owned),
            |v| v.get("create_time").and_then(num).map(|c| (c * 1000.0) as i64),
            since,
            POST_PAGES,
        )
        .await?;
        let now = self.now();
        let by_id: HashMap<String, &Map<String, Value>> = paged.items.iter().map(|v| (v.get("id").and_then(|x| str(x)).unwrap_or("").to_owned(), v)).collect();
        let mut out: super::live::Ordered<Value> = super::live::Ordered::default();
        for v in &paged.items {
            if let Some(p) = post_of(v, None, now) {
                out.insert(p["id"].as_str().unwrap_or("").to_owned(), p);
            }
        }
        let from_list: Vec<Value> = out.values().cloned().collect();
        let mut failed = Vec::new();
        for stage in self.deps.stages.open(&grant.place, NAME, reference).await.map_err(CallError::Other)? {
            let mut status = stage.status.clone();
            let mut post_id = stage.post_id.clone();
            let mut reason = stage.reason.clone();
            if status == "processing" {
                match self.core.api("/post/publish/status/fetch/", &access, json!({ "publish_id": stage.sent_as }), "reading a post's progress", &[], None).await {
                    Ok(got) => {
                        let s = obj(got.get("data").unwrap_or(&Value::Null)).clone();
                        let said = s.get("status").and_then(|v| str(v));
                        let ids: Vec<Option<String>> = s
                            .get("publicaly_available_post_id")
                            .and_then(Value::as_array)
                            .map(|list| list.iter().map(|x| if x.is_number() { Some(madops_base::z::value_string(x)) } else { str(x).map(str::to_owned) }).collect())
                            .unwrap_or_default();
                        if said == Some("PUBLISH_COMPLETE") {
                            status = "published".into();
                            post_id = ids.into_iter().flatten().next();
                            self.deps.stages.mark(&stage.id, StageChange::Published { post_id: post_id.clone() }).await.map_err(CallError::Other)?;
                        } else if said == Some("FAILED") {
                            status = "failed".into();
                            let said = format!("{LABEL} could not finish the post: {}.", s.get("fail_reason").and_then(|v| str(v)).unwrap_or("no reason given"));
                            self.deps.stages.mark(&stage.id, StageChange::Failed { reason: said.clone() }).await.map_err(CallError::Other)?;
                            reason = Some(said);
                        }
                    }
                    Err(error) if kind_of(&error) == Some(TroubleKind::Revoked) => return Err(error),
                    Err(_) => {}
                }
            }
            if status == "failed" {
                failed.push(json!({ "sentAs": stage.sent_as, "reason": reason.unwrap_or_else(|| format!("{LABEL} could not finish the post.")) }));
                continue;
            }
            let listed = post_id.as_ref().and_then(|id| by_id.get(id));
            match listed.and_then(|v| post_of(v, Some(&stage.sent_as), now)) {
                Some(p) => out.insert(p["id"].as_str().unwrap_or("").to_owned(), p),
                None => match &post_id {
                    Some(post_id) if status != "processing" => out.insert(
                        post_id.clone(),
                        json!({ "id": post_id, "sentAs": stage.sent_as, "text": "", "url": format!("https://www.tiktok.com/@/video/{post_id}"), "publishedAt": iso_ms(stage.created_at), "figures": {} }),
                    ),
                    _ => out.insert(stage.sent_as.clone(), json!({ "id": stage.sent_as, "sentAs": stage.sent_as, "text": "", "url": "https://www.tiktok.com/", "publishedAt": iso_ms(stage.created_at), "figures": {} })),
                },
            }
        }
        let mut posts = out.into_values();
        posts.sort_by(|a, b| madops_base::collate::locale_compare(b["publishedAt"].as_str().unwrap_or(""), a["publishedAt"].as_str().unwrap_or("")));
        let mut answer = Map::new();
        answer.insert("ok".into(), json!(true));
        answer.insert("posts".into(), json!(posts));
        answer.insert("failed".into(), json!(failed));
        Ok(with_read_to(answer, &from_list, paged.more))
    }
}

#[async_trait]
impl Provider for TikTok {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        Ok(match method {
            "signIn.authorize" => {
                let place = sign_in_place(&arg(&args, 0))?;
                let state = self.deps.sign_in.state(&place, NAME, args.get(1).and_then(Value::as_str), None);
                let query = pairs(&[
                    ("client_key", self.app.client_id.clone()),
                    ("response_type", "code".into()),
                    ("scope", SCOPES.join(",")),
                    ("redirect_uri", self.deps.sign_in.redirect_uri(NAME)),
                    ("state", state),
                ]);
                json!(format!("https://www.tiktok.com/v2/auth/authorize/?{}", search_string(&query)))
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
            "remove" => json!({ "ok": false, "reason": format!("{LABEL} does not let apps delete posts; delete it in the TikTok app.") }),
            "posts" => self.posts(&arg_str(&args, 0), &arg_str(&args, 1), arg_opt(&args, 2).as_deref()).await.unwrap_or_else(|error| refusal_of(&error, LABEL)),
            "postUrl" => {
                let id = arg_str(&args, 1);
                json!(if LONG_ID.is_match(&id) { format!("https://www.tiktok.com/@/video/{id}") } else { "https://www.tiktok.com/".to_owned() })
            }
            "revoke" => {
                let core = self.core.clone();
                self.deps
                    .keeper
                    .release(&arg_str(&args, 0), |tokens: Tokens| async move {
                        let mut c = Call::new(Method::Post, format!("{API}/oauth/revoke/"));
                        c.form = Some(pairs(&[("client_key", core.app.client_id.clone()), ("client_secret", core.app.client_secret.clone()), ("token", tokens.access.clone())]));
                        c.timeout_ms = Some(15_000);
                        core.call(c, "giving back the sign-in").await.map(|_| ())
                    })
                    .await
                    .map_err(thrown_of)?;
                Value::Null
            }
            other => return Err(Thrown::error(format!("{NAME} has no method {other}"))),
        })
    }
}

#[async_trait]
impl LiveNetwork for TikTok {
    fn facts(&self) -> Value {
        json!({
            "name": NAME,
            "label": LABEL,
            "kind": "short-video",
            "signInUrl": "https://www.tiktok.com/v2/auth/authorize/",
            "rules": { "maxText": MAX_VIDEO_TITLE, "maxImages": MAX_PHOTOS, "maxVideos": 1, "maxVideoSeconds": 3600, "maxBytes": null, "needsMedia": true, "firstComment": false },
            "closedToOutsideAgents": false,
            "outsideAgentsDraftOnly": true,
            "figures": ["impressions", "likes", "comments", "shares"],
            "competitors": false,
            "settings": settings(),
            "methods": ["signIn.authorize", "signIn.checkState", "check", "connect", "remove", "posts", "postUrl", "revoke"],
        })
    }

    fn policy(&self) -> Arc<dyn RefreshPolicy> {
        self.policy.clone()
    }

    fn stage_seconds(&self, _payload: &Value) -> f64 {
        5.0
    }

    async fn stage(&self, access: &Access, _reference: &str, payload: &Value) -> Result<Value, CallError> {
        let token = access.renew().await?.access;
        let media = payload["media"].as_array().cloned().unwrap_or_default();
        let video_at = media.iter().position(|m| m["kind"].as_str() == Some("video"));
        let photos = media.iter().filter(|m| m["kind"].as_str() == Some("image")).count();
        if video_at.is_none() && photos == 0 {
            return Err(trouble(TroubleKind::Refused, format!("{LABEL} needs photos or a video.")));
        }
        if video_at.is_some() && photos > 0 {
            return Err(trouble(TroubleKind::Refused, format!("{LABEL} takes photos or one video in a post, never both.")));
        }
        if media.iter().any(|m| self.unverified(m["url"].as_str().unwrap_or(""))) {
            return Err(trouble(TroubleKind::Refused, format!("{LABEL} takes media only from the media library (a verified address).")));
        }
        let got = self.core.api("/post/publish/creator_info/query/", &token, json!({}), "reading the creator's settings", &[], None).await?;
        let creator = obj(got.get("data").unwrap_or(&Value::Null)).clone();
        let levels: Vec<String> = creator.get("privacy_level_options").and_then(Value::as_array).map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
        let empty = Value::Object(Map::new());
        let o = payload.get("options").filter(|o| !o.is_null()).unwrap_or(&empty);
        let asked = o.get("privacyLevel").and_then(Value::as_str).map(|l| js_trim(l).to_uppercase());
        if let Some(asked) = &asked
            && !levels.contains(asked)
        {
            let offered = if levels.is_empty() { "none".to_owned() } else { levels.join(", ") };
            return Err(trouble(TroubleKind::Refused, format!("{LABEL} does not offer this account the privacy level {asked}; it offers {offered}.")));
        }
        let privacy_level = asked.unwrap_or_else(|| if levels.iter().any(|l| l == "SELF_ONLY") { "SELF_ONLY".into() } else { levels.first().cloned().unwrap_or_else(|| "SELF_ONLY".into()) });
        let brand_content = o.get("brandContentToggle") == Some(&json!(true));
        let brand_organic = o.get("brandOrganicToggle") == Some(&json!(true));
        if brand_content && privacy_level == "SELF_ONLY" {
            return Err(trouble(TroubleKind::Refused, format!("Branded content on {LABEL} cannot be private; choose another privacy level.")));
        }
        let seconds = video_at.and_then(|i| payload["details"][i]["seconds"].as_f64());
        let longest = creator.get("max_video_post_duration_sec").and_then(num);
        if let (Some(seconds), Some(longest)) = (seconds, longest)
            && seconds.ceil() > longest
        {
            return Err(trouble(
                TroubleKind::Refused,
                format!("{LABEL} lets this account post videos up to {} seconds; this one is {}.", madops_base::json::js_number(longest), madops_base::json::js_number(seconds.ceil())),
            ));
        }
        let flag = |name: &str, creator_says: Option<&Value>| match o.get(name) {
            Some(Value::Bool(b)) => *b,
            _ => creator_says == Some(&json!(true)),
        };
        let title = o.get("title").and_then(Value::as_str).map(js_trim).filter(|t| !t.is_empty());
        let cover = o.get("videoCoverTimestampMs").and_then(num);
        Ok(json!({
            "privacyLevel": privacy_level,
            "disableComment": flag("disableComment", creator.get("comment_disabled")),
            "disableDuet": flag("disableDuet", creator.get("duet_disabled")),
            "disableStitch": flag("disableStitch", creator.get("stitch_disabled")),
            "brandContent": brand_content,
            "brandOrganic": brand_organic,
            "autoAddMusic": o.get("autoAddMusic") == Some(&json!(true)),
            "title": title,
            "coverMs": cover.map(|c| crate::objects::js_number_value(c.trunc().max(0.0))),
        }))
    }

    async fn commit(&self, access: &Access, _reference: &str, staged: &Value, payload: &Value, context: &CommitContext) -> Result<Committed, CallError> {
        let media = payload["media"].as_array().cloned().unwrap_or_default();
        let video = media.iter().find(|m| m["kind"].as_str() == Some("video"));
        let text = js_trim(payload["text"].as_str().unwrap_or(""));
        let title = staged["title"].as_str();
        let body = match video {
            Some(video) => {
                let mut info = Map::new();
                let titled = match title {
                    Some(title) if !text.is_empty() => format!("{title}\n\n{text}"),
                    Some(title) => title.to_owned(),
                    None => text.clone(),
                };
                info.insert("title".into(), json!(cut(&titled, MAX_VIDEO_TITLE)));
                info.insert("privacy_level".into(), staged["privacyLevel"].clone());
                info.insert("disable_comment".into(), staged["disableComment"].clone());
                info.insert("disable_duet".into(), staged["disableDuet"].clone());
                info.insert("disable_stitch".into(), staged["disableStitch"].clone());
                if !staged["coverMs"].is_null() {
                    info.insert("video_cover_timestamp_ms".into(), staged["coverMs"].clone());
                }
                info.insert("brand_content_toggle".into(), staged["brandContent"].clone());
                info.insert("brand_organic_toggle".into(), staged["brandOrganic"].clone());
                json!({ "post_info": info, "source_info": { "source": "PULL_FROM_URL", "video_url": video["url"] } })
            }
            None => json!({
                "post_info": {
                    "title": cut(title.unwrap_or(text.split('\n').next().unwrap_or("")), MAX_PHOTO_TITLE),
                    "description": cut(&text, MAX_DESCRIPTION),
                    "privacy_level": staged["privacyLevel"],
                    "disable_comment": staged["disableComment"],
                    "auto_add_music": staged["autoAddMusic"],
                    "brand_content_toggle": staged["brandContent"],
                    "brand_organic_toggle": staged["brandOrganic"],
                },
                "source_info": { "source": "PULL_FROM_URL", "photo_cover_index": 0, "photo_images": media.iter().map(|m| m["url"].clone()).collect::<Vec<_>>() },
                "post_mode": "DIRECT_POST",
                "media_type": "PHOTO",
            }),
        };
        if !context.may_write() {
            return Ok(not_written());
        }
        let path = if video.is_some() { "/post/publish/video/init/" } else { "/post/publish/content/init/" };
        match self.core.api(path, &access.tokens.access, body, "publishing the post", &[], Some(10_000)).await {
            Ok(got) => Ok(match obj(got.get("data").unwrap_or(&Value::Null)).get("publish_id").and_then(|v| str(v)) {
                None => sent(None),
                Some(id) => Committed { processing: true, ..sent(Some(id.to_owned())) },
            }),
            Err(error) => Ok(Committed::of(after_write(&error))),
        }
    }

    async fn find(&self, access: &Access, _reference: &str, _state: &Map<String, Value>, payload: Option<&Value>, since: i64) -> Result<Found, CallError> {
        let found: Result<Found, CallError> = async {
            let text = payload.map(|p| js_trim(p["text"].as_str().unwrap_or("")));
            for v in self.videos_page(&access.tokens.access, 20, None).await?.items {
                let created = v.get("create_time").and_then(num).unwrap_or(0.0) * 1000.0;
                let Some(id) = v.get("id").and_then(|x| str(x)) else { continue };
                if created < (since - 60_000) as f64 {
                    continue;
                }
                let said = js_trim(v.get("video_description").and_then(|x| str(x)).or_else(|| v.get("title").and_then(|x| str(x))).unwrap_or(""));
                if text.as_ref().is_none_or(|text| said == *text || said.ends_with(text.as_str())) {
                    return Ok(lookup_id(id.to_owned()));
                }
            }
            Ok(if self.now() - since < 30 * 60_000 { lookup_unknown() } else { lookup_found(false) })
        }
        .await;
        quiet_find(found)
    }
}

pub fn tiktok(app: AppCredentials, deps: AdapterDeps, options: TikTokOptions) -> Arc<TikTok> {
    let verified = options.verified_media.iter().map(|o| TRAILING_SLASHES.replace(o, "").into_owned()).collect();
    let core = Arc::new(Core { http: super::http::caller_for(deps.network.clone(), &["open.tiktokapis.com"]), app: app.clone(), now: deps.now.clone() });
    let policy: Arc<dyn RefreshPolicy> = Arc::new(Policy(core.clone()));
    Arc::new(TikTok { app, deps, core, policy, verified })
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::json::{iso_ms, js_number, stringify};
use madops_base::seams::declared::records::FilePlace;
use madops_base::seams::networks::app_secret_proof;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::grants::{KeepInput, Opened, RefreshPolicy, Tokens, fingerprint};
use super::http::{Answer, Call, CallError, Caller, Method, Trouble, TroubleKind, Unreached, cut, kind_of, kind_of_status, num, obj, pairs, pause, refusal_of, retry_after, search_string, set_pair, str, thrown_of, trouble};
use super::live::{
    Access, AdapterDeps, AppCredentials, CommitContext, Committed, Found, JS_SPACE, LiveNetwork, POST_PAGES, PostsPage, RESTAGE, after_write, arg, arg_opt, arg_str, check_state, graph_next, grant_place, lookup_found,
    lookup_id, not_written, paged_posts, problem, quiet_find, sent, sign_in_place, url_pathname, with_read_to,
};
use super::variants::JpegOptions;
use crate::objects::{js_number_value, js_trim, utf16_len};
use crate::providers::{Provider, Thrown};
use crate::networks::data;

const NAME: &str = "instagram";
const LABEL: &str = "Instagram";
const SCOPES: [&str; 3] = ["instagram_business_basic", "instagram_business_content_publish", "instagram_business_manage_insights"];
const DAY_MS: i64 = 86_400_000;
const POLL_MS: u64 = 15_000;
const INSIGHTS: [&str; 7] = ["views", "reach", "likes", "comments", "shares", "saved", "total_interactions"];
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_SOURCE_BYTES: f64 = 40.0 * 1024.0 * 1024.0;
const MAX_VIDEO_BYTES: f64 = 1024.0 * 1024.0 * 1024.0;

static EXT_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)\\.([a-z0-9]{2,5})$").expect("ext"));
static EXT_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)\\.([a-z0-9]{2,5})(?:\\?|#|$)").expect("ext url"));
static PERMALINK: LazyLock<Regex> = LazyLock::new(|| Regex::new("instagram\\.com/(p|reel|tv)/([A-Za-z0-9_-]+)").expect("permalink"));
static HASHTAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("(?:^|[{JS_SPACE}])#[\\p{{L}}\\p{{N}}_]+")).expect("hashtags"));
static MENTIONS: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("(?:^|[{JS_SPACE}])@[A-Za-z0-9._]+")).expect("mentions"));
static EXPIRED: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)expired").expect("expired"));
static HASH_END: LazyLock<Regex> = LazyLock::new(|| Regex::new("#_$").expect("hash"));
static AT_START: LazyLock<Regex> = LazyLock::new(|| Regex::new("^@").expect("at"));

pub fn facebook_tokens(tokens: &Tokens) -> bool {
    tokens.extra.as_ref().is_some_and(|extra| extra.keys().any(|key| key.starts_with("page:")))
}

pub fn linked_page_token(tokens: &Tokens, reference: &str) -> Option<String> {
    let page = tokens.extra(&format!("ig:{reference}"))?;
    tokens.extra(&format!("page:{page}")).map(str::to_owned)
}

#[derive(Default)]
struct Options {
    share_to_feed: Option<bool>,
    cover_url: Option<String>,
    thumb_offset: Option<f64>,
    alt_text: Option<String>,
    location_id: Option<String>,
    collaborators: Option<Vec<String>>,
    user_tags: Option<Vec<String>>,
    audio_name: Option<String>,
}

struct Shape {
    single_image: bool,
    single_video: bool,
    carousel: bool,
}

fn list_of(value: Option<&Value>) -> Vec<String> {
    let items: Vec<Value> = match value {
        Some(Value::String(s)) => s.split(',').map(|p| json!(p)).collect(),
        Some(Value::Array(list)) => list.clone(),
        _ => Vec::new(),
    };
    items.iter().filter_map(Value::as_str).filter(|c| !js_trim(c).is_empty()).map(|c| AT_START.replace(&js_trim(c), "").into_owned()).collect()
}

fn read_options(raw: Option<&Value>, shape: &Shape) -> (Options, Vec<(String, String)>) {
    let empty = Value::Object(Map::new());
    let o = raw.filter(|r| !r.is_null()).unwrap_or(&empty);
    let mut out = Options::default();
    let mut problems: Vec<(String, String)> = Vec::new();
    let mut bad = |key: &str, message: &str| problems.push((key.to_owned(), format!("{LABEL}: {message}")));
    let text = |key: &str| o.get(key).and_then(Value::as_str).map(js_trim).filter(|t| !t.is_empty());
    match o.get("shareToFeed") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(b)) if shape.single_video => out.share_to_feed = Some(*b),
        Some(Value::Bool(_)) => bad("shareToFeed", "Sharing to the feed is for a Reel (one video) only."),
        Some(_) => bad("shareToFeed", "shareToFeed is true or false."),
    }
    if let Some(cover) = text("coverUrl") {
        if !cover.starts_with("https://") {
            bad("coverUrl", "The cover is an https address.");
        } else if !shape.single_video {
            bad("coverUrl", "A cover is for a Reel (one video) only.");
        } else {
            out.cover_url = Some(cover);
        }
    }
    match o.get("thumbOffset") {
        None | Some(Value::Null) => {}
        Some(t) => match t.as_f64().filter(|t| t.fract() == 0.0 && *t >= 0.0) {
            None => bad("thumbOffset", "The thumbnail offset is a whole number of milliseconds."),
            Some(_) if !shape.single_video => bad("thumbOffset", "A thumbnail offset is for a Reel (one video) only."),
            Some(t) => out.thumb_offset = Some(t),
        },
    }
    if let Some(audio) = text("audioName") {
        if !shape.single_video {
            bad("audioName", "A Reel's audio name is for a Reel (one video) only.");
        } else {
            out.audio_name = Some(audio);
        }
    }
    if let Some(alt) = text("altText") {
        if utf16_len(&alt) > 1000 {
            bad("altText", "Alt text is at most 1000 characters.");
        } else if !shape.single_image {
            bad("altText", "Alt text is for a post of one image only.");
        } else {
            out.alt_text = Some(alt);
        }
    }
    if let Some(location) = text("locationId") {
        out.location_id = Some(location);
    }
    let collaborators = list_of(o.get("collaborators"));
    if collaborators.len() > 3 {
        bad("collaborators", "Instagram takes at most 3 collaborators.");
    } else if !collaborators.is_empty() {
        out.collaborators = Some(collaborators);
    }
    let tags = list_of(o.get("userTags"));
    if !tags.is_empty() {
        if shape.carousel {
            bad("userTags", "People tags are not taken on a carousel.");
        } else if tags.len() > 20 {
            bad("userTags", "Instagram takes at most 20 people tags.");
        } else {
            out.user_tags = Some(tags);
        }
    }
    (out, problems)
}

fn image_type(name: &str, url: &str) -> Option<&'static str> {
    let ext = EXT_NAME.captures(name).map(|m| m[1].to_lowercase()).or_else(|| EXT_URL.captures(&url_pathname(url)).map(|m| m[1].to_lowercase())).unwrap_or_default();
    if ext.is_empty() {
        return None;
    }
    Some(if ext == "jpg" || ext == "jpeg" { "jpeg" } else { "other" })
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
        return made(TroubleKind::Revoked, format!("The person who connected this account no longer has a role on its Page ({said}). Somebody who has one has to connect it."), later);
    }
    if code == Some(190.0) || (code == Some(102.0) && sub.is_some()) {
        return made(TroubleKind::Revoked, format!("{LABEL} no longer accepts this account's sign-in ({said}). Connect it again."), later);
    }
    if code.is_some_and(|c| [4.0, 17.0, 32.0, 613.0].contains(&c)) {
        return made(TroubleKind::Throttled, format!("{LABEL}'s rate limit was reached; it goes again later."), Some(later.unwrap_or(900)));
    }
    if code.is_some_and(|c| [9007.0, 1.0, 2.0].contains(&c)) {
        return made(TroubleKind::Unavailable, reason, Some(later.unwrap_or(30)));
    }
    if code == Some(24.0) || code == Some(803.0) {
        return made(TroubleKind::Gone, reason, later);
    }
    if code.is_none() {
        return made(kind_of_status(answer.status), reason, later);
    }
    made(TroubleKind::Refused, reason, later)
}

#[derive(Clone)]
struct Route {
    graph: String,
    http: Caller,
    secret: Option<String>,
}

impl Route {
    fn credentials(&self, token: &str) -> Vec<(&'static str, String)> {
        match &self.secret {
            None => vec![("access_token", token.to_owned())],
            Some(secret) => vec![("access_token", token.to_owned()), ("appsecret_proof", app_secret_proof(secret, token))],
        }
    }

    fn merged(&self, base: &[(&str, String)], token: &str) -> Vec<(String, String)> {
        let mut all = pairs(base);
        for (key, value) in self.credentials(token) {
            set_pair(&mut all, key, value);
        }
        all
    }

    async fn call(&self, c: Call, what: &str) -> Result<Map<String, Value>, CallError> {
        let answer = (self.http)(c).await?;
        let body = obj(&answer.json()).clone();
        if (200..300).contains(&answer.status) && !body.contains_key("error") {
            return Ok(body);
        }
        Err(CallError::Trouble(failure(&answer, what)))
    }

    async fn get(&self, path: &str, token: &str, query: &[(&str, String)], what: &str, timeout_ms: Option<u64>) -> Result<Map<String, Value>, CallError> {
        let mut c = Call::new(Method::Get, format!("{}{path}?{}", self.graph, search_string(&self.merged(query, token))));
        c.timeout_ms = timeout_ms;
        self.call(c, what).await
    }

    async fn post(&self, path: &str, token: &str, form: &[(&str, String)], what: &str, timeout_ms: Option<u64>) -> Result<Map<String, Value>, CallError> {
        let mut c = Call::new(Method::Post, format!("{}{path}", self.graph));
        c.form = Some(self.merged(form, token));
        c.timeout_ms = timeout_ms;
        self.call(c, what).await
    }
}

struct Policy {
    via_login: Route,
    now: super::live::Now,
}

#[async_trait]
impl RefreshPolicy for Policy {
    fn label(&self) -> String {
        LABEL.into()
    }

    fn app(&self) -> Option<String> {
        None
    }

    fn due(&self, tokens: &Tokens, at: i64) -> bool {
        !facebook_tokens(tokens) && tokens.expires_at.is_some_and(|e| e - at < 7 * DAY_MS)
    }

    async fn refresh(&self, tokens: &Tokens) -> Result<Tokens, CallError> {
        let query = pairs(&[("grant_type", "ig_refresh_token".into()), ("access_token", tokens.access.clone())]);
        let got = self.via_login.call(Call::new(Method::Get, format!("https://graph.instagram.com/refresh_access_token?{}", search_string(&query))), "renewing the sign-in").await?;
        let access = got.get("access_token").and_then(|v| str(v));
        let seconds = got.get("expires_in").and_then(num);
        let (Some(access), Some(seconds)) = (access, seconds) else {
            return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} renewed the sign-in without a token.")));
        };
        let at = (self.now)() + (seconds * 1000.0) as i64;
        Ok(Tokens { access: access.to_owned(), refresh: None, expires_at: Some(at), refresh_expires_at: Some(at), extra: None })
    }
}

pub struct Instagram {
    app: AppCredentials,
    deps: AdapterDeps,
    via_login: Route,
    via_facebook: Option<Route>,
    policy: Arc<dyn RefreshPolicy>,
    linked_only: bool,
    facebook_messaging: bool,
}

#[derive(Clone, Default)]
pub struct InstagramOptions {
    pub version: Option<String>,
    pub facebook: Option<AppCredentials>,
    pub facebook_messaging: bool,
}

fn post_id(id: &str, permalink: Option<&str>) -> String {
    match permalink.and_then(|p| PERMALINK.captures(p)) {
        Some(m) => format!("{id}~{}/{}", if &m[1] == "tv" { "p" } else { &m[1] }, &m[2]),
        None => id.to_owned(),
    }
}

impl Instagram {
    fn now(&self) -> i64 {
        (self.deps.now)()
    }

    fn route_of(&self, tokens: &Tokens, reference: &str) -> Result<(Route, String, bool), CallError> {
        if !facebook_tokens(tokens) {
            return Ok((self.via_login.clone(), tokens.access.clone(), false));
        }
        let token = linked_page_token(tokens, reference);
        let Some(via) = &self.via_facebook else {
            return Err(trouble(TroubleKind::Revoked, format!("This server has no Facebook app to post to {LABEL} through. Connect the account with Instagram's own sign-in.")));
        };
        let Some(token) = token else {
            return Err(trouble(TroubleKind::Revoked, format!("The Facebook sign-in here no longer covers this {LABEL} account: link it to a Page and connect the Page again.")));
        };
        Ok((via.clone(), token, true))
    }

    async fn tokens_of(&self, token: &str) -> Result<Tokens, CallError> {
        match self.deps.keeper.tokens(token, self.policy.clone(), true).await? {
            Opened::Ready { tokens, .. } => Ok(tokens),
            Opened::Refreshing => Err(trouble(TroubleKind::Unavailable, "The sign-in is being renewed.")),
        }
    }

    async fn ready(&self, route: &Route, token: &str, container: &str, first: u64) -> Result<(), CallError> {
        let mut wait = first;
        loop {
            pause(wait, None).await.map_err(CallError::Other)?;
            let status = route.get(&format!("/{container}"), token, &[("fields", "status_code,status".into())], "checking the post's media", None).await?;
            let code = status.get("status_code").and_then(|v| str(v));
            if code == Some("FINISHED") || code == Some("PUBLISHED") {
                return Ok(());
            }
            if let Some(code @ ("ERROR" | "EXPIRED")) = code {
                let said = status.get("status").and_then(|v| str(v)).unwrap_or(code);
                return Err(CallError::Trouble(Trouble::new(TroubleKind::Refused, format!("{LABEL} could not take the post's media: {said}.")).with_code(Some(format!("container-{}", code.to_lowercase())))));
            }
            wait = POLL_MS;
        }
    }

    async fn recent_page(&self, route: &Route, token: &str, reference: &str, limit: usize, cursor: Option<String>) -> Result<PostsPage, CallError> {
        let mut query = vec![("fields", "id,caption,permalink,timestamp,like_count,comments_count,media_type,media_product_type".to_owned()), ("limit", limit.to_string())];
        if let Some(cursor) = cursor {
            query.push(("after", cursor));
        }
        let got = route.get(&format!("/{reference}/media"), token, &query, "reading the account's posts", None).await?;
        Ok(PostsPage { items: data(&got), next: graph_next(&got) })
    }

    fn check(&self, version: &Value) -> Value {
        let mut problems = Vec::new();
        let media = version["media"].as_array().cloned().unwrap_or_default();
        let total = media.len();
        if total > 10 {
            problems.push(problem(format!("{LABEL} takes at most 10 items in one post.")));
        }
        let variants = self.deps.variants.is_some();
        for m in &media {
            let name = m["name"].as_str().unwrap_or("");
            let what = if name.is_empty() { "A file" } else { name };
            let bytes = m["bytes"].as_f64();
            if m["kind"].as_str() == Some("image") {
                if !variants && image_type(name, m["url"].as_str().unwrap_or("")) == Some("other") {
                    problems.push(problem(format!("{LABEL} takes JPEG images only; {what} is not one.")));
                }
                if bytes.is_some_and(|b| b > if variants { MAX_SOURCE_BYTES } else { MAX_IMAGE_BYTES as f64 }) {
                    problems.push(problem(format!("{LABEL} takes images up to {} MB; {what} is larger.", if variants { 40 } else { 8 })));
                }
            } else {
                if bytes.is_some_and(|b| b > MAX_VIDEO_BYTES) {
                    problems.push(problem(format!("{LABEL} takes videos up to 1 GB; {what} is larger.")));
                }
                if m["seconds"].as_f64().is_some_and(|s| s < 3.0) {
                    problems.push(problem(format!("{LABEL} takes videos of at least 3 seconds; {what} is shorter.")));
                }
            }
        }
        let text = version["text"].as_str().unwrap_or("");
        let hashtags = HASHTAGS.find_iter(text).count();
        let mentions = MENTIONS.find_iter(text).count();
        if hashtags > 30 {
            problems.push(json!({ "field": "text", "message": format!("{LABEL} takes at most 30 hashtags; this version has {hashtags}.") }));
        }
        if mentions > 20 {
            problems.push(json!({ "field": "text", "message": format!("{LABEL} takes at most 20 mentions; this version has {mentions}.") }));
        }
        let first = media.first().and_then(|m| m["kind"].as_str());
        let shape = Shape { single_image: total == 1 && first == Some("image"), single_video: total == 1 && first == Some("video"), carousel: total > 1 };
        for (key, message) in read_options(version.get("options"), &shape).1 {
            problems.push(json!({ "field": "options", "key": key, "message": message }));
        }
        Value::Array(problems)
    }

    async fn connect(&self, code: &str, context: &Value) -> Result<Value, CallError> {
        let mut c = Call::new(Method::Post, "https://api.instagram.com/oauth/access_token");
        c.form = Some(pairs(&[
            ("client_id", self.app.client_id.clone()),
            ("client_secret", self.app.client_secret.clone()),
            ("grant_type", "authorization_code".into()),
            ("redirect_uri", self.deps.sign_in.redirect_uri(NAME)),
            ("code", HASH_END.replace(code, "").into_owned()),
        ]));
        c.timeout_ms = Some(30_000);
        let exchanged = self.via_login.call(c, "the sign-in").await?;
        let first = match exchanged.get("data") {
            Some(Value::Array(list)) => obj(list.first().unwrap_or(&Value::Null)).clone(),
            _ => exchanged.clone(),
        };
        let Some(short) = first.get("access_token").and_then(|v| str(v)).map(str::to_owned) else {
            return Ok(json!({ "ok": false, "reason": format!("{LABEL} handed back no token.") }));
        };
        let granted: Vec<String> = match first.get("permissions") {
            Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            Some(Value::String(s)) => s.split(',').map(str::to_owned).collect(),
            _ => SCOPES.iter().map(|s| (*s).to_owned()).collect(),
        };
        let query = pairs(&[("grant_type", "ig_exchange_token".into()), ("client_secret", self.app.client_secret.clone()), ("access_token", short)]);
        let mut c = Call::new(Method::Get, format!("https://graph.instagram.com/access_token?{}", search_string(&query)));
        c.timeout_ms = Some(30_000);
        let long = self.via_login.call(c, "the long-lived sign-in").await?;
        let access = long.get("access_token").and_then(|v| str(v)).map(str::to_owned);
        let seconds = long.get("expires_in").and_then(num);
        let (Some(access), Some(seconds)) = (access, seconds) else {
            return Ok(json!({ "ok": false, "reason": format!("{LABEL} handed back no long-lived token.") }));
        };
        let me = self.via_login.get("/me", &access, &[("fields", "user_id,id,username,name".into())], "reading the account's profile", None).await?;
        let reference = match me.get("user_id") {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            Some(n @ Value::Number(_)) => Some(madops_base::z::value_string(n)),
            _ => None,
        }
        .or_else(|| me.get("id").and_then(|v| str(v)).map(str::to_owned));
        let username = me.get("username").and_then(|v| str(v)).map(str::to_owned);
        let (Some(reference), Some(username)) = (reference, username) else {
            return Ok(json!({ "ok": false, "reason": format!("{LABEL} did not say which account signed in.") }));
        };
        let mut rights = vec!["read"];
        if granted.iter().any(|g| g == "instagram_business_content_publish") {
            rights.push("publish");
        }
        let accounts = json!([{ "ref": reference, "name": format!("@{username}") }]);
        if !rights.contains(&"publish") {
            return Ok(json!({ "ok": true, "accounts": accounts, "token": "none", "rights": rights }));
        }
        let at = self.now() + (seconds * 1000.0) as i64;
        let tokens = Tokens { access, refresh: None, expires_at: Some(at), refresh_expires_at: Some(at), extra: None };
        let token = self.deps.keeper.keep(&grant_place(context), KeepInput { network: NAME.into(), subject: reference.clone(), refs: vec![reference], tokens, app: fingerprint(&self.app.client_id) }).await?;
        Ok(json!({ "ok": true, "accounts": accounts, "token": token, "rights": rights }))
    }

    async fn posts(&self, token: &str, reference: &str, since: Option<&str>) -> Result<Value, CallError> {
        let (route, access, _) = self.route_of(&self.tokens_of(token).await?, reference)?;
        let media = paged_posts(
            |cursor| self.recent_page(&route, &access, reference, 20, cursor),
            20,
            |m| m.get("id").and_then(|v| str(v)).map(str::to_owned),
            |m| madops_base::js::date_parse(m.get("timestamp").and_then(|v| str(v)).unwrap_or("")),
            since,
            POST_PAGES,
        )
        .await?;
        let mut out = Vec::new();
        for m in &media.items {
            let Some(id) = m.get("id").and_then(|v| str(v)) else { continue };
            let permalink = m.get("permalink").and_then(|v| str(v));
            let published_at = m.get("timestamp").and_then(|v| str(v)).map_or_else(|| iso_ms(self.now()), str::to_owned);
            let mut figures = Map::new();
            if let Some(likes) = m.get("like_count").and_then(num) {
                figures.insert("likes".into(), js_number_value(likes));
            }
            if let Some(comments) = m.get("comments_count").and_then(num) {
                figures.insert("comments".into(), js_number_value(comments));
            }
            if madops_base::js::date_parse(&published_at).is_some_and(|at| self.now() - at < 30 * DAY_MS) {
                match route.get(&format!("/{id}/insights"), &access, &[("metric", INSIGHTS.join(","))], "reading a post's figures", None).await {
                    Ok(got) => {
                        let mut values: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
                        for entry in data(&got) {
                            let name = entry.get("name").and_then(|v| str(v));
                            let total = obj(entry.get("total_value").unwrap_or(&Value::Null)).get("value").and_then(num);
                            let first = entry.get("values").and_then(Value::as_array).and_then(|v| obj(v.first().unwrap_or(&Value::Null)).get("value").and_then(num));
                            if let (Some(name), Some(value)) = (name, total.or(first)) {
                                values.insert(name.to_owned(), value);
                            }
                        }
                        for (to, from) in [("impressions", "views"), ("reach", "reach"), ("likes", "likes"), ("comments", "comments"), ("shares", "shares"), ("saved", "saved"), ("engagement", "total_interactions")] {
                            if let Some(value) = values.get(from) {
                                figures.insert(to.into(), js_number_value(*value));
                            }
                        }
                    }
                    Err(error) if kind_of(&error) == Some(TroubleKind::Revoked) => return Err(error),
                    Err(_) => {}
                }
            }
            out.push(json!({
                "id": post_id(id, permalink),
                "sentAs": id,
                "text": m.get("caption").and_then(|v| str(v)).unwrap_or(""),
                "url": permalink.unwrap_or("https://www.instagram.com/"),
                "publishedAt": published_at,
                "figures": figures,
            }));
        }
        let mut answer = Map::new();
        answer.insert("ok".into(), json!(true));
        answer.insert("posts".into(), json!(out));
        Ok(with_read_to(answer, &out, media.more))
    }

    async fn revoke(&self, reference: &str) -> Result<(), CallError> {
        let via = self.via_facebook.clone();
        let path = if self.facebook_messaging { "/me/permissions/instagram_content_publish" } else { "/me/permissions" };
        self.deps
            .keeper
            .release(reference, |tokens: Tokens| async move {
                let Some(via) = via.filter(|_| facebook_tokens(&tokens)) else { return Ok(()) };
                let mut c = Call::new(Method::Delete, format!("{}{path}?{}", via.graph, search_string(&pairs(&via.credentials(&tokens.access)))));
                c.timeout_ms = Some(15_000);
                let answer = (via.http)(c).await?;
                if answer.status >= 400 && failure(&answer, "giving back the sign-in").kind != TroubleKind::Revoked {
                    return Err(CallError::Trouble(failure(&answer, "giving back the sign-in")));
                }
                Ok(())
            })
            .await
    }
}

#[async_trait]
impl Provider for Instagram {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        Ok(match method {
            "signIn.authorize" if !self.linked_only => {
                let place = sign_in_place(&arg(&args, 0))?;
                let state = self.deps.sign_in.state(&place, NAME, args.get(1).and_then(Value::as_str), None);
                let mut scopes: Vec<&str> = SCOPES.to_vec();
                if self.app.comments {
                    scopes.push("instagram_business_manage_comments");
                }
                let query = pairs(&[
                    ("client_id", self.app.client_id.clone()),
                    ("redirect_uri", self.deps.sign_in.redirect_uri(NAME)),
                    ("response_type", "code".into()),
                    ("scope", scopes.join(",")),
                    ("state", state),
                ]);
                json!(format!("https://api.instagram.com/oauth/authorize?{}", search_string(&query)))
            }
            "signIn.checkState" if !self.linked_only => check_state(self.deps.sign_in.as_ref(), &args, NAME),
            "check" => self.check(&arg(&args, 0)),
            "connect" => {
                if self.linked_only {
                    return Ok(json!({ "ok": false, "reason": format!("{LABEL} accounts connect here through Facebook: connect the Facebook Page the account is linked to.") }));
                }
                let context = arg(&args, 1);
                if !madops_base::js::truthy(&context) {
                    return Ok(json!({ "ok": false, "reason": format!("Connect {LABEL} through its sign-in link.") }));
                }
                self.connect(&arg_str(&args, 0), &context).await.unwrap_or_else(|error| refusal_of(&error, LABEL))
            }
            "remove" => json!({ "ok": false, "reason": format!("{LABEL} does not let apps delete posts; delete it in the Instagram app.") }),
            "posts" => self.posts(&arg_str(&args, 0), &arg_str(&args, 1), arg_opt(&args, 2).as_deref()).await.unwrap_or_else(|error| refusal_of(&error, LABEL)),
            "postUrl" => {
                let id = arg_str(&args, 1);
                json!(match id.split('~').nth(1) {
                    None => "https://www.instagram.com/".to_owned(),
                    Some(path) => format!("https://www.instagram.com/{path}/"),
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
impl LiveNetwork for Instagram {
    fn facts(&self) -> Value {
        let mut facts = Map::new();
        facts.insert("name".into(), json!(NAME));
        facts.insert("label".into(), json!(LABEL));
        facts.insert("kind".into(), json!("profile"));
        facts.insert("signInUrl".into(), json!("https://api.instagram.com/oauth/authorize"));
        if self.linked_only {
            facts.insert("connectsThrough".into(), json!("Facebook"));
        }
        facts.insert("rules".into(), json!({ "maxText": 2200, "maxImages": 10, "maxVideos": 10, "maxVideoSeconds": 900, "maxBytes": null, "needsMedia": true, "firstComment": self.app.comments }));
        facts.insert("closedToOutsideAgents".into(), json!(false));
        facts.insert("outsideAgentsDraftOnly".into(), json!(false));
        facts.insert("figures".into(), json!(["impressions", "reach", "engagement", "likes", "comments", "shares"]));
        facts.insert("competitors".into(), json!(false));
        let mut methods: Vec<&str> = Vec::new();
        if !self.linked_only {
            methods.extend(["signIn.authorize", "signIn.checkState"]);
        }
        methods.extend(["check", "connect", "remove", "posts", "postUrl", "revoke"]);
        facts.insert("methods".into(), json!(methods));
        Value::Object(facts)
    }

    fn policy(&self) -> Arc<dyn RefreshPolicy> {
        self.policy.clone()
    }

    fn stage_seconds(&self, payload: &Value) -> f64 {
        let media = payload["media"].as_array().cloned().unwrap_or_default();
        let videos = media.iter().filter(|m| m["kind"].as_str() == Some("video")).count();
        if media.len() > 1 {
            15.0 * media.len() as f64
        } else if videos > 0 {
            45.0
        } else {
            10.0
        }
    }

    async fn stage(&self, access: &Access, reference: &str, payload: &Value) -> Result<Value, CallError> {
        let (route, token, _) = self.route_of(&access.renew().await?, reference)?;
        let given = payload["media"].as_array().cloned().unwrap_or_default();
        let images = given.iter().filter(|m| m["kind"].as_str() == Some("image")).count();
        let videos = given.iter().filter(|m| m["kind"].as_str() == Some("video")).count();
        let carousel = given.len() > 1;
        let (opts, problems) = read_options(payload.get("options"), &Shape { single_image: images == 1 && !carousel, single_video: videos == 1 && !carousel, carousel });
        if !problems.is_empty() {
            return Err(trouble(TroubleKind::Refused, problems.iter().map(|(_, m)| m.clone()).collect::<Vec<_>>().join(" ")));
        }
        if given.is_empty() {
            return Err(trouble(TroubleKind::Refused, format!("{LABEL} needs an image or a video.")));
        }
        let limit = route.get(&format!("/{reference}/content_publishing_limit"), &token, &[("fields", "quota_usage,config".into())], "reading the daily posting limit", None).await?;
        let quota = data(&limit).into_iter().next().unwrap_or_default();
        let used = quota.get("quota_usage").and_then(num);
        let total = obj(quota.get("config").unwrap_or(&Value::Null)).get("quota_total").and_then(num);
        if let (Some(used), Some(total)) = (used, total)
            && used >= total
        {
            return Err(CallError::Trouble(
                Trouble::new(TroubleKind::Throttled, format!("{LABEL} allows {} posts a day for this account, and they are used; it goes once the day's count allows.", js_number(total))).with_retry_after(Some(3600)),
            ));
        }
        let media: Vec<Value> = match &self.deps.variants {
            Some(variants) => {
                let place = FilePlace { account_id: access.grant.place.account_id.clone(), sub_account_id: access.grant.place.sub_account_id.clone() };
                futures::future::try_join_all(given.iter().map(|m| {
                    let (variants, place) = (variants.clone(), &place);
                    async move {
                        if m["kind"].as_str() != Some("image") {
                            return Ok(m.clone());
                        }
                        let url = variants.jpeg(place, m["url"].as_str().unwrap_or(""), JpegOptions { max_bytes: MAX_IMAGE_BYTES, keep: Vec::new() }).await?;
                        let mut changed = m.clone();
                        changed["url"] = json!(url);
                        Ok::<Value, CallError>(changed)
                    }
                }))
                .await?
            }
            None => given.clone(),
        };
        let caption = cut(payload["text"].as_str().unwrap_or(""), 2200);
        let mut shared: Vec<(&str, String)> = Vec::new();
        if let Some(collaborators) = &opts.collaborators {
            shared.push(("collaborators", stringify(&json!(collaborators))));
        }
        if let Some(location) = &opts.location_id {
            shared.push(("location_id", location.clone()));
        }
        let tags: Vec<(&str, String)> = opts.user_tags.as_ref().map_or_else(Vec::new, |tags| {
            vec![("user_tags", stringify(&json!(tags.iter().map(|username| json!({ "username": username, "x": 0.5, "y": 0.5 })).collect::<Vec<_>>())))]
        });
        let wait_of = |m: &Value| if m["kind"].as_str() == Some("image") { 3_000 } else { 10_000 };
        if !carousel {
            let Some(item) = media.first() else {
                return Err(trouble(TroubleKind::Refused, format!("{LABEL} needs an image or a video.")));
            };
            let url = item["url"].as_str().unwrap_or("").to_owned();
            let mut form: Vec<(&str, String)>;
            if item["kind"].as_str() == Some("image") {
                form = vec![("image_url", url), ("caption", caption)];
                form.extend(shared.iter().cloned());
                form.extend(tags.iter().cloned());
                if let Some(alt) = &opts.alt_text {
                    form.push(("alt_text", alt.clone()));
                }
            } else {
                form = vec![("media_type", "REELS".into()), ("video_url", url), ("caption", caption)];
                form.extend(shared.iter().cloned());
                form.extend(tags.iter().cloned());
                if let Some(share) = opts.share_to_feed {
                    form.push(("share_to_feed", if share { "true".into() } else { "false".into() }));
                }
                if let Some(cover) = &opts.cover_url {
                    form.push(("cover_url", cover.clone()));
                }
                if let Some(offset) = opts.thumb_offset {
                    form.push(("thumb_offset", js_number(offset)));
                }
                if let Some(audio) = &opts.audio_name {
                    form.push(("audio_name", audio.clone()));
                }
            }
            let made = route.post(&format!("/{reference}/media"), &token, &form, "the post's media", None).await?;
            let Some(container) = made.get("id").and_then(|v| str(v)).map(str::to_owned) else {
                return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} made no container for the post.")));
            };
            self.ready(&route, &token, &container, wait_of(item)).await?;
            return Ok(json!({ "container": container }));
        }
        let mut children = Vec::new();
        for item in &media {
            let url = item["url"].as_str().unwrap_or("").to_owned();
            let form: Vec<(&str, String)> = if item["kind"].as_str() == Some("image") {
                vec![("image_url", url), ("is_carousel_item", "true".into())]
            } else {
                vec![("media_type", "VIDEO".into()), ("video_url", url), ("is_carousel_item", "true".into())]
            };
            let made = route.post(&format!("/{reference}/media"), &token, &form, "a carousel item's media", None).await?;
            let Some(child) = made.get("id").and_then(|v| str(v)).map(str::to_owned) else {
                return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} made no container for a carousel item.")));
            };
            self.ready(&route, &token, &child, wait_of(item)).await?;
            children.push(child);
        }
        let mut form = vec![("media_type", "CAROUSEL".to_owned()), ("children", children.join(",")), ("caption", caption)];
        form.extend(shared.iter().cloned());
        let made = route.post(&format!("/{reference}/media"), &token, &form, "the carousel", None).await?;
        let Some(container) = made.get("id").and_then(|v| str(v)).map(str::to_owned) else {
            return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} made no container for the carousel.")));
        };
        self.ready(&route, &token, &container, 3_000).await?;
        Ok(json!({ "container": container }))
    }

    async fn commit(&self, access: &Access, reference: &str, staged: &Value, _payload: &Value, context: &CommitContext) -> Result<Committed, CallError> {
        let (route, token, _) = self.route_of(&access.tokens, reference)?;
        let container = staged["container"].as_str().unwrap_or("").to_owned();
        let mut state = Map::new();
        state.insert("container".into(), json!(container));
        context.remember(state).await?;
        if !context.may_write() {
            return Ok(not_written());
        }
        let published = match route.post(&format!("/{reference}/media_publish"), &token, &[("creation_id", container)], "publishing the post", Some(10_000)).await {
            Ok(published) => published,
            Err(CallError::Trouble(t)) if EXPIRED.is_match(&t.message) => {
                return Err(CallError::Trouble(Trouble::new(TroubleKind::Unavailable, t.message.clone()).with_code(Some(RESTAGE.into()))));
            }
            Err(error) => return Ok(Committed::of(after_write(&error))),
        };
        let Some(id) = published.get("id").and_then(|v| str(v)).map(str::to_owned) else { return Ok(sent(None)) };
        let permalink = match route.get(&format!("/{id}"), &token, &[("fields", "permalink".into())], "reading the post's link", Some(800)).await {
            Ok(got) => got.get("permalink").and_then(|v| str(v)).map(str::to_owned),
            Err(_) => None,
        };
        Ok(sent(Some(post_id(&id, permalink.as_deref()))))
    }

    fn comments(&self) -> bool {
        self.app.comments
    }

    async fn comment(&self, access: &Access, reference: &str, post: &str, text: &str) -> Result<String, CallError> {
        if !self.app.comments {
            return Err(super::http::plain("network.comment is not a function"));
        }
        if self.route_of(&access.tokens, reference)?.2 {
            return Err(trouble(TroubleKind::Refused, format!("An {LABEL} account connected through Facebook takes no first comment here: connect it with Instagram's own sign-in for that.")));
        }
        let target = post.split('~').next().unwrap_or(post);
        let made = self.via_login.post(&format!("/{target}/comments"), &access.tokens.access, &[("message", cut(text, 2200))], "the first comment", Some(15_000)).await?;
        made.get("id").and_then(|v| str(v)).map(str::to_owned).ok_or_else(|| CallError::Unreached(Unreached::new(format!("{LABEL} named no comment for it."), false)))
    }

    async fn find(&self, access: &Access, reference: &str, state: &Map<String, Value>, payload: Option<&Value>, since: i64) -> Result<Found, CallError> {
        let found: Result<Found, CallError> = async {
            let (route, token, _) = self.route_of(&access.tokens, reference)?;
            let container = state.get("container").and_then(|v| str(v));
            if let Some(container) = container {
                let status = route.get(&format!("/{container}"), &token, &[("fields", "status_code".into())], "checking the post's media", None).await?;
                if status.get("status_code").and_then(|v| str(v)) != Some("PUBLISHED") {
                    return Ok(lookup_found(false));
                }
            }
            let text = payload.map(|p| js_trim(p["text"].as_str().unwrap_or("")));
            for m in self.recent_page(&route, &token, reference, 10, None).await?.items {
                let at = madops_base::js::date_parse(m.get("timestamp").and_then(|v| str(v)).unwrap_or(""));
                let Some(id) = m.get("id").and_then(|v| str(v)) else { continue };
                if !at.is_some_and(|at| at >= since - 60_000) {
                    continue;
                }
                if text.as_ref().is_none_or(|text| js_trim(m.get("caption").and_then(|v| str(v)).unwrap_or("")) == *text) {
                    return Ok(lookup_id(post_id(id, m.get("permalink").and_then(|v| str(v)))));
                }
            }
            Ok(lookup_found(container.is_some()))
        }
        .await;
        quiet_find(found)
    }
}

pub fn instagram(app: AppCredentials, deps: AdapterDeps, options: InstagramOptions) -> Arc<Instagram> {
    let version = options.version.clone().unwrap_or_else(|| "v24.0".into());
    let via_login = Route { graph: format!("https://graph.instagram.com/{version}"), http: super::http::caller_for(deps.network.clone(), &["graph.instagram.com", "api.instagram.com"]), secret: None };
    let via_facebook = options.facebook.as_ref().map(|fb| Route {
        graph: format!("https://graph.facebook.com/{version}"),
        http: super::http::caller_for(deps.network.clone(), &["graph.facebook.com"]),
        secret: Some(fb.client_secret.clone()),
    });
    let linked_only = app.client_id.is_empty() && options.facebook.is_some();
    let policy: Arc<dyn RefreshPolicy> = Arc::new(Policy { via_login: via_login.clone(), now: deps.now.clone() });
    Arc::new(Instagram { app, deps, via_login, via_facebook, policy, linked_only, facebook_messaging: options.facebook_messaging })
}

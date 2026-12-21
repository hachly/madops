// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use base64::Engine;
use madops_base::json::iso_ms;
use madops_base::z::value_string;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::google::{CallFn, GoogleOptions, GoogleSignIn, google_sign_in};
use super::grants::{KeepInput, Opened, RefreshPolicy, Tokens, fingerprint};
use super::http::{Answer, Call, CallError, Caller, Method, Trouble, TroubleKind, cut, kind_of_status, lock_read, num, obj, pairs, refusal_of, retry_after, search_string, str, thrown_of, trouble};
use super::live::{
    Access, AdapterDeps, AppCredentials, CommitContext, Committed, Found, LiveNetwork, PostsPage, RESTAGE, after_write, arg, arg_opt, arg_str, check_state, figures_value, grant_place, lookup_found, lookup_id, not_written,
    paged_posts, quiet_find, sent, sign_in_place, with_read_to,
};
use super::media::{MediaReader, media_reader};
use crate::objects::{js_trim, utf16_len};
use crate::providers::{Provider, Thrown};

const NAME: &str = "youtube";
const LABEL: &str = "YouTube";
const READONLY: &str = "https://www.googleapis.com/auth/youtube.readonly";
const UPLOAD_SCOPE: &str = "https://www.googleapis.com/auth/youtube.upload";
const FORCE_SSL: &str = "https://www.googleapis.com/auth/youtube.force-ssl";
const DATA: &str = "https://www.googleapis.com/youtube/v3";
const UPLOAD: &str = "https://www.googleapis.com/upload/youtube/v3/videos";
const PIECE: usize = 8 * 1024 * 1024;
const QUANTUM: usize = 256 * 1024;
const PRIVACY: [&str; 3] = ["public", "unlisted", "private"];
const MAX_TITLE: usize = 100;
const MAX_TAGS: usize = 500;
const CATEGORIES: [(&str, &str); 15] = [
    ("1", "Film & Animation"),
    ("2", "Autos & Vehicles"),
    ("10", "Music"),
    ("15", "Pets & Animals"),
    ("17", "Sports"),
    ("19", "Travel & Events"),
    ("20", "Gaming"),
    ("22", "People & Blogs"),
    ("23", "Comedy"),
    ("24", "Entertainment"),
    ("25", "News & Politics"),
    ("26", "Howto & Style"),
    ("27", "Education"),
    ("28", "Science & Technology"),
    ("29", "Nonprofits & Activism"),
];

static ANGLE: LazyLock<Regex> = LazyLock::new(|| Regex::new("[<>]").expect("angle"));
static HELD: LazyLock<Regex> = LazyLock::new(|| Regex::new("bytes=0-([0-9]+)").expect("held"));

fn settings() -> Value {
    json!([
        { "key": "title", "label": "Title", "kind": "text", "maxLength": MAX_TITLE, "unset": "The post's first line" },
        { "key": "privacyStatus", "label": "Visibility", "kind": "choice", "choices": [{ "value": "public", "label": "Public" }, { "value": "unlisted", "label": "Unlisted" }, { "value": "private", "label": "Private" }], "unset": "Public" },
        { "key": "categoryId", "label": "Category", "kind": "choice", "choices": CATEGORIES.iter().map(|(value, label)| json!({ "value": value, "label": label })).collect::<Vec<_>>(), "unset": "YouTube's default", "help": "A channel's country may offer fewer; YouTube refuses one it does not." },
        { "key": "madeForKids", "label": "Made for kids", "kind": "switch", "unsetValue": false, "unset": "Not made for kids", "help": "YouTube turns comments off on a video made for kids." },
        { "key": "tags", "label": "Tags", "kind": "text", "maxLength": MAX_TAGS, "unset": "None", "help": "Separate tags with commas." },
        { "key": "notifySubscribers", "label": "Tell subscribers", "kind": "switch", "unsetValue": true, "unset": "Subscribers are told" },
    ])
}

fn title_of(text: &str, options: Option<&Value>) -> String {
    let given = options.and_then(|o| o.get("title")).and_then(Value::as_str).map(js_trim).unwrap_or_default();
    let chosen = if given.is_empty() { js_trim(js_trim(text).split('\n').next().unwrap_or("")) } else { given };
    cut(&chosen, MAX_TITLE)
}

fn cut_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut out = String::new();
    for ch in text.chars() {
        if out.len() + ch.len_utf8() > max {
            break;
        }
        out.push(ch);
    }
    out
}

fn failure(answer: &Answer, what: &str) -> Trouble {
    let body = answer.json();
    let body = obj(&body);
    let raw = body.get("error").cloned().unwrap_or(Value::Null);
    let e = obj(&raw).clone();
    let reason = match &raw {
        Value::String(raw) => raw.clone(),
        _ => e
            .get("errors")
            .and_then(Value::as_array)
            .and_then(|list| obj(list.first().unwrap_or(&Value::Null)).get("reason").and_then(|v| str(v)).map(str::to_owned))
            .or_else(|| e.get("status").and_then(|v| str(v)).map(str::to_owned))
            .unwrap_or_else(|| answer.status.to_string()),
    };
    let said = body.get("error_description").and_then(|v| str(v)).or_else(|| e.get("message").and_then(|v| str(v))).map_or_else(|| format!("answered {}", answer.status), str::to_owned);
    let later = retry_after(answer);
    let made = |kind: TroubleKind, message: String, retry: Option<i64>| Trouble::new(kind, message).with_code(Some(reason.clone())).with_retry_after(retry);
    let r = reason.to_lowercase();
    if r == "invalid_grant" || r == "autherror" || r == "unauthorized" || answer.status == 401 {
        return made(TroubleKind::Revoked, format!("{LABEL} no longer accepts this channel's sign-in ({said}). Connect it again."), later);
    }
    if ["ratelimitexceeded", "userratelimitexceeded"].contains(&r.as_str()) {
        return made(TroubleKind::Throttled, format!("{LABEL}'s rate limit was reached; it goes again later."), Some(later.unwrap_or(60)));
    }
    if ["quotaexceeded", "dailylimitexceeded", "uploadlimitexceeded"].contains(&r.as_str()) {
        return made(TroubleKind::Throttled, format!("{LABEL}'s daily limit was reached; it goes again once it resets."), Some(3600));
    }
    if ["backenderror", "internalerror"].contains(&r.as_str()) || answer.status >= 500 {
        return made(TroubleKind::Unavailable, format!("{LABEL} failed on its side: {said}"), later);
    }
    if r == "videonotfound" || answer.status == 404 {
        return made(TroubleKind::Gone, format!("{LABEL} has no such video."), later);
    }
    if r == "insufficientpermissions" || r == "forbidden" {
        return made(TroubleKind::Refused, format!("{LABEL} does not allow this with the channel's sign-in here: {said}"), later);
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

enum Standing {
    Done(String),
    Held,
    Gone,
}

pub struct YouTube {
    app: AppCredentials,
    deps: AdapterDeps,
    http: Caller,
    google: GoogleSignIn,
    policy: Arc<dyn RefreshPolicy>,
    reader: MediaReader,
    uploads: Mutex<HashMap<String, String>>,
}

fn items_of(body: &Map<String, Value>) -> Vec<Map<String, Value>> {
    body.get("items").and_then(Value::as_array).map(|d| d.iter().map(|x| obj(x).clone()).collect()).unwrap_or_default()
}

fn url_of(id: &str) -> String {
    format!("https://www.youtube.com/watch?v={id}")
}

fn held_of(answer: &Answer) -> usize {
    HELD.captures(answer.headers.get("range").map_or("", String::as_str)).map_or(0, |m| m[1].parse::<usize>().unwrap_or(0) + 1)
}

impl YouTube {
    fn now(&self) -> i64 {
        (self.deps.now)()
    }

    async fn data(&self, path: &str, token: &str, query: &[(&str, String)], what: &str) -> Result<Map<String, Value>, CallError> {
        let mut c = Call::new(Method::Get, format!("{DATA}{path}?{}", search_string(&pairs(query))));
        c.headers = vec![("authorization".into(), format!("Bearer {token}"))];
        answered(&self.http, c, what).await
    }

    async fn access_of(&self, reference: &str) -> Result<String, CallError> {
        match self.deps.keeper.tokens(reference, self.policy.clone(), true).await? {
            Opened::Ready { tokens, .. } => Ok(tokens.access),
            Opened::Refreshing => Err(trouble(TroubleKind::Unavailable, "The sign-in is being renewed.")),
        }
    }

    async fn uploads_of(&self, token: &str, channel: &str) -> Result<Option<String>, CallError> {
        if let Some(known) = lock_read(&self.uploads).get(channel).cloned() {
            return Ok(Some(known));
        }
        let got = self.data("/channels", token, &[("part", "contentDetails".into()), ("id", channel.to_owned())], "reading the channel's uploads").await?;
        let item = items_of(&got).into_iter().next().unwrap_or_default();
        let playlist = obj(obj(item.get("contentDetails").unwrap_or(&Value::Null)).get("relatedPlaylists").unwrap_or(&Value::Null)).get("uploads").and_then(|v| str(v)).map(str::to_owned);
        if let Some(playlist) = &playlist {
            lock_read(&self.uploads).insert(channel.to_owned(), playlist.clone());
        }
        Ok(playlist)
    }

    async fn latest_page(&self, token: &str, playlist: &str, count: usize, page_token: Option<String>) -> Result<PostsPage, CallError> {
        let mut query = vec![("part", "contentDetails".to_owned()), ("playlistId", playlist.to_owned()), ("maxResults", count.to_string())];
        if let Some(page_token) = page_token {
            query.push(("pageToken", page_token));
        }
        let listed = self.data("/playlistItems", token, &query, "reading the channel's videos").await?;
        let next = listed.get("nextPageToken").and_then(|v| str(v)).map(str::to_owned);
        let ids: Vec<String> = listed
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|i| obj(obj(i).get("contentDetails").unwrap_or(&Value::Null)).get("videoId").and_then(|v| str(v)).map(str::to_owned))
            .collect();
        if ids.is_empty() {
            return Ok(PostsPage { items: Vec::new(), next });
        }
        let videos = self
            .data("/videos", token, &[("part", "snippet,statistics,status,processingDetails".into()), ("id", ids.join(",")), ("maxResults", ids.len().to_string())], "reading the channel's videos")
            .await?;
        Ok(PostsPage { items: items_of(&videos), next })
    }

    async fn standing(&self, session: &str, total: f64) -> Result<Standing, CallError> {
        let mut c = Call::new(Method::Put, session);
        c.headers = vec![("content-range".into(), format!("bytes */{}", madops_base::json::js_number(total)))];
        c.bytes = Some(Vec::new());
        c.timeout_ms = Some(15_000);
        let answer = (self.http)(c).await?;
        if answer.status == 200 || answer.status == 201 {
            return Ok(match obj(&answer.json()).get("id").and_then(|v| str(v)) {
                Some(id) => Standing::Done(id.to_owned()),
                None => Standing::Gone,
            });
        }
        if answer.status == 308 {
            return Ok(Standing::Held);
        }
        if answer.status == 404 || answer.status == 410 {
            return Ok(Standing::Gone);
        }
        Err(CallError::Trouble(failure(&answer, "checking the upload")))
    }

    fn check(&self, version: &Value) -> Value {
        let mut problems = Vec::new();
        let text = version["text"].as_str().unwrap_or("");
        let options = version.get("options").filter(|o| !o.is_null());
        let field = |field: &str, key: Option<&str>, message: String| match key {
            Some(key) => json!({ "field": field, "key": key, "message": message }),
            None => json!({ "field": field, "message": message }),
        };
        if title_of(text, options).is_empty() {
            problems.push(field("text", None, format!("{LABEL} needs a title: the post's first line is used.")));
        }
        if ANGLE.is_match(text) {
            problems.push(field("text", None, format!("{LABEL} takes no < or > in a title or description.")));
        }
        if text.len() > 5000 {
            problems.push(field("text", None, format!("{LABEL} takes descriptions up to 5,000 bytes.")));
        }
        let empty = Value::Object(Map::new());
        let o = options.unwrap_or(&empty);
        let privacy = o.get("privacyStatus").filter(|p| !p.is_null());
        if let Some(privacy) = privacy
            && !privacy.as_str().is_some_and(|p| PRIVACY.contains(&p.to_lowercase().as_str()))
        {
            problems.push(field("options", Some("privacyStatus"), format!("{LABEL}'s privacy is one of {}.", PRIVACY.join(", "))));
        }
        let private = privacy.and_then(Value::as_str).is_some_and(|p| p.to_lowercase() == "private");
        match o.get("publishAt") {
            None | Some(Value::Null) => {}
            Some(Value::String(at)) if at.is_empty() => {}
            Some(at) => {
                if !at.as_str().is_some_and(|at| madops_base::js::date_parse(at).is_some()) {
                    problems.push(field("options", Some("publishAt"), format!("{LABEL}'s own publish time is a date and time.")));
                } else if !private {
                    problems.push(field("options", Some("publishAt"), format!("{LABEL} publishes at its own time only a private video; set privacy to private.")));
                }
            }
        }
        for key in ["madeForKids", "notifySubscribers"] {
            if o.get(key).is_some_and(|v| !v.is_null() && !v.is_boolean()) {
                problems.push(field("options", Some(key), format!("{LABEL}'s {key} is true or false.")));
            }
        }
        match o.get("title") {
            None | Some(Value::Null) => {}
            Some(Value::String(title)) if !ANGLE.is_match(title) => {
                let length = js_trim(title).chars().count();
                if length > MAX_TITLE {
                    problems.push(field("options", Some("title"), format!("{LABEL} takes titles up to {MAX_TITLE} characters; this one has {length}.")));
                }
            }
            Some(_) => problems.push(field("options", Some("title"), format!("{LABEL}'s title is text with no < or >."))),
        }
        if o.get("tags").and_then(Value::as_str).is_some_and(|t| utf16_len(t) > MAX_TAGS) {
            problems.push(field("options", Some("tags"), format!("{LABEL} takes tags up to {MAX_TAGS} characters in all.")));
        }
        match o.get("categoryId") {
            None | Some(Value::Null) => {}
            Some(Value::String(c)) if c.is_empty() => {}
            Some(category) => {
                let given = js_trim(&value_string(category));
                if !CATEGORIES.iter().any(|(value, _)| *value == given) {
                    let list = CATEGORIES.iter().map(|(value, label)| format!("{value} ({label})")).collect::<Vec<_>>().join(", ");
                    problems.push(field("options", Some("categoryId"), format!("{LABEL}'s category is one of its own by id: {list}.")));
                }
            }
        }
        if version["firstComment"].as_str().is_some_and(|c| !js_trim(c).is_empty()) {
            if private {
                problems.push(field("firstComment", None, format!("{LABEL} takes no comments on a private video; make it public or unlisted, or leave the first comment out.")));
            } else if o.get("madeForKids") == Some(&json!(true)) {
                problems.push(field("firstComment", None, format!("{LABEL} takes no comments on a video made for kids; leave the first comment out.")));
            }
        }
        Value::Array(problems)
    }

    async fn connect(&self, code: &str, context: &Value) -> Result<Value, CallError> {
        let first = self.google.exchange(code, context["state"].as_str()).await?;
        let channels = self.data("/channels", &first.access, &[("part", "snippet,contentDetails".into()), ("mine", "true".into()), ("maxResults", "50".into())], "reading the account's channels").await?;
        let items = items_of(&channels);
        let accounts: Vec<(String, String)> = items
            .iter()
            .filter_map(|c| {
                let reference = c.get("id").and_then(|v| str(v))?;
                Some((reference.to_owned(), obj(c.get("snippet").unwrap_or(&Value::Null)).get("title").and_then(|v| str(v)).unwrap_or(reference).to_owned()))
            })
            .collect();
        if accounts.is_empty() {
            return Ok(json!({ "ok": false, "reason": format!("This Google account has no {LABEL} channel; make one on YouTube, then connect again.") }));
        }
        let scopes: Vec<&str> = first.extra("scope").unwrap_or("").split(' ').collect();
        let mut rights = Vec::new();
        if scopes.contains(&READONLY) {
            rights.push("read");
        }
        if scopes.contains(&UPLOAD_SCOPE) {
            rights.push("publish");
        }
        let listed: Vec<Value> = accounts.iter().map(|(r, n)| json!({ "ref": r, "name": n })).collect();
        if !rights.contains(&"publish") {
            return Ok(json!({ "ok": true, "accounts": listed, "token": "none", "rights": rights }));
        }
        let mut refs: Vec<String> = accounts.iter().map(|(r, _)| r.clone()).collect();
        let mut sorted = refs.clone();
        sorted.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        let subject = sorted.first().cloned().unwrap_or_default();
        let place = grant_place(context);
        let Some(refresh) = self.google.lasting(&first, &place, &subject).await? else {
            return Ok(json!({ "ok": false, "reason": "Google did not hand back a lasting sign-in. Remove this app's access in the Google account's security settings, then connect again." }));
        };
        let tokens = Tokens { refresh: Some(refresh), ..first };
        let token = self.deps.keeper.keep(&place, KeepInput { network: NAME.into(), subject, refs: std::mem::take(&mut refs), tokens, app: fingerprint(&self.app.client_id) }).await?;
        for c in &items {
            let reference = c.get("id").and_then(|v| str(v));
            let playlist = obj(obj(c.get("contentDetails").unwrap_or(&Value::Null)).get("relatedPlaylists").unwrap_or(&Value::Null)).get("uploads").and_then(|v| str(v));
            if let (Some(reference), Some(playlist)) = (reference, playlist) {
                lock_read(&self.uploads).insert(reference.to_owned(), playlist.to_owned());
            }
        }
        Ok(json!({ "ok": true, "accounts": listed, "token": token, "rights": rights }))
    }

    async fn remove(&self, token: &str, post_id: &str) -> Result<Value, CallError> {
        let access = self.access_of(token).await?;
        let mut c = Call::new(Method::Delete, format!("{DATA}/videos?{}", search_string(&pairs(&[("id", post_id.to_owned())]))));
        c.headers = vec![("authorization".into(), format!("Bearer {access}"))];
        let answer = (self.http)(c).await?;
        if answer.status == 204 || answer.status == 200 {
            return Ok(json!({ "ok": true }));
        }
        let found = failure(&answer, "deleting the video");
        if found.kind == TroubleKind::Refused {
            return Ok(json!({ "ok": false, "reason": format!("{LABEL} does not let this sign-in delete videos; delete it on YouTube.") }));
        }
        Err(CallError::Trouble(found))
    }

    async fn posts(&self, token: &str, reference: &str, since: Option<&str>) -> Result<Value, CallError> {
        let access = self.access_of(token).await?;
        let mut out = Vec::new();
        let mut failed = Vec::new();
        let listed = match self.uploads_of(&access, reference).await? {
            None => super::live::Listed { items: Vec::new(), more: false },
            Some(playlist) => {
                paged_posts(
                    |page_token| self.latest_page(&access, &playlist, 25, page_token),
                    25,
                    |v| v.get("id").and_then(|x| str(x)).map(str::to_owned),
                    |v| madops_base::js::date_parse(obj(v.get("snippet").unwrap_or(&Value::Null)).get("publishedAt").and_then(|x| str(x)).unwrap_or("")),
                    since,
                    2,
                )
                .await?
            }
        };
        for v in &listed.items {
            let Some(id) = v.get("id").and_then(|x| str(x)) else { continue };
            let status = obj(v.get("status").unwrap_or(&Value::Null)).clone();
            let processing = obj(v.get("processingDetails").unwrap_or(&Value::Null)).clone();
            let upload = status.get("uploadStatus").and_then(|x| str(x)).unwrap_or("").to_lowercase();
            let processed = processing.get("processingStatus").and_then(|x| str(x)).unwrap_or("").to_lowercase();
            if ["rejected", "failed", "deleted"].contains(&upload.as_str()) || ["failed", "terminated"].contains(&processed.as_str()) {
                let why = status
                    .get("rejectionReason")
                    .and_then(|x| str(x))
                    .or_else(|| status.get("failureReason").and_then(|x| str(x)))
                    .or_else(|| processing.get("processingFailureReason").and_then(|x| str(x)))
                    .map_or_else(|| upload.clone(), str::to_owned);
                failed.push(json!({ "sentAs": id, "reason": format!("{LABEL} did not keep the video: {why}.") }));
                continue;
            }
            let stats = obj(v.get("statistics").unwrap_or(&Value::Null)).clone();
            let mut figures: Vec<(&str, f64)> = Vec::new();
            for (to, from) in [("impressions", "viewCount"), ("likes", "likeCount"), ("comments", "commentCount")] {
                if let Some(value) = stats.get(from).and_then(num) {
                    figures.push((to, value));
                }
            }
            let snippet = obj(v.get("snippet").unwrap_or(&Value::Null)).clone();
            out.push(json!({
                "id": id,
                "text": snippet.get("description").and_then(|x| str(x)).or_else(|| snippet.get("title").and_then(|x| str(x))).unwrap_or(""),
                "url": url_of(id),
                "publishedAt": snippet.get("publishedAt").and_then(|x| str(x)).map_or_else(|| iso_ms(self.now()), str::to_owned),
                "figures": figures_value(&figures),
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
impl Provider for YouTube {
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
            "remove" => self.remove(&arg_str(&args, 0), &arg_str(&args, 2)).await.unwrap_or_else(|error| refusal_of(&error, LABEL)),
            "posts" => self.posts(&arg_str(&args, 0), &arg_str(&args, 1), arg_opt(&args, 2).as_deref()).await.unwrap_or_else(|error| refusal_of(&error, LABEL)),
            "postUrl" => json!(url_of(&arg_str(&args, 1))),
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
impl LiveNetwork for YouTube {
    fn facts(&self) -> Value {
        json!({
            "name": NAME,
            "label": LABEL,
            "kind": "short-video",
            "signInUrl": "https://accounts.google.com/o/oauth2/v2/auth",
            "rules": { "maxText": 5000, "maxImages": 0, "maxVideos": 1, "maxVideoSeconds": null, "maxBytes": null, "needsMedia": true, "firstComment": self.app.comments },
            "closedToOutsideAgents": false,
            "outsideAgentsDraftOnly": false,
            "keeps": { "refreshDays": 30, "disconnectedDays": 0 },
            "figures": ["impressions", "likes", "comments"],
            "competitors": false,
            "settings": settings(),
            "methods": ["signIn.authorize", "signIn.checkState", "check", "connect", "remove", "posts", "postUrl", "revoke"],
        })
    }

    fn policy(&self) -> Arc<dyn RefreshPolicy> {
        self.policy.clone()
    }

    fn stage_seconds(&self, payload: &Value) -> f64 {
        let media = payload["media"].as_array().cloned().unwrap_or_default();
        let details = payload["details"].as_array().cloned().unwrap_or_default();
        let bytes = details.iter().enumerate().find(|(i, _)| media.get(*i).is_some_and(|m| m["kind"].as_str() == Some("video"))).and_then(|(_, d)| d["bytes"].as_f64());
        match bytes {
            None => 60.0,
            Some(bytes) => (bytes / (4.0 * 1024.0 * 1024.0)).ceil().max(15.0),
        }
    }

    async fn stage(&self, access: &Access, _reference: &str, payload: &Value) -> Result<Value, CallError> {
        let media = payload["media"].as_array().cloned().unwrap_or_default();
        let video = media.iter().find(|m| m["kind"].as_str() == Some("video"));
        let Some(video) = video.filter(|_| media.len() == 1) else {
            return Err(trouble(TroubleKind::Refused, format!("{LABEL} takes exactly one video.")));
        };
        let empty = Value::Object(Map::new());
        let o = payload.get("options").filter(|o| !o.is_null()).unwrap_or(&empty);
        let text = payload["text"].as_str().unwrap_or("");
        let title = title_of(text, Some(o));
        if title.is_empty() {
            return Err(trouble(TroubleKind::Refused, format!("{LABEL} needs a title: the post's first line is used.")));
        }
        if ANGLE.is_match(text) || ANGLE.is_match(&title) {
            return Err(trouble(TroubleKind::Refused, format!("{LABEL} takes no < or > in a title or description.")));
        }
        let asked = o.get("privacyStatus").and_then(Value::as_str).map_or_else(|| "public".to_owned(), str::to_lowercase);
        if !PRIVACY.contains(&asked.as_str()) {
            return Err(trouble(TroubleKind::Refused, format!("{LABEL}'s privacy is one of {}.", PRIVACY.join(", "))));
        }
        let publish_at = o.get("publishAt").and_then(Value::as_str).filter(|p| !p.is_empty());
        let mut publish_iso = None;
        if let Some(publish_at) = publish_at {
            let at = madops_base::js::date_parse(publish_at);
            if !at.is_some_and(|at| at > self.now()) {
                return Err(trouble(TroubleKind::Refused, format!("{LABEL}'s own publish time must be in the future.")));
            }
            if asked != "private" {
                return Err(trouble(TroubleKind::Refused, format!("{LABEL} publishes at its own time only a private video; set privacy to private.")));
            }
            publish_iso = at.map(iso_ms);
        }
        let tags: Vec<String> = match o.get("tags") {
            Some(Value::String(t)) => t.split(',').map(str::to_owned).collect::<Vec<_>>(),
            Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            _ => Vec::new(),
        }
        .into_iter()
        .filter(|t| !js_trim(t).is_empty())
        .map(|t| js_trim(&t))
        .collect();
        let category = match o.get("categoryId") {
            Some(c @ (Value::String(_) | Value::Number(_))) => Some(js_trim(&value_string(c))).filter(|c| !c.is_empty()),
            _ => None,
        };
        let file = self.reader.measure(video["url"].as_str().unwrap_or(""), None).await?;
        let content_type = if file.content_type.starts_with("video/") { file.content_type.split(';').next().unwrap_or("video/*").to_owned() } else { "video/*".to_owned() };
        let token = access.renew().await?.access;
        let mut snippet = Map::new();
        snippet.insert("title".into(), json!(title));
        snippet.insert("description".into(), json!(cut_bytes(text, 5000)));
        if !tags.is_empty() {
            snippet.insert("tags".into(), json!(tags));
        }
        if let Some(category) = category {
            snippet.insert("categoryId".into(), json!(category));
        }
        let mut status = Map::new();
        status.insert("privacyStatus".into(), json!(asked));
        status.insert("selfDeclaredMadeForKids".into(), json!(o.get("madeForKids") == Some(&json!(true))));
        if let Some(publish_iso) = publish_iso {
            status.insert("publishAt".into(), json!(publish_iso));
        }
        let query = pairs(&[("uploadType", "resumable".into()), ("part", "snippet,status".into()), ("notifySubscribers", if o.get("notifySubscribers") == Some(&json!(false)) { "false".into() } else { "true".into() })]);
        let mut c = Call::new(Method::Post, format!("{UPLOAD}?{}", search_string(&query)));
        c.headers = vec![("authorization".into(), format!("Bearer {token}")), ("x-upload-content-length".into(), file.total.to_string()), ("x-upload-content-type".into(), content_type.clone())];
        c.json = Some(json!({ "snippet": snippet, "status": status }));
        c.timeout_ms = Some(30_000);
        let init = (self.http)(c).await?;
        if init.status != 200 {
            return Err(CallError::Trouble(failure(&init, "starting the upload")));
        }
        let Some(session) = init.headers.get("location").filter(|s| s.starts_with("https://www.googleapis.com/")).cloned() else {
            return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} gave no upload address.")));
        };
        let tail = if file.total % QUANTUM == 0 { QUANTUM.min(file.total) } else { file.total % QUANTUM };
        let offset = file.total - tail;
        let mut at = 0;
        while at < offset {
            let end = offset.min(at + PIECE);
            let bytes = self.reader.part(&file, at, end).await?;
            let mut c = Call::new(Method::Put, session.clone());
            c.headers = vec![("content-range".into(), format!("bytes {at}-{}/{}", end - 1, file.total)), ("content-type".into(), content_type.clone())];
            c.bytes = Some(bytes);
            c.timeout_ms = Some(300_000);
            let sent = (self.http)(c).await?;
            if sent.status == 308 {
                at = held_of(&sent);
            } else if sent.status == 200 || sent.status == 201 {
                return Err(trouble(TroubleKind::Refused, format!("{LABEL} finished the upload early; the video may need checking on YouTube.")));
            } else {
                return Err(CallError::Trouble(failure(&sent, "uploading the video")));
            }
        }
        let last = self.reader.part(&file, offset, file.total).await?;
        Ok(json!({ "session": session, "total": file.total, "offset": offset, "last": base64::engine::general_purpose::STANDARD.encode(last), "contentType": content_type }))
    }

    async fn commit(&self, _access: &Access, _reference: &str, staged: &Value, _payload: &Value, context: &CommitContext) -> Result<Committed, CallError> {
        let session = staged["session"].as_str().unwrap_or("").to_owned();
        let total = staged["total"].as_u64().unwrap_or(0);
        let offset = staged["offset"].as_u64().unwrap_or(0);
        let mut state = Map::new();
        state.insert("session".into(), json!(session));
        state.insert("total".into(), json!(total));
        context.remember(state).await?;
        if !context.may_write() {
            return Ok(not_written());
        }
        let last = base64::engine::general_purpose::STANDARD.decode(staged["last"].as_str().unwrap_or("")).unwrap_or_default();
        let mut c = Call::new(Method::Put, session);
        c.headers = vec![("content-range".into(), format!("bytes {offset}-{}/{total}", total as i64 - 1)), ("content-type".into(), staged["contentType"].as_str().unwrap_or("").to_owned())];
        c.bytes = Some(last);
        c.timeout_ms = Some(10_000);
        let answer = match (self.http)(c).await {
            Ok(answer) => answer,
            Err(error) => return Ok(Committed::of(after_write(&error))),
        };
        if answer.status == 200 || answer.status == 201 {
            return Ok(sent(obj(&answer.json()).get("id").and_then(|v| str(v)).map(str::to_owned)));
        }
        if [308, 404, 410].contains(&answer.status) {
            return Err(CallError::Trouble(Trouble::new(TroubleKind::Unavailable, format!("{LABEL}'s upload had to start again.")).with_code(Some(RESTAGE.into()))));
        }
        Ok(Committed::of(after_write(&CallError::Trouble(failure(&answer, "publishing the video")))))
    }

    fn comments(&self) -> bool {
        self.app.comments
    }

    async fn comment(&self, access: &Access, _reference: &str, post_id: &str, text: &str) -> Result<String, CallError> {
        if !self.app.comments {
            return Err(super::http::plain("network.comment is not a function"));
        }
        let mut c = Call::new(Method::Post, format!("{DATA}/commentThreads?part=snippet"));
        c.headers = vec![("authorization".into(), format!("Bearer {}", access.tokens.access))];
        c.json = Some(json!({ "snippet": { "videoId": post_id, "topLevelComment": { "snippet": { "textOriginal": cut(text, 10_000) } } } }));
        c.timeout_ms = Some(15_000);
        let made = answered(&self.http, c, "the first comment").await?;
        made.get("id").and_then(|v| str(v)).map(str::to_owned).ok_or_else(|| trouble(TroubleKind::Unavailable, format!("{LABEL} kept no comment.")))
    }

    async fn find(&self, access: &Access, reference: &str, state: &Map<String, Value>, payload: Option<&Value>, since: i64) -> Result<Found, CallError> {
        let found: Result<Found, CallError> = async {
            let session = state.get("session").and_then(|v| str(v));
            let total = state.get("total").and_then(num);
            if let (Some(session), Some(total)) = (session, total) {
                match self.standing(session, total).await? {
                    Standing::Done(id) => return Ok(lookup_id(id)),
                    Standing::Held => return Ok(lookup_found(false)),
                    Standing::Gone => {}
                }
            }
            let text = payload.map(|p| js_trim(p["text"].as_str().unwrap_or("")));
            let items = match self.uploads_of(&access.tokens.access, reference).await? {
                None => Vec::new(),
                Some(playlist) => self.latest_page(&access.tokens.access, &playlist, 10, None).await?.items,
            };
            for v in items {
                let snippet = obj(v.get("snippet").unwrap_or(&Value::Null)).clone();
                let at = madops_base::js::date_parse(snippet.get("publishedAt").and_then(|x| str(x)).unwrap_or(""));
                let Some(id) = v.get("id").and_then(|x| str(x)) else { continue };
                if !at.is_some_and(|at| at >= since - 60_000) {
                    continue;
                }
                if text.as_ref().is_none_or(|text| js_trim(snippet.get("description").and_then(|x| str(x)).unwrap_or("")) == js_trim(&cut_bytes(text, 5000))) {
                    return Ok(lookup_id(id.to_owned()));
                }
            }
            Ok(lookup_found(false))
        }
        .await;
        quiet_find(found)
    }
}

pub fn youtube(app: AppCredentials, deps: AdapterDeps) -> Arc<YouTube> {
    let http = super::http::caller_for(deps.network.clone(), &["oauth2.googleapis.com", "www.googleapis.com"]);
    let call_http = http.clone();
    let call: CallFn = Arc::new(move |c: Call, what: String| {
        let http = call_http.clone();
        Box::pin(async move { answered(&http, c, &what).await })
    });
    let mut scopes = vec![READONLY.to_owned(), UPLOAD_SCOPE.to_owned()];
    if app.comments {
        scopes.push(FORCE_SSL.to_owned());
    }
    let google = google_sign_in(GoogleOptions {
        app: app.clone(),
        name: NAME.into(),
        label: LABEL.into(),
        scopes,
        sign_in: deps.sign_in.clone(),
        keeper: deps.keeper.clone(),
        now: deps.now.clone(),
        call,
        http: http.clone(),
    });
    let policy = google.policy();
    let reader = media_reader(deps.network.clone(), None);
    Arc::new(YouTube { app, deps, http, google, policy, reader, uploads: Mutex::new(HashMap::new()) })
}

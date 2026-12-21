// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::js::encode_uri_component;
use madops_base::json::{iso_ms, js_number};
use regex::Regex;
use serde_json::{Map, Value, json};

use super::grants::{KeepInput, Opened, RefreshPolicy, Tokens, fingerprint};
use super::http::{Answer, Call, CallError, Caller, Method, Trouble, TroubleKind, Unreached, cut, kind_of, kind_of_status, num, obj, pairs, pause, plain, refusal_of, retry_after, search_string, str, thrown_of, trouble};
use super::live::{
    Access, AdapterDeps, AppCredentials, CommitContext, Committed, Found, LiveNetwork, POST_PAGES, PostsPage, after_write, arg, arg_opt, arg_str, check_state, figures_value, grant_place, lookup_found, lookup_id,
    lookup_unknown, not_written, paged_posts, problem, quiet_find, sent, sign_in_place, with_read_to,
};
use super::media::{MediaReader, media_reader};
use crate::objects::js_trim;
use crate::providers::{Provider, Thrown};

const DAY_MS: i64 = 86_400_000;
const MAX_TEXT: usize = 3000;
const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
const MAX_VIDEO_BYTES: usize = 500 * 1024 * 1024;
const REST: &str = "https://api.linkedin.com/rest";

static RESERVED: LazyLock<Regex> = LazyLock::new(|| Regex::new("[\\\\|{}@\\[\\]()<>#*_~]").expect("reserved"));
static HASHTAG: LazyLock<Regex> = LazyLock::new(|| Regex::new("(^|[^\\p{L}\\p{N}_&])#([\\p{L}\\p{N}_]+)").expect("hashtag"));
static DUPLICATE: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)duplicate").expect("duplicate"));
static GRANT_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new("[ ,]+").expect("split"));
static ORGANIZATION: LazyLock<Regex> = LazyLock::new(|| Regex::new("^urn:li:organization:([0-9]+)$").expect("organization"));
static PERSON: LazyLock<Regex> = LazyLock::new(|| Regex::new("^urn:li:person:").expect("person"));

fn escaped(text: &str) -> String {
    RESERVED.replace_all(text, |c: &regex::Captures| format!("\\{}", &c[0])).into_owned()
}

pub fn commentary_of(text: &str) -> String {
    let mut parts = String::new();
    let mut at = 0;
    for m in HASHTAG.captures_iter(text) {
        let start = m.get(1).map_or(0, |g| g.end());
        let tag = m.get(2).map_or("", |g| g.as_str());
        parts.push_str(&escaped(&text[at..start]));
        parts.push_str(&format!("{{hashtag|\\#|{tag}}}"));
        at = start + 1 + tag.len();
    }
    parts.push_str(&escaped(&text[at..]));
    parts
}

#[derive(Clone)]
pub struct LinkedInOptions {
    pub pages: bool,
    pub version: Option<String>,
}

struct Core {
    http: Caller,
    label: &'static str,
    version: String,
    now: super::live::Now,
}

struct Got {
    body: Map<String, Value>,
    answer: Answer,
}

impl Core {
    fn failure(&self, answer: &Answer, what: &str) -> Trouble {
        let label = self.label;
        let body = answer.json();
        let body = obj(&body);
        let code = body
            .get("code")
            .and_then(|v| str(v))
            .or_else(|| body.get("error").and_then(|v| str(v)))
            .map(str::to_owned)
            .or_else(|| body.get("serviceErrorCode").and_then(num).map(js_number));
        let said = body.get("message").and_then(|v| str(v)).or_else(|| body.get("error_description").and_then(|v| str(v))).map_or_else(|| format!("answered {}", answer.status), str::to_owned);
        let coded = code.clone().unwrap_or_else(|| answer.status.to_string());
        let later = retry_after(answer);
        let made = |kind: TroubleKind, message: String, retry: Option<i64>| Trouble::new(kind, message).with_code(Some(coded.clone())).with_retry_after(retry);
        if answer.status == 401 || matches!(code.as_deref(), Some("invalid_grant" | "REVOKED_ACCESS_TOKEN" | "EXPIRED_ACCESS_TOKEN")) {
            return made(TroubleKind::Revoked, format!("{label} no longer accepts this sign-in ({said}). Connect it again."), later);
        }
        if answer.status == 429 {
            return made(TroubleKind::Throttled, format!("{label}'s daily limit was reached; it goes again later."), Some(later.unwrap_or(3600)));
        }
        if answer.status == 422 && DUPLICATE.is_match(&said) {
            return made(TroubleKind::Refused, format!("{label} refused the post as a duplicate of a recent one."), later);
        }
        if answer.status == 403 {
            return made(TroubleKind::Refused, format!("{label} does not allow this with the sign-in here ({said})."), later);
        }
        if answer.status >= 500 {
            return made(TroubleKind::Unavailable, format!("{label} failed on its side: {said}"), later);
        }
        made(kind_of_status(answer.status), format!("{label} refused {what}: {said}"), later)
    }

    async fn call(&self, c: Call, what: &str) -> Result<Got, CallError> {
        let answer = (self.http)(c).await?;
        if (200..300).contains(&answer.status) {
            return Ok(Got { body: obj(&answer.json()).clone(), answer });
        }
        Err(CallError::Trouble(self.failure(&answer, what)))
    }

    async fn rest(&self, method: Method, path: &str, token: &str, what: &str, more: impl FnOnce(&mut Call)) -> Result<Got, CallError> {
        let mut c = Call::new(method, format!("{REST}{path}"));
        more(&mut c);
        let mut headers = vec![
            ("authorization".to_owned(), format!("Bearer {token}")),
            ("linkedin-version".to_owned(), self.version.clone()),
            ("x-restli-protocol-version".to_owned(), "2.0.0".to_owned()),
        ];
        for (key, value) in std::mem::take(&mut c.headers) {
            headers.retain(|(k, _)| *k != key);
            headers.push((key, value));
        }
        c.headers = headers;
        self.call(c, what).await
    }

    fn tokens_from(&self, body: &Map<String, Value>, previous: Option<String>) -> Result<Tokens, CallError> {
        let access = body.get("access_token").and_then(|v| str(v));
        let seconds = body.get("expires_in").and_then(num);
        let (Some(access), Some(seconds)) = (access, seconds) else {
            return Err(trouble(TroubleKind::Unavailable, format!("{} handed back an incomplete sign-in.", self.label)));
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
}

struct Policy {
    core: Arc<Core>,
    app: AppCredentials,
}

#[async_trait]
impl RefreshPolicy for Policy {
    fn label(&self) -> String {
        self.core.label.into()
    }

    fn app(&self) -> Option<String> {
        Some(fingerprint(&self.app.client_id))
    }

    fn due(&self, tokens: &Tokens, at: i64) -> bool {
        tokens.refresh.is_some() && tokens.expires_at.is_some_and(|e| e - at < 7 * DAY_MS)
    }

    async fn refresh(&self, tokens: &Tokens) -> Result<Tokens, CallError> {
        let Some(refresh) = tokens.refresh.clone() else {
            return Err(trouble(TroubleKind::Revoked, format!("{}'s sign-in can no longer be renewed. Connect it again.", self.core.label)));
        };
        let mut c = Call::new(Method::Post, "https://www.linkedin.com/oauth/v2/accessToken");
        c.form = Some(pairs(&[("grant_type", "refresh_token".into()), ("refresh_token", refresh.clone()), ("client_id", self.app.client_id.clone()), ("client_secret", self.app.client_secret.clone())]));
        c.timeout_ms = Some(20_000);
        let got = self.core.call(c, "renewing the sign-in").await?;
        self.core.tokens_from(&got.body, Some(refresh))
    }
}

pub struct LinkedIn {
    app: AppCredentials,
    deps: AdapterDeps,
    pages: bool,
    name: &'static str,
    label: &'static str,
    core: Arc<Core>,
    policy: Arc<dyn RefreshPolicy>,
    reader: MediaReader,
}

fn url_of(urn: &str) -> String {
    format!("https://www.linkedin.com/feed/update/{urn}/")
}

fn elements(body: &Map<String, Value>) -> Vec<Map<String, Value>> {
    body.get("elements").and_then(Value::as_array).map(|d| d.iter().map(|x| obj(x).clone()).collect()).unwrap_or_default()
}

impl LinkedIn {
    fn now(&self) -> i64 {
        (self.deps.now)()
    }

    fn author(&self, reference: &str) -> String {
        if self.pages { format!("urn:li:organization:{reference}") } else { format!("urn:li:person:{reference}") }
    }

    fn scopes(&self) -> &'static [&'static str] {
        if self.pages { &["rw_organization_admin", "w_organization_social", "r_organization_social"] } else { &["openid", "profile", "w_member_social"] }
    }

    async fn tokens_of(&self, reference: &str) -> Result<Tokens, CallError> {
        match self.deps.keeper.tokens(reference, self.policy.clone(), true).await? {
            Opened::Ready { tokens, .. } => Ok(tokens),
            Opened::Refreshing => Err(trouble(TroubleKind::Unavailable, "The sign-in is being renewed.")),
        }
    }

    async fn available(&self, token: &str, urn: &str, video: bool) -> Result<(), CallError> {
        let what = if video { "video" } else { "image" };
        let mut wait = if video { 5_000 } else { 1_000 };
        loop {
            pause(wait, None).await.map_err(CallError::Other)?;
            let got = self.core.rest(Method::Get, &format!("/{what}s/{}", encode_uri_component(urn)), token, &format!("checking the post's {what}"), |_| {}).await?;
            let status = got.body.get("status").and_then(|v| str(v));
            if status == Some("AVAILABLE") {
                return Ok(());
            }
            if matches!(status, Some("PROCESSING_FAILED" | "WAITING_UPLOAD_FAILED")) {
                let reason = got.body.get("processingFailureReason").and_then(|v| str(v));
                return Err(trouble(TroubleKind::Refused, format!("{} could not take the post's {what}{}", self.label, reason.map_or_else(|| ".".to_owned(), |r| format!(": {r}")))));
            }
            wait = if video { 10_000 } else { 3_000 };
        }
    }

    fn upload_url(&self, value: Option<&Value>) -> Result<String, CallError> {
        let Some(url) = value.and_then(|v| str(v)) else {
            return Err(trouble(TroubleKind::Unavailable, format!("{} gave an upload address we do not send to.", self.label)));
        };
        let Some(parsed) = madops_base::front::start::whatwg_url(url) else {
            return Err(plain(format!("Invalid URL: {url}")));
        };
        if !["www.linkedin.com", "api.linkedin.com"].contains(&parsed.hostname.as_str()) {
            return Err(trouble(TroubleKind::Unavailable, format!("{} gave an upload address we do not send to.", self.label)));
        }
        Ok(url.to_owned())
    }

    async fn upload_image(&self, token: &str, reference: &str, url: &str) -> Result<String, CallError> {
        let author = self.author(reference);
        let got = self.core.rest(Method::Post, "/images?action=initializeUpload", token, "starting an image's upload", |c| c.json = Some(json!({ "initializeUploadRequest": { "owner": author } }))).await?;
        let value = obj(got.body.get("value").unwrap_or(&Value::Null)).clone();
        let Some(urn) = value.get("image").and_then(|v| str(v)).map(str::to_owned) else {
            return Err(trouble(TroubleKind::Unavailable, format!("{} gave no image to upload into.", self.label)));
        };
        let file = self.reader.whole(url, MAX_IMAGE_BYTES, Some("An image's address")).await?;
        let mut c = Call::new(Method::Put, self.upload_url(value.get("uploadUrl"))?);
        c.headers = vec![("authorization".into(), format!("Bearer {token}")), ("content-type".into(), file.content_type.clone())];
        c.bytes = Some(file.bytes.to_vec());
        c.timeout_ms = Some(120_000);
        let sent = (self.core.http)(c).await?;
        if !(200..300).contains(&sent.status) {
            return Err(CallError::Trouble(self.core.failure(&sent, "uploading an image")));
        }
        self.available(token, &urn, false).await?;
        Ok(urn)
    }

    async fn upload_video(&self, token: &str, reference: &str, url: &str) -> Result<String, CallError> {
        let file = self.reader.measure(url, None).await?;
        if file.total > MAX_VIDEO_BYTES {
            return Err(trouble(TroubleKind::Refused, format!("{} takes videos up to 500 MB.", self.label)));
        }
        let author = self.author(reference);
        let total = file.total;
        let got = self
            .core
            .rest(Method::Post, "/videos?action=initializeUpload", token, "starting the video's upload", |c| {
                c.json = Some(json!({ "initializeUploadRequest": { "owner": author, "fileSizeBytes": total, "uploadCaptions": false, "uploadThumbnail": false } }));
            })
            .await?;
        let value = obj(got.body.get("value").unwrap_or(&Value::Null)).clone();
        let Some(urn) = value.get("video").and_then(|v| str(v)).map(str::to_owned) else {
            return Err(trouble(TroubleKind::Unavailable, format!("{} gave no video to upload into.", self.label)));
        };
        let mut etags: Vec<String> = Vec::new();
        for instruction in value.get("uploadInstructions").and_then(Value::as_array).cloned().unwrap_or_default() {
            let instruction = obj(&instruction).clone();
            let first = instruction.get("firstByte").and_then(num);
            let last = instruction.get("lastByte").and_then(num);
            let (Some(first), Some(last)) = (first, last) else {
                return Err(trouble(TroubleKind::Unavailable, format!("{} named a part of the video that does not exist.", self.label)));
            };
            if last < first || last >= total as f64 {
                return Err(trouble(TroubleKind::Unavailable, format!("{} named a part of the video that does not exist.", self.label)));
            }
            let bytes = self.reader.part(&file, first as usize, last as usize + 1).await?;
            let mut c = Call::new(Method::Put, self.upload_url(instruction.get("uploadUrl"))?);
            c.headers = vec![("content-type".into(), "application/octet-stream".into())];
            c.bytes = Some(bytes);
            c.timeout_ms = Some(300_000);
            let sent = (self.core.http)(c).await?;
            if !(200..300).contains(&sent.status) {
                return Err(CallError::Trouble(self.core.failure(&sent, "uploading the video")));
            }
            let Some(etag) = sent.headers.get("etag") else {
                return Err(trouble(TroubleKind::Unavailable, format!("{} did not confirm a part of the video.", self.label)));
            };
            etags.push(etag.clone());
        }
        if etags.is_empty() {
            return Err(trouble(TroubleKind::Unavailable, format!("{} named no part of the video to upload.", self.label)));
        }
        let upload_token = value.get("uploadToken").and_then(|v| str(v)).unwrap_or("").to_owned();
        let finalize = json!({ "finalizeUploadRequest": { "video": urn, "uploadToken": upload_token, "uploadedPartIds": etags } });
        self.core.rest(Method::Post, "/videos?action=finalizeUpload", token, "finishing the video's upload", |c| c.json = Some(finalize)).await?;
        self.available(token, &urn, true).await?;
        Ok(urn)
    }

    async fn recent_page(&self, token: &str, reference: &str, count: usize, start: Option<String>) -> Result<PostsPage, CallError> {
        let from = start.map_or(0.0, |s| crate::objects::number(&json!(s)));
        let query = pairs(&[("author", self.author(reference)), ("q", "author".into()), ("count", count.to_string()), ("start", js_number(from)), ("sortBy", "LAST_MODIFIED".into())]);
        let got = self.core.rest(Method::Get, &format!("/posts?{}", search_string(&query)), token, "reading the Page's posts", |c| c.headers = vec![("x-restli-method".into(), "FINDER".into())]).await?;
        let items = elements(&got.body);
        let next = if items.len() < count { None } else { Some(js_number(from + count as f64)) };
        Ok(PostsPage { items, next })
    }

    fn check(&self, version: &Value) -> Value {
        let label = self.label;
        let mut problems = Vec::new();
        let media = version["media"].as_array().cloned().unwrap_or_default();
        let videos = media.iter().filter(|m| m["kind"].as_str() == Some("video")).count();
        if videos > 0 && media.len() > 1 {
            problems.push(problem(format!("{label} takes images or one video in a post, not both.")));
        }
        for m in &media {
            let name = m["name"].as_str().unwrap_or("");
            let what = if name.is_empty() { "A file" } else { name };
            let kind = m["kind"].as_str().unwrap_or("");
            let bytes = m["bytes"].as_f64();
            if kind == "image" && bytes.is_some_and(|b| b > MAX_IMAGE_BYTES as f64) {
                problems.push(problem(format!("{label} takes images up to 10 MB here; {what} is larger.")));
            }
            if kind == "video" && bytes.is_some_and(|b| b > MAX_VIDEO_BYTES as f64) {
                problems.push(problem(format!("{label} takes videos up to 500 MB; {what} is larger.")));
            }
            if kind == "video" && m["seconds"].as_f64().is_some_and(|s| s < 3.0) {
                problems.push(problem(format!("{label} takes videos of at least 3 seconds; {what} is shorter.")));
            }
        }
        if version["firstComment"].as_str().is_some_and(|c| c.chars().count() > 1250) {
            problems.push(json!({ "field": "firstComment", "message": format!("{label} takes comments up to 1,250 characters.") }));
        }
        Value::Array(problems)
    }

    async fn connect(&self, code: &str, context: &Value) -> Result<Value, CallError> {
        let label = self.label;
        let mut c = Call::new(Method::Post, "https://www.linkedin.com/oauth/v2/accessToken");
        c.form = Some(pairs(&[
            ("grant_type", "authorization_code".into()),
            ("code", code.to_owned()),
            ("redirect_uri", self.deps.sign_in.redirect_uri(self.name)),
            ("client_id", self.app.client_id.clone()),
            ("client_secret", self.app.client_secret.clone()),
        ]));
        c.timeout_ms = Some(30_000);
        let got = self.core.call(c, "the sign-in").await?;
        let tokens = self.core.tokens_from(&got.body, None)?;
        let granted: Vec<String> = GRANT_SPLIT.split(tokens.extra("scope").unwrap_or("")).filter(|s| !s.is_empty()).map(str::to_owned).collect();
        let publish_scope = if self.pages { "w_organization_social" } else { "w_member_social" };
        let mut rights = vec!["read"];
        if granted.is_empty() || granted.iter().any(|g| g == publish_scope) {
            rights.push("publish");
        }
        let subject: String;
        let mut accounts: Vec<(String, String)> = Vec::new();
        if self.pages {
            let query = pairs(&[("q", "roleAssignee".into()), ("role", "ADMINISTRATOR".into()), ("state", "APPROVED".into()), ("count", "100".into())]);
            let acls = self.core.rest(Method::Get, &format!("/organizationAcls?{}", search_string(&query)), &tokens.access, "reading the Pages this member runs", |_| {}).await?;
            let list = elements(&acls.body);
            subject = list.first().and_then(|e| e.get("roleAssignee")).and_then(|v| str(v)).map_or_else(String::new, |s| PERSON.replace(s, "").into_owned());
            for element in &list {
                let organization = element.get("organization").and_then(|v| str(v)).unwrap_or("");
                let Some(id) = ORGANIZATION.captures(organization).map(|m| m[1].to_owned()) else { continue };
                if accounts.iter().any(|(r, _)| *r == id) {
                    continue;
                }
                let org = self.core.rest(Method::Get, &format!("/organizations/{id}"), &tokens.access, "reading a Page's name", |_| {}).await?;
                let name = org.body.get("localizedName").and_then(|v| str(v)).map_or_else(|| format!("Page {id}"), str::to_owned);
                accounts.push((id, name));
            }
            if accounts.is_empty() || subject.is_empty() {
                return Ok(json!({ "ok": false, "reason": "This member runs no LinkedIn Page as an administrator." }));
            }
        } else {
            let mut c = Call::new(Method::Get, "https://api.linkedin.com/v2/userinfo");
            c.headers = vec![("authorization".into(), format!("Bearer {}", tokens.access))];
            let me = self.core.call(c, "reading who signed in").await?;
            let Some(sub) = me.body.get("sub").and_then(|v| str(v)).map(str::to_owned) else {
                return Ok(json!({ "ok": false, "reason": format!("{label} did not say who signed in.") }));
            };
            accounts.push((sub.clone(), me.body.get("name").and_then(|v| str(v)).unwrap_or(label).to_owned()));
            subject = sub;
        }
        let listed: Vec<Value> = accounts.iter().map(|(r, n)| json!({ "ref": r, "name": n })).collect();
        if !rights.contains(&"publish") {
            return Ok(json!({ "ok": true, "accounts": listed, "token": "none", "rights": rights }));
        }
        let token = self
            .deps
            .keeper
            .keep(&grant_place(context), KeepInput { network: self.name.into(), subject, refs: accounts.iter().map(|(r, _)| r.clone()).collect(), tokens, app: fingerprint(&self.app.client_id) })
            .await?;
        Ok(json!({ "ok": true, "accounts": listed, "token": token, "rights": rights }))
    }

    async fn posts(&self, token: &str, reference: &str, since: Option<&str>) -> Result<Value, CallError> {
        let access = self.tokens_of(token).await?.access;
        let time_of = |p: &Map<String, Value>| p.get("publishedAt").and_then(num).or_else(|| p.get("createdAt").and_then(num)).map(|n| n as i64);
        let listed = paged_posts(|start| self.recent_page(&access, reference, 20, start), 20, |p| p.get("id").and_then(|v| str(v)).map(str::to_owned), time_of, since, POST_PAGES).await?;
        let mut out = Vec::new();
        for p in &listed.items {
            let Some(id) = p.get("id").and_then(|v| str(v)) else { continue };
            if p.get("lifecycleState").and_then(|v| str(v)).unwrap_or("PUBLISHED") != "PUBLISHED" {
                continue;
            }
            let at = time_of(p).unwrap_or_else(|| self.now());
            let mut figures: Vec<(&str, f64)> = Vec::new();
            if self.now() - at < 30 * DAY_MS {
                match self.core.rest(Method::Get, &format!("/socialActions/{}", encode_uri_component(id)), &access, "reading a post's figures", |_| {}).await {
                    Ok(got) => {
                        let likes = obj(got.body.get("likesSummary").unwrap_or(&Value::Null)).get("totalLikes").and_then(num);
                        let summary = obj(got.body.get("commentsSummary").unwrap_or(&Value::Null)).clone();
                        let comments = summary.get("aggregatedTotalComments").and_then(num).or_else(|| summary.get("totalFirstLevelComments").and_then(num));
                        if let Some(likes) = likes {
                            figures.push(("likes", likes));
                        }
                        if let Some(comments) = comments {
                            figures.push(("comments", comments));
                        }
                    }
                    Err(error) if kind_of(&error) == Some(TroubleKind::Revoked) => return Err(error),
                    Err(_) => {}
                }
            }
            out.push(json!({
                "id": id,
                "text": p.get("commentary").and_then(|v| str(v)).unwrap_or(""),
                "url": url_of(id),
                "publishedAt": iso_ms(at),
                "figures": figures_value(&figures),
            }));
        }
        let mut answer = Map::new();
        answer.insert("ok".into(), json!(true));
        answer.insert("posts".into(), json!(out));
        Ok(with_read_to(answer, &out, listed.more))
    }

    async fn revoke(&self, reference: &str) -> Result<(), CallError> {
        let core = self.core.clone();
        let app = self.app.clone();
        self.deps
            .keeper
            .release(reference, |tokens: Tokens| async move {
                let mut c = Call::new(Method::Post, "https://www.linkedin.com/oauth/v2/revoke");
                c.form = Some(pairs(&[("client_id", app.client_id.clone()), ("client_secret", app.client_secret.clone()), ("token", tokens.access.clone())]));
                c.timeout_ms = Some(15_000);
                let answer = (core.http)(c).await?;
                if answer.status >= 400 && answer.status != 401 {
                    return Err(CallError::Trouble(core.failure(&answer, "giving back the sign-in")));
                }
                Ok(())
            })
            .await
    }
}

#[async_trait]
impl Provider for LinkedIn {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        let label = self.label;
        Ok(match method {
            "signIn.authorize" => {
                let place = sign_in_place(&arg(&args, 0))?;
                let state = self.deps.sign_in.state(&place, self.name, args.get(1).and_then(Value::as_str), None);
                let query = pairs(&[
                    ("response_type", "code".into()),
                    ("client_id", self.app.client_id.clone()),
                    ("redirect_uri", self.deps.sign_in.redirect_uri(self.name)),
                    ("state", state),
                    ("scope", self.scopes().join(" ")),
                ]);
                json!(format!("https://www.linkedin.com/oauth/v2/authorization?{}", search_string(&query)))
            }
            "signIn.checkState" => check_state(self.deps.sign_in.as_ref(), &args, self.name),
            "check" => self.check(&arg(&args, 0)),
            "connect" => {
                let context = arg(&args, 1);
                if !madops_base::js::truthy(&context) {
                    return Ok(json!({ "ok": false, "reason": format!("Connect {label} through its sign-in link.") }));
                }
                self.connect(&arg_str(&args, 0), &context).await.unwrap_or_else(|error| refusal_of(&error, label))
            }
            "remove" => {
                let removed: Result<(), CallError> = async {
                    let access = self.tokens_of(&arg_str(&args, 0)).await?.access;
                    self.core
                        .rest(Method::Delete, &format!("/posts/{}", encode_uri_component(&arg_str(&args, 2))), &access, "deleting the post", |c| c.headers = vec![("x-restli-method".into(), "DELETE".into())])
                        .await?;
                    Ok(())
                }
                .await;
                match removed {
                    Ok(()) => json!({ "ok": true }),
                    Err(error) if kind_of(&error) == Some(TroubleKind::Gone) => json!({ "ok": true }),
                    Err(error) => refusal_of(&error, label),
                }
            }
            "posts" => {
                if !self.pages {
                    return Ok(json!({ "ok": false, "reason": format!("{label} does not let apps read a member's posts, so their figures are not available.") }));
                }
                self.posts(&arg_str(&args, 0), &arg_str(&args, 1), arg_opt(&args, 2).as_deref()).await.unwrap_or_else(|error| refusal_of(&error, label))
            }
            "postUrl" => {
                let id = arg_str(&args, 1);
                json!(if id.starts_with("urn:li:") { url_of(&id) } else { "https://www.linkedin.com/feed/".to_owned() })
            }
            "revoke" => {
                self.revoke(&arg_str(&args, 0)).await.map_err(thrown_of)?;
                Value::Null
            }
            other => return Err(Thrown::error(format!("{} has no method {other}", self.name))),
        })
    }
}

#[async_trait]
impl LiveNetwork for LinkedIn {
    fn facts(&self) -> Value {
        json!({
            "name": self.name,
            "label": self.label,
            "kind": if self.pages { "page" } else { "profile" },
            "signInUrl": "https://www.linkedin.com/oauth/v2/authorization",
            "rules": { "maxText": MAX_TEXT, "maxImages": 20, "maxVideos": 1, "maxVideoSeconds": 1800, "maxBytes": null, "needsMedia": false, "firstComment": true },
            "closedToOutsideAgents": false,
            "outsideAgentsDraftOnly": false,
            "figures": if self.pages { json!(["likes", "comments"]) } else { json!([]) },
            "competitors": false,
            "methods": ["signIn.authorize", "signIn.checkState", "check", "connect", "remove", "posts", "postUrl", "revoke"],
        })
    }

    fn policy(&self) -> Arc<dyn RefreshPolicy> {
        self.policy.clone()
    }

    fn stage_seconds(&self, payload: &Value) -> f64 {
        let media = payload["media"].as_array().cloned().unwrap_or_default();
        if media.iter().any(|m| m["kind"].as_str() == Some("video")) { 60.0 } else { (4.0 * media.len() as f64).max(5.0) }
    }

    async fn stage(&self, access: &Access, reference: &str, payload: &Value) -> Result<Value, CallError> {
        let token = access.renew().await?.access;
        let media = payload["media"].as_array().cloned().unwrap_or_default();
        if let Some(video) = media.iter().find(|m| m["kind"].as_str() == Some("video")) {
            return Ok(json!({ "media": [self.upload_video(&token, reference, video["url"].as_str().unwrap_or("")).await?], "video": true }));
        }
        let mut staged = Vec::new();
        for m in &media {
            staged.push(self.upload_image(&token, reference, m["url"].as_str().unwrap_or("")).await?);
        }
        Ok(json!({ "media": staged, "video": false }))
    }

    async fn commit(&self, access: &Access, reference: &str, staged: &Value, payload: &Value, context: &CommitContext) -> Result<Committed, CallError> {
        let text = cut(payload["text"].as_str().unwrap_or(""), MAX_TEXT);
        let media = staged["media"].as_array().cloned().unwrap_or_default();
        let content = if media.len() == 1 {
            Some(json!({ "media": { "id": media[0] } }))
        } else if media.len() > 1 {
            Some(json!({ "multiImage": { "images": media.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>() } }))
        } else {
            payload["link"].as_str().map(|link| {
                let first = js_trim(text.split('\n').next().unwrap_or(""));
                json!({ "article": { "source": link, "title": cut(if first.is_empty() { link } else { &first }, 200) } })
            })
        };
        let author = self.author(reference);
        let mut body = Map::new();
        body.insert("author".into(), json!(author));
        body.insert("commentary".into(), json!(commentary_of(&text)));
        body.insert("visibility".into(), json!("PUBLIC"));
        body.insert("distribution".into(), json!({ "feedDistribution": "MAIN_FEED", "targetEntities": [], "thirdPartyDistributionChannels": [] }));
        if let Some(content) = content {
            body.insert("content".into(), content);
        }
        body.insert("lifecycleState".into(), json!("PUBLISHED"));
        body.insert("isReshareDisabledByAuthor".into(), json!(false));
        let mut state = Map::new();
        state.insert("author".into(), json!(author));
        context.remember(state).await?;
        if !context.may_write() {
            return Ok(not_written());
        }
        match self
            .core
            .rest(Method::Post, "/posts", &access.tokens.access, "publishing the post", |c| {
                c.json = Some(Value::Object(body));
                c.timeout_ms = Some(10_000);
            })
            .await
        {
            Ok(got) => Ok(sent(got.answer.headers.get("x-restli-id").or_else(|| got.answer.headers.get("x-linkedin-id")).cloned())),
            Err(error) => Ok(Committed::of(after_write(&error))),
        }
    }

    fn comments(&self) -> bool {
        true
    }

    async fn comment(&self, access: &Access, reference: &str, post_id: &str, text: &str) -> Result<String, CallError> {
        let message = json!({ "actor": self.author(reference), "object": post_id, "message": { "text": commentary_of(&cut(text, 1250)) } });
        let got = self
            .core
            .rest(Method::Post, &format!("/socialActions/{}/comments", encode_uri_component(post_id)), &access.tokens.access, "the first comment", |c| {
                c.json = Some(message);
                c.timeout_ms = Some(15_000);
            })
            .await?;
        got.answer
            .headers
            .get("x-restli-id")
            .cloned()
            .or_else(|| got.body.get("id").and_then(|v| str(v)).map(str::to_owned))
            .or_else(|| got.body.get("commentUrn").and_then(|v| str(v)).map(str::to_owned))
            .ok_or_else(|| CallError::Unreached(Unreached::new(format!("{} named no comment for it.", self.label), false)))
    }

    async fn find(&self, access: &Access, reference: &str, _state: &Map<String, Value>, payload: Option<&Value>, since: i64) -> Result<Found, CallError> {
        if !self.pages {
            return Ok(if self.now() - since < 15 * 60_000 { lookup_unknown() } else { lookup_found(false) });
        }
        let found: Result<Found, CallError> = async {
            let text = payload.map(|p| js_trim(&commentary_of(&cut(p["text"].as_str().unwrap_or(""), MAX_TEXT))));
            for p in self.recent_page(&access.tokens.access, reference, 10, None).await?.items {
                let at = p.get("createdAt").and_then(num).unwrap_or(0.0);
                let Some(id) = p.get("id").and_then(|v| str(v)) else { continue };
                if at < (since - 60_000) as f64 {
                    continue;
                }
                let said = js_trim(p.get("commentary").and_then(|v| str(v)).unwrap_or(""));
                if text.as_ref().is_none_or(|text| said == *text) {
                    return Ok(lookup_id(id.to_owned()));
                }
            }
            Ok(lookup_found(false))
        }
        .await;
        quiet_find(found)
    }
}

pub fn linkedin(app: AppCredentials, deps: AdapterDeps, options: LinkedInOptions) -> Arc<LinkedIn> {
    let (name, label) = if options.pages { ("linkedin-page", "LinkedIn Page") } else { ("linkedin", "LinkedIn") };
    let core = Arc::new(Core {
        http: super::http::caller_for(deps.network.clone(), &["www.linkedin.com", "api.linkedin.com"]),
        label,
        version: options.version.clone().unwrap_or_else(|| "202609".into()),
        now: deps.now.clone(),
    });
    let policy: Arc<dyn RefreshPolicy> = Arc::new(Policy { core: core.clone(), app: app.clone() });
    let reader = media_reader(deps.network.clone(), None);
    Arc::new(LinkedIn { app, deps, pages: options.pages, name, label, core, policy, reader })
}

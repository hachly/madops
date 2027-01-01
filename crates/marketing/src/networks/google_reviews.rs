// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::front::log::report_error;
use madops_base::js::encode_uri_component;
use madops_base::outside::google_refused_us;
use serde_json::{Map, Value, json};

use super::google::{CallFn, GoogleOptions, GoogleSignIn, google_sign_in};
use super::google_profile::GoogleProfile;
use super::grants::{GrantPlace, KeepInput, Keeper, Opened, RefreshPolicy, Tokens, fingerprint};
use super::http::{Answer, Call, CallError, Caller, Method, Trouble, TroubleKind, kind_of_status, num, obj, pairs, refusal_of, retry_after, search_string, str, thrown_of, trouble};
use super::live::{AdDeps, AppCredentials, arg, arg_opt, arg_str, check_state, grant_place, sign_in_place, with_params};
use crate::providers::{MAX_CHOSEN_LOCATIONS, Net, Provider, Thrown};

pub const GOOGLE_REVIEWS: &str = "google-business";
const LABEL: &str = "Google Business Profile";
const SIGN_IN: &str = "google-reviews";
const PENDING: &str = "google-reviews-pending";
const SCOPE: &str = "https://www.googleapis.com/auth/business.manage";
const ACCOUNTS: &str = "https://mybusinessaccountmanagement.googleapis.com/v1";
pub const GOOGLE_INFO: &str = "https://mybusinessbusinessinformation.googleapis.com/v1";
pub const GOOGLE_V4: &str = "https://mybusiness.googleapis.com/v4";
const REPORT_PAGE: &str = "https://support.google.com/business/answer/4596773";
const PAGE: usize = 50;
const MAX_PAGES: usize = 400;
const MAX_REPLY_BYTES: usize = 4096;
const PENDING_FOR_MS: i64 = 86_400_000;

fn stars(rating: &str) -> Option<u8> {
    match rating {
        "ONE" => Some(1),
        "TWO" => Some(2),
        "THREE" => Some(3),
        "FOUR" => Some(4),
        "FIVE" => Some(5),
        _ => None,
    }
}

pub fn review_of(r: &Map<String, Value>) -> Option<Value> {
    let id = r.get("reviewId").and_then(|v| str(v))?;
    let rating = stars(r.get("starRating").and_then(|v| str(v)).unwrap_or(""))?;
    let left_at = r.get("createTime").and_then(|v| str(v))?;
    let reviewer = obj(r.get("reviewer").unwrap_or(&Value::Null)).clone();
    let answer = obj(r.get("reviewReply").unwrap_or(&Value::Null)).clone();
    let said = answer.get("comment").and_then(|v| str(v));
    let (reply, refused) = match said {
        Some(said) if answer.get("reviewReplyState").and_then(|v| str(v)) == Some("REJECTED") => {
            (Value::Null, json!({ "body": said, "why": answer.get("policyViolation").and_then(|v| str(v)).unwrap_or("") }))
        }
        Some(said) => (json!({ "body": said, "at": answer.get("updateTime").and_then(|v| str(v)).unwrap_or(left_at) }), Value::Null),
        None => (Value::Null, Value::Null),
    };
    let author = if reviewer.get("isAnonymous") == Some(&json!(true)) { "A Google user" } else { reviewer.get("displayName").and_then(|v| str(v)).unwrap_or("A Google user") };
    Some(json!({ "id": id, "rating": rating, "body": r.get("comment").and_then(|v| str(v)).unwrap_or(""), "author": author, "leftAt": left_at, "reply": reply, "refused": refused }))
}

fn failure(answer: &Answer, what: &str, on_location: bool) -> Trouble {
    let body = answer.json();
    let body = obj(&body);
    let raw = body.get("error").cloned().unwrap_or(Value::Null);
    let e = obj(&raw).clone();
    let reason = match &raw {
        Value::String(raw) => raw.clone(),
        _ => e.get("status").and_then(|v| str(v)).map_or_else(|| answer.status.to_string(), str::to_owned),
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
    if answer.status == 403 && google_refused_us(&raw) {
        report_error("marketing.google-reviews", &format!("Google refused this server's own project: {said}"));
        return made(TroubleKind::Unavailable, format!("{LABEL} does not answer this server at the moment. Try again later."), Some(later.unwrap_or(300)));
    }
    if on_location && (answer.status == 403 || answer.status == 404) {
        return made(
            TroubleKind::Revoked,
            format!("The Google account that connected this location no longer manages it, or Google no longer has it ({said}). Connect it again with an account that manages it."),
            later,
        );
    }
    if answer.status == 404 {
        return made(TroubleKind::Gone, "The review no longer exists.".into(), later);
    }
    made(kind_of_status(answer.status), format!("{LABEL} refused {what}: {said}"), later)
}

async fn ask(http: &Caller, c: Call, what: &str, on_location: bool) -> Result<Map<String, Value>, CallError> {
    let answer = http(c).await?;
    if (200..300).contains(&answer.status) {
        return Ok(obj(&answer.json()).clone());
    }
    Err(CallError::Trouble(failure(&answer, what, on_location)))
}

fn bearer(token: &str) -> Vec<(String, String)> {
    vec![("authorization".into(), format!("Bearer {token}"))]
}

#[derive(Clone)]
pub struct GoogleLocations {
    http: Caller,
    keeper: Keeper,
    policy: Arc<dyn RefreshPolicy>,
}

impl GoogleLocations {
    async fn held(&self, reference: &str) -> Result<(super::grants::Grant, Tokens), CallError> {
        match self.keeper.tokens(reference, self.policy.clone(), true).await? {
            Opened::Ready { grant, tokens } => Ok((grant, tokens)),
            Opened::Refreshing => Err(trouble(TroubleKind::Unavailable, "The sign-in is being renewed.")),
        }
    }

    pub async fn access(&self, reference: &str) -> Result<String, CallError> {
        Ok(self.held(reference).await?.1.access)
    }

    pub async fn location(&self, c: Call, what: &str) -> Result<Map<String, Value>, CallError> {
        ask(&self.http, c, what, true).await
    }
}

struct Reach {
    subject: String,
    found: Vec<Value>,
    left_out: Vec<Value>,
}

pub struct GoogleReviews {
    app: AppCredentials,
    deps: AdDeps,
    http: Caller,
    google: GoogleSignIn,
    pub locations: GoogleLocations,
    profile: Option<GoogleProfile>,
}

fn rights_of(scope: Option<&str>) -> Vec<&'static str> {
    if scope.unwrap_or("").split(' ').any(|s| s == SCOPE) { vec!["reviews", "reply"] } else { Vec::new() }
}

fn reply_url(reference: &str, review_id: &str) -> String {
    format!("{GOOGLE_V4}/{reference}/reviews/{}/reply", encode_uri_component(review_id))
}

fn place_of(place: &Value) -> GrantPlace {
    GrantPlace { account_id: place["accountId"].as_str().unwrap_or("").to_owned(), sub_account_id: place["subAccountId"].as_str().unwrap_or("").to_owned() }
}

impl GoogleReviews {
    async fn call(&self, c: Call, what: &str) -> Result<Map<String, Value>, CallError> {
        ask(&self.http, c, what, false).await
    }

    async fn all(&self, url: &str, field: &str, token: &str, what: &str) -> Result<Vec<Map<String, Value>>, CallError> {
        let Some(parsed) = madops_base::front::start::whatwg_url(url) else {
            return Err(super::http::plain(format!("Invalid URL: {url}")));
        };
        let mut items = Vec::new();
        let mut page: Option<String> = None;
        for _ in 0..50 {
            let at = match &page {
                Some(page) => with_params(&parsed.href, &[("pageToken", page.clone())]),
                None => parsed.href.clone(),
            };
            let mut c = Call::new(Method::Get, at);
            c.headers = bearer(token);
            let got = self.call(c, what).await?;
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

    async fn reach(&self, access: &str) -> Result<Reach, CallError> {
        let owners = self.all(&format!("{ACCOUNTS}/accounts?pageSize=20"), "accounts", access, "reading the business accounts").await?;
        let mut found = Vec::new();
        let mut left_out = Vec::new();
        for owner in &owners {
            let Some(account) = owner.get("name").and_then(|v| str(v)) else { continue };
            let query = search_string(&pairs(&[("readMask", "name,title,storefrontAddress,metadata".into()), ("pageSize", "100".into())]));
            for l in self.all(&format!("{GOOGLE_INFO}/{account}/locations?{query}"), "locations", access, "reading the account's locations").await? {
                let Some(location) = l.get("name").and_then(|v| str(v)) else { continue };
                let town = obj(l.get("storefrontAddress").unwrap_or(&Value::Null)).get("locality").and_then(|v| str(v)).map(str::to_owned);
                let name = format!("{}{}", l.get("title").and_then(|v| str(v)).unwrap_or(location), town.map_or_else(String::new, |t| format!(" ({t})")));
                let metadata = obj(l.get("metadata").unwrap_or(&Value::Null)).clone();
                if metadata.get("hasVoiceOfMerchant") != Some(&json!(true)) {
                    left_out.push(json!({ "name": name, "why": "Google has not verified this location, or has suspended it, so its reviews cannot be read." }));
                    continue;
                }
                let place_id = metadata.get("placeId").and_then(|v| str(v));
                let review_url = metadata
                    .get("newReviewUri")
                    .and_then(|v| str(v))
                    .map(str::to_owned)
                    .or_else(|| place_id.map(|p| format!("https://search.google.com/local/writereview?placeid={}", encode_uri_component(p))));
                let Some(review_url) = review_url else {
                    left_out.push(json!({ "name": name, "why": "Google gives no review link for this location." }));
                    continue;
                };
                found.push(json!({ "ref": format!("{account}/{location}"), "name": name, "reviewUrl": review_url, "reportUrl": REPORT_PAGE }));
            }
        }
        let mut names: Vec<String> = owners.iter().map(|o| o.get("name").and_then(|v| str(v)).unwrap_or("").to_owned()).collect();
        names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        Ok(Reach { subject: names.first().cloned().unwrap_or_default(), found, left_out })
    }

    async fn connect(&self, code: &str, context: &Value) -> Result<Value, CallError> {
        let first = self.google.exchange(code, context["state"].as_str()).await?;
        let rights = rights_of(first.extra("scope"));
        let Reach { subject, found, left_out } = self.reach(&first.access).await?;
        let Some(only) = found.first().cloned() else {
            let reason = match left_out.first() {
                None => "This Google account manages no business location.".to_owned(),
                Some(why) => format!("This Google account manages no location whose reviews can be read. {}: {}", why["name"].as_str().unwrap_or(""), why["why"].as_str().unwrap_or("")),
            };
            return Ok(json!({ "ok": false, "reason": reason }));
        };
        let place = grant_place(context);
        let Some(refresh) = self.google.lasting(&first, &place, &subject).await? else {
            return Ok(json!({ "ok": false, "reason": "Google did not hand back a lasting sign-in. Remove this app's access in the Google account's security settings, then connect again." }));
        };
        let tokens = Tokens { refresh: Some(refresh), ..first };
        let app = fingerprint(&self.app.client_id);
        if found.len() == 1 {
            let token = self.deps.keeper.keep(&place, KeepInput { network: SIGN_IN.into(), subject, refs: vec![only["ref"].as_str().unwrap_or("").to_owned()], tokens, app }).await?;
            return Ok(json!({ "ok": true, "location": only, "token": token, "rights": rights, "leftOut": left_out }));
        }
        self.deps.keeper.drop_older(&place, PENDING, PENDING_FOR_MS).await?;
        let pending = self.deps.keeper.keep(&place, KeepInput { network: PENDING.into(), subject, refs: vec!["pending".into()], tokens, app }).await?;
        Ok(json!({ "ok": true, "location": only, "token": pending, "locations": found, "pending": pending, "leftOut": left_out, "rights": rights }))
    }

    async fn choose(&self, pending: &str, place: &Value, refs: &[String]) -> Result<Value, CallError> {
        if refs.len() > MAX_CHOSEN_LOCATIONS {
            return Ok(json!({ "ok": false, "reason": format!("Choose at most {MAX_CHOSEN_LOCATIONS} locations at once; connect the rest after.") }));
        }
        let (grant, tokens) = self.locations.held(pending).await?;
        let place = place_of(place);
        if grant.network != PENDING || grant.place.account_id != place.account_id || grant.place.sub_account_id != place.sub_account_id {
            return Ok(json!({ "ok": false, "reason": "That sign-in is not waiting here; sign in to Google again." }));
        }
        let Reach { found, .. } = self.reach(&tokens.access).await?;
        let chosen: Vec<Value> = found.into_iter().filter(|l| refs.iter().any(|r| Some(r.as_str()) == l["ref"].as_str())).collect();
        let distinct: std::collections::HashSet<&String> = refs.iter().collect();
        if chosen.is_empty() || chosen.len() != distinct.len() {
            return Ok(json!({ "ok": false, "reason": "Choose among the locations the sign-in listed." }));
        }
        let rights = rights_of(tokens.extra("scope"));
        let token = self
            .deps
            .keeper
            .keep(&place, KeepInput { network: SIGN_IN.into(), subject: grant.subject.clone(), refs: chosen.iter().map(|l| l["ref"].as_str().unwrap_or("").to_owned()).collect(), tokens, app: fingerprint(&self.app.client_id) })
            .await?;
        let google = self.google.clone();
        self.deps.keeper.release(pending, |tokens: Tokens| async move { google.give_back(&tokens).await }).await?;
        Ok(json!({ "ok": true, "locations": chosen, "token": token, "rights": rights }))
    }

    async fn reviews(&self, reference: &str, location: &str, since: Option<&str>) -> Result<Value, CallError> {
        let access = self.locations.access(reference).await?;
        let until = since.and_then(madops_base::js::date_parse);
        let partial = until.is_some();
        let mut out = Vec::new();
        let mut total: Option<f64> = None;
        let mut page: Option<String> = None;
        let mut i = 0;
        loop {
            if i >= MAX_PAGES {
                return Err(trouble(TroubleKind::Unavailable, format!("{LABEL} holds more reviews for this location than one read takes.")));
            }
            i += 1;
            let mut query = pairs(&[("pageSize", PAGE.to_string()), ("orderBy", "updateTime desc".into())]);
            if let Some(page) = &page {
                query.push(("pageToken".into(), page.clone()));
            }
            let mut c = Call::new(Method::Get, format!("{GOOGLE_V4}/{location}/reviews?{}", search_string(&query)));
            c.headers = bearer(&access);
            let got = self.locations.location(c, "reading the location's reviews").await?;
            if total.is_none() {
                total = got.get("totalReviewCount").and_then(num);
            }
            let mut reached_older = false;
            for raw in got.get("reviews").and_then(Value::as_array).into_iter().flatten() {
                let raw = obj(raw);
                if let Some(until) = until
                    && !madops_base::js::date_parse(raw.get("updateTime").and_then(|v| str(v)).unwrap_or("")).is_some_and(|at| at >= until)
                {
                    reached_older = true;
                    break;
                }
                if let Some(review) = review_of(raw) {
                    out.push(review);
                }
            }
            page = got.get("nextPageToken").and_then(|v| str(v)).map(str::to_owned);
            if page.is_none() || reached_older {
                break;
            }
        }
        let mut answer = Map::new();
        answer.insert("ok".into(), json!(true));
        answer.insert("reviews".into(), json!(out));
        if partial {
            answer.insert("partial".into(), json!(true));
        }
        if let Some(total) = total {
            answer.insert("total".into(), crate::objects::js_number_value(total));
        }
        Ok(Value::Object(answer))
    }

    async fn reply(&self, reference: &str, location: &str, review_id: &str, body: &str) -> Result<Value, CallError> {
        let access = self.locations.access(reference).await?;
        let mut c = Call::new(Method::Put, reply_url(location, review_id));
        c.headers = bearer(&access);
        c.json = Some(json!({ "comment": body }));
        c.timeout_ms = Some(20_000);
        self.call(c, "the reply").await?;
        Ok(json!({ "ok": true }))
    }

    async fn delete_reply(&self, reference: &str, location: &str, review_id: &str) -> Result<Value, CallError> {
        let access = self.locations.access(reference).await?;
        let mut c = Call::new(Method::Delete, reply_url(location, review_id));
        c.headers = bearer(&access);
        c.timeout_ms = Some(20_000);
        self.call(c, "removing the reply").await?;
        Ok(json!({ "ok": true }))
    }
}

#[async_trait]
impl Provider for GoogleReviews {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        Ok(match method {
            "signIn.authorize" => {
                let place = sign_in_place(&arg(&args, 0))?;
                json!(self.google.authorize(&place, args.get(1).and_then(Value::as_str)))
            }
            "signIn.checkState" => check_state(self.deps.sign_in.as_ref(), &args, SIGN_IN),
            "connect" => {
                let context = arg(&args, 1);
                if !madops_base::js::truthy(&context) {
                    return Ok(json!({ "ok": false, "reason": format!("Connect {LABEL} through its sign-in link.") }));
                }
                self.connect(&arg_str(&args, 0), &context).await.unwrap_or_else(|error| refusal_of(&error, LABEL))
            }
            "choose" => {
                let refs: Vec<String> = args.get(2).and_then(Value::as_array).map(|r| r.iter().map(madops_base::z::value_string).collect()).unwrap_or_default();
                self.choose(&arg_str(&args, 0), &arg(&args, 1), &refs).await.unwrap_or_else(|error| refusal_of(&error, LABEL))
            }
            "reviews" => self.reviews(&arg_str(&args, 0), &arg_str(&args, 1), arg_opt(&args, 2).as_deref()).await.unwrap_or_else(|error| refusal_of(&error, LABEL)),
            "reply" => {
                let body = arg_str(&args, 3);
                if body.len() > MAX_REPLY_BYTES {
                    return Ok(json!({ "ok": false, "reason": format!("{LABEL} takes replies up to 4,096 bytes; this one is longer. Shorten it.") }));
                }
                self.reply(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2), &body).await.unwrap_or_else(|error| refusal_of(&error, LABEL))
            }
            "deleteReply" => self.delete_reply(&arg_str(&args, 0), &arg_str(&args, 1), &arg_str(&args, 2)).await.unwrap_or_else(|error| refusal_of(&error, LABEL)),
            "report" => json!({ "ok": false, "reason": format!("{LABEL} takes no reports through its API; report the review on Google's own page.") }),
            "revoke" => {
                let google = self.google.clone();
                self.deps.keeper.release(&arg_str(&args, 0), |tokens: Tokens| async move { google.give_back(&tokens).await }).await.map_err(thrown_of)?;
                Value::Null
            }
            "profile.get" | "profile.update" => {
                let Some(profile) = &self.profile else { return Err(Thrown::error(format!("{method} is not a function"))) };
                if method == "profile.get" { profile.get(&arg_str(&args, 0), &arg_str(&args, 1)).await } else { profile.update(&arg_str(&args, 0), &arg_str(&args, 1), &arg(&args, 2)).await }
            }
            other => return Err(Thrown::error(format!("{GOOGLE_REVIEWS} has no method {other}"))),
        })
    }
}

fn facts(profile: bool) -> Value {
    let mut methods = vec!["signIn.authorize", "signIn.checkState", "connect", "choose", "reviews", "reply", "deleteReply", "report", "revoke"];
    if profile {
        methods.extend(["profile.get", "profile.update"]);
    }
    json!({
        "name": GOOGLE_REVIEWS,
        "label": LABEL,
        "kind": "business-profile",
        "closedToOutsideAgents": true,
        "keeps": { "refreshDays": 30, "disconnectedDays": 29 },
        "automatedReplies": false,
        "signInUrl": "https://accounts.google.com/o/oauth2/v2/auth",
        "reportReasons": null,
        "methods": methods,
    })
}

pub fn google_reviews(app: AppCredentials, deps: AdDeps) -> GoogleReviews {
    let http = super::http::caller_for(deps.network.clone(), &["oauth2.googleapis.com", "mybusinessaccountmanagement.googleapis.com", "mybusinessbusinessinformation.googleapis.com", "mybusiness.googleapis.com"]);
    let call_http = http.clone();
    let call: CallFn = Arc::new(move |c: Call, what: String| {
        let http = call_http.clone();
        Box::pin(async move { ask(&http, c, &what, false).await })
    });
    let google = google_sign_in(GoogleOptions {
        app: app.clone(),
        name: SIGN_IN.into(),
        label: LABEL.into(),
        scopes: vec![SCOPE.into()],
        sign_in: deps.sign_in.clone(),
        keeper: deps.keeper.clone(),
        now: deps.now.clone(),
        call,
        http: http.clone(),
    });
    let locations = GoogleLocations { http: http.clone(), keeper: deps.keeper.clone(), policy: google.policy() };
    GoogleReviews { app, deps, http, google, locations, profile: None }
}

pub fn review_site(reviews: GoogleReviews) -> Net {
    let profile = super::google_profile::google_profile(reviews.locations.clone());
    let site = GoogleReviews { profile: Some(profile), ..reviews };
    Net::new(facts(true), Arc::new(site))
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use axum::http::Method;
use madops_base::Platform;
use madops_base::db::Row;
use madops_base::front::rest::{body_text, parse_json};
use madops_base::front::routes::{HostTest, routes};
use madops_base::front::{Answer, Incoming, Reply};
use madops_base::identity::crypto::{hex, hmac_sha256, random_b64url, same_bytes, sha256_hex};
use madops_base::json::{iso_ms, stringify};
use madops_base::params;
use madops_base::seams::calendar_providers::Place;
use madops_base::seams::networks::{escape_html, str};
use madops_base::shared::js::{is_space, number, slice, trim};
use madops_base::url::form_urlencoded;
use serde_json::json;
use std::sync::Arc;

use crate::http::{list, query};
use crate::service::{CODE_MS, new_ref};
use crate::{Result, Service};

pub const GOOGLE_NOTIFY: &str = "/calendars/google/notify";
pub const GRAPH_NOTIFY: &str = "/calendars/outlook/notify";
pub const GRAPH_LIFECYCLE: &str = "/calendars/outlook/lifecycle";
pub const ZOOM_EVENTS: &str = "/calendars/zoom/events";
pub const ICLOUD_SIGN_IN: &str = "/calendars/icloud/sign-in";

pub fn register(p: &Platform) -> axum::Router {
    let mut routes = routes(p);
    let Some(service) = p.seams.find::<Service>() else { return routes.done() };
    let host = p.settings().ok().and_then(|s| madops_base::front::start::url_host(&s.hook_base));
    let test: Option<HostTest> = Some(Arc::new(move |asked| host.as_deref() == Some(asked)));
    #[cfg(feature = "harness")]
    let test = if madops_base::harness::bridge(&p.seams).is_some() { None } else { test };
    for (name, path, method) in [
        ("google", GOOGLE_NOTIFY, Method::POST),
        ("outlook", GRAPH_NOTIFY, Method::POST),
        ("outlook", GRAPH_LIFECYCLE, Method::POST),
        ("zoom", ZOOM_EVENTS, Method::POST),
        ("icloud", ICLOUD_SIGN_IN, Method::GET),
        ("icloud", ICLOUD_SIGN_IN, Method::POST),
    ] {
        if !service.names.contains(&name) {
            continue;
        }
        let service = service.clone();
        routes = routes.on(method, path, test.clone(), move |request| {
            let service = service.clone();
            async move {
                let answer = match path {
                    GOOGLE_NOTIFY => service.google_notify(&request).await,
                    GRAPH_NOTIFY | GRAPH_LIFECYCLE => service.graph_notices(&request, path == GRAPH_LIFECYCLE).await,
                    ZOOM_EVENTS => service.zoom_events(&request).await,
                    _ => service.icloud_sign_in(&request).await,
                };
                answer.unwrap_or_else(|error| {
                    madops_base::front::log::log(madops_base::front::log::Severity::Error, "calendars.providers", json!({"error": error.to_string()}));
                    madops_base::front::reply::text(500, "Internal Server Error")
                })
            }
        });
    }
    routes.done()
}

fn empty(status: u16) -> Answer {
    Reply::default().empty(status)
}

fn parameter(raw: &str, name: &str) -> Option<String> {
    form_urlencoded::parse(raw.as_bytes()).find(|(key, _)| key == name).map(|(_, v)| v.into_owned())
}

fn page(state: &str, apple_id: &str, message: Option<&str>, status: u16) -> Answer {
    let error = message.map(|s| format!(r##"<p role="alert" style="color:#b00020">{}</p>"##, escape_html(s))).unwrap_or_default();
    let html = format!(
        r##"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Connect iCloud Calendar</title></head><body style="font-family:system-ui,sans-serif;max-width:32rem;margin:3rem auto;padding:0 1rem;line-height:1.5"><h1 style="font-size:1.4rem">Connect iCloud Calendar</h1><p>Use an app-specific password, not your Apple ID password. Make one at <a href="https://account.apple.com" rel="noreferrer noopener" target="_blank">account.apple.com</a> under Sign-In and Security, App-Specific Passwords.</p>{error}<form method="post"><input type="hidden" name="state" value="{}"><p><label>Apple ID<br><input name="appleId" type="email" autocomplete="username" required style="width:100%;padding:.5rem" value="{}"></label></p><p><label>App-specific password<br><input name="password" type="password" autocomplete="off" required placeholder="xxxx-xxxx-xxxx-xxxx" style="width:100%;padding:.5rem"></label></p><p><button type="submit" style="padding:.5rem 1rem">Connect</button></p></form></body></html>"##,
        escape_html(state),
        escape_html(apple_id)
    );
    let mut reply = Reply::default();
    reply.header("cache-control", "no-store");
    reply.header("referrer-policy", "no-referrer");
    reply.header("content-security-policy", "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'");
    reply.body(status, Some("text/html; charset=utf-8"), html.into_bytes())
}

impl Service {
    async fn watched_by(&self, id: &str) -> Result<Option<Row>> {
        self.first(
            "SELECT w.*, s.* FROM calendar_providers.watches w JOIN calendar_providers.sign_ins s ON s.ref = w.sign_in WHERE w.watch_id = $1",
            params![id],
        )
        .await
    }

    async fn google_notify(self: &Arc<Self>, request: &Incoming) -> Result<Answer> {
        let channel = request.header("x-goog-channel-id").unwrap_or_default();
        let token = request.header("x-goog-channel-token").unwrap_or_default();
        if channel.is_empty() || !same_bytes(token.as_bytes(), self.mac("google-channel", &channel)?.as_bytes()) {
            return Ok(empty(401));
        }
        if let Some(row) = self.watched_by(&channel).await? {
            let resource = request.header("x-goog-resource-id");
            let held = row.str("resource_id");
            if row.string("status") == "live" && (held.is_none() || resource.is_none() || resource == held) {
                self.notify(&row, None, false);
            }
        }
        Ok(empty(200))
    }

    async fn graph_notices(self: &Arc<Self>, request: &Incoming, lifecycle: bool) -> Result<Answer> {
        if let Some(token) = parameter(request.url.query().unwrap_or_default(), "validationToken") {
            return Ok(Reply::default().body(200, Some("text/plain; charset=utf-8"), token.into_bytes()));
        }
        let Some(body) = parse_json(&body_text(request)) else { return Ok(empty(400)) };
        for n in list(&body["value"]) {
            let Some(row) = self.watched_by(str(&n["subscriptionId"]).unwrap_or("")).await? else { continue };
            let state = self.mac("graph-subscription", &row.string("ref"))?;
            if !same_bytes(str(&n["clientState"]).unwrap_or("").as_bytes(), state.as_bytes()) || row.string("status") != "live" {
                continue;
            }
            if !lifecycle {
                self.notify(&row, str(&n["resourceData"]["id"]), false);
                continue;
            }
            let event = str(&n["lifecycleEvent"]);
            if event == Some("subscriptionRemoved") {
                self.query("DELETE FROM calendar_providers.watches WHERE watch_id = $1", params![row.string("watch_id")]).await?;
            }
            if event == Some("reauthorizationRequired") {
                self.query("UPDATE calendar_providers.watches SET expires_at = $2 WHERE watch_id = $1", params![row.string("watch_id"), iso_ms(self.p.now())])
                    .await?;
            }
            if matches!(event, Some("subscriptionRemoved" | "reauthorizationRequired")) {
                self.query("UPDATE calendar_providers.sign_ins SET watch_due = $2 WHERE ref = $1", params![row.string("ref"), iso_ms(self.p.now())]).await?;
            }
            self.notify(&row, None, false);
        }
        Ok(empty(202))
    }

    async fn zoom_events(self: &Arc<Self>, request: &Incoming) -> Result<Answer> {
        let Some(secret) = self.apps.get().and_then(|a| a.zoom.as_ref()).and_then(|z| z.webhook_secret.as_deref()).filter(|s| !s.is_empty()) else {
            return Ok(empty(404));
        };
        let text = body_text(request);
        let timestamp = request.header("x-zm-request-timestamp").unwrap_or_default();
        let signature = request.header("x-zm-signature").unwrap_or_default();
        let seconds = number(&timestamp);
        if !seconds.is_finite() || (self.p.now() as f64 / 1000.0 - seconds).abs() > 300.0 {
            return Ok(empty(401));
        }
        let digest = |s: &str| hex(&hmac_sha256(secret.as_bytes(), s.as_bytes()));
        let wanted = format!("v0={}", digest(&format!("v0:{timestamp}:{text}")));
        if !same_bytes(signature.as_bytes(), wanted.as_bytes()) {
            return Ok(empty(401));
        }
        let Some(body) = parse_json(&text) else { return Ok(empty(400)) };
        let payload = &body["payload"];
        if body["event"] == "endpoint.url_validation" {
            let plain = str(&payload["plainToken"]).unwrap_or_default();
            return Ok(Reply::default().json(200, &json!({"plainToken": plain, "encryptedToken": digest(plain)})));
        }
        if body["event"] == "app_deauthorized" {
            let rows = self
                .query(
                    "SELECT * FROM calendar_providers.sign_ins WHERE provider = 'zoom' AND provider_user_id = $1",
                    params![str(&payload["user_id"]).unwrap_or_default()],
                )
                .await?;
            for row in rows {
                self.query("UPDATE calendar_providers.sign_ins SET status = 'revoked', token_id = NULL WHERE ref = $1", params![row.string("ref")]).await?;
                let place = Place { account_id: row.string("account_id"), sub_account_id: row.string("sub_account_id") };
                self.drop_secret(&place, row.str("token_id").as_deref()).await?;
                self.forget(&row.string("ref"));
                self.notify(&row, None, true);
            }
        }
        Ok(empty(200))
    }

    async fn icloud_sign_in(self: &Arc<Self>, request: &Incoming) -> Result<Answer> {
        let Some(icloud) = self.driver("icloud") else { return Ok(empty(404)) };
        let invalid = || page("", "", Some("This sign-in link is not valid or has expired. Start connecting again from the app."), 400);
        let get = request.method == Method::GET;
        let form = if get { request.url.query().unwrap_or_default().to_owned() } else { body_text(request) };
        let form = if get { form.as_str() } else { form.strip_prefix('?').unwrap_or(&form) };
        let state = parameter(form, "state").unwrap_or_default();
        let sign = self.sign_in()?;
        let Some(read) = sign.read(&state).filter(|r| r.network == "icloud" && r.object.is_some()) else { return Ok(invalid()) };
        if get {
            return Ok(page(&state, "", None, 200));
        }
        let apple_id = slice(trim(&parameter(form, "appleId").unwrap_or_default()), 0, Some(320));
        let password = slice(trim(&parameter(form, "password").unwrap_or_default()), 0, Some(200));
        if !apple_id.split_once('@').is_some_and(|(s, t)| !s.is_empty() && !t.is_empty() && !t.contains('@'))
            || apple_id.contains(is_space)
            || password.is_empty()
        {
            return Ok(page(&state, &apple_id, Some("Enter your Apple ID and an app-specific password"), 200));
        }
        let (provider_user, home) = match icloud.icloud_login(&apple_id, &password).await {
            Ok(found) => found,
            Err(e) => {
                return Ok(page(
                    &state,
                    &apple_id,
                    Some(if e.is_unauthorized() {
                        "Apple did not accept this Apple ID and app-specific password"
                    } else {
                        "iCloud could not be reached. Try again in a moment."
                    }),
                    200,
                ));
            }
        };
        let Some(row) = self.first("SELECT account_id FROM public.sub_accounts WHERE id = $1", params![&read.sub_account_id]).await? else {
            return Ok(invalid());
        };
        let place = Place { account_id: row.string("account_id"), sub_account_id: read.sub_account_id };
        let login = json!({"appleId": apple_id, "password": password, "home": home});
        let token = self.put_secret(&place, &stringify(&login)).await?;
        let code = random_b64url(24);
        if self.query(
            "INSERT INTO calendar_providers.sign_ins (ref, sub_account_id, account_id, user_id, provider, provider_user_id, token_id, status, code_sha256, code_until)
             VALUES ($1, $2, $3, $4, 'icloud', $5, $6, 'pending', $7, $8)",
            params![new_ref(), &place.sub_account_id, &place.account_id, read.object, provider_user, &token, sha256_hex(&code), iso_ms(self.p.now()+CODE_MS)],
        ).await.is_err() {
            self.drop_secret(&place, Some(&token)).await?;
            return Ok(invalid());
        }
        let mut reply = Reply::default();
        reply.header("location", format!("{}?{}", sign.redirect_uri("icloud"), query(&[("code", &code), ("state", &state)])));
        reply.header("cache-control", "no-store");
        reply.header("referrer-policy", "no-referrer");
        Ok(reply.empty(303))
    }
}

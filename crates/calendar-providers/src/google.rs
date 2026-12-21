// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::db::Row;
use madops_base::identity::OidcProvider;
use madops_base::identity::crypto::sha256_hex;
use madops_base::identity::jwt::{JoseError, JwkSet, KeyError, VerifyKey, VerifyOptions, decode_jwt, jwt_verify};
use madops_base::identity::provider::JsonObject;
use madops_base::js::{date_parse, encode_uri_component};
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::seams::calendar_providers::{
    CopyChange, GOOGLE_CALENDAR_SCOPES, GOOGLE_MEET_SCOPES, Meeting, OurEvent, OutsideCalendar, OutsideError, OutsideEvent, Pushed,
};
use madops_base::seams::networks::{Call, Method::*, TroubleKind, num, str};
use madops_base::shared::wall_clock::{is_time_zone, local_date, start_of_day};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

use crate::http::{Events, Target, auth, big, copy_answer, form, link_on, list, ok, query, refused, scopes, trouble};
use crate::{Access, Driver, Granted, Result, Watch};

const TOKEN: &str = "https://oauth2.googleapis.com/token";
const CERTS: &str = "https://www.googleapis.com/oauth2/v3/certs";
const CALENDAR: &str = "https://www.googleapis.com/calendar/v3";
const MEET: &str = "https://meet.googleapis.com/v2";
const BAD_TOKEN: &str = "Google sign-in: the ID token did not check out (signature, issuer, audience or expiry)";

struct Keys(Arc<JwkSet>);

#[async_trait]
impl OidcProvider for Keys {
    async fn key(&self, _: &str, header: &JsonObject) -> std::result::Result<VerifyKey, KeyError> {
        self.0.select(header)
    }
}

fn instant(value: &Value, zone: &str) -> Option<String> {
    if let Some(at) = str(&value["dateTime"]) {
        return date_parse(at).map(iso_ms);
    }
    let date = local_date(str(&value["date"])?).ok()?;
    let tz = str(&value["timeZone"]).unwrap_or(zone);
    Some(iso_ms(start_of_day(date.as_str(), if is_time_zone(tz) { tz } else { "UTC" })))
}

fn events(id: &str) -> String {
    format!("{CALENDAR}/calendars/{}/events", encode_uri_component(id))
}

fn event_id(id: &str) -> String {
    format!("b{}", &sha256_hex(id)[..40])
}

fn ours(id: &str) -> bool {
    id.len() == 41 && id.starts_with('b') && id[1..].bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Driver {
    pub fn google_scopes(&self) -> &'static [&'static str] {
        if self.name == "google" { &GOOGLE_CALENDAR_SCOPES } else { &GOOGLE_MEET_SCOPES }
    }

    pub fn google_url(&self, state: &str, redirect: &str, challenge: &str) -> String {
        let mut requested = self.google_scopes().to_vec();
        for scope in GOOGLE_MEET_SCOPES {
            if !requested.contains(&scope) {
                requested.push(scope)
            }
        }
        let params = query(&[
            ("client_id", &self.app().client_id),
            ("redirect_uri", redirect),
            ("response_type", "code"),
            ("scope", &requested.join(" ")),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("state", state),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256"),
        ]);
        format!("https://accounts.google.com/o/oauth2/v2/auth?{params}")
    }

    async fn google_keys(&self, force: bool) -> Result<Keys> {
        if !force
            && let Some((at, keys)) = self.keys.lock().unwrap().get(self.name)
            && self.p.now() - at < 3_600_000
        {
            return Ok(Keys(keys.clone()));
        }
        let body = self.json(Call::new(Get, CERTS), "Google's signing keys").await.map_err(|e| match e {
            OutsideError::Trouble(_) => e,
            _ => refused(BAD_TOKEN),
        })?;
        let keys = Arc::new(JwkSet::parse(&body).map_err(|_| refused(BAD_TOKEN))?);
        self.keys.lock().unwrap().insert(self.name, (self.p.now(), keys.clone()));
        Ok(Keys(keys))
    }

    async fn google_subject(&self, id_token: Option<&str>) -> Result<String> {
        let token = id_token.ok_or_else(|| refused("Google sign-in: no ID token"))?;
        let issuer = if decode_jwt(token).is_some_and(|c| c.get("iss").and_then(str) == Some("accounts.google.com")) {
            "accounts.google.com"
        } else {
            "https://accounts.google.com"
        };
        let algorithms = ["RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES256", "ES384"].map(String::from);
        for force in [false, true] {
            let keys = self.google_keys(force).await?;
            let options = VerifyOptions { issuer, algorithms: &algorithms, now_ms: self.p.now(), clock_tolerance_seconds: 30.0, required_claims: &["aud"] };
            let claims = match jwt_verify(token, &keys, &options).await {
                Ok(c) => c,
                Err(JoseError::NoMatchingKey) if !force => continue,
                Err(_) => return Err(refused(BAD_TOKEN)),
            };
            let audience = &claims["aud"];
            let client = &self.app().client_id;
            if audience.as_str() != Some(client) && !list(audience).iter().any(|v| v.as_str() == Some(client)) {
                return Err(refused(BAD_TOKEN));
            }
            return claims.get("sub").and_then(str).map(String::from).ok_or_else(|| refused("Google sign-in: the ID token names no account"));
        }
        Err(refused("Google sign-in: the ID token is signed with a key Google does not list"))
    }

    pub async fn google_grant(&self, code: &str, redirect: &str, verifier: &str) -> Result<Granted> {
        let app = self.app();
        let fields = form(&[
            ("code", code),
            ("client_id", &app.client_id),
            ("client_secret", &app.client_secret),
            ("redirect_uri", redirect),
            ("grant_type", "authorization_code"),
            ("code_verifier", verifier),
        ]);
        let body = self.json(Call { form: Some(fields), ..Call::new(Post, TOKEN) }, "Google sign-in").await?;
        let access = self.tokens(&body, "Google sign-in")?;
        let given = scopes(&body);
        let missing = self.google_scopes().iter().copied().filter(|s| *s != "openid" && !given.contains(s)).collect::<Vec<_>>();
        if !missing.is_empty() {
            return Err(refused(format!("Google sign-in: access was not given to {}", missing.join(", "))));
        }
        let sealed = str(&body["refresh_token"]).ok_or_else(|| refused("Google sign-in: no refresh token or no subject"))?.into();
        let provider_user_id = self.google_subject(str(&body["id_token"])).await?;
        let meet = self.name == "google" && GOOGLE_MEET_SCOPES.iter().all(|s| *s == "openid" || given.contains(s));
        Ok(Granted { access, sealed, provider_user_id, meet })
    }

    pub async fn google_access(&self, sealed: &str) -> Result<Access> {
        let app = self.app();
        let fields = form(&[("client_id", &app.client_id), ("client_secret", &app.client_secret), ("refresh_token", sealed), ("grant_type", "refresh_token")]);
        let body = self.json(Call { form: Some(fields), ..Call::new(Post, TOKEN) }, "Google token refresh").await?;
        self.tokens(&body, "Google token refresh")
    }

    pub async fn google_calendars(&self, header: &str) -> Result<Vec<OutsideCalendar>> {
        let found =
            self.json(auth(Get, format!("{CALENDAR}/users/me/calendarList?minAccessRole=reader&maxResults=250"), header), "Google calendar list").await?;
        let mut items: Vec<_> = list(&found["items"]).iter().filter(|v| v["deleted"] != true && str(&v["id"]).is_some()).collect();
        items.sort_by_key(|v| v["primary"] != true);
        Ok(items
            .into_iter()
            .take(100)
            .map(|v| {
                let id = str(&v["id"]).unwrap_or_default();
                OutsideCalendar { id: id.into(), name: str(&v["summaryOverride"]).or_else(|| str(&v["summary"])).unwrap_or(id).into() }
            })
            .collect())
    }

    pub async fn google_read(&self, header: &str, ids: &[String], from: &str, to: &str) -> Result<Vec<OutsideEvent>> {
        let mut out = Events::default();
        for cal in ids {
            let mut page = None;
            for _ in 0..20 {
                let mut params = vec![("timeMin", from), ("timeMax", to), ("singleEvents", "true"), ("maxResults", "2500"), ("showDeleted", "true")];
                if let Some(token) = page.as_deref() {
                    params.push(("pageToken", token))
                }
                let answer = self.send(big(auth(Get, format!("{}?{}", events(cal), query(&params)), header))).await?;
                if matches!(answer.status, 404 | 410) {
                    break;
                }
                if !ok(answer.status) {
                    return Err(trouble(&answer, "Google events", None));
                }
                let body = answer.json();
                let zone = str(&body["timeZone"]).unwrap_or("UTC");
                for e in list(&body["items"]) {
                    let Some(id) = str(&e["id"]) else { continue };
                    let start = instant(&e["start"], zone);
                    let end = instant(&e["end"], zone);
                    if e["status"] == "cancelled" {
                        if ours(id) {
                            out.add(id, cal, start.unwrap_or_else(|| from.into()), end.unwrap_or_else(|| from.into()), None, Some(CopyChange::Deleted))
                        }
                        continue;
                    }
                    let (Some(start), Some(end)) = (start, end) else { continue };
                    let saved = &e["extendedProperties"]["private"];
                    if str(&saved["bookingRef"]).is_some() {
                        if str(&saved["bookingStart"]).and_then(date_parse) != date_parse(&start)
                            || str(&saved["bookingEnd"]).and_then(date_parse) != date_parse(&end)
                        {
                            out.add(id, cal, start, end, None, Some(CopyChange::Moved));
                        }
                        continue;
                    }
                    if e["transparency"] == "transparent"
                        || list(&e["attendees"]).iter().find(|a| a["self"] == true).is_some_and(|a| a["responseStatus"] == "declined")
                    {
                        continue;
                    }
                    out.add(id, cal, start, end, str(&e["summary"]), None);
                }
                page = str(&body["nextPageToken"]).map(String::from);
                if page.is_none() {
                    break;
                }
            }
        }
        Ok(out.all())
    }

    pub async fn google_push(&self, header: &str, cal: &str, event: &OurEvent) -> Result<Pushed> {
        let id = event_id(&event.our_id);
        let mut body = json!({"id": id, "summary": event.title});
        if let Some(url) = event.video_url.as_deref().filter(|s| !s.is_empty()) {
            body["location"] = json!(url);
        } else if event.private == Some(true) {
            body["location"] = json!("")
        }
        body["start"] = json!({"dateTime": event.start});
        body["end"] = json!({"dateTime": event.end});
        body["status"] = json!("confirmed");
        body["transparency"] = json!("opaque");
        body["extendedProperties"] = json!({"private": {"bookingRef": event.our_id, "bookingStart": event.start, "bookingEnd": event.end}});
        let answer = self.send(Call { json: Some(body.clone()), ..auth(Post, format!("{}?sendUpdates=none", events(cal)), header) }).await?;
        if answer.status == 409 {
            body.as_object_mut().unwrap().shift_remove("id");
            let update = self.send(Call { json: Some(body), ..auth(Patch, format!("{}/{id}?sendUpdates=none", events(cal)), header) }).await?;
            copy_answer(update, "Google event update", Target::Event)?;
            return Ok(Pushed { event_id: id });
        }
        let result = copy_answer(answer, "Google event insert", Target::Calendar)?;
        Ok(Pushed { event_id: str(&result["id"]).unwrap_or(&id).into() })
    }

    pub async fn google_remove(&self, header: &str, cal: &str, our_id: &str) -> Result<()> {
        self.api(auth(Delete, format!("{}/{}?sendUpdates=none", events(cal), event_id(our_id)), header), "Google event delete", &[404, 410]).await?;
        Ok(())
    }

    pub async fn google_watch(&self, header: &str, cal: &str) -> Result<Option<Watch>> {
        let id = Uuid::new_v4().to_string();
        let body = json!({"id": id, "type": "web_hook", "address": self.hook(crate::routes::GOOGLE_NOTIFY)?, "token": self.mac("google-channel", &id)?, "params": {"ttl": "604800"}});
        let answer = self.send(Call { json: Some(body), ..auth(Post, format!("{}/watch", events(cal)), header) }).await?;
        let found = answer.json();
        let error = &found["error"];
        if answer.status == 400
            && (list(&error["errors"]).iter().any(|e| e["reason"] == "pushNotSupportedForRequestedResourceType")
                || error["message"] == "Push notifications are not supported by this resource.")
        {
            return Ok(None);
        }
        if !ok(answer.status) {
            return Err(trouble(&answer, "Google watch", None));
        }
        let expires_at = num(&found["expiration"]).filter(|v| *v > 0.0).map_or_else(|| self.p.now() + 604_800_000, |v| v as i64);
        Ok(Some(Watch { id, resource_id: str(&found["resourceId"]).map(String::from), expires_at }))
    }

    pub async fn google_unwatch(&self, header: &str, watch: &Watch) -> Result<()> {
        let body = json!({"id": watch.id, "resourceId": watch.resource_id});
        self.api(Call { json: Some(body), ..auth(Post, format!("{CALENDAR}/channels/stop"), header) }, "Google channel stop", &[404]).await?;
        Ok(())
    }

    pub async fn meet_for_booking(&self, row: &Row, booking_id: &str) -> Result<Meeting> {
        let tag = sha256_hex(booking_id);
        let account = row.string("ref");
        let claimed = self
            .first(
                "UPDATE calendar_providers.sign_ins SET tags = tags || jsonb_build_object($2::text, 'pending')
                 WHERE ref = $1 AND status = 'live' AND (tags ->> $2::text = 'retry' OR NOT (tags ? $2::text)) RETURNING ref",
                params![&account, &tag],
            )
            .await?;
        if claimed.is_none() {
            return Err(refused("Google Meet may already have created a space for this booking."));
        }
        let result = self
            .with_access(row, |auth| async move {
                match self.google_meeting(&auth).await {
                    Err(e) if e.is_unauthorized() => Err(e),
                    answer => Ok(answer),
                }
            })
            .await;
        let safe = match &result {
            Err(_) => true,
            Ok(Err(OutsideError::Unreached(e))) => e.before,
            Ok(Err(e)) => e.kind() == Some(TroubleKind::Throttled),
            Ok(Ok(_)) => false,
        };
        if safe {
            self.query("UPDATE calendar_providers.sign_ins SET tags = tags || jsonb_build_object($2::text, 'retry') WHERE ref = $1", params![&account, &tag])
                .await?;
        } else if matches!(result, Ok(Ok(_)))
            && let Err(error) = self.query("UPDATE calendar_providers.sign_ins SET tags = tags || jsonb_build_object($2::text, 'done') WHERE ref = $1", params![&account, &tag]).await
        {
            self.on_error(error);
        }
        result?
    }

    async fn google_meeting(&self, header: &str) -> Result<Meeting> {
        let create = |body| self.send(Call { json: Some(body), ..auth(Post, format!("{MEET}/spaces"), header) });
        let mut answer = create(json!({"config":{"accessType":"OPEN"}})).await?;
        if matches!(answer.status, 400 | 403) {
            answer = create(json!({})).await?
        }
        if !ok(answer.status) {
            return Err(trouble(&answer, "Google Meet space", None));
        }
        let body = answer.json();
        let (Some(id), Some(url)) = (str(&body["name"]), str(&body["meetingUri"])) else { return Err(refused("Google Meet answered no meeting link")) };
        Ok(Meeting { id: id.into(), url: url.into() })
    }

    pub async fn google_end(&self, header: &str, url: &str) -> Result<()> {
        let Some(link) = link_on(url, "meet.google.com") else { return Ok(()) };
        let Some(code) = link.path().strip_prefix('/').filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')) else {
            return Ok(());
        };
        let found = self.api(auth(Get, format!("{MEET}/spaces/{code}"), header), "Google Meet space lookup", &[404, 410]).await?;
        if found.status == 200
            && let Some(name) = str(&found.json()["name"])
        {
            let call = auth(Patch, format!("{MEET}/{name}?updateMask=config.accessType"), header);
            self.api(Call { json: Some(json!({"config":{"accessType":"RESTRICTED"}})), ..call }, "Google Meet space close", &[404, 410]).await?;
        }
        Ok(())
    }
}

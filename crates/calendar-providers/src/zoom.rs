// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::js::{date_parse, encode_uri_component};
use madops_base::json::js_number;
use madops_base::seams::calendar_providers::{Meeting, MeetingBooking, MovedMeeting, OutsideError};
use madops_base::seams::networks::{Call, Method::*, Trouble, TroubleKind, cut, str};
use madops_base::shared::js::slice;
use serde_json::{Value, json};

use crate::http::{auth, basic, form, iso, link_on, list, ok, query, refused, trouble};
use crate::{Access, Driver, Granted, Result};

const TOKEN: &str = "https://zoom.us/oauth/token";
const API: &str = "https://api.zoom.us/v2";

fn meeting_of(value: &Value) -> Option<Meeting> {
    let url = str(&value["join_url"])?;
    let id = str(&value["id"]).map(String::from).or_else(|| value["id"].as_f64().map(js_number))?;
    Some(Meeting { id, url: url.into() })
}

fn zoom_time(start: &str) -> Result<String> {
    let time = iso(start)?;
    Ok(format!("{}Z", time.split('.').next().unwrap_or_default()))
}

fn minutes(start: &str, end: &str) -> Option<i64> {
    Some((((date_parse(end)? - date_parse(start)?) as f64 / 60_000.0).round() as i64).max(1))
}

impl Driver {
    pub fn zoom_url(&self, state: &str, redirect: &str, challenge: &str) -> String {
        let params = query(&[
            ("response_type", "code"),
            ("client_id", &self.app().client_id),
            ("redirect_uri", redirect),
            ("state", state),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256"),
        ]);
        format!("https://zoom.us/oauth/authorize?{params}")
    }

    fn zoom_token(&self, fields: &[(&str, &str)]) -> Call {
        Call { form: Some(form(fields)), ..auth(Post, TOKEN, &basic(&self.app().client_id, &self.app().client_secret)) }
    }

    pub async fn zoom_grant(&self, code: &str, redirect: &str, verifier: &str) -> Result<Granted> {
        let call = self.zoom_token(&[("grant_type", "authorization_code"), ("code", code), ("redirect_uri", redirect), ("code_verifier", verifier)]);
        let body = self.json(call, "Zoom sign-in").await?;
        let access = self.tokens(&body, "Zoom sign-in")?;
        let sealed = str(&body["refresh_token"]).ok_or_else(|| refused("Zoom sign-in: no refresh token"))?.into();
        let me = self.json(auth(Get, format!("{API}/users/me"), &access.header), "Zoom account").await?;
        let id = str(&me["id"]).ok_or_else(|| refused("Zoom sign-in: no user id"))?;
        Ok(Granted { sealed, provider_user_id: id.into(), access, meet: false })
    }

    pub async fn zoom_access(&self, sealed: &str) -> Result<Access> {
        let answer = self.send(self.zoom_token(&[("grant_type", "refresh_token"), ("refresh_token", sealed)])).await?;
        if !ok(answer.status) {
            let error = trouble(&answer, "Zoom token refresh", None);
            if answer.status == 400 && !matches!(&error, OutsideError::Trouble(t) if t.code.as_deref() == Some("invalid_client")) {
                return Err(Trouble::new(TroubleKind::Revoked, format!("Zoom token refresh: 400 {}", slice(&answer.text(), 0, Some(200)))).into());
            }
            return Err(error);
        }
        self.rotated(&answer.json(), "Zoom token refresh", sealed)
    }

    pub async fn zoom_meeting(&self, header: &str, booking: &MeetingBooking, again: bool) -> Result<Meeting> {
        let reference = format!("Booking reference: {}", booking.booking_id);
        if again {
            let mut page = String::new();
            for _ in 0..10 {
                let url = format!("{API}/users/me/meetings?type=upcoming&page_size=300{page}");
                let found = self.json(auth(Get, url, header), "Zoom meeting list").await?;
                for value in list(&found["meetings"]) {
                    if let Some(meeting) = meeting_of(value)
                        && str(&value["agenda"]).unwrap_or_default().contains(&reference)
                    {
                        return Ok(meeting);
                    }
                }
                let Some(token) = str(&found["next_page_token"]) else { break };
                page = format!("&next_page_token={}", encode_uri_component(token));
            }
        }
        let body = json!({
            "topic": cut(&booking.title, 200), "type": 2, "start_time": zoom_time(&booking.start)?,
            "duration": minutes(&booking.start, &booking.end), "timezone": "UTC", "agenda": reference,
            "settings": {"join_before_host": false, "waiting_room": true},
        });
        let made = self.json(Call { json: Some(body), ..auth(Post, format!("{API}/users/me/meetings"), header) }, "Zoom meeting").await?;
        meeting_of(&made).ok_or_else(|| refused("Zoom answered no meeting link"))
    }

    pub async fn zoom_change(&self, header: &str, url: &str, meeting: Option<&MovedMeeting>) -> Result<()> {
        let Some(link) = link_on(url, "zoom.us") else { return Ok(()) };
        let Some(id) = link.path().strip_prefix("/j/").filter(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())) else { return Ok(()) };
        let url = format!("{API}/meetings/{id}");
        if let Some(m) = meeting {
            let body = json!({"topic": cut(&m.title, 200), "start_time": zoom_time(&m.start)?, "duration": minutes(&m.start, &m.end), "timezone": "UTC"});
            self.api(Call { json: Some(body), ..auth(Patch, url, header) }, "Zoom meeting move", &[404, 410]).await?;
        } else {
            self.api(auth(Delete, url, header), "Zoom meeting cancel", &[404, 410]).await?;
        }
        Ok(())
    }
}

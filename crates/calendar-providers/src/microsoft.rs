// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::js::{date_parse, encode_uri_component as encode, node_base64};
use madops_base::json::iso_ms;
use madops_base::seams::calendar_providers::{
    CopyChange, Meeting, MeetingBooking, MovedMeeting, OurEvent, OutsideCalendar, OutsideError, OutsideEvent, Pushed,
};
use madops_base::seams::networks::{
    Call,
    Method::{self, *},
    Trouble, TroubleKind, obj, str,
};
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

use crate::http::{Events, Target, auth, big, copy_answer, form, iso, link_on, list, ok, query, refused, trouble};
use crate::{Access, Driver, Granted, Result, Watch};

const GRAPH: &str = "https://graph.microsoft.com/v1.0";
const PREFER: &str = r#"IdType="ImmutableId", outlook.timezone="UTC""#;
const REF: &str = "String {8d6f0c41-5b2e-4c8a-9a51-2f7d3c6e1b94} Name bookingRef";
const AT: &str = "String {8d6f0c41-5b2e-4c8a-9a51-2f7d3c6e1b94} Name bookingAt";
const LINK: &str = "String {8d6f0c41-5b2e-4c8a-9a51-2f7d3c6e1b94} Name bookingLink";

fn graph(method: Method, url: impl Into<String>, header: &str) -> Call {
    let mut call = auth(method, url, header);
    call.headers.push(("prefer".into(), PREFER.into()));
    call
}

fn utc(text: &str) -> Result<Value> {
    Ok(json!({"dateTime": iso(text)?.trim_end_matches('Z'), "timeZone": "UTC"}))
}

fn instant(value: &Value) -> Option<String> {
    static ZONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[zZ]|[+-][0-9]{2}:[0-9]{2}$").unwrap());
    let at = str(&value["dateTime"])?;
    if ZONE.is_match(at) { date_parse(at) } else { date_parse(&format!("{at}Z")) }.map(iso_ms)
}

fn day(value: &Value) -> Option<String> {
    Some(str(&value["dateTime"])?.chars().take(10).collect())
}

fn property<'a>(event: &'a Value, id: &str) -> Option<&'a str> {
    let entry = list(&event["singleValueExtendedProperties"]).iter().find(|p| str(&p["id"]).is_some_and(|name| name.eq_ignore_ascii_case(id)))?;
    str(&entry["value"])
}

fn place_change(body: &mut Value, current: &Value, link: &str) {
    let mark = property(current, LINK).unwrap_or_default();
    if link == mark {
        return;
    }
    let mut places: Vec<_> = list(&current["locations"]).iter().map(|p| Value::Object(obj(p).clone())).collect();
    let one = &current["location"];
    if places.is_empty() && (str(&one["displayName"]).is_some() || str(&one["locationUri"]).is_some()) {
        places.push(one.clone());
    }
    let previous = places.len();
    if !mark.is_empty() {
        places.retain(|p| str(&p["locationUri"]) != Some(mark) && str(&p["displayName"]) != Some(mark))
    }
    if !link.is_empty() || previous != places.len() {
        if !link.is_empty() {
            places.push(json!({"displayName": link, "locationUri": link}))
        }
        if places.is_empty() { body["location"] = json!({"displayName": ""}) } else { body["locations"] = Value::Array(places) }
    }
    body["singleValueExtendedProperties"].as_array_mut().unwrap().push(json!({"id": LINK, "value": link}));
}

impl Driver {
    fn ms_base(&self) -> String {
        format!("https://login.microsoftonline.com/{}/oauth2/v2.0", encode(self.app().tenant.as_deref().unwrap_or("common")))
    }

    fn ms_scopes(&self) -> &'static str {
        if self.name == "outlook" { "offline_access openid User.Read Calendars.ReadWrite" } else { "offline_access openid User.Read OnlineMeetings.ReadWrite" }
    }

    pub fn microsoft_url(&self, state: &str, redirect: &str, challenge: &str) -> String {
        let params = query(&[
            ("client_id", &self.app().client_id),
            ("response_type", "code"),
            ("redirect_uri", redirect),
            ("response_mode", "query"),
            ("scope", self.ms_scopes()),
            ("state", state),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256"),
            ("prompt", "select_account"),
        ]);
        format!("{}/authorize?{params}", self.ms_base())
    }

    async fn ms_token(&self, extra: &[(&str, &str)], what: &str) -> Result<Value> {
        let mut fields = form(&[("client_id", &self.app().client_id), ("client_secret", &self.app().client_secret), ("scope", self.ms_scopes())]);
        fields.extend(form(extra));
        self.json(Call { form: Some(fields), ..Call::new(Post, format!("{}/token", self.ms_base())) }, what).await
    }

    pub async fn microsoft_grant(&self, code: &str, redirect: &str, verifier: &str) -> Result<Granted> {
        let body = self
            .ms_token(&[("code", code), ("redirect_uri", redirect), ("grant_type", "authorization_code"), ("code_verifier", verifier)], "Microsoft sign-in")
            .await?;
        let access = self.tokens(&body, "Microsoft sign-in")?;
        let sealed = str(&body["refresh_token"]).ok_or_else(|| refused("Microsoft sign-in: no refresh token"))?.into();
        let claims: Value =
            str(&body["id_token"]).and_then(|t| t.split('.').nth(1)).and_then(|s| serde_json::from_slice(&node_base64(s)).ok()).unwrap_or_default();
        if self.name == "teams" && claims["tid"] == "9188040d-6c67-4c5b-b112-36a304b66dad" {
            return Err(refused("Microsoft sign-in: Teams meetings need a work or school account"));
        }
        let me = self.json(auth(Get, format!("{GRAPH}/me?$select=id"), &access.header), "Microsoft account").await?;
        let id = str(&me["id"]).or_else(|| str(&claims["oid"])).ok_or_else(|| refused("Microsoft sign-in: no account id"))?;
        Ok(Granted { sealed, provider_user_id: id.into(), access, meet: false })
    }

    pub async fn microsoft_access(&self, sealed: &str) -> Result<Access> {
        let body = self.ms_token(&[("refresh_token", sealed), ("grant_type", "refresh_token")], "Microsoft token refresh").await?;
        self.rotated(&body, "Microsoft token refresh", sealed)
    }

    pub async fn outlook_calendars(&self, header: &str) -> Result<Vec<OutsideCalendar>> {
        let found = self
            .json(graph(Get, format!("{GRAPH}/me/calendars?$select=id,name,isDefaultCalendar,canEdit,owner&$top=100"), header), "Microsoft calendar list")
            .await?;
        let mut items: Vec<_> = list(&found["value"]).iter().filter(|v| str(&v["id"]).is_some()).collect();
        items.sort_by_key(|v| v["isDefaultCalendar"] != true);
        let owner = |v: &Value| str(&v["owner"]["address"]).map(str::to_lowercase);
        let me = items.first().copied().and_then(owner);
        Ok(items
            .into_iter()
            .map(|v| OutsideCalendar {
                id: str(&v["id"]).unwrap_or_default().into(),
                name: str(&v["name"]).unwrap_or("Calendar").into(),
                own: v["canEdit"] != false && owner(v) == me,
            })
            .collect())
    }

    pub async fn outlook_read(&self, header: &str, ids: &[String], from: &str, to: &str) -> Result<Vec<OutsideEvent>> {
        let mut out = Events::default();
        let expand = encode(&format!("singleValueExtendedProperties($filter=id eq '{REF}' or id eq '{AT}')"));
        for cal in ids {
            let mut url = format!(
                "{GRAPH}/me/calendars/{}/calendarView?startDateTime={}&endDateTime={}&$select=id,subject,start,end,isAllDay,showAs,isCancelled,responseStatus&$expand={expand}&$top=500",
                encode(cal),
                encode(from),
                encode(to)
            );
            for _ in 0..40 {
                let answer = self.api(big(graph(Get, url, header)), "Microsoft calendar view", &[404]).await?;
                if answer.status == 404 {
                    break;
                }
                let found = answer.json();
                for e in list(&found["value"]) {
                    let at = if e["isAllDay"] == true { day } else { instant };
                    let (Some(id), Some(start), Some(end)) = (str(&e["id"]), at(&e["start"]), at(&e["end"])) else { continue };
                    if e["isCancelled"] == true {
                        continue;
                    }
                    if property(e, REF).is_some() {
                        let mut wrote = property(e, AT).unwrap_or_default().split('/');
                        if wrote.next().and_then(date_parse) != date_parse(&start) || wrote.next().and_then(date_parse) != date_parse(&end) {
                            out.add(id, cal, start, end, None, Some(CopyChange::Moved));
                        }
                        continue;
                    }
                    if e["showAs"] == "free" || e["responseStatus"]["response"] == "declined" {
                        continue;
                    }
                    out.add(id, cal, start, end, str(&e["subject"]), None);
                }
                let Some(next) = str(&found["@odata.nextLink"]).filter(|s| s.starts_with(&format!("{GRAPH}/"))) else { break };
                url = next.into();
            }
        }
        Ok(out.all())
    }

    async fn outlook_event(&self, header: &str, cal: &str, our_id: &str) -> Result<Option<String>> {
        let filter = encode(&format!("singleValueExtendedProperties/Any(ep: ep/id eq '{REF}' and ep/value eq '{}')", our_id.replace('\'', "''")));
        let url = format!("{GRAPH}/me/calendars/{}/events?$filter={filter}&$select=id&$top=1", encode(cal));
        let answer = self.send(graph(Get, url, header)).await?;
        if answer.status == 404 {
            return Ok(None);
        }
        let body = copy_answer(answer, "Microsoft event lookup", Target::Calendar)?;
        Ok(str(&body["value"][0]["id"]).map(String::from))
    }

    async fn places(&self, header: &str, id: &str) -> Result<Value> {
        let link = encode(&format!("singleValueExtendedProperties($filter=id eq '{LINK}')"));
        let url = format!("{GRAPH}/me/events/{}?$select=location,locations&$expand={link}", encode(id));
        let answer = self.send(graph(Get, url, header)).await?;
        if ok(answer.status) {
            return Ok(answer.json());
        }
        let error = trouble(&answer, "Microsoft event read", None);
        if matches!(error.kind(), Some(TroubleKind::Revoked | TroubleKind::Throttled | TroubleKind::Unavailable)) {
            return Err(error);
        }
        let OutsideError::Trouble(t) = error else { return Err(error) };
        Err(Trouble::new(TroubleKind::Unavailable, format!("{}; the event is left as it is until it can be read", t.message)).with_code(t.code).into())
    }

    pub async fn outlook_push(&self, header: &str, cal: &str, event: &OurEvent, again: bool) -> Result<Pushed> {
        let found = if again { self.outlook_event(header, cal, &event.our_id).await? } else { None };
        let mut body = json!({
            "subject": event.title, "start": utc(&event.start)?, "end": utc(&event.end)?, "showAs": "busy",
            "singleValueExtendedProperties": [{"id": REF, "value": event.our_id}, {"id": AT, "value": format!("{}/{}", event.start, event.end)}],
        });
        let link = event.video_url.as_deref().unwrap_or_default();
        if let Some(id) = found {
            place_change(&mut body, &self.places(header, &id).await?, link);
            let answer = self.send(Call { json: Some(body), ..graph(Patch, format!("{GRAPH}/me/events/{}", encode(&id)), header) }).await?;
            copy_answer(answer, "Microsoft event update", Target::Event)?;
            return Ok(Pushed { event_id: id });
        }
        if !link.is_empty() {
            body["location"] = json!({"displayName": link, "locationUri": link});
            body["singleValueExtendedProperties"].as_array_mut().unwrap().push(json!({"id": LINK, "value": link}));
        }
        body["transactionId"] = json!(event.our_id);
        let answer = self.send(Call { json: Some(body), ..graph(Post, format!("{GRAPH}/me/calendars/{}/events", encode(cal)), header) }).await?;
        let made = copy_answer(answer, "Microsoft event create", Target::Calendar)?;
        let id = str(&made["id"]).ok_or_else(|| refused("Microsoft answered no event id"))?;
        Ok(Pushed { event_id: id.into() })
    }

    pub async fn outlook_remove(&self, header: &str, cal: &str, our_id: &str) -> Result<()> {
        if let Some(id) = self.outlook_event(header, cal, our_id).await? {
            self.api(graph(Delete, format!("{GRAPH}/me/events/{}", encode(&id)), header), "Microsoft event delete", &[404]).await?;
        }
        Ok(())
    }

    pub async fn outlook_watch(&self, header: &str, account: &str, old: Option<&Watch>) -> Result<Option<Watch>> {
        let expires_at = self.p.now() + 4_200 * 60_000;
        let expiration = iso_ms(expires_at);
        if let Some(old) = old {
            let call = auth(Patch, format!("{GRAPH}/subscriptions/{}", encode(&old.id)), header);
            let renewed = self.api(Call { json: Some(json!({"expirationDateTime": expiration})), ..call }, "Microsoft subscription renewal", &[404]).await?;
            if ok(renewed.status) {
                return Ok(Some(Watch { id: old.id.clone(), resource_id: None, expires_at }));
            }
        }
        let body = json!({
            "changeType": "created,updated,deleted", "notificationUrl": self.hook(crate::routes::GRAPH_NOTIFY)?,
            "lifecycleNotificationUrl": self.hook(crate::routes::GRAPH_LIFECYCLE)?, "resource": "me/events",
            "expirationDateTime": expiration, "clientState": self.mac("graph-subscription", account)?,
        });
        let made = self.json(Call { json: Some(body), ..graph(Post, format!("{GRAPH}/subscriptions"), header) }, "Microsoft subscription").await?;
        let id = str(&made["id"]).ok_or_else(|| refused("Microsoft answered no subscription id"))?;
        let expires_at = str(&made["expirationDateTime"]).and_then(date_parse).unwrap_or(expires_at);
        Ok(Some(Watch { id: id.into(), resource_id: None, expires_at }))
    }

    pub async fn outlook_unwatch(&self, header: &str, watch: &Watch) -> Result<()> {
        self.api(auth(Delete, format!("{GRAPH}/subscriptions/{}", encode(&watch.id)), header), "Microsoft subscription delete", &[404]).await?;
        Ok(())
    }

    pub async fn teams_meeting(&self, header: &str, booking: &MeetingBooking) -> Result<Meeting> {
        let body = json!({"externalId": booking.booking_id, "startDateTime": booking.start, "endDateTime": booking.end, "subject": booking.title});
        let call = auth(Post, format!("{GRAPH}/me/onlineMeetings/createOrGet"), header);
        let made = self.json(Call { json: Some(body), ..call }, "Microsoft Teams meeting").await?;
        let (Some(id), Some(url)) = (str(&made["id"]), str(&made["joinWebUrl"]).or_else(|| str(&made["joinUrl"]))) else {
            return Err(refused("Microsoft answered no meeting link"));
        };
        Ok(Meeting { id: id.into(), url: url.into() })
    }

    pub async fn teams_change(&self, header: &str, url: &str, meeting: Option<&MovedMeeting>) -> Result<()> {
        if link_on(url, "teams.microsoft.com").is_none() {
            return Ok(());
        }
        let filter = encode(&format!("JoinWebUrl eq '{}'", url.replace('\'', "''")));
        let found = self.json(auth(Get, format!("{GRAPH}/me/onlineMeetings?$filter={filter}"), header), "Microsoft Teams meeting lookup").await?;
        let Some(id) = str(&found["value"][0]["id"]) else { return Ok(()) };
        let url = format!("{GRAPH}/me/onlineMeetings/{}", encode(id));
        if let Some(m) = meeting {
            let body = json!({"startDateTime": m.start, "endDateTime": m.end, "subject": m.title});
            self.api(Call { json: Some(body), ..auth(Patch, url, header) }, "Microsoft Teams meeting move", &[404, 410]).await?;
        } else {
            self.api(auth(Delete, url, header), "Microsoft Teams meeting cancel", &[404, 410]).await?;
        }
        Ok(())
    }
}

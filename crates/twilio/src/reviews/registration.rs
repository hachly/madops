// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use super::*;
use crate::{client::registration_words, front::form_params, settings::sid};
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use madops_base::{front::Incoming, kit::twilio_signature_matches, z};
use regex::Regex;
use std::sync::LazyLock;

const STREAM_TYPES: &[&str] = &[
    "com.twilio.messaging.compliance.brand-registration.brand-registered",
    "com.twilio.messaging.compliance.brand-registration.brand-failure",
    "com.twilio.messaging.compliance.brand-registration.brand-unverified",
    "com.twilio.messaging.compliance.brand-registration.brand-verified",
    "com.twilio.messaging.compliance.brand-registration.brand-vetted-verified",
    "com.twilio.messaging.compliance.brand-registration.brand-secondary-vetting-failure",
    "com.twilio.messaging.compliance.campaign-registration.campaign-approved",
    "com.twilio.messaging.compliance.campaign-registration.campaign-failure",
    "com.twilio.messaging.compliance.campaign-registration.campaign-suspended",
];
const REGISTRATION_TYPES: &[(&str, &str)] = &[
    (
        "com.twilio.messaging.compliance.number-registration.pending",
        "pending",
    ),
    (
        "com.twilio.messaging.compliance.number-registration.successful",
        "registered",
    ),
    (
        "com.twilio.messaging.compliance.number-registration.failed",
        "failed",
    ),
];
const DEREGISTRATION_TYPES: &[(&str, &str)] = &[
    (
        "com.twilio.messaging.compliance.number-deregistration.pending",
        "pending",
    ),
    (
        "com.twilio.messaging.compliance.number-deregistration.successful",
        "done",
    ),
    (
        "com.twilio.messaging.compliance.number-deregistration.failed",
        "failed",
    ),
];

impl Signed<'_> {
    pub(super) async fn streams_for(&self) -> Result<String, TwilioError> {
        let name = format!("mados reviews {}", self.account);
        let sinks = self.get("events", "/v1/Sinks").await?;
        if let Some(sid) = array(&sinks["sinks"])
            .iter()
            .find(|s| s["description"] == name)
            .and_then(|s| s["sid"].as_str())
        {
            return Ok(sid.to_owned());
        }
        let config = stringify(
            &json!({"destination":self.client.review_callback(),"method":"POST","batch_events":false}),
        );
        let sink = sid_of(
            self.post(
                "events",
                "/v1/Sinks",
                json!({"Description":name,"SinkType":"webhook","SinkConfiguration":config}),
            )
            .await?,
            "DG",
        )?;
        let types = STREAM_TYPES
            .iter()
            .map(|t| stringify(&json!({"type":t})))
            .collect::<Vec<_>>();
        self.post(
            "events",
            "/v1/Subscriptions",
            json!({"Description":name,"SinkSid":sink,"Types":types}),
        )
        .await?;
        Ok(sink)
    }
    async fn registration_streams(&self) -> Result<(), TwilioError> {
        let sink = self.streams_for().await?;
        let name = format!("mados registrations {}", self.account);
        let listed = self
            .list("events", "/v1/Subscriptions", json!({"SinkSid":sink}))
            .await?;
        if array(&listed["subscriptions"])
            .iter()
            .any(|s| s["description"] == name)
        {
            return Ok(());
        }
        let types = REGISTRATION_TYPES
            .iter()
            .chain(DEREGISTRATION_TYPES)
            .map(|(t, _)| stringify(&json!({"type":t})))
            .collect::<Vec<_>>();
        self.post(
            "events",
            "/v1/Subscriptions",
            json!({"Description":name,"SinkSid":sink,"Types":types}),
        )
        .await?;
        Ok(())
    }
    async fn join(&self, service: &str, number: &str) -> Result<(), TwilioError> {
        self.post(
            "messaging",
            &format!("/v1/Services/{service}/PhoneNumbers"),
            json!({"PhoneNumberSid":number}),
        )
        .await?;
        Ok(())
    }
    async fn leave(
        &self,
        service: &str,
        number: &str,
        from: &str,
        leaving: &mut Option<String>,
    ) -> Result<bool, TwilioError> {
        self.client
            .joining(number, self.account, service, Some(Some(from)))
            .await?;
        match self
            .delete(&format!("/v1/Services/{from}/PhoneNumbers/{number}"))
            .await
        {
            Ok(_) => {
                *leaving = Some(from.into());
                Ok(true)
            }
            Err(e) => {
                self.client
                    .joining(number, self.account, service, Some(leaving.as_deref()))
                    .await?;
                if e.status == 404 { Ok(false) } else { Err(e) }
            }
        }
    }
}

struct Registration<'a> {
    id: &'a str,
    number: &'a str,
    service: Option<&'a str>,
    status: &'static str,
    at: f64,
    deregistration: Option<&'static str>,
    reason: Option<String>,
}
fn registration<'a>(event: &'a Value, account: &str) -> Option<Registration<'a>> {
    static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new("errors/([0-9]+)").unwrap());
    let kind = text(&event["type"]);
    let status = REGISTRATION_TYPES
        .iter()
        .find_map(|(k, s)| (*k == kind).then_some(*s));
    let deregistration = DEREGISTRATION_TYPES
        .iter()
        .find_map(|(k, s)| (*k == kind).then_some(*s));
    let data = &event["data"];
    if (status.is_none() && deregistration.is_none()) || data["accountsid"] != account {
        return None;
    }
    let id = event["id"].as_str()?;
    let number = data["phonenumbersid"].as_str()?;
    let stamp = z::coerce_number()
        .parse(&data["timestamp"])
        .ok()
        .and_then(|n| n.as_f64())
        .filter(|n| n.is_finite() && *n > 0.0);
    let at = stamp.or_else(|| date_parse(text(&event["time"])).map(|s| s as f64))?;
    let reason = if status == Some("failed") || deregistration == Some("failed") {
        let code = CODE.captures(text(&data["failureReason"]));
        let what = if deregistration.is_none() {
            "register the number"
        } else {
            "take the number out of the campaign it was in"
        };
        Some(registration_words(what, code.as_ref().map(|c| &c[1])))
    } else {
        None
    };
    Some(Registration {
        id,
        number,
        service: data["messagingservicesid"].as_str(),
        status: status.unwrap_or("failed"),
        at,
        deregistration,
        reason,
    })
}

impl Twilio {
    pub(crate) async fn join_campaign(
        &self,
        number_ref: &str,
        campaign_ref: &str,
    ) -> Result<Done<CampaignJoined>, Error> {
        let campaign = self.review(campaign_ref).await?;
        let Some((account, service)) = campaign
            .as_ref()
            .filter(|r| r.status != "withdrawn")
            .and_then(|r| Some((r.account.as_str(), r.resource("service")?)))
        else {
            return Ok(Done::refused("The carrier does not know this campaign."));
        };
        let Some(number) = self
            .number_by_ref(number_ref)
            .await?
            .filter(|r| r.account_sid == account)
            .and_then(|r| r.number_sid)
        else {
            return Ok(Done::refused(
                "The number is not in service in the campaign’s carrier account.",
            ));
        };
        let call = self.review_sign_in(account).await?;
        if let Err(e) = call.registration_streams().await {
            fail(&e);
            return Ok(Done::refused(carrier_words(
                &e,
                Some(
                    "The carrier's registration updates for the number could not be set up, so it was not added.",
                ),
            )));
        }
        let mut leaving = self.registration(&number).await?.and_then(|r| r.leaving);
        self.joining(&number, account, service, None).await?;
        let mut left = leaving.is_some();
        let result: Result<(), TwilioError> = async {
            if let Err(e) = call.join(service, &number).await {
                match e.code.as_deref() {
                    Some("21712") => {
                        let mut seen = HashSet::new();
                        for row in self.campaigns_of(account).await? {
                            if let Some(other) = row.resource("service")
                                && other != service
                                && seen.insert(other.to_owned())
                                && call.leave(service, &number, other, &mut leaving).await?
                            {
                                left = true;
                            }
                        }
                    }
                    Some("21710") => {
                        left = call.leave(service, &number, service, &mut leaving).await?
                    }
                    _ => return Err(e),
                }
                call.join(service, &number).await?;
            }
            self.moved(&number).await?;
            Ok(())
        }
        .await;
        if let Err(e) = result {
            if !left {
                return Ok(Done::refused(carrier_words(&e, None)));
            }
            fail(e);
        }
        Ok(Done::Ok(CampaignJoined {
            registered: Some(false),
        }))
    }

    async fn campaign_ref(&self, account: &str, service: &str) -> Result<Option<String>, Error> {
        Ok(self
            .campaigns_of(account)
            .await?
            .into_iter()
            .find(|r| r.status != "withdrawn" && r.resources["service"] == service)
            .map(|r| r.reference))
    }

    async fn deliver_registration(
        &self,
        account: &str,
        key: &str,
        data: Value,
    ) -> Result<(), Error> {
        let call = self.review_sign_in(account).await?;
        let (status, _) = self
            .phone_event(account, &call.token, key, "registration", data)
            .await?;
        if !(200..300).contains(&status) && status != 404 {
            return Err(Error::other(format!(
                "the phone module did not take a registration (HTTP {status})"
            )));
        }
        Ok(())
    }

    pub(super) async fn finish_move(
        &self,
        account: &str,
        id: &str,
        number: &str,
        service: Option<&str>,
        state: &str,
        reason: Option<&str>,
    ) -> Result<(), Error> {
        let row = self.registration(number).await?;
        let held = self.number_by_sid(number).await?;
        let (Some(row), Some(held)) = (row, held) else {
            return Ok(());
        };
        if row.leaving.is_none()
            || (service.is_some() && service != row.leaving.as_deref())
            || state == "pending"
        {
            return Ok(());
        }
        let campaign = self.campaign_ref(account, &row.service).await?;
        let failed = if state == "failed" {
            Some(reason.unwrap_or("The carrier could not take the number out of the campaign it was in. Try again, or contact support if it fails again.").to_owned())
        } else {
            let call = self.review_sign_in(account).await?;
            match call.join(&row.service, number).await {
                Ok(()) => None,
                Err(e) if e.code.as_deref() == Some("21710") => None,
                Err(e) if !refusal(&e) => return Err(e.into()),
                Err(_) if state != "done" && row.asked_hours < 72.0 => return Ok(()),
                Err(e) => Some(carrier_words(
                    &e,
                    Some("The carrier did not add the number to the campaign."),
                )),
            }
        };
        self.moved(number).await?;
        if let Some(reason) = failed {
            let mut data = json!({"numberRef":held.reference,"status":"failed","reason":reason});
            if let Some(c) = campaign {
                data["campaignRef"] = json!(c);
            }
            self.deliver_registration(account, &format!("move:{id}"), data)
                .await?;
        }
        Ok(())
    }

    async fn in_service(&self, account: &str, service: &str, number: &str) -> Result<bool, Error> {
        let call = self.review_sign_in(account).await?;
        match call
            .get(
                "messaging",
                &format!("/v1/Services/{service}/PhoneNumbers/{number}"),
            )
            .await
        {
            Ok(_) => Ok(true),
            Err(e) if e.status == 404 => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    async fn report_registration(&self, account: &str, r: Registration<'_>) -> Result<(), Error> {
        let Some(held) = self
            .number_by_sid(r.number)
            .await?
            .filter(|n| n.account_sid == account)
        else {
            return Ok(());
        };
        let Some(service) = r.service else {
            if let Some(state) = r.deregistration {
                self.finish_move(account, r.id, r.number, None, state, r.reason.as_deref())
                    .await?;
            }
            return Ok(());
        };
        let row = self.registration(r.number).await?;
        let removed = r.deregistration == Some("done")
            && row
                .as_ref()
                .is_some_and(|m| m.leaving.is_none() && m.service == service)
            && !self.in_service(account, service, r.number).await?;
        if let Some(state) = r.deregistration
            && !removed
        {
            return self
                .finish_move(
                    account,
                    r.id,
                    r.number,
                    Some(service),
                    state,
                    r.reason.as_deref(),
                )
                .await;
        }
        if row.is_none() {
            self.joining(r.number, account, service, None).await?;
        }
        if !self.registration_event(r.number, service, r.at).await? {
            return Ok(());
        }
        let mut data = json!({"numberRef":held.reference,"status":if removed{"failed"}else{r.status},"at":r.at});
        if let Some(campaign) = self.campaign_ref(account, service).await? {
            data["campaignRef"] = json!(campaign);
        }
        if removed {
            data["reason"] = json!("Twilio took the number out of the campaign.");
        } else if let Some(reason) = r.reason {
            data["reason"] = json!(reason);
        }
        self.deliver_registration(account, &format!("registration:{}", r.id), data)
            .await
    }

    pub(crate) async fn review_route(
        self: &Arc<Self>,
        request: &Incoming,
    ) -> Result<Response, Error> {
        let bytes = request.body.as_deref().unwrap_or_default();
        let body =
            String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes));
        let query = |name: &str| {
            request
                .url
                .query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, s)| s.into_owned())
        };
        if query("port").as_deref() == Some("1") {
            if let Ok(v) = serde_json::from_str::<Value>(&body)
                && let Some(named) = v["port_in_request_sid"].as_str().filter(|s| sid(s, "KW"))
                && let Some(pending) = self.touch_port(named).await?
            {
                let client = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = client.check_and_report(pending).await {
                        fail(e);
                    }
                });
            }
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        let signature = request.header("x-twilio-signature").unwrap_or_default();
        let mut url = self.review_callback();
        if let Some(q) = request.url.query().filter(|q| !q.is_empty()) {
            url.push('?');
            url.push_str(q);
        }
        let json = request
            .header("content-type")
            .is_some_and(|s| s.to_ascii_lowercase().starts_with("application/json"));
        let params = if json {
            json!({})
        } else if let Some(params) = form_params(&body) {
            params
        } else {
            return Ok(StatusCode::FORBIDDEN.into_response());
        };
        if signature.is_empty() || (json && query("bodySHA256") != Some(sha256_hex(&body))) {
            return Ok(StatusCode::FORBIDDEN.into_response());
        }
        let parsed = if json {
            serde_json::from_str::<Value>(&body).unwrap_or_default()
        } else {
            Value::Null
        };
        let events = parsed
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(&parsed));
        let accounts = if json {
            events
                .iter()
                .filter_map(|e| {
                    let d = &e["data"];
                    ["accountsid", "account_sid", "AccountSid"]
                        .iter()
                        .find_map(|k| d.get(*k).filter(|v| !v.is_null()))?
                        .as_str()
                })
                .collect::<Vec<_>>()
        } else {
            vec![text(&params["AccountSid"])]
        };
        let mut seen = HashSet::new();
        let schema = z::record(
            z::string().regex("^[A-Za-z][A-Za-z0-9_]{0,63}$", None),
            z::string().max(4000),
        );
        let mut verified = false;
        for account in accounts {
            if !seen.insert(account) || !sid(account, "AC") {
                continue;
            }
            let Some(token) = self
                .find_connection(account)
                .await?
                .and_then(|c| c.secrets.into_iter().next())
            else {
                continue;
            };
            if twilio_signature_matches(
                &params,
                &signature,
                &[token],
                std::slice::from_ref(&url),
                &schema,
            )
            .is_none()
            {
                continue;
            }
            verified = true;
            if json {
                for event in events {
                    if let Some(r) = registration(event, account) {
                        self.report_registration(account, r).await?;
                    }
                }
            }
            let client = self.clone();
            let account = account.to_owned();
            tokio::spawn(async move {
                if let Err(e) = client.sweep_reviews(Some(&account)).await {
                    fail(e);
                }
            });
        }
        Ok(if verified {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::FORBIDDEN
        }
        .into_response())
    }
}

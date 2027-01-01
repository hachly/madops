// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use axum::{
    body::{Body, to_bytes},
    http::{Method, Request},
};
use madops_base::front::{
    Reply,
    routes::{routes as table, via_front},
    start::url_host,
};
use madops_base::identity::crypto::{hex, hmac_sha256};
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::Api;
use madops_base::seams::declared::ai::{SipCalls, put_sip_calls};
use madops_base::seams::declared::platform::{
    OwnCarrierLine, OwnProviderCheck, OwnProviderChecked, OwnProviderEvents, OwnProviderKind, OwnProviderVerdict, add_own_provider_check,
};
use madops_base::{Platform, error::Error};
use regex::Regex;
use serde_json::{Value, json};

use super::{LiveKit, field, participant_kind, values};
use crate::refusals::js_slice;
use crate::voice::sip_carrier::{SIP_CARRIER, SipKeys, e164, is_e164, sip_keys, sub_account_of_sip_room};

struct Carrier {
    rooms: Arc<LiveKit>,
    event_key: [u8; 32],
    hook: String,
    deliver: Api,
}

pub(super) fn install(platform: &Platform, rooms: Arc<LiveKit>) -> Result<(), Error> {
    let carrier = Arc::new(Carrier {
        rooms,
        event_key: platform.key("sip-carrier-events")?,
        hook: platform.settings()?.hook_base.trim_end_matches('/').to_owned(),
        deliver: via_front(&platform.seams),
    });
    add_own_provider_check(&platform.seams, carrier.clone());
    put_sip_calls(&platform.seams, carrier.clone());
    platform.seams.put(carrier);
    Ok(())
}

pub(crate) fn routes(platform: &Platform) -> axum::Router {
    let routes = table(platform);
    let Some(carrier) = platform.seams.find::<Carrier>() else {
        return routes.done();
    };
    let host = url_host(&carrier.hook);
    routes
        .on(
            Method::POST,
            "/livekit/events",
            Some(Arc::new(move |h| host.as_deref() == Some(h))),
            move |r| {
                let carrier = carrier.clone();
                async move {
                    let bytes = r.body.as_deref().unwrap_or_default();
                    let body = String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes));
                    let status = carrier.receive(&body, &r.header("authorization").unwrap_or_default()).await;
                    Reply::default().empty(status)
                }
            },
        )
        .done()
}

fn name(sub: &str) -> String {
    format!("madOS SIP carrier {sub}")
}

fn caller(attrs: &Value) -> String {
    static ASSERTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<?(?:sips?|tel):([^@;>]+)").expect("pattern"));
    if let Some(caps) = ASSERTED.captures(attrs["sip.pai"].as_str().unwrap_or_default()) {
        let number = e164(&caps[1]);
        if is_e164(&number) {
            return number;
        }
    }
    let phone = e164(attrs["sip.phoneNumber"].as_str().unwrap_or_default());
    if phone.is_empty() { "anonymous".into() } else { phone }
}

fn event_time(event: &Value) -> Option<i64> {
    let person = &event["participant"];
    let kind = &person["kind"];
    let attrs = &person["attributes"];
    if [&event["room"], person, attrs].iter().any(|v| !v.is_null() && !v.is_object())
        || [&event["room"]["name"], &event["event"], &event["id"], &person["identity"]]
            .iter()
            .any(|v| !v.is_null() && !v.is_string())
        || (!kind.is_null() && !kind.is_string() && !kind.is_i64())
        || attrs.as_object().is_some_and(|a| a.values().any(|v| !v.is_string()))
    {
        return None;
    }
    match field(event, "createdAt", "created_at") {
        Value::Null => Some(0),
        Value::String(s) => {
            if s.trim().is_empty() {
                Some(0)
            } else {
                s.trim().parse().ok()
            }
        }
        n => n.as_i64(),
    }
}

impl Carrier {
    fn secret(&self, sub: &str) -> String {
        hex(&hmac_sha256(&self.event_key, sub.as_bytes()))
    }

    async fn listed(&self, method: &str, sub: &str) -> Result<Vec<Value>, Error> {
        let result = self.rooms.client.rpc(method, json!({})).await?;
        let name = name(sub);
        Ok(values(&result["items"]).iter().filter(|row| row["name"] == name).cloned().collect())
    }

    async fn remove_rules(&self, rules: &[Value]) -> Result<(), Error> {
        for rule in rules {
            self.rooms
                .client
                .rpc(
                    "DeleteSIPDispatchRule",
                    json!({"sipDispatchRuleId":field(rule,"sipDispatchRuleId","sip_dispatch_rule_id")}),
                )
                .await?;
        }
        Ok(())
    }

    async fn setup(&self, sub: &str, keys: &SipKeys) -> Result<(), Error> {
        let client = &self.rooms.client;
        let name = name(sub);
        let mut info =
            json!({"name":name,"numbers":keys.numbers,"allowedAddresses":keys.addresses,"headersToAttributes":{"P-Asserted-Identity":"sip.pai"}});
        if !keys.username.is_empty() {
            info["authUsername"] = json!(keys.username);
        }
        if !keys.password.is_empty() {
            info["authPassword"] = json!(keys.password);
        }
        let trunks = self.listed("ListSIPInboundTrunk", sub).await?;
        let trunk = if let Some(existing) = trunks.first() {
            let id = field(existing, "sipTrunkId", "sip_trunk_id");
            info["sipTrunkId"] = id.clone();
            client.rpc("UpdateSIPInboundTrunk", json!({"sipTrunkId":id,"replace":info})).await?
        } else {
            client.rpc("CreateSIPInboundTrunk", json!({"trunk":info})).await?
        };
        let ids = json!([field(&trunk, "sipTrunkId", "sip_trunk_id")]);
        let rules = self.listed("ListSIPDispatchRule", sub).await?;
        if !rules.iter().any(|r| field(r, "trunkIds", "trunk_ids") == &ids) {
            self.remove_rules(&rules).await?;
            client
                .rpc(
                    "CreateSIPDispatchRule",
                    json!({"rule":{"dispatchRuleCallee":{"roomPrefix":format!("{sub}.sip"),"randomize":true}},"trunkIds":ids,"name":name}),
                )
                .await?;
        }
        Ok(())
    }

    async fn report(&self, sub: &str, room: &str, data: Value) -> Option<String> {
        let mut merged = json!({"carrierCallId":format!("sip:{room}")});
        merged.as_object_mut()?.extend(data.as_object()?.clone());
        let payload = stringify(&json!({"id":format!("sip:{room}:{}",data["event"].as_str()?),"type":"call","data":merged}));
        let signature = hex(&hmac_sha256(self.secret(sub).as_bytes(), payload.as_bytes()));
        let body = stringify(&json!({"provider":SIP_CARRIER,"connection":sub,"payload":payload,"signature":signature}));
        let request = Request::post(format!("{}/phone/events/receive", self.hook))
            .header("content-type", "application/json")
            .body(Body::from(body));
        let Ok(request) = request else { return Some("sip:again".into()) };
        let result = (self.deliver)(request).await;
        match result.status().as_u16() {
            409 | 429 | 500.. => return Some("sip:again".into()),
            200..300 => {}
            _ => return Some("sip:refused".into()),
        }
        let bytes = to_bytes(result.into_body(), usize::MAX).await.ok()?;
        let body: Value = serde_json::from_slice(&bytes).ok()?;
        body.pointer("/data/routing/action")?.as_str().map(str::to_owned)
    }

    async fn receive(&self, body: &str, jwt: &str) -> u16 {
        let Some(event) = self.rooms.client.event(body, jwt) else { return 401 };
        let Some(time) = event_time(&event) else { return 401 };
        let room = event["room"]["name"].as_str().unwrap_or_default();
        let Some(sub) = sub_account_of_sip_room(room) else { return 204 };
        let person = &event["participant"];
        let kind = participant_kind(person);
        let event_type = match (event["event"].as_str(), kind) {
            (Some("participant_joined"), Some(3)) => {
                let attrs = &person["attributes"];
                let data =
                    json!({"event":"ringing","from":caller(attrs),"to":e164(attrs["sip.trunkPhoneNumber"].as_str().unwrap_or_default()),"room":room});
                match self.report(&sub, room, data).await.as_deref() {
                    Some("sip:again") => return 503,
                    None | Some("bridge") => {}
                    _ => {
                        if let Err(err) = self.rooms.client.rpc("DeleteRoom", json!({"room":room})).await {
                            crate::report_failure("sip-carrier", "sip-carrier", &err.to_string());
                        }
                    }
                }
                return 204;
            }
            (Some("participant_joined"), Some(0 | 4)) => "answered",
            (Some("participant_left"), Some(3)) | (Some("room_finished"), _) => "completed",
            _ => return 204,
        };
        let mut data = json!({"event":event_type});
        if time > 0 {
            data["at"] = json!(iso_ms(time.saturating_mul(1000)));
        }
        match self.report(&sub, room, data).await.as_deref() {
            Some("sip:again" | "sip:refused") => 503,
            _ => 204,
        }
    }
}

#[async_trait]
impl SipCalls for Carrier {
    async fn hangup(&self, reference: &str) -> Result<bool, Error> {
        let Some(room) = reference.strip_prefix("sip:").filter(|s| sub_account_of_sip_room(s).is_some()) else {
            return Ok(false);
        };
        self.rooms.client.rpc("DeleteRoom", json!({"room":room})).await?;
        Ok(true)
    }
}

#[async_trait]
impl OwnProviderCheck for Carrier {
    fn claims(&self, kind: OwnProviderKind, provider: &str) -> bool {
        kind == OwnProviderKind::Phone && provider == SIP_CARRIER
    }
    async fn verify(&self, _provider: &str, keys: &BTreeMap<String, String>, sub: Option<&str>) -> Result<OwnProviderVerdict, Error> {
        let Some(sub) = sub else {
            return Ok(OwnProviderVerdict::refused(
                "this install has no SIP service set up for carriers to send calls to.",
            ));
        };
        let checked = match sip_keys(&keys.iter().map(|(k, v)| (k.clone(), v.clone())).collect::<Vec<_>>()) {
            Ok(c) => c,
            Err(why) => return Ok(OwnProviderVerdict::refused(why)),
        };
        if let Err(e) = self.setup(sub, &checked).await {
            return Ok(OwnProviderVerdict::refused(js_slice(
                &format!("our SIP service refused the setup: {e}"),
                300,
            )));
        }
        let lines = checked
            .numbers
            .iter()
            .map(|n| OwnCarrierLine {
                number: n.clone(),
                abilities: vec!["voice".into()],
                messaging_profile_id: None,
                voice_connection_id: None,
            })
            .collect();
        Ok(OwnProviderVerdict::Ok(OwnProviderChecked {
            numbers: checked.numbers,
            lines: Some(lines),
            events: Some(OwnProviderEvents {
                provider: SIP_CARRIER.into(),
                account: sub.into(),
                secret: self.secret(sub),
            }),
            host: Some(self.rooms.domain.clone()),
            ..Default::default()
        }))
    }
    async fn forget(&self, _provider: &str, sub: &str) -> Result<(), Error> {
        self.remove_rules(&self.listed("ListSIPDispatchRule", sub).await?).await?;
        for t in self.listed("ListSIPInboundTrunk", sub).await? {
            self.rooms
                .client
                .rpc("DeleteSIPTrunk", json!({"sipTrunkId":field(&t,"sipTrunkId","sip_trunk_id")}))
                .await?;
        }
        Ok(())
    }
}

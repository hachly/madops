// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod carrier;
mod rpc;

use std::sync::Arc;

use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::front::http_client::{FetchOptions, Response};
use madops_base::identity::crypto::{hex, hmac_sha256, random_bytes};
use madops_base::json::stringify;
use madops_base::shared::js::trim;
use madops_base::url::form_urlencoded;
use madops_base::{Platform, error::Error};
use serde_json::{Value, json};

use crate::ports::{RoomsError, RoomsPort};
use crate::provider_http::transport;
use rpc::Client;

pub(crate) use carrier::routes;

pub(crate) struct LiveKit {
    client: Client,
    url: String,
    project: String,
    event_secret: String,
    pub domain: String,
    trunk: Option<String>,
    worker: Option<String>,
    dev: bool,
    handover: bool,
}

pub(crate) struct SetupFailure(pub Error);

pub fn install(platform: &Platform) -> Result<Option<Arc<LiveKit>>, Error> {
    let Some(url) = platform.env("LIVEKIT_URL") else { return Ok(None) };
    let need = |name: &str| {
        platform
            .env(name)
            .map(str::to_owned)
            .ok_or_else(|| Error::other(format!("LiveKit is set up (LIVEKIT_URL) but {name} is missing")))
    };
    let rooms = Arc::new(LiveKit {
        client: Client {
            origin: platform.env("LIVEKIT_API_URL").unwrap_or(url).into(),
            key: need("LIVEKIT_API_KEY")?,
            secret: need("LIVEKIT_API_SECRET")?,
            clock: platform.clock.clone(),
            send: transport(),
            regions: Default::default(),
        },
        url: url.into(),
        project: need("LIVEKIT_PROJECT")?,
        event_secret: need("VOICE_EVENT_SECRET")?,
        domain: need("LIVEKIT_SIP_DOMAIN")?,
        trunk: platform
            .env("LIVEKIT_OUTBOUND_TRUNK")
            .map(trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        worker: platform.env("VOICE_WORKER_URL").map(str::to_owned),
        dev: platform.env("MADOS_ENVIRONMENT") == Some("staging"),
        handover: platform.env("VOICE_HANDOVER") == Some("1"),
    });
    carrier::install(platform, rooms.clone())?;
    platform.seams.put(rooms.clone());
    Ok(Some(rooms))
}

fn field<'a>(obj: &'a Value, name: &str, proto: &str) -> &'a Value {
    obj.get(name).unwrap_or(&obj[proto])
}

fn values(list: &Value) -> &[Value] {
    list.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn participant_kind(p: &Value) -> Option<i64> {
    if !p.is_object() {
        return None;
    }
    match p["kind"].as_str() {
        Some("SIP") => Some(3),
        Some("AGENT") => Some(4),
        Some("INGRESS") => Some(1),
        Some("EGRESS") => Some(2),
        Some("CONNECTOR") => Some(5),
        _ => Some(p["kind"].as_i64().unwrap_or(0)),
    }
}

impl LiveKit {
    pub fn sip_address(&self, room: &str) -> String {
        format!("sip:{room}@{}", self.domain)
    }

    async fn join(&self, room: &str, metadata: &Value, again: bool) -> Result<(), Error> {
        let Some(worker) = &self.worker else { return Ok(()) };
        let mut data = json!({"room":room,"token":self.client.join(room,"agent",true)?});
        if self.dev && metadata["worker"] == "dev" {
            data["agent"] = json!("mados-voice-dev");
        }
        if again {
            data["again"] = json!(true);
        }
        let body = stringify(&data).into_bytes();
        let signature = hex(&hmac_sha256(self.event_secret.as_bytes(), &body));
        let answer = (self.client.send)(
            format!("{worker}/join"),
            FetchOptions {
                method: Some("POST".into()),
                headers: vec![("content-type".into(), "application/json".into()), ("x-signature".into(), signature)],
                body: Some(body),
                ..Default::default()
            },
        )
        .await
        .map_err(|e| Error::other(e.to_string()))?;
        if !(200..300).contains(&answer.status) {
            return Err(Error::other(format!("the voice worker would not join {room}: {}", answer.status)));
        }
        Ok(())
    }

    async fn worker_get(&self, path: &str, timeout: u64) -> Result<Option<Response>, Error> {
        let Some(worker) = &self.worker else { return Ok(None) };
        let answer = (self.client.send)(
            format!("{worker}/{path}"),
            FetchOptions {
                timeout_ms: Some(timeout),
                ..Default::default()
            },
        )
        .await
        .map_err(|e| Error::other(e.to_string()))?;
        Ok(Some(answer))
    }

    async fn worker_data(&self, path: &str) -> Result<Value, Error> {
        match self.worker_get(path, 5000).await? {
            Some(r) if (200..300).contains(&r.status) => serde_json::from_str(&r.text()).map_err(|e| Error::other(e.to_string())),
            _ => Ok(Value::Null),
        }
    }

    async fn open_door(&self, room: &str, login: Option<&Value>) -> Result<(), Error> {
        let Some(login) = login else { return Ok(()) };
        let name = format!("madOS room {room}");
        let trunk = self
            .client
            .rpc(
                "CreateSIPInboundTrunk",
                json!({"trunk":{"name":name,"numbers":[room],"authUsername":login["username"],"authPassword":login["password"]}}),
            )
            .await?;
        self.client
            .rpc(
                "CreateSIPDispatchRule",
                json!({"rule":{"dispatchRuleDirect":{"roomName":room}},"trunkIds":[field(&trunk,"sipTrunkId","sip_trunk_id")],"name":name}),
            )
            .await?;
        Ok(())
    }

    async fn close_door(&self, room: &str) -> Result<(), Error> {
        let trunks = self.client.rpc("ListSIPInboundTrunk", json!({"numbers":[room]})).await?;
        let ids: Vec<_> = values(&trunks["items"])
            .iter()
            .filter(|t| values(&t["numbers"]).iter().any(|n| n == room))
            .map(|t| field(t, "sipTrunkId", "sip_trunk_id"))
            .collect();
        if !ids.is_empty() {
            let rules = self.client.rpc("ListSIPDispatchRule", json!({"trunkIds":ids})).await?;
            for rule in values(&rules["items"]) {
                if !values(field(rule, "trunkIds", "trunk_ids")).is_empty() {
                    self.client
                        .rpc(
                            "DeleteSIPDispatchRule",
                            json!({"sipDispatchRuleId":field(rule,"sipDispatchRuleId","sip_dispatch_rule_id")}),
                        )
                        .await?;
                }
            }
            for id in ids {
                self.client.rpc("DeleteSIPTrunk", json!({"sipTrunkId":id})).await?;
            }
        }
        Ok(())
    }

    async fn invoke(&self, method: &str, args: Vec<Value>) -> Result<Value, Error> {
        let first = args.first().and_then(Value::as_str).unwrap_or_default();
        let second = args.get(1).unwrap_or(&Value::Null);
        let text = second.as_str().unwrap_or_default();
        match method {
            "project" => return Ok(json!({"project":self.project,"secret":self.event_secret})),
            "sipAddress" => return Ok(json!(self.sip_address(first))),
            "token" => return Ok(json!(self.client.join(first, text, false)?)),
            "canDial" => return Ok(json!(self.trunk.is_some())),
            "createRoom" => {
                let create = async {
                    let metadata = if second.is_null() { "{}".into() } else { stringify(second) };
                    let room = self
                        .client
                        .rpc("CreateRoom", json!({"name":first,"emptyTimeout":120,"metadata":metadata}))
                        .await?;
                    let name = room["name"].as_str().unwrap_or_default();
                    self.join(name, second, false).await?;
                    Ok::<_, Error>(json!({"room":name}))
                };
                let (room, door) = tokio::join!(create, self.open_door(first, args.get(2)));
                let room = room?;
                door?;
                return Ok(room);
            }
            "agentsIn" => {
                let answer = self.client.request("ListParticipants", json!({"room":first}), true).await?;
                return Ok(json!(
                    values(&answer["participants"]).iter().filter(|p| participant_kind(p) == Some(4)).count()
                ));
            }
            "rejoin" if self.handover => self.join(first, second, true).await?,
            "enginesOff" => {
                let data = self.worker_data("engines").await?;
                return Ok(data.get("off").filter(|v| !v.is_null()).cloned().unwrap_or(json!([])));
            }
            "elevenVoices" => {
                let data = self.worker_data("voices/elevenlabs").await?;
                let voices: Vec<_> = values(&data["voices"])
                    .iter()
                    .map(|v| json!({"id":v["id"],"name":v["name"],"labels":v.get("labels").filter(|l| !l.is_null()).cloned().unwrap_or(json!({}))}))
                    .collect();
                return Ok(json!({"voices":voices,"default":data["default"]}));
            }
            "voiceSample" => {
                let query = form_urlencoded::Serializer::new(String::new())
                    .append_pair("voice", first)
                    .append_pair("language", text)
                    .finish();
                let r = self
                    .worker_get(&format!("sample?{query}"), 10000)
                    .await?
                    .ok_or_else(|| Error::other("no voice worker is set up"))?;
                if !(200..300).contains(&r.status) {
                    return Err(Error::other(format!("the voice worker made no sample: {}", r.status)));
                }
                return Ok(json!({"type":"Buffer","data":r.body}));
            }
            "say" | "signal" => {
                let data = if method == "say" {
                    stringify(&json!({"say":second}))
                } else {
                    stringify(second)
                };
                let mut body = json!({"room":first,"data":STANDARD.encode(data),"topic":format!("agent.{method}")});
                if method == "say" {
                    body["destinationIdentities"] = json!(["agent"]);
                }
                body["nonce"] = json!(STANDARD.encode(random_bytes(16)));
                self.client.rpc("SendData", body).await?;
            }
            "invite" => {
                if let Some(id) = second["userId"].as_str() {
                    return Ok(json!({"identity":format!("user:{id}")}));
                }
                let trunk = self
                    .trunk
                    .as_ref()
                    .ok_or_else(|| Error::other("no outbound SIP trunk is set up to call a phone into a room"))?;
                let phone = second["phone"].as_str().unwrap_or_default();
                let identity = format!("phone:{phone}");
                let mut body = json!({"sipTrunkId":trunk,"sipCallTo":phone,"roomName":first,"participantIdentity":identity});
                if let Some(from) = second["from"].as_str().filter(|s| !s.is_empty()) {
                    body["sipNumber"] = json!(from);
                }
                self.client.rpc("CreateSIPParticipant", body).await?;
                return Ok(json!({"identity":identity}));
            }
            "remove" => {
                self.client.rpc("RemoveParticipant", json!({"room":first,"identity":text})).await?;
            }
            "recording" => {}
            "close" => {
                let (_, deleted) = tokio::join!(self.close_door(first), self.client.request("DeleteRoom", json!({"room":first}), true));
                deleted?;
            }
            _ => return Err(Error::other(format!("rooms.{method} is not a function"))),
        }
        Ok(Value::Null)
    }
}

#[async_trait]
impl RoomsPort for LiveKit {
    async fn provider(&self) -> Result<String, Error> {
        Ok("livekit".into())
    }
    async fn url(&self) -> Result<Option<String>, Error> {
        Ok(Some(self.url.clone()))
    }
    async fn has(&self, method: &str) -> Result<bool, Error> {
        Ok(matches!(
            method,
            "project"
                | "sipAddress"
                | "token"
                | "canDial"
                | "createRoom"
                | "agentsIn"
                | "enginesOff"
                | "elevenVoices"
                | "voiceSample"
                | "say"
                | "signal"
                | "invite"
                | "remove"
                | "recording"
                | "close"
        ) || method == "rejoin" && self.handover)
    }
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, RoomsError> {
        self.invoke(method, args).await.map_err(Into::into)
    }
}

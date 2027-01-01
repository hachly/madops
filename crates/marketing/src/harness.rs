// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use madops_base::error::Error;
use madops_base::harness::HarnessBridge;
use madops_base::seams::code_runtime::{Network, NetworkRequest, NetworkResponse, ReachError, Refused};
use madops_base::seams::engine::{SendOptions, SendRequest};
use madops_base::seams::networks::bridge::call;
use serde_json::{Value, json};

use crate::networks::{Live, SocialSettings};
use crate::networks::google_ads::GoogleAdsApp;
use crate::networks::live::AppCredentials;
use crate::networks::meta_ads::MetaAdsApp;
use crate::providers::{FixedNets, JoinedNets, Net, NetList, Networks, Provider, SocialAvailability, Thrown, put_networks};

const LIST: &str = "fakes/marketing/networks/list";
const CALL: &str = "fakes/marketing/networks/call";
const AVAILABLE: &str = "fakes/marketing/networks/available";
const OPTIONS: &str = "fakes/marketing/options";
const HTTP_LOOKUP: &str = "fakes/marketing/http/lookup";
const HTTP_SEND: &str = "fakes/marketing/http/send";

fn thrown_of(thrown: madops_base::seams::networks::bridge::Thrown) -> Thrown {
    let class = thrown.class.clone().unwrap_or_else(|| thrown.name.clone());
    Thrown { name: thrown.name, class, message: thrown.message, fields: thrown.fields }
}

fn error_of(thrown: madops_base::seams::networks::bridge::Thrown) -> Error {
    Error::from(thrown_of(thrown))
}

pub struct BridgedNets {
    bridge: Arc<dyn HarnessBridge>,
    group: &'static str,
}

impl BridgedNets {
    pub fn new(bridge: Arc<dyn HarnessBridge>, group: &'static str) -> Arc<dyn NetList> {
        Arc::new(Self { bridge, group })
    }
}

struct BridgedPort {
    bridge: Arc<dyn HarnessBridge>,
    group: &'static str,
    name: String,
}

#[async_trait]
impl Provider for BridgedPort {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        let mut all = vec![json!(self.group), json!(self.name), json!(method)];
        all.extend(args);
        call(self.bridge.as_ref(), CALL, all).await.map_err(thrown_of)
    }
}

#[async_trait]
impl NetList for BridgedNets {
    async fn offered(&self) -> Result<Vec<Net>, Error> {
        let listed = call(self.bridge.as_ref(), LIST, vec![json!(self.group)]).await.map_err(error_of)?;
        Ok(listed
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|facts| {
                let name = facts.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
                Net::new(facts, Arc::new(BridgedPort { bridge: self.bridge.clone(), group: self.group, name }))
            })
            .collect())
    }
}

fn ad_networks(bridge: Arc<dyn HarnessBridge>, live: &Live, options: &Value) -> Result<Arc<dyn NetList>, Error> {
    let mut ads = Vec::new();
    if options["googleAds"] == true {
        let credentials = serde_json::from_value(options["apps"]["googleAds"].clone())?;
        ads.push(live.google_ads(GoogleAdsApp { credentials, ..Default::default() })?);
    }
    let meta = &options["metaAds"];
    if let (Some(id), Some(secret)) = (meta["appId"].as_str(), meta["appSecret"].as_str()) {
        let credentials = AppCredentials { client_id: id.into(), client_secret: secret.into(), comments: false };
        let app = MetaAdsApp { credentials, shared_messaging_app: false, config_id: meta["configId"].as_str().map(str::to_owned), create_paused: false };
        let http = BridgedHttp { bridge: bridge.clone(), which: "meta-http" };
        ads.push(live.meta_ads_over(app, Arc::new(http))?);
    }
    Ok(Arc::new(JoinedNets(vec![BridgedNets::new(bridge, "ads"), Arc::new(FixedNets(ads))])))
}

struct HarnessAvailability {
    bridge: Arc<dyn HarnessBridge>,
    live: Arc<Live>,
}

#[async_trait]
impl SocialAvailability for HarnessAvailability {
    async fn on(&self) -> Result<Option<Vec<String>>, Error> {
        available(&self.bridge).await
    }

    async fn known(&self) -> Result<Vec<Value>, Error> {
        self.live.known()
    }
}

pub fn confirmation(bridge: Arc<dyn HarnessBridge>) -> madops_base::seams::networks::SignInConfirmation {
    Arc::new(move |ask| {
        let bridge = bridge.clone();
        Box::pin(async move { madops_base::harness::bridged(bridge.as_ref(), "fakes/marketing/confirmation", &ask).await })
    })
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SocialSend {
    request: SendRequest,
    timeout_ms: i64,
    may_write: bool,
}

pub async fn social_send(platform: madops_base::Platform, input: Value) -> Result<Value, Error> {
    let SocialSend { request, timeout_ms, may_write } = serde_json::from_value(input)?;
    let options = SendOptions { timeout_ms, may_write: Arc::new(move || may_write) };
    let sender = crate::live_networks(&platform).send_provider();
    Ok(serde_json::to_value(sender.send(&request, &options).await?)?)
}

pub async fn social_lookup(platform: madops_base::Platform, input: Value) -> Result<Value, Error> {
    let reference: String = serde_json::from_value(input)?;
    let sender = crate::live_networks(&platform).send_provider();
    Ok(sender.lookup(&reference, None).await?.to_value())
}

pub async fn configure(platform: madops_base::Platform) -> Result<(), Error> {
    let Some(bridge) = madops_base::harness::bridge(&platform.seams) else { return Ok(()) };
    let options = options(&bridge).await?;
    let google_reviews = options["reviewSites"].as_str() == Some("google");
    let settings: SocialSettings = serde::Deserialize::deserialize(&options)?;
    crate::marketing::ads::google_lead_webhook::put_hook_base(&platform.seams, &settings.hook_base);
    let live = crate::live_networks(&platform);
    live.configure(serde_json::from_value(options.clone())?)?;
    let social = BridgedNets::new(bridge.clone(), "social");
    let relayed = options["relaySocial"] == true;
    if relayed {
        live.through_relay(social.offered().await?)?;
    }
    let review_sites = BridgedNets::new(bridge.clone(), "reviewSites");
    let networks = Networks {
        review_sites: if google_reviews { Arc::new(JoinedNets(vec![review_sites, live.review_sites()])) } else { review_sites },
        social: if relayed { live.social_list() } else { Arc::new(JoinedNets(vec![social, live.social_list()])) },
        social_availability: Some(Arc::new(HarnessAvailability { bridge: bridge.clone(), live: live.clone() })),
        feeds: crate::feeds::web_feeds(platform.seams.clone()),
        listings: BridgedNets::new(bridge.clone(), "listings"),
        ads: ad_networks(bridge, &live, &options)?,
    };
    put_networks(&platform.seams, Arc::new(networks));
    Ok(())
}

pub async fn available(bridge: &Arc<dyn HarnessBridge>) -> Result<Option<Vec<String>>, Error> {
    let names = call(bridge.as_ref(), AVAILABLE, Vec::new()).await.map_err(error_of)?;
    Ok(names.as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()))
}

pub async fn options(bridge: &Arc<dyn HarnessBridge>) -> Result<Value, Error> {
    call(bridge.as_ref(), OPTIONS, Vec::new()).await.map_err(error_of)
}

pub struct BridgedHttp {
    pub bridge: Arc<dyn HarnessBridge>,
    pub which: &'static str,
}

fn reach_error(thrown: madops_base::seams::networks::bridge::Thrown) -> ReachError {
    if thrown.is("Refused") {
        return ReachError::Refused(Refused::new(thrown.message));
    }
    ReachError::Failed(Error::other(thrown.message))
}

#[async_trait]
impl Network for BridgedHttp {
    async fn lookup(&self, host: &str) -> Result<Vec<String>, ReachError> {
        let found = call(self.bridge.as_ref(), HTTP_LOOKUP, vec![json!(self.which), json!(host)]).await.map_err(reach_error)?;
        Ok(found.as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default())
    }

    async fn send(&self, address: &str, request: NetworkRequest) -> Result<NetworkResponse, ReachError> {
        let engine = base64::engine::general_purpose::STANDARD;
        let asked = json!({
            "url": request.url,
            "method": request.method,
            "headers": request.headers.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
            "body": request.body.as_ref().map(|b| engine.encode(b)),
        });
        let answer = call(self.bridge.as_ref(), HTTP_SEND, vec![json!(self.which), json!(address), asked]).await.map_err(reach_error)?;
        let status = answer.get("status").and_then(Value::as_u64).unwrap_or(0) as u16;
        let status_text = answer.get("statusText").and_then(Value::as_str).unwrap_or_default().to_owned();
        let headers = answer
            .get("headers")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|pair| Some((pair.get(0)?.as_str()?.to_owned(), pair.get(1)?.as_str()?.to_owned())))
                    .collect()
            })
            .unwrap_or_default();
        let body = match answer.get("body").and_then(Value::as_str) {
            Some(b) => engine.decode(b).map_err(|e| ReachError::Failed(Error::other(e.to_string())))?,
            None => Vec::new(),
        };
        Ok(NetworkResponse::from_bytes(status, status_text, headers, body))
    }
}

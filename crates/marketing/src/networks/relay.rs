// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use futures::future::BoxFuture;
use madops_base::error::Error;
use madops_base::seams::engine::{LookupOptions, LookupResult, RelaySendOptions, SendOptions, SendProvider, SendRequest, SendResult, relay_send_provider, send_handles, send_seam};
use madops_base::seams::networks::{RelayAuthorizeAsk, RelayAuthorizeError, SignIn, SignInPlace, relay_authorize};
use madops_base::seams::relay::{
    MethodRule, NetworkOf, PutRule, RelayConnector, RelayError, RelaySignInPort, Seam, SeamCalls, SeamHandles, SeamOptions, SeamRules, SignInFinish, SignInHandle, SignInState, SignedIn, define_seam, handle_of,
    refusal_stands, relay_seam, spend_code, via_relay,
};
use serde_json::{Map, Value, json};

use super::http::CallError;
use crate::providers::{Net, Provider, Thrown};

pub fn social_network_name(network: &str) -> String {
    format!("social.{network}")
}

pub fn social_seam(network: &str) -> Seam {
    let named = social_network_name(network);
    let account: MethodRule<Option<String>> = Arc::new(|method: &str, args: &[Value]| {
        if method == "publicAccount" {
            return None;
        }
        Some(match args.get(1) {
            Some(Value::String(account)) => account.clone(),
            other => madops_base::json::stringify(other.unwrap_or(&Value::Null)),
        })
    });
    let of: MethodRule<Vec<String>> = Arc::new(|_method: &str, args: &[Value]| match args.first() {
        Some(Value::String(token)) => vec![token.clone()],
        _ => Vec::new(),
    });
    let put: PutRule = Arc::new(|_method: &str, args: &[Value], kept: &dyn Fn(&str) -> String| match args.first() {
        Some(Value::String(token)) => {
            let mut out = vec![json!(kept(token))];
            out.extend(args.iter().skip(1).cloned());
            out
        }
        _ => args.to_vec(),
    });
    define_seam(
        &format!("marketing.social.{network}"),
        &["remove", "posts", "publicAccount"],
        SeamRules { open: None, identity: None, handles: Some(SeamHandles { network: NetworkOf::One(named), of, free: None, account: Some(account), put: Some(put) }) },
    )
}

fn send_network(args: &[Value]) -> Vec<String> {
    let body = args.first().and_then(|a| a.get("body")).and_then(Value::as_str).unwrap_or("");
    let name = match serde_json::from_str::<Value>(body) {
        Ok(Value::Object(parsed)) => parsed.get("network").map_or_else(|| "undefined".to_owned(), madops_base::z::value_string),
        Ok(Value::Null) | Err(_) => "unknown".to_owned(),
        Ok(_) => "undefined".to_owned(),
    };
    vec![social_network_name(&name)]
}

pub fn social_send_handles() -> SeamHandles {
    send_handles(NetworkOf::By(Arc::new(|_method: &str, args: &[Value]| send_network(args))), None)
}

pub static SOCIAL_SEND_SEAM: LazyLock<Seam> = LazyLock::new(|| send_seam("social", Some(social_send_handles())));

pub type Holders = Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<usize, CallError>> + Send + Sync>;

#[derive(Clone)]
pub struct RelaySocialSignIn {
    pub port: Arc<dyn RelaySignInPort>,
    pub holders: Holders,
}

impl RelaySocialSignIn {
    async fn finish(&self, code: String, state: String) -> Result<SignedIn, RelayError> {
        self.port.finish(&SignInFinish { code, state }).await
    }

    async fn disconnect(&self, handle: String) -> Result<(), RelayError> {
        self.port.disconnect(&SignInHandle { handle }).await.map(|_| ())
    }

    async fn ended(&self, handle: String) -> bool {
        self.port.status(&SignInHandle { handle }).await.is_ok_and(|s| s.state == SignInState::Ended)
    }
}

pub struct RelaySignInMethods {
    pub sign_in: Arc<dyn SignIn>,
}

pub fn relay_thrown(error: &RelayError) -> Thrown {
    let mut out = Thrown::error(error.message());
    out.name = error.name().to_owned();
    out.class = error.name().to_owned();
    if let Some(code) = error.code() {
        out.fields.insert("code".into(), json!(code));
    }
    if let Some(status) = error.status() {
        out.fields.insert("status".into(), json!(status));
    }
    out
}

fn optional_facts(shape: &Net, out: &mut Map<String, Value>, methods: &mut Vec<&'static str>) {
    if !shape.fact("figures").is_null() {
        out.insert("figures".into(), shape.fact("figures").clone());
    }
    if !shape.fact("competitors").is_null() {
        out.insert("competitors".into(), shape.fact("competitors").clone());
    }
    if shape.has("check") {
        methods.push("check");
    }
    if !shape.fact("settings").is_null() {
        out.insert("settings".into(), shape.fact("settings").clone());
    }
}

fn base_facts(shape: &Net, sign_in_url: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    for key in ["name", "label", "kind"] {
        out.insert(key.into(), shape.fact(key).clone());
    }
    out.insert("signInUrl".into(), sign_in_url.clone());
    for key in ["rules", "closedToOutsideAgents", "outsideAgentsDraftOnly"] {
        out.insert(key.into(), shape.fact(key).clone());
    }
    out
}

fn arg(args: &[Value], at: usize) -> Value {
    args.get(at).cloned().unwrap_or(Value::Null)
}

fn arg_str(args: &[Value], at: usize) -> String {
    args.get(at).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn bare(token: &str) -> String {
    handle_of(Some(token)).unwrap_or_else(|| token.to_owned())
}

struct RelayNetwork {
    shape: Net,
    calls: SeamCalls,
    sign_in: Option<RelaySignInMethods>,
    relay: RelaySocialSignIn,
}

impl RelayNetwork {
    async fn refused(&self, error: RelayError, handle: String) -> Result<Value, Thrown> {
        if matches!(error, RelayError::Uncertain { .. }) {
            return Ok(json!({ "ok": false, "reason": format!("The relay did not answer for {}; it is tried again later.", self.shape.label()) }));
        }
        if !matches!(error, RelayError::Refusal { .. }) {
            return Err(relay_thrown(&error));
        }
        let ended = error.status() == Some(403) && self.relay.ended(handle).await;
        let mut out = Map::new();
        out.insert("ok".into(), json!(false));
        out.insert("reason".into(), json!(error.message()));
        if ended {
            out.insert("revoked".into(), json!(true));
        }
        Ok(Value::Object(out))
    }

    async fn seam_call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        let handle = bare(args.first().and_then(Value::as_str).unwrap_or(""));
        let mut given = args;
        if let Some(first) = given.first_mut() {
            *first = json!(handle);
        }
        match self.calls.call(method, given).await {
            Ok(value) => Ok(value),
            Err(error) => self.refused(error, handle).await,
        }
    }

    async fn connect(&self, context: &Value, code: &str) -> Value {
        let state = context.get("state").and_then(Value::as_str).unwrap_or("");
        if state.is_empty() {
            return json!({ "ok": false, "reason": "The sign-in's state is missing; start connecting again from its link." });
        }
        match self.relay.finish(code.to_owned(), state.to_owned()).await {
            Ok(signed) => json!({
                "ok": true,
                "accounts": signed.accounts.iter().map(|a| json!({ "ref": a.reference, "name": a.name })).collect::<Vec<_>>(),
                "token": via_relay(&signed.handle),
                "rights": signed.rights,
                "direction": signed.direction,
            }),
            Err(RelayError::Uncertain { .. }) => json!({ "ok": false, "reason": "The relay did not answer, so nothing was connected; try connecting again." }),
            Err(error) => json!({ "ok": false, "reason": error.message() }),
        }
    }

    async fn let_go(&self, token: &str, keep_above: usize) -> Result<(), Thrown> {
        let held = (self.relay.holders)(self.shape.name(), token.to_owned()).await.map_err(super::http::thrown_of)?;
        if held > keep_above {
            return Ok(());
        }
        match self.relay.disconnect(bare(token)).await {
            Err(error) if !refusal_stands(&error) => Err(relay_thrown(&error)),
            _ => Ok(()),
        }
    }
}

#[async_trait]
impl Provider for RelayNetwork {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        match method {
            "postUrl" => self.shape.call("postUrl", args).await,
            "check" => {
                let found = self.shape.call("check", args).await?;
                Ok(if found.is_null() { json!([]) } else { found })
            }
            "signIn.authorize" => {
                let Some(methods) = &self.sign_in else { return Err(Thrown::error("signIn.authorize is not a function")) };
                let place: SignInPlace = serde_json::from_value(arg(&args, 0)).map_err(|error| Thrown::error(format!("The sign-in place is not valid: {error}")))?;
                let name = self.shape.name();
                let ask = RelayAuthorizeAsk { place, network: social_network_name(&name), callback: Some(name), origin: args.get(1).and_then(Value::as_str).map(str::to_owned), object: None };
                match relay_authorize(self.relay.port.as_ref(), methods.sign_in.as_ref(), ask).await {
                    Ok(url) => Ok(json!(url)),
                    Err(RelayAuthorizeError::Relay(error)) => Err(relay_thrown(&error)),
                    Err(error) => Err(Thrown::error(error.to_string())),
                }
            }
            "signIn.checkState" => {
                let Some(methods) = &self.sign_in else { return Err(Thrown::error("signIn.checkState is not a function")) };
                let found = serde_json::from_value::<SignInPlace>(arg(&args, 1)).is_ok_and(|place| methods.sign_in.check(&arg_str(&args, 0), &place, &self.shape.name(), None));
                Ok(json!(found))
            }
            "connect" => Ok(self.connect(&arg(&args, 1), &arg_str(&args, 0)).await),
            "remove" => self.seam_call("remove", vec![arg(&args, 0), arg(&args, 1), arg(&args, 2)]).await,
            "posts" => self.seam_call("posts", vec![arg(&args, 0), arg(&args, 1), arg(&args, 2)]).await,
            "publicAccount" if self.shape.has("publicAccount") => self.seam_call("publicAccount", vec![arg(&args, 0), arg(&args, 1)]).await,
            "spend" => {
                let relay = self.relay.clone();
                spend_code(move |given, state| async move { relay.finish(given, state).await }, &arg_str(&args, 0)).await;
                Ok(Value::Null)
            }
            "release" => {
                let leaving = args.get(1).and_then(Value::as_f64).unwrap_or(f64::NAN);
                let held = (self.relay.holders)(self.shape.name(), arg_str(&args, 0)).await.map_err(super::http::thrown_of)?;
                if held as f64 > leaving {
                    return Ok(Value::Null);
                }
                match self.relay.disconnect(bare(&arg_str(&args, 0))).await {
                    Err(error) if !refusal_stands(&error) => Err(relay_thrown(&error)),
                    _ => Ok(Value::Null),
                }
            }
            "revoke" => {
                self.let_go(&arg_str(&args, 0), 1).await?;
                Ok(Value::Null)
            }
            other => Err(Thrown::error(format!("{} has no method {other}", self.shape.name()))),
        }
    }
}

pub fn relay_social_network(connector: &Arc<dyn RelayConnector>, shape: Net, sign_in: Option<RelaySignInMethods>, relay: RelaySocialSignIn) -> Net {
    let calls = relay_seam(connector, &social_seam(&shape.name()), SeamOptions::default());
    let mut facts = base_facts(&shape, shape.fact("signInUrl"));
    let mut methods: Vec<&'static str> = vec!["postUrl"];
    optional_facts(&shape, &mut facts, &mut methods);
    if sign_in.is_some() {
        methods.extend(["signIn.authorize", "signIn.checkState"]);
    }
    methods.extend(["connect", "remove", "posts"]);
    if shape.has("publicAccount") {
        methods.push("publicAccount");
    }
    methods.extend(["spend", "release", "revoke"]);
    facts.insert("methods".into(), json!(methods));
    Net::new(Value::Object(facts), Arc::new(RelayNetwork { shape, calls, sign_in, relay }))
}

pub type HandleOf = Arc<dyn Fn(String, String, String) -> BoxFuture<'static, Result<Option<String>, Error>> + Send + Sync>;

pub struct RelaySocialSend {
    through: Arc<dyn SendProvider>,
    handle: HandleOf,
}

pub fn relay_social_send(connector: &Arc<dyn RelayConnector>, handle: HandleOf) -> RelaySocialSend {
    RelaySocialSend { through: relay_send_provider(connector, "social", Some(social_send_handles()), RelaySendOptions::default()), handle }
}

#[async_trait]
impl SendProvider for RelaySocialSend {
    fn retry_without_receipt(&self) -> Option<bool> {
        self.through.retry_without_receipt()
    }

    fn timeout_ms(&self) -> Option<i64> {
        self.through.timeout_ms()
    }

    async fn send(&self, request: &SendRequest, options: &SendOptions) -> Result<SendResult, Error> {
        let network = match serde_json::from_str::<Value>(&request.body) {
            Err(_) => return Ok(SendResult::Refused { reason: "The post could not be read.".into(), code: None }),
            Ok(Value::Null) => return Err(Error::other("Cannot destructure property 'network' of 'JSON.parse(...)' as it is null.")),
            Ok(parsed) => parsed.get("network").and_then(Value::as_str).map(str::to_owned),
        };
        let (Some(network), Some(sub_account_id), Some(account)) = (network, request.sub_account_id.clone(), request.account.clone()) else {
            return Ok(SendResult::Refused { reason: "The post names no social account.".into(), code: None });
        };
        let Some(kept) = (self.handle)(sub_account_id, network, account).await? else {
            return Ok(SendResult::Refused { reason: "The account is no longer connected here.".into(), code: None });
        };
        let handle = handle_of(Some(&kept)).unwrap_or(kept);
        let mut sent = request.clone();
        let mut headers = sent.headers.take().unwrap_or_default();
        headers.insert("authorization".into(), json!(format!("Bearer {handle}")));
        sent.headers = Some(headers);
        self.through.send(&sent, options).await
    }

    async fn lookup(&self, reference: &str, options: Option<&LookupOptions>) -> Result<LookupResult, Error> {
        self.through.lookup(reference, options).await
    }
}

struct Either {
    own: Option<Net>,
    relayed: Net,
    first: Option<Net>,
    shape: Net,
}

impl Either {
    fn of(&self, token: &str) -> Option<&Net> {
        if handle_of(Some(token)).is_some() { Some(&self.relayed) } else { self.own.as_ref() }
    }

    fn gone(&self) -> Value {
        json!({ "ok": false, "reason": format!("{} is not set up on this server.", self.shape.label()) })
    }
}

#[async_trait]
impl Provider for Either {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Thrown> {
        let token = args.first().and_then(Value::as_str).unwrap_or("").to_owned();
        match method {
            "postUrl" => self.shape.call("postUrl", args).await,
            "check" => {
                let found = self.shape.call("check", args).await?;
                Ok(if found.is_null() { json!([]) } else { found })
            }
            "signIn.authorize" | "signIn.checkState" | "connect" => match &self.first {
                Some(first) if method == "connect" || first.has(method) => first.call(method, args).await,
                _ if method == "connect" => Ok(self.gone()),
                _ => Err(Thrown::error(format!("{method} is not a function"))),
            },
            "remove" | "posts" | "publicAccount" => match self.of(&token) {
                Some(net) => net.call(method, args).await,
                None => Ok(self.gone()),
            },
            "revoke" => match self.of(&token) {
                Some(net) => net.call("revoke", args).await,
                None => Ok(Value::Null),
            },
            "release" => match self.of(&token) {
                Some(net) if net.has("release") => net.call("release", args).await,
                _ => Ok(Value::Null),
            },
            "adopt" => match &self.own {
                Some(own) if own.has("adopt") => own.call("adopt", args).await,
                _ => Ok(self.gone()),
            },
            "spend" => {
                if self.relayed.has("spend") {
                    self.relayed.call("spend", args).await
                } else {
                    Ok(Value::Null)
                }
            }
            other => Err(Thrown::error(format!("{} has no method {other}", self.shape.name()))),
        }
    }
}

pub fn social_either(own: Option<Net>, relayed: Net, through: bool) -> Net {
    let shape = own.clone().unwrap_or_else(|| relayed.clone());
    let first = if through { Some(relayed.clone()) } else { own.clone() };
    let sign_in_url = first.as_ref().unwrap_or(&shape).fact("signInUrl").clone();
    let mut facts = base_facts(&shape, &sign_in_url);
    let mut methods: Vec<&'static str> = vec!["postUrl"];
    optional_facts(&shape, &mut facts, &mut methods);
    if first.as_ref().is_some_and(|f| f.has("signIn.authorize")) {
        methods.extend(["signIn.authorize", "signIn.checkState"]);
    }
    if let Some(through) = first.as_ref().map(|f| f.fact("connectsThrough").clone()).filter(|c| !c.is_null()) {
        facts.insert("connectsThrough".into(), through);
    }
    methods.extend(["connect", "remove", "posts"]);
    if shape.has("publicAccount") {
        methods.push("publicAccount");
    }
    methods.extend(["revoke", "release", "spend"]);
    if own.as_ref().is_some_and(|o| o.has("adopt")) {
        methods.push("adopt");
    }
    facts.insert("methods".into(), json!(methods));
    Net::new(Value::Object(facts), Arc::new(Either { own, relayed, first, shape }))
}

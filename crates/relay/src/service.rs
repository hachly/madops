// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::Method;
use madops_base::clock::SharedClock;
use madops_base::error::Error;
use madops_base::front::{Answer, Incoming, Reply};
use madops_base::identity::crypto::sha256_hex;
use madops_base::ids::random_uuid;
use madops_base::json::{normalize_numbers, stringify};
use madops_base::seams::relay::{
    BackupId, FILES_SEAM, FetchRequest, MethodRule, NetworkOf, RELAY_CALL_PATH, RELAY_KEY_HEADER, RelayAnswer, RelayCall, RelayConnection, RelayCost,
    RelayError, RelayFailure, SIGN_IN_SEAM, Seam, SeamHandles, SignInFinish, SignInHandle, SignInStart, Unstage, sign_relay,
};
use madops_base::tool::BoxFuture;
use serde_json::{Value, json};

use crate::broker::{HandleKeeper, SignInBroker};
use crate::connect::Connect;
use crate::events::{RELAY_EVENT_PATH, RelayEvent, refusal, text, verify_relay};
use crate::files::FileStore;

pub const RELAY_LIVE_WAIT_MS: u64 = 8_000;

#[derive(Clone, Debug)]
pub struct RelayInstall {
    pub id: String,
    pub secrets: Vec<String>,
}

pub enum Begin {
    Run,
    Running,
    Different,
    Answered(RelayAnswer),
}

#[async_trait]
pub trait RelayAnswers: Send + Sync {
    async fn begin(&self, install: &str, id: &str, digest: &str) -> Result<Begin, Error>;
    async fn finish(&self, install: &str, id: &str, answer: RelayAnswer) -> Result<(), Error>;
    async fn forget(&self, install: &str, id: &str) -> Result<(), Error>;
}

#[derive(Default)]
pub struct MemoryAnswers(Mutex<HashMap<String, (String, Option<RelayAnswer>)>>);

#[async_trait]
impl RelayAnswers for MemoryAnswers {
    async fn begin(&self, install: &str, id: &str, digest: &str) -> Result<Begin, Error> {
        let key = format!("{install}\n{id}");
        let mut kept = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(match kept.get(&key) {
            None => {
                kept.insert(key, (digest.to_owned(), None));
                Begin::Run
            }
            Some((original, _)) if original != digest => Begin::Different,
            Some((_, Some(answer))) => Begin::Answered(answer.clone()),
            Some((_, None)) => Begin::Running,
        })
    }

    async fn finish(&self, install: &str, id: &str, answer: RelayAnswer) -> Result<(), Error> {
        let mut kept = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = kept.get_mut(&format!("{install}\n{id}")) {
            entry.1 = Some(answer);
        }
        Ok(())
    }

    async fn forget(&self, install: &str, id: &str) -> Result<(), Error> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&format!("{install}\n{id}"));
        Ok(())
    }
}

pub struct Refused {
    pub status: u16,
    pub reason: String,
    pub code: Option<String>,
}

#[async_trait]
pub trait RelayOptions: Send + Sync {
    async fn install(&self, key: &str) -> Result<Option<RelayInstall>, Error>;

    async fn guard(&self, _install: &RelayInstall, _call: &RelayCall) -> Result<Option<Refused>, Error> {
        Ok(None)
    }

    fn price(&self, _install: &RelayInstall, _call: &RelayCall, _value: &Value) -> Option<RelayCost> {
        None
    }

    fn on_live_failure(&self, _install: &RelayConnection, _event: &RelayEvent, _why: &str) {}
}

#[async_trait]
pub trait Target: Send + Sync {
    fn has(&self, _install: &RelayInstall, _method: &str) -> bool {
        true
    }
    async fn call(&self, install: &RelayInstall, method: &str, args: Vec<Value>) -> Result<Value, RelayError>;
}

pub struct ServedSeam {
    pub seam: Seam,
    pub target: Arc<dyn Target>,
}

pub fn serve(seam: &Seam, target: Arc<dyn Target>) -> ServedSeam {
    ServedSeam { seam: seam.clone(), target }
}

pub type EventFetch = Arc<dyn Fn(FetchRequest) -> BoxFuture<Result<Answer, Error>> + Send + Sync>;

pub struct Relay {
    pub clock: SharedClock,
    pub options: Arc<dyn RelayOptions>,
    pub seams: Vec<ServedSeam>,
    pub answers: Arc<dyn RelayAnswers>,
    pub fetch: Option<EventFetch>,
    pub live_wait_ms: u64,
    pub connect: Option<Connect>,
    pub sign_in: Option<Arc<SignInBroker>>,
    pub handles: Option<Arc<dyn HandleKeeper>>,
    pub files: Option<Arc<FileStore>>,
}

fn parse_call(body: &str) -> Option<RelayCall> {
    let value = normalize_numbers(serde_json::from_str::<Value>(body).ok()?);
    if !value.is_object() || value.get("subAccountId").is_some_and(|v| !v.is_string()) {
        return None;
    }
    serde_json::from_value(value).ok()
}

pub fn call_digest(call: &RelayCall, identity: Option<&MethodRule<Value>>) -> String {
    let args = identity.map_or_else(|| Value::Array(call.args.clone()), |rule| rule(&call.method, &call.args));
    sha256_hex(&stringify(&json!([call.seam, call.method, args, call.sub_account_id])))
}

fn refused(status: u16, reason: &str, code: Option<&str>) -> Answer {
    let mut body = json!({ "reason": reason });
    if let Some(code) = code {
        body["code"] = json!(code);
    }
    Reply::default().json(status, &body)
}

fn response(answer: &RelayAnswer) -> Answer {
    let body = match answer {
        RelayAnswer::Ok { value, cost } => json!({ "ok": true, "value": value, "cost": cost }),
        RelayAnswer::Failed(error) => json!({ "ok": false, "error": error }),
    };
    Reply::default().json(200, &body)
}

fn input<'a>(args: &'a [Value], field: &str, destructure: bool) -> Result<&'a Value, RelayError> {
    let (kind, value) = match args.first() {
        Some(Value::Null) => ("object null", "null"),
        None => ("undefined", "undefined"),
        Some(input) => return Ok(input),
    };
    let message = if destructure {
        format!("Cannot destructure property '{field}' of '{kind}' as it is {value}.")
    } else {
        format!("Cannot read properties of {value} (reading '{field}')")
    };
    Err(RelayError::Failed(RelayFailure { name: "TypeError".into(), message, code: None, kind: None, retry_after_seconds: None }))
}

fn field(input: &Value, name: &str) -> String {
    input[name].as_str().unwrap_or_default().to_owned()
}

struct BrokerTarget(Arc<SignInBroker>);
struct FilesTarget(Arc<FileStore>);

#[async_trait]
impl Target for BrokerTarget {
    async fn call(&self, install: &RelayInstall, method: &str, args: Vec<Value>) -> Result<Value, RelayError> {
        let port = self.0.port(&install.id);
        Ok(match method {
            "networks" => json!(port.networks().await?),
            "start" => {
                let ask = input(&args, "network", false)?;
                let network = match ask.get("network") {
                    Some(Value::String(name)) => name.clone(),
                    Some(other) => stringify(other),
                    None => "undefined".to_owned(),
                };
                json!(
                    port.start(&SignInStart {
                        network,
                        sub_account_id: field(ask, "subAccountId"),
                        return_to: field(ask, "returnTo"),
                        state: field(ask, "state"),
                        user: ask["user"].as_str().map(str::to_owned),
                    })
                    .await?
                )
            }
            "finish" => {
                let ask = input(&args, "code", true)?;
                json!(port.finish(&SignInFinish { code: field(ask, "code"), state: field(ask, "state") }).await?)
            }
            "status" | "disconnect" => {
                let handle = SignInHandle { handle: field(input(&args, "handle", true)?, "handle") };
                if method == "status" { json!(port.status(&handle).await?) } else { json!(port.disconnect(&handle).await?) }
            }
            _ => unreachable!(),
        })
    }
}

#[async_trait]
impl Target for FilesTarget {
    async fn call(&self, install: &RelayInstall, method: &str, args: Vec<Value>) -> Result<Value, RelayError> {
        let port = self.0.port(&install.id);
        Ok(match method {
            "stage" | "backupStart" => {
                let ask = input(&args, "bytes", false)?;
                let size = ask["bytes"].as_f64().unwrap_or_default();
                if size.fract() != 0.0 || size <= 0.0 {
                    return Err(crate::files::invalid_size(method == "stage"));
                }
                if method == "stage" {
                    let staged = serde_json::from_value(ask.clone()).map_err(|e| RelayError::Other(e.to_string()))?;
                    json!(port.stage(&staged).await?)
                } else {
                    let backup = serde_json::from_value(ask.clone()).map_err(|e| RelayError::Other(e.to_string()))?;
                    json!(port.backup_start(&backup).await?)
                }
            }
            "unstage" => {
                let ask = input(&args, "id", true)?;
                json!(port.unstage(&Unstage { id: field(ask, "id"), sent: ask["sent"].as_bool() }).await?)
            }
            "backups" => json!(port.backups().await?),
            "backupFetch" | "backupDelete" => {
                let backup = BackupId { id: field(input(&args, "id", true)?, "id") };
                if method == "backupFetch" { json!(port.backup_fetch(&backup).await?) } else { json!(port.backup_delete(&backup).await?) }
            }
            _ => unreachable!(),
        })
    }
}

impl Relay {
    pub fn new(clock: SharedClock, options: Arc<dyn RelayOptions>, seams: Vec<ServedSeam>) -> Self {
        Self {
            clock,
            options,
            seams,
            answers: Arc::new(MemoryAnswers::default()),
            fetch: None,
            live_wait_ms: RELAY_LIVE_WAIT_MS,
            connect: None,
            sign_in: None,
            handles: None,
            files: None,
        }
    }

    fn served(&self, name: &str) -> Option<ServedSeam> {
        if name == SIGN_IN_SEAM.name
            && let Some(broker) = &self.sign_in
        {
            return Some(serve(&SIGN_IN_SEAM, Arc::new(BrokerTarget(broker.clone()))));
        }
        if name == FILES_SEAM.name
            && let Some(files) = &self.files
        {
            return Some(serve(&FILES_SEAM, Arc::new(FilesTarget(files.clone()))));
        }
        self.seams.iter().find(|s| s.seam.name == name).map(|s| serve(&s.seam, s.target.clone()))
    }

    async fn arguments(&self, install: &str, call: &RelayCall, handles: &SeamHandles) -> Result<Vec<Value>, Answer> {
        let method = &call.method;
        let args = &call.args;
        let networks = match &handles.network {
            NetworkOf::One(name) => vec![name.clone()],
            NetworkOf::Many(names) => names.clone(),
            NetworkOf::By(names) => names(method, args),
        };
        let named = (handles.of)(method, args);
        if named.is_empty() && !handles.free.as_ref().is_some_and(|free| free.contains(method)) {
            return Err(refusal(403, "This call names no connection made through this relay."));
        }
        let account = handles.account.as_ref().and_then(|of| of(method, args));
        let keeper = self.handles.as_deref().or_else(|| self.sign_in.as_deref().map(|broker| broker as &dyn HandleKeeper));
        let mut kept = HashMap::new();
        for handle in named {
            let mut owned = false;
            if let Some(keeper) = keeper {
                for network in &networks {
                    if keeper.owns(install, &handle, network, call.sub_account_id.as_deref(), account.as_deref()).await {
                        owned = true;
                        break;
                    }
                }
            }
            if !owned {
                let network = networks.first().map(String::as_str).unwrap_or("its network");
                return Err(refusal(403, &format!("A connection this call names is not one this install made through this relay for {network}.")));
            }
            if let Some(keeper) = keeper
                && let Some(token) = keeper.token(install, &handle).await
            {
                kept.insert(handle, token);
            }
        }
        if let Some(put) = &handles.put
            && !kept.is_empty()
        {
            return Ok(put(method, args, &|h| kept.get(h).cloned().unwrap_or_else(|| h.to_owned())));
        }
        Ok(args.clone())
    }

    pub async fn fetch(&self, request: &Incoming) -> Result<Answer, Error> {
        if let Some(connect) = &self.connect
            && let Some(answer) = connect.fetch(request).await?
        {
            return Ok(answer);
        }
        if let Some(broker) = &self.sign_in
            && let Some(answer) = broker.fetch(request).await?
        {
            return Ok(answer);
        }
        if let Some(answer) = self.files.as_ref().and_then(|files| files.fetch(request)) {
            return Ok(answer);
        }
        if request.method != Method::POST || !request.url.path().ends_with(RELAY_CALL_PATH) {
            return Ok(refusal(404, "The relay takes calls at POST /v1/call."));
        }
        let body = text(request.body.as_deref().unwrap_or_default());
        let install = self.options.install(&request.header(RELAY_KEY_HEADER).unwrap_or_default()).await?;
        let id = install.as_ref().and_then(|install| verify_relay(request, &body, &install.secrets, self.clock.now()));
        let (Some(install), Some(id)) = (install, id) else {
            return Ok(refused(401, "The relay key or the signature is not one the relay knows.", Some("key")));
        };
        let Some(call) = parse_call(&body) else {
            return Ok(refusal(400, "The body is not a relay call."));
        };
        let Some(served) = self.served(&call.seam).filter(|s| s.seam.has(&call.method) && s.target.has(&install, &call.method)) else {
            return Ok(refusal(404, &format!("The relay does not serve {}.{}.", call.seam, call.method)));
        };
        let args = match &served.seam.handles {
            Some(handles) => match self.arguments(&install.id, &call, handles).await {
                Ok(args) => args,
                Err(answer) => return Ok(answer),
            },
            None => call.args.clone(),
        };
        let digest = call_digest(&call, served.seam.identity.as_ref());
        match self.answers.begin(&install.id, &id, &digest).await? {
            Begin::Different => return Ok(refusal(422, "This id was used for a different call.")),
            Begin::Running => return Ok(refusal(409, "An earlier call with this id has not finished.")),
            Begin::Answered(earlier) => return Ok(response(&earlier)),
            Begin::Run => {}
        }
        match self.options.guard(&install, &call).await {
            Ok(None) => {}
            Ok(Some(denied)) => {
                self.answers.forget(&install.id, &id).await?;
                let code = denied.code.as_deref().or((denied.status == 402).then_some("balance"));
                return Ok(refused(denied.status, &denied.reason, code));
            }
            Err(error) => {
                self.answers.forget(&install.id, &id).await?;
                return Err(error);
            }
        }
        let answer = match served.target.call(&install, &call.method, args).await {
            Ok(value) => RelayAnswer::Ok { cost: self.options.price(&install, &call, &value), value },
            Err(RelayError::Refusal { status, reason, code }) => {
                self.answers.forget(&install.id, &id).await?;
                return Ok(refused(status, &reason, code.as_deref()));
            }
            Err(RelayError::Failed(failure)) => RelayAnswer::Failed(failure),
            Err(error) => RelayAnswer::Failed(RelayFailure {
                name: error.name().to_owned(),
                message: error.to_string(),
                code: None,
                kind: None,
                retry_after_seconds: None,
            }),
        };
        let result = response(&answer);
        if served.seam.open.is_some_and(|open| open(&call.method, &answer)) {
            self.answers.forget(&install.id, &id).await?;
        } else {
            self.answers.finish(&install.id, &id, answer).await?;
        }
        Ok(result)
    }

    pub async fn event(
        &self,
        install: &RelayConnection,
        event: &RelayEvent,
        id: Option<&str>,
        live: Option<&(dyn Fn() -> Answer + Sync)>,
    ) -> Result<Answer, Error> {
        let fetch = self.fetch.as_ref().ok_or_else(|| Error::other("the relay was given no fetch to reach installs with"))?;
        let body = stringify(&json!(event));
        let id = id.map(str::to_owned).unwrap_or_else(random_uuid);
        let headers = sign_relay(&install.key, &id, self.clock.now(), &body);
        let url = format!("{}{RELAY_EVENT_PATH}", install.url.trim_end_matches('/'));
        let send = fetch(FetchRequest::new("POST", url, headers, Some(body.as_bytes())));
        let answer = if let Some(fallback) = live {
            match tokio::time::timeout(Duration::from_millis(self.live_wait_ms), send).await {
                Ok(Ok(answer)) if answer.status().is_success() => answer,
                other => {
                    let why = match other {
                        Ok(Ok(answer)) => format!("answered {}", answer.status().as_u16()),
                        _ => "no answer in time".to_owned(),
                    };
                    self.options.on_live_failure(install, event, &why);
                    return Ok(fallback());
                }
            }
        } else {
            send.await?
        };
        Ok(answer)
    }
}

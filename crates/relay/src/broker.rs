// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use axum::http::Method;
use madops_base::clock::SharedClock;
use madops_base::error::Error;
use madops_base::front::{Answer, Incoming};
use madops_base::identity::crypto::random_b64url;
use madops_base::indexmap::IndexMap;
use madops_base::json::iso_ms;
use madops_base::seams::relay::{
    RelayError, RelayFailure, RelaySignInPort, SignInDirection, SignInEnded, SignInFinish, SignInHandle, SignInNetwork, SignInStart, SignInStarted,
    SignInState, SignInStatus, SignedIn, SignedInAccount, SignedInSubject, redirect_allowed,
};

use crate::connect::{query, redirect};
use crate::events::refusal;

pub const RELAY_SIGN_IN_PATH: &str = "/sign-in";
pub const DIRECTION_VERSION: i64 = 1;
const TEN_MINUTES: i64 = 10 * 60_000;

#[async_trait]
pub trait HandleKeeper: Send + Sync {
    async fn owns(&self, install: &str, handle: &str, network: &str, sub_account: Option<&str>, account: Option<&str>) -> bool;
    async fn token(&self, _install: &str, _handle: &str) -> Option<String> {
        None
    }
}

pub struct Authorization {
    pub subject: SignedInSubject,
    pub accounts: Vec<SignedInAccount>,
    pub rights: Vec<String>,
    pub token: String,
}

#[async_trait]
pub trait BrokeredNetwork: Send + Sync {
    fn label(&self) -> &str;
    async fn exchange(&self, code: &str, install: &str, sub_account: &str, user: Option<&str>) -> Result<Result<Authorization, String>, Error>;
    async fn revoke(&self, _token: &str) -> Result<(), Error> {
        Ok(())
    }
}

pub type Agreement = Arc<dyn Fn(&str, &str, &str) -> bool + Send + Sync>;

pub struct SignInBroker {
    clock: SharedClock,
    url: Arc<dyn Fn() -> String + Send + Sync>,
    networks: IndexMap<String, Arc<dyn BrokeredNetwork>>,
    agree: Option<Agreement>,
    state: Mutex<State>,
}

#[derive(Clone)]
pub struct Direction {
    pub handle: String,
    pub network: String,
    pub install_id: String,
    pub sub_account_id: String,
    pub accounts: Vec<SignedInAccount>,
    pub given_at: String,
    pub version: i64,
}

struct Connection {
    direction: Direction,
    subject: SignedInSubject,
    rights: Vec<String>,
    token: String,
    ended: Option<(&'static str, String)>,
}

struct Code {
    install: String,
    handle: String,
    state: String,
    until: i64,
}

struct Ticket {
    install: String,
    input: SignInStart,
    until: i64,
}

#[derive(Default)]
struct State {
    tickets: HashMap<String, Ticket>,
    codes: HashMap<String, Code>,
    connections: IndexMap<String, Connection>,
}

impl State {
    fn live(&self, install: &str, handle: &str) -> Option<&Connection> {
        self.connections.get(handle).filter(|c| c.direction.install_id == install)
    }
}

impl SignInBroker {
    pub fn new(
        clock: SharedClock,
        url: Arc<dyn Fn() -> String + Send + Sync>,
        networks: IndexMap<String, Arc<dyn BrokeredNetwork>>,
        agree: Option<Agreement>,
    ) -> Self {
        Self { clock, url, networks, agree, state: Mutex::default() }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn port(self: &Arc<Self>, install: &str) -> Arc<dyn RelaySignInPort> {
        Arc::new(Port { broker: self.clone(), install: install.to_owned() })
    }

    pub fn directions(&self) -> Vec<Direction> {
        self.state().connections.values().map(|c| c.direction.clone()).collect()
    }

    pub fn handles_of(&self, network: &str, token: &str) -> Vec<String> {
        self.state()
            .connections
            .values()
            .filter(|c| c.ended.is_none() && c.direction.network == network && c.token == token)
            .map(|c| c.direction.handle.clone())
            .collect()
    }

    pub fn revoke(&self, handle: &str) {
        if let Some(found) = self.state().connections.get_mut(handle) {
            found.ended.get_or_insert_with(|| ("revoked", iso_ms(self.clock.now())));
        }
    }

    pub async fn fetch(&self, request: &Incoming) -> Result<Option<Answer>, Error> {
        if request.method != Method::GET {
            return Ok(None);
        }
        let Some((_, ticket)) = request.url.path().rsplit_once("/sign-in/") else { return Ok(None) };
        let asked = self.state().tickets.remove(ticket);
        let Some(Ticket { install, input, .. }) = asked.filter(|t| t.until >= self.clock.now()) else {
            return Ok(Some(refusal(404, "This sign-in was not asked for, was used, or is more than 10 minutes old.")));
        };
        let send = |key: &str, value: &str, why: &str| {
            let mut params = vec![("state", input.state.as_str()), (key, value)];
            if !why.is_empty() {
                params.push(("error_description", why));
            }
            redirect(&input.return_to, &params).map(Some)
        };
        let Some(code) = query(request, "code") else { return send("error", "access_denied", "") };
        let Some(network) = self.networks.get(&input.network) else { return send("error", "sign_in_failed", "") };
        let signed = match network.exchange(&code, &install, &input.sub_account_id, input.user.as_deref()).await? {
            Ok(signed) => signed,
            Err(message) => return send("error", "sign_in_failed", &message),
        };
        if self.agree.as_ref().is_some_and(|agree| !agree(&input.network, &install, &input.sub_account_id)) {
            network.revoke(&signed.token).await?;
            return send("error", "access_denied", "");
        }
        let handle = format!("rh_{}", random_b64url(18));
        let direction = Direction {
            handle: handle.clone(),
            network: input.network,
            install_id: install.clone(),
            sub_account_id: input.sub_account_id,
            accounts: signed.accounts,
            given_at: iso_ms(self.clock.now()),
            version: DIRECTION_VERSION,
        };
        let code = random_b64url(24);
        let mut state = self.state();
        state.connections.insert(handle.clone(), Connection { direction, subject: signed.subject, rights: signed.rights, token: signed.token, ended: None });
        state.codes.insert(code.clone(), Code { install, handle, state: input.state.clone(), until: self.clock.now() + TEN_MINUTES });
        send("code", &code, "")
    }
}

#[async_trait]
impl HandleKeeper for SignInBroker {
    async fn owns(&self, install: &str, handle: &str, network: &str, sub_account: Option<&str>, account: Option<&str>) -> bool {
        self.state().live(install, handle).is_some_and(|c| {
            c.ended.is_none()
                && c.direction.network == network
                && sub_account.is_none_or(|sub| c.direction.sub_account_id == sub)
                && account.is_none_or(|id| c.direction.accounts.iter().any(|a| a.reference == id))
        })
    }

    async fn token(&self, install: &str, handle: &str) -> Option<String> {
        self.state().live(install, handle).map(|c| c.token.clone())
    }
}

struct Port {
    broker: Arc<SignInBroker>,
    install: String,
}

fn invalid(message: impl Into<String>) -> RelayError {
    RelayError::Failed(RelayFailure {
        name: "RelaySignInRefused".into(),
        message: message.into(),
        code: Some("invalid".into()),
        kind: None,
        retry_after_seconds: None,
    })
}

#[async_trait]
impl RelaySignInPort for Port {
    async fn networks(&self) -> Result<Vec<SignInNetwork>, RelayError> {
        Ok(self.broker.networks.iter().map(|(name, network)| SignInNetwork { name: name.clone(), label: network.label().to_owned() }).collect())
    }

    async fn start(&self, input: &SignInStart) -> Result<SignInStarted, RelayError> {
        if !self.broker.networks.contains_key(&input.network) {
            return Err(invalid(format!("This relay does not sign in to {}.", input.network)));
        }
        if !redirect_allowed(&input.return_to) {
            return Err(invalid("returnTo is not an address the relay sends a browser back to."));
        }
        let ticket = random_b64url(18);
        let until = self.broker.clock.now() + TEN_MINUTES;
        self.broker.state().tickets.insert(ticket.clone(), Ticket { install: self.install.clone(), input: input.clone(), until });
        let url = format!("{}{RELAY_SIGN_IN_PATH}/{ticket}", (self.broker.url)().trim_end_matches('/'));
        Ok(SignInStarted { url, expires_at: iso_ms(until) })
    }

    async fn finish(&self, input: &SignInFinish) -> Result<SignedIn, RelayError> {
        let mut state = self.broker.state();
        let made = state.codes.remove(&input.code);
        if let Some(made) = made {
            if made.install == self.install
                && made.until >= self.broker.clock.now()
                && made.state == input.state
                && let Some(found) = state.live(&self.install, &made.handle)
            {
                let d = &found.direction;
                return Ok(SignedIn {
                    handle: made.handle,
                    network: d.network.clone(),
                    subject: found.subject.clone(),
                    accounts: d.accounts.clone(),
                    rights: found.rights.clone(),
                    direction: SignInDirection { version: d.version, given_at: d.given_at.clone() },
                });
            }
            if let Some(lost) = state.connections.get_mut(&made.handle) {
                lost.ended.get_or_insert_with(|| ("disconnected", iso_ms(self.broker.clock.now())));
            }
        }
        Err(invalid("This sign-in can no longer be finished: its code was used, refused here or is more than 10 minutes old. Start again from its link."))
    }

    async fn status(&self, input: &SignInHandle) -> Result<SignInStatus, RelayError> {
        let state = self.broker.state();
        let found = state.live(&self.install, &input.handle).ok_or_else(|| invalid("This install holds no such connection here."))?;
        Ok(SignInStatus {
            state: if found.ended.is_some() { SignInState::Ended } else { SignInState::Live },
            reason: found.ended.as_ref().map(|(reason, _)| (*reason).to_owned()),
            ended_at: found.ended.as_ref().map(|(_, at)| at.clone()),
            network: found.direction.network.clone(),
            accounts: found.direction.accounts.clone(),
            rights: found.rights.clone(),
        })
    }

    async fn disconnect(&self, input: &SignInHandle) -> Result<SignInEnded, RelayError> {
        let (network, token) = {
            let mut state = self.broker.state();
            let Some(found) = state.connections.get_mut(&input.handle).filter(|c| c.direction.install_id == self.install && c.ended.is_none()) else {
                return Ok(SignInEnded { ended: true });
            };
            found.ended = Some(("disconnected", iso_ms(self.broker.clock.now())));
            let token = found.token.clone();
            let network = found.direction.network.clone();
            if state.connections.values().any(|c| c.ended.is_none() && c.token == token) {
                return Ok(SignInEnded { ended: true });
            }
            (network, token)
        };
        if let Some(network) = self.broker.networks.get(&network) {
            network.revoke(&token).await.map_err(|e| RelayError::Other(e.to_string()))?;
        }
        Ok(SignInEnded { ended: true })
    }
}

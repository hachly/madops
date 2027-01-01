// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::front::raw_inbound::KEPT_HEADERS;
use madops_base::identity::crypto::same_bytes;
use madops_base::kit::{ConnectionGate, NewProviderConnection, add_provider_connection, find_provider_connection, revoke_provider_connection};
use serde_json::{Map, Value, json};

use crate::definition::{problem, triggers_of};
use crate::js::Obj;

fn connections() -> ConnectionGate {
    ConnectionGate { add: "public.workflows_connection_add".to_owned(), change: "public.workflows_connection_change".to_owned() }
}

pub const HOOK_PROVIDER: &str = "workflows-hook";
pub const UNSIGNED: &str = "unsigned";
const HEADER: &str = "header";
pub use madops_base::seams::engine::HOOK_EVENT as INBOUND_EVENT;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Proof {
    Unsigned,
    Signed,
    Header(String),
}

impl Proof {
    pub fn asked_by(trigger: &Value) -> Self {
        let option = |name: &str| trigger.get("options").and_then(|o| o.get(name));
        if option("requireSignature") == Some(&Value::Bool(true)) {
            return Self::Signed;
        }
        match option("secretHeader").and_then(Value::as_str) {
            Some(name) => Self::Header(name.to_lowercase()),
            None => Self::Unsigned,
        }
    }

    pub fn taken_by(secrets: &[String]) -> Self {
        if secrets.iter().any(|secret| secret.starts_with(&format!("{UNSIGNED}:"))) {
            return Self::Unsigned;
        }
        match secrets.iter().find_map(|secret| header_secret(secret)) {
            Some((name, _)) => Self::Header(name.to_owned()),
            None => Self::Signed,
        }
    }

    pub fn sealed(&self, token: &str, secret: Option<&str>) -> String {
        match (self, secret) {
            (Self::Header(name), Some(secret)) => format!("{HEADER}:{name}:{secret}"),
            (_, Some(secret)) => secret.to_owned(),
            (_, None) => format!("{UNSIGNED}:{token}"),
        }
    }
}

fn header_secret(sealed: &str) -> Option<(&str, &str)> {
    sealed.strip_prefix(HEADER)?.strip_prefix(':')?.split_once(':')
}

pub fn header_matches(headers: &BTreeMap<String, String>, secrets: &[String]) -> bool {
    secrets.iter().filter_map(|secret| header_secret(secret)).any(|(name, secret)| headers.get(name).is_some_and(|given| same_bytes(given.as_bytes(), secret.as_bytes())))
}

pub fn header_name_problem(name: &str) -> Option<String> {
    let token = !name.is_empty() && name.len() <= 100 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
    if !token {
        return Some("A header name is letters, digits and dashes, such as x-webhook-secret.".to_owned());
    }
    let lower = name.to_lowercase();
    let taken = KEPT_HEADERS.contains(&lower.as_str()) || ["host", "connection", "content-length", "transfer-encoding", "cookie", "set-cookie", "user-agent"].contains(&lower.as_str());
    taken.then(|| format!("{name} already has a meaning of its own. Choose another name, such as x-webhook-secret."))
}

pub async fn address_takes(db: &Db, token: &str) -> Result<Option<Proof>, Error> {
    Ok(find_provider_connection(db, HOOK_PROVIDER, token).await?.map(|found| Proof::taken_by(&found.secrets)))
}

pub async fn address_problems(db: &Db, inbound: &Obj, definition: &Value) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    for trigger in triggers_of(definition) {
        let id = trigger.get("id").and_then(Value::as_str).unwrap_or("");
        if trigger.get("kind").and_then(Value::as_str) != Some("inbound-webhook") {
            continue;
        }
        let asked = Proof::asked_by(&trigger);
        let message = match inbound.get(id).and_then(|h| h.get("token")).and_then(Value::as_str) {
            Some(token) => match (address_takes(db, token).await?, asked) {
                (None, _) | (Some(Proof::Signed), Proof::Unsigned) => continue,
                (Some(taken), asked) if taken == asked => continue,
                (_, Proof::Unsigned) => "This webhook takes requests from anyone, but its address still asks for a secret header. Press \"Make a new address\" on the trigger; the old address stops at once.".to_owned(),
                (_, Proof::Header(name)) => format!("This webhook asks for the secret header {name}, but its address was made without it. Press \"Make a new address\" on the trigger; the old address stops at once."),
                (_, Proof::Signed) => format!("The inbound webhook {id} requires a signature, but its address takes unsigned requests. Press \"Make a new address\" on the trigger; the old address stops at once."),
            },
            None if !matches!(asked, Proof::Header(_)) => continue,
            None => "This webhook has no address yet. Press \"Make an address\" on the trigger.".to_owned(),
        };
        out.push(problem(None, Some(id), format!("definition.triggers.{id}"), message));
    }
    Ok(out)
}

pub async fn sync_hook_connections(db: &Db, before: &Obj, after: &Obj) -> Result<Obj, Error> {
    let mut out = Map::new();
    let mut kept: Vec<String> = Vec::new();
    let gate = connections();
    for (trigger_id, hook) in after {
        let token = hook.get("token").and_then(Value::as_str).unwrap_or("").to_owned();
        let was = before.values().find(|b| b.get("token").and_then(Value::as_str) == Some(token.as_str()) && b.get("connectionId").is_some_and(madops_base::js::truthy));
        let connection_id = match hook.get("connectionId").and_then(Value::as_str).or_else(|| was.and_then(|w| w.get("connectionId")).and_then(Value::as_str)) {
            Some(id) => id.to_owned(),
            None => {
                let proof = hook.get("header").and_then(Value::as_str).map_or(Proof::Signed, |name| Proof::Header(name.to_owned()));
                let secret = proof.sealed(&token, hook.get("secret").and_then(Value::as_str));
                add_provider_connection(db, &NewProviderConnection { id: None, provider: HOOK_PROVIDER.to_owned(), reference: token.clone(), secrets: vec![secret] }, Some(&gate)).await?
            }
        };
        kept.push(connection_id.clone());
        out.insert(trigger_id.clone(), json!({ "token": token, "connectionId": connection_id, "fields": hook.get("fields") }));
    }
    for hook in before.values() {
        if let Some(id) = hook.get("connectionId").and_then(Value::as_str).filter(|id| !id.is_empty()) {
            if !kept.iter().any(|k| k == id) {
                revoke_provider_connection(db, id, Some(&gate)).await?;
            }
        }
    }
    Ok(out)
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::kit::{ConnectionGate, NewProviderConnection, add_provider_connection, find_provider_connection, revoke_provider_connection};
use serde_json::{Map, Value, json};

use crate::definition::{problem, triggers_of};
use crate::js::Obj;

fn connections() -> ConnectionGate {
    ConnectionGate { add: "public.workflows_connection_add".to_owned(), change: "public.workflows_connection_change".to_owned() }
}

pub const HOOK_PROVIDER: &str = "workflows-hook";
pub const UNSIGNED: &str = "unsigned";
pub use madops_base::seams::engine::HOOK_EVENT as INBOUND_EVENT;

pub fn takes_unsigned(secrets: &[String]) -> bool {
    secrets.iter().any(|secret| secret.starts_with(&format!("{UNSIGNED}:")))
}

pub async fn address_unsigned(db: &Db, token: &str) -> Result<bool, Error> {
    let found = find_provider_connection(db, HOOK_PROVIDER, token).await?;
    Ok(found.is_some_and(|f| takes_unsigned(&f.secrets)))
}

pub async fn unsigned_address_problems(db: &Db, inbound: &Obj, definition: &Value) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    for trigger in triggers_of(definition) {
        let id = trigger.get("id").and_then(Value::as_str).unwrap_or("");
        let signed = trigger.get("kind").and_then(Value::as_str) == Some("inbound-webhook") && trigger.get("options").and_then(|o| o.get("requireSignature")) == Some(&Value::Bool(true));
        let token = if signed { inbound.get(id).and_then(|h| h.get("token")).and_then(Value::as_str) } else { None };
        let Some(token) = token else { continue };
        if !address_unsigned(db, token).await? {
            continue;
        }
        out.push(problem(
            None,
            Some(id),
            format!("definition.triggers.{id}"),
            format!("The inbound webhook {id} requires a signature, but its address takes unsigned requests. Press \"Make a new address\" on the trigger (workflows.inbound-webhooks.rotate); the old address stops at once."),
        ));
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
                let secret = hook.get("secret").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| format!("{UNSIGNED}:{token}"));
                add_provider_connection(db, &NewProviderConnection { id: None, provider: HOOK_PROVIDER.to_owned(), reference: token.clone(), secrets: vec![secret] }, Some(&gate)).await?
            }
        };
        kept.push(connection_id.clone());
        out.insert(trigger_id.clone(), json!({ "token": token, "connectionId": connection_id }));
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

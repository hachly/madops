// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::db::{Database, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::ids::new_id;
use madops_base::identity::crypto::sha256_hex;
use madops_base::js::date_parse;
use madops_base::kit::{bearer_text, find_provider_connection};
use madops_base::kit::ingress::{Algorithm, Encoding, signature_matches};
use madops_base::log::{Severity, log};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, IngressAddress, IngressRequest, Permission, RoleAction, SignedIngress, Tool, UndoRule, VerifiedEvent, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::definition::triggers_of;
use crate::inbound::{HOOK_PROVIDER, INBOUND_EVENT, Proof, address_takes, header_matches};
use crate::schemas::{SIGNATURE_HEADER, id};
use crate::store::{db_of, parse_definition_value, version_of};
use crate::tools::common::{MODULE, workflow_tool};

pub const HOOK_RECEIVE: &str = "workflows.inbound-webhooks.receive";

const PER_MINUTE: f64 = 100.0;

const SAME_EVENT: [&str; 5] = ["idempotency-key", "webhook-id", "svix-id", "x-github-delivery", "x-shopify-webhook-id"];

pub const HOOK_PATH: &str = "/hooks/workflows/:token";

fn at<'a>(payload: &'a Map<String, Value>, path: &str) -> Option<&'a Value> {
    let mut parts = path.split('.');
    let mut value = payload.get(parts.next()?)?;
    for part in parts {
        value = value.as_object()?.get(part)?;
    }
    Some(value)
}

const FIELDS_MOST: usize = 100;

fn names_in(payload: &Map<String, Value>, inside: &str, out: &mut Vec<String>) {
    for (name, value) in payload {
        let path = if inside.is_empty() { name.clone() } else { format!("{inside}.{name}") };
        if out.len() >= FIELDS_MOST || name.is_empty() || name.contains(['.', ',']) || path.len() > 200 {
            continue;
        }
        match value {
            Value::Object(inner) if !inner.is_empty() => names_in(inner, &path, out),
            _ => out.push(path),
        }
    }
}

fn kept_of(payload: &Map<String, Value>, keep: &[String]) -> Map<String, Value> {
    let mut out = Map::new();
    for path in keep {
        let mut parts: Vec<&str> = path.split('.').collect();
        let Some(last) = parts.pop() else { continue };
        if parts.iter().chain(std::iter::once(&last)).any(|part| *part == "__proto__" || *part == "constructor" || *part == "prototype") {
            continue;
        }
        let mut into = &mut out;
        for part in parts {
            if !matches!(into.get(part), Some(Value::Object(_))) {
                into.insert(part.to_owned(), Value::Object(Map::new()));
            }
            into = match into.get_mut(part) {
                Some(Value::Object(next)) => next,
                _ => unreachable!(),
            };
        }
        into.insert(last.to_owned(), at(payload, path).cloned().unwrap_or(Value::Null));
    }
    out
}

fn once_key_of(token: &str, path: &str, payload: &Map<String, Value>) -> Option<String> {
    let text = match at(payload, path)? {
        Value::String(text) => madops_base::z::js_trim(text).to_owned(),
        Value::Number(number) if number.as_f64().is_some_and(|n| n.abs() <= 9_007_199_254_740_991.0) => number.to_string(),
        _ => return None,
    };
    (!text.is_empty()).then(|| sha256_hex(&format!("{token}\n{path}\n{text}")))
}

async fn refuse_over_limit(ctx: &Ctx) -> Result<(), Error> {
    let rows = db_of(ctx)?
        .query(
            "SELECT count(*) AS n, min(received_at) AS oldest FROM workflow_inbound_requests
      WHERE sub_account_id = tenancy.sub_account_id() AND account_id = tenancy.account_id() AND received_at > now() - interval '1 minute'",
            &[],
        )
        .await?;
    let first = rows.first();
    let n = first.and_then(|r| r.i64("n")).unwrap_or(0) as f64;
    if n < PER_MINUTE {
        return Ok(());
    }
    let oldest = first.and_then(|r| crate::store::opt_str(r, "oldest")).and_then(|o| date_parse(&o)).unwrap_or_else(|| ctx.now());
    let retry_after = 1f64.max(((oldest + 60_000 - ctx.now()) as f64 / 1000.0).ceil()) as u64;
    let mut error = ToolError::new(ErrorCode::QuotaExceeded, format!("Too many inbound webhook requests in this Sub-account; try again in {retry_after} seconds."));
    error.retry_after_seconds = Some(retry_after);
    Err(Error::Tool(error))
}

async fn connection(token: &str) -> Result<Option<madops_base::kit::db::ProviderConnection>, Error> {
    let db = Database::borrow(&crate::platform().database.migrator).await?;
    find_provider_connection(&db, HOOK_PROVIDER, token).await
}

fn not_found() -> Error {
    Error::Tool(ToolError::new(ErrorCode::NotFound, "Not found."))
}

async fn receive(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    if ctx.tenant.sub_account_id.is_none() {
        return Err(not_found());
    }
    refuse_over_limit(&ctx).await?;
    let token = input.get("token").and_then(Value::as_str).unwrap_or("").to_owned();
    let rows = db
        .query(
            "SELECT w.id, w.live_version, w.status, e.key AS trigger_id FROM workflows w, jsonb_each(w.inbound) e
          WHERE w.account_id = tenancy.account_id() AND w.sub_account_id = tenancy.sub_account_id() AND w.deleted_at IS NULL AND e.value ->> 'token' = $1",
            &[Param::from(&token)],
        )
        .await?;
    let Some(row) = rows.first() else { return Err(not_found()) };
    let workflow_id = row.string("id");
    let trigger_id = row.string("trigger_id");
    let status = row.string("status");
    let live_version = row.i64("live_version");
    let log = async |outcome: &str, once_key: Option<&str>| -> Result<Option<String>, Error> {
        let id = new_id();
        let contact_id: Option<&str> = None;
        let kept = db
            .query(
                "INSERT INTO workflow_inbound_requests (sub_account_id, account_id, id, workflow_id, trigger_id, outcome, contact_id, once_key)
           VALUES (tenancy.sub_account_id(), tenancy.account_id(), $1, $2, $3, $4, $5, $6)
           ON CONFLICT (sub_account_id, account_id, workflow_id, trigger_id, once_key) WHERE once_key IS NOT NULL DO NOTHING RETURNING id",
                &[Param::from(&id), Param::from(&workflow_id), Param::from(&trigger_id), Param::from(outcome), Param::from(contact_id), Param::from(once_key)],
            )
            .await?;
        if kept.is_empty() {
            return Ok(None);
        }
        let mut after = Map::new();
        after.insert("workflowId".into(), json!(workflow_id));
        after.insert("triggerId".into(), json!(trigger_id));
        after.insert("outcome".into(), json!(outcome));
        after.insert("contactId".into(), json!(contact_id));
        ctx.activity.change(ChangeLine::new("workflow-inbound-request", id.clone(), None, Some(after), None, 1));
        Ok(Some(id))
    };
    let Some(Value::Object(payload)) = input.get("payload") else {
        let mut error = ToolError::new(ErrorCode::InvalidInput, "The body must be a JSON object.");
        error.fields = Some(vec![FieldProblem::new("payload", "Send a JSON object.")]);
        return Err(Error::Tool(error));
    };
    let mut names = Vec::new();
    names_in(payload, "", &mut names);
    db.query(
        "UPDATE workflows SET inbound = jsonb_set(inbound, ARRAY[$2, 'fields'], $3::jsonb)
          WHERE account_id = tenancy.account_id() AND sub_account_id = tenancy.sub_account_id() AND id = $1 AND inbound -> $2 -> 'fields' IS DISTINCT FROM $3::jsonb",
        &[Param::from(&workflow_id), Param::from(&trigger_id), Param::json(&json!(names))],
    )
    .await?;
    let version = match live_version {
        Some(number) => version_of(db, &ctx.tenant.account_id, &workflow_id, number).await?,
        None => None,
    };
    let trigger = match &version {
        Some(version) => triggers_of(&parse_definition_value(&version.definition)?)
            .into_iter()
            .find(|t| t.get("id").and_then(Value::as_str) == Some(trigger_id.as_str()) && t.get("kind").and_then(Value::as_str) == Some("inbound-webhook")),
        None => None,
    };
    let Some(trigger) = trigger.filter(|_| status == "published") else {
        log("no-contact", None).await?;
        return Ok(json!({ "accepted": false, "contactId": null, "reason": "The workflow is not published, so nothing starts." }));
    };
    let options = trigger.get("options").unwrap_or(&Value::Null);
    let asked = Proof::asked_by(&trigger);
    if asked != Proof::Unsigned && address_takes(db, &token).await? == Some(Proof::Unsigned) {
        log("no-contact", None).await?;
        let reason = if asked == Proof::Signed {
            "This webhook requires a signed request, and its address takes unsigned ones: make a new address for it."
        } else {
            "This webhook asks for a secret header its address was made without: make a new address for it."
        };
        return Ok(json!({ "accepted": false, "contactId": null, "reason": reason }));
    }
    let value = |field: &str| -> Option<String> {
        let path = options.get("mapping").and_then(|m| m.get(field)).and_then(Value::as_str).unwrap_or(field);
        let text = match at(payload, path)? {
            Value::String(text) => madops_base::z::js_trim(text).to_owned(),
            Value::Number(number) => number.to_string(),
            _ => return None,
        };
        (!text.is_empty()).then_some(text)
    };
    let email = value("email");
    let phone = value("phone");
    let part = |names: [&str; 2]| names.into_iter().find_map(value);
    let name = value("name").or_else(|| Some([part(["first_name", "firstName"]), part(["last_name", "lastName"])].into_iter().flatten().collect::<Vec<_>>().join(" ")).filter(|n| !n.is_empty()));
    let keep: Vec<String> = options.get("keep").and_then(Value::as_array).map(|k| k.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    let mut data = kept_of(payload, &keep);
    let once_key = if email.is_some() || phone.is_some() { options.get("onceBy").and_then(Value::as_str).and_then(|path| once_key_of(&token, path, payload)) } else { None };
    let Some(request_id) = log("accepted", once_key.as_deref()).await? else {
        log("repeated", None).await?;
        return Ok(json!({ "accepted": false, "contactId": null, "reason": "This one started the workflow before, so nothing starts." }));
    };
    if let Some(email) = email {
        data.insert("email".into(), json!(email));
    }
    if let Some(phone) = phone {
        data.insert("phone".into(), json!(phone));
    }
    if let Some(name) = name {
        data.entry("name").or_insert(json!(name));
    }
    let mut hook = json!({ "workflowId": workflow_id, "triggerId": trigger_id });
    if once_key.is_some() {
        hook["requestId"] = json!(request_id);
    }
    data.insert("hook".into(), hook);
    ctx.activity.event(BusinessEventInput::new(INBOUND_EVENT, data));
    Ok(json!({ "accepted": true, "contactId": null, "reason": null }))
}

fn ingress() -> SignedIngress {
    SignedIngress {
        verify_all: None,
        verify: Arc::new(|input: Value, request: IngressRequest| {
            Box::pin(async move {
                let token = input.get("token").and_then(Value::as_str).unwrap_or("").to_owned();
                let Some(found) = connection(&token).await? else { return Ok(None) };
                let (name, proven) = match Proof::taken_by(&found.secrets) {
                    Proof::Unsigned => (String::new(), true),
                    Proof::Signed => {
                        let signature = request.headers.get(SIGNATURE_HEADER).cloned().unwrap_or_default();
                        (SIGNATURE_HEADER.to_owned(), signature_matches(request.body.as_deref().unwrap_or(""), &signature, &found.secrets, Algorithm::Sha256, Encoding::Hex))
                    }
                    Proof::Header(name) => {
                        let proven = header_matches(&request.headers, &found.secrets);
                        (name, proven)
                    }
                };
                if !proven {
                    let why = if request.headers.contains_key(&name) { "wrong" } else { "missing" };
                    log(Severity::Warning, "an inbound webhook refused a request", json!({ "connectionId": found.id, "accountId": found.account_id, "subAccountId": found.sub_account_id, "header": name, "why": why, "status": 401 }));
                    return Ok(None);
                }
                let event_id = SAME_EVENT.iter().find_map(|name| request.headers.get(*name).filter(|id| !id.is_empty())).cloned().unwrap_or_else(new_id);
                Ok(Some(VerifiedEvent { connection_id: found.id, account_id: found.account_id, sub_account_id: found.sub_account_id, event_id }))
            })
        }),
        replayed: None,
        quota: None,
        after_region_loss: None,
        address: Some(IngressAddress {
            path: HOOK_PATH,
            input: Arc::new(|params: &BTreeMap<String, String>, body: &Value| json!({ "token": params.get("token").cloned().unwrap_or_default(), "payload": body })),
            exists: Some(Arc::new(|params: &BTreeMap<String, String>| {
                let token = params.get("token").cloned().unwrap_or_default();
                Box::pin(async move { Ok(connection(&token).await?.is_some()) })
            })),
        }),
    }
}

pub fn tools() -> Vec<Tool> {
    let receive_tool = workflow_tool(Tool {
        name: HOOK_RECEIVE,
        title: "Take a request to an inbound webhook",
        description: "A JSON request to an inbound webhook trigger's own address starts its workflow for the Contact its mapping finds (or adds, when the trigger may), with the values the trigger keeps. Only the address's own Sub-account is reached; a trigger that requires signatures takes only requests signed with its secret, one that names a secret header only requests that carry it, and one that names an identifying field starts once for each of its values. Each request starts it once: one that repeats an earlier Idempotency-Key (or webhook-id, svix-id, X-GitHub-Delivery or X-Shopify-Webhook-Id) starts nothing more.",
        input: z::object([("token", bearer_text(z::string().min(1).max(200))), ("payload", z::unknown())]),
        output: z::object([("accepted", z::boolean()), ("contactId", id().nullable()), ("reason", z::string().nullable())]),
        tables: vec!["workflow_inbound_requests", "workflows"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A request that arrived stays in the trigger\u{2019}s log; end the Enrollment it started to undo its effect."),
        principals: vec![PrincipalKind::Provider],
        permission: Permission { module: MODULE, action: RoleAction::View },
        copy: CopyRule::not_applicable("It takes requests; it is no setup."),
        examples: vec![json!({ "token": "example-token", "payload": { "email": "ada@example.com" } })],
        ingress: Some(ingress()),
        handler: handler(receive),
        ..Tool::default()
    });
    vec![receive_tool]
}

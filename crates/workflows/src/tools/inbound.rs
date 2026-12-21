// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::db::{Database, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::kit::find_provider_connection;
use madops_base::kit::ingress::{Algorithm, Encoding, signature_matches};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, IngressAddress, IngressRequest, Permission, RoleAction, SignedIngress, Tool, UndoRule, VerifiedEvent, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::definition::triggers_of;
use crate::inbound::{HOOK_PROVIDER, INBOUND_EVENT, address_unsigned, takes_unsigned};
use crate::schemas::{SIGNATURE_HEADER, id};
use crate::store::{db_of, parse_definition_value, version_of};
use crate::tools::common::{MODULE, workflow_tool};

pub const HOOK_RECEIVE: &str = "workflows.inbound-webhooks.receive";

const PER_MINUTE: f64 = 100.0;
pub const HOOK_PATH: &str = "/hooks/workflows/:token";

fn at<'a>(payload: &'a Map<String, Value>, path: &str) -> Option<&'a Value> {
    let mut parts = path.split('.');
    let mut value = payload.get(parts.next()?)?;
    for part in parts {
        value = value.as_object()?.get(part)?;
    }
    Some(value)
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
    let log = async |outcome: &str, contact_id: Option<&str>| -> Result<(), Error> {
        let id = new_id();
        db.query(
            "INSERT INTO workflow_inbound_requests (sub_account_id, account_id, id, workflow_id, trigger_id, outcome, contact_id)
           VALUES (tenancy.sub_account_id(), tenancy.account_id(), $1, $2, $3, $4, $5)",
            &[Param::from(&id), Param::from(&workflow_id), Param::from(&trigger_id), Param::from(outcome), Param::from(contact_id)],
        )
        .await?;
        let mut after = Map::new();
        after.insert("workflowId".into(), json!(workflow_id));
        after.insert("triggerId".into(), json!(trigger_id));
        after.insert("outcome".into(), json!(outcome));
        after.insert("contactId".into(), json!(contact_id));
        ctx.activity.change(ChangeLine::new("workflow-inbound-request", id, None, Some(after), None, 1));
        Ok(())
    };
    let Some(Value::Object(payload)) = input.get("payload") else {
        let mut error = ToolError::new(ErrorCode::InvalidInput, "The body must be a JSON object.");
        error.fields = Some(vec![FieldProblem::new("payload", "Send a JSON object.")]);
        return Err(Error::Tool(error));
    };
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
    if options.get("requireSignature") == Some(&Value::Bool(true)) && address_unsigned(db, &token).await? {
        log("no-contact", None).await?;
        return Ok(json!({ "accepted": false, "contactId": null, "reason": "This webhook requires a signed request, and its address takes unsigned ones: make a new address for it." }));
    }
    let value = |field: &str| -> Option<String> {
        let path = options.get("mapping")?.get(field)?.as_str()?;
        let text = madops_base::z::js_trim(at(payload, path)?.as_str()?);
        (!text.is_empty()).then(|| text.to_owned())
    };
    let email = value("email");
    let phone = value("phone");
    let keep: Vec<String> = options.get("keep").and_then(Value::as_array).map(|k| k.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    let mut data = kept_of(payload, &keep);
    log("accepted", None).await?;
    if let Some(email) = email {
        data.insert("email".into(), json!(email));
    }
    if let Some(phone) = phone {
        data.insert("phone".into(), json!(phone));
    }
    data.insert("hook".into(), json!({ "workflowId": workflow_id, "triggerId": trigger_id }));
    ctx.activity.event(BusinessEventInput::new(INBOUND_EVENT, data));
    Ok(json!({ "accepted": true, "contactId": null, "reason": null }))
}

fn ingress() -> SignedIngress {
    SignedIngress {
        verify: Arc::new(|input: Value, request: IngressRequest| {
            Box::pin(async move {
                let token = input.get("token").and_then(Value::as_str).unwrap_or("").to_owned();
                let Some(found) = connection(&token).await? else { return Ok(None) };
                let signed = !takes_unsigned(&found.secrets);
                let signature = request.headers.get(SIGNATURE_HEADER).cloned().unwrap_or_default();
                if signed && !signature_matches(request.body.as_deref().unwrap_or(""), &signature, &found.secrets, Algorithm::Sha256, Encoding::Hex) {
                    return Ok(None);
                }
                let event_id = request.headers.get("idempotency-key").cloned().unwrap_or_else(new_id);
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
        description: "A JSON request to an inbound webhook trigger's own address starts its workflow for the Contact its mapping finds (or adds, when the trigger may), with the values the trigger keeps. Only the address's own Sub-account is reached; a trigger that requires signatures takes only requests signed with its secret.",
        input: z::object([("token", z::string().min(1).max(200)), ("payload", z::unknown())]),
        output: z::object([("accepted", z::boolean()), ("contactId", id().nullable()), ("reason", z::string().nullable())]),
        tables: vec!["workflow_inbound_requests"],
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

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod definitions;

use std::collections::HashMap;
use std::sync::Arc;

use futures::future::join_all;
use madops_base_core::context::{Activity, BusinessEventInput, Caller, ChangeLine, Ctx, NestedCallOptions, OutsideAgain, OutsideOptions, Place};
use madops_base_core::db::{Db, Param};
use madops_base_core::error::{Error, NeedsPerson, ToolError};
use madops_base_core::ids::new_id;
use madops_base_core::tool::{Handler, IngressRequest, SignedIngress, Tool, handler};
use serde_json::{Value, json};

use crate::bridge::Bridge;

tokio::task_local! {
    static PARENT: String;
}

struct Fixtures {
    bridge: Bridge,
    handlers: HashMap<&'static str, Handler>,
    verifiers: HashMap<&'static str, SignedIngress>,
}

pub(crate) fn install(tools: &mut Vec<Tool>, bridge: &Bridge, config: Value) -> Result<(), Error> {
    let config: &'static Value = Box::leak(Box::new(config));
    let fixtures = Arc::new(Fixtures {
        bridge: bridge.clone(),
        handlers: tools.iter().map(|tool| (tool.name, tool.handler.clone())).collect(),
        verifiers: tools.iter().filter_map(|tool| Some((tool.name, tool.ingress.clone()?))).collect(),
    });
    if config["standalone"] == true {
        tools.clear();
    }
    for change in config["definitions"].as_array().into_iter().flatten() {
        let name = change["name"].as_str().ok_or_else(|| Error::other("Missing fixture tool name"))?;
        let mut tool = if let Some(def) = change.get("definition") {
            definitions::build(def)?
        } else {
            let original = change["alias"].as_str().unwrap_or(name);
            tools.iter().find(|t| t.name == original).cloned().ok_or_else(|| Error::other(format!("No tool named {original} to override")))?
        };
        tool.name = name;
        definitions::apply(&mut tool, change)?;
        if change["handler"] == true {
            let fixtures = fixtures.clone();
            tool.handler = handler(move |input, ctx| {
                let fixtures = fixtures.clone();
                async move {
                    let mut context = json!({
                        "tenant": ctx.tenant, "operationId": ctx.operation_id, "costEstimate": ctx.cost_estimate, "surface": ctx.surface,
                        "visibility": ctx.visibility, "db": ctx.db.is_some(), "grantId": ctx.grant_id, "approved": ctx.approved,
                        "approvalId": ctx.approval_id, "throughCode": ctx.through_code, "ourPrices": ctx.our_prices,
                        "reservation": ctx.reservation, "via": ctx.via, "chosen": ctx.chosen,
                        "entryId": ctx.activity.own_entry_id(), "clientAddress": ctx.client_address, "clientAgent": ctx.client_agent,
                        "visitorFieldKeys": ctx.visitor_field_keys, "visitorPage": ctx.visitor_page, "clientPlace": ctx.client_place,
                    });
                    for k in ["grantId", "approvalId", "throughCode", "visitorFieldKeys", "visitorPage"] {
                        if context[k].is_null() {
                            context.as_object_mut().unwrap().remove(k);
                        }
                    }
                    let caller = ctx.tools();
                    fixtures.invoke(json!({"method":"handler", "name":name, "input":input, "context":context}), Some(ctx), Some(caller)).await
                }
            });
        }
        if change["verify"] == true {
            let fixtures = fixtures.clone();
            let verify = Arc::new(move |input: Value, request: IngressRequest| -> madops_base_core::tool::BoxFuture<_> {
                let fixtures = fixtures.clone();
                Box::pin(async move {
                    let request = json!({"headers":request.headers, "body": request.body, "now":request.now});
                    let result = fixtures.invoke(json!({"method":"verify", "name":name, "input":input, "request":request}), None, None).await?;
                    Ok(serde_json::from_value(result)?)
                })
            });
            if let Some(ingress) = &mut tool.ingress {
                ingress.verify = verify;
                ingress.verify_all = None;
            } else {
                tool.ingress = Some(SignedIngress { verify, verify_all: None, replayed: None, quota: None, after_region_loss: None, address: None });
            }
        }
        if let Some(existing) = tools.iter_mut().find(|t| t.name == name) {
            *existing = tool;
        } else {
            tools.push(tool);
        }
    }
    Ok(())
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

fn place(v: &Value) -> Place {
    v.get("subAccountId").map_or(Place::Unset, |id| Place::of(id.as_str().map(str::to_owned)))
}

pub(super) fn line(v: &Value) -> ChangeLine {
    ChangeLine {
        record_kind: text(&v["recordKind"]),
        record_id: text(&v["recordId"]),
        sub_account: place(v),
        before: v["before"].as_object().cloned(),
        after: v["after"].as_object().cloned(),
        version_before: v["versionBefore"].as_i64(),
        version_after: v["versionAfter"].as_i64().unwrap_or_default(),
        follow_on: None,
    }
}

pub(super) fn event(v: &Value) -> BusinessEventInput {
    BusinessEventInput {
        type_: text(&v["type"]),
        schema_version: v["schemaVersion"].as_i64().unwrap_or(1),
        record_kind: v["recordKind"].as_str().map(str::to_owned),
        record_id: v["recordId"].as_str().map(str::to_owned),
        sub_account: place(v),
        data: v["data"].as_object().cloned().unwrap_or_default(),
    }
}

fn record(activity: &Activity, changes: &Value) -> Result<(), Error> {
    for item in changes.as_array().into_iter().flatten() {
        let v = &item["value"];
        match item["method"].as_str() {
            Some("change") => activity.change(line(v)),
            Some("event") => activity.event(event(v)),
            Some("keep") => activity.keep(),
            Some("needed") => activity.needed(&text(&v["module"]), serde_json::from_value(v["action"].clone())?, text_opt(&v["subAccountId"])),
            Some("undoOf") => activity.undo_of(&text(v))?,
            Some("standing") => activity.standing(line(&v["line"]), &text(&v["entryId"]), v["events"].as_array().into_iter().flatten().map(event).collect())?,
            _ => return Err(Error::other("Unknown fixture activity")),
        }
    }
    Ok(())
}

fn text_opt(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}

fn options(v: &Value) -> Result<NestedCallOptions, Error> {
    Ok(NestedCallOptions {
        key: text_opt(&v["key"]),
        approval_id: text_opt(&v["approvalId"]),
        sub_account_id: text_opt(&v["subAccountId"]),
        as_own_action: v["asOwnAction"] == true,
        own_right: v["ownRight"] == true,
        rights_now: false,
        our_prices: v["ourPrices"] == true,
        as_of: None,
        under_grant: text_opt(&v["underGrant"]),
        visitor_field_keys: serde_json::from_value(v["visitorFieldKeys"].clone())?,
        code_scopes: serde_json::from_value(v["codeScopes"].clone())?,
        held_to: None,
        sensitive: if let Some(s) = v.get("sensitive") { Some((serde_json::from_value(s["kind"].clone())?, text(&s["reason"]))) } else { None },
    })
}

pub(super) async fn query(db: &Db, input: &Value) -> Result<Value, Error> {
    let sql = text(&input["sql"]);
    let params: Vec<_> = input["params"].as_array().into_iter().flatten().map(Param::from_value).collect();
    let command = sql.trim_start().split_whitespace().next().unwrap_or_default().to_ascii_uppercase();
    if matches!(command.as_str(), "UPDATE" | "DELETE" | "INSERT") && !sql.to_ascii_uppercase().contains("RETURNING") {
        let count = db.execute(&sql, &params).await?;
        return Ok(json!({"rows":[], "rowCount":count, "dates":[]}));
    }
    let rows = db.query(&sql, &params).await?;
    let dates: Vec<_> =
        rows.first().into_iter().flat_map(|row| row.inner().columns()).filter(|c| matches!(c.type_().name(), "timestamp" | "timestamptz" | "date")).map(|c| c.name()).collect();
    Ok(json!({"rows":rows.iter().map(|r| r.to_json()).collect::<Vec<_>>(), "rowCount":rows.len(), "dates":dates}))
}

fn answer(value: Result<Value, Error>, failures: &mut Vec<Error>) -> Value {
    match value {
        Ok(value) => json!({"value": value}),
        Err(Error::Tool(e)) => json!({"error":e}),
        Err(Error::NeedsPerson(n)) => json!({"needs":{"kind":n.kind,"count":n.count,"cost":n.cost,"later":n.later},"message":n.message}),
        Err(e) => {
            let mut reply = json!({"message":e.to_string(), "failure":failures.len()});
            if let Error::Db(db) = &e {
                reply["message"] = json!(db.message());
                reply["code"] = json!(db.code());
                reply["constraint"] = json!(db.constraint());
                reply["detail"] = json!(db.detail());
            }
            failures.push(e);
            reply
        }
    }
}

fn result(reply: &Value) -> Result<Value, Error> {
    if let Some(error) = reply.get("error") {
        return Err(serde_json::from_value::<ToolError>(error.clone())?.into());
    }
    if let Some(n) = reply.get("needs") {
        return Err(NeedsPerson {
            message: text(&reply["message"]),
            kind: serde_json::from_value(n["kind"].clone())?,
            count: n["count"].as_u64(),
            cost: serde_json::from_value(n["cost"].clone())?,
            later: n["later"] == true,
        }
        .into());
    }
    if let Some(message) = reply.get("message") {
        return Err(Error::other(text(message)));
    }
    Ok(reply["value"].clone())
}

impl Fixtures {
    fn invoke(self: &Arc<Self>, mut request: Value, ctx: Option<Ctx>, caller: Option<Caller>) -> futures::future::BoxFuture<'_, Result<Value, Error>> {
        Box::pin(async move {
            let id = new_id();
            let name = text(&request["name"]);
            request["id"] = json!(id);
            request["parent"] = json!(PARENT.try_with(Clone::clone).ok());
            let mut step = self.bridge.post("fixtures/invoke", &request).await?;
            let mut failures = Vec::new();
            loop {
                if let Some(ctx) = &ctx {
                    record(&ctx.activity, &step["changes"])?;
                }
                if let Some(done) = step.get("result") {
                    if let Some(index) = done["failure"].as_u64() {
                        return Err(failures.into_iter().nth(index as usize).unwrap_or_else(|| Error::other("Missing fixture error")));
                    }
                    return result(done);
                }
                let actions = step["actions"].as_array().filter(|a| !a.is_empty()).ok_or_else(|| Error::other("Missing fixture actions"))?;
                let results = PARENT
                    .scope(
                        id.clone(),
                        join_all(actions.iter().map(|action| async {
                            let outcome = self.perform(&name, ctx.as_ref(), caller.as_ref(), action).await;
                            (outcome, ctx.as_ref().is_some_and(|c| c.activity.recorded()))
                        })),
                    )
                    .await;
                let replies: Vec<_> = results
                    .into_iter()
                    .map(|(outcome, recorded)| {
                        let mut reply = answer(outcome, &mut failures);
                        reply["recorded"] = json!(recorded);
                        reply
                    })
                    .collect();
                step = self.bridge.post("fixtures/resume", &json!({"id":id,"replies":replies})).await?;
            }
        })
    }

    async fn perform(self: &Arc<Self>, name: &str, ctx: Option<&Ctx>, caller: Option<&Caller>, a: &Value) -> Result<Value, Error> {
        let called = text(&a["name"]);
        if a["method"] == "call" {
            let caller = caller.ok_or_else(|| Error::other("Missing nested caller"))?;
            return Ok(caller.call_with(&called, a["input"].clone(), options(&a["options"])?).await?.to_json());
        }
        if a["method"] == "verify" {
            let ingress = self.verifiers.get(called.as_str()).ok_or_else(|| Error::other(format!("No verifier for {called}")))?;
            let v = &a["request"];
            let request = IngressRequest { body: text_opt(&v["body"]), headers: serde_json::from_value(v["headers"].clone())?, now: v["now"].as_i64() };
            return Ok(json!((ingress.verify)(a["input"].clone(), request).await?));
        }
        let ctx = ctx.ok_or_else(|| Error::other("Missing fixture context"))?;
        match a["method"].as_str() {
            Some("query") => query(ctx.db()?, a).await,
            Some("costs") => {
                ctx.services.costs(serde_json::from_value(a["cost"].clone())?).await?;
                Ok(Value::Null)
            }
            Some("original") => {
                let handler = self.handlers.get(called.as_str()).ok_or_else(|| Error::other(format!("No handler for {called}")))?;
                let mut modified = ctx.clone();
                modified.tenant = serde_json::from_value(a["tenant"].clone())?;
                modified.approved = a["approved"] == true;
                modified.visibility = serde_json::from_value(a["visibility"].clone())?;
                super::run_original(handler, a["input"].clone(), modified, a["anotherClient"] == true).await
            }
            Some("outside") => {
                let options = a.get("options").map(|v| OutsideOptions {
                    limit_seconds: v["limitSeconds"].as_u64(),
                    again: match v["again"].as_str() {
                        Some("kept-answers") => Ok(OutsideAgain::KeptAnswers),
                        Some("checks-first") => Ok(OutsideAgain::ChecksFirst),
                        Some("reads") => Ok(OutsideAgain::Reads),
                        _ => Err(text(&v["again"]["never"])),
                    },
                });
                let fixtures = self.clone();
                let parent = PARENT.get();
                let request = json!({"method":"outside","name":name});
                ctx.services.outside(Box::new(move |caller| Box::pin(async move { PARENT.scope(parent, fixtures.invoke(request, None, Some(caller))).await })), options).await
            }
            _ => Err(Error::other("Unknown fixture action")),
        }
    }
}

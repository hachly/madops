// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use axum::http::Method as HttpMethod;
use futures::{StreamExt, TryStreamExt, stream};
use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Database, Db, Row};
use madops_base::error::{Error, ToolError};
use madops_base::front::{Answer, Incoming, Reply, hosts::FrontFirst};
use madops_base::ids::new_id;
use madops_base::js::encode_uri_component;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::log::report_error;
use madops_base::kit::ingress::{Algorithm, Encoding, signature_matches};
use madops_base::kit::{NewProviderConnection, ProviderConnection, add_provider_connection, find_provider_connection, revoke_provider_connection};
use madops_base::params;
use madops_base::record::{ID, db_of, json_object, kept, not_found, one, place_of, record_tool};
use madops_base::seams::networks::{Method, str as text};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, IngressAddress, RoleAction, SignedIngress, Tool, UndoRule, VerifiedEvent};
use madops_base::z;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{ABOUT, call, gid};
use crate::Setup;
use crate::connections::{allowed, gate, load};
use crate::hub::Hub;
use crate::provider::{Listener, Offered, Refusal};
use crate::steps::{read, unless_refused};
use crate::tokens::tenant;
use crate::tools::permission;

const PATH: &str = "/hooks/asana/:hook";
const SECRET_HEADER: &str = "x-hook-secret";
const SIGNATURE_HEADER: &str = "x-hook-signature";
const COMPLETED: &str = "integrations.asana.task-completed";
const HANDSHAKE_MS: i64 = 120_000;
const AT_ONCE: usize = 8;

pub struct Handshake {
    pub hub: Arc<Hub>,
}

#[async_trait]
impl FrontFirst for Handshake {
    async fn answer(&self, request: &Incoming, _host: &str) -> Option<Answer> {
        if request.method != HttpMethod::POST {
            return None;
        }
        let secret = request.header(SECRET_HEADER)?.to_owned();
        let hook = request.url.path().strip_prefix("/hooks/asana/")?.to_owned();
        ID.parse(&json!(hook)).ok()?;
        let since = iso_ms(self.hub.now() - HANDSHAKE_MS);
        let asked = self
            .hub
            .platform
            .database
            .system(|db| async move { one(&db, "SELECT 1 FROM public.integration_hooks WHERE id = $1 AND remote_id IS NULL AND asked_at > $2::timestamptz", params![hook, since]).await })
            .await
            .ok()?;
        asked?;
        let mut reply = Reply::default();
        reply.header("cache-control", "no-store");
        reply.header("X-Hook-Secret", secret);
        Some(reply.body(200, Some("text/plain; charset=utf-8"), Vec::new()))
    }
}

async fn hooks_of(db: &Db, listener: &Listener) -> Result<Vec<Row>, Error> {
    let values = params![&listener.place.sub_account_id, &listener.place.account_id, &listener.id];
    Ok(db.query("SELECT id, place, remote_id FROM integration_hooks WHERE sub_account_id = $1 AND account_id = $2 AND connection_id = $3 ORDER BY id", values).await?)
}

async fn forget(db: &Db, listener: &Listener, hook: &str) -> Result<(), Error> {
    if let Some(live) = find_provider_connection(db, ABOUT.id, hook).await? {
        revoke_provider_connection(db, &live.id, Some(&gate())).await?;
    }
    let values = params![&listener.place.sub_account_id, &listener.place.account_id, hook];
    db.execute("DELETE FROM integration_hooks WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", values).await?;
    Ok(())
}

fn at(remote: &str) -> String {
    format!("/webhooks/{}", encode_uri_component(remote))
}

async fn end(hub: &Hub, token: &str, remote: &str) {
    if let Err(error) = call(hub, token, Method::Delete, &at(remote), None).await {
        report_error("asana", &error.to_string());
    }
}

async fn alive(hub: &Hub, token: &str, remote: &str) -> Result<bool, Error> {
    match call(hub, token, Method::Get, &format!("{}?opt_fields=active", at(remote)), None).await? {
        Ok(hook) => Ok(hook["data"]["active"] != json!(false)),
        Err(refusal) if refusal.dead_token() => Err(refusal.of_read(ABOUT.name)),
        Err(_) => Ok(false),
    }
}

struct Made {
    id: String,
    remote: String,
    secret: String,
}

async fn ask(hub: &Hub, listener: &Listener, token: &str, project: &Offered) -> Result<Result<Made, Refusal>, Error> {
    let id = new_id();
    let values = params![&listener.place.sub_account_id, &listener.place.account_id, &id, &listener.id, project.id.as_ref(), iso_ms(hub.now())];
    hub.platform
        .database
        .with_side_tenant(&tenant(&listener.place), |db| async move {
            db.execute("INSERT INTO integration_hooks (sub_account_id, account_id, id, connection_id, place, asked_at) VALUES ($1, $2, $3, $4, $5, $6::timestamptz)", values).await?;
            Ok(())
        })
        .await?;
    let base = hub.platform.settings()?.hook_base.trim_end_matches('/').to_owned();
    let data = json!({
        "resource": project.id,
        "target": format!("{base}/hooks/asana/{id}"),
        "filters": [{"resource_type": "task", "action": "changed", "fields": ["completed"]}],
    });
    let made = match call(hub, token, Method::Post, "/webhooks", Some(data)).await? {
        Ok(made) => made,
        Err(refusal) if refusal.dead_token() => return Err(refusal.of_read(ABOUT.name)),
        Err(refusal) => {
            let values = params![&listener.place.sub_account_id, &listener.place.account_id, &id];
            let sql = "DELETE FROM integration_hooks WHERE sub_account_id = $1 AND account_id = $2 AND id = $3";
            hub.platform.database.with_side_tenant(&tenant(&listener.place), |db| async move { Ok(db.execute(sql, values).await?) }).await?;
            return Ok(Err(refusal));
        }
    };
    let remote = gid(&made["data"]).ok_or_else(|| Error::other("Asana made a hook without naming it."))?;
    let secret = text(&made["X-Hook-Secret"]).ok_or_else(|| Error::other("Asana made a hook without telling its secret."))?.to_owned();
    Ok(Ok(Made { id, remote, secret }))
}

pub async fn listen(hub: &Hub, db: &Db, listener: &Listener, token: &str, new: &[String]) -> Result<JsonObject, Error> {
    let rows = hooks_of(db, listener).await?;
    let wanted: BTreeSet<_> = listener.places.iter().filter_map(|project| project.id.as_deref()).collect();
    let mut heard = BTreeSet::new();
    let checked: Vec<(Row, bool)> = stream::iter(rows)
        .map(|row| {
            let (place, remote) = (row.string("place"), row.str("remote_id"));
            let wanted = wanted.contains(place.as_str());
            async move {
                let live = match remote {
                    Some(remote) if wanted => alive(hub, token, &remote).await?,
                    _ => false,
                };
                Ok::<_, Error>((row, live))
            }
        })
        .buffered(AT_ONCE)
        .try_collect()
        .await?;
    let mut ending = Vec::new();
    for (row, live) in checked {
        if live && heard.insert(row.string("place")) {
            continue;
        }
        forget(db, listener, &row.string("id")).await?;
        ending.extend(row.str("remote_id"));
    }
    let missing: Vec<_> = listener.places.iter().filter(|project| project.id.as_ref().is_some_and(|id| !heard.contains(id))).cloned().collect();
    let made: Vec<Result<Result<Made, Refusal>, Error>> = stream::iter(missing.clone())
        .map(|project| async move {
            match ask(hub, listener, token, &project).await? {
                Ok(made) => Ok(Ok(made)),
                Err(refusal) if !refusal.closed() || project.id.as_ref().is_some_and(|id| new.contains(id)) => Err(ToolError::invalid(format!("Asana would not tell us about tasks in {}: {}", project.name, refusal.message)).into()),
                Err(refusal) => Ok(Err(refusal)),
            }
        })
        .buffered(AT_ONCE)
        .collect()
        .await;
    if made.iter().any(Result::is_err) {
        let orphans = made.iter().flatten().flatten().map(|hook| hook.remote.clone()).collect::<Vec<_>>();
        futures::future::join_all(orphans.iter().map(|remote| end(hub, token, remote))).await;
    }
    let mut refused = JsonObject::new();
    for (project, hook) in missing.iter().zip(made.into_iter().collect::<Result<Vec<_>, _>>()?) {
        let hook = match hook {
            Ok(hook) => hook,
            Err(refusal) => {
                let why = format!("Asana no longer tells us about its tasks ({}). Ask for access to it in Asana, or take it away here.", refusal.message);
                refused.insert(project.id.clone().unwrap_or_default(), why.into());
                continue;
            }
        };
        let connection = NewProviderConnection { id: None, provider: ABOUT.id.into(), reference: hook.id.clone(), secrets: vec![hook.secret] };
        add_provider_connection(db, &connection, Some(&gate())).await?;
        db.execute(
            "UPDATE integration_hooks SET remote_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![&listener.place.sub_account_id, &listener.place.account_id, &hook.id, &hook.remote],
        )
        .await?;
    }
    futures::future::join_all(ending.iter().map(|remote| end(hub, token, remote))).await;
    Ok(refused)
}

pub async fn dropped(hub: &Hub, listener: &Listener, token: &str) -> Result<JsonObject, Error> {
    let rows = hub.platform.database.with_side_tenant(&tenant(&listener.place), |db| async move { hooks_of(&db, listener).await }).await?;
    let mut heard = BTreeSet::new();
    for row in rows {
        if let Some(remote) = row.str("remote_id")
            && alive(hub, token, &remote).await?
        {
            heard.insert(row.string("place"));
        }
    }
    let silent = listener.places.iter().filter_map(|project| project.id.clone()).filter(|id| !heard.contains(id));
    Ok(silent.map(|id| (id, "Asana stopped telling us about its tasks. Save the projects again to start it.".into())).collect())
}

pub async fn stop(hub: &Hub, db: &Db, listener: &Listener, token: Option<&str>) -> Result<(), Error> {
    let mut rows = hooks_of(db, listener).await?;
    rows.retain(|row| !listener.places.iter().any(|project| project.id == row.str("place")));
    for row in &rows {
        forget(db, listener, &row.string("id")).await?;
    }
    if let Some(token) = token {
        let remotes: Vec<_> = rows.iter().filter_map(|row| row.str("remote_id")).collect();
        stream::iter(&remotes).for_each_concurrent(AT_ONCE, |remote| end(hub, token, remote)).await;
    }
    Ok(())
}

async fn address(hub: &Hub, hook: &str) -> Result<Option<ProviderConnection>, Error> {
    if ID.parse(&json!(hook)).is_err() {
        return Ok(None);
    }
    let db = Database::borrow(&hub.platform.database.migrator).await?;
    find_provider_connection(&db, ABOUT.id, hook).await
}

fn ingress(setup: &Setup) -> SignedIngress {
    let (verifies, exists) = (setup.clone(), setup.clone());
    SignedIngress {
        verify: Arc::new(move |input, request| {
            let hub = verifies.hub();
            Box::pin(async move {
                let hook = input["hook"].as_str().unwrap_or_default();
                let Some(found) = address(&hub, hook).await? else { return Ok(None) };
                let body = request.body.as_deref().unwrap_or_default();
                let signature = request.headers.get(SIGNATURE_HEADER).map(String::as_str).unwrap_or_default();
                if !signature_matches(body, signature, &found.secrets, Algorithm::Sha256, Encoding::Hex) {
                    return Ok(None);
                }
                let event_id = Sha256::digest(format!("{hook} {body}")).iter().map(|byte| format!("{byte:02x}")).collect();
                Ok(Some(VerifiedEvent { connection_id: found.id, account_id: found.account_id, sub_account_id: found.sub_account_id, event_id }))
            })
        }),
        verify_all: None,
        replayed: Some(Arc::new(|mut saved| {
            saved["completed"] = 0.into();
            saved
        })),
        quota: None,
        after_region_loss: None,
        address: Some(IngressAddress {
            path: PATH,
            input: Arc::new(|params: &BTreeMap<String, String>, body: &Value| json!({"hook": params.get("hook").cloned().unwrap_or_default(), "events": body["events"]})),
            exists: Some(Arc::new(move |params: &BTreeMap<String, String>| {
                let (hub, hook) = (exists.hub(), params.get("hook").cloned().unwrap_or_default());
                Box::pin(async move { Ok(address(&hub, &hook).await?.is_some()) })
            })),
        }),
    }
}

pub fn tool(setup: &Setup) -> Tool {
    record_tool(Tool {
        name: "asana.events.receive",
        title: "Take what Asana tells us",
        description: "Asana calls this when a task in a chosen project is completed, signed with that project's own secret. Each completion starts the workflows that wait for it once, however often Asana says it; a project the Sub-account's connection does not allow starts nothing.",
        input: z::object([("hook", ID.clone()), ("events", z::array(z::unknown()).max(1000).default(json!([])))]),
        output: z::object([("completed", z::number().int())]),
        tables: vec!["integration_notes"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What happened in Asana stays there; end the run it started instead."),
        principals: vec![PrincipalKind::Provider],
        permission: permission(RoleAction::View),
        copy: CopyRule::not_applicable("It takes events; it is no setup."),
        examples: vec![json!({"hook": madops_base::record::EXAMPLE_ID, "events": [{"action": "changed", "resource": {"gid": "1200000000000012", "resource_type": "task"}, "change": {"field": "completed"}}]})],
        ingress: Some(ingress(setup)),
        handler: setup.bind(receive),
        ..Tool::default()
    })
}

fn changed(events: &Value) -> Vec<String> {
    let changed = events.as_array().into_iter().flatten().filter(|event| {
        event["resource"]["resource_type"] == "task" && event["action"] == "changed" && text(&event["change"]["field"]).is_none_or(|field| field == "completed")
    });
    changed.filter_map(|event| gid(&event["resource"])).collect::<BTreeSet<_>>().into_iter().collect()
}

#[derive(Serialize, Deserialize)]
struct Completed {
    task: String,
    at: String,
    title: String,
    link: Option<String>,
}

async fn completed(hub: &Hub, token: &str, project: &str, task: String) -> Result<Option<Completed>, Error> {
    let path = format!("/tasks/{}?opt_fields=name,completed,completed_at,permalink_url,memberships.project", encode_uri_component(&task));
    let found = match call(hub, token, Method::Get, &path, None).await? {
        Ok(found) => found["data"].clone(),
        Err(refusal) if refusal.dead_token() => return Err(refusal.of_read(ABOUT.name)),
        Err(_) => return Ok(None),
    };
    let here = found["memberships"].as_array().into_iter().flatten().any(|one| gid(&one["project"]).as_deref() == Some(project));
    let Some(at) = text(&found["completed_at"]).filter(|_| here && found["completed"] == json!(true)) else { return Ok(None) };
    Ok(Some(Completed {
        task,
        at: at.to_owned(),
        title: text(&found["name"]).unwrap_or_default().to_owned(),
        link: text(&found["permalink_url"]).map(str::to_owned),
    }))
}

async fn receive(hub: Arc<Hub>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let nothing = |ctx: &Ctx| Ok(kept(ctx, json!({"completed": 0})));
    let tasks = changed(&input["events"]);
    let hook = one(
        db,
        "SELECT connection_id, place FROM integration_hooks WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![&place.sub_account_id, &place.account_id, input["hook"].as_str()],
    )
    .await?
    .ok_or_else(not_found)?;
    let (id, project) = (hook.string("connection_id"), hook.string("place"));
    let Some(row) = load(db, &hub, &place, &id, false).await?.filter(|row| row.string("status") == "connected") else { return nothing(&ctx) };
    let Some(named) = allowed(&row).into_iter().find(|one| one.id.as_deref() == Some(project.as_str())).filter(|_| !tasks.is_empty()) else { return nothing(&ctx) };
    let at = project.clone();
    let done: Vec<Completed> = read(&hub, &ctx, &row, "hear about its tasks", move |hub, tokens| {
        let (project, tasks) = (at.clone(), tasks.clone());
        async move {
            let asked = stream::iter(tasks).map(|task| completed(&hub, &tokens.access, &project, task)).buffered(AT_ONCE);
            let found = asked.try_collect::<Vec<_>>().await.map(|found| found.into_iter().flatten().collect());
            unless_refused(&hub, &tokens, found).await
        }
    })
    .await?;
    let mut count = 0;
    for task in done {
        let key = format!("heard {project} {} {}", task.task, task.at);
        let first = one(
            db,
            "INSERT INTO integration_notes (sub_account_id, account_id, key, note, noted_at) VALUES ($1, $2, $3, '{}', $4::timestamptz) ON CONFLICT DO NOTHING RETURNING key",
            params![&place.sub_account_id, &place.account_id, key, iso_ms(hub.now())],
        )
        .await?;
        if first.is_none() {
            continue;
        }
        count += 1;
        ctx.activity.event(BusinessEventInput::new(
            COMPLETED,
            json_object(&json!({"connectionId": id, "project": named.name, "title": task.title, "link": task.link, "completedAt": task.at})),
        ));
    }
    if count == 0 { nothing(&ctx) } else { Ok(json!({"completed": count})) }
}

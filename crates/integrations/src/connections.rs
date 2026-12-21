// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ToolError};
use madops_base::ids::new_id;
use madops_base::indexmap::IndexMap;
use madops_base::json::JsonObject;
use madops_base::kit::{
    ConnectionGate, NewProviderConnection, add_provider_connection, find_provider_connection, revoke_provider_connection, secrets,
};
use madops_base::params;
use madops_base::record::{Place, acting_user, db_of, forbidden, invalid, json_object, kept, not_found, one, place_of};
use madops_base::seams::networks::SignInPlace;
use madops_base::secrets::PutSecret;
use madops_base::url::Url;
use serde_json::{Value, json};

use crate::slack::{Slack, not_configured};
use crate::{KIND, PROVIDER, TOKEN_PURPOSE};

pub const USAGE_FIND: &str = "workflows.usage.find";
pub const COLUMNS: &str = "id, sub_account_id, workspace, workspace_name, channels, channel_ids, status, token_secret_id, connected_by, connected_at, version::text AS version";

pub async fn load(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let lock = if lock { "FOR UPDATE" } else { "" };
    one(
        db,
        &format!(
            "SELECT {COLUMNS} FROM slack_connections
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {lock}"
        ),
        params![&place.sub_account_id, &place.account_id, id],
    )
    .await
}

fn out(row: &Row) -> Value {
    json!({
        "id": row.value("id"),
        "subAccountId": row.value("sub_account_id"),
        "workspace": row.value("workspace"),
        "workspaceName": row.value("workspace_name"),
        "channels": row.value("channels"),
        "status": row.value("status"),
        "connectedBy": row.value("connected_by"),
        "connectedAt": row.value("connected_at"),
    })
}

fn snapshot(row: &Row) -> JsonObject {
    json_object(&json!({"workspace": row.value("workspace"), "channels": row.value("channels"), "status": row.value("status")}))
}

async fn used_by(ctx: &Ctx, id: &str) -> Result<Value, Error> {
    let found = ctx.tools().call(USAGE_FIND, json!({"kind": "connection", "ref": id})).await?;
    let mut workflows = IndexMap::new();
    if let Some(uses) = found.data().and_then(|data| data["uses"].as_array()) {
        for usage in uses {
            workflows.insert(&usage["workflowId"], &usage["workflowName"]);
        }
    }
    Ok(Value::Array(workflows.into_iter().map(|(id, name)| json!({"id": id, "name": name})).collect()))
}

pub async fn match_events(db: &Db, place: &Place, slack: &Slack, workspace: &str) -> Result<(), Error> {
    let Some(secret) = slack.signing_secret().await? else { return Ok(()) };
    let live = find_provider_connection(db, PROVIDER, workspace).await?;
    let here = live.as_ref().is_some_and(|connection| {
        connection.sub_account_id.as_ref() == Some(&place.sub_account_id) && connection.account_id == place.account_id
    });
    let connected = one(db,
        "SELECT count(*)::text AS n FROM slack_connections WHERE sub_account_id = $1 AND account_id = $2 AND workspace = $3 AND status = 'connected'",
        params![&place.sub_account_id, &place.account_id, workspace]).await?;
    let gate = ConnectionGate { add: "public.integrations_connection_add".into(), change: "public.integrations_connection_change".into() };
    if connected.and_then(|row| row.i64("n")).unwrap_or(0) > 0 {
        if live.is_none() {
            let connection =
                NewProviderConnection { id: None, provider: PROVIDER.into(), reference: workspace.into(), secrets: vec![secret] };
            add_provider_connection(db, &connection, Some(&gate)).await?;
        } else if !here {
            return Err(invalid(
                "code",
                format!("The Slack workspace {workspace} is connected in another Sub-account; disconnect it there first."),
            )
            .into());
        }
    } else if let Some(connection) = live.filter(|_| here) {
        revoke_provider_connection(db, &connection.id, Some(&gate)).await?;
    }
    Ok(())
}

fn revoke_unused(ctx: &Ctx, place: Place, slack: Arc<Slack>) {
    let services = ctx.services.clone();
    ctx.keep(Box::new(move |db| {
        Box::pin(async move {
            let unused = db.query(
                "SELECT s.id FROM secrets.secrets s
                 WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.purpose = $3
                   AND NOT EXISTS (SELECT 1 FROM slack_connections c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.token_secret_id = s.id)
                 FOR UPDATE SKIP LOCKED",
                params![&place.sub_account_id, &place.account_id, TOKEN_PURPOSE],
            ).await?;
            if unused.is_empty() {
                return Ok(());
            }
            let active = db.query(
                "SELECT token_secret_id FROM slack_connections WHERE sub_account_id = $1 AND account_id = $2 AND token_secret_id IS NOT NULL ORDER BY id FOR UPDATE",
                params![&place.sub_account_id, &place.account_id],
            ).await?;
            let mut live = std::collections::HashSet::new();
            for row in active {
                if let Some(token) = secrets::get(&db, &row.string("token_secret_id"), TOKEN_PURPOSE).await? {
                    live.insert(token);
                }
            }
            for row in unused {
                let id = row.string("id");
                if let Some(token) = secrets::get(&db, &id, TOKEN_PURPOSE).await?
                    && !live.contains(&token)
                    && let Err(error) = slack.revoke(&token).await
                {
                    services.report(&Error::from(error).to_string());
                    continue;
                }
                secrets::delete(&db, &id).await?;
            }
            Ok(())
        })
    }));
}

fn user(ctx: &Ctx) -> Result<String, ToolError> {
    acting_user(&ctx.tenant).ok_or_else(|| forbidden("Only a User, or an agent acting for one, connects Slack.", None))
}

fn sign_in_place(place: &Place, user: &str) -> SignInPlace {
    SignInPlace { sub_account_id: place.sub_account_id.clone(), user_id: Some(user.into()), started_by: None }
}

pub async fn approval(slack: Arc<Slack>, _input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user = user(&ctx)?;
    let app = slack.app.as_ref().ok_or_else(not_configured)?;
    let sign_in = slack.sign_in()?;
    let row = one(db_of(&ctx)?, "SELECT current_setting('mados.request_host', true) AS host", &[]).await?;
    let origin = row.and_then(|row| row.str("host")).filter(|host| !host.is_empty()).map(|host| format!("https://{host}"));
    let place = sign_in_place(&place_of(&ctx.tenant)?, &user);
    let state = sign_in.state(&place, PROVIDER, origin.as_deref(), None);
    let redirect = sign_in.redirect_uri(PROVIDER);
    let callback = Url::parse(&redirect).map_err(|error| Error::other(error.to_string()))?;
    Ok(json!({"url": app.approval_url(&state, &redirect), "state": state, "callbackOrigin": callback.origin().ascii_serialization()}))
}

pub async fn connect(slack: Arc<Slack>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let user = user(&ctx)?;
    let Some(code) = input["code"].as_str().filter(|_| input.get("error").is_none()) else {
        let said = input["error"].as_str().filter(|s| !s.is_empty()).map(|error| format!(": Slack said \"{error}\"")).unwrap_or_default();
        return Err(invalid("code", format!("Slack was not connected{said}. Try again from Slack's approval screen.")).into());
    };
    if slack.app.is_some() {
        let sign_in = slack.sign_in()?;
        if !input["state"].as_str().is_some_and(|state| sign_in.check(state, &sign_in_place(&place, &user), PROVIDER, None)) {
            return Err(invalid(
                "state",
                "Slack was not connected: this approval was not started here, or it expired. Try again from Slack's approval screen.",
            )
            .into());
        }
    }
    let Some(grant) = slack.exchange(code).await? else {
        return Err(
            invalid("code", "Slack was not connected: it refused the approval code. Try again from Slack's approval screen.").into()
        );
    };
    let named = grant.name.as_ref().unwrap_or(&grant.workspace);
    let mut channels = Vec::new();
    let mut ids = JsonObject::new();
    for (index, channel) in input["channels"].as_array().into_iter().flatten().enumerate() {
        let name = channel.as_str().unwrap_or_default();
        if !grant.channels.iter().any(|c| c == name) {
            return Err(
                invalid(format!("channels.{index}"), format!("{name} is not a public channel of the Slack workspace {named}.")).into()
            );
        }
        if !channels.contains(&name) {
            channels.push(name);
            if let Some(id) = grant.ids.get(name) {
                ids.insert(name.into(), id.clone());
            }
        }
    }
    let token = secrets::put(db, PutSecret { purpose: TOKEN_PURPOSE.into(), value: grant.token.clone(), sub_account_id: None }).await?;
    let earlier = one(db, &format!("SELECT {COLUMNS} FROM slack_connections
         WHERE sub_account_id = $1 AND account_id = $2 AND workspace = $3 ORDER BY status = 'connected' DESC, connected_at DESC, id DESC LIMIT 1 FOR UPDATE"),
         params![&place.sub_account_id, &place.account_id, &grant.workspace]).await?;
    let id = earlier.as_ref().map(|row| row.string("id")).unwrap_or_else(new_id);
    let names = Param::json(&json!(channels));
    let channel_ids = Param::json(&json!(ids));
    if earlier.is_some() {
        db.execute(
            "UPDATE slack_connections SET channels = $4, status = 'connected', token_secret_id = $5, connected_by = $6, connected_at = now(), version = version + 1,
             workspace_name = $7, channel_ids = $8
             WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![&place.sub_account_id, &place.account_id, &id, names, &token, &user, grant.name.as_ref(), channel_ids],
        ).await?;
    } else {
        db.execute(
            "INSERT INTO slack_connections (sub_account_id, account_id, id, workspace, channels, status, token_secret_id, connected_by, workspace_name, channel_ids)
             VALUES ($1, $2, $3, $4, $5, 'connected', $6, $7, $8, $9)",
            params![&place.sub_account_id, &place.account_id, &id, &grant.workspace, names, &token, &user, grant.name.as_ref(), channel_ids],
        ).await?;
    }
    revoke_unused(&ctx, place.clone(), slack.clone());
    match_events(db, &place, &slack, &grant.workspace).await?;
    if !ids.is_empty() {
        slack.join(&grant.token, &ids).await?;
    }
    let row = load(db, &place, &id, false).await?.ok_or_else(|| Error::other("the connection vanished"))?;
    ctx.activity.change(ChangeLine::new(
        KIND,
        id,
        earlier.as_ref().map(snapshot),
        Some(snapshot(&row)),
        earlier.as_ref().and_then(|r| r.i64("version")),
        if earlier.is_some() { row.i64("version").unwrap_or(0) } else { 1 },
    ));
    Ok(out(&row))
}

pub async fn disconnect(slack: Arc<Slack>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let row = load(db, &place, input["id"].as_str().unwrap_or_default(), true).await?.ok_or_else(not_found)?;
    let id = row.string("id");
    let secret = row.str("token_secret_id");
    let mut output = out(&row);
    revoke_unused(&ctx, place.clone(), slack.clone());
    if row.string("status") == "disconnected" && secret.is_none() {
        output["affectedWorkflows"] = json!([]);
        return Ok(kept(&ctx, output));
    }
    if let Some(secret) = &secret
        && let Some(token) = secrets::get(db, secret, TOKEN_PURPOSE).await?
        && !token.is_empty()
        && slack.revoke(&token).await.is_err()
    {
        return Err(
            invalid("id", "Slack did not confirm it took the token back, so Slack is still connected. Try disconnecting again.").into()
        );
    }
    let after = one(db,
        "UPDATE slack_connections SET status = 'disconnected', token_secret_id = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        params![&place.sub_account_id, &place.account_id, &id]).await?;
    if let Some(secret) = secret {
        secrets::delete(db, &secret).await?;
    }
    let workspace = row.string("workspace");
    match_events(db, &place, &slack, &workspace).await?;
    let mut next = snapshot(&row);
    next.insert("status".into(), "disconnected".into());
    ctx.activity.change(ChangeLine::new(
        KIND,
        &id,
        Some(snapshot(&row)),
        Some(next),
        row.i64("version"),
        after.and_then(|row| row.i64("version")).unwrap_or(0),
    ));
    ctx.activity.event(BusinessEventInput::new(
        "integrations.slack.disconnected",
        json_object(&json!({"connectionId": id, "workspace": workspace})),
    ));
    output["status"] = "disconnected".into();
    output["affectedWorkflows"] = used_by(&ctx, &id).await?;
    Ok(output)
}

pub async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let rows = db_of(&ctx)?
        .query(
            &format!("SELECT {COLUMNS} FROM slack_connections WHERE sub_account_id = $1 AND account_id = $2 ORDER BY connected_at, id"),
            params![&place.sub_account_id, &place.account_id],
        )
        .await?;
    Ok(json!({"connections": rows.iter().map(out).collect::<Vec<_>>() }))
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, NeededRight, OutsideOptions};
use madops_base::db::{Db, Row};
use madops_base::error::{Error, ToolError, WaitsFor};
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::kit::secrets;
use madops_base::outbox::{ActionInput, AppendOptions, append_action};
use madops_base::params;
use madops_base::record::{ID, db_of, invalid, json_object, not_found, place_of};
use madops_base::runtime::operations::{
    ClaimResult, OperationClaim, OperationKey, OperationState, OperationStore, PostgresOperationStore, operation_key,
};
use madops_base::tenant::TenantContext;
use madops_base::tool::ActionClass;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::connections::{load, match_events};
use crate::slack::{Posted, Slack};
use crate::{KIND, TOKEN_PURPOSE};

fn not_connected(id: &str, status: &str) -> ToolError {
    let why = if status == "revoked" { "Slack took back our access to this workspace" } else { "Slack is disconnected here" };
    let mut error = ToolError::invalid(format!("{why}; an Admin must connect it again. Reconnect Slack to post."))
        .with_field("connectionId", format!("{why}."));
    error.waits_for = Some(WaitsFor { kind: KIND.into(), id: id.into() });
    error
}

fn channel_problem(row: &Row, channel: &str) -> Option<String> {
    let allowed = row.value("channels");
    let names: Vec<_> = allowed.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    (!names.contains(&channel)).then(|| format!("This connection allows only {}.", names.join(", ")))
}

pub async fn check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let fixed = |value: &str| !value.contains("{{");
    if let (Some(id), Some(channel)) = (input["connectionId"].as_str(), input["channel"].as_str())
        && fixed(id)
        && fixed(channel)
        && ID.parse(&input["connectionId"]).is_ok()
        && let Some(row) = load(db_of(&ctx)?, &place_of(&ctx.tenant)?, id, false).await?
        && let Some(message) = channel_problem(&row, channel)
    {
        return Ok(json!({"problems": [{"path": "channel", "message": message}]}));
    }
    Ok(json!({"problems": []}))
}

const POST: &str = "slack.messages.post";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Post {
    id: String,
    connection_id: String,
    channel: String,
    link: String,
    posted_at: String,
}

impl Post {
    fn output(&self) -> Value {
        json!({"channel": self.channel, "link": self.link, "postedAt": self.posted_at})
    }

    fn activity(&self) -> (ChangeLine, BusinessEventInput) {
        let data = json_object(&json!({"connectionId": self.connection_id, "channel": self.channel, "link": self.link}));
        (
            ChangeLine::new("slack-post", &self.id, None, Some(data.clone()), None, 1),
            BusinessEventInput::new("integrations.slack.posted", data),
        )
    }

    async fn insert(&self, db: &Db, tenant: &TenantContext) -> Result<bool, Error> {
        let inserted = db.execute(
            "INSERT INTO slack_posts (sub_account_id, account_id, id, connection_id, channel, link, posted_by_kind, posted_by_id, posted_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) ON CONFLICT (sub_account_id, account_id, id) DO NOTHING",
            params![tenant.sub_account_id.as_ref(), &tenant.account_id, &self.id, &self.connection_id, &self.channel, &self.link,
                    tenant.principal.kind.as_str(), &tenant.principal.id, &self.posted_at],
        ).await?;
        Ok(inserted > 0)
    }

    async fn record(&self, db: &Db, tenant: &TenantContext) -> Result<Option<String>, Error> {
        if !self.insert(db, tenant).await? {
            return Ok(None);
        }
        let (line, event) = self.activity();
        let action = ActionInput {
            action: POST.into(),
            action_class: Some(ActionClass::Irreversible),
            lines: vec![line],
            events: vec![event],
            needs: vec![NeededRight {
                module: "integrations".into(),
                action: "send".into(),
                sub_account_id: tenant.sub_account_id.clone(),
            }],
            ..Default::default()
        };
        let entry = append_action(db, tenant, &action, &AppendOptions { tenant_entered: true, continues: None }).await?;
        Ok(Some(entry.entry_id))
    }

    async fn recover(self, db: Db, tenant: TenantContext, key: OperationKey, claim: OperationClaim) -> Result<(), Error> {
        if let ClaimResult::Existing(row) = PostgresOperationStore.claim(&key, &claim, Some(&db)).await? {
            if row.result.as_ref() == Some(&self.output()) {
                return Ok(());
            }
            if row.state != OperationState::Running
                || row.tool != POST
                || row.input_hash != claim.input_hash
                || row.created_at != claim.created_at
            {
                self.record(&db, &tenant).await?;
                return Ok(());
            }
        }
        db.batch("SAVEPOINT slack_receipt").await?;
        let (result, entry) = match self.record(&db, &tenant).await {
            Ok(entry) => (self.output(), entry),
            Err(_) => {
                db.batch("ROLLBACK TO SAVEPOINT slack_receipt").await?;
                (serde_json::to_value(&self)?, None)
            }
        };
        PostgresOperationStore.complete(&key, &result, Some(&db), entry.as_deref(), None).await
    }
}

fn post_key(ctx: &Ctx) -> Result<OperationKey, Error> {
    let id = ctx.operation_id.as_deref().ok_or_else(|| Error::other("A Slack post needs an operation."))?;
    Ok(operation_key(&ctx.tenant, id))
}

pub async fn replay(saved: Value, ctx: Ctx) -> Result<Value, Error> {
    if saved.get("id").is_none() {
        return Ok(saved);
    }
    let post: Post = serde_json::from_value(saved)?;
    let db = db_of(&ctx)?;
    let result = post.output();
    if let Some(entry) = post.record(db, &ctx.tenant).await? {
        PostgresOperationStore.complete(&post_key(&ctx)?, &result, Some(db), Some(&entry), None).await?;
    }
    Ok(result)
}

pub async fn post(slack: Arc<Slack>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let row = load(db, &place, input["connectionId"].as_str().unwrap_or_default(), false).await?.ok_or_else(not_found)?;
    let id = row.string("id");
    let status = row.string("status");
    let Some(secret) = row.str("token_secret_id").filter(|_| status == "connected") else {
        return Err(not_connected(&id, &status).into());
    };
    let Some(token) = secrets::get(db, &secret, TOKEN_PURPOSE).await? else {
        return Err(not_connected(&id, &status).into());
    };
    let channel = input["channel"].as_str().unwrap_or_default();
    if let Some(problem) = channel_problem(&row, channel) {
        return Err(invalid("channel", problem).into());
    }
    let ids = row.value("channel_ids");
    let to = ids[channel].as_str().unwrap_or(channel).to_owned();
    let key = post_key(&ctx)?;
    let operation =
        PostgresOperationStore.find(&key, ctx.now(), Some(db)).await?.ok_or_else(|| Error::other("The Slack post lost its operation."))?;
    let claim = OperationClaim {
        tool: operation.tool,
        input_hash: operation.input_hash,
        created_at: operation.created_at,
        expires_at: operation.expires_at,
        holder: None,
    };
    let send = slack.clone();
    let outside = ctx.clone();
    let connection_id = id.clone();
    let channel = channel.to_owned();
    let sent = ctx
        .services
        .outside(
            Box::new(move |_| {
                Box::pin(async move {
                    let sent = send.post(&token, &to, input["text"].as_str().unwrap_or_default()).await.map_err(|error| match Error::from(error) {
                        Error::Tool(refusal) => Error::Tool(refusal.not_delivered()),
                        other => other,
                    })?;
                    let Posted::Link(link) = sent else {
                        return Ok(Value::Null);
                    };
                    let post = Post { id: new_id(), connection_id, channel, link, posted_at: iso_ms(outside.now()) };
                    let result = serde_json::to_value(&post)?;
                    let tenant = outside.tenant.clone();
                    outside.keep(Box::new(move |db| Box::pin(post.recover(db, tenant, key, claim))));
                    Ok(result)
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Err("Slack may already have posted this message".into()) }),
        )
        .await?;
    let Some(post) = serde_json::from_value::<Option<Post>>(sent)? else {
        let error = not_connected(&id, "revoked").not_delivered();
        let workspace = row.string("workspace");
        ctx.keep(Box::new(move |db| {
            Box::pin(async move {
                let revoked = db
                    .execute(
                        "UPDATE slack_connections SET status = 'revoked', token_secret_id = NULL, version = version + 1
                 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'connected' AND token_secret_id = $4",
                        params![&place.sub_account_id, &place.account_id, &id, &secret],
                    )
                    .await?;
                if revoked > 0 {
                    secrets::delete(&db, &secret).await?;
                    match_events(&db, &place, &slack, &workspace).await?;
                }
                Ok(())
            })
        }));
        return Err(error.into());
    };
    post.insert(db, &ctx.tenant).await?;
    let (line, event) = post.activity();
    ctx.activity.change(line);
    ctx.activity.event(event);
    Ok(post.output())
}

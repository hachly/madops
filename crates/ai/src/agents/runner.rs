// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::Platform;
use madops_base::context::CallResult;
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode};
use madops_base::runtime::CallOptions;
use madops_base::shared::js::number;
use madops_base::tool::Surface;
use serde_json::json;
use tokio::sync::Mutex;

use crate::agents::runtime::{TURN_TOOL, agent_tenant};

const RETRIES: i64 = 5;

static RUNNING: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

struct Claimed {
    sub_account_id: String,
    account_id: String,
    id: String,
    conversation_id: Option<String>,
    contact_id: Option<String>,
    agent_id: Option<String>,
}

async fn claim(platform: &Platform) -> Result<Option<Claimed>, Error> {
    platform
        .database
        .system(|db| async move {
            let found = db
                .query(
                    "WITH next AS (
         SELECT sub_account_id, account_id, id FROM ai_agent_work
          WHERE done_at IS NULL AND attempts < $1 AND (taken_at IS NULL OR taken_at < now() - interval '2 minutes')
          ORDER BY created_at, id LIMIT 1 FOR UPDATE SKIP LOCKED)
       UPDATE ai_agent_work w SET taken_at = now(), attempts = w.attempts + 1 FROM next
        WHERE w.sub_account_id = next.sub_account_id AND w.account_id = next.account_id AND w.id = next.id
       RETURNING w.sub_account_id, w.account_id, w.id, w.conversation_id, w.contact_id, w.agent_id",
                    &[Param::from(RETRIES.to_string().as_str())],
                )
                .await?;
            Ok(found.first().map(|r| Claimed {
                sub_account_id: r.string("sub_account_id"),
                account_id: r.string("account_id"),
                id: r.string("id"),
                conversation_id: r.str("conversation_id"),
                contact_id: r.str("contact_id"),
                agent_id: r.str("agent_id"),
            }))
        })
        .await
}

async fn finish(platform: &Platform, work: &Claimed, error: Option<&str>) -> Result<(), Error> {
    let (sub, account, id, error) = (work.sub_account_id.clone(), work.account_id.clone(), work.id.clone(), error.map(str::to_owned));
    platform
        .database
        .system(|db| async move {
            db.query(
                "UPDATE ai_agent_work SET done_at = now(), error = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &[Param::from(sub.as_str()), Param::from(account.as_str()), Param::from(id.as_str()), Param::from(error.as_deref())],
            )
            .await?;
            Ok(())
        })
        .await
}

async fn run_one(platform: &Platform, work: &Claimed) -> Result<(), Error> {
    let Some(contact_id) = work.contact_id.clone() else { return finish(platform, work, Some("Nothing to answer.")).await };
    if work.conversation_id.is_none() && work.agent_id.is_none() {
        return finish(platform, work, Some("Nothing to answer.")).await;
    }
    let (sub, account, conversation, agent) = (work.sub_account_id.clone(), work.account_id.clone(), work.conversation_id.clone(), work.agent_id.clone());
    let found = platform
        .database
        .system(|db| async move {
            let rows = match &conversation {
                None => {
                    db.query(
                        "SELECT a.id AS agent_id, a.permission_version::text FROM ai_agents a WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.id = $3 AND a.deleted_at IS NULL",
                        &[Param::from(sub.as_str()), Param::from(account.as_str()), Param::from(agent.as_deref())],
                    )
                    .await?
                }
                Some(conversation_id) => {
                    db.query(
                        "SELECT t.agent_id, a.permission_version::text FROM ai_agent_threads t
               JOIN ai_agents a ON a.sub_account_id = t.sub_account_id AND a.account_id = t.account_id AND a.id = t.agent_id
              WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.conversation_id = $3 AND a.deleted_at IS NULL",
                        &[Param::from(sub.as_str()), Param::from(account.as_str()), Param::from(conversation_id.as_str())],
                    )
                    .await?
                }
            };
            Ok(rows.first().map(|r| (r.string("agent_id"), number(&r.string("permission_version")) as i64)))
        })
        .await?;
    let Some((agent_id, permission_version)) = found else { return finish(platform, work, Some("No agent answers this conversation.")).await };
    let mut options = CallOptions::new(agent_tenant(&work.account_id, &work.sub_account_id, &agent_id, permission_version, &contact_id), Surface::Workflow);
    options.operation_id = Some(json!(format!("agent-turn.{}", work.id)));
    match platform.runtime().run(TURN_TOOL, json!({ "workId": work.id }), options).await {
        CallResult::Ok { .. } => finish(platform, work, None).await,
        CallResult::Err(error) if error.code == ErrorCode::Internal || error.code == ErrorCode::OperationInProgress => {
            crate::report_failure("ai.agents", "ai.agents (runner)", &format!("a Live AI agent turn failed: {}", error.message));
            Ok(())
        }
        CallResult::Err(error) => finish(platform, work, Some(&error.message)).await,
    }
}

pub async fn drain(platform: &Platform) -> Result<(), Error> {
    let _running = RUNNING.lock().await;
    loop {
        let Some(work) = claim(platform).await? else { return Ok(()) };
        if let Err(error) = run_one(platform, &work).await {
            crate::report_failure("ai.agents", "ai.agents (runner)", &error.to_string());
        }
    }
}

pub async fn poll(platform: &Platform) -> Result<(), Error> {
    drain(platform).await
}

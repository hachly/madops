// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, PoisonError};
use std::time::{Duration, Instant};

use madops_base::Platform;
use madops_base::context::CallResult;
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode};
use madops_base::kit::lanes::{Lane, Lanes};
use madops_base::roles::STALE_PERMISSIONS;
use madops_base::runtime::CallOptions;
use madops_base::shared::js::number;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;
use serde_json::json;
use tokio::sync::Mutex;

use crate::agents::answers::MODEL_AWAY;
use crate::agents::runtime::{LOST_TOOL, TURN_TOOL, agent_tenant};

const RETRIES: i64 = 5;
const TRIES: i64 = 3;

const EACH: usize = 16;
const ALL: usize = 64;
const STARTED: usize = 4;
const RENEW: Duration = Duration::from_secs(10);
const LAST_WORDS: Duration = Duration::from_secs(5);

static STARTING: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
static TURNS: LazyLock<Lanes> = LazyLock::new(|| Lanes::new(EACH, ALL));
static AT: LazyLock<std::sync::Mutex<At>> = LazyLock::new(Default::default);
static STOPPING: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct At {
    rows: HashMap<String, (String, String)>,
    said: Option<Instant>,
}

fn at() -> std::sync::MutexGuard<'static, At> {
    AT.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Claimed {
    sub_account_id: String,
    account_id: String,
    id: String,
    conversation_id: Option<String>,
    contact_id: Option<String>,
    agent_id: Option<String>,
    kind: String,
    attempts: i64,
}

async fn claim(platform: &Platform, room: usize) -> Result<Vec<Claimed>, Error> {
    let (subs, running): (Vec<_>, Vec<_>) = TURNS.busy().into_iter().map(|(sub, n)| (sub, n.to_string())).unzip();
    platform
        .database
        .system(|db| async move {
            let found = db
                .query(
                    "WITH open AS (
         SELECT sub_account_id, account_id, id, created_at, attempts, coalesce(conversation_id, contact_id, id) AS talk,
                coalesce(taken_at > now() - interval '40 seconds', false) AS held, error IS NOT NULL AS tried
           FROM ai_agent_work WHERE done_at IS NULL AND (attempts <= $1 OR taken_at > now() - interval '40 seconds')),
       heads AS (
         SELECT DISTINCT ON (sub_account_id, talk) *, bool_or(held AND NOT tried) OVER (PARTITION BY sub_account_id, talk) AS answering
           FROM open ORDER BY sub_account_id, talk, held, created_at, id),
       queue AS (
         SELECT h.*, coalesce(b.n, 0) + row_number() OVER (PARTITION BY h.sub_account_id ORDER BY h.created_at, h.id) AS nth
           FROM heads h LEFT JOIN unnest($2::uuid[], $3::int[]) AS b(sub, n) ON b.sub = h.sub_account_id
          WHERE NOT h.held AND NOT h.answering),
       next AS (
         SELECT w.sub_account_id, w.account_id, w.id
           FROM queue q JOIN ai_agent_work w ON w.sub_account_id = q.sub_account_id AND w.account_id = q.account_id AND w.id = q.id
          WHERE q.nth <= $4 AND w.done_at IS NULL AND (w.taken_at IS NULL OR w.taken_at <= now() - interval '40 seconds')
          ORDER BY q.nth, q.created_at, q.id LIMIT $5 FOR UPDATE OF w SKIP LOCKED)
       UPDATE ai_agent_work w SET taken_at = now(), attempts = w.attempts + 1, error = NULL FROM next
        WHERE w.sub_account_id = next.sub_account_id AND w.account_id = next.account_id AND w.id = next.id
       RETURNING w.sub_account_id, w.account_id, w.id, w.conversation_id, w.contact_id, w.agent_id, w.kind, w.attempts::text",
                    madops_base::params![RETRIES, subs, running, EACH as i64, room as i64],
                )
                .await?;
            Ok(found
                .iter()
                .map(|r| Claimed {
                    sub_account_id: r.string("sub_account_id"),
                    account_id: r.string("account_id"),
                    id: r.string("id"),
                    conversation_id: r.str("conversation_id"),
                    contact_id: r.str("contact_id"),
                    agent_id: r.str("agent_id"),
                    kind: r.string("kind"),
                    attempts: number(&r.string("attempts")) as i64,
                })
                .collect())
        })
        .await
}

async fn finish(platform: &Platform, work: &Claimed, error: Option<&str>) -> Result<(), Error> {
    let (sub, account, id, error) = (work.sub_account_id.clone(), work.account_id.clone(), work.id.clone(), error.map(str::to_owned));
    platform
        .database
        .system(|db| async move {
            db.query(
                "UPDATE ai_agent_work SET done_at = now(), error = $4, data = data - 'said' WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &[Param::from(sub.as_str()), Param::from(account.as_str()), Param::from(id.as_str()), Param::from(error.as_deref())],
            )
            .await?;
            Ok(())
        })
        .await
}

async fn still_running(platform: &Platform, work: &Claimed) -> Result<(), Error> {
    let (sub, account, id) = (work.sub_account_id.clone(), work.account_id.clone(), work.id.clone());
    platform
        .database
        .system(|db| async move {
            db.query("UPDATE ai_agent_work SET attempts = attempts - 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND done_at IS NULL", &[Param::from(sub.as_str()), Param::from(account.as_str()), Param::from(id.as_str())]).await?;
            Ok(())
        })
        .await
}

async fn follow(platform: &Platform, work: &Claimed) -> Result<Option<String>, Error> {
    let (sub, account, id) = (work.sub_account_id.clone(), work.account_id.clone(), work.id.clone());
    platform
        .database
        .system(|db| async move {
            let moved = db
                .query(
                    "UPDATE ai_agent_work w SET contact_id = c.contact_id FROM conversations c
              WHERE w.sub_account_id = $1 AND w.account_id = $2 AND w.id = $3 AND w.kind IN ('reply', 'follow-up') AND w.done_at IS NULL
                AND c.sub_account_id = w.sub_account_id AND c.account_id = w.account_id AND c.id = w.conversation_id AND c.contact_id <> w.contact_id
              RETURNING w.contact_id",
                    &[Param::from(sub.as_str()), Param::from(account.as_str()), Param::from(id.as_str())],
                )
                .await?;
            Ok(moved.first().map(|r| r.string("contact_id")))
        })
        .await
}

async fn agent_of(platform: &Platform, work: &Claimed) -> Result<Option<(String, i64)>, Error> {
    let (sub, account, conversation, agent) = (work.sub_account_id.clone(), work.account_id.clone(), work.conversation_id.clone(), work.agent_id.clone());
    platform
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
        .await
}

async fn run_one(platform: &Platform, work: &Claimed) -> Result<(), Error> {
    let after_call = work.kind == "rest" && work.conversation_id.is_none();
    let Some(contact_id) = follow(platform, work).await?.or_else(|| work.contact_id.clone()).or(after_call.then(String::new)) else { return finish(platform, work, Some("Nothing to answer.")).await };
    if work.attempts > RETRIES && !after_call {
        return if work.kind == "reply" { lost(platform, work, MODEL_AWAY).await } else { finish(platform, work, Some(MODEL_AWAY)).await };
    }
    if work.conversation_id.is_none() && work.agent_id.is_none() {
        return finish(platform, work, Some("Nothing to answer.")).await;
    }
    let found = agent_of(platform, work).await?;
    let Some((agent_id, mut permission_version)) = found else {
        if work.kind == "reply" {
            return lost(platform, work, "The AI agent was deleted before it answered.").await;
        }
        return finish(platform, work, Some("No agent answers this conversation.")).await;
    };
    let turn = |permission_version: i64, failed: Option<(String, bool)>| {
        let mut options = CallOptions::new(agent_tenant(&work.account_id, &work.sub_account_id, &agent_id, permission_version, &contact_id), Surface::Workflow);
        let operation = if failed.is_some() { format!("agent-turn.{}.over", work.id) } else { format!("agent-turn.{}", work.id) };
        options.operation_id = Some(json!(operation));
        let mut input = json!({ "workId": work.id });
        if let Some((reason, again)) = failed {
            input["failed"] = json!(reason);
            input["again"] = json!(again);
        }
        async move { platform.runtime().run(TURN_TOOL, input, options).await }
    };
    if work.attempts > RETRIES {
        give_up(turn(permission_version, Some((MODEL_AWAY.to_owned(), false))).await);
        return finish(platform, work, Some(MODEL_AWAY)).await;
    }
    let mut away = false;
    let mut answered = turn(permission_version, None).await;
    if matches!(&answered, CallResult::Err(error) if error.message == STALE_PERMISSIONS) {
        if let Some((_, now)) = agent_of(platform, work).await? {
            permission_version = now;
            answered = turn(permission_version, None).await;
        }
    }
    let reason = match answered {
        CallResult::Ok { data, .. } => match data["failed"].as_str() {
            None => return finish(platform, work, None).await,
            Some(why) => why.to_owned(),
        },
        CallResult::Err(error) if error.code == ErrorCode::OperationInProgress => return still_running(platform, work).await,
        CallResult::Err(error) if error.code == ErrorCode::Internal => {
            crate::report_failure("ai.agents", "ai.agents (runner)", &format!("a Live AI agent turn failed: {}", error.message));
            if work.attempts < TRIES || work.kind != "reply" {
                return Ok(());
            }
            away = true;
            MODEL_AWAY.to_owned()
        }
        CallResult::Err(error) if error.code == ErrorCode::NotFound && work.attempts < 2 && follow(platform, work).await?.is_some() => return Ok(()),
        CallResult::Err(error) if error.message.trim().is_empty() || error.message == crate::gateway::NO_ANSWER => MODEL_AWAY.to_owned(),
        CallResult::Err(error) => error.message,
    };
    if work.kind != "reply" {
        if after_call {
            give_up(turn(permission_version, Some((reason.clone(), false))).await);
        }
        return finish(platform, work, Some(&reason)).await;
    }
    match turn(permission_version, Some((reason.clone(), away))).await {
        CallResult::Err(over) if over.code == ErrorCode::Internal || over.code == ErrorCode::OperationInProgress => {
            crate::report_failure("ai.agents", "ai.agents (runner)", &format!("nobody could be asked to answer for a Live AI agent: {}", over.message));
            if work.attempts < RETRIES { Ok(()) } else { lost(platform, work, &reason).await }
        }
        CallResult::Err(_) => lost(platform, work, &reason).await,
        CallResult::Ok { .. } => finish(platform, work, Some(&reason)).await,
    }
}

fn give_up(answered: CallResult) {
    if let CallResult::Err(error) = answered {
        crate::report_failure("ai.agents", "ai.agents (runner)", &format!("what an agent does after a call could not go on without its model: {}", error.message));
    }
}

async fn lost(platform: &Platform, work: &Claimed, why: &str) -> Result<(), Error> {
    let tenant = TenantContext::new(&work.account_id, Some(work.sub_account_id.clone()), Principal::new(PrincipalKind::System, "ai.agents"), 1);
    let mut options = CallOptions::new(tenant, Surface::Workflow);
    options.operation_id = Some(json!(format!("agent-turn.{}.lost", work.id)));
    if let CallResult::Err(error) = platform.runtime().run(LOST_TOOL, json!({ "workId": work.id, "why": why }), options).await {
        crate::report_failure("ai.agents", "ai.agents (runner)", &format!("nobody could be told of a message its Live AI agent lost: {}", error.message));
        if work.attempts < RETRIES {
            return Ok(());
        }
    }
    finish(platform, work, Some(why)).await
}

async fn left(platform: &Platform, work: &Claimed) -> Result<(), Error> {
    let (sub, account, id, attempts) = (work.sub_account_id.clone(), work.account_id.clone(), work.id.clone(), work.attempts);
    platform
        .database
        .system(|db| async move {
            db.query(
                "UPDATE ai_agent_work SET error = CASE WHEN attempts = $4 THEN $5 END, taken_at = now() + CASE WHEN attempts < 2 THEN interval '-30 seconds' ELSE interval '80 seconds' END
                  WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND done_at IS NULL AND taken_at IS NOT NULL",
                madops_base::params![sub, account, id, attempts, MODEL_AWAY],
            )
            .await?;
            Ok(())
        })
        .await
}

async fn turn_of(platform: Platform, work: Claimed, _lane: Lane) {
    let ran = run_one(&platform, &work).await;
    at().rows.remove(&work.id);
    let ran = match ran {
        Ok(()) => left(&platform, &work).await,
        Err(error) => left(&platform, &work).await.and(Err(error)),
    };
    if let Err(error) = ran {
        crate::report_failure("ai.agents", "ai.agents (runner)", &error.to_string());
    }
}

async fn say(platform: &Platform) -> Result<(), Error> {
    let rows: Vec<_> = at().rows.iter().map(|(id, (sub, account))| (sub.clone(), account.clone(), id.clone())).collect();
    if rows.is_empty() {
        return Ok(());
    }
    let (subs, accounts, ids) = rows.into_iter().fold((Vec::new(), Vec::new(), Vec::new()), |mut all, (sub, account, id)| {
        all.0.push(sub);
        all.1.push(account);
        all.2.push(id);
        all
    });
    platform
        .database
        .system(|db| async move {
            db.query(
                "UPDATE ai_agent_work w SET taken_at = now() FROM unnest($1::uuid[], $2::uuid[], $3::uuid[]) AS x(sub, account, id)
                  WHERE w.sub_account_id = x.sub AND w.account_id = x.account AND w.id = x.id AND w.done_at IS NULL",
                madops_base::params![subs, accounts, ids],
            )
            .await?;
            Ok(())
        })
        .await
}

async fn start(platform: &Platform) -> Result<usize, Error> {
    let _starting = STARTING.lock().await;
    let room = TURNS.room();
    if room == 0 || STOPPING.load(Ordering::Relaxed) {
        return Ok(0);
    }
    let found = claim(platform, room.min(STARTED)).await?;
    let count = found.len();
    for work in found {
        if let Some(lane) = TURNS.enter(&work.sub_account_id) {
            at().rows.insert(work.id.clone(), (work.sub_account_id.clone(), work.account_id.clone()));
            tokio::spawn(turn_of(platform.clone(), work, lane));
        }
    }
    Ok(count)
}

pub async fn poll(platform: &Platform) -> Result<(), Error> {
    if at().said.is_none_or(|said| said.elapsed() >= RENEW) {
        at().said = Some(Instant::now());
        say(platform).await?;
    }
    start(platform).await.map(drop)
}

pub async fn stop(_: Platform) -> Result<(), Error> {
    STOPPING.store(true, Ordering::Relaxed);
    let _ = tokio::time::timeout(LAST_WORDS, TURNS.idle()).await;
    Ok(())
}

#[cfg(feature = "harness")]
pub async fn drain(platform: &Platform) -> Result<(), Error> {
    while start(platform).await? + TURNS.idle().await > 0 {}
    Ok(())
}

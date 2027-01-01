// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::ids::is_uuid;
use madops_base::params;
use madops_base::record::{Place, RecordUndoTarget, Restored, changed, not_found, one, rows};
use madops_base::json::stringify;
use serde_json::{Value, json};

use crate::agents::actions::handoff_attention_key;
use crate::agents::definition::{hands_off, nothing_picked, read_definition, stable, stored_definition};
use crate::agents::runtime::SWITCHED_ON;

pub const AGENT_KIND: &str = "live-ai-agent";

#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub draft: Value,
    pub channel_account_ids: Vec<String>,
    pub status: String,
    pub live_version: Option<i64>,
    pub latest_version: Option<i64>,
    pub needs: Value,
    pub shared_item_id: Option<String>,
    pub permission_version: i64,
    pub version: i64,
    pub created_at: String,
    pub deleted_at: Option<String>,
}

fn int_of(row: &Row, col: &str) -> Option<i64> {
    match row.value(col) {
        Value::Null => None,
        Value::String(s) => s.parse::<f64>().ok().map(|n| n as i64),
        v => v.as_f64().map(|n| n as i64),
    }
}

pub fn ids_of(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn by_place(mut needs: Value) -> Value {
    for need in needs.as_array_mut().into_iter().flatten().filter(|need| need["name"].as_str().is_some_and(is_uuid)) {
        need["name"] = json!(match need["kind"].as_str() {
            Some("calendar") => "calendarIds",
            Some("knowledge-base") => "knowledgeBaseIds",
            _ if need["detail"].as_str().is_some_and(|said| said.contains("after a call")) => "afterCall.workflowId",
            _ => "workflowIds",
        });
    }
    needs
}

pub fn agent_of(row: &Row, model: &str) -> Agent {
    Agent {
        id: row.string("id"),
        name: row.string("name"),
        draft: read_definition(&row.value("draft"), model),
        channel_account_ids: ids_of(&row.value("channel_account_ids")),
        status: row.string("status"),
        live_version: int_of(row, "live_version"),
        latest_version: int_of(row, "latest_version"),
        needs: by_place(row.value("needs")),
        shared_item_id: row.str("shared_item_id"),
        permission_version: int_of(row, "permission_version").unwrap_or(0),
        version: int_of(row, "version").unwrap_or(0),
        created_at: row.string("created_at"),
        deleted_at: row.str("deleted_at"),
    }
}

pub async fn load_agent(db: &Db, place: &Place, id: &str, model: &str, lock: bool, trash: bool) -> Result<Agent, Error> {
    let sql = format!("SELECT * FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND id = $3{}", if lock { " FOR UPDATE" } else { "" });
    let Some(row) = one(db, &sql, params![&place.sub_account_id, &place.account_id, id]).await? else { return Err(not_found().into()) };
    if !row.value("deleted_at").is_null() && !trash {
        return Err(not_found().into());
    }
    Ok(agent_of(&row, model))
}

pub async fn version_of(db: &Db, place: &Place, agent_id: &str, version: i64, model: &str) -> Result<Option<Value>, Error> {
    let row = one(
        db,
        "SELECT definition FROM ai_agent_versions WHERE sub_account_id = $1 AND account_id = $2 AND agent_id = $3 AND version = $4",
        params![&place.sub_account_id, &place.account_id, agent_id, version.to_string()],
    )
    .await?;
    Ok(row.map(|r| read_definition(&r.value("definition"), model)))
}

fn snapshot(agent: &Agent) -> Value {
    json!({
        "name": agent.name,
        "definition": agent.draft,
        "channelAccountIds": agent.channel_account_ids,
        "status": agent.status,
        "liveVersion": agent.live_version,
        "latestVersion": agent.latest_version,
        "needs": agent.needs,
        "sharedItemId": agent.shared_item_id,
        "deletedAt": agent.deleted_at,
    })
}

fn opt_int(v: Option<i64>) -> Param {
    v.map_or(Param::Null, |n| Param::from(n.to_string()))
}

pub async fn save_agent(ctx: &Ctx, db: &Db, place: &Place, before: Option<&Agent>, next: &Agent) -> Result<Agent, Error> {
    let tools_changed = match before {
        None => true,
        Some(b) => stable(&b.draft["tools"]) != stable(&next.draft["tools"]) || b.live_version != next.live_version || stable(&json!(b.channel_account_ids)) != stable(&json!(next.channel_account_ids)),
    };
    let numbers: Vec<String> = before.iter().flat_map(|b| &b.channel_account_ids).chain(&next.channel_account_ids).cloned().collect();
    if !numbers.is_empty() {
        db.query("SELECT phone.keep_answering($1::uuid[])", params![Param::array(&numbers)]).await?;
    }
    let version = before.map_or(0, |b| b.version) + 1;
    let permission_version = match before.map_or(0, |b| b.permission_version) + i64::from(tools_changed) {
        0 => 1,
        n => n,
    };
    let row = one(
        db,
        "INSERT INTO ai_agents (sub_account_id, account_id, id, name, draft, channel_account_ids, status, live_version, latest_version, needs, shared_item_id, permission_version, version, created_at, deleted_at)
     VALUES ($1, $2, $3, $4, $5::jsonb, $6::uuid[], $7, $8, $9, $10::jsonb, $11, $12, $13, coalesce($14::timestamptz, now()), $15)
     ON CONFLICT (sub_account_id, account_id, id) DO UPDATE SET name = EXCLUDED.name, draft = EXCLUDED.draft, channel_account_ids = EXCLUDED.channel_account_ids,
       status = EXCLUDED.status, live_version = EXCLUDED.live_version, latest_version = EXCLUDED.latest_version, needs = EXCLUDED.needs,
       shared_item_id = EXCLUDED.shared_item_id, permission_version = EXCLUDED.permission_version, version = EXCLUDED.version, deleted_at = EXCLUDED.deleted_at
     RETURNING *",
        params![
            &place.sub_account_id,
            &place.account_id,
            &next.id,
            &next.name,
            stringify(&stored_definition(&next.draft)),
            Param::array(&next.channel_account_ids),
            &next.status,
            opt_int(next.live_version),
            opt_int(next.latest_version),
            stringify(&next.needs),
            next.shared_item_id.clone(),
            permission_version.to_string(),
            version.to_string(),
            if next.created_at.is_empty() { None } else { Some(next.created_at.clone()) },
            next.deleted_at.clone()
        ],
    )
    .await?;
    let Some(row) = row else { return Err(Error::other("an agent came back empty")) };
    let saved = agent_of(&row, next.draft["model"].as_str().unwrap_or_default());
    let before_snapshot = before.map(|b| (snapshot(b), b.version));
    changed(ctx, AGENT_KIND, &saved.id, before_snapshot.as_ref().map(|(s, v)| (s, *v)), (&snapshot(&saved), saved.version));
    if saved.live_version.is_some() && before.is_some_and(|b| b.live_version.is_none() && b.latest_version.is_some()) {
        ctx.activity.event(BusinessEventInput::new(SWITCHED_ON, serde_json::Map::from_iter([("agentId".to_owned(), json!(saved.id))])));
    }
    if saved.live_version.is_none() && before.is_some_and(|b| b.live_version.is_some()) {
        let keys = json!([handoff_attention_key(&saved.id), format!("ai-channel:{}:", saved.id)]);
        let gone = serde_json::Map::from_iter([("agentId".to_owned(), json!(saved.id)), ("attentionResolved".to_owned(), keys)]);
        ctx.activity.event(BusinessEventInput::new("live-ai-agents.switched-off", gone));
    }
    if let Some(live) = saved.live_version.filter(|v| before.and_then(|b| b.live_version).is_some_and(|b| b != *v))
        && version_of(db, place, &saved.id, live, saved.draft["model"].as_str().unwrap_or_default()).await?.is_some_and(|def| !hands_off(&def))
    {
        let settled = serde_json::Map::from_iter([("agentId".to_owned(), json!(saved.id)), ("attentionResolved".to_owned(), json!(handoff_attention_key(&saved.id)))]);
        ctx.activity.event(BusinessEventInput::new("live-ai-agents.hand-off.settled", settled));
    }
    Ok(saved)
}

pub fn no_calls_why(name: &str, status: &str, live: Option<&Value>) -> Option<String> {
    let Some(live) = live.filter(|_| status == "live") else { return Some(format!("{name} is not live, so it cannot call anyone. Publish it first.")) };
    (live["voice"]["on"] != true).then(|| format!("{name} has its voice turned off, so it cannot call anyone. Turn its voice on and publish it."))
}

pub async fn agent_out(db: &Db, place: &Place, agent: &Agent) -> Result<Value, Error> {
    let published = match agent.live_version.or(agent.latest_version) {
        None => None,
        Some(v) => version_of(db, place, &agent.id, v, agent.draft["model"].as_str().unwrap_or_default()).await?,
    };
    let mut out = serde_json::Map::new();
    out.insert("id".into(), json!(agent.id));
    out.insert("name".into(), json!(agent.name));
    out.insert("status".into(), json!(agent.status));
    out.insert("liveVersion".into(), json!(agent.live_version));
    out.insert("latestVersion".into(), json!(agent.latest_version));
    out.insert("draftChanged".into(), json!(published.as_ref().is_none_or(|p| stable(p) != stable(&agent.draft))));
    for (k, v) in agent.draft.as_object().into_iter().flatten() {
        out.insert(k.clone(), v.clone());
    }
    let idle: Vec<Value> = ids_of(&agent.draft["tools"]).iter().filter_map(|tool| Some(json!({ "tool": tool, "why": format!("{} names nothing for it, so in messages it can do nothing with this.", nothing_picked(&agent.draft, tool)?) }))).collect();
    if !idle.is_empty() {
        out.insert("idleTools".into(), json!(idle));
    }
    out.insert("noCallsWhy".into(), json!(no_calls_why(&agent.name, &agent.status, published.as_ref().filter(|_| agent.live_version.is_some()))));
    out.insert("channelAccountIds".into(), json!(agent.channel_account_ids));
    out.insert("needs".into(), agent.needs.clone());
    out.insert("sharedItemId".into(), json!(agent.shared_item_id));
    out.insert("createdAt".into(), json!(agent.created_at));
    out.insert("deletedAt".into(), json!(agent.deleted_at));
    Ok(Value::Object(out))
}

pub struct Answering {
    pub id: String,
    pub name: String,
    pub channel_account_ids: Vec<String>,
}

pub async fn answering(db: &Db, place: &Place, channel_account_ids: &[String], except: Option<&str>) -> Result<Vec<Answering>, Error> {
    if channel_account_ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = rows(
        db,
        "SELECT id, name, channel_account_ids FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
       AND channel_account_ids && $3::uuid[] AND ($4::uuid IS NULL OR id <> $4) ORDER BY created_at",
        params![&place.sub_account_id, &place.account_id, Param::array(channel_account_ids), except.map(str::to_owned)],
    )
    .await?;
    Ok(found.iter().map(|r| Answering { id: r.string("id"), name: r.string("name"), channel_account_ids: ids_of(&r.value("channel_account_ids")) }).collect())
}

pub struct AgentUndo;

#[async_trait::async_trait]
impl RecordUndoTarget for AgentUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text FROM ai_agents WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, record_id]).await?;
        Ok(row.and_then(|r| r.str("version")).and_then(|v| v.parse().ok()))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let version = |row: Option<Row>| row.and_then(|r| r.str("version")).and_then(|v| v.parse::<i64>().ok()).unwrap_or(1);
        if state.is_null() {
            let row = one(
                db,
                "UPDATE ai_agents SET deleted_at = coalesce(deleted_at, now()), channel_account_ids = $4, live_version = NULL, version = version + 1, permission_version = permission_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text",
                params![&place.sub_account_id, &place.account_id, record_id, Param::array(&Vec::<String>::new())],
            )
            .await?;
            return Ok(Restored { version: version(row), ..Restored::default() });
        }
        let s = state;
        let or_null = |k: &str| s.get(k).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null);
        let text = |k: &str| match or_null(k) {
            Value::Null => Param::Null,
            Value::String(t) => Param::from(t),
            other => Param::from(stringify(&other)),
        };
        let row = one(
            db,
            "UPDATE ai_agents SET name = $4, draft = $5::jsonb, channel_account_ids = $6::uuid[], status = $7, live_version = $8, latest_version = $9, needs = $10::jsonb,
                shared_item_id = $11, deleted_at = $12, version = version + 1, permission_version = permission_version + 1
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text",
            params![
                &place.sub_account_id,
                &place.account_id,
                record_id,
                text("name"),
                stringify(&s.get("definition").filter(|v| !v.is_null()).map_or_else(|| json!({}), stored_definition)),
                Param::array(&ids_of(&or_null("channelAccountIds"))),
                s.get("status").and_then(Value::as_str).unwrap_or("draft"),
                text("liveVersion"),
                text("latestVersion"),
                stringify(&s.get("needs").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!([]))),
                text("sharedItemId"),
                text("deletedAt")
            ],
        )
        .await?;
        Ok(Restored { version: version(row), ..Restored::default() })
    }
}

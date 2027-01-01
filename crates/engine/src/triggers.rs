// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use futures::FutureExt;
use futures::stream::{self, StreamExt};
use madops_base::context::CallResult;
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::{is_uuid, new_id};
use madops_base::indexmap::IndexMap;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::kit::WORK_REFERENCE;
use madops_base::kit::lanes::{Lane, Lanes};
use madops_base::kit::outbox::{
    EventBody, OutboxEvent, RelayOptions, SnapshotRelay, read_events, within_retention,
};
use madops_base::roles::BUILT_IN_ROLE_VERSION;
use madops_base::runtime::CallOptions;
use madops_base::seams::engine::{
    DUE_EVENTS, EVENTS, HOOK_EVENT, HOOK_TOOL, IMPORT_EVENTS, IMPORT_TOOL, RECORDS_CHANGED,
    TRIGGER_TOOL, TRIGGERS,
};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{Surface, WhenPaused};
use madops_base::{Platform, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::{
    log,
    queue::{self, column, field, frozen},
    state, system,
    versions::versions,
};

pub fn relay(p: &Platform) -> Result<SnapshotRelay, Error> {
    let name = if crate::harness(p) {
        "e2e-engine"
    } else {
        "engine"
    };
    let db = p.clone();
    let target = p.clone();
    let mut opts = RelayOptions::new(
        name,
        Arc::new(move || {
            let db = db.clone();
            Box::pin(async move { system(&db).await })
        }),
        Arc::new(move |events, _| {
            let p = target.clone();
            Box::pin(async move {
                let fresh =
                    within_retention(&system(&p).await?, &events, |e| e.created_at, None).await?;
                #[cfg(feature = "harness")]
                crate::hooks::delivered(&p, fresh.iter().map(|e| &e.event_id));
                queue::enrol(&p, &fresh).await?;
                fire(&p, &fresh, &HashMap::new()).await
            })
        }),
    );
    opts.wake_on_changes = !crate::harness(p);
    opts.on_error = Some(Arc::new(|e| madops_base::front::log::report_error("engine relay", &e.to_string())));
    SnapshotRelay::new(opts)
}

const QUICK: Duration = Duration::from_secs(1);

pub struct Attempt {
    failed: bool,
    last: Option<(String, ToolError)>,
}

async fn hand(
    p: &Platform,
    name: &str,
    e: &Value,
    op: String,
    principal: Principal,
) -> Result<Attempt, Error> {
    let account = e["account_id"].as_str().unwrap_or_default();
    let sub = e["sub_account_id"].as_str().map(String::from);
    let due = principal == *DUE_EVENTS;
    let listener = principal == *EVENTS || principal.kind == PrincipalKind::Import;
    let mut input = json!({"eventId":e["event_id"],"type":e["type"],"recordKind":e["record_kind"],"recordId":e["record_id"]});
    if !listener {
        input["data"] = e["data"].clone();
        input["activityId"] = e["activity_id"].clone();
        input["occurredAt"] = e["run_at"].clone();
    }
    if e["missed"] == true {
        input["missed"] = json!(true)
    }
    let version = if principal.kind == PrincipalKind::Workflow {
        if let Some(v) = versions(p).current(account, &principal.id).await? {
            v.permission_version(p, sub.clone()).await?
        } else {
            BUILT_IN_ROLE_VERSION
        }
    } else {
        1
    };
    let mut tenant = TenantContext::new(account, sub, principal, version);
    tenant.caused_at = e["caused_at"]
        .as_str()
        .or_else(|| e["run_at"].as_str())
        .map(String::from);
    tenant.work = [&e["work"], &e["data"]["work"]].into_iter().find_map(|work| serde_json::from_value(work.clone()).ok());
    let mut options = CallOptions::new(tenant, Surface::Workflow);
    options.operation_id = Some(json!(op));
    let result = p.runtime().run(name, input, options).await;
    let mut line = json!({"tool":name,"eventId":e["event_id"],"type":e["type"]});
    let error = match result {
        CallResult::Ok { operation, .. } => {
            if due && operation.is_some_and(|op| op.entry_id.is_none() && !op.replayed) {
                line["recordKind"] = e["record_kind"].clone();
                line["recordId"] = e["record_id"].clone();
                log(p, "due_kept", line);
            }
            return Ok(Attempt {
                failed: false,
                last: None,
            });
        }
        CallResult::Err(error) => error,
    };
    let refused = matches!(
        error.code,
        ErrorCode::NotFound | ErrorCode::InvalidInput | ErrorCode::Forbidden
    );
    if refused
        && let Some(why) = frozen(&system(p).await?, std::slice::from_ref(e))
            .await?
            .into_values()
            .next()
    {
        if !due {
            line["frozen"] = json!(why);
            log(p, "trigger_frozen_kept", line);
        }
        return Ok(Attempt {
            failed: if listener { held_for(p, name) } else { !e["key"].is_null() },
            last: None,
        });
    }
    if due {
        line["tries"] = e["attempts"].clone();
    }
    line["error"] = error.body();
    log(
        p,
        if error.code == ErrorCode::OperationInProgress {
            "trigger_retry"
        } else {
            "trigger_error"
        },
        line,
    );
    let later = error.stopped_outside.is_none()
        && (matches!(error.code, ErrorCode::OperationInProgress | ErrorCode::QuotaExceeded)
            || error.retry_after_seconds.is_some()
            || error.waits_for.is_some());
    Ok(Attempt {
        failed: !refused || (later && !due),
        last: (!refused && !later).then(|| (name.into(), error)),
    })
}

fn job(e: &Value, tool: &str) -> (String, Principal) {
    let id = e["event_id"].as_str().unwrap_or_default();
    if tool == IMPORT_TOOL {
        let record = e["record_id"].as_str().unwrap_or_default();
        (format!("import.{id}"), Principal::new(PrincipalKind::Import, record))
    } else {
        (format!("on.{tool}.{id}"), EVENTS.clone())
    }
}

fn held_for(p: &Platform, tool: &str) -> bool {
    tool == IMPORT_TOOL || p.runtime().registry().get(tool).is_some_and(|t| t.when_paused == Some(WhenPaused::Hold))
}

fn row(e: &Value, tool: &str, again: &Value) -> Value {
    let (op, principal) = job(e, tool);
    json!({"sub":e["sub_account_id"],"account":e["account_id"],"event":e["event_id"],"tool":tool,"type":e["type"],"kind":e["record_kind"],"record":e["record_id"],
        "at":e["run_at"],"cause":e["caused_at"],"tries":number(&e["tries"]),"first":e["first_failed_at"],"again":again,"op":op,"by":principal.kind.as_str(),"by_id":principal.id})
}

async fn keep(p: &Platform, rows: &[Value]) -> Result<(), Error> {
    if rows.is_empty() {
        return Ok(());
    }
    let col = |k: &str| field(rows, k);
    system(p).await?.execute(r#"INSERT INTO engine.held_event (sub_account_id, account_id, event_id, tool, type, record_kind, record_id, occurred_at, caused_at, tries, first_failed_at, run_at)
        SELECT x.sub, s.account_id, x.event, x.tool, x.type, x.kind, x.record, x.at, x.cause, x.tries, x.first, x.again
          FROM unnest($1::uuid[], $2::uuid[], $3::uuid[], $4::text[], $5::text[], $6::text[], $7::uuid[], $8::timestamptz[], $9::timestamptz[], $10::integer[], $11::timestamptz[], $12::timestamptz[],
                      $13::text[], $14::text[], $15::text[])
               WITH ORDINALITY AS x(sub, account, event, tool, type, kind, record, at, cause, tries, first, again, op, by, by_id, n)
          JOIN public.sub_accounts s ON s.id = x.sub AND s.purged_at IS NULL
         WHERE NOT EXISTS (SELECT 1 FROM public.tool_operations o WHERE o.account_id = s.account_id AND o.sub_account_id = x.sub AND o.principal_kind = x.by AND o.principal_id = x.by_id
                              AND o.operation_id = x.op AND o.state = 'done')
         ORDER BY x.n
        ON CONFLICT (sub_account_id, account_id, event_id, tool) DO UPDATE SET tries = excluded.tries, first_failed_at = excluded.first_failed_at, run_at = excluded.run_at"#,
        params![col("sub"),col("account"),col("event"),col("tool"),col("type"),col("kind"),col("record"),col("at"),col("cause"),col("tries"),col("first"),col("again"),col("op"),col("by"),col("by_id")]).await?;
    Ok(())
}

async fn finished(p: &Platform, tool: &str, e: &Value) -> Result<(), Error> {
    let [sub, account, event] = ["sub_account_id", "account_id", "event_id"].map(|k| e[k].as_str().unwrap_or_default());
    system(p).await?.execute("DELETE FROM engine.held_event WHERE sub_account_id = $1::uuid AND account_id = $2::uuid AND event_id = $3::uuid AND tool = $4", params![sub, account, event, tool]).await?;
    Ok(())
}

pub struct Events(Lanes);

impl Default for Events {
    fn default() -> Self {
        Self(Lanes::new(1, 64))
    }
}

async fn tell(p: &Platform, tool: &str, e: &Value) -> Result<(), Error> {
    let later = || row(e, tool, &json!(iso_ms(p.now())));
    let Some(lane) = state(p).events.0.enter(&format!("{} {tool}", place_of(e))) else {
        return keep(p, &[later()]).await;
    };
    let (op, principal) = job(e, tool);
    let (on, name, event) = (p.clone(), tool.to_owned(), e.clone());
    let mut task = tokio::spawn(async move { hand(&on, &name, &event, op, principal).await });
    if let Ok(done) = timeout(QUICK, &mut task).await {
        return settle(p, tool, e, done.map_err(|e| Error::other(e.to_string()))??, !e["position"].is_null()).await;
    }
    keep(p, &[later()]).await?;
    let (on, name, event) = (p.clone(), tool.to_owned(), e.clone());
    tokio::spawn(async move {
        let settled = match task.await {
            Ok(Ok(done)) => settle(&on, &name, &event, done, true).await,
            Ok(Err(error)) => Err(error),
            Err(error) => Err(Error::other(error.to_string())),
        };
        if let Err(error) = settled {
            log(&on, "trigger_error", json!({"tool":name,"eventId":event["event_id"],"msg":error.to_string()}));
        }
        drop(lane);
    });
    Ok(())
}

async fn settle(p: &Platform, tool: &str, e: &Value, done: Attempt, kept: bool) -> Result<(), Error> {
    if !done.failed {
        return if kept { finished(p, tool, e).await } else { Ok(()) };
    }
    let now = p.now();
    let tries = number(&e["tries"]) + i64::from(done.last.is_some());
    let since = e["first_failed_at"].as_str().and_then(date_parse).filter(|_| tries != 1 || done.last.is_none());
    let first = since.unwrap_or(now);
    if let Some((tool, error)) = done.last.filter(|_| worn_out(tries, first, now)) {
        give_up(p, vec![given_up(e, &tool, &error, tries, first)]).await?;
        return finished(p, &tool, e).await;
    }
    let again = since.map_or(now, |first| now + (now - first).clamp(1_000, 30_000));
    let mut e = e.clone();
    e["tries"] = json!(tries);
    e["first_failed_at"] = json!(iso_ms(first));
    keep(p, &[row(&e, tool, &json!(iso_ms(again)))]).await
}

pub async fn release(p: &Platform) -> Result<usize, Error> {
    let running = &state(p).events.0;
    if running.room() == 0 {
        return Ok(0);
    }
    let listeners: Vec<_> = p.runtime().registry().tools().iter().filter(|t| !t.on_events.is_empty() || t.name == IMPORT_TOOL).collect();
    let known: Vec<_> = listeners.iter().map(|t| t.name.to_owned()).collect();
    let dropped: Vec<_> = known.iter().filter(|name| !held_for(p, name)).cloned().collect();
    let away = queue::away("w.account_id", "w.sub_account_id");
    let mut due: Vec<Value> = system(p).await?.query(&format!(r#"WITH RECURSIVE waits AS (
         (SELECT sub_account_id, account_id FROM engine.held_event ORDER BY sub_account_id, account_id LIMIT 1)
         UNION ALL
         SELECT n.sub_account_id, n.account_id FROM waits w CROSS JOIN LATERAL (SELECT e.sub_account_id, e.account_id FROM engine.held_event e
                 WHERE (e.sub_account_id, e.account_id) > (w.sub_account_id, w.account_id) ORDER BY e.sub_account_id, e.account_id LIMIT 1) n),
       places AS MATERIALIZED (SELECT w.*, {away} IS NOT NULL AS away FROM waits w),
       too_late AS (
         DELETE FROM engine.held_event h USING places w CROSS JOIN LATERAL (SELECT e.event_id, e.tool FROM engine.held_event e
                WHERE e.sub_account_id = w.sub_account_id AND e.account_id = w.account_id ORDER BY e.position LIMIT 100) x
          WHERE w.away AND x.tool = ANY ($4::text[]) AND h.sub_account_id = w.sub_account_id AND h.account_id = w.account_id AND h.event_id = x.event_id AND h.tool = x.tool),
       back AS MATERIALIZED (
         SELECT w.sub_account_id, w.account_id FROM places w
          WHERE NOT w.away
            AND EXISTS (SELECT 1 FROM engine.held_event e WHERE e.sub_account_id = w.sub_account_id AND e.account_id = w.account_id AND e.run_at <= $1::timestamptz AND e.tool = ANY ($2::text[])) LIMIT 100)
       UPDATE engine.held_event h SET run_at = $1::timestamptz + interval '5 minutes'
         FROM back CROSS JOIN LATERAL (SELECT e.event_id, e.tool FROM engine.held_event e
                WHERE e.sub_account_id = back.sub_account_id AND e.account_id = back.account_id AND e.run_at <= $1::timestamptz
                  AND e.tool = ANY ($2::text[]) AND e.sub_account_id || ' ' || e.tool <> ALL ($3::text[]) ORDER BY e.position LIMIT 100 FOR UPDATE SKIP LOCKED) x
        WHERE h.sub_account_id = back.sub_account_id AND h.account_id = back.account_id AND h.event_id = x.event_id AND h.tool = x.tool
       RETURNING h.position, h.sub_account_id, h.account_id, h.event_id, h.tool, h.type, h.record_kind, h.record_id, h.occurred_at AS run_at, h.caused_at, h.tries, h.first_failed_at"#),
        params![iso_ms(p.now()), known, running.full(), dropped]).await?.iter().map(|r| r.to_json()).collect();
    due.sort_by_key(|e| number(&e["position"]));
    let mut places = IndexMap::<&str, Vec<&Value>>::new();
    for e in &due {
        places.entry(place_of(e)).or_default().push(e);
    }
    let tasks: Vec<_> = places
        .into_values()
        .map(|jobs| async move {
            for e in jobs {
                tell(p, e["tool"].as_str().unwrap_or_default(), e).await?;
            }
            Ok::<_, Error>(())
        })
        .collect();
    for told in stream::iter(tasks).buffer_unordered(8).collect::<Vec<_>>().await {
        told?;
    }
    Ok(due.len())
}

fn number(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_str()?.parse().ok()).unwrap_or_default()
}

fn worn_out(tries: i64, first: i64, now: i64) -> bool {
    tries >= 10 && now - first >= 300_000
}

fn given_up(e: &Value, tool: &str, error: &ToolError, tries: i64, first: i64) -> Value {
    json!({"sub":e["sub_account_id"],"account":e["account_id"],"eventId":e["event_id"],"type":e["type"],"tool":tool,
        "tries":tries,"error":{"code":error.code,"message":error.message},"first":iso_ms(first)})
}

async fn give_up(p: &Platform, given: Vec<Value>) -> Result<(), Error> {
    for mut line in given {
        let col = |k: &str| field(std::slice::from_ref(&line), k);
        system(p).await?.execute(r#"INSERT INTO engine.failed_event AS f (sub_account_id, account_id, event_id, type, tool, tries, error, first_failed_at)
   SELECT * FROM unnest($1::uuid[], $2::uuid[], $3::uuid[], $4::text[], $5::text[], $6::integer[], $7::jsonb[], $8::timestamptz[])
   ON CONFLICT (sub_account_id, account_id, event_id) DO UPDATE SET tool = f.tool || ', ' || excluded.tool, tries = greatest(f.tries, excluded.tries), given_up_at = now(),
       error = jsonb_set(excluded.error, '{message}', to_jsonb(concat(f.error->>'message', ' ', excluded.tool, ': ', excluded.error->>'message')))
     WHERE excluded.tool <> ALL (string_to_array(f.tool, ', '))"#,params![col("sub"),col("account"),col("eventId"),col("type"),col("tool"),col("tries"),col("error"),col("first")]).await?;
        for k in ["sub", "account", "first"] {
            if let Some(o) = line.as_object_mut() {
                o.remove(k);
            }
        }
        log(p, "trigger_given_up_error", line);
    }
    Ok(())
}

async fn listened(
    p: &Platform,
    events: &[Value],
) -> Result<HashSet<(String, String, String)>, Error> {
    if events.is_empty() || p.runtime().registry().get(TRIGGER_TOOL).is_none() {
        return Ok(HashSet::new());
    }
    let mut targets = IndexMap::new();
    for e in events {
        if e["tool"].is_null() && !e["sub_account_id"].is_null() && e["missed"] != true {
            targets.insert(key(e), e);
        }
    }
    if targets.is_empty() {
        return Ok(HashSet::new());
    }
    let list: Vec<_> = targets.keys().collect();
    let rows=system(p).await?.query(r#"SELECT t.n::int AS n FROM unnest($1::uuid[], $2::uuid[], $3::text[]) WITH ORDINALITY AS t(sub, account, type, n)
      WHERE EXISTS (SELECT 1 FROM engine.workflow_version v
                     WHERE v.retired_at IS NULL AND v.trigger_events IS NOT NULL AND v.account_id = t.account
                       AND t.type = ANY (v.trigger_events)
                       AND (v.sub_account_id = t.sub
                            OR (v.sub_account_id IS NULL AND engine.publisher_reaches(v.account_id, v.publisher_user_id, t.sub))))
         OR EXISTS (SELECT 1 FROM engine.trigger_listener l WHERE l.sub_account_id = t.sub AND l.account_id = t.account AND t.type = ANY (l.types))"#,params![column(&list,|t|json!(t.0)),column(&list,|t|json!(t.1)),column(&list,|t|json!(t.2))]).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| list.get((r.i64("n")? - 1) as usize).map(|t| (*t).clone()))
        .collect())
}

fn key(e: &Value) -> (String, String, String) {
    let get = |k: &str| e[k].as_str().unwrap_or_default().to_string();
    (get("sub_account_id"), get("account_id"), get("type").trim_end_matches("-privately").to_string())
}

type Failed = IndexMap<String, Option<(String, ToolError)>>;

const TURN: usize = 10;

fn line_of(e: &Value) -> Option<String> {
    let sub = e["sub_account_id"].as_str()?;
    Some(e["data"]["hook"]["workflowId"].as_str().map_or_else(|| sub.to_owned(), |workflow| format!("{sub} {workflow}")))
}

async fn waiting(p: &Platform) -> Result<HashSet<String>, Error> {
    let rows = system(p).await?.query(r#"SELECT DISTINCT concat_ws(' ', o.sub_account_id, o.data #>> '{hook,workflowId}') AS line
        FROM engine.event_retry r JOIN outbox_events o ON o.event_id = r.event_id WHERE r.tries = 0 AND r.run_at <= $1"#, params![iso_ms(p.now())]).await?;
    Ok(rows.iter().map(|r| r.string("line")).collect())
}

#[cfg(feature = "harness")]
tokio::task_local! {
    static TAKEN: std::cell::Cell<usize>;
}

#[cfg(feature = "harness")]
pub async fn enrol(p: &Platform, events: &[OutboxEvent]) -> Result<usize, Error> {
    let fresh = within_retention(&system(p).await?, events, |e| e.created_at, None).await?;
    let enrolled = queue::enrol(p, &fresh).await?;
    TAKEN.scope(std::cell::Cell::new(0), async {
        fire(p, &fresh, &HashMap::new()).await?;
        Ok(enrolled + TAKEN.with(std::cell::Cell::get))
    }).await
}

async fn distribute(p: &Platform, events: &[Value], imports: bool, behind: Option<HashSet<String>>) -> Result<(Failed, Vec<String>), Error> {
    let targets = &listened(p, events).await?;
    let registry = p.runtime().registry();
    let (mut failed, mut later) = (Failed::new(), Vec::new());
    let mut groups = IndexMap::<String, Vec<&Value>>::new();
    let mut taken = HashMap::<String, usize>::new();
    for e in events {
        let Some(line) = line_of(e).filter(|_| e["tool"].is_null()) else { continue };
        let kind = e["type"].as_str().unwrap_or_default();
        let heard = targets.contains(&key(e)) || (kind != RECORDS_CHANGED && registry.tools().iter().any(|t| t.on_events.contains(&kind)));
        if let Some(behind) = behind.as_ref().filter(|_| heard) {
            let taken = taken.entry(line.clone()).or_insert(if behind.contains(&line) { TURN } else { 0 });
            if *taken == TURN {
                later.push(e["event_id"].as_str().unwrap_or_default().to_owned());
                continue;
            }
            *taken += 1;
        }
        groups.entry(line).or_default().push(e);
    }
    for workflow in [true, false] {
        let mut tasks = Vec::new();
        for group in groups.values() {
            tasks.push(async move {
                let mut results = Vec::new();
                for &e in group {
                    let id = e["event_id"].as_str().unwrap_or_default();
                    let kind = e["type"].as_str().unwrap_or_default();
                    if workflow {
                        if e["missed"] == true || !targets.contains(&key(e)) {
                            continue;
                        }
                        let (name, principal) = if kind == HOOK_EVENT
                            && let Some(w) = e["data"]["hook"]["workflowId"].as_str()
                        {
                            if registry.get(HOOK_TOOL).is_none() {
                                results.push((
                                    id.to_string(),
                                    Attempt {
                                        failed: true,
                                        last: None,
                                    },
                                ));
                                continue;
                            }
                            (HOOK_TOOL, Principal::new(PrincipalKind::Workflow, w))
                        } else {
                            (TRIGGER_TOOL, TRIGGERS.clone())
                        };
                        results.push((
                            id.to_string(),
                            hand(p, name, e, format!("trigger.{id}"), principal).await?,
                        ));
                    } else if kind != RECORDS_CHANGED && e["told"] != true {
                        for tool in registry
                            .tools()
                            .iter()
                            .filter(|t| t.on_events.contains(&kind))
                        {
                            tell(p, tool.name, e).await?;
                        }
                    }
                }
                Ok::<_, Error>(results)
            });
        }
        for outcomes in stream::iter(tasks)
            .buffer_unordered(8)
            .collect::<Vec<_>>()
            .await
        {
            for (id, outcome) in outcomes? {
                #[cfg(feature = "harness")]
                if workflow && !outcome.failed {
                    let _ = TAKEN.try_with(|n| n.set(n.get() + 1));
                }
                if outcome.failed {
                    let last = failed.entry(id).or_default();
                    if outcome.last.is_some() {
                        *last = outcome.last
                    }
                }
            }
        }
    }
    if imports {
        for e in events {
            if !IMPORT_EVENTS.contains(&e["type"].as_str().unwrap_or_default())
                || e["record_kind"] != "import"
                || e["record_id"].is_null()
                || e["told"] == true
            {
                continue;
            }
            tell(p, IMPORT_TOOL, e).await?;
        }
    }
    Ok((failed, later))
}

struct Retry {
    tries: i64,
    first: i64,
    told: bool,
}

async fn startable(p: &Platform, mut all: Vec<Value>) -> Result<Vec<Value>, Error> {
    let of_record = |e: &Value| e["type"] == RECORDS_CHANGED && e["record_kind"] != "note" && e["record_kind"] != "link";
    let changed: Vec<_> = all.iter().filter(|e| of_record(e)).collect();
    if !changed.is_empty() {
        let records: HashSet<String> = system(p).await?.query("SELECT r.id::text AS id FROM unnest($1::uuid[], $2::uuid[], $3::uuid[]) AS x(sub, account, id)
          JOIN records r ON r.sub_account_id = x.sub AND r.account_id = x.account AND r.id = x.id", params![column(&changed,|e|e["sub_account_id"].clone()),column(&changed,|e|e["account_id"].clone()),column(&changed,|e|e["record_id"].clone())]).await?
            .iter().map(|r| r.string("id")).collect();
        all.retain(|e| !of_record(e) || e["record_id"].as_str().is_some_and(|id| records.contains(id)));
    }
    Ok(all)
}

async fn fire(
    p: &Platform,
    events: &[OutboxEvent],
    retries: &HashMap<String, Retry>,
) -> Result<(), Error> {
    let mut all = Vec::new();
    for e in events {
        let Some(sub) = &e.sub_account_id else {
            continue;
        };
        let (kind, record_kind, record_id, data) = match &e.body {
            EventBody::Business(b) if b.data.get("history") != Some(&Value::Bool(true)) => (
                b.type_.as_str(),
                b.record_kind.as_deref(),
                b.record_id.as_deref(),
                json!(b.data),
            ),
            EventBody::Change(c) if !c.tombstone && e.activity_id.is_some() => (
                RECORDS_CHANGED,
                Some(c.record_kind.as_str()),
                Some(c.record_id.as_str()),
                json!({"version":c.version}),
            ),
            _ => continue,
        };
        all.push(json!({"account_id":e.account_id,"sub_account_id":sub,"event_id":e.event_id,"activity_id":e.activity_id,
            "run_at":iso_ms(e.created_at),"type":kind,"record_kind":record_kind,"record_id":record_id,"data":data,"told":retries.get(&e.event_id).is_some_and(|r| r.told)}));
    }
    all = startable(p, all).await?;
    if !all.is_empty() {
        let entries: Vec<_> = all.iter().filter(|e| e["activity_id"].is_string()).collect();
        if !entries.is_empty() {
            let causes: HashMap<String, (Value, Value)> = system(p).await?.query(r#"SELECT e.id::text AS id, e.caused_at, e.workflow FROM (
                SELECT e.id, e.caused_at, CASE WHEN e.principal_kind IN ('workflow', 'workflow-ai-step') THEN split_part(e.principal_id, '/', 1)
                  ELSE (SELECT l.record_id::text FROM activity_log_lines l WHERE l.account_id = e.account_id AND l.entry_id = e.id
                           AND l.record_kind = $3 AND l.after ->> 'kind' = 'workflow' LIMIT 1) END AS workflow
                  FROM unnest($1::uuid[], $2::uuid[]) AS x(account, id) JOIN activity_log e ON e.account_id = x.account AND e.id = x.id) e
               WHERE e.caused_at IS NOT NULL OR e.workflow IS NOT NULL"#,params![column(&entries,|e|e["account_id"].clone()),column(&entries,|e|e["activity_id"].clone()),WORK_REFERENCE]).await?
                .into_iter().map(|r| (r.string("id"), (r.value("caused_at"), r.value("workflow")))).collect();
            for e in &mut all {
                if let Some((at, workflow)) = e["activity_id"].as_str().and_then(|id| causes.get(id)) {
                    if at.is_string() {
                        e["caused_at"] = at.clone();
                    }
                    if workflow.as_str().is_some_and(is_uuid) {
                        e["work"] = json!({ "kind": "workflow", "id": workflow });
                    }
                }
            }
        }
        let places = frozen(&system(p).await?, &all).await?;
        let (held, live): (Vec<_>, Vec<_>) = all.into_iter().partition(|e| places.contains_key(e["sub_account_id"].as_str().unwrap_or_default()));
        let tools = p.runtime().registry().tools();
        let jobs: Vec<Value> = held
            .iter()
            .filter(|e| e["told"] != true)
            .flat_map(|e| {
                let kind = e["type"].as_str().unwrap_or_default();
                let imports = IMPORT_EVENTS.contains(&kind) && e["record_kind"] == "import" && !e["record_id"].is_null();
                tools.iter().filter(move |t| t.on_events.contains(&kind)).map(|t| t.name).chain(imports.then_some(IMPORT_TOOL)).filter(|tool| held_for(p, tool)).map(move |tool| row(e, tool, &e["run_at"]))
            })
            .collect();
        keep(p, &jobs).await?;
        all = live;
    }
    let behind = if retries.is_empty() { Some(waiting(p).await?) } else { None };
    let (mut failed, later) = distribute(p, &all, true, behind).await?;
    let now = p.now();
    let mut given = Vec::new();
    for e in &all {
        let id = e["event_id"].as_str().unwrap_or_default();
        if let Some(Some((tool, error))) = failed.get(id) {
            let (tries, first) = retries.get(id).filter(|r| r.tries > 0).map_or((0, now), |r| (r.tries, r.first));
            if worn_out(tries + 1, first, now) {
                given.push(given_up(e, tool, error, tries + 1, first));
                failed.shift_remove(id);
            }
        }
    }
    give_up(p, given).await?;
    if !failed.is_empty() || !later.is_empty() || !retries.is_empty() {
        let kept: Vec<_> = failed.keys().chain(&later).cloned().collect();
        system(p).await?.execute(r#"WITH done AS (DELETE FROM engine.event_retry WHERE event_id = ANY ($1::uuid[]) AND NOT (event_id = ANY ($2::uuid[])))
           INSERT INTO engine.event_retry (event_id, tries, first_failed_at, run_at, told)
           SELECT id, (id = ANY ($4::uuid[]))::int, $3::timestamptz, $3::timestamptz, id <> ALL ($5::uuid[]) FROM unnest($2::uuid[]) AS id
           ON CONFLICT (event_id) DO UPDATE SET told = event_retry.told OR excluded.told, tries = event_retry.tries + excluded.tries,
             first_failed_at = CASE WHEN event_retry.tries = 0 AND excluded.tries = 1 THEN $3::timestamptz ELSE event_retry.first_failed_at END,
             run_at = CASE WHEN $6 THEN event_retry.run_at ELSE $3::timestamptz + make_interval(secs => least(30, greatest(1, extract(epoch FROM $3::timestamptz - event_retry.first_failed_at)))) END"#,params![retries.keys().cloned().collect::<Vec<_>>(),kept,iso_ms(p.now()),failed.iter().filter(|(_,e)|e.is_some()).map(|(id,_)|id.clone()).collect::<Vec<_>>(),later,retries.is_empty()]).await?;
    }
    Ok(())
}

pub async fn redeliver(p: &Platform) -> Result<usize, Error> {
    let lock = system(p).await?;
    lock.begin("BEGIN").await?;
    let ours = lock.query_opt("SELECT 1 AS ours WHERE pg_try_advisory_xact_lock(hashtextextended('engine.redeliver', 0))", &[]).await?;
    let handed = if ours.is_some() { redeliver_locked(p).await } else { Ok(0) };
    lock.release(lock.batch("COMMIT").await.is_err()).await;
    handed
}

async fn redeliver_locked(p: &Platform) -> Result<usize, Error> {
    let rows=system(p).await?.query(r#"SELECT event_id::text AS id, tries, first_failed_at AS first, told FROM (
            SELECT r.*, row_number() OVER (PARTITION BY o.sub_account_id, o.data #>> '{hook,workflowId}' ORDER BY o.txid, o.seq) AS n
              FROM engine.event_retry r LEFT JOIN outbox_events o ON o.event_id = r.event_id WHERE r.run_at <= $1) due
          WHERE n <= $2::bigint ORDER BY n, run_at LIMIT 1000"#,params![iso_ms(p.now()), TURN as i64]).await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let retries = rows
        .iter()
        .map(|r| {
            (
                r.string("id"),
                Retry { tries: r.i64("tries").unwrap_or_default(), first: r.ms("first").unwrap_or_default(), told: r.bool("told") == Some(true) },
            )
        })
        .collect();
    let ids: Vec<_> = rows.iter().map(|r| r.string("id")).collect();
    #[cfg(feature = "harness")]
    crate::hooks::delivered(p, ids.iter());
    let handed = std::panic::AssertUnwindSafe(async { fire(p, &read_events(&system(p).await?, &ids).await?, &retries).await })
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(Error::other("handing over waiting events panicked")));
    if handed.is_err() {
        system(p).await?.execute("UPDATE engine.event_retry SET run_at = $2::timestamptz + interval '5 minutes' WHERE event_id = ANY ($1::uuid[])", params![ids, iso_ms(p.now())]).await?;
    }
    handed.map(|()| rows.len())
}

pub struct Due {
    lines: Lanes,
    long: Lanes,
    handed: Lanes,
    starting: Semaphore,
    locks: Locks,
}

#[derive(Default)]
struct Locks(tokio::sync::Mutex<Option<(Db, HashSet<String>)>>);

impl Locks {
    async fn take(&self, p: &Platform, rows: &[Value]) -> Result<HashSet<String>, Error> {
        if rows.is_empty() {
            return Ok(HashSet::new());
        }
        let mut held = self.0.lock().await;
        let (db, mut all) = match held.take() {
            Some(held) => held,
            None => (system(p).await?, HashSet::new()),
        };
        let taken = db.query("SELECT id::text AS id FROM unnest($1::uuid[]) AS id WHERE pg_try_advisory_lock(hashtextextended('engine.due:' || id, 0))", params![field(rows, "event_id")]).await;
        let ours: HashSet<_> = match taken {
            Ok(rows) => rows.iter().map(|r| r.string("id")).collect(),
            Err(error) => {
                if !all.is_empty() && db.query("SELECT 1 AS one", &[]).await.is_ok() {
                    *held = Some((db, all));
                } else {
                    let _ = db.batch("SELECT pg_advisory_unlock_all()").await;
                }
                return Err(error.into());
            }
        };
        all.extend(ours.iter().cloned());
        if !all.is_empty() {
            *held = Some((db, all));
        }
        Ok(ours)
    }

    async fn give_back(&self, rows: &[Value]) -> Result<(), Error> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut held = self.0.lock().await;
        let Some((db, mut all)) = held.take() else { return Ok(()) };
        let done: Vec<_> = rows.iter().filter_map(|r| r["event_id"].as_str()).filter(|id| all.remove(*id)).map(str::to_owned).collect();
        if all.is_empty() {
            db.batch("SELECT pg_advisory_unlock_all()").await?;
        } else {
            db.query("SELECT pg_advisory_unlock(hashtextextended('engine.due:' || id, 0)) FROM unnest($1::uuid[]) AS id", params![done]).await?;
            *held = Some((db, all));
        }
        Ok(())
    }
}

impl Default for Due {
    fn default() -> Self {
        Self { lines: Lanes::new(1, usize::MAX), long: Lanes::default(), handed: Lanes::new(1, usize::MAX), starting: Semaphore::new(4), locks: Locks::default() }
    }
}

fn place_of(e: &Value) -> &str {
    e["sub_account_id"].as_str().or_else(|| e["account_id"].as_str()).unwrap_or_default()
}

async fn hand_due(p: &Platform, e: &Value) -> Result<(), Error> {
    let row = std::slice::from_ref(e);
    let locks = &state(p).due.locks;
    if locks.take(p, row).await?.is_empty() {
        return Ok(());
    }
    let handed = hand_locked(p, e).await;
    locks.give_back(row).await?;
    handed
}

async fn hand_locked(p: &Platform, e: &Value) -> Result<(), Error> {
    let row = std::slice::from_ref(e);
    let id = e["event_id"].as_str().unwrap_or_default();
    let [sub, account, key, event] = due_params(row);
    let still = system(p).await?.query_opt(r#"SELECT 1 AS due FROM engine.scheduled_event s JOIN unnest($1::uuid[], $2::uuid[], $3::text[], $4::uuid[], $5::integer[]) AS x(sub, account, key, id, attempts)
        ON s.sub_account_id IS NOT DISTINCT FROM x.sub AND s.account_id = x.account AND s.key = x.key AND s.event_id = x.id AND s.attempts = x.attempts AND s.run_at <= now()"#,params![sub,account,key,event,field(row,"attempts")]).await?;
    if still.is_none() {
        return Ok(());
    }
    let name = e["tool"].as_str().unwrap_or_default();
    let failed = hand(p, name, e, format!("due.{id}"), DUE_EVENTS.clone()).await?.failed;
    if failed { put_back(p, row).await } else { took(p, row).await }
}

async fn in_order(p: Platform, line: Vec<(Value, Lane)>, _lane: Lane) {
    let engine = state(&p);
    for (e, handed) in line {
        let starting = engine.due.starting.acquire().await;
        let (on, place) = (p.clone(), place_of(&e).to_owned());
        let mut task = tokio::spawn(async move {
            if let Err(error) = hand_due(&on, &e).await {
                log(&on, "due_error", json!({"tool":e["tool"],"eventId":e["event_id"],"msg":error.to_string()}));
            }
            drop(handed);
        });
        if timeout(QUICK, &mut task).await.is_ok() {
            continue;
        }
        drop(starting);
        if let Some(lane) = engine.due.long.enter(&place) {
            tokio::spawn(async move {
                let _ = task.await;
                drop(lane);
            });
        } else {
            let _ = task.await;
        }
    }
}

#[cfg(feature = "harness")]
pub async fn drain(p: &Platform) -> usize {
    let engine = state(p);
    engine.due.lines.idle().await + engine.due.long.idle().await + engine.events.0.idle().await
}

async fn took(p: &Platform, rows: &[Value]) -> Result<(), Error> {
    if !rows.is_empty() {
        let [sub, account, key, id] = due_params(rows);
        system(p).await?.execute(r#"DELETE FROM engine.scheduled_event s USING unnest($1::uuid[], $2::uuid[], $3::text[], $4::uuid[], $5::integer[]) AS x(sub, account, key, id, attempts)
            WHERE s.sub_account_id IS NOT DISTINCT FROM x.sub AND s.account_id = x.account AND s.key = x.key AND s.event_id = x.id AND s.attempts = x.attempts"#,params![sub,account,key,id,field(rows,"attempts")]).await?;
    }
    Ok(())
}

async fn put_back(p: &Platform, rows: &[Value]) -> Result<(), Error> {
    if !rows.is_empty() {
        system(p).await?.execute(r#"UPDATE engine.scheduled_event s
              SET run_at = now() + make_interval(secs => least(300, 5 * s.attempts)), due_at = coalesce(s.due_at, s.run_at), attempts = s.attempts + 1,
                  missed_at = CASE WHEN s.missed_at = s.run_at THEN now() + make_interval(secs => least(300, 5 * s.attempts)) ELSE s.missed_at END
             FROM unnest($1::uuid[], $2::uuid[], $3::text[], $4::uuid[]) AS x(sub, account, key, id)
            WHERE s.sub_account_id IS NOT DISTINCT FROM x.sub AND s.account_id = x.account AND s.key = x.key AND s.event_id = x.id"#,&due_params(rows)).await?;
    }
    Ok(())
}

fn due_params(rows: &[Value]) -> [madops_base::db::Param; 4] {
    ["sub_account_id", "account_id", "key", "event_id"].map(|k| field(rows, k))
}

async fn raise_events(p: &Platform, events: &[Value]) -> Result<(), Error> {
    if events.is_empty() {
        return Ok(());
    }
    let (failed, _) = distribute(p, events, false, None).await?;
    let (retry, done): (Vec<_>, Vec<_>) = events
        .iter()
        .cloned()
        .partition(|e| failed.contains_key(e["event_id"].as_str().unwrap_or_default()));
    took(p, &done).await?;
    put_back(p, &retry).await
}

async fn follow_moves(p: &Platform) -> Result<(), Error> {
    system(p).await?.execute(r#"WITH stray AS (
        SELECT s.sub_account_id, s.account_id, s.key, a.account_id AS to_account_id,
               EXISTS (SELECT 1 FROM engine.scheduled_event o WHERE o.sub_account_id = s.sub_account_id AND o.key = s.key AND (o.account_id = a.account_id OR o.account_id < s.account_id)) AS there
          FROM engine.scheduled_event s JOIN public.sub_accounts a ON a.id = s.sub_account_id AND a.account_id <> s.account_id
         WHERE s.run_at <= now() FOR UPDATE OF s SKIP LOCKED),
      twice AS (DELETE FROM engine.scheduled_event s USING stray x
        WHERE x.there AND s.sub_account_id = x.sub_account_id AND s.account_id = x.account_id AND s.key = x.key)
      UPDATE engine.scheduled_event s SET account_id = x.to_account_id, event_id = NULL, attempts = 0 FROM stray x
        WHERE NOT x.there AND s.sub_account_id = x.sub_account_id AND s.account_id = x.account_id AND s.key = x.key"#, params![]).await?;
    Ok(())
}

pub async fn raise(p: &Platform) -> Result<usize, Error> {
    let back = queue::thaw(p).await?;
    system(p)
        .await?
        .query(
            "SELECT engine.raise_platform_due($1::integer)",
            params![10_000],
        )
        .await?;
    follow_moves(p).await?;
    let registry = p.runtime().registry();
    let engine = state(p);
    let locks = &engine.due.locks;
    let (handed, in_line) = (&engine.due.handed.full(), &engine.due.lines.full());
    let (tools, events)=p.database.system(|db|async move{
        let mut rows:Vec<_>=db.query(r#"SELECT s.sub_account_id, s.account_id, s.key, s.type, s.record_kind, s.record_id, s.data, s.event_id::text, s.tool, s.attempts,
                  CASE WHEN s.event_id IS NULL THEN s.run_at ELSE coalesce(s.due_at, s.run_at) END AS run_at,
                  s.missed_at IS NOT DISTINCT FROM s.run_at AS missed,
                  EXISTS (SELECT 1 FROM engine.platform_tools pt WHERE pt.tool = s.tool) AS platform
             FROM engine.scheduled_event s
             JOIN (SELECT * FROM (SELECT ctid AS place, tool, coalesce(sub_account_id, account_id) AS owner, run_at, row_number() OVER (PARTITION BY account_id, sub_account_id, tool IS NULL ORDER BY run_at) AS nth
                     FROM engine.scheduled_event WHERE run_at <= now() AND (event_id IS NULL OR event_id <> ALL ($2::uuid[]))
                       AND NOT (tool IS NOT DISTINCT FROM 'ad-accounts.sync' AND EXISTS (SELECT 1 FROM public.accounts c WHERE c.id = scheduled_event.account_id AND c.closed_at IS NOT NULL))) due
                    WHERE (tool IS NULL AND nth <= $5::bigint) OR (tool = ANY ($4::text[]) AND owner <> ALL ($3::uuid[]))
                    ORDER BY nth, run_at LIMIT $1) turn ON turn.place = s.ctid
            WHERE s.run_at <= now() ORDER BY turn.nth, s.run_at FOR UPDATE OF s SKIP LOCKED"#,params![500,handed,in_line,registry.tools().iter().map(|t|t.name.to_owned()).collect::<Vec<_>>(),TURN as i64]).await?.iter().map(|r|r.to_json()).collect();
        let settling:Vec<_>=registry.tools().iter().filter(|t|t.settles).map(|t|t.name.to_string()).collect();
        let anyway=|r:&Value|r["platform"]==true||settling.iter().any(|name|r["tool"]==*name);
        let places:Vec<_>=rows.iter().filter(|r|!anyway(r)).cloned().collect();
        let held=frozen(&db,&places).await?;
        if !held.is_empty(){
            db.execute(r#"UPDATE engine.scheduled_event s SET missed_at = s.run_at, run_at = 'infinity'
              WHERE s.sub_account_id = ANY ($1::uuid[]) AND s.run_at <= now()
                AND NOT EXISTS (SELECT 1 FROM engine.platform_tools pt WHERE pt.tool = s.tool)
                AND NOT (s.tool IS NOT NULL AND s.tool = ANY ($2::text[]))"#,params![held.keys().cloned().collect::<Vec<_>>(),&settling]).await?;
        }
        rows.retain(|r|(anyway(r)||!held.contains_key(r["sub_account_id"].as_str().unwrap_or_default()))&&registry.get(r["tool"].as_str().unwrap_or(TRIGGER_TOOL)).is_some());
        let mut fresh=Vec::new();
        for r in &mut rows{
            if r["event_id"].is_null(){r["event_id"]=json!(new_id());r["attempts"]=json!(number(&r["attempts"])+1);fresh.push(r.clone());}
        }
        if !fresh.is_empty(){db.execute(r#"UPDATE engine.scheduled_event s SET event_id = x.id, due_at = s.run_at, attempts = s.attempts + 1
               FROM unnest($1::uuid[], $2::uuid[], $3::text[], $4::uuid[]) AS x(sub, account, key, id)
              WHERE s.sub_account_id IS NOT DISTINCT FROM x.sub AND s.account_id = x.account AND s.key = x.key"#,&due_params(&fresh)).await?;}
        let (tools,events):(Vec<_>,Vec<_>)=rows.into_iter().partition(|r|r["tool"].is_string());
        let free:HashSet<_>=db.query("SELECT id::text AS id FROM unnest($1::uuid[]) AS id WHERE pg_try_advisory_xact_lock(hashtextextended('engine.due:' || id, 0))",params![field(&tools,"event_id")]).await?.iter().map(|r|r.string("id")).collect();
        let ours=locks.take(p,&events).await?;
        let of=|rows:Vec<Value>,ids:HashSet<String>|rows.into_iter().filter(|r|ids.contains(r["event_id"].as_str().unwrap_or_default())).collect::<Vec<_>>();
        Ok((of(tools,free),of(events,ours)))
    }).await?;
    let mut count = events.len();
    let raised = raise_events(p, &events).await;
    locks.give_back(&events).await?;
    raised?;
    let mut lines = IndexMap::<String, Vec<(Value, Lane)>>::new();
    for e in tools {
        if let Some(handed) = engine.due.handed.enter(e["event_id"].as_str().unwrap_or_default()) {
            lines.entry(place_of(&e).into()).or_default().push((e, handed));
        }
    }
    for (place, line) in lines {
        if let Some(lane) = engine.due.lines.enter(&place) {
            count += line.len();
            tokio::spawn(in_order(p.clone(), line, lane));
        }
    }
    Ok(count + back)
}

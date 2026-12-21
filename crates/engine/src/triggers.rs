// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use futures::stream::{self, StreamExt};
use madops_base::context::CallResult;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::indexmap::IndexMap;
use madops_base::json::iso_ms;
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
use madops_base::tool::Surface;
use madops_base::{Platform, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::{
    log,
    queue::{self, column, field, frozen},
    system,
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
    SnapshotRelay::new(opts)
}

struct Attempt {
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
    let mut input = json!({"eventId":e["event_id"],"type":e["type"],"recordKind":e["record_kind"],"recordId":e["record_id"]});
    if principal != *EVENTS && principal.kind != PrincipalKind::Import {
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
            failed: due,
            last: None,
        });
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
    let later = matches!(
        error.code,
        ErrorCode::OperationInProgress | ErrorCode::QuotaExceeded
    ) || error.retry_after_seconds.is_some()
        || error.waits_for.is_some();
    Ok(Attempt {
        failed: !refused || (later && !due),
        last: (!refused && !later).then(|| (name.into(), error)),
    })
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
    (get("sub_account_id"), get("account_id"), get("type"))
}

type Failed = IndexMap<String, Option<(String, ToolError)>>;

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

async fn distribute(p: &Platform, events: &[Value], imports: bool) -> Result<Failed, Error> {
    let targets = listened(p, events).await?;
    let registry = p.runtime().registry();
    let mut groups = IndexMap::<String, Vec<&Value>>::new();
    for e in events {
        if let Some(sub) = e["sub_account_id"].as_str()
            && e["tool"].is_null()
        {
            groups.entry(sub.into()).or_default().push(e);
        }
    }
    let mut failed = Failed::new();
    let targets = &targets;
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
                    } else if kind != RECORDS_CHANGED {
                        for tool in registry
                            .tools()
                            .iter()
                            .filter(|t| t.on_events.contains(&kind))
                        {
                            results.push((
                                id.to_string(),
                                hand(
                                    p,
                                    tool.name,
                                    e,
                                    format!("on.{}.{id}", tool.name),
                                    EVENTS.clone(),
                                )
                                .await?,
                            ));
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
            {
                continue;
            }
            let Some(record) = e["record_id"].as_str() else {
                continue;
            };
            let id = e["event_id"].as_str().unwrap_or_default();
            if registry.get(IMPORT_TOOL).is_none() {
                failed.entry(id.into()).or_default();
                continue;
            }
            let outcome = hand(
                p,
                IMPORT_TOOL,
                e,
                format!("import.{id}"),
                Principal::new(PrincipalKind::Import, record),
            )
            .await?;
            if outcome.failed {
                let last = failed.entry(id.into()).or_default();
                if outcome.last.is_some() {
                    *last = outcome.last
                }
            }
        }
    }
    Ok(failed)
}

async fn fire(
    p: &Platform,
    events: &[OutboxEvent],
    retries: &HashMap<String, (i64, i64)>,
) -> Result<(), Error> {
    let mut all = Vec::new();
    for e in events {
        let Some(sub) = &e.sub_account_id else {
            continue;
        };
        let (kind, record_kind, record_id, data) = match &e.body {
            EventBody::Business(b) => (
                b.type_.as_str(),
                b.record_kind.as_deref(),
                b.record_id.as_deref(),
                json!(b.data),
            ),
            EventBody::Change(c) if !c.tombstone => (
                RECORDS_CHANGED,
                Some(c.record_kind.as_str()),
                Some(c.record_id.as_str()),
                json!({"version":c.version}),
            ),
            _ => continue,
        };
        all.push(json!({"account_id":e.account_id,"sub_account_id":sub,"event_id":e.event_id,"activity_id":e.activity_id,
            "run_at":iso_ms(e.created_at),"type":kind,"record_kind":record_kind,"record_id":record_id,"data":data}));
    }
    if !all.is_empty() {
        let places = frozen(&system(p).await?, &all).await?;
        all.retain(|e| !places.contains_key(e["sub_account_id"].as_str().unwrap_or_default()));
        let entries: Vec<_> = all.iter().filter(|e| e["activity_id"].is_string()).collect();
        if !entries.is_empty() {
            let causes: HashMap<String, String> = system(p).await?.query(r#"SELECT e.id::text AS id, e.caused_at FROM unnest($1::uuid[], $2::uuid[]) AS x(account, id)
              JOIN activity_log e ON e.account_id = x.account AND e.id = x.id WHERE e.caused_at IS NOT NULL"#,params![column(&entries,|e|e["account_id"].clone()),column(&entries,|e|e["activity_id"].clone())]).await?
                .into_iter().map(|r| (r.string("id"), r.string("caused_at"))).collect();
            for e in &mut all {
                if let Some(cause) = e["activity_id"].as_str().and_then(|id| causes.get(id)) {
                    e["caused_at"] = json!(cause);
                }
            }
        }
    }
    let mut failed = distribute(p, &all, true).await?;
    let now = p.now();
    let mut given = Vec::new();
    for e in &all {
        let id = e["event_id"].as_str().unwrap_or_default();
        if let Some(Some((tool, error))) = failed.get(id) {
            let (tries, first) = retries
                .get(id)
                .copied()
                .filter(|t| t.0 > 0)
                .unwrap_or((0, now));
            if tries + 1 >= 10 && now - first >= 300_000 {
                given.push(json!({"sub":e["sub_account_id"],"account":e["account_id"],"eventId":id,"type":e["type"],"tool":tool,
                    "tries":tries+1,"error":{"code":error.code,"message":error.message},"first":iso_ms(first)}));
                failed.shift_remove(id);
            }
        }
    }
    if !given.is_empty() {
        let col = |k: &str| field(&given, k);
        system(p).await?.execute(r#"INSERT INTO engine.failed_event (sub_account_id, account_id, event_id, type, tool, tries, error, first_failed_at)
       SELECT * FROM unnest($1::uuid[], $2::uuid[], $3::uuid[], $4::text[], $5::text[], $6::integer[], $7::jsonb[], $8::timestamptz[])
       ON CONFLICT (sub_account_id, account_id, event_id) DO UPDATE SET tries = excluded.tries, error = excluded.error, given_up_at = now()"#,params![col("sub"),col("account"),col("eventId"),col("type"),col("tool"),col("tries"),col("error"),col("first")]).await?;
        for mut line in given {
            for k in ["sub", "account", "first"] {
                if let Some(o) = line.as_object_mut() {
                    o.remove(k);
                }
            }
            log(p, "trigger_given_up_error", line);
        }
    }
    if !failed.is_empty() || !retries.is_empty() {
        system(p).await?.execute(r#"WITH done AS (DELETE FROM engine.event_retry WHERE event_id = ANY ($1::uuid[]) AND NOT (event_id = ANY ($2::uuid[])))
           INSERT INTO engine.event_retry (event_id, tries, first_failed_at, run_at)
           SELECT id, (id = ANY ($4::uuid[]))::int, $3::timestamptz, $3::timestamptz FROM unnest($2::uuid[]) AS id
           ON CONFLICT (event_id) DO UPDATE SET tries = event_retry.tries + excluded.tries,
             first_failed_at = CASE WHEN event_retry.tries = 0 AND excluded.tries = 1 THEN $3::timestamptz ELSE event_retry.first_failed_at END,
             run_at = $3::timestamptz + make_interval(secs => least(30, greatest(1, extract(epoch FROM $3::timestamptz - event_retry.first_failed_at))))"#,params![retries.keys().cloned().collect::<Vec<_>>(),failed.keys().cloned().collect::<Vec<_>>(),iso_ms(p.now()),failed.iter().filter(|(_,e)|e.is_some()).map(|(id,_)|id.clone()).collect::<Vec<_>>()]).await?;
    }
    Ok(())
}

pub async fn redeliver(p: &Platform) -> Result<usize, Error> {
    let rows=system(p).await?.query(r#"UPDATE engine.event_retry SET run_at = $1::timestamptz + interval '5 minutes'
          WHERE run_at <= $1 AND event_id IN (
            SELECT event_id FROM (SELECT r.event_id, r.run_at, row_number() OVER (PARTITION BY o.sub_account_id ORDER BY r.run_at) AS n
                                    FROM engine.event_retry r LEFT JOIN outbox_events o ON o.event_id = r.event_id WHERE r.run_at <= $1) due
             WHERE n <= 100 ORDER BY run_at LIMIT 1000)
          RETURNING event_id::text AS id, tries, first_failed_at AS first"#,params![iso_ms(p.now())]).await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let retries = rows
        .iter()
        .map(|r| {
            (
                r.string("id"),
                (
                    r.i64("tries").unwrap_or_default(),
                    r.ms("first").unwrap_or_default(),
                ),
            )
        })
        .collect();
    let ids: Vec<_> = rows.iter().map(|r| r.string("id")).collect();
    #[cfg(feature = "harness")]
    crate::hooks::delivered(p, ids.iter());
    let events = read_events(&system(p).await?, &ids).await?;
    fire(p, &events, &retries).await?;
    Ok(rows.len())
}

fn due_params(rows: &[Value]) -> [madops_base::db::Param; 4] {
    ["sub_account_id", "account_id", "key", "event_id"].map(|k| field(rows, k))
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
    let registry = p.runtime().registry();
    let due=p.database.system(|db|async move{
        let mut rows:Vec<_>=db.query(r#"SELECT s.sub_account_id, s.account_id, s.key, s.type, s.record_kind, s.record_id, s.data, s.run_at, s.event_id::text, s.tool,
                  s.missed_at IS NOT DISTINCT FROM s.run_at AS missed,
                  EXISTS (SELECT 1 FROM engine.platform_tools pt WHERE pt.tool = s.tool) AS platform
             FROM engine.scheduled_event s WHERE s.run_at <= now() ORDER BY s.run_at LIMIT $1 FOR UPDATE SKIP LOCKED"#,params![500]).await?.iter().map(|r|r.to_json()).collect();
        let settling:Vec<_>=registry.tools().iter().filter(|t|t.settles).map(|t|t.name.to_string()).collect();
        let anyway=|r:&Value|r["platform"]==true||settling.iter().any(|name|r["tool"]==*name);
        let places:Vec<_>=rows.iter().filter(|r|!anyway(r)).cloned().collect();
        let held=frozen(&db,&places).await?;
        if !held.is_empty(){
            db.execute(r#"UPDATE engine.scheduled_event s SET missed_at = s.run_at, run_at = 'infinity', event_id = NULL
              WHERE s.sub_account_id = ANY ($1::uuid[]) AND s.run_at <= now()
                AND NOT EXISTS (SELECT 1 FROM engine.platform_tools pt WHERE pt.tool = s.tool)
                AND NOT (s.tool IS NOT NULL AND s.tool = ANY ($2::text[]))"#,params![held.keys().cloned().collect::<Vec<_>>(),&settling]).await?;
        }
        rows.retain(|r|(anyway(r)||!held.contains_key(r["sub_account_id"].as_str().unwrap_or_default()))&&registry.get(r["tool"].as_str().unwrap_or(TRIGGER_TOOL)).is_some());
        let mut fresh=Vec::new();
        for r in &mut rows{
            if r["event_id"].is_null(){r["event_id"]=json!(new_id());fresh.push(r.clone());}
        }
        if !fresh.is_empty(){db.execute(r#"UPDATE engine.scheduled_event s SET event_id = x.id, attempts = s.attempts + 1
               FROM unnest($1::uuid[], $2::uuid[], $3::text[], $4::uuid[]) AS x(sub, account, key, id)
              WHERE s.sub_account_id IS NOT DISTINCT FROM x.sub AND s.account_id = x.account AND s.key = x.key"#,&due_params(&fresh)).await?;}
        Ok(rows)
    }).await?;
    if due.is_empty() {
        return Ok(back);
    }
    let mut failed = distribute(p, &due, false).await?;
    let count = due.len();
    for e in &due {
        if let Some(name) = e["tool"].as_str() {
            let id = e["event_id"].as_str().unwrap_or_default();
            if hand(p, name, e, format!("due.{id}"), DUE_EVENTS.clone())
                .await?
                .failed
            {
                failed.insert(id.into(), None);
            }
        }
    }
    let (retry, gone): (Vec<_>, Vec<_>) = due
        .into_iter()
        .partition(|e| failed.contains_key(e["event_id"].as_str().unwrap_or_default()));
    if !gone.is_empty() {
        system(p).await?.execute(r#"DELETE FROM engine.scheduled_event s USING unnest($1::uuid[], $2::uuid[], $3::text[], $4::uuid[]) AS x(sub, account, key, id)
            WHERE s.sub_account_id IS NOT DISTINCT FROM x.sub AND s.account_id = x.account AND s.key = x.key AND s.event_id = x.id"#,&due_params(&gone)).await?;
    }
    if !retry.is_empty() {
        system(p).await?.execute(r#"UPDATE engine.scheduled_event s
              SET run_at = now() + make_interval(secs => least(300, 5 * s.attempts)), attempts = s.attempts + 1,
                  missed_at = CASE WHEN s.missed_at = s.run_at THEN now() + make_interval(secs => least(300, 5 * s.attempts)) ELSE s.missed_at END
             FROM unnest($1::uuid[], $2::uuid[], $3::text[], $4::uuid[]) AS x(sub, account, key, id)
            WHERE s.sub_account_id IS NOT DISTINCT FROM x.sub AND s.account_id = x.account AND s.key = x.key AND s.event_id = x.id"#,&due_params(&retry)).await?;
    }
    Ok(count + back)
}

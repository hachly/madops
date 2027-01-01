// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::{is_uuid_v7, new_id, uuidv7_time};
use madops_base::indexmap::IndexMap;
use madops_base::json::iso_ms;
use madops_base::kit::outbox::{EventBody, OutboxEvent};
use madops_base::{Platform, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

use crate::{state, system};

pub fn column<T>(rows: &[T], of: impl Fn(&T) -> Value) -> Param {
    Param::from(Value::Array(rows.iter().map(of).collect()))
}

pub fn field(rows: &[Value], key: &str) -> Param {
    column(rows, |r| r[key].clone())
}

pub fn away(account: &str, sub: &str) -> String {
    stopped(account, sub, "c.closed_at IS NOT NULL")
}

fn steps_away(account: &str, sub: &str) -> String {
    stopped(account, sub, "(c.closed_at IS NOT NULL OR c.suspended_at IS NOT NULL)")
}

fn stopped(account: &str, sub: &str, when: &str) -> String {
    format!("coalesce(engine.place_frozen({account}, {sub}), (SELECT 'paused' FROM public.accounts c WHERE c.id = {account} AND {when}))")
}

pub async fn frozen(db: &Db, rows: &[Value]) -> Result<HashMap<String, String>, Error> {
    held(db, rows, away("x.account", "x.sub")).await
}

pub async fn frozen_steps(db: &Db, rows: &[Value]) -> Result<HashMap<String, String>, Error> {
    held(db, rows, steps_away("x.account", "x.sub")).await
}

async fn held(db: &Db, rows: &[Value], why: String) -> Result<HashMap<String, String>, Error> {
    let places: IndexMap<_, _> = rows
        .iter()
        .filter_map(|r| Some((r["sub_account_id"].as_str()?, r["account_id"].as_str()?)))
        .collect();
    if places.is_empty() {
        return Ok(HashMap::new());
    }
    let result=db.query(&format!("SELECT x.sub::text AS sub, f.why FROM unnest($1::uuid[], $2::uuid[]) AS x(sub, account), LATERAL (SELECT {why} AS why) f
      WHERE f.why IS NOT NULL"),params![Param::array(&places.keys().collect::<Vec<_>>()),Param::array(&places.values().collect::<Vec<_>>())]).await?;
    Ok(result
        .into_iter()
        .map(|row| (row.string("sub"), row.string("why")))
        .collect())
}

pub async fn thaw(p: &Platform) -> Result<usize, Error> {
    let (away, steps_away) = (away("p.account", "p.sub"), steps_away("p.account", "p.sub"));
    Ok(system(p).await?.query_opt(&format!(r#"WITH back AS MATERIALIZED (
       SELECT p.sub, p.account, {steps_away} IS NULL AS steps FROM (
         SELECT sub_account_id AS sub, account_id AS account FROM engine.pending WHERE state = 0 AND run_at = 'infinity'
         UNION SELECT sub_account_id, account_id FROM engine.scheduled_event WHERE run_at = 'infinity' AND sub_account_id IS NOT NULL
         UNION SELECT sub_account_id, account_id FROM engine.dispatch WHERE state = 0 AND run_at = 'infinity') p
        WHERE {away} IS NULL),
     steps AS (
       UPDATE engine.pending p SET run_at = now() FROM back
        WHERE back.steps AND p.sub_account_id = back.sub AND p.account_id = back.account AND p.state IN (0, 3) AND p.run_at = 'infinity' RETURNING 1),
     events AS (
       UPDATE engine.scheduled_event s SET run_at = s.missed_at FROM back
        WHERE s.sub_account_id = back.sub AND s.account_id = back.account AND s.run_at = 'infinity' AND s.missed_at IS NOT NULL RETURNING 1),
     sends AS (
       UPDATE engine.dispatch d SET run_at = now(), last_error = jsonb_build_object('code', 'missed', 'why', d.last_error ->> 'why') FROM back
        WHERE d.sub_account_id = back.sub AND d.account_id = back.account AND d.state = 0 AND d.run_at = 'infinity' RETURNING 1)
     SELECT ((SELECT count(*) FROM steps) + (SELECT count(*) FROM events) + (SELECT count(*) FROM sends))::int AS n"#),&[]).await?.and_then(|r|r.i64("n")).unwrap_or_default() as usize)
}

pub async fn tags(
    p: &Platform,
    places: Vec<(&str, &str)>,
    strict: bool,
) -> Result<Vec<f64>, Error> {
    let mut demand = IndexMap::new();
    for &(sub, account) in &places {
        demand.entry(sub).or_insert((account, 0)).1 += 1
    }
    if demand.is_empty() {
        return Ok(vec![]);
    }
    let vt = state(p).time();
    let rows=system(p).await?.query("SELECT sub_account_id, start, step FROM engine.advance_clocks($1::uuid[], $2::uuid[], $3::int[], $4)",
        params![Param::array(&demand.keys().collect::<Vec<_>>()),Param::array(&demand.values().map(|e|e.0).collect::<Vec<_>>()),demand.values().map(|e|e.1.to_string()).collect::<Vec<_>>(),vt]).await?;
    let mut clocks = HashMap::new();
    for row in rows {
        clocks.insert(
            row.string("sub_account_id"),
            (
                row.f64("start").unwrap_or_default(),
                row.f64("step").unwrap_or_default(),
            ),
        );
    }
    places
        .into_iter()
        .map(|(sub, _)| {
            if let Some((start, step)) = clocks.get_mut(sub) {
                let next = *start;
                *start += *step;
                Ok(next)
            } else if strict {
                Err(Error::other(format!(
                    "no fairness clock for Sub-account {sub}"
                )))
            } else {
                Ok(vt)
            }
        })
        .collect()
}

pub async fn sync(p: Platform) -> Result<(), Error> {
    let s = state(&p);
    let row=system(&p).await?.query_opt("SELECT CASE WHEN v < $1::float8 THEN engine.sync_virtual_time($1) ELSE v END AS v FROM engine.virtual_time WHERE id",params![s.time()]).await?;
    if let Some(v) = row.and_then(|r| r.f64("v")) {
        s.advance(v)
    }
    Ok(())
}

pub async fn promote(p: &Platform) -> Result<usize, Error> {
    let count=p.database.system(|db|async move{
        let mut rows:Vec<_>=db.query(r#"SELECT sub_account_id, account_id, enrollment_id FROM engine.pending
          WHERE state = 0 AND run_at <= now()
          ORDER BY run_at LIMIT $1 FOR UPDATE SKIP LOCKED"#,params![5000]).await?.iter().map(|r|r.to_json()).collect();
        let held=frozen_steps(&db,&rows).await?;
        if !held.is_empty(){
            db.execute(r#"UPDATE engine.pending SET run_at = 'infinity', caused_at = coalesce(caused_at, run_at) WHERE sub_account_id = ANY ($1::uuid[]) AND state = 0 AND run_at <= now()"#,params![held.keys().cloned().collect::<Vec<_>>()]).await?;
            rows.retain(|r|!held.contains_key(r["sub_account_id"].as_str().unwrap_or_default()));
        }
        if rows.is_empty(){return Ok(0)}
        let vt=tags(p,places(&rows),false).await?;
        db.execute(r#"UPDATE engine.pending p SET state = 1, vt = u.vt, caused_at = coalesce(p.caused_at, p.run_at)
           FROM unnest($1::uuid[], $2::uuid[], $3::uuid[], $4::float8[]) AS u(sub, acc, enr, vt)
          WHERE p.sub_account_id = u.sub AND p.account_id = u.acc AND p.enrollment_id = u.enr"#,params![field(&rows,"sub_account_id"),field(&rows,"account_id"),field(&rows,"enrollment_id"),json!(vt)]).await?;
        Ok(rows.len())
    }).await?;
    wake(p, count);
    Ok(count)
}

fn places(rows: &[Value]) -> Vec<(&str, &str)> {
    rows.iter()
        .map(|r| {
            (
                r["sub_account_id"].as_str().unwrap_or_default(),
                r["account_id"].as_str().unwrap_or_default(),
            )
        })
        .collect()
}

fn wake(p: &Platform, n: usize) {
    let s = state(p);
    for _ in 0..n.min(4) {
        s.work.notify_one()
    }
}

pub async fn enrol(p: &Platform, events: &[OutboxEvent]) -> Result<usize, Error> {
    let business: Vec<_> = events
        .iter()
        .filter_map(|e| match (&e.body, &e.sub_account_id) {
            (EventBody::Business(b), Some(sub)) => Some((e, b, sub)),
            _ => None,
        })
        .collect();
    if business.is_empty() {
        return Ok(0);
    }
    let versions=system(p).await?.query(r#"WITH t AS MATERIALIZED (SELECT DISTINCT * FROM unnest($1::uuid[], $2::uuid[], $3::text[]) AS t(sub, account, type))
     SELECT v.id, v.workflow_id, t.sub AS sub_account_id, v.account_id, v.trigger_event, engine.start_step(v.definition) AS start
       FROM t JOIN engine.workflow_version v
         ON v.sub_account_id = t.sub AND v.trigger_event = t.type AND v.retired_at IS NULL AND v.account_id = t.account
     UNION ALL
     SELECT v.id, v.workflow_id, t.sub, v.account_id, v.trigger_event, engine.start_step(v.definition)
       FROM t JOIN engine.workflow_version v
         ON v.sub_account_id IS NULL AND v.account_id = t.account AND v.trigger_event = t.type AND v.retired_at IS NULL
      WHERE engine.publisher_reaches(v.account_id, v.publisher_user_id, t.sub)"#,params![column(&business,|(_,_,s)|json!(s)),column(&business,|(e,_,_)|json!(e.account_id)),column(&business,|(_,b,_)|json!(b.type_))]).await?;
    let mut registered: HashMap<_, Vec<_>> = HashMap::new();
    for row in versions {
        registered
            .entry((
                row.string("account_id"),
                row.string("sub_account_id"),
                row.string("trigger_event"),
            ))
            .or_default()
            .push(row);
    }
    let mut rows = Vec::new();
    for (e, b, sub) in business {
        let Some(list) = registered.get(&(e.account_id.clone(), sub.clone(), b.type_.clone()))
        else {
            continue;
        };
        let at = if is_uuid_v7(&e.event_id) {
            uuidv7_time(&e.event_id).unwrap_or(e.created_at)
        } else {
            e.created_at
        };
        for v in list {
            rows.push(json!({"day":&iso_ms(at)[..10],"sub_account_id":sub,"account_id":e.account_id,"event":e.event_id,"type":b.type_,
                "workflow":v.string("workflow_id"),"id":new_id(),"version":v.string("id"),"record":b.record_id,"start":v.i64("start"),"caused_at":iso_ms(e.created_at)}));
        }
    }
    if rows.is_empty() {
        return Ok(0);
    }
    let count=p.database.system(|db|async move{
        let keys=db.query(r#"INSERT INTO engine.enrollment_key (day, sub_account_id, account_id, event_id, workflow_id, enrollment_id)
       SELECT * FROM unnest($1::date[], $2::uuid[], $3::uuid[], $4::uuid[], $5::uuid[], $6::uuid[])
       ON CONFLICT DO NOTHING
       RETURNING enrollment_id"#,params![field(&rows,"day"),field(&rows,"sub_account_id"),field(&rows,"account_id"),field(&rows,"event"),field(&rows,"workflow"),field(&rows,"id")]).await?;
        let made:HashSet<_>=keys.into_iter().map(|r|r.string("enrollment_id")).collect();
        rows.retain(|r|made.contains(r["id"].as_str().unwrap_or_default()));
        if !rows.is_empty(){
            let vt=tags(p,places(&rows),true).await?;
            let col=|key:&str|field(&rows,key);
            db.execute(r#"INSERT INTO engine.pending (sub_account_id, account_id, enrollment_id, workflow_version_id, event_id, record_id,
                                    step, state, run_at, vt, caused_at)
         SELECT sub, acc, enr, ver, evt, rec, st, $9, now(), vt, caused
           FROM unnest($1::uuid[], $2::uuid[], $3::uuid[], $4::uuid[], $5::uuid[], $6::uuid[], $7::float8[], $8::smallint[], $10::timestamptz[])
                AS u(sub, acc, enr, ver, evt, rec, vt, st, caused)"#,params![col("sub_account_id"),col("account_id"),col("id"),col("version"),col("event"),col("record"),json!(vt),col("start"),1,col("caused_at")]).await?;
            db.execute(r#"INSERT INTO engine.enrollment (day, sub_account_id, account_id, id, workflow_id, workflow_version_id, record_id, event_id, started_by)
         SELECT (now() AT TIME ZONE 'UTC')::date, sub, acc, enr, wf, ver, rec, evt,
                jsonb_build_object('kind', 'trigger', 'eventId', evt, 'type', type)
           FROM unnest($1::uuid[], $2::uuid[], $3::uuid[], $4::uuid[], $5::uuid[], $6::uuid[], $7::uuid[], $8::text[])
                AS u(sub, acc, enr, wf, ver, rec, evt, type)"#,params![col("sub_account_id"),col("account_id"),col("id"),col("workflow"),col("version"),col("record"),col("event"),col("type")]).await?;
        }
        Ok(rows.len())
    }).await?;
    wake(p, count);
    Ok(count)
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use madops_base::Platform;
use madops_base::db::{Database, Db, Param};
use madops_base::error::Error;
use madops_base::indexmap::IndexMap;
use madops_base::json::iso_ms;
use madops_base::record::{
    AggregateOptions, FieldRef, FilterEnv, FilterEnvOptions, Place, Reader as Sight, aggregate_records, filter_env, index_type_of, resolve_field, rows, text,
};
use madops_base::shared::wall_clock::{add_days, date_of, start_of_day};
use madops_base::visibility::{RecordVisibility, sees_everything};

use crate::period::Span;

pub const ROLLUP_MIN: i64 = 100_000;
pub const TOTAL_DIM: &str = "";
const HOUR: i64 = 3_600_000;

fn all() -> RecordVisibility {
    sees_everything()
}

pub fn dim_of(env: &FilterEnv, field: &str) -> Option<String> {
    match resolve_field(env, field, "breakdowns").ok()? {
        FieldRef::Owner => Some("owner".into()),
        FieldRef::Typed { column, list } => (list.is_none() && !column.starts_with('(')).then(|| format!("typed:{field}")),
        FieldRef::Custom(def) => Some(format!("custom:{}:{}", def.id, index_type_of(&def.type_))),
        _ => None,
    }
}

enum FieldOf {
    Total,
    Field(String),
    Gone,
}

fn field_of(env: &FilterEnv, dim: &str) -> FieldOf {
    if dim == TOTAL_DIM {
        return FieldOf::Total;
    }
    if dim == "owner" {
        return FieldOf::Field("ownerId".into());
    }
    if let Some(field) = dim.strip_prefix("typed:") {
        return FieldOf::Field(field.to_owned());
    }
    let mut parts = dim.split(':');
    parts.next();
    let id = parts.next().unwrap_or("");
    let type_ = parts.next().unwrap_or("");
    match env.defs.iter().find(|d| d.id == id && d.deleted_at.is_none()) {
        Some(def) if index_type_of(&def.type_) == type_ => FieldOf::Field(def.key.clone()),
        _ => FieldOf::Gone,
    }
}

#[derive(Clone, Debug)]
pub struct RollupWant {
    pub place: Place,
    pub kind: String,
    pub zone: String,
    pub dims: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Counted {
    pub day: Option<String>,
    pub value: Option<String>,
    pub n: f64,
}

pub struct RollupRead {
    pub counts: IndexMap<String, Vec<Counted>>,
    pub rest: Vec<Span>,
}

fn days_from(first: &str, last: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut d = first.to_owned();
    while d.as_str() <= last {
        let next = add_days(&d, 1).into_string();
        out.push(d);
        d = next;
    }
    out
}

fn days_of_hour(hour: i64, zone: &str) -> Vec<String> {
    let first = date_of(hour, zone).into_string();
    let last = date_of(hour + HOUR - 1, zone).into_string();
    if first == last { vec![first] } else { vec![first, last] }
}

#[derive(Clone, Debug, Default)]
pub struct RollupState {
    pub since: HashMap<String, Option<String>>,
    pub built: HashMap<String, HashSet<String>>,
    pub marked: Vec<i64>,
}

pub async fn rollup_state(db: &Db, place: &Place, kind: &str, zone: &str) -> Result<RollupState, Error> {
    let base = [text(&place.sub_account_id), text(&place.account_id), text(kind), text(zone)];
    let kept = rows(db, "SELECT dim, since::text AS since FROM metric_rollup_dims WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND zone = $4", &base).await?;
    let built = rows(
        db,
        "SELECT dim, array_agg(day::text) AS days FROM metric_rollup_days WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND zone = $4 GROUP BY dim",
        &base,
    )
    .await?;
    let marks = rows(db, "SELECT DISTINCT hour FROM metric_rollup_marks WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3", &base[..3]).await?;
    Ok(RollupState {
        since: kept.iter().map(|k| (k.string("dim"), k.str("since"))).collect(),
        built: built
            .iter()
            .map(|b| (b.string("dim"), b.value("days").as_array().map(|d| d.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()))
            .collect(),
        marked: marks.iter().filter_map(|m| m.ms("hour")).collect(),
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn read_rollups(db: &Db, state: &RollupState, place: &Place, kind: &str, zone: &str, dims: &[String], span: Span, now: i64) -> Result<(RollupRead, bool), Error> {
    let today = date_of(now, zone).into_string();
    let mut rest: Vec<Span> = Vec::new();
    let mut first = date_of(span.from, zone).into_string();
    if start_of_day(&first, zone) < span.from {
        first = add_days(&first, 1).into_string();
    }
    let mut last = date_of(span.to - 1, zone).into_string();
    if start_of_day(&add_days(&last, 1), zone) > span.to {
        last = add_days(&last, -1).into_string();
    }
    if first > last {
        return Ok((RollupRead { counts: IndexMap::new(), rest: vec![span] }, false));
    }
    let first_at = start_of_day(&first, zone);
    let after_last = start_of_day(&add_days(&last, 1), zone);
    if span.from < first_at {
        rest.push(Span { from: span.from, to: first_at });
    }
    let holds = |dim: &str, day: &str| -> bool {
        match state.since.get(dim) {
            Some(Some(since)) => day < since.as_str() || state.built.get(dim).is_some_and(|b| b.contains(day)),
            _ => false,
        }
    };
    let mut marked: HashSet<String> = HashSet::new();
    for &hour in &state.marked {
        if hour > first_at - HOUR && hour < after_last {
            marked.extend(days_of_hour(hour, zone));
        }
    }
    let mut served: Vec<String> = Vec::new();
    let mut missing = false;
    let mut open: Option<i64> = None;
    for day in days_from(&first, &last) {
        let ok = !marked.contains(&day) && dims.iter().all(|dim| holds(dim, &day));
        if !ok && day <= today {
            missing = true;
        }
        if ok {
            if let Some(at) = open {
                rest.push(Span { from: at, to: start_of_day(&day, zone) });
            }
            open = None;
            served.push(day);
        } else if open.is_none() {
            open = Some(start_of_day(&day, zone));
        }
    }
    if let Some(at) = open {
        rest.push(Span { from: at, to: after_last });
    }
    if after_last < span.to {
        rest.push(Span { from: after_last, to: span.to });
    }
    let mut counts: IndexMap<String, Vec<Counted>> = dims.iter().map(|d| (d.clone(), Vec::new())).collect();
    let mut sinces: Vec<String> = dims.iter().map(|d| state.since.get(d).cloned().flatten().unwrap_or_default()).collect();
    sinces.sort();
    let earliest = sinces.first().cloned().unwrap_or_default();
    let counted: Vec<String> = served.into_iter().filter(|day| *day >= earliest).collect();
    if !counted.is_empty() {
        let found = rows(
            db,
            "SELECT dim, CASE WHEN dim = '' THEN day::text END AS day, value, sum(n) AS n FROM metric_rollups
        WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND zone = $4 AND dim = ANY ($5::text[]) AND day = ANY ($6::date[])
        GROUP BY 1, 2, 3",
            &[text(&place.sub_account_id), text(&place.account_id), text(kind), text(zone), Param::array(dims), Param::array(&counted)],
        )
        .await?;
        for f in found {
            if let Some(list) = counts.get_mut(&f.string("dim")) {
                list.push(Counted { day: f.str("day"), value: f.str("value"), n: f.str("n").map_or(0.0, |n| madops_base::shared::js::number(&n)) });
            }
        }
    }
    Ok((RollupRead { counts, rest }, missing))
}

pub struct Rollups {
    platform: Mutex<Option<Platform>>,
    queue: Mutex<IndexMap<String, RollupWant>>,
    running: AtomicBool,
    stopped: AtomicBool,
}

impl Rollups {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { platform: Mutex::new(None), queue: Mutex::new(IndexMap::new()), running: AtomicBool::new(false), stopped: AtomicBool::new(false) })
    }

    pub fn set(&self, platform: &Platform) {
        *self.platform.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(platform.clone());
    }

    pub fn want(self: &Arc<Self>, want: RollupWant) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        let key = format!("{}|{}|{}", want.place.sub_account_id, want.kind, want.zone);
        {
            let mut queue = self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let next = match queue.get(&key) {
                Some(held) => {
                    let mut dims = held.dims.clone();
                    for d in &want.dims {
                        if !dims.contains(d) {
                            dims.push(d.clone());
                        }
                    }
                    RollupWant { dims, ..want }
                }
                None => want,
            };
            queue.insert(key, next);
        }
        self.start();
    }

    fn start(self: &Arc<Self>) {
        if self.stopped.load(Ordering::SeqCst) || self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            me.drain().await;
            me.running.store(false, Ordering::SeqCst);
            if !me.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_empty() {
                me.start();
            }
        });
    }

    async fn drain(&self) {
        let Some(platform) = self.platform.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone() else { return };
        loop {
            if self.stopped.load(Ordering::SeqCst) {
                return;
            }
            let next = self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner).shift_remove_index(0);
            let Some((_, want)) = next else { return };
            if let Err(error) = build(&platform, &want, platform.now()).await {
                eprintln!("reporting rollups: building {} of {} failed: {error}", want.kind, want.place.sub_account_id);
            }
        }
    }

    pub async fn settle(&self) {
        while self.running.load(Ordering::SeqCst) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }
}

async fn build(platform: &Platform, want: &RollupWant, now: i64) -> Result<(), Error> {
    let client = Database::borrow(&platform.database.migrator).await?;
    let out = build_on(&client, want, now).await;
    if out.is_err() {
        let _ = client.batch("ROLLBACK").await;
    }
    out
}

async fn build_on(client: &Db, want: &RollupWant, now: i64) -> Result<(), Error> {
    let place = &want.place;
    let kind = want.kind.as_str();
    let zone = want.zone.as_str();
    let base = || vec![text(&place.sub_account_id), text(&place.account_id), text(kind)];
    let mut dims: Vec<String> = vec![TOTAL_DIM.to_owned()];
    for d in &want.dims {
        if !dims.contains(d) {
            dims.push(d.clone());
        }
    }
    client.begin("BEGIN").await?;
    let mut params = base();
    params.push(text(zone));
    params.push(Param::array(&dims));
    client
        .execute(
            "INSERT INTO metric_rollup_dims (sub_account_id, account_id, kind, zone, dim)
         SELECT $1, $2, $3, $4, d FROM unnest($5::text[]) d
       ON CONFLICT (sub_account_id, account_id, kind, zone, dim) DO UPDATE SET wanted_at = now() WHERE metric_rollup_dims.wanted_at < now() - interval '1 day'",
            &params,
        )
        .await?;
    client.batch("COMMIT").await?;

    client.begin("BEGIN ISOLATION LEVEL REPEATABLE READ").await?;
    let locked = rows(client, "SELECT pg_try_advisory_xact_lock(hashtextextended('metric_rollups:' || $1 || ':' || $2, 0)) AS ok", &[text(&place.sub_account_id), text(kind)]).await?;
    if locked.first().and_then(|r| r.bool("ok")) != Some(true) {
        client.batch("ROLLBACK").await?;
        return Ok(());
    }
    client.execute("DELETE FROM metric_rollup_dims WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND wanted_at < now() - interval '30 days'", &base()).await?;
    let marks = rows(client, "SELECT id::text AS id, hour FROM metric_rollup_marks WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3", &base()).await?;
    let kept = rows(client, "SELECT zone, dim FROM metric_rollup_dims WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3", &base()).await?;
    let bounds = rows(
        client,
        "SELECT min(created_at) AS first, max(created_at) AS last FROM records WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND deleted_at IS NULL",
        &base(),
    )
    .await?;
    let everyone = all();
    let env = filter_env(client, place, kind, Sight::Visibility(&everyone), FilterEnvOptions { linked: Some(false), list: None }).await?;
    let mut zones: Vec<String> = Vec::new();
    for k in &kept {
        let z = k.string("zone");
        if !zones.contains(&z) {
            zones.push(z);
        }
    }
    for z in &zones {
        let today = date_of(now, z).into_string();
        let first_at = bounds.first().and_then(|b| b.ms("first"));
        let since = first_at.map_or_else(|| today.clone(), |at| date_of(at, z).into_string());
        let last_at = bounds.first().and_then(|b| b.ms("last"));
        let last = match last_at {
            Some(at) if date_of(at, z).as_str() >= today.as_str() => date_of(at, z).into_string(),
            _ => today.clone(),
        };
        let days = days_from(if since < today { &since } else { &today }, &last);
        let in_range: HashSet<&String> = days.iter().collect();
        let mut marked: BTreeSet<String> = BTreeSet::new();
        for m in &marks {
            if let Some(hour) = m.ms("hour") {
                marked.extend(days_of_hour(hour, z));
            }
        }
        for k in kept.iter().filter(|k| k.string("zone") == *z) {
            let dim = k.string("dim");
            let field = match field_of(&env, &dim) {
                FieldOf::Gone => continue,
                FieldOf::Total => None,
                FieldOf::Field(f) => Some(f),
            };
            let mut p = base();
            p.push(text(z));
            p.push(text(&dim));
            let have: HashSet<String> = rows(client, "SELECT day::text AS day FROM metric_rollup_days WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND zone = $4 AND dim = $5", &p)
                .await?
                .iter()
                .map(|r| r.string("day"))
                .collect();
            let mut due: BTreeSet<String> = days.iter().filter(|d| !have.contains(*d)).cloned().collect();
            for d in &marked {
                if have.contains(d) || in_range.contains(d) {
                    due.insert(d.clone());
                }
            }
            if !due.is_empty() {
                let sorted: Vec<String> = due.iter().cloned().collect();
                let first = sorted.first().cloned().unwrap_or_default();
                let last_due = sorted.last().cloned().unwrap_or_default();
                let ask = AggregateOptions {
                    created_from: Some(iso_ms(start_of_day(&first, z))),
                    created_to: Some(iso_ms(start_of_day(&add_days(&last_due, 1), z))),
                    day_in: Some(z.clone()),
                    group_by: field.iter().cloned().collect(),
                    ..AggregateOptions::default()
                };
                let (groups, _) = aggregate_records(client, &env, &everyone, &ask).await?;
                let counted: Vec<_> = groups.iter().filter(|g| g.day.as_ref().is_some_and(|d| due.contains(d)) && g.count > 0).collect();
                let mut q = p.clone();
                q.push(Param::array(&sorted));
                client.execute("DELETE FROM metric_rollup_days WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND zone = $4 AND dim = $5 AND day = ANY ($6::date[])", &q).await?;
                client
                    .execute(
                        "INSERT INTO metric_rollup_days (sub_account_id, account_id, kind, zone, dim, day) SELECT $1, $2, $3, $4, $5, d FROM unnest($6::date[]) d",
                        &q,
                    )
                    .await?;
                let mut r = p.clone();
                r.push(Param::array(&counted.iter().map(|g| g.day.clone().unwrap_or_default()).collect::<Vec<_>>()));
                r.push(Param::from_value(&serde_json::Value::Array(counted.iter().map(|g| g.keys.first().cloned().flatten().map_or(serde_json::Value::Null, serde_json::Value::String)).collect())));
                r.push(Param::array(&counted.iter().map(|g| g.count.to_string()).collect::<Vec<_>>()));
                client
                    .execute(
                        "INSERT INTO metric_rollups (sub_account_id, account_id, kind, zone, dim, day, value, n)
               SELECT $1, $2, $3, $4, $5, d, v, n FROM unnest($6::date[], $7::text[], $8::bigint[]) AS x(d, v, n)",
                        &r,
                    )
                    .await?;
            }
            let mut s = p.clone();
            s.push(text(days.first().unwrap_or(&today)));
            client
                .execute(
                    "UPDATE metric_rollup_dims SET since = $6::date WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND zone = $4 AND dim = $5 AND since IS DISTINCT FROM $6::date",
                    &s,
                )
                .await?;
        }
    }
    let ids: Vec<String> = marks.iter().map(|m| m.string("id")).collect();
    client
        .execute("DELETE FROM metric_rollup_marks WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::bigint[])", &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)])
        .await?;
    client.batch("COMMIT").await?;
    Ok(())
}

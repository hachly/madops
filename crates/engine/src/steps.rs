// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use crate::{
    Engine,
    definition::{Step, Template},
    lock, log,
    queue::{column, field, frozen_steps, tags},
    state, system,
    versions::{Version, versions},
};
use futures::stream::{self, StreamExt};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::indexmap::IndexMap;
use madops_base::js::date_parse;
use madops_base::json::stringify;
use madops_base::runtime::{BatchCall, BeforeRelease, CallOptions};
use madops_base::seams::engine::{STEP_CONTROL, STEP_TRIES, WORKFLOW_CONTACT_COPY, backoff, step_control};
use madops_base::tenant::{
    Principal, PrincipalKind, StartedOn, TenantContext, WorkflowContactCopy,
};
use madops_base::tool::Surface;
use madops_base::{Platform, params, z};
use serde_json::{Value, json};
use madops_base::json::text_of as text;

#[derive(Default)]
pub struct Active {
    sending: HashMap<String, usize>,
    last: Option<Instant>,
}

struct Batch {
    engine: Arc<Engine>,
    places: HashSet<String>,
}

impl Drop for Batch {
    fn drop(&mut self) {
        if self.places.is_empty() {
            return;
        }
        let mut active = lock(&self.engine.active);
        active.last = Some(Instant::now());
        for sub in &self.places {
            release(&mut active.sending, sub);
        }
    }
}

fn release(counts: &mut HashMap<String, usize>, sub: &str) {
    if let Some(count) = counts.get_mut(sub) {
        *count -= 1;
        if *count == 0 {
            counts.remove(sub);
        }
    }
}

struct Item {
    row: Value,
    version: Arc<Version>,
    index: usize,
    tenant: TenantContext,
    vt: Option<f64>,
    until: Option<Instant>,
}

impl Item {
    fn str(&self, k: &str) -> &str {
        self.row[k].as_str().unwrap_or_default()
    }
    fn sub(&self) -> &str {
        self.str("sub_account_id")
    }
    fn step(&self) -> &Step {
        &self.version.program.steps[self.index]
    }
    fn alone(&self) -> bool {
        self.step().definition["alone"] == true
    }
    fn message(&self) -> bool {
        self.step().definition["contract"]["kind"] == "send"
    }
    fn template(&self) -> Template<'_> {
        Template {
            enrollment: self.str("enrollment_id"),
            record: self.row["record_id"].as_str(),
            event: self.row["event_id"].as_str(),
            workflow: &self.version.workflow,
            outputs: &self.row["outputs"],
        }
    }

    fn advance(&self, now: i64, data: Option<&Value>) -> Result<Value, Value> {
        static CONTROL: LazyLock<z::Schema> = LazyLock::new(step_control);
        let step = self.step();
        let def = &step.definition;
        let wait = def["kind"] == "wait";
        let control = data
            .and_then(|d| d.get(STEP_CONTROL))
            .and_then(|v| CONTROL.parse(v).ok())
            .unwrap_or_default();
        let branch = control["branch"].as_str();
        let skipped = control["skipped"]["reason"].as_str();
        let mut next = step.next;
        if control["end"] == true {
            next = None;
        } else if let Some(id) = control["goto"].as_str() {
            next=Some(*self.version.program.indices.get(id).ok_or_else(||json!({"code":"no_step","message":format!("The step's tool named a step this version does not have ({id}).")}))?);
        } else if let Some(branches) = &step.branches {
            if branch.is_none() && skipped.is_some() {
                next = None
            } else if let Some(to) = branch.and_then(|b| branches.get(b)) {
                next = *to
            } else {
                let who = def["tool"].as_str().unwrap_or("The step");
                let names = branches.keys().cloned().collect::<Vec<_>>().join(", ");
                return Err(
                    json!({"code":"no_branch","message":format!("{who} did not name one of the step's branches ({names}).")}),
                );
            }
        }
        let timer = wait && next.is_some();
        let delay = if !timer {
            0.0
        } else if let Some(s) = def["seconds"].as_f64() {
            s
        } else {
            let value = self.template().render(&def["until"]);
            let Some(at) = value.as_str().and_then(date_parse) else {
                let until = js_text(&value);
                return Err(
                    json!({"code":"invalid_wait","message":format!("The wait's time \"{until}\" is not a date and time.")}),
                );
            };
            (at - now).max(0) as f64 / 1000.0
        };
        let kept = self
            .until
            .filter(|_| !timer && next.is_some())
            .and_then(|until| until.checked_duration_since(Instant::now()));
        let delay = kept.map_or(delay, |left| left.as_secs_f64() + 1.0);
        let mut output = data.cloned().unwrap_or_default();
        if let Some(o) = output.as_object_mut() {
            o.shift_remove(STEP_CONTROL);
        }
        let mut detail = Value::Null;
        if let Some(b) = branch {
            detail["branch"] = json!(b)
        }
        if let Some(s) = skipped {
            detail["reason"] = json!(s)
        }
        if !output.is_null() && stringify(&output).encode_utf16().count() <= 4096 {
            detail["output"] = output.clone()
        }
        let save = if step.keeps_output && data.is_some() {
            json!({(step.id.clone()):output})
        } else {
            Value::Null
        };
        Ok(
            json!({"advance":true,"kind":if wait{3}else{1},"outcome":if skipped.is_some(){7}else{1},"detail":detail,"next":next,"state":if timer||kept.is_some(){0}else{1},"delay":delay,"vt":self.vt,"db":self.row["db_now"],"save":save}),
        )
    }

    async fn complete(&self, db: &Db, next: &Value) -> Result<bool, Error> {
        let row = db
            .query_opt(
                "SELECT engine.step_complete($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) AS ok",
                params![
                    self.str("enrollment_id"),
                    self.str("fence"),
                    &next["kind"],
                    &next["outcome"],
                    &next["detail"],
                    &next["next"],
                    &next["state"],
                    &next["delay"],
                    self.vt,
                    self.str("db_now"),
                    &next["save"]
                ],
            )
            .await?;
        Ok(row.and_then(|r| r.bool("ok")) == Some(true))
    }

    fn retry(&self, now: i64, error: ToolError) -> Value {
        let attempts = self.row["attempts"].as_i64().unwrap_or_default();
        let mut detail = json!({"code":error.code,"message":error.message});
        if let Some(a) = &error.approval {
            detail["approvalId"] = json!(a.id)
        }
        let delay = backoff(attempts, error.retry_after_seconds.map(|n| n as f64));
        if error.waits_for.is_some()
            || error.code == ErrorCode::ApprovalRequired && error.approval.is_some()
        {
            if let Some(w) = error.waits_for {
                detail["waitsFor"] = json!(w)
            }
        } else if let Some(outside) = error.stopped_outside {
            let why = outside
                .never
                .map(|n| format!(" ({})", n.strip_suffix('.').unwrap_or(&n)))
                .unwrap_or_default();
            return stop(
                json!({"code":error.code,"message":format!("This step may have run once{why}: it stopped part-way, so it was not run again. Check whether it took effect, then retry it or remove the Enrollment. A retry runs it again once its first try's time is up (within a day)."),"mayHaveRun":true}),
            );
        } else if matches!(
            error.code,
            ErrorCode::Forbidden | ErrorCode::NotFound | ErrorCode::InvalidInput
        ) {
            if let Ok(mut next) = self.advance(now, None) {
                next["kind"] = json!(if self.step().definition["kind"] == "send" {
                    2
                } else {
                    1
                });
                next["outcome"] = json!(7);
                next["detail"] = json!({"reason":error.message,"error":detail});
                return next;
            }
            return stop(detail);
        } else if attempts >= STEP_TRIES
            || matches!(
                error.code,
                ErrorCode::ApprovalRequired
                    | ErrorCode::ClosedToSurface
                    | ErrorCode::UnknownTool
                    | ErrorCode::OperationConflict
                    | ErrorCode::Unauthenticated
            )
        {
            return stop(detail);
        }
        json!({"advance":false,"delay":delay,"unmark":false,"stop":false,"error":detail})
    }
}

fn js_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(|v| {
                if v.is_null() {
                    String::new()
                } else {
                    js_text(v)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
        _ => stringify(v),
    }
}

fn stop(error: Value) -> Value {
    json!({"advance":false,"delay":0,"unmark":false,"stop":true,"error":error})
}

type Settlement = (Arc<Item>, Value);

async fn settle(p: &Platform, mut rows: Vec<Settlement>) -> Result<(), Error> {
    if rows.is_empty() {
        return Ok(());
    }
    rows.sort_by(|(a, _), (b, _)| {
        (a.sub(), a.str("enrollment_id")).cmp(&(b.sub(), b.str("enrollment_id")))
    });
    let claim = |key: &str| column(&rows, |(i, _)| i.row[key].clone());
    let result = |key: &str| column(&rows, |(_, r)| r[key].clone());
    let blank = column(&rows, |_| Value::Null);
    system(p).await?.query(r#"SELECT engine.settle_all($1::uuid[], $2::uuid[], $3::uuid[], $4::bigint[], $5::boolean[], $6::smallint[], $7::smallint[], $8::jsonb[],
               $9::smallint[], $10::smallint[], $11::float8[], $12::float8[], $13::timestamptz[], $14::jsonb[], $15::text[], $16::text[],
               $17::smallint[], $18::timestamptz[], $19::boolean[], $20::boolean[], $21::jsonb[]) AS ok"#,params![claim("sub_account_id"),claim("account_id"),claim("enrollment_id"),claim("fence"),result("advance"),result("kind"),result("outcome"),result("detail"),
        result("next"),result("state"),result("delay"),result("vt"),result("db"),result("save"),blank.clone(),blank,claim("step"),claim("send_started_at"),result("unmark"),result("stop"),result("error")]).await?;
    Ok(())
}

#[derive(Default)]
enum Finished {
    #[default]
    Pending,
    Completed,
    Fenced,
    Problem(Value),
}

fn before(p: Platform, item: Arc<Item>, out: Arc<Mutex<Finished>>) -> BeforeRelease {
    Arc::new(move |db, data, _| {
        let item = item.clone();
        let out = out.clone();
        let p = p.clone();
        Box::pin(async move {
            let copy =
                item.tenant.workflow_contact_copy.is_some() && item.tenant.sub_account_id.is_none();
            if copy
                && db
                    .query_opt(
                        "SELECT tenancy.enter_sub_account($1::uuid) AS entered",
                        params![item.sub()],
                    )
                    .await?
                    .and_then(|r| r.bool("entered"))
                    != Some(true)
            {
                return Err(Error::other(
                    "The originating business is no longer available for this workflow step.",
                ));
            }
            let next = item.advance(p.now(), Some(&data)).map_err(|problem| {
                let error = ToolError::internal(problem["message"].as_str().unwrap_or_default());
                *lock(&out) = Finished::Problem(problem);
                error
            })?;
            let done = item.complete(&db, &next).await?;
            if copy {
                db.query("SELECT tenancy.leave_sub_account()", &[]).await?;
            }
            if !done {
                *lock(&out) = Finished::Fenced;
                return Err(ToolError::internal("a later claim raised the fence").into());
            }
            *lock(&out) = Finished::Completed;
            Ok(())
        })
    })
}

async fn call(p: &Platform, group: Vec<Arc<Item>>) -> Result<Vec<Settlement>, Error> {
    let first = &group[0];
    let mut status = Vec::new();
    let mut batch = Vec::new();
    for item in &group {
        let def = &item.step().definition;
        let out = Arc::new(Mutex::new(Finished::Pending));
        batch.push(BatchCall {
            name: def["tool"].as_str().unwrap_or_default().into(),
            input: item.template().render(&def["input"]),
            operation_id: Some(json!(format!(
                "wf.{}.{}",
                item.str("enrollment_id"),
                item.row["seq"]
            ))),
            approval_id: item.row["approval_id"].as_str().map(String::from),
            caused_at: item.tenant.caused_at.clone(),
            before_release: Some(before(p.clone(), item.clone(), out.clone())),
            ..Default::default()
        });
        status.push(out);
    }
    let answers = if first.alone() {
        let one = batch.remove(0);
        let mut options = CallOptions::new(first.tenant.clone(), Surface::Workflow);
        options.operation_id = one.operation_id;
        options.approval_id = one.approval_id;
        options.before_release = one.before_release;
        vec![p.runtime().run(&one.name, one.input, options).await]
    } else {
        p.runtime()
            .run_batch(batch, &first.tenant, Surface::Workflow)
            .await?
    };
    let mut done = Vec::new();
    for (n, item) in group.into_iter().enumerate() {
        let result = answers
            .get(n)
            .cloned()
            .map(|r| r.into_result())
            .unwrap_or_else(|| Err(ToolError::internal("No result.")));
        let how = std::mem::take(&mut *lock(&status[n]));
        let outcome = match (result, how) {
            (Ok(_), Finished::Completed) | (Err(_), Finished::Fenced) => continue,
            (Err(_), Finished::Problem(e)) => stop(e),
            (Err(e), _) => item.retry(p.now(), e),
            (Ok(data), _) => item.advance(p.now(), Some(&data)).unwrap_or_else(stop),
        };
        done.push((item, outcome));
    }
    Ok(done)
}

async fn items(p: &Platform, mut rows: Vec<Value>, batch: &mut Batch) -> Result<Vec<Item>, Error> {
    let held = frozen_steps(&system(p).await?, &rows).await?;
    if !held.is_empty() {
        let parked: Vec<_> = rows
            .iter()
            .filter(|r| held.contains_key(text(r, "sub_account_id")))
            .cloned()
            .collect();
        system(p).await?.execute(r#"UPDATE engine.pending p
          SET state = 0, run_at = 'infinity', caused_at = coalesce(p.caused_at, p.run_at), fence = p.fence + 1, lease_until = '-infinity', lease_owner = NULL, attempts = greatest(p.attempts - 1, 0)
         FROM unnest($1::uuid[], $2::uuid[], $3::uuid[], $4::bigint[]) AS u(sub, acc, enr, fence)
        WHERE p.sub_account_id = u.sub AND p.account_id = u.acc AND p.enrollment_id = u.enr AND p.fence = u.fence AND p.state = 1"#,params![field(&parked,"sub_account_id"),field(&parked,"account_id"),field(&parked,"enrollment_id"),field(&parked,"fence")]).await?;
        system(p).await?.execute(r#"UPDATE engine.pending SET run_at = 'infinity', caused_at = coalesce(caused_at, run_at) WHERE sub_account_id = ANY ($1::uuid[]) AND state = 0 AND run_at <= now()"#,params![held.keys().cloned().collect::<Vec<_>>()]).await?;
        rows.retain(|r| !held.contains_key(text(r, "sub_account_id")));
    }
    for r in &rows {
        if let Some(v) = r["vt"].as_f64() {
            batch.engine.advance(v)
        }
    }
    let versions = versions(p);
    let loaded = versions
        .load(
            rows.iter()
                .map(|r| (text(r, "workflow_version_id").to_string(), text(r, "account_id").to_string()))
                .collect(),
        )
        .await?;
    let mut accounts: HashMap<String, HashSet<String>> = HashMap::new();
    for v in loaded.values() {
        accounts
            .entry(v.account.clone())
            .or_default()
            .insert(v.workflow.clone());
    }
    let mut current = HashMap::new();
    for (account, ids) in accounts {
        let newest = versions
            .refresh(&account, ids.into_iter().collect())
            .await?;
        current.insert(account, newest);
    }
    let latest = |v: &Arc<Version>| {
        current
            .get(&v.account)
            .and_then(|all| all.get(&v.workflow))
            .unwrap_or(v)
            .clone()
    };
    let mut asked = IndexMap::new();
    for r in &rows {
        if let Some(v) = loaded.get(text(r, "workflow_version_id"))
            && let Some(user) = latest(v).user.as_ref()
        {
            asked.insert(
                (user.clone(), text(r, "sub_account_id").to_string()),
                v.account.clone(),
            );
        }
    }
    let mut reaches = HashSet::new();
    if !asked.is_empty() {
        let list: Vec<_> = asked.into_iter().collect();
        for r in system(p).await?.query(r#"SELECT u.user_id, u.sub FROM unnest($1::uuid[], $2::uuid[], $3::uuid[]) AS u(account, user_id, sub)
        WHERE engine.publisher_reaches(u.account, u.user_id, u.sub)"#,params![column(&list,|t|json!(t.1)),column(&list,|t|json!(t.0.0)),column(&list,|t|json!(t.0.1))]).await?{
            reaches.insert((r.string("user_id"),r.string("sub")));
        }
    }
    let mut items = Vec::new();
    let mut roles = HashMap::new();
    for row in rows {
        let Some(version) = loaded.get(text(&row, "workflow_version_id")).cloned() else {
            continue;
        };
        let index = row["step"].as_u64().unwrap_or_default() as usize;
        let Some(step) = version.program.steps.get(index) else {
            continue;
        };
        let newest = latest(&version);
        let sub = text(&row, "sub_account_id");
        let mut principal = if step.agent.is_some() {
            Principal::new(
                PrincipalKind::WorkflowAiStep,
                format!("{}/{}", version.workflow, step.id),
            )
        } else {
            Principal::new(PrincipalKind::Workflow, &version.workflow)
        };
        principal.on_behalf_of = newest
            .user
            .clone()
            .filter(|u| reaches.contains(&(u.clone(), sub.into())));
        let started = (principal.kind == PrincipalKind::WorkflowAiStep || version.grant.is_some())
            .then(|| row["record_id"].as_str())
            .flatten()
            .map(|id| StartedOn {
                record_id: id.to_string(),
                at: text(&row, "enrolled_at").into(),
            });
        let def = &step.definition;
        let target = if def["kind"] == "tool"
            && def["tool"] == WORKFLOW_CONTACT_COPY
            && version.sub.is_none()
        {
            def["input"]["toSubAccountId"].as_str()
        } else {
            None
        };
        let copy = target.map(|to| WorkflowContactCopy {
            enrollment_id: text(&row, "enrollment_id").into(),
            step_id: step.id.clone(),
            source_business_id: sub.into(),
            destination_business_id: to.into(),
        });
        let place = if copy.is_some() && principal.on_behalf_of.is_some() {
            None
        } else {
            Some(sub.to_string())
        };
        let key = (sub.to_string(), stringify(&json!(newest.role)));
        let perm = if def["kind"] != "tool" {
            1
        } else if let Some(v) = roles.get(&key) {
            *v
        } else {
            let v = newest.permission_version(p, Some(sub.into())).await?;
            roles.insert(key, v);
            v
        };
        let mut tenant = TenantContext::new(text(&row, "account_id"), place, principal, perm);
        tenant.caused_at = row["caused_at"].as_str().map(String::from);
        tenant.started_on = started;
        tenant.workflow_contact_copy = copy;
        if def["contract"]["kind"] == "send" && batch.places.insert(sub.into()) {
            *lock(&batch.engine.active)
                .sending
                .entry(sub.into())
                .or_default() += 1;
        }
        items.push(Item {
            row,
            version,
            index,
            tenant,
            vt: None,
            until: None,
        });
    }
    let continues = |i: &Item| {
        i.step().definition["kind"] != "wait"
            && (i.step().next.is_some() || i.step().branches.is_some())
    };
    let mut clocks = tags(
        p,
        items
            .iter()
            .filter(|i| continues(i))
            .map(|i| (i.sub(), i.str("account_id")))
            .collect(),
        false,
    )
    .await?
    .into_iter();
    for i in &mut items {
        if continues(i) {
            i.vt = clocks.next()
        }
    }
    Ok(items)
}

async fn groups(p: &Platform, mut calls: Vec<Arc<Item>>) -> Result<Vec<Vec<Arc<Item>>>, Error> {
    let records: Vec<_> = calls
        .iter()
        .filter(|i| !i.row["record_id"].is_null())
        .collect();
    let mut kinds = HashMap::new();
    if !records.is_empty() {
        let col = |k: &str| column(&records, |i| i.row[k].clone());
        for r in system(p).await?.query(r#"SELECT r.id::text AS id, r.kind FROM unnest($1::uuid[], $2::uuid[], $3::uuid[]) AS u(sub_account_id, account_id, id)
         JOIN public.records r ON r.sub_account_id = u.sub_account_id AND r.account_id = u.account_id AND r.id = u.id"#,params![col("sub_account_id"),col("account_id"),col("record_id")]).await?{
            kinds.insert(r.string("id"),r.string("kind"));
        }
    }
    calls.sort_by_cached_key(|i| {
        let id = i.str("record_id");
        let rank = match kinds.get(id).map(String::as_str) {
            _ if id.is_empty() => -1,
            Some("company") => 0,
            Some("contact") => 1,
            _ => 2,
        };
        (rank, id.to_string(), i.str("enrollment_id").to_string())
    });
    let mut groups: Vec<Vec<Arc<Item>>> = Vec::new();
    let mut last: HashMap<String, usize> = HashMap::new();
    for item in calls {
        if item.alone() {
            groups.push(vec![item]);
            continue;
        }
        let t = &item.tenant;
        let key = stringify(&json!([
            t.account_id,
            item.sub(),
            t.principal,
            t.permission_version,
            t.started_on.as_ref().map(|r| &r.record_id),
            item.str("workflow_version_id"),
            item.index
        ]));
        let limit = if item.message() { 4 } else { 25 };
        if let Some(&n) = last.get(&key)
            && groups[n].len() < limit
        {
            groups[n].push(item)
        } else {
            last.insert(key, groups.len());
            groups.push(vec![item]);
        }
    }
    Ok(groups)
}

fn at_once(_p: &Platform, item: &Item) -> Option<Value> {
    let def = &item.step().definition;
    #[cfg(feature = "harness")]
    if let Some(problem) = crate::hooks::contract(_p, &def["contract"]) {
        return Some(stop(problem));
    }
    match def["kind"].as_str() {
        Some("wait") => Some(item.advance(_p.now(), None).unwrap_or_else(stop)),
        Some("send") => Some(stop(
            json!({"code":"no_provider","message":"No provider is set up for this channel."}),
        )),
        _ => None,
    }
}

async fn alone(p: Platform, item: Arc<Item>, _held: impl Send) {
    let result = match call(&p, vec![item.clone()]).await {
        Ok(rows) => rows,
        Err(e) => {
            log(
                &p,
                "step_failed",
                json!({"enrollment":item.str("enrollment_id"),"msg":e.to_string()}),
            );
            vec![(
                item.clone(),
                item.retry(
                    p.now(),
                    ToolError::internal("The engine could not run this step."),
                ),
            )]
        }
    };
    if let Err(e) = settle(&p, result).await {
        log(
            &p,
            "alone_settle_error",
            json!({"enrollment":item.str("enrollment_id"),"msg":e.to_string()}),
        );
    }
}

const CLAIMED: &str = "p.sub_account_id, p.account_id, p.enrollment_id, p.workflow_version_id, p.event_id, p.record_id,
                 p.step, p.seq, p.outputs, p.vt, p.fence::text AS fence, p.attempts, p.send_state, p.send_started_at, p.send_quarantine_s,
                 p.last_error ->> 'approvalId' AS approval_id, now() AS db_now, p.lease_until, p.enrolled_at, p.caused_at";

pub async fn run_now(
    p: &Platform,
    (sub, account, enrollment): (&str, &str, &str),
    until: Instant,
    held: Arc<dyn Send + Sync>,
) -> Result<bool, Error> {
    let (mut kept, mut caused) = (None::<i64>, None::<String>);
    let cut = until - Duration::from_secs(1);
    loop {
        let on_time = Instant::now() < cut;
        let row = if on_time {
            system(p).await?.query_opt(&format!(r#"UPDATE engine.pending p
          SET state = 1, vt = coalesce(p.vt, 0), caused_at = coalesce(p.caused_at, $6::timestamptz, p.run_at), fence = p.fence + 1,
              lease_until = now() + make_interval(secs => $3), lease_owner = $4, attempts = least(p.attempts + 1, 32000), claim_quarantine_s = $5
        WHERE p.sub_account_id = $1 AND p.account_id = $8 AND p.enrollment_id = $2 AND p.last_error IS NULL
          AND ((p.state = 0 AND (p.run_at <= now() OR p.fence = $7::bigint)) OR (p.state = 1 AND p.lease_until < now()))
       RETURNING {CLAIMED}"#),params![sub,enrollment,30,crate::worker_id(p,"engine"),56,caused.as_deref(),kept,account]).await?
        } else {
            None
        };
        let Some(row) = row else {
            let left = system(p).await?.query_opt("SELECT last_error IS NULL AND state <> 3 AS going, least(greatest(extract(epoch FROM run_at - now()), 0), 60)::float8 AS due_in FROM engine.pending WHERE sub_account_id = $1 AND account_id = $2 AND enrollment_id = $3",params![sub,account,enrollment]).await?;
            match left {
                None => return Ok(true),
                Some(left) if on_time && left.bool("going") == Some(true) => {
                    let due = kept.map_or(Duration::ZERO, |_| Duration::from_secs_f64(left.f64("due_in").unwrap_or_default()));
                    if Instant::now() + due >= cut {
                        return Ok(false);
                    }
                    tokio::time::sleep(due.max(Duration::from_millis(100))).await;
                    continue;
                }
                Some(_) => return Ok(false),
            }
        };
        let row = row.to_json();
        caused = row["caused_at"].as_str().map(String::from);
        let fence = text(&row, "fence").parse::<i64>().ok();
        let mut batch = Batch {
            engine: state(p),
            places: HashSet::new(),
        };
        let Some(mut item) = items(p, vec![row], &mut batch).await?.pop() else {
            continue;
        };
        if item.alone() && Instant::now() + Duration::from_secs(2) > cut {
            settle(p, vec![(Arc::new(item), json!({"advance":false,"delay":0,"unmark":false,"stop":false,"error":null}))]).await?;
            return Ok(false);
        }
        item.until = Some(until);
        kept = fence
            .filter(|_| item.step().definition["kind"] != "wait")
            .map(|n| n + 1);
        let item = Arc::new(item);
        let (p, held) = (p.clone(), held.clone());
        let step = tokio::spawn(madops_base::outside::cut_at(Some(cut), async move {
            match at_once(&p, &item) {
                Some(done) => settle(&p, vec![(item, done)]).await,
                None => {
                    alone(p, item, (batch, held)).await;
                    Ok(())
                }
            }
        }));
        if let Ok(done) = tokio::time::timeout_at(until.into(), step).await {
            done.map_err(|e| Error::other(e.to_string()))??;
        }
    }
}

pub async fn run(p: &Platform) -> Result<usize, Error> {
    let engine = state(p);
    let (size, excluded) = {
        let active = lock(&engine.active);
        let small = active.sending.is_empty()
            && active
                .last
                .is_some_and(|at| at.elapsed().as_millis() < 1000);
        let excluded = active
            .sending
            .keys()
            .cloned()
            .chain(engine.alone.full())
            .collect::<Vec<_>>();
        (if small { 12 } else { 100 }, excluded)
    };
    let rows=system(p).await?.query(&format!(r#"WITH c AS (
         SELECT sub_account_id, account_id, enrollment_id FROM engine.pending
          WHERE state = 1 AND lease_until < now() AND sub_account_id <> ALL($5::uuid[])
          ORDER BY vt LIMIT $1 FOR UPDATE SKIP LOCKED)
       UPDATE engine.pending p
          SET fence = p.fence + 1, lease_until = now() + make_interval(secs => $2), lease_owner = $3,
              attempts = least(p.attempts + 1, 32000), claim_quarantine_s = $4
         FROM c
        WHERE p.sub_account_id = c.sub_account_id AND p.account_id = c.account_id AND p.enrollment_id = c.enrollment_id
       RETURNING {CLAIMED}"#),params![size,30,crate::worker_id(p,"engine"),56,excluded]).await?;
    let count = rows.len();
    if count == 0 {
        return Ok(0);
    }
    let mut batch = Batch {
        engine: engine.clone(),
        places: HashSet::new(),
    };
    let rows = rows.iter().map(|r| r.to_json()).collect();
    let mut results = Vec::new();
    let mut calls = Vec::new();
    for item in items(p, rows, &mut batch).await? {
        let item = Arc::new(item);
        match at_once(p, &item) {
            Some(done) => results.push((item, done)),
            None => calls.push(item),
        }
    }
    let mut tasks = Vec::new();
    let mut back = Vec::new();
    for group in groups(p, calls).await? {
        if group.len() != 1 || !group[0].alone() {
            tasks.push(call(p, group));
            continue;
        }
        let item = group[0].clone();
        match engine.alone.enter(item.sub()) {
            Some(lane) => drop(tokio::spawn(alone(p.clone(), item, lane))),
            None => {
                let full = engine.alone.full().iter().any(|sub| sub == item.sub());
                back.push((item, if full { 0 } else { 1 }))
            }
        }
    }
    if !back.is_empty() {
        let col = |k: &str| column(&back, |(i, _)| i.row[k].clone());
        system(p).await?.execute(r#"UPDATE engine.pending p
          SET state = CASE WHEN p.state = 3 THEN 3 ELSE 0 END, held_from = CASE WHEN p.state = 3 THEN 0 END,
              run_at = now() + make_interval(secs => u.seconds), vt = NULL, fence = p.fence + 1, lease_until = '-infinity', lease_owner = NULL,
              attempts = greatest(p.attempts - 1, 0)
         FROM unnest($1::uuid[], $2::uuid[], $3::uuid[], $4::bigint[], $5::float8[]) AS u(sub, acc, enr, fence, seconds)
        WHERE p.sub_account_id = u.sub AND p.account_id = u.acc AND p.enrollment_id = u.enr AND p.fence = u.fence
          AND (p.state = 1 OR (p.state = 3 AND p.held_from = 1 AND p.lease_until > '-infinity'))"#,params![col("sub_account_id"),col("account_id"),col("enrollment_id"),col("fence"),column(&back,|(_,s)|json!(s))]).await?;
    }
    for task in stream::iter(tasks)
        .buffer_unordered(8)
        .collect::<Vec<_>>()
        .await
    {
        results.extend(task?);
    }
    settle(p, results).await?;
    Ok(count)
}

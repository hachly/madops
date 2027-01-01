// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::system;
use madops_base::db::Row;
use madops_base::error::Error;
use madops_base::runtime::{CallOptions, Job};
use madops_base::seams::engine::{
    BatchProgress, ScopedBatchJob, ScopedBatchSource, scoped_batch_sources,
};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;
use madops_base::{Platform, params};
use serde_json::json;
use tokio::sync::Mutex;
use tokio::task::JoinSet;

const LEASE: i64 = 60;

async fn account(p: &Platform, job: Row) -> Result<(), Error> {
    let account = job.string("account_id");
    let id = job.string("id");
    let entry = job.string("entry_id");
    let kind = job.string("principal_kind");
    let who = job.string("principal_id");
    let behalf = job.str("on_behalf_of");
    system(p).await?.execute(r#"INSERT INTO activity_log_open (account_id, entry_id)
       SELECT a.account_id, a.id FROM activity_log a
        WHERE a.account_id = $1 AND a.id = $2 AND a.sub_account_id IS NULL AND a.principal_kind = $3 AND a.principal_id = $4 AND a.on_behalf_of IS NOT DISTINCT FROM $5
       ON CONFLICT DO NOTHING"#,params![&account,&entry,&kind,&who,behalf.as_ref()]).await?;
    let principal = Principal {
        kind: PrincipalKind::parse(&kind).ok_or_else(|| Error::other("unknown job principal"))?,
        id: who,
        on_behalf_of: behalf,
    };
    let tenant = TenantContext::new(
        &account,
        None,
        principal,
        job.i64("permission_version").unwrap_or_default(),
    );
    let surface = Surface::parse(&job.string("surface"))
        .ok_or_else(|| Error::other("unknown job surface"))?;
    loop {
        let db = system(p).await?;
        let status = db
            .query_opt(
                "SELECT status FROM engine.jobs WHERE account_id = $1 AND id = $2",
                params![&account, &id],
            )
            .await?
            .and_then(|r| r.str("status"));
        if status.as_deref() != Some("running") {
            db.execute(
                "UPDATE engine.jobs SET claimed_until = NULL WHERE account_id = $1 AND id = $2",
                params![&account, &id],
            )
            .await?;
            if status.as_deref() != Some("stopped") {
                return Ok(());
            }
            break;
        }
        let Some(item)=db.query_opt(r#"SELECT sub_account_id, position FROM engine.job_items WHERE account_id = $1 AND job_id = $2 AND status = 'pending' ORDER BY position LIMIT 1"#,params![&account,&id]).await? else {
            db.execute(r#"UPDATE engine.jobs SET status = 'finished', finished_at = now(), updated_at = now(), claimed_until = NULL WHERE account_id = $1 AND id = $2 AND status = 'running'"#,params![&account,&id]).await?;
            break
        };
        let sub = item.string("sub_account_id");
        let gone = match db
            .query_opt(
                "SELECT name, deleted_at, purged_at, account_id FROM sub_accounts WHERE id = $1",
                params![&sub],
            )
            .await?
        {
            Some(r) if r.string("account_id") == account => {
                let name = r.string("name");
                if r.str("purged_at").is_some() {
                    Some(format!("{name} was deleted for good, so it was skipped."))
                } else if r.str("deleted_at").is_some() {
                    Some(format!("{name} is in the trash, so it was skipped."))
                } else {
                    None
                }
            }
            _ => Some(
                "This Sub-account is no longer in this Account, so it was skipped.".to_string(),
            ),
        };
        if let Some(reason) = gone {
            db.execute(r#"UPDATE engine.job_items SET status = $4, reason = $5, finished_at = now() WHERE account_id = $1 AND job_id = $2 AND sub_account_id = $3 AND status = 'pending'"#,params![&account,&id,&sub,"skipped",reason]).await?;
            continue;
        }
        drop(db);
        let mut opts = CallOptions::new(tenant.clone(), surface);
        opts.operation_id = Some(json!(format!("job.{id}.{}", item.string("position"))));
        opts.job = Some(Job {
            entry_id: entry.clone(),
            started_by: job.string("started_by"),
            approved: job.str("approval_id").is_some(),
        });
        let answer = p
            .runtime()
            .run(
                &job.string("step_tool"),
                json!({"jobId":id,"subAccountId":sub}),
                opts,
            )
            .await;
        let reason = answer.into_result().map_or_else(
            |e| e.message,
            |_| "The step ended without recording what it did here.".to_string(),
        );
        let db = system(p).await?;
        if let Some(after)=db.query_opt(r#"SELECT i.status AS item, j.status AS job FROM engine.job_items i JOIN engine.jobs j ON j.account_id = i.account_id AND j.id = i.job_id
          WHERE i.account_id = $1 AND i.job_id = $2 AND i.sub_account_id = $3"#,params![&account,&id,&sub]).await? && after.string("item")=="pending" && after.string("job")=="running" {
            db.execute(r#"UPDATE engine.job_items SET status = $4, reason = $5, finished_at = now() WHERE account_id = $1 AND job_id = $2 AND sub_account_id = $3 AND status = 'pending'"#,params![&account,&id,&sub,"failed",reason]).await?;
        }
        db.execute("UPDATE engine.jobs SET claimed_until = now() + make_interval(secs => $3) WHERE account_id = $1 AND id = $2",params![&account,&id,LEASE]).await?;
    }
    system(p)
        .await?
        .execute(
            "DELETE FROM activity_log_open WHERE account_id = $1 AND entry_id = $2",
            params![&account, entry],
        )
        .await?;
    Ok(())
}

async fn scoped(
    p: &Platform,
    source: &dyn ScopedBatchSource,
    job: &dyn ScopedBatchJob,
) -> Result<(), Error> {
    let t = job.tenant();
    let who = &t.principal;
    let identity = params![
        &t.account_id,
        job.entry_id(),
        t.sub_account_id.as_ref(),
        who.kind.as_str(),
        &who.id,
        who.on_behalf_of.as_ref()
    ];
    system(p)
        .await?
        .execute(
            r#"INSERT INTO activity_log_open (account_id, entry_id)
     SELECT a.account_id, a.id FROM activity_log a
      WHERE a.account_id = $1 AND a.id = $2 AND a.sub_account_id IS NOT DISTINCT FROM $3 AND a.principal_kind = $4
        AND a.principal_id = $5 AND a.on_behalf_of IS NOT DISTINCT FROM $6 ON CONFLICT DO NOTHING"#,
            identity,
        )
        .await?;
    let step = |cursor: i64, reason: Option<String>| {
        let mut opts = CallOptions::new(t.clone(), job.surface());
        opts.operation_id = Some(json!(format!(
            "{}.{}.{cursor}{}",
            source.operation_prefix(),
            job.id(),
            if reason.is_some() { ".failed" } else { "" }
        )));
        opts.job = Some(Job {
            entry_id: job.entry_id().into(),
            started_by: source.started_by().into(),
            approved: job.approved(),
        });
        let mut input = json!({"id":job.id()});
        if let Some(r) = reason {
            input["failed"] = json!(r)
        }
        p.runtime().run(source.step_tool(), input, opts)
    };
    let mut state = job.progress().await?;
    while let BatchProgress::Ready { cursor } = state {
        let result = step(cursor, None).await;
        state = job.progress().await?;
        let BatchProgress::Ready { cursor: next } = state else {
            break;
        };
        if next > cursor {
            if !job.renew().await? {
                return Ok(());
            }
            continue;
        }
        let reason = result.into_result().map_or_else(
            |e| e.message,
            |_| "The step did not move the job on.".into(),
        );
        step(cursor, Some(reason.clone())).await;
        state = job.progress().await?;
        if state == (BatchProgress::Ready { cursor }) {
            job.fail(cursor, &reason).await?;
            state = job.progress().await?;
            if state == (BatchProgress::Ready { cursor }) {
                return Err(Error::other(format!(
                    "Job {} stayed at cursor {cursor} after recording its failure.",
                    job.id()
                )));
            }
        }
    }
    if state == BatchProgress::Finished {
        system(p).await?.execute(r#"DELETE FROM activity_log_open o USING activity_log a
       WHERE o.account_id = a.account_id AND o.entry_id = a.id AND a.account_id = $1 AND a.id = $2
         AND a.sub_account_id IS NOT DISTINCT FROM $3 AND a.principal_kind = $4 AND a.principal_id = $5 AND a.on_behalf_of IS NOT DISTINCT FROM $6"#,identity).await?;
        job.release().await?;
    }
    Ok(())
}

#[derive(Default)]
pub struct Queues {
    account: Mutex<JoinSet<()>>,
    scoped: Mutex<JoinSet<()>>,
}

fn report(p: &Platform, answer: Result<(), Error>) {
    if let Err(e) = answer {
        #[cfg(feature = "harness")]
        if crate::harness(p) {
            return madops_base::front::harness::unexpected(&e.to_string(), "engine.jobs (runner)");
        }
        let _ = p;
        madops_base::front::log::report_error("engine jobs", &e.to_string());
    }
}

async fn take(p: &Platform, batches: bool, delay: i64, drain: bool) -> Result<(), Error> {
    let state = crate::state(p);
    let queue = if batches {
        &state.jobs.scoped
    } else {
        &state.jobs.account
    };
    let mut work = queue.lock().await;
    if drain {
        while work.join_next().await.is_some() {}
    } else {
        while work.try_join_next().is_some() {}
    }
    loop {
        if batches {
            let mut claimed = false;
            for source in scoped_batch_sources(&p.seams) {
                for job in source.claim(&p.database, LEASE).await? {
                    claimed = true;
                    let p = p.clone();
                    let source = source.clone();
                    let task = async move {
                        report(&p, scoped(&p, source.as_ref(), job.as_ref()).await);
                    };
                    if drain {
                        task.await;
                    } else {
                        work.spawn(task);
                    }
                }
            }
            if !drain || !claimed {
                return Ok(());
            }
            continue;
        }
        let rows=system(p).await?.query(r#"UPDATE engine.jobs j SET claimed_until = now() + make_interval(secs => $1)
        WHERE (j.account_id, j.id) IN (
          SELECT x.account_id, x.id FROM engine.jobs x
           WHERE x.status = 'running' AND (x.claimed_until IS NULL OR x.claimed_until < now())
             AND x.created_at <= now() - make_interval(secs => $2::double precision / 1000)
           ORDER BY x.created_at LIMIT 10 FOR UPDATE SKIP LOCKED)
        RETURNING j.account_id, j.id, j.kind, j.step_tool, j.started_by, j.entry_id, j.principal_kind, j.principal_id, j.on_behalf_of,
          j.permission_version::text, j.surface, j.approval_id"#,params![LEASE,delay]).await?;
        if rows.is_empty() {
            return Ok(());
        }
        for row in rows {
            let p = p.clone();
            let task = async move {
                report(&p, account(&p, row).await);
            };
            if drain {
                task.await;
            } else {
                work.spawn(task);
            }
        }
        if !drain {
            return Ok(());
        }
    }
}

pub async fn poll(p: &Platform, delay: i64) -> Result<(), Error> {
    let (a, b) = tokio::join!(take(p, false, delay, false), take(p, true, delay, false));
    a.and(b)
}

#[cfg(feature = "harness")]
pub async fn drain(p: &Platform, batches: bool) -> Result<(), Error> {
    take(p, batches, 0, true).await
}

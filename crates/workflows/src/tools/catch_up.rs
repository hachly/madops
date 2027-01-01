// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use madops_base::Platform;
use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Database, Param, Row};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::record::util::json_object;
use madops_base::runtime::CallOptions;
use madops_base::seams::engine::set_trigger_events;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, Permission, RoleAction, Surface, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::approvals::tell_answerers;
use crate::enrollments::enrollments_here;
use crate::listen::{Firing, heard_types};
use crate::publishing::unreadable_key;
use crate::running::facts_of;
use crate::store::{db_of, parse_definition_value, readable};
use crate::timed::timed_now;
use crate::tools::common::{MODULE, workflow_tool};
use crate::tools::running::{SUBJECT_READS, finish, pinned_by};
use crate::tools::wake::end_closed_runs;

pub const CATCH_UP: &str = "workflows.catch-up";
pub const EVERY_MS: u64 = 3_600_000;

const ESTIMATES: &str = "payments.estimates.list";
const INVOICES: &str = "payments.invoices.list";
const DONE_IN_ENGINE: &str = "e.waiting_on ->> 'until' IS NOT NULL AND NOT EXISTS (SELECT 1 FROM engine.pending p WHERE p.sub_account_id = e.sub_account_id AND p.account_id = e.account_id AND p.enrollment_id = e.id)";
const STARTED_BY_THE_RELEASE_BEFORE: &str = "e.about IS NULL AND e.log -> 0 -> 'input' ?| ARRAY['estimateId', 'invoiceId']";

const LIVE: &str = "SELECT w.account_id, w.sub_account_id, w.id, w.name, w.draft, v.definition, ev.trigger_events, coalesce(a.open ? 'unreadable', false) AS told FROM workflows w
    JOIN workflow_versions v ON v.account_id = w.account_id AND v.workflow_id = w.id AND v.number = w.live_version
    JOIN engine.workflow_version ev ON ev.account_id = w.account_id AND ev.workflow_id = w.id AND ev.retired_at IS NULL
    LEFT JOIN workflow_attention a ON a.sub_account_id = w.sub_account_id AND a.account_id = w.account_id AND a.workflow_id = w.id
   WHERE w.deleted_at IS NULL";

fn hears_else(live: &Row) -> Result<Option<Vec<String>>, Error> {
    let heard: Vec<String> = live.value("trigger_events").as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    Ok(readable(parse_definition_value(&live.value("definition")))?.map(|definition| heard_types(&definition)).filter(|types| *types != heard))
}

fn reads(live: &Row) -> Result<bool, Error> {
    Ok(readable(parse_definition_value(&live.value("definition")))?.is_some() && readable(parse_definition_value(&live.value("draft")))?.is_some())
}

async fn tell_unreadable(ctx: &Ctx, live: &Row, reads: bool) -> Result<(), Error> {
    let (id, name) = (live.string("id"), live.string("name"));
    let key = unreadable_key(&id);
    let mut at = vec![Param::from(ctx.tenant.sub_account_id.clone()), Param::from(&ctx.tenant.account_id), Param::from(&id)];
    let (sql, event, data) = if reads {
        ("UPDATE workflow_attention SET open = open - 'unreadable' WHERE sub_account_id = $1 AND account_id = $2 AND workflow_id = $3", "workflows.attention.cleared", json!({ "workflowId": id, "attentionResolved": key }))
    } else {
        at.push(Param::from(&key));
        let attention = json!({
            "key": key,
            "kind": "workflow-unreadable",
            "title": format!("{name} can't be read"),
            "detail": "New Records may not enter it, and Records inside it may wait. Your other workflows run as usual. Contact support to have it repaired.",
            "about": { "kind": "workflow", "id": id },
            "fix": { "label": "Open the workflows", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), "automation") },
            "right": { "module": MODULE, "action": "edit" },
        });
        (
            "INSERT INTO workflow_attention AS a (sub_account_id, account_id, workflow_id, open) VALUES ($1, $2, $3, jsonb_build_object('unreadable', $4::text))
             ON CONFLICT (sub_account_id, account_id, workflow_id) DO UPDATE SET open = a.open || EXCLUDED.open",
            "workflows.unreadable",
            json!({ "workflowId": id, "attention": attention }),
        )
    };
    db_of(ctx)?.query(sql, &at).await?;
    ctx.activity.event(BusinessEventInput::new(event, json_object(&data)));
    Ok(())
}

async fn hear_again(ctx: &Ctx) -> Result<usize, Error> {
    let db = db_of(ctx)?;
    let mut changed = 0;
    let held = db.query(&format!("{LIVE} AND w.account_id = $1 AND w.sub_account_id = $2 FOR UPDATE OF w"), &[Param::from(&ctx.tenant.account_id), Param::from(ctx.tenant.sub_account_id.clone())]).await?;
    for live in held {
        if let Some(types) = hears_else(&live)? {
            set_trigger_events(db, &live.string("id"), &types).await?;
            changed += 1;
        }
        let reads = reads(&live)?;
        if reads == (live.bool("told") == Some(true)) {
            tell_unreadable(ctx, &live, reads).await?;
        }
    }
    Ok(changed)
}

async fn finish_done(ctx: &Ctx) -> Result<usize, Error> {
    let where_ = format!("e.account_id = $1 AND e.status = 'active' AND NOT e.test AND {DONE_IN_ENGINE} FOR UPDATE OF e SKIP LOCKED");
    let mut finished = 0;
    for mut row in enrollments_here(db_of(ctx)?, &where_, &[Param::from(&ctx.tenant.account_id)], false, None).await? {
        let until = row.waiting_on.get("until").and_then(Value::as_str).and_then(date_parse);
        if until.is_some_and(|until| until <= timed_now()) {
            finished += usize::from(readable(finish(ctx, &mut row).await)?.is_some());
        }
    }
    Ok(finished)
}

async fn end_settled(ctx: &Ctx) -> Result<i64, Error> {
    let db = db_of(ctx)?;
    let where_ = format!("e.account_id = $1 AND e.status = 'active' AND NOT e.test AND e.record_kind = 'contact' AND {STARTED_BY_THE_RELEASE_BEFORE}");
    let mut firings: Vec<Firing> = Vec::new();
    for row in enrollments_here(db, &where_, &[Param::from(&ctx.tenant.account_id)], false, None).await? {
        let facts = facts_of(&row.log);
        for (fact, tool, list) in [("estimateId", ESTIMATES, "estimates"), ("invoiceId", INVOICES, "invoices")] {
            let Some(id) = facts.get(fact).filter(|id| id.is_string()) else { continue };
            let data = match ctx.tools().call(tool, json!({ "contactId": row.record_id, "limit": 100 })).await? {
                CallResult::Ok { data, .. } => data,
                CallResult::Err(error) => return Err(error.into()),
            };
            let status = data[list].as_array().into_iter().flatten().find(|one| &one["id"] == id).and_then(|one| one["status"].as_str());
            let (kind, change) = match status {
                Some(answer @ ("accepted" | "declined")) => ("estimate.changed", answer),
                Some("paid" | "refunded" | "partly-refunded") => ("invoice.paid", "paid"),
                Some("void") => ("invoice.changed", "voided"),
                _ => continue,
            };
            let facts = json!({ fact: id, "change": change });
            firings.push(Firing { kind: kind.to_owned(), record_kind: row.record_kind.clone(), record_id: row.record_id.clone(), facts: facts.as_object().cloned().unwrap_or_default(), ..Firing::default() });
        }
    }
    end_closed_runs(ctx, &firings, &pinned_by(db)).await
}

const ASKED: &str = "r.status = 'waiting' AND r.expires_at > now() AND EXISTS (SELECT 1 FROM workflow_enrollments e WHERE e.sub_account_id = r.sub_account_id AND e.account_id = r.account_id AND e.id = r.enrollment_id AND e.status = 'active' AND e.deleted_at IS NULL AND e.current_step_id = r.step_id)";

async fn tell_waiting(ctx: &Ctx) -> Result<usize, Error> {
    let db = db_of(ctx)?;
    let rows = db
        .query(
            &format!("SELECT r.id, r.enrollment_id FROM workflow_approval_requests r WHERE r.account_id = $1 AND r.sub_account_id = $2 AND {ASKED} ORDER BY r.id"),
            &[Param::from(&ctx.tenant.account_id), Param::from(ctx.tenant.sub_account_id.clone())],
        )
        .await?;
    let mut runs = Vec::new();
    for asked in &rows {
        for run in enrollments_here(db, "e.account_id = $1 AND e.id = $2", &[Param::from(&ctx.tenant.account_id), Param::from(asked.string("enrollment_id"))], false, None).await? {
            runs.push((asked.string("id"), run));
        }
    }
    tell_answerers(ctx, &runs.iter().map(|(id, run)| (id.clone(), run)).collect::<Vec<_>>(), "others").await
}

async fn catch_up(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let heard = hear_again(&ctx).await?;
    let ended = end_settled(&ctx).await?;
    let finished = finish_done(&ctx).await?;
    let told = tell_waiting(&ctx).await?;
    let out = json!({ "heard": heard, "finished": finished, "ended": ended, "told": told });
    Ok(if heard == 0 && finished == 0 && ended == 0 && told == 0 && !ctx.activity.recorded() { kept(&ctx, out) } else { out })
}

pub fn tools() -> Vec<Tool> {
    vec![workflow_tool(Tool {
        name: CATCH_UP,
        title: "Bring workflows up to date",
        description: "For the platform's own job only, after a new release: published workflows hear the events this release needs, and Enrollments that were over but still shown as waiting end. A workflow that can't be read is put in Needs attention. Users who may answer a waiting approval step, when none of them was told, get one notification each for all of theirs, in the app alone. No Contact is sent anything and nothing starts.",
        input: z::object([]),
        output: z::object([("heard", z::number().int()), ("finished", z::number().int()), ("ended", z::number().int()), ("told", z::number().int())]),
        tables: vec!["workflows", "workflow_enrollments", "workflow_attention", "workflow_approval_requests"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An Enrollment that ended can be enrolled again."),
        principals: vec![PrincipalKind::System],
        platform_calls: [&[ESTIMATES, INVOICES][..], &SUBJECT_READS].concat(),
        permission: Permission { module: "workflows", action: RoleAction::Edit },
        examples: vec![json!({})],
        handler: handler(catch_up),
        ..Tool::default()
    })]
}

pub async fn pass(platform: Platform) -> Result<(), Error> {
    let db = Database::borrow(&platform.database.migrator).await?;
    let mut places: BTreeSet<(String, String)> = BTreeSet::new();
    for live in db.query(&format!("{LIVE} AND w.sub_account_id IS NOT NULL"), &[]).await? {
        if hears_else(&live)?.is_some() || reads(&live)? == (live.bool("told") == Some(true)) {
            places.insert((live.string("account_id"), live.string("sub_account_id")));
        }
    }
    let left = db
        .query(&format!("SELECT DISTINCT e.account_id, e.sub_account_id FROM workflow_enrollments e WHERE e.status = 'active' AND NOT e.test AND e.deleted_at IS NULL AND ({DONE_IN_ENGINE} OR ({STARTED_BY_THE_RELEASE_BEFORE}))"), &[])
        .await?;
    places.extend(left.iter().map(|e| (e.string("account_id"), e.string("sub_account_id"))));
    let asked = db.query(&format!("SELECT DISTINCT r.account_id, r.sub_account_id FROM workflow_approval_requests r WHERE {ASKED}"), &[]).await?;
    places.extend(asked.iter().map(|r| (r.string("account_id"), r.string("sub_account_id"))));
    let mut failed: Vec<String> = Vec::new();
    for (account, sub) in places {
        let open = db
            .query(
                "SELECT 1 FROM sub_accounts s JOIN accounts c ON c.id = s.account_id WHERE s.account_id = $1 AND s.id = $2 AND s.paused_at IS NULL AND c.closed_at IS NULL AND c.purged_at IS NULL AND tenancy.sub_account_live(s.account_id, s.id)",
                &[Param::from(&account), Param::from(&sub)],
            )
            .await?;
        if open.is_empty() {
            continue;
        }
        let mut call = CallOptions::new(TenantContext::new(account, Some(sub.clone()), Principal::new(PrincipalKind::System, CATCH_UP), 1), Surface::Workflow);
        call.operation_id = Some(json!(format!("{CATCH_UP}-{}", new_id())));
        if let CallResult::Err(error) = platform.runtime().run(CATCH_UP, json!({}), call).await {
            failed.push(format!("{CATCH_UP} in {sub}: {}: {}", error.code.as_str(), error.message));
        }
    }
    if failed.is_empty() { Ok(()) } else { Err(Error::other(failed.join("\n"))) }
}

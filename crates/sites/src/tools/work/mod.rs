// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod agent;
mod checks;
mod registry;
pub use registry::wire;

use super::canvas::{Source, operations, render, stale, text};
use super::editor::{check_locks, pages_touched, project_of_input};
use crate::ai_draft::{draft_cost, draft_estimate};
use crate::deps::{deps, now_iso};
use crate::format::{Files, check_files, custom_name, site_of};
use crate::save::{SaveOptions, refuse, refuse_one, save_files};
use crate::store::{LoadOptions, MODULE, ProjectRow, require_project};
use madops_base::context::{BusinessEventInput, CallResult, Ctx, NestedCallOptions, OutsideAgain, OutsideOptions, kept};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::stringify;
use madops_base::record::util::acting_user;
use madops_base::record::{EXAMPLE_ID, changed, db_of, not_found, one, place_of, record_tool, rows, schemas::ID};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, due_event, schedule_event, take_due};
use madops_base::tenant::{Principal, PrincipalKind};
use madops_base::tool::{ActionClass, CostEstimate, GuidePrice, Permission, RoleAction, Spends, Tool, UndoRule, handler};
use madops_base::{Module, params, z};
use serde_json::{Value, json};
use std::sync::Arc;

const STEP: &str = "sites.work.step";
const KIND: &str = "sites-work";
const MODEL: &str = "ai.turns.work";
const SETTLE: &str = "ai.turns.settle";
const ROUNDS: i64 = 6;
const EDIT: &str = "sites.work.edit";
const ASK: &str = "sites.work.ask";
const COMPONENT: &str = "sites.work.component";
const INSPECT: &str = "sites.work.inspect";
const CHECK: &str = "sites.work.check";

fn plain(value: &str) -> bool {
    static TECHNICAL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)[#`<>{}]|://|\b[0-9a-f]{8}-[0-9a-f-]{27,}|\b[a-z_][a-z0-9_-]*:[a-z0-9_/]+|\b(?:sites\.|data-ps-|[a-z_]+_[a-z0-9_]{5,}|[a-f0-9]{16,})|\b(?:jsx|tsx|html|css|href|props|component id|element id)\b").expect("technical terms")
    });
    !TECHNICAL.is_match(value)
}

fn number(v: &Value, k: &str) -> i64 {
    v[k].as_i64().unwrap_or_default()
}
fn owner(ctx: &Ctx) -> Result<String, Error> {
    acting_user(&ctx.tenant).ok_or_else(|| not_found().into())
}
fn summary(w: &Value) -> Value {
    let mut out = json!({});
    for name in [
        "id",
        "pageId",
        "projectId",
        "baseVersion",
        "revision",
        "status",
        "target",
        "seq",
        "cost",
        "budget",
        "continuation",
        "browserUnavailable",
        "round",
        "limit",
        "created",
        "updated",
        "issues",
        "question",
        "message",
        "by",
        "appliedVersion",
        "auto",
    ] {
        if let Some(v) = w.get(name) {
            out[name] = v.clone()
        }
    }
    out
}
fn finished(w: &Value) -> bool {
    matches!(text(w, "status"), "discarded" | "accepted")
}
fn files(w: &Value) -> Result<&Files, Error> {
    w["files"].as_object().ok_or_else(stale)
}
fn request_key(tool: &str, input: &Value) -> String {
    use sha2::{Digest, Sha256};
    let payload = madops_base::json::canonical_json(&json!([tool, input]));
    Sha256::digest(payload.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn mismatch() -> Error {
    refuse_one("expectedRevision", "These changes have moved on. Inspect the latest revision before editing.")
}
fn require_revision(w: &Value, input: &Value) -> Result<(), Error> {
    if input.get("expectedRevision") != Some(&w["revision"]) || finished(w) {
        return Err(mismatch());
    }
    Ok(())
}
async fn project(ctx: &Ctx, id: &str, lock: bool) -> Result<ProjectRow, Error> {
    require_project(
        db_of(ctx)?,
        &place_of(&ctx.tenant)?,
        id,
        &now_iso(ctx),
        LoadOptions { lock, ..Default::default() },
    )
    .await
}
async fn load(ctx: &Ctx, id: &str, lock: bool) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let suffix = if lock { " FOR UPDATE" } else { "" };
    let row = one(
        db_of(ctx)?,
        &format!("SELECT state FROM sites_work WHERE sub_account_id=$1 AND account_id=$2 AND id=$3{suffix}"),
        params![&place.sub_account_id, &place.account_id, id],
    )
    .await?
    .ok_or_else(not_found)?;
    let w = row.value("state");
    if ctx.tenant.principal.kind != PrincipalKind::System && w["owner"] != owner(ctx)? {
        return Err(not_found().into());
    }
    Ok(w)
}

async fn find(ctx: &Ctx, input: &Value, lock: bool) -> Result<Value, Error> {
    let w = load(ctx, text(input, "workId"), lock).await?;
    if w["projectId"] != input["projectId"] {
        return Err(not_found().into());
    }
    Ok(w)
}
async fn latest(ctx: &Ctx, project: &str, page: &str) -> Result<Option<Value>, Error> {
    let place = place_of(&ctx.tenant)?;
    let id = owner(ctx)?;
    let rec=one(db_of(ctx)?,"SELECT state FROM sites_work WHERE sub_account_id=$1 AND account_id=$2 AND project_id=$3 AND page_id=$4 AND owner_id=$5 AND state->>'status' NOT IN ('accepted','discarded') ORDER BY created_at DESC LIMIT 1",params![&place.sub_account_id,&place.account_id,project,page,&id]).await?;
    Ok(rec.map(|r| r.value("state")))
}

async fn record(ctx: &Ctx, w: &mut Value, kind: &str, label: &str, checkpoint: bool) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let seq = number(w, "seq") + 1;
    let id = text(w, "id").to_owned();
    let before = w["prior"].take();
    w["seq"] = json!(seq);
    w["updated"] = json!(ctx.now());
    let desc = summary(w);
    w["prior"] = desc.clone();
    let event = json!({"seq":seq,"type":kind,"label":label,"revision":w["revision"],"target":w["target"],"at":w["updated"],"status":w["status"]});
    if seq == 1 {
        db.execute(
            "INSERT INTO sites_work(sub_account_id,account_id,project_id,page_id,owner_id,id,state,created_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
            params![
                &place.sub_account_id,
                &place.account_id,
                text(w, "projectId"),
                text(w, "pageId"),
                text(w, "owner"),
                &id,
                stringify(w),
                now_iso(ctx)
            ],
        )
        .await?;
    } else {
        db.execute(
            "UPDATE sites_work SET state=$4,version=version+1 WHERE sub_account_id=$1 AND account_id=$2 AND id=$3",
            params![&place.sub_account_id, &place.account_id, &id, stringify(w)],
        )
        .await?;
    }
    let snap = if checkpoint { stringify(&w["files"]) } else { String::new() };
    db.execute(
        "INSERT INTO sites_work_events(sub_account_id,account_id,work_id,seq,event,checkpoint) VALUES($1,$2,$3,$4::text::bigint,$5,NULLIF($6,'')::jsonb)",
        params![&place.sub_account_id, &place.account_id, &id, seq.to_string(), stringify(&event), snap],
    )
    .await?;
    changed(ctx, KIND, &id, (seq > 1).then_some((&before, seq - 1)), (&desc, seq));
    Ok(())
}
async fn plan(ctx: &Ctx, w: &Value, delay: i64) -> Result<(), Error> {
    let id = text(w, "id");
    let mut data = serde_json::Map::new();
    data.insert("workId".into(), json!(id));
    schedule_event(
        db_of(ctx)?,
        &ScheduledEventInput {
            record_kind: Some(KIND.into()),
            record_id: Some(id.into()),
            data: Some(data),
            now: Some(ctx.now()),
            tool: Some(STEP.into()),
            ..ScheduledEventInput::new(format!("sites.work:{id}"), "sites.work.due", ctx.now() + delay)
        },
    )
    .await
}

async fn open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let project_id = text(&input, "projectId");
    let page = text(&input, "pageId");
    let row = project(&ctx, project_id, true).await?;
    if row.draft_version != number(&input, "expectedVersion") {
        return Err(stale());
    }
    let source = Source::read(&row.files, page)?;
    let target = text(&input, "target");
    if !target.is_empty() && source.find(target).is_err() {
        return Err(refuse_one("target", format!("This page has no element {target}. Read the canvas again and use one of its element ids.")));
    }
    let goal = text(&input, "goal");
    let auto = !goal.is_empty();
    if auto && (ctx.tenant.principal.kind != PrincipalKind::User || !ctx.services.may_do("ai", RoleAction::Create).await?) {
        return Err(refuse_one("goal", "Start a private edit without a goal to drive it with your own tools."));
    }
    let key = request_key("open", &input);
    if let Some(current) = latest(&ctx, project_id, page).await? {
        if current["opening"] == key {
            return Ok(kept(&ctx, json!({"work":summary(&current)})));
        }
        return Err(refuse_one("pageId", "Review the existing changes on this page before starting again."));
    }
    let limit = input["rounds"].as_i64().unwrap_or(ROUNDS);
    let budget = draft_cost(&ctx, limit, 0).await?;
    let mut w = json!({"id":new_id(),"projectId":project_id,"pageId":page,"owner":owner(&ctx)?,"by":ctx.tenant.principal.kind.as_str(),"baseVersion":row.draft_version,"revision":0,"seq":0,"created":ctx.now(),"files":row.files,"target":target,
 "status":if auto{"running"}else{"editing"},"goal":goal,"messages":[],"pending":[],"round":0,"limit":limit,"budget":budget,"cost":{"amountMicros":0,"currency":budget["currency"]},"repairs":0,"issues":[],"auto":auto});
    w["opening"] = json!(key);
    if auto {
        agent::start(&mut w)?;
        plan(&ctx, &w, 0).await?;
    }
    record(&ctx, &mut w, "open", if auto { "Reading your request" } else { "Opened a private draft" }, true).await?;
    Ok(json!({"work":summary(&w)}))
}

async fn events(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let p = place_of(&ctx.tenant)?;
    let id = text(&input, "projectId");
    if !input["workId"].is_string() && !input["pageId"].is_string() {
        return Err(refuse_one("pageId", "Choose a page or provide a work id."));
    }
    let w = if input["workId"].is_string() {
        find(&ctx, &input, false).await?
    } else if let Some(w) = latest(&ctx, id, text(&input, "pageId")).await? {
        w
    } else {
        return Ok(json!({"work":null,"events":[]}));
    };
    let found = rows(
        db_of(&ctx)?,
        "SELECT event FROM sites_work_events WHERE sub_account_id=$1 AND account_id=$2 AND work_id=$3 AND seq>$4::text::bigint ORDER BY seq LIMIT 500",
        params![&p.sub_account_id, &p.account_id, text(&w, "id"), number(&input, "after").to_string()],
    )
    .await?;
    Ok(json!({"work":summary(&w),"events":found.iter().map(|r|r.value("event")).collect::<Vec<_>>()}))
}
async fn inspect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut w = find(&ctx, &input, false).await?;
    let row = project(&ctx, text(&w, "projectId"), false).await?;
    if let Some(seq) = input["checkpoint"].as_i64() {
        let p = place_of(&ctx.tenant)?;
        let found=one(db_of(&ctx)?,"SELECT event,checkpoint FROM sites_work_events WHERE sub_account_id=$1 AND account_id=$2 AND work_id=$3 AND seq=$4::text::bigint AND checkpoint IS NOT NULL",params![&p.sub_account_id,&p.account_id,text(&w,"id"),seq.to_string()]).await?.ok_or_else(not_found)?;
        w["files"] = found.value("checkpoint");
        let event = found.value("event");
        w["revision"] = event["revision"].clone();
        w["target"] = event["target"].clone();
        w["screens"] = Value::Null;
    }
    let revision = number(&w, "revision");
    let page = render(&ctx, &row, files(&w)?, text(&w, "pageId"), revision, "").await?;
    let context = agent::context(&w, &input)?;
    Ok(json!({"work":summary(&w),"canvas":page,"context":context,"screens":w.get("screens")}))
}

async fn mutate(ctx: &Ctx, row: &ProjectRow, w: &mut Value, tool: &str, input: &Value) -> Result<String, Error> {
    let mut next = files(w)?.clone();
    let page = text(w, "pageId").to_owned();
    let mut target = None;
    let label = if tool == EDIT {
        let ops = operations()
            .parse_opt(input.get("operations"))
            .map_err(|_| refuse_one("operations", "Use a batch of canvas operations."))?;
        let ops = ops.ok_or_else(stale)?;
        target = Some(ops[0]["target"].clone());
        Source::read(&next, &page)?.apply(&mut next, &ops)?;
        let count = ops.as_array().map_or(0, Vec::len);
        if count > 1 {
            format!("Applied {count} changes")
        } else {
            let field = text(&ops[0], "target").rsplit(':').next().unwrap_or_default();
            match (text(&ops[0], "op"), field) {
                ("style", _) => "Adjusted the style",
                ("append", _) => "Added a section",
                ("duplicate", _) => "Made a copy",
                ("move", _) => "Changed the order",
                ("remove", _) => "Removed an element",
                (_, "headline" | "title") => "Updated the heading",
                (_, "image" | "src") => "Replaced the image",
                (_, "buttonHref" | "secondaryHref" | "href") => "Updated the link",
                (_, "buttonText" | "secondaryText") => "Updated the button",
                _ => "Edited the text",
            }
            .to_owned()
        }
    } else {
        let name = text(input, "name");
        let code = text(input, "code");
        if custom_name(&format!("custom/{name}")).is_none() || code.is_empty() || code.len() > 100000 {
            return Err(refuse_one(
                "code",
                "Give a component name starting with a capital and its complete React source.",
            ));
        }
        let path = crate::format::component_path(name, &next);
        next.insert(path, json!(code));
        if input["insert"] == true {
            let ops = json!([{"op":"append","target":"page","value":{"type":format!("custom/{name}"),"props":input.get("props").cloned().unwrap_or_else(||json!({}))}}]);
            Source::read(&next, &page)?.apply(&mut next, &ops)?;
        }
        "Updated a page section".to_owned()
    };
    let (_, problems) = check_files(&deps(ctx)?.renderer, &next).await?;
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let rev = number(w, "revision") + 1;
    render(ctx, row, &next, &page, rev, "").await?;
    if let Some(target) = target {
        w["target"] = target
    }
    w["files"] = Value::Object(next);
    w["revision"] = json!(rev);
    w["verified"] = Value::Null;
    w["message"] = Value::Null;
    w["screens"] = Value::Null;
    w["browserUnavailable"] = json!(false);
    w["issues"] = json!([]);
    Ok(label)
}

async fn manual(input: Value, ctx: Ctx, tool: &str) -> Result<Value, Error> {
    let mut w = find(&ctx, &input, true).await?;
    let key = request_key(tool, &input);
    if w["lastEdit"] == key && w["lastEditSeq"] == w["seq"] {
        return Ok(kept(&ctx, json!({"work":summary(&w)})));
    }
    require_revision(&w, &input)?;
    if w["status"] == "running" {
        return Err(refuse_one("workId", "Stop the current run before editing its private copy."));
    }
    let row = project(&ctx, text(&w, "projectId"), false).await?;
    if row.draft_version != number(&w, "baseVersion") {
        return Err(stale());
    }
    let label = match tool {
        CHECK => checks::check(&ctx, &row, &mut w).await?,
        ASK => agent::ask(&mut w, &input)?,
        _ => {
            let label = mutate(&ctx, &row, &mut w, tool, &input).await?;
            w["status"] = json!("editing");
            w["lastEdit"] = json!(key);
            w["lastEditSeq"] = json!(number(&w, "seq") + 1);
            label
        }
    };
    record(&ctx, &mut w, tool, &label, tool == EDIT || tool == COMPONENT).await?;
    Ok(json!({"work":summary(&w)}))
}

async fn control(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut w = find(&ctx, &input, true).await?;
    let action = text(&input, "action");
    if input["expectedRevision"] == w["revision"]
        && matches!((action, text(&w, "status")), ("accept", "accepted") | ("discard", "discarded") | ("stop", "stopped"))
    {
        return Ok(kept(&ctx, json!({"work":summary(&w)})));
    }
    require_revision(&w, &input)?;
    let id = text(&w, "id").to_owned();
    let message = text(&input, "message");
    let running = w["status"] == "running";
    let label = match action {
        "accept" if w["status"] == "ready" && w["verified"] == w["revision"] && number(&w, "revision") > 0 => {
            let row = project(&ctx, text(&w, "projectId"), true).await?;
            if row.draft_version != number(&w, "baseVersion") {
                return Err(stale());
            }
            let candidate = files(&w)?;
            check_locks(
                &ctx,
                db_of(&ctx)?,
                &place_of(&ctx.tenant)?,
                &row.id,
                &pages_touched(&row.files, candidate),
                &now_iso(&ctx),
                None,
            )
            .await?;
            let saved = save_files(
                &ctx,
                &deps(&ctx)?.renderer,
                db_of(&ctx)?,
                &place_of(&ctx.tenant)?,
                &row,
                candidate,
                &now_iso(&ctx),
                SaveOptions {
                    summary: "Accepted changes to the Site".into(),
                    expected_version: Some(row.draft_version),
                    ..Default::default()
                },
            )
            .await?;
            w["status"] = json!("accepted");
            w["appliedVersion"] = json!(saved.draft_version);
            "Saved the changes to the draft"
        }
        "stop" | "discard" => {
            cancel_events(db_of(&ctx)?, &format!("sites.work:{id}")).await?;
            w["status"] = json!(if action == "discard" { "discarded" } else { "stopped" });
            w["lease"] = Value::Null;
            w["epoch"] = json!(number(&w, "epoch") + 1);
            if action == "discard" {
                "Discarded the changes"
            } else {
                "Stopped with the last change saved privately"
            }
        }
        "steer" if running && !message.is_empty() => {
            if text(&w, "direction").len() + message.len() > 12000 {
                return Err(refuse_one("message", "Wait for the current instructions to be applied."));
            }
            w["supersede"] = json!(true);
            w["direction"] = json!(format!("{}\n{message}", text(&w, "direction")));
            "Queued your follow-up"
        }
        "fix" if w["status"] == "blocked" && w["browserUnavailable"] == true && message.is_empty() => {
            let row = project(&ctx, text(&w, "projectId"), false).await?;
            if row.draft_version != number(&w, "baseVersion") {
                return Err(stale());
            }
            let label = checks::check(&ctx, &row, &mut w).await?;
            record(&ctx, &mut w, CHECK, &label, false).await?;
            return Ok(json!({"work":summary(&w)}));
        }
        "continue" | "fix" if !running => {
            if w["auto"] != true {
                if message.is_empty() {
                    return Err(refuse_one("message", "Answer the question first."));
                }
                w["status"] = json!("editing");
                w["message"] = json!(message);
                w["question"] = Value::Null;
                "Answered the question"
            } else {
                if ctx.tenant.principal.kind != PrincipalKind::User || !ctx.services.may_do("ai", RoleAction::Create).await? {
                    return Err(not_found().into());
                }
                if w["status"] == "paused_budget" {
                    w["limit"] = json!(number(&w, "round") + ROUNDS);
                    w["budget"] = draft_cost(&ctx, ROUNDS, 0).await?;
                    w["budget"]["amountMicros"] = json!(number(&w["budget"], "amountMicros") + number(&w["cost"], "amountMicros"))
                }
                w["status"] = json!("running");
                w["supersede"] = json!(!message.is_empty());
                w["question"] = Value::Null;
                w["message"] = Value::Null;
                w["repairs"] = json!(0);
                w["direction"] = json!(if message.is_empty() {
                    "Continue from the last change and address any remaining issues."
                } else {
                    message
                });
                plan(&ctx, &w, 0).await?;
                "Continuing with your instructions"
            }
        }
        _ => return Err(refuse_one("action", "Check the latest changes before accepting them.")),
    };
    record(&ctx, &mut w, action, label, false).await?;
    Ok(json!({"work":summary(&w)}))
}

fn address(ctx: &Ctx, w: &Value) -> Result<String, Error> {
    let place = place_of(&ctx.tenant)?;
    if ctx
        .visibility
        .record_ids
        .as_ref()
        .is_some_and(|ids| !ids.iter().any(|id| w["projectId"] == *id))
    {
        return Err(not_found().into());
    }
    let page = format!("/s/{}/sites/{}/editor?page={}", place.sub_account_id, text(w, "projectId"), text(w, "pageId"));
    Ok(if finished(w) { page } else { format!("{page}&work={}", text(w, "id")) })
}
async fn destination(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let w = load(&ctx, text(&input, "id"), false).await?;
    Ok(json!({"resultPage":address(&ctx,&w)?}))
}
async fn describe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let hidden = json!({"seen":false,"title":"","rows":[],"page":null});
    let user = text(&input, "userId");
    let principal = Principal {
        kind: PrincipalKind::User,
        id: user.into(),
        on_behalf_of: None,
    };
    let Some(reader) = madops_base::kit::reader_as(&ctx, principal, "sites.work.destination").await? else {
        return Ok(hidden);
    };
    let w = load(&ctx, text(&input, "id"), false).await?;
    if w["owner"] != user || finished(&w) || w["status"] == "running" || !reader.services.may_do(MODULE, RoleAction::Edit).await? {
        return Ok(hidden);
    }
    let Ok(page) = address(&reader, &w) else { return Ok(hidden) };
    let title = text(&input, "title");
    let still = match text(&w, "status") {
        "needs_input" => title.ends_with(" needs your input"),
        "ready" => title.starts_with("Changes to ") && title.ends_with(" are ready"),
        "paused_budget" => title.starts_with("Work on ") && title.ends_with(" is paused"),
        _ => false,
    };
    if !still {
        return Ok(json!({"seen":true,"title":input["title"],"rows":[],"page":page,"action":"Open draft"}));
    }
    let (lead, card) = match text(&w, "status") {
        "needs_input" => {
            let options: Vec<String> = w["question"]["options"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
            let mut card = vec![json!({"kind":"text","text":w["question"]["question"]})];
            if !options.is_empty() {
                card.push(json!({"kind":"choices","items":options}));
            }
            (json!(""), card)
        }
        "paused_budget" => {
            let cost = &w["continuation"];
            let shown = cost["amountMicros"].as_i64().and_then(|micros| madops_base::shared::money::format_currency_en(micros as f64 / 1_000_000.0, cost["currency"].as_str().unwrap_or("USD")));
            (json!("It reached your spending limit."), shown.map(|value| json!({"kind":"figure","label":"Estimated cost to continue","value":value})).into_iter().collect())
        }
        _ => (Value::Null, Vec::new()),
    };
    let action = match text(&w, "status") {
        "needs_input" => "Answer",
        "ready" => "Review changes",
        _ => "Open draft",
    };
    Ok(json!({"seen":true,"title":input["title"],"rows":[],"page":page,"lead":lead,"card":card,"action":action}))
}

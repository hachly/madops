// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{CallResult, ChangeLine, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, db_of, invalid, json_object, kept, one, rows, util::derived_id};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z::{self, Schema};
use madops_base::{Module, Platform};
use serde_json::{Value, json};

use super::text;
use crate::shapes::{account_tool, defaults, id};

pub const PROGRESS_KIND: &str = "get-started-step";
const STEPS: [&str; 4] = ["business", "channel", "calendar", "team"];
const FINISHED: &str = "finished";
const OFFERED_FOR_DAYS: i64 = 30;

fn row_id(sub: &str, step: &str) -> String {
    derived_id(&["get-started", sub, step])
}

fn step_id(step: &str) -> String {
    derived_id(&["get-started-step", step])
}

fn listed(data: &Value, key: &str) -> usize {
    data.get(key).and_then(Value::as_array).map_or(0, Vec::len)
}

async fn read(ctx: &Ctx, tool: &str, input: Value) -> Result<Option<Value>, Error> {
    Ok(match ctx.tools().call(tool, input).await? {
        CallResult::Ok { data, .. } => Some(data),
        _ => None,
    })
}

async fn done(ctx: &Ctx, sub: &str, step: &str) -> Result<bool, Error> {
    Ok(match step {
        "business" => read(ctx, "clients.get", json!({ "id": sub })).await?.is_some_and(|c| ["phone", "website", "address", "logoFileId"].iter().any(|k| c.get(*k).is_some_and(|v| !v.is_null() && v != ""))),
        "channel" => {
            let mut checks = super::setup::Checklist::default();
            checks.done(ctx, "phone-number").await? || checks.done(ctx, "channel").await?
                || read(ctx, "mailboxes.list", json!({})).await?.is_some_and(|d| {
                    d["mailboxes"].as_array().is_some_and(|items| items.iter().any(|m| m["status"] == "connected"))
                })
        }
        "calendar" => super::setup::Checklist::default().done(ctx, step).await?,
        "team" => {
            read(ctx, "users.list", json!({})).await?.is_some_and(|d| listed(&d, "users") > 1)
                || read(ctx, "users.invitations.list", json!({})).await?.is_some_and(|d| listed(&d, "invitations") > 0)
        }
        _ => false,
    })
}

async fn offered(ctx: &Ctx, db: &Db, sub: &str) -> Result<bool, Error> {
    let own = one(
        db,
        "SELECT (a.operating_business_id = $1::uuid
                OR (a.kind = 'single-business' AND NOT EXISTS (SELECT 1 FROM sub_accounts s WHERE s.account_id = a.id AND s.id <> $1::uuid AND s.deleted_at IS NULL)))
            AND a.created_at > now() - make_interval(days => $2::int) AS own
           FROM accounts a WHERE a.id = tenancy.account_id()",
        &[Param::from(sub), Param::from(OFFERED_FOR_DAYS)],
    )
    .await?;
    if own.and_then(|r| r.bool("own")) != Some(true) {
        return Ok(false);
    }
    let Some(platform) = crate::services::platform_of(ctx) else { return Ok(false) };
    let account = ctx.tenant.account_id.clone();
    let made = platform
        .database
        .system(|db| async move { Ok(db.query_opt("SELECT 1 AS made FROM account_creations WHERE id = $1 AND made_by = 'signup'", &[Param::from(account.as_str())]).await?) })
        .await?;
    Ok(made.is_some())
}

struct Progress {
    step: String,
    skipped: bool,
    done: bool,
    version: i64,
}

async fn progress(db: &Db, sub: &str) -> Result<Vec<Progress>, Error> {
    let ids: Vec<String> = STEPS.iter().chain([FINISHED].iter()).map(|s| row_id(sub, s)).collect();
    let found = rows(
        db,
        "SELECT id::text AS id, skipped, done, version::text AS version FROM checklist_progress WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = ANY ($2::uuid[]) AND user_id IS NULL",
        &[Param::from(sub), Param::array(&ids)],
    )
    .await?;
    Ok(STEPS
        .iter()
        .chain([FINISHED].iter())
        .filter_map(|s| {
            let id = row_id(sub, s);
            found.iter().find(|r| r.str("id").as_deref() == Some(id.as_str())).map(|r| Progress {
                step: (*s).to_owned(),
                skipped: r.bool("skipped").unwrap_or(false),
                done: r.bool("done").unwrap_or(false),
                version: r.i64("version").unwrap_or(1),
            })
        })
        .collect())
}

fn sub_of(ctx: &Ctx) -> Result<String, Error> {
    ctx.tenant.sub_account_id.clone().ok_or_else(|| invalid("subAccountId", "Getting started happens in the Account's own business: open that Sub-account (account.home.get marks it operatingBusiness; a single business has only one).").into())
}

async fn answer(ctx: &Ctx, db: &Db, sub: &str) -> Result<Value, Error> {
    let kept_rows = progress(db, sub).await?;
    let saved = |step: &str| kept_rows.iter().find(|p| p.step == step);
    let finished = saved(FINISHED).is_some_and(|p| p.done);
    let offered = !finished && ctx.services.may_do("clients", RoleAction::Edit).await? && offered(ctx, db, sub).await?;
    let mut steps = Vec::new();
    for step in STEPS {
        steps.push(json!({ "id": step, "done": done(ctx, sub, step).await?, "skipped": saved(step).is_some_and(|p| p.skipped) }));
    }
    Ok(json!({ "subAccountId": sub, "offered": offered, "finished": finished, "steps": steps }))
}

async fn get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sub = sub_of(&ctx)?;
    answer(&ctx, db_of(&ctx)?, &sub).await
}

async fn write(ctx: &Ctx, db: &Db, sub: &str, step: &str, skipped: bool, finished: bool, before: Option<&Progress>) -> Result<(), Error> {
    let id = row_id(sub, step);
    let row = one(
        db,
        "INSERT INTO checklist_progress (sub_account_id, account_id, id, user_id, step_id, done, skipped) VALUES ($1, tenancy.account_id(), $2, NULL, $3, $4, $5)
       ON CONFLICT (sub_account_id, account_id, id) DO UPDATE SET done = EXCLUDED.done, skipped = EXCLUDED.skipped, version = checklist_progress.version + 1
       RETURNING version::text AS version",
        &[Param::from(sub), Param::from(id.as_str()), Param::from(step_id(step)), Param::from(finished), Param::from(skipped)],
    )
    .await?;
    ctx.activity.change(ChangeLine::new(
        PROGRESS_KIND,
        &id,
        before.map(|b| json_object(&json!({ "step": step, "skipped": b.skipped, "finished": b.done }))),
        Some(json_object(&json!({ "step": step, "skipped": skipped, "finished": finished }))),
        before.map(|b| b.version),
        row.and_then(|r| r.i64("version")).unwrap_or(1),
    ));
    Ok(())
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sub = sub_of(&ctx)?;
    let db = db_of(&ctx)?;
    let finished = input.get("finished").and_then(Value::as_bool);
    let skipped = input.get("skipped").and_then(Value::as_bool);
    let (step, skipped, finished) = match (text(&input, "step"), skipped, finished) {
        (Some(step), Some(skipped), None) => (step.to_owned(), skipped, false),
        (None, None, Some(finished)) => (FINISHED.to_owned(), false, finished),
        _ => return Err(invalid("step", "Give a step with skipped, or finished on its own.").into()),
    };
    let before = progress(db, &sub).await?.into_iter().find(|p| p.step == step);
    let unchanged = match &before {
        Some(b) => b.skipped == skipped && b.done == finished,
        None => !skipped && !finished,
    };
    if unchanged {
        return Ok(kept(&ctx, answer(&ctx, db, &sub).await?));
    }
    write(&ctx, db, &sub, &step, skipped, finished, before.as_ref()).await?;
    answer(&ctx, db, &sub).await
}

fn shape() -> Schema {
    z::object([
        ("subAccountId", id()),
        ("offered", z::boolean()),
        ("finished", z::boolean()),
        ("steps", z::array(z::object([("id", z::enumeration(&STEPS)), ("done", z::boolean()), ("skipped", z::boolean())]))),
    ])
}

fn get_tool() -> Tool {
    account_tool(Tool {
        name: "get-started.get",
        title: "Read the getting-started steps",
        description: "In the Account's own business (the Sub-account account.home.get marks operatingBusiness, or a single business's one Sub-account): the four short first steps a new sign-up is offered, each done once the thing it sets up exists, never by being ticked: business (its phone, website, address or logo, set with clients.update), channel (an email mailbox, a phone number or another Channel account connected), calendar (a Calendar people book Appointments on, calendars.create) and team (another User or a waiting invitation, users.invite). skipped says a step was put aside with get-started.update. offered says the home page shows them: only in the first 30 days of an Account made by sign-up, until they are finished, and only to someone who may change the business.",
        input: z::object([]),
        output: shape(),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "clients", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(get),
        ..defaults()
    })
}

fn update_tool() -> Tool {
    account_tool(Tool {
        name: "get-started.update",
        title: "Skip a getting-started step or finish them",
        description: "In the Account's own business: puts one getting-started step aside (step with skipped true) or back (skipped false), or finishes them (finished true), after which the home page stops offering them. A step is never ticked by hand: it is done when what it sets up exists. Nothing else in the app waits on these steps.",
        input: z::object([("step", z::enumeration(&STEPS).optional()), ("skipped", z::boolean().optional()), ("finished", z::boolean().optional())]),
        output: shape(),
        scope: ToolScope::SubAccount,
        tables: vec!["checklist_progress"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "clients", action: RoleAction::Edit },
        examples: vec![json!({ "step": "channel", "skipped": true }), json!({ "finished": true })],
        handler: handler(update),
        ..defaults()
    })
}

pub struct ProgressUndo;

#[async_trait]
impl RecordUndoTarget for ProgressUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("clients".to_owned(), RoleAction::Edit))
    }

    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(
            db,
            "SELECT version::text AS version FROM checklist_progress WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2 FOR UPDATE",
            &[Param::from(place.sub_account_id.as_str()), Param::from(id)],
        )
        .await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let flag = |key: &str| state.get(key) == Some(&Value::Bool(true));
        let row = one(
            db,
            "UPDATE checklist_progress SET skipped = $3, done = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2 RETURNING version::text AS version",
            &[Param::from(place.sub_account_id.as_str()), Param::from(id), Param::from(flag("skipped")), Param::from(flag("finished"))],
        )
        .await?;
        Ok(Restored { version: row.and_then(|r| r.i64("version")).unwrap_or(0), ..Restored::default() })
    }
}

pub fn tools() -> Vec<Tool> {
    vec![get_tool(), update_tool()]
}

pub fn register(module: Module) -> Module {
    module.keyed::<dyn RecordUndoTarget>(PROGRESS_KIND, Arc::new(ProgressUndo))
}

pub fn provide(_platform: &Platform) {}

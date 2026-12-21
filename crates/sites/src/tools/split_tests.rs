// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::record::schemas::ID;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{EXAMPLE_ID, Place, changed, db_of, not_found, one, place_of, record_tool, rows};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z::{self, Schema};
use madops_base::{Module, Platform, params};
use serde_json::{Map, Value, json};

use crate::blocks::with_global_blocks;
use madops_base::seams::declared::sites::SiteDrawing;
use crate::deps::{deps, now_iso};
use crate::executables::{CodeChange, build_outside, hold_new_code};
use crate::format::{Files, Problem, page_of, page_path, site_of, write_json};
use crate::save::{SaveOptions, checked, refuse, save_files};
use crate::schemas::document;
use crate::split_tests::SPLIT_KIND;
use crate::store::{LoadOptions, MODULE, require_project, version_of};
use crate::tools::publish::{BuildErr, BuildOptions, build_project};

struct TestRow {
    id: String,
    project_id: String,
    page_id: String,
    variant: Value,
    share_a: Value,
    share_b: Value,
    status: String,
    kept: Option<String>,
    version: i64,
    deleted_at: Option<String>,
}

const SELECT: &str = "SELECT id, project_id, page_id, variant, share_a, share_b, status, kept, version::text AS version, deleted_at FROM sites_split_tests";

impl TestRow {
    fn from_row(row: &madops_base::db::Row) -> Self {
        Self {
            id: row.string("id"),
            project_id: row.string("project_id"),
            page_id: row.string("page_id"),
            variant: row.value("variant"),
            share_a: row.value("share_a"),
            share_b: row.value("share_b"),
            status: row.string("status"),
            kept: row.str("kept"),
            version: row.i64("version").unwrap_or(0),
            deleted_at: row.str("deleted_at"),
        }
    }

    fn out(&self) -> Value {
        json!({
            "id": self.id,
            "projectId": self.project_id,
            "pageId": self.page_id,
            "status": self.status,
            "versions": [
                { "key": "a", "pageId": self.page_id, "share": self.share_a },
                { "key": "b", "pageId": self.page_id, "share": self.share_b },
            ],
            "kept": self.kept,
        })
    }

    fn state(&self) -> Value {
        json!({ "status": self.status, "kept": self.kept, "deletedAt": self.deleted_at })
    }
}

fn split_test() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("projectId", ID.clone()),
        ("pageId", ID.clone()),
        ("status", z::enumeration(&["running", "ended"])),
        ("versions", z::array(z::object([("key", z::string()), ("pageId", ID.clone()), ("share", z::number().int())]))),
        ("kept", z::string().nullable()),
    ])
}

fn shares() -> Schema {
    let share = || z::number().int().min(0.0).max(100.0);
    z::tuple(vec![share(), share()]).refine(|v| v[0].as_f64().unwrap_or(0.0) + v[1].as_f64().unwrap_or(0.0) == 100.0, "The shares must add up to 100, such as 50 and 50.")
}

async fn load_test(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<TestRow>, Error> {
    let sql = format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, params![&place.sub_account_id, &place.account_id, id]).await?.as_ref().map(TestRow::from_row))
}

pub struct SplitTarget(pub Platform);

#[async_trait]
impl RecordUndoTarget for SplitTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(load_test(db, place, record_id, true).await?.map(|r| r.version))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let now = iso_ms(self.0.now());
        let gone = state.is_null();
        let status = state.get("status").and_then(Value::as_str).unwrap_or("ended").to_owned();
        let kept = if gone { Param::from("a") } else { state.get("kept").filter(|k| !k.is_null()).map_or(Param::Null, Param::from) };
        let deleted_at = if gone { Param::from(now.as_str()) } else { state.get("deletedAt").filter(|d| !d.is_null()).map_or(Param::Null, Param::from) };
        let row = one(
            db,
            "UPDATE sites_split_tests SET status = $4, kept = $5, kept_build = CASE WHEN $5::text IS NULL THEN NULL ELSE kept_build END, deleted_at = $6, updated_at = $7, version = version + 1
           WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(record_id), Param::from(status.as_str()), kept, deleted_at, Param::from(now.as_str())],
        )
        .await?;
        Ok(Restored { version: row.and_then(|r| r.i64("version")).unwrap_or(0), ..Restored::default() })
    }
}

pub fn split_undo_targets(platform: &Platform) -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(SPLIT_KIND, Arc::new(SplitTarget(platform.clone())))]
}

fn variant_problem(problem: Problem) -> Problem {
    match problem.path.find("#body") {
        Some(at) => Problem::new(format!("variant.{}", &problem.path[at + 1..]), problem.message),
        None => Problem::new("variant", problem.message),
    }
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let share_a = input["shares"][0].clone();
    let share_b = input["shares"][1].clone();
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let project = require_project(db, &place, input["projectId"].as_str().unwrap_or(""), &now_iso(&ctx), LoadOptions::default()).await?;
    let page_id = input["pageId"].as_str().unwrap_or("");
    let site = site_of(&project.files);
    let Some(entry) = site["pages"].as_array().and_then(|pages| pages.iter().find(|p| p["id"].as_str() == Some(page_id))).cloned() else { return Err(not_found().into()) };
    let entry_id = entry["id"].as_str().unwrap_or("").to_owned();
    if project.live.is_null() {
        return Err(refuse(&[Problem::new("projectId", format!("{} is not published: publish it, then test a second version of its page.", project.name))]));
    }
    let body = input["variant"]["body"].clone();
    let running = one(
        db,
        "SELECT id FROM sites_split_tests WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND page_id = $4 AND status = 'running' AND deleted_at IS NULL",
        params![&place.sub_account_id, &place.account_id, &project.id, &entry_id],
    )
    .await?;
    if let Some(running) = running {
        let same = load_test(db, &place, &running.string("id"), false).await?;
        if let Some(same) = same
            && same.share_a.as_f64() == share_a.as_f64()
            && same.share_b.as_f64() == share_b.as_f64()
            && same_value(&same.variant, &body)
        {
            return Ok(kept(&ctx, same.out()));
        }
        return Err(refuse(&[Problem::new("pageId", "A split test already runs on this page: end it, keeping one version, before starting another.")]));
    }
    let live_version = project.live.get("version").and_then(Value::as_i64).unwrap_or(0);
    let Some(live) = version_of(db, &place, &project.id, live_version).await? else { return Err(not_found().into()) };
    let Some(page) = page_of(&live.files, &entry_id) else { return Err(refuse(&[Problem::new("pageId", "This page is not on the live site yet: publish it first.")])) };
    let mut next_page = page.as_object().cloned().unwrap_or_default();
    next_page.insert("body".into(), body.clone());
    let mut files: Files = live.files.clone();
    files.insert(page_path(&entry_id), Value::String(write_json(&Value::Object(next_page))));
    checked(&all.renderer, &files, Some(&variant_problem)).await?;
    let live_path = site_of(&live.files)["pages"]
        .as_array()
        .and_then(|pages| pages.iter().find(|p| p["id"].as_str() == Some(entry_id.as_str())))
        .and_then(|p| p["path"].as_str().map(str::to_owned))
        .unwrap_or_else(|| entry["path"].as_str().unwrap_or("").to_owned());
    let with_blocks = with_global_blocks(db, &place, &files).await?;
    let work_deps = all.clone();
    let sub = place.sub_account_id.clone();
    let built_row = project.clone();
    let saved_at = now_iso(&ctx);
    let done = build_outside(&ctx, move || {
        Box::pin(async move {
            match build_project(&work_deps, &sub, &built_row, &with_blocks, &saved_at, BuildOptions::default()).await {
                Ok(built) => {
                    let name = work_deps.renderer.file_for(&live_path).await?;
                    Ok(json!({ "html": built.get(&name).and_then(|f| f.get("body")).filter(|b| !b.is_null()).cloned().unwrap_or(json!("")) }))
                }
                Err(failed) => Ok(json!({ "error": failed.to_value() })),
            }
        })
    })
    .await?;
    if let Some(failed) = done.get("error") {
        return Err(match BuildErr::from_value(failed) {
            Some(BuildErr::Failure(failure)) => refuse(&[Problem::new("variant", failure.message)]),
            Some(other) => other.into_error(),
            None => Error::other("the build answered in another shape"),
        });
    }
    let html = done["html"].as_str().unwrap_or("").to_owned();
    if html.is_empty() {
        return Err(refuse(&[Problem::new("variant", "The second version did not render a page.")]));
    }
    let build_id = project.live.get("buildId").and_then(Value::as_str).unwrap_or("").to_owned();
    let live_build = one(db, "SELECT files FROM sites_builds WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, &build_id]).await?;
    let mut next = Map::new();
    next.insert("page/index.html".into(), json!({ "contentType": "text/html; charset=utf-8", "body": html }));
    let live_files = live_build.map(|r| r.value("files")).and_then(|f| f.as_object().cloned());
    hold_new_code(&ctx, &all.renderer, &all.form_base, &[CodeChange { next, live: live_files }]).await?;
    let id = new_id();
    let now = now_iso(&ctx);
    db.execute(
        "INSERT INTO sites_split_tests (sub_account_id, account_id, id, project_id, page_id, variant, variant_html, share_a, share_b, status, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'running', $10, $10)",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id.as_str()),
            Param::from(project.id.as_str()),
            Param::from(entry_id.as_str()),
            Param::from(stringify(&body)),
            Param::from(html.as_str()),
            Param::from(&share_a),
            Param::from(&share_b),
            Param::from(now.as_str()),
        ],
    )
    .await?;
    let Some(row) = load_test(db, &place, &id, false).await? else { return Err(Error::other("a new split test came back empty")) };
    changed(&ctx, SPLIT_KIND, &id, None, (&row.state(), 1));
    Ok(row.out())
}

async fn end(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let keep = input["keep"].as_str().unwrap_or("").to_owned();
    if keep != "a" && keep != "b" {
        return Err(refuse(&[Problem::new("keep", "Keep a (the page as it was) or b (the second version).")]));
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let Some(row) = load_test(db, &place, input["id"].as_str().unwrap_or(""), true).await?.filter(|r| r.deleted_at.is_none()) else { return Err(not_found().into()) };
    if row.status == "ended" {
        if row.kept.as_deref() == Some(keep.as_str()) {
            return Ok(kept(&ctx, row.out()));
        }
        return Err(refuse(&[Problem::new("keep", format!("This test already ended, keeping version {}.", row.kept.as_deref().unwrap_or("")))]));
    }
    let project = require_project(db, &place, &row.project_id, &now, LoadOptions { lock: true, trash: false }).await?;
    let mut kept_build: Option<String> = None;
    if keep == "b" {
        if let Some(page) = page_of(&project.files, &row.page_id) {
            let mut next = page.as_object().cloned().unwrap_or_default();
            next.insert("body".into(), row.variant.clone());
            let mut files = project.files.clone();
            files.insert(page_path(&row.page_id), Value::String(write_json(&Value::Object(next))));
            save_files(&ctx, &all.renderer, db, &place, &project, &files, &now, SaveOptions { summary: "Kept the second version of a split test".to_owned(), ..SaveOptions::default() }).await?;
        }
        kept_build = project.live.get("buildId").and_then(Value::as_str).map(str::to_owned);
    }
    let saved = one(
        db,
        "UPDATE sites_split_tests SET status = 'ended', kept = $4, kept_build = $5, ended_at = $6, updated_at = $6, version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(row.id.as_str()),
            Param::from(keep.as_str()),
            kept_build.as_deref().map_or(Param::Null, Param::from),
            Param::from(now.as_str()),
        ],
    )
    .await?;
    let Some(after) = load_test(db, &place, &row.id, false).await? else { return Err(Error::other("the split test vanished during the call")) };
    changed(&ctx, SPLIT_KIND, &row.id, Some((&row.state(), row.version)), (&after.state(), saved.and_then(|r| r.i64("version")).unwrap_or(0)));
    Ok(after.out())
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let project = require_project(db, &place, input["projectId"].as_str().unwrap_or(""), &now_iso(&ctx), LoadOptions::default()).await?;
    let found = rows(
        db,
        &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND ($4::uuid IS NULL OR page_id = $4) AND deleted_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 100"),
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(project.id.as_str()), input.get("pageId").and_then(Value::as_str).map_or(Param::Null, Param::from)],
    )
    .await?;
    let tests: Vec<Value> = found.iter().map(|r| TestRow::from_row(r).out()).collect();
    Ok(json!({ "tests": tests }))
}

pub fn tools() -> Vec<Tool> {
    let edit = || Permission { module: MODULE, action: RoleAction::Edit };
    vec![
        record_tool(Tool {
            name: "sites.split-tests.start",
            title: "Start a split test",
            description: "Adds a second version (variant, a page in our page format) to a published page, such as a funnel step, and sets each version's share of visitors (shares, adding up to 100). It takes effect at once, with no publish: a visitor sees the same version each time they return, their visits record which (sites.visits.record), and sites.analytics.query by version counts views and conversions to the next step apart. One test runs on a page at a time.",
            input: z::object([("projectId", ID.clone()), ("pageId", ID.clone()), ("variant", document()), ("shares", shares())]),
            output: split_test(),
            tables: vec!["sites_split_tests"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            includes: vec!["send-limits.check"],
            examples: vec![json!({ "projectId": EXAMPLE_ID, "pageId": EXAMPLE_ID, "variant": { "format": 1, "kind": "web", "body": [{ "type": "section", "children": [{ "type": "heading", "props": { "text": "Second version" } }] }] }, "shares": [50, 50] })],
            handler: handler(start),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.split-tests.end",
            title: "End a split test",
            description: "Ends a split test, keeping one version (keep: a, the page as it was, or b, the second version), which then every visitor gets. Keeping the second puts it in the draft as a new version (the first stays an earlier version) and serves it at once until the project is published again. The test's figures stay readable through sites.analytics.query by version.",
            input: z::object([("id", ID.clone()), ("keep", z::string())]),
            output: split_test(),
            tables: vec!["sites_split_tests", "sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            examples: vec![json!({ "id": EXAMPLE_ID, "keep": "b" })],
            handler: handler(end),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.split-tests.list",
            title: "List a project's split tests",
            description: "A project's split tests (or one page's: pageId), newest first: each running or ended, its two versions with their shares of visitors, and the one kept once ended. Their figures are sites.analytics.query by version.",
            input: z::object([("projectId", ID.clone()), ("pageId", ID.clone().optional())]),
            output: z::object([("tests", z::array(split_test()))]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "projectId": EXAMPLE_ID })],
            handler: handler(list),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}

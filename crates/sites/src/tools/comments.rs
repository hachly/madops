// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use super::canvas::{Source, stale, text};
use super::editor::project_of_input;
use crate::deps::now_iso;
use crate::save::refuse_one;
use crate::store::{LoadOptions, MODULE, require_project};
use madops_base::context::{CallResult, Ctx};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::stringify;
use madops_base::record::{EXAMPLE_ID, changed, db_of, one, place_of, record_tool, rows, schemas::ID};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::{Module, params, z};
use serde_json::{Value, json};

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = text(&input, "projectId");
    require_project(db, &place, id, &now_iso(&ctx), LoadOptions::default()).await?;
    let found = rows(
        db,
        "SELECT thread FROM sites_page_comments WHERE sub_account_id=$1 AND account_id=$2 AND project_id=$3 AND page_id=$4 ORDER BY created_at,id",
        params![&place.sub_account_id, &place.account_id, id, text(&input, "pageId")],
    )
    .await?;
    Ok(json!({"threads":found.iter().map(|r|r.value("thread")).collect::<Vec<_>>() }))
}

async fn write(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let page = text(&input, "pageId");
    let project = require_project(db, &place, text(&input, "projectId"), &now, LoadOptions { lock: true, ..Default::default() }).await?;
    let existing = input["threadId"].as_str();
    let (id, mut thread, version) = if let Some(id) = existing {
        let row = one(
            db,
            "SELECT thread,version::text AS version FROM sites_page_comments WHERE sub_account_id=$1 AND account_id=$2 AND project_id=$3 AND page_id=$4 AND id=$5 FOR UPDATE",
            params![&place.sub_account_id, &place.account_id, &project.id, page, id],
        )
        .await?
        .ok_or_else(stale)?;
        (id.to_owned(), row.value("thread"), row.i64("version").unwrap_or(0))
    } else {
        if input["expectedVersion"] != project.draft_version {
            return Err(stale());
        }
        let target = text(&input, "target");
        if Source::read(&project.files, page)?.find(target).is_err() {
            return Err(refuse_one("target", format!("This page has no element {target}. Read the canvas again and use one of its element ids.")));
        }
        let id = new_id();
        let thread = json!({"id":id,"target":target,"revision":project.draft_version,"pageId":page,"projectId":project.id,"resolved":false,"messages":[]});
        (id, thread, 0)
    };
    let before = thread.clone();
    if let Some(body) = input["body"].as_str() {
        let principal = &ctx.tenant.principal;
        let mut author = "Assistant".to_owned();
        if principal.kind == PrincipalKind::User {
            author = "Team member".into();
            if let CallResult::Ok { data, .. } = ctx.tools().call("users.get", json!({"id":principal.id})).await?
                && let Some(name) = data["name"].as_str()
            {
                author = name.to_owned()
            }
        }
        let messages = thread["messages"].as_array_mut().ok_or_else(stale)?;
        if messages.len() >= 200 {
            return Err(refuse_one("threadId", "Start a new thread after 200 replies."));
        }
        messages.push(json!({"body":body,"author":author,"by":principal.id,"createdAt":now,"revision":project.draft_version}));
    } else if existing.is_none() || !input["resolved"].is_boolean() {
        return Err(refuse_one("body", "Write a comment first."));
    }
    if let Some(value) = input["resolved"].as_bool() {
        thread["resolved"] = json!(value)
    }
    if existing.is_some() {
        db.execute(
            "UPDATE sites_page_comments SET thread=$6,version=version+1 WHERE sub_account_id=$1 AND account_id=$2 AND project_id=$3 AND page_id=$4 AND id=$5",
            params![&place.sub_account_id, &place.account_id, &project.id, page, &id, stringify(&thread)],
        )
        .await?;
    } else {
        db.execute(
            "INSERT INTO sites_page_comments(sub_account_id,account_id,project_id,page_id,id,thread,created_at) VALUES($1,$2,$3,$4,$5,$6,$7)",
            params![&place.sub_account_id, &place.account_id, &project.id, page, &id, stringify(&thread), &now],
        )
        .await?;
    }
    changed(&ctx, "sites-comment", &id, existing.map(|_| (&before, version)), (&thread, version + 1));
    Ok(json!({"thread":thread}))
}
pub fn wire(module: Module) -> Module {
    module.tools(vec![
        record_tool(Tool {
            name: "sites.comments.list",
            title: "Read Site comments",
            description: "Read pinned conversations for one page, including resolved threads. Match target to a current canvas element id. A missing target needs reattachment.",
            input: z::object([("projectId", ID.clone()), ("pageId", ID.clone())]),
            output: z::object([("threads", z::array(z::unknown()))]),
            action_class: ActionClass::Read,
            permission: Permission {
                module: MODULE,
                action: RoleAction::View,
            },
            limited_object: project_of_input(),
            examples: vec![json!({"projectId":EXAMPLE_ID,"pageId":EXAMPLE_ID})],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.comments.write",
            title: "Comment on a Site",
            description: "Pin a comment to a canvas target at expectedVersion, or pass threadId to reply or set resolved. Only team members who can edit this Site can comment.",
            input: z::object([
                ("projectId", ID.clone()),
                ("pageId", ID.clone()),
                ("expectedVersion", z::number().int().positive().optional()),
                ("target", z::string().max(250).optional()),
                ("body", z::string().trim().min(1).max(2000).optional()),
                ("threadId", ID.clone().optional()),
                ("resolved", z::boolean().optional()),
            ]),
            output: z::object([("thread", z::unknown())]),
            tables: vec!["sites_page_comments"],
            undo: UndoRule::none("Resolve or reopen this discussion with sites.comments.write."),
            action_class: ActionClass::Irreversible,
            permission: Permission {
                module: MODULE,
                action: RoleAction::Edit,
            },
            limited_object: project_of_input(),
            examples: vec![json!({"projectId":EXAMPLE_ID,"pageId":EXAMPLE_ID,"threadId":EXAMPLE_ID,"body":"Use the new portrait here."})],
            handler: handler(write),
            ..Tool::default()
        }),
    ])
}

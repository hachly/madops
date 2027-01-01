// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use super::canvas::{DRAWN_WITH, render, require_same_page, stale, text};
use super::editor::project_of_input;
use super::publish::{hash_token, preview_token};
use crate::deps::{deps, now_iso};
use crate::store::{LoadOptions, MODULE, require_project};
use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::stringify;
use madops_base::kit::{NewPublicToken, add_public_token, bare_token, bearer_text, remove_public_token};
use madops_base::record::{EXAMPLE_ID, changed, db_of, not_found, one, place_of, record_tool, schemas::ID};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, PublicToken, RoleAction, Tool, UndoRule, VisitorEntry, handler};
use madops_base::{Module, params, z};
use serde_json::{Value, json};
use std::sync::Arc;

const TOKEN: &str = "sites.review";
const KIND: &str = "sites-page-review";

fn token(ctx: &Ctx, id: &str) -> Result<String, Error> {
    Ok(preview_token(&deps(ctx)?.preview_key()?, &format!("sites.review:{id}")))
}

async fn link(input: Value, ctx: Ctx, write:bool) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project = text(&input, "projectId");
    let page = text(&input, "pageId");
    let action = if write {text(&input,"action")}else{""};
    let row = require_project(
        db,
        &place,
        project,
        &now_iso(&ctx),
        LoadOptions {
            lock: !action.is_empty(),
            ..Default::default()
        },
    )
    .await?;
    let current=one(db,"SELECT id::text,revision::text FROM sites_page_reviews WHERE sub_account_id=$1 AND account_id=$2 AND project_id=$3 AND page_id=$4 AND snapshot IS NOT NULL",params![&place.sub_account_id,&place.account_id,project,page]).await?;
    if let Some(current) = current {
        let id = current.string("id");
        let version = current.i64("revision").unwrap_or(0);
        let secret = token(&ctx, &id)?;
        if action.is_empty() {
            return Ok(json!({"link":{"id":id,"version":version,"token":secret}}));
        }
        if action == "create" && input["expectedVersion"] == version {
            return Ok(kept(&ctx, json!({"link":{"id":id,"version":version,"token":secret}})));
        }
        if action == "create" {
            return Err(crate::save::refuse_one("action", format!("This page already has a review link for version {version}. Revoke it before sharing again.")));
        }
        if input["reviewId"] != id {
            return Err(stale());
        }
        remove_public_token(db, TOKEN, &secret).await?;
        db.execute(
            "UPDATE sites_page_reviews SET snapshot=NULL WHERE sub_account_id=$1 AND account_id=$2 AND id=$3",
            params![&place.sub_account_id, &place.account_id, &id],
        )
        .await?;
        let mut details = json!({"projectId":project,"pageId":page,"version":version,"active":true});
        let before = details.clone();
        details["active"] = json!(false);
        changed(&ctx, KIND, &id, Some((&before, 1)), (&details, 2));
        return Ok(json!({"link":null}));
    }
    if action.is_empty() {
        return Ok(json!({"link":null}));
    }
    if action != "create" {
        return Err(stale());
    }
    require_same_page(db, &place, &row, &input, page, "").await?;
    let id = new_id();
    let secret = token(&ctx, &id)?;
    let version = row.draft_version;
    let mut snapshot = render(&ctx, &row, &row.files, page, version, "").await?;
    for field in snapshot["elements"].as_array_mut().ok_or_else(stale)? {
        field
            .as_object_mut()
            .ok_or_else(stale)?
            .retain(|name, _| matches!(name.as_str(), "id" | "field" | "path" | "component"));
    }
    snapshot.as_object_mut().ok_or_else(stale)?.remove("file");
    snapshot["name"] = json!(row.name);
    add_public_token(
        db,
        &NewPublicToken {
            kind: TOKEN.into(),
            value: Some(secret.clone()),
            plain: true,
            ..Default::default()
        },
    )
    .await?;
    db.execute("INSERT INTO sites_page_reviews(sub_account_id,account_id,project_id,page_id,id,revision,token_sha256,snapshot) VALUES($1,$2,$3,$4,$5,$6::text::bigint,$7,$8)",params![&place.sub_account_id,&place.account_id,project,page,&id,version.to_string(),hash_token(&secret),stringify(&snapshot)]).await?;
    changed(
        &ctx,
        KIND,
        &id,
        None,
        (&json!({"projectId":project,"pageId":page,"version":version,"active":true}), 1),
    );
    Ok(json!({"link":{"id":id,"version":version,"token":secret}}))
}

async fn guest(input: Value, ctx: Ctx, write:bool) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;

    let lock = if write { " FOR UPDATE OF r" } else { "" };
    let current=one(db,&format!("SELECT r.snapshot,r.id::text,r.project_id::text,r.page_id::text,r.revision::text FROM sites_page_reviews r JOIN sites_projects p ON (p.sub_account_id,p.account_id,p.id)=(r.sub_account_id,r.account_id,r.project_id) WHERE r.sub_account_id=$1 AND r.account_id=$2 AND r.token_sha256=$3 AND r.snapshot IS NOT NULL AND p.deleted_at IS NULL AND p.purged_at IS NULL{lock}"),params![&place.sub_account_id,&place.account_id,hash_token(bare_token(text(&input,"token")))]).await?.ok_or_else(not_found)?;
    let snapshot = current.value("snapshot");
    if !write {
        return Ok(json!({"canvas":snapshot}));
    }
    let target = text(&input, "target");
    if !snapshot["elements"]
        .as_array()
        .is_some_and(|fields| fields.iter().filter(|v| v["id"] == target).count() == 1)
    {
        return Err(stale());
    }
    let now = now_iso(&ctx);
    let id = new_id();
    let project = current.string("project_id");
    let page = current.string("page_id");
    let version = current.i64("revision").unwrap_or(0);
    let thread = json!({"id":id,"target":target,"revision":version,"pageId":page,"projectId":project,"reviewId":current.string("id"),"resolved":false,"messages":[{"body":input["body"],"author":"Reviewer","createdAt":now,"revision":version}]});
    db.execute(
        "INSERT INTO sites_page_comments(sub_account_id,account_id,project_id,page_id,id,thread,created_at) VALUES($1,$2,$3,$4,$5,$6,$7)",
        params![&place.sub_account_id, &place.account_id, &project, &page, &id, stringify(&thread), &now],
    )
    .await?;
    changed(&ctx, "sites-comment", &id, None, (&thread, 1));
    Ok(json!({"sent":true}))
}

fn visitor() -> Tool {
    Tool {
        principals: vec![PrincipalKind::Visitor],
        permission: Permission {
            module: MODULE,
            action: RoleAction::View,
        },
        visitor: Some(VisitorEntry {
            turnstile: false,
            token: Arc::new(|input| {
                Some(PublicToken {
                    kind: TOKEN.into(),
                    value: bare_token(text(input, "token")).into(),
                })
            }),
            host: false,
            portal_host: false,
            form_on: None,
            may_call: vec![],
            own_object: false,
            proves: None,
            allowed_hosts: None,
        }),
        ..Tool::default()
    }
}

pub fn wire(module: Module) -> Module {
    let scope = [("projectId", ID.clone()), ("pageId", ID.clone())];
    let mut sharing = scope.to_vec();
    sharing.extend([
        ("action", z::enumeration(&["create", "revoke"])),
        ("reviewId", ID.clone().optional()),
        ("expectedVersion", z::number().int().positive().optional()),
    ]);
    let permission = || Permission {
        module: MODULE,
        action: RoleAction::Edit,
    };
    let output = z::object([("link", z::unknown().nullable())]);
    let secret = bearer_text(z::string().min(48).max(56));
    module.tools(vec![
        record_tool(Tool{name:"sites.reviews.get",title:"Read a Site review link",description:"Read the current private review link for this page. Share only with intended reviewers.",input:z::object(scope),output:output.clone(),permission:permission(),limited_object:project_of_input(),action_class:ActionClass::Read,examples:vec![json!({"projectId":EXAMPLE_ID,"pageId":EXAMPLE_ID})],handler:handler(|input,ctx|link(input,ctx,false)),..Tool::default()}),
        record_tool(Tool{name:"sites.reviews.share",title:"Share a page for review",description:"Create a view and comment link for this page at expectedVersion, or revoke the current link by reviewId. The snapshot stays on this version.",input:z::object(sharing),output,includes:DRAWN_WITH.to_vec(),permission:permission(),limited_object:project_of_input(),action_class:ActionClass::Irreversible,tables:vec!["sites_page_reviews","tenancy.public_tokens"],undo:UndoRule::none("Revoke the link to stop further access."),examples:vec![json!({"projectId":EXAMPLE_ID,"pageId":EXAMPLE_ID,"action":"create","expectedVersion":1})],handler:handler(|input,ctx|link(input,ctx,true)),..Tool::default()}),
        record_tool(Tool{name:"sites.reviews.open",title:"View a shared page",description:"Open a read-only page snapshot using its review token.",input:z::object([("token",secret.clone())]),output:z::object([("canvas",z::unknown())]),action_class:ActionClass::Read,examples:vec![json!({"token":"a".repeat(48)})],handler:handler(|input,ctx|guest(input,ctx,false)),..visitor()}),
        record_tool(Tool{name:"sites.reviews.comment",title:"Leave feedback on a shared page",description:"Pin feedback to an element of a single shared page revision. Only the Site team can read the discussion.",input:z::object([("token",secret),("target",z::string().min(1).max(250)),("body",z::string().trim().min(1).max(2000))]),output:z::object([("sent",z::boolean())]),tables:vec!["sites_page_comments"],action_class:ActionClass::Irreversible,undo:UndoRule::none("The Site team can resolve the comment."),examples:vec![json!({"token":"a".repeat(48),"target":"heading","body":"Use the shorter heading."})],handler:handler(|input,ctx|guest(input,ctx,true)),..visitor()})
    ])
}

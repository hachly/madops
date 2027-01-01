// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::js::encode_uri_component;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::{EXAMPLE_ID, ID, db_of, invalid, one, place_of, record_tool};
use madops_base::seams::pages::{Kind, RenderError};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::projects::project_schema;
use crate::render::{web_options, web_page, words};
use crate::store::{self, project_out};

async fn publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = store::require(db, &place, input["id"].as_str().unwrap_or_default(), true).await?;
    let kind: Kind = serde_json::from_value(row.value("kind"))?;
    if kind != Kind::Web {
        return Err(invalid("id", format!("Only web pages publish; this project is {}.", words(kind))).into());
    }
    let version = input["version"].as_i64().or_else(|| row.i64("draft_version")).unwrap_or_default();
    let saved = store::version(db, &place, &row, version).await?;
    let source = saved.value("pages");
    let pages = source.as_array().filter(|pages| !pages.is_empty()).ok_or_else(|| invalid("id", "This project has no page to publish."))?;
    let options = web_options(&ctx, &place, &source, saved.string("name"), &saved.value("styles"), None).await?;
    let mut files = json!({});
    for page in pages {
        let html = web_page(&ctx, page["document"].clone(), options.clone()).await.map_err(|e| match e {
            RenderError::Refusal(r) => Error::from(invalid("id", format!("The page did not build: {}", r.message))),
            RenderError::Failed(e) => e,
        })?;
        let path = page["path"].as_str().unwrap_or_default().split('/').map(encode_uri_component).collect::<Vec<_>>().join("/");
        let file = json!({"contentType":"text/html; charset=utf-8","body":html});
        if path != "index" && files["index.html"].is_null() {
            files["index.html"] = file.clone();
        }
        files[format!("{path}.html")] = file;
    }
    let live = row.value("live");
    if live["version"] == version {
        let current = one(
            db,
            "SELECT 1 FROM builder_builds WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND files = $4",
            params![&place.sub_account_id, &place.account_id, &live["buildId"], Param::json(&files)],
        )
        .await?;
        if current.is_some() {
            return Ok(kept(&ctx, project_out(&ctx, &row)?));
        }
    }
    let build_id = new_id();
    let now = iso_ms(ctx.now());
    db.query(
        "INSERT INTO builder_builds (sub_account_id, account_id, id, project_id, version, files, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7)",
        params![&place.sub_account_id, &place.account_id, &build_id, row.string("id"), version, Param::json(&files), &now],
    )
    .await?;
    let mut next = store::state(&row);
    next["live"] = json!({"version":version,"buildId":build_id,"publishedAt":now});
    store::change(&ctx, db, &place, &row, &next, &now).await
}

async fn unpublish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = store::require(db, &place, input["id"].as_str().unwrap_or_default(), true).await?;
    if row.value("live").is_null() {
        return Ok(kept(&ctx, project_out(&ctx, &row)?));
    }
    let mut next = store::state(&row);
    next["live"] = Value::Null;
    store::change(&ctx, db, &place, &row, &next, &iso_ms(ctx.now())).await
}

pub fn tools() -> Vec<Tool> {
    const PUBLISH: Permission = Permission { module: "builder", action: RoleAction::Publish };
    vec![
        record_tool(Tool {
            name: "builder.projects.publish",
            title: "Publish a web page",
            description: "Builds a web project's draft (or the version named) to static files in the render sandbox and serves them at its address on the publish domain, which shares no cookies with the app. The address stays the same with every publish; the live page keeps its version while the draft changes. A failed build changes nothing. Only web pages publish.",
            input: z::object([("id", ID.clone()), ("version", z::number().int().positive().optional())]),
            output: project_schema(),
            tables: vec!["builder_projects", "builder_builds"],
            action_class: ActionClass::Reversible,
            includes: vec!["phone-numbers.list"],
            permission: PUBLISH,
            examples: vec![json!({"id":EXAMPLE_ID})],
            handler: handler(publish),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "builder.projects.unpublish",
            title: "Unpublish a web page",
            description: "Takes a web page off its address, which then answers not found. The draft and its versions stay; publishing again puts it back at the same address. A page that is not live stays as it is.",
            input: z::object([("id", ID.clone())]),
            output: project_schema(),
            tables: vec!["builder_projects"],
            action_class: ActionClass::Reversible,
            permission: PUBLISH,
            examples: vec![json!({"id":EXAMPLE_ID})],
            handler: handler(unpublish),
            ..Tool::default()
        }),
    ]
}

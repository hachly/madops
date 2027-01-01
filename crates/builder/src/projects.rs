// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::{Ctx, kept};
use madops_base::db::Row;
use madops_base::error::{Error, FieldProblem, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, same_value};
use madops_base::record::{EXAMPLE_ID, ID, changed, db_of, invalid, list_key, place_of, read_cursor, record_tool, write_cursor};
use madops_base::seams::pages::{FORMAT_VERSION, Kind, Problem, STARTERS, check_document, check_styles, document_schema, kind_schema, starter};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::store::{self, PROJECT_KIND, project_out};

const MAX_PAGES: usize = 50;

fn problem(path: impl Into<String>, message: impl Into<String>) -> Problem {
    Problem { path: path.into(), message: message.into() }
}

pub fn refuse(problems: Vec<Problem>) -> Result<(), Error> {
    let message = match problems.as_slice() {
        [] => return Ok(()),
        [one] => one.message.clone(),
        many => format!("{} problems: {}", many.len(), many.iter().map(|p| format!("{}: {}", p.path, p.message)).collect::<Vec<_>>().join(" ")),
    };
    let fields = problems.into_iter().map(|p| FieldProblem::new(p.path, p.message)).collect();
    Err(ToolError::invalid(message).with_fields(fields).into())
}

fn check_pages(kind: Kind, pages: &[Value], problems: &mut Vec<Problem>) -> Result<(), Error> {
    let mut seen = HashSet::new();
    for (i, page) in pages.iter().enumerate() {
        let path = page["path"].as_str().unwrap_or_default();
        if !seen.insert(path) {
            problems.push(problem(format!("pages.{i}.path"), format!("Two pages have the path \"{path}\".")));
        }
        let document = serde_json::from_value(page["document"].clone())?;
        problems.extend(check_document(&document, &format!("pages.{i}.document"), Some(kind))?);
    }
    Ok(())
}

fn check_count(pages: &[Value], problems: &mut Vec<Problem>) {
    if pages.len() > MAX_PAGES {
        problems.push(problem("pages", format!("A project holds at most {MAX_PAGES} pages.")));
    }
}

fn saved_by(ctx: &Ctx, now: &str) -> Value {
    let p = &ctx.tenant.principal;
    json!({"kind": p.kind.as_str(), "id": p.id, "onBehalfOf": p.on_behalf_of, "at": now})
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let kind: Kind = serde_json::from_value(input["kind"].clone())?;
    let mut problems = Vec::new();
    let mut pages = input["pages"].as_array().cloned().unwrap_or_default();
    if let Some(id) = input["starter"].as_str() {
        match starter(id) {
            None => {
                let layouts = STARTERS.iter().map(|s| s.id.as_str()).collect::<Vec<_>>().join(", ");
                problems.push(problem("starter", format!("There is no ready layout \"{id}\". The layouts are: {layouts}.")));
            }
            Some(s) if s.kind != kind => problems
                .push(problem("starter", format!("The {} layout ({id}) is for {} documents, not {}.", s.name.to_lowercase(), s.kind.as_str(), kind.as_str()))),
            Some(s) if input.get("pages").is_none() => pages.push(json!({"path":"index", "document":s.document})),
            _ => {}
        }
    } else if input.get("pages").is_none() {
        pages.push(json!({"path":"index", "document":{"format":FORMAT_VERSION, "kind":kind, "body":[]}}));
    }
    let tokens = input["styles"]["tokens"].as_object().cloned().unwrap_or_default();
    check_pages(kind, &pages, &mut problems)?;
    check_count(&pages, &mut problems);
    problems.extend(check_styles(&tokens, "styles.tokens"));
    if pages.is_empty() {
        problems.push(problem("pages", "A project needs at least one page."));
    }
    refuse(problems)?;
    let id = new_id();
    let now = iso_ms(ctx.now());
    let state = json!({
        "name": input["name"], "kind": kind, "styles": {"tokens": tokens}, "pages": pages, "draftVersion": 1,
        "starter": input["starter"], "live": null, "savedBy": saved_by(&ctx, &now), "deletedAt": null,
    });
    store::insert(db, &place, &id, &state, &now).await?;
    changed(&ctx, PROJECT_KIND, &id, None, (&state, 1));
    let row = store::load(db, &place, &id, false, false).await?.ok_or_else(|| Error::other("the new project is missing"))?;
    project_out(&ctx, &row)
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = store::require(db_of(&ctx)?, &place_of(&ctx.tenant)?, input["id"].as_str().unwrap_or_default(), false).await?;
    project_out(&ctx, &row)
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let kind = input["kind"].as_str();
    let key = list_key(&json!({"list":"builder.projects.list", "kind":kind}));
    let offset = input["cursor"].as_str().map(|cursor| read_cursor(cursor, &key)).transpose()?.unwrap_or(0);
    let limit = input["limit"].as_i64().unwrap_or(50);
    let found = store::list(db_of(&ctx)?, &place_of(&ctx.tenant)?, kind, limit, offset).await?;
    let projects = found.iter().take(limit as usize).map(|row| project_out(&ctx, row)).collect::<Result<Vec<_>, _>>()?;
    let cursor = (found.len() > limit as usize).then(|| write_cursor(offset + limit, &key));
    Ok(json!({"projects": projects, "cursor": cursor}))
}

pub fn page_names(pages: &[Value]) -> String {
    pages.iter().filter_map(|page| page["path"].as_str()).collect::<Vec<_>>().join(", ")
}

async fn save_draft(ctx: &Ctx, row: &Row, mut next: Value) -> Result<Value, Error> {
    let now = iso_ms(ctx.now());
    next["draftVersion"] = json!(row.i64("draft_version").unwrap_or_default() + 1);
    next["savedBy"] = saved_by(ctx, &now);
    store::change(ctx, db_of(ctx)?, &place_of(&ctx.tenant)?, row, &next, &now).await
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = store::require(db_of(&ctx)?, &place_of(&ctx.tenant)?, input["id"].as_str().unwrap_or_default(), true).await?;
    let draft = row.i64("draft_version").unwrap_or_default();
    if let Some(expected) = input["expectedVersion"].as_i64()
        && expected != draft
    {
        return Err(invalid(
            "expectedVersion",
            format!("This project changed since version {expected}: it is at version {draft} now. Read it again and save from there."),
        )
        .into());
    }
    let mut next = store::state(&row);
    let mut pages = next["pages"].as_array().cloned().unwrap_or_default();
    let edits = input["pages"].as_array().map(Vec::as_slice).unwrap_or_default();
    for page in edits {
        if let Some(old) = pages.iter_mut().find(|p| p["path"] == page["path"]) {
            *old = page.clone();
        } else {
            pages.push(page.clone());
        }
    }
    let mut problems = Vec::new();
    for (i, path) in input["removePages"].as_array().into_iter().flatten().enumerate() {
        if let Some(at) = pages.iter().position(|p| p["path"] == *path) {
            pages.remove(at);
        } else {
            problems.push(problem(
                format!("removePages.{i}"),
                format!("This project has no page \"{}\". Its pages are: {}.", path.as_str().unwrap_or_default(), page_names(&pages)),
            ));
        }
    }
    if pages.is_empty() {
        problems.push(problem("removePages", "A project keeps at least one page."));
    }
    check_pages(serde_json::from_value(next["kind"].clone())?, edits, &mut problems)?;
    if let Some(tokens) = input["styles"]["tokens"].as_object() {
        problems.extend(check_styles(tokens, "styles.tokens"));
    }
    check_count(&pages, &mut problems);
    refuse(problems)?;
    let name = input.get("name").unwrap_or(&next["name"]);
    let styles = input.get("styles").unwrap_or(&next["styles"]);
    let pages = Value::Array(pages);
    if name == &next["name"] && same_value(&styles["tokens"], &next["styles"]["tokens"]) && same_value(&pages, &next["pages"]) {
        return Ok(kept(&ctx, project_out(&ctx, &row)?));
    }
    if input.get("expectedVersion").is_none() && ctx.not_by_a_person() {
        return Err(invalid(
            "expectedVersion",
            format!(
                "Read the project with builder.projects.get and send its draft version ({draft} now) as expectedVersion, so newer work is not overwritten."
            ),
        )
        .into());
    }
    let styles = json!({"tokens": styles["tokens"]});
    next["name"] = name.clone();
    next["styles"] = styles;
    next["pages"] = pages;
    save_draft(&ctx, &row, next).await
}

async fn versions(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = store::require(db, &place, input["projectId"].as_str().unwrap_or_default(), false).await?;
    let found = store::versions(db, &place, &row).await?;
    let versions: Vec<_> = found.iter().map(|v| json!({
        "version":v.value("version"), "savedAt":v.value("saved_at"), "savedBy":{"kind":v.string("saved_by_kind"), "id":v.string("saved_by_id")}, "onBehalfOf":v.value("on_behalf_of")
    })).collect();
    Ok(json!({"versions": versions}))
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = store::require(db, &place, input["projectId"].as_str().unwrap_or_default(), true).await?;
    let saved = store::version(db, &place, &row, input["version"].as_i64().unwrap_or_default()).await?;
    let mut next = store::state(&row);
    let fields = ["name", "styles", "pages"];
    if fields.iter().all(|key| same_value(&saved.value(key), &next[*key])) {
        return Ok(kept(&ctx, project_out(&ctx, &row)?));
    }
    for key in fields {
        next[key] = saved.value(key);
    }
    save_draft(&ctx, &row, next).await
}

fn page_file() -> Schema {
    z::object([("path", z::string().trim().min(1).max(200)), ("document", document_schema())])
}

fn positive() -> Schema {
    z::number().int().positive()
}

pub fn project_schema() -> Schema {
    let live = z::object([("version", positive()), ("url", z::url()), ("publishedAt", z::bounded_instant())]);
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("kind", kind_schema()),
        ("styles", z::object([("tokens", z::record(z::string(), z::string()))])),
        ("pages", z::array(page_file())),
        ("version", positive()),
        ("starter", z::string().nullable()),
        ("live", live.nullable()),
        ("createdAt", z::bounded_instant()),
        ("updatedAt", z::bounded_instant()),
    ])
}

pub fn tools() -> Vec<Tool> {
    const VIEW: Permission = Permission { module: "builder", action: RoleAction::View };
    const EDIT: Permission = Permission { module: "builder", action: RoleAction::Edit };
    let name = z::string().trim().min(1).max(255);
    let styles = z::object([("tokens", z::record(z::string(), z::string()).default(json!({})))]).optional();
    let pages = z::array(page_file()).optional();
    let version = z::object([
        ("version", positive()),
        ("savedAt", z::bounded_instant()),
        ("savedBy", z::object([("kind", z::string()), ("id", z::string())])),
        ("onBehalfOf", z::string().nullable()),
    ]);
    let body = json!([
        {"type":"heading","props":{"text":"Welcome {{contact.first_name|there}}"}},
        {"type":"text","props":{"text":"Thanks for joining us."}},
        {"type":"button","props":{"text":"Book a call","href":"https://example.com/book"}},
    ]);
    vec![
        record_tool(Tool {
            name: "builder.projects.create",
            title: "Save a new page, email or print document",
            description: "Saves a new project of one kind (web, email or print): a style file (token overrides in styles.tokens) and page files, each { path, document } in the page format. Without pages it starts from a ready layout (starter, see builder.starters.list) or one empty page \"index\". Every page is checked against the format and the kind's component set; a refusal lists every problem at once, each with its path. Version 1 comes back.",
            input: z::object([
                ("name", name.clone()),
                ("kind", kind_schema()),
                ("styles", styles.clone()),
                ("pages", pages.clone()),
                ("starter", z::string().optional()),
            ]),
            output: project_schema(),
            tables: vec!["builder_projects", "builder_versions"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "builder", action: RoleAction::Create },
            examples: vec![
                json!({"name":"Welcome","kind":"email","pages":[{"path":"index","document":{"format":FORMAT_VERSION,"kind":"email","body":body}}]}),
                json!({"name":"Home","kind":"web","starter":"blank-page"}),
                json!({"name":"Invoice layout","kind":"print","starter":"invoice"}),
            ],
            handler: handler(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "builder.projects.get",
            title: "Read a project",
            description: "A project as its draft is now: its kind, styles, page files, version, the layout it started from and its live page (web projects only).",
            input: z::object([("id", ID.clone())]),
            output: project_schema(),
            permission: VIEW,
            examples: vec![json!({"id": EXAMPLE_ID})],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "builder.projects.list",
            title: "List projects",
            description: "The Sub-account's web pages, emails and print documents, newest change first, of one kind or all.",
            input: z::object([
                ("cursor", z::string().optional()),
                ("limit", z::coerce_number().int().min(1).max(200).optional()),
                ("kind", kind_schema().optional()),
            ]),
            output: z::object([("projects", z::array(project_schema())), ("cursor", z::string().nullable())]),
            permission: VIEW,
            examples: vec![json!({"limit":50}), json!({"kind":"email"})],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "builder.projects.update",
            title: "Save a project",
            description: "Saves a new version of a project: its name, styles, and page files (each replaces the page at its path or adds one; removePages takes pages out). Checked as builder.projects.create checks, every problem named at once. Give expectedVersion, the version the change started from: when the project has moved on since, the save is refused instead of overwriting newer work. Saving what is already there changes nothing.",
            input: z::object([
                ("id", ID.clone()),
                ("name", name.optional()),
                ("styles", styles),
                ("pages", pages),
                ("removePages", z::array(z::string().min(1)).optional()),
                ("expectedVersion", positive().optional()),
            ]),
            output: project_schema(),
            tables: vec!["builder_projects", "builder_versions"],
            action_class: ActionClass::Reversible,
            permission: EDIT,
            examples: vec![json!({"id":EXAMPLE_ID,"name":"Welcome again"})],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "builder.versions.list",
            title: "List a project's versions",
            description: "Every version of a project, newest first, with who saved it (a User, or an agent and the User it acts for) and when. Renders and previews can name any of them.",
            input: z::object([("projectId", ID.clone())]),
            output: z::object([("versions", z::array(version))]),
            permission: VIEW,
            examples: vec![json!({"projectId":EXAMPLE_ID})],
            handler: handler(versions),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "builder.versions.restore",
            title: "Restore a version",
            description: "Restores an earlier version of a project as a new version with its styles and pages, so the restore can itself be undone. A published page stays live as it was until it is published again.",
            input: z::object([("projectId", ID.clone()), ("version", positive())]),
            output: project_schema(),
            tables: vec!["builder_projects", "builder_versions"],
            action_class: ActionClass::Reversible,
            permission: EDIT,
            examples: vec![json!({"projectId":EXAMPLE_ID,"version":1})],
            handler: handler(restore),
            ..Tool::default()
        }),
    ]
}

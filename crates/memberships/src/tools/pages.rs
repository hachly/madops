// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::record::{EXAMPLE_ID, Place, db_of, not_found, place_of, record_tool};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::common::{ID, MEMBER, instant, name_of};
use super::offers::offer_data;
use super::portal::member_part;
use crate::access::{member_here, opened_for, opens};
use crate::pages::{PAGE_LINK, page_holders, published_page_link};
use crate::portal::{PORTAL_URL_CALLS, portal_of_place, portal_url};
use crate::store::{Find, ListOptions, MEMBERSHIPS, NewObject, ObjectPatch, ObjectRow, config_copy, get_object, insert_object, list_objects, log_object, member_data, update_object};
use crate::util::{iso, unique};

fn member_page_out() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("projectId", ID.clone()),
        ("pageId", ID.clone()),
        ("offerIds", z::array(ID.clone())),
        ("status", z::enumeration(&["draft", "published"])),
        ("url", z::string().nullable()),
        ("publishedAt", instant().nullable()),
        ("version", z::number().int()),
    ])
}

fn data_or(row: &ObjectRow, key: &str, fallback: Value) -> Value {
    row.data.get(key).filter(|v| !v.is_null()).cloned().unwrap_or(fallback)
}

async fn page_out(ctx: &Ctx, db: &Db, place: &Place, row: &ObjectRow) -> Result<Value, Error> {
    let base = portal_url(ctx, &portal_of_place(db, place, false).await?).await?;
    let holders = page_holders(db, place, std::slice::from_ref(&row.id)).await?;
    Ok(json!({
        "id": row.id,
        "name": row.name,
        "projectId": data_or(row, "projectId", json!("")),
        "pageId": data_or(row, "pageId", json!("")),
        "offerIds": holders.get(&row.id).cloned().unwrap_or_default(),
        "status": if row.status == "published" { "published" } else { "draft" },
        "url": base.map(|b| format!("{}/pages/{}", b.strip_suffix('/').unwrap_or(&b), row.id)),
        "publishedAt": data_or(row, "publishedAt", Value::Null),
        "version": row.version,
    }))
}

async fn put_behind(ctx: &Ctx, db: &Db, place: &Place, page_id: &str, offer_ids: &[String]) -> Result<(), Error> {
    for offer_id in unique(offer_ids) {
        let before = get_object(db, place, "offer", &offer_id, Find { lock: true, trash: false }).await?;
        let mut was = offer_data(&before);
        let mut items = was["items"].as_array().cloned().unwrap_or_default();
        if items.iter().any(|i| i["kind"] == "page" && i["id"].as_str() == Some(page_id)) {
            continue;
        }
        items.push(json!({ "kind": "page", "id": page_id }));
        was["items"] = json!(items);
        let after = update_object(db, place, &before, ctx.now(), ObjectPatch { data: Some(was), ..ObjectPatch::default() }).await?;
        log_object(ctx, Some(&before), &after);
    }
    Ok(())
}

async fn read_project(ctx: &Ctx, project_id: &str) -> Result<Value, Error> {
    match ctx.tools().call("sites.projects.get", json!({ "id": project_id })).await?.into_result() {
        Ok(data) => Ok(data),
        Err(error) if matches!(error.code, ErrorCode::NotFound | ErrorCode::Forbidden) => Err(not_found().into()),
        Err(error) => Err(error.into()),
    }
}

async fn sites_page(ctx: &Ctx, project_id: &str, page_id: Option<&str>) -> Result<String, Error> {
    let project = read_project(ctx, project_id).await?;
    if !project["deletedAt"].is_null() {
        return Err(not_found().into());
    }
    let pages = project["pages"].as_array().cloned().unwrap_or_default();
    let page = match page_id {
        None => pages.first(),
        Some(id) => pages.iter().find(|p| p["id"].as_str() == Some(id)),
    };
    page.and_then(|p| p["id"].as_str().map(str::to_owned)).ok_or_else(|| not_found().into())
}

fn ids_of(input: &Value, key: &str) -> Vec<String> {
    input.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let name = name_of(input["name"].as_str().unwrap_or(""), "name")?;
    let offer_ids = ids_of(&input, "offerIds");
    for offer_id in unique(&offer_ids) {
        get_object(db, &place, "offer", &offer_id, Find::default()).await?;
    }
    let (project_id, page_id) = match input.get("projectId").and_then(Value::as_str) {
        None => {
            if input.get("pageId").is_some() {
                return Err(not_found().into());
            }
            let project = ctx.tools().call("sites.projects.create", json!({ "type": "website", "name": name })).await?.into_result()?;
            let first = project["pages"].as_array().and_then(|p| p.first()).and_then(|p| p["id"].as_str()).map(str::to_owned);
            let Some(first) = first else { return Err(Error::other("a new website project came back with no page")) };
            (project["id"].as_str().unwrap_or("").to_owned(), first)
        }
        Some(project_id) => (project_id.to_owned(), sites_page(&ctx, project_id, input.get("pageId").and_then(Value::as_str)).await?),
    };
    let row = insert_object(
        db,
        &place,
        ctx.now(),
        NewObject { status: Some("draft".to_owned()), name: Some(name), ..NewObject::new("page", json!({ "projectId": project_id, "pageId": page_id, "publishedAt": null })) },
    )
    .await?;
    log_object(&ctx, None, &row);
    put_behind(&ctx, db, &place, &row.id, &offer_ids).await?;
    page_out(&ctx, db, &place, &row).await
}

async fn publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = get_object(db, &place, "page", input["id"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let offer_ids = ids_of(&input, "offerIds");
    for offer_id in unique(&offer_ids) {
        get_object(db, &place, "offer", &offer_id, Find::default()).await?;
    }
    put_behind(&ctx, db, &place, &before.id, &offer_ids).await?;
    let project = read_project(&ctx, before.data.get("projectId").and_then(Value::as_str).unwrap_or("")).await?;
    let version = project["version"].clone();
    let published_version = before.data.get("publishedVersion");
    let same = published_version.is_some_and(|p| p == &version || (p.as_f64().is_some() && p.as_f64() == version.as_f64()));
    if before.status == "published" && same {
        let out = page_out(&ctx, db, &place, &before).await?;
        return Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) });
    }
    let mut data = before.data.clone();
    if !data.is_object() {
        data = json!({});
    }
    data["publishedAt"] = json!(iso(ctx.now()));
    data["publishedVersion"] = version;
    let after = update_object(db, &place, &before, ctx.now(), ObjectPatch { status: Some("published".to_owned()), data: Some(data), ..ObjectPatch::default() }).await?;
    log_object(&ctx, Some(&before), &after);
    page_out(&ctx, db, &place, &after).await
}

async fn unpublish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = get_object(db, &place, "page", input["id"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    if before.status != "published" {
        return Ok(kept(&ctx, page_out(&ctx, db, &place, &before).await?));
    }
    let after = update_object(db, &place, &before, ctx.now(), ObjectPatch { status: Some("draft".to_owned()), ..ObjectPatch::default() }).await?;
    log_object(&ctx, Some(&before), &after);
    if let Some(project_id) = before.data.get("projectId").filter(|p| !p.is_null()) {
        match ctx.tools().call("sites.projects.end-previews", json!({ "projectId": project_id })).await?.into_result() {
            Ok(_) => {}
            Err(error) if error.code == ErrorCode::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    page_out(&ctx, db, &place, &after).await
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let options = match input.get("status").and_then(Value::as_str) {
        Some(status) => ListOptions::status(status),
        None => ListOptions::default(),
    };
    let mut pages = Vec::new();
    for row in list_objects(db, &place, "page", options).await? {
        pages.push(page_out(&ctx, db, &place, &row).await?);
    }
    Ok(json!({ "pages": pages }))
}

async fn open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    member_part(db, &place, "pages").await?;
    let row = get_object(db, &place, "page", input["id"].as_str().unwrap_or(""), Find::default()).await?;
    if row.status != "published" || !opens(&opened_for(db, &place, &contact_id, ctx.now()).await?, "page", &row.id) {
        return Err(not_found().into());
    }
    let Some(link) = published_page_link(&ctx, &row).await? else { return Err(not_found().into()) };
    Ok(json!({ "id": row.id, "name": row.name, "url": link["url"], "expiresAt": link["expiresAt"] }))
}

pub fn tools() -> Vec<Tool> {
    let create_tool = record_tool(Tool {
        name: "memberships.pages.create",
        title: "Make a member page",
        description: "Makes a member page as a draft: a page built in the one builder (an existing Sites project's page, or a new website project made for it), optionally behind Offers, which then hold it. Members see it only once it is published, and only those whose entitlement includes it.",
        input: z::object([("name", z::string().max(255)), ("offerIds", z::array(ID.clone()).max(50).optional()), ("projectId", ID.clone().optional()), ("pageId", ID.clone().optional())]),
        output: member_page_out(),
        tables: vec!["membership_objects", "sites_projects", "sites_versions"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Create },
        copy: config_copy(),
        includes: [["sites.projects.get", "sites.projects.create"].as_slice(), PORTAL_URL_CALLS.as_slice()].concat(),
        examples: vec![json!({ "name": "Recipes" }), json!({ "name": "Recipes", "offerIds": [EXAMPLE_ID] })],
        handler: handler(create),
        ..Tool::default()
    });
    let publish_tool = record_tool(Tool {
        name: "memberships.pages.publish",
        title: "Publish a member page",
        description: "Publishes a member page as its Sites page is saved now, so Members whose entitlement includes it open that version in the portal at once, and nothing saved after reaches them until it is published again; offerIds puts it behind those Offers too. Publishing one already published at the page's latest version, behind the same Offers, changes nothing.",
        input: z::object([("id", ID.clone()), ("offerIds", z::array(ID.clone()).max(50).optional())]),
        output: member_page_out(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Publish },
        copy: config_copy(),
        includes: [PORTAL_URL_CALLS.as_slice(), &["sites.projects.get"]].concat(),
        examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "offerIds": [EXAMPLE_ID] })],
        handler: handler(publish),
        ..Tool::default()
    });
    let unpublish_tool = record_tool(Tool {
        name: "memberships.pages.unpublish",
        title: "Unpublish a member page",
        description: "Takes a member page back to draft: no Member opens it until it is published again, and the links Members already got stop working at once (every preview link of its Sites project ends; staff make a new preview when they need one). The Offers keep holding it.",
        input: z::object([("id", ID.clone())]),
        output: member_page_out(),
        tables: vec!["membership_objects", "sites_previews"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Publish },
        copy: config_copy(),
        includes: [PORTAL_URL_CALLS.as_slice(), &["sites.projects.end-previews"]].concat(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(unpublish),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.pages.list",
        title: "List member pages",
        description: "The member pages, with the Sites page each is built in, the Offers that hold it, whether it is published and its portal address.",
        input: z::object([("status", z::enumeration(&["draft", "published"]).optional())]),
        output: z::object([("pages", z::array(member_page_out()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        copy: config_copy(),
        includes: PORTAL_URL_CALLS.to_vec(),
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    let open_tool = record_tool(Tool {
        name: "memberships.pages.open",
        title: "Open a member page",
        description: "A signed-in Member opens a published member page their entitlement includes: its name and a short-lived link to the page as it was published, on a host of its own that holds no session (its custom code runs sandboxed there). Anything else is not found, and holds nothing of the page.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("id", ID.clone()), ("name", z::string()), ("url", z::string()), ("expiresAt", instant())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec![PAGE_LINK],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(open),
        ..Tool::default()
    });
    vec![create_tool, publish_tool, unpublish_tool, list_tool, open_tool]
}

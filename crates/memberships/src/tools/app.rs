// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::same_value;
use madops_base::record::{db_of, invalid, lock_key, place_of, record_tool};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::common::{ID, MEMBER, instant, name_of};
use super::portal::{business_name, member_portal};
use crate::access::member_here;
use crate::portal::portal_of_place;
use crate::store::{ListOptions, MEMBERSHIPS, NewObject, ObjectPatch, ObjectRow, insert_object, list_objects, log_object, member_data, update_object};
use crate::util::{event, iso};

const PLATFORMS: [&str; 2] = ["ios", "android"];
const BUILD_STATUSES: [&str; 4] = ["queued", "building", "uploaded", "failed"];
const APP_COPY: &str = "A business's own app and developer accounts are its own, never copied.";

fn platform() -> Schema {
    z::enumeration(&PLATFORMS)
}

fn store(platform: &str) -> &'static str {
    if platform == "ios" { "App Store Connect" } else { "Google Play Console" }
}

fn branded_app_out() -> Schema {
    z::object([
        ("name", z::string().nullable()),
        ("iconFileId", ID.clone().nullable()),
        ("storeText", z::string().nullable()),
        ("developerAccounts", z::array(z::object([("platform", platform()), ("owner", z::string()), ("invited", z::boolean())]))),
    ])
}

fn build_out() -> Schema {
    z::object([("id", ID.clone()), ("platform", platform()), ("status", z::enumeration(&BUILD_STATUSES)), ("developerAccount", z::string()), ("reviewNotes", z::string())])
}

fn data_or(row: Option<&ObjectRow>, key: &str, fallback: Value) -> Value {
    row.and_then(|r| r.data.get(key)).filter(|v| !v.is_null()).cloned().unwrap_or(fallback)
}

fn accounts_of(row: Option<&ObjectRow>) -> Vec<Value> {
    data_or(row, "developerAccounts", json!([])).as_array().cloned().unwrap_or_default()
}

fn app_out(row: Option<&ObjectRow>) -> Value {
    json!({
        "name": row.map(|r| r.name.clone()),
        "iconFileId": data_or(row, "iconFileId", Value::Null),
        "storeText": data_or(row, "storeText", Value::Null),
        "developerAccounts": accounts_of(row).iter().map(|a| json!({ "platform": a["platform"], "owner": a["owner"], "invited": a["invited"] })).collect::<Vec<_>>(),
    })
}

async fn branded_app(ctx: &Ctx) -> Result<Option<ObjectRow>, Error> {
    Ok(list_objects(db_of(ctx)?, &place_of(&ctx.tenant)?, "branded-app", ListOptions::default()).await?.into_iter().next())
}

async fn account_brand(ctx: &Ctx) -> Result<Option<String>, Error> {
    let theme = ctx.tools().call("brands.theme.get", json!({})).await?;
    let name = theme.data().and_then(|d| d.get("name")).and_then(Value::as_str).map(str::to_owned);
    Ok(name.filter(|n| !js::trim(n).is_empty()).map(|n| js::to_lower(js::trim(&n))))
}

async fn portals(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_here(&ctx, db, &place).await?;
    let portal = member_portal(db, &place).await?;
    let theme = ctx.tools().call("brands.theme.get", json!({})).await?;
    let brand = theme.data().cloned().unwrap_or_else(|| json!({}));
    let name = business_name(&ctx, &portal).await?;
    let brand_name = match brand.get("name") {
        Some(Value::Null) | None => json!(name),
        Some(n) => n.clone(),
    };
    Ok(json!({
        "portals": [{
            "portalId": portal.id,
            "name": name,
            "brand": { "name": brand_name, "logoUrl": brand.get("logoUrl").cloned().unwrap_or(Value::Null) },
            "signedIn": true,
        }]
    }))
}

async fn configure(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if let Some(icon) = input.get("iconFileId") {
        if !ctx.tools().call("media.files.get", json!({ "id": icon })).await?.ok() {
            return Err(invalid("iconFileId", "No such image in the media library.").into());
        }
    }
    let mut accounts: Option<Vec<Value>> = None;
    lock_key(db, &["memberships.branded-app", &place.sub_account_id]).await?;
    let before = branded_app(&ctx).await?;
    if let Some(asked) = input.get("developerAccount") {
        let owner = js::trim(asked["owner"].as_str().unwrap_or("")).to_owned();
        if account_brand(&ctx).await?.as_deref() == Some(js::to_lower(&owner).as_str()) {
            return Err(invalid(
                "developerAccount",
                "That is the Account's own developer account. The stores require the business to publish its app under its own developer account: add the business's.",
            )
            .into());
        }
        let mut next: Vec<Value> = accounts_of(before.as_ref()).into_iter().filter(|a| a["platform"] != asked["platform"]).collect();
        next.push(json!({ "platform": asked["platform"], "owner": owner, "invited": true }));
        next.sort_by(|a, b| a["platform"].as_str().unwrap_or("").cmp(b["platform"].as_str().unwrap_or("")));
        accounts = Some(next);
    }
    let data = json!({
        "iconFileId": input.get("iconFileId").cloned().unwrap_or_else(|| data_or(before.as_ref(), "iconFileId", Value::Null)),
        "storeText": input.get("storeText").cloned().unwrap_or_else(|| data_or(before.as_ref(), "storeText", Value::Null)),
        "developerAccounts": accounts.unwrap_or_else(|| accounts_of(before.as_ref())),
    });
    let name = match input.get("name").and_then(Value::as_str) {
        None => before.as_ref().map(|b| b.name.clone()),
        Some(n) => Some(name_of(n, "name")?),
    };
    let Some(before) = before else {
        let name = match name {
            Some(n) => n,
            None => business_name(&ctx, &portal_of_place(db, &place, false).await?).await?,
        };
        let made = insert_object(db, &place, ctx.now(), NewObject { status: Some("draft".to_owned()), name: Some(name), ..NewObject::new("branded-app", data) }).await?;
        log_object(&ctx, None, &made);
        return Ok(app_out(Some(&made)));
    };
    let name = name.unwrap_or_else(|| before.name.clone());
    let was = json!({
        "iconFileId": data_or(Some(&before), "iconFileId", Value::Null),
        "storeText": data_or(Some(&before), "storeText", Value::Null),
        "developerAccounts": accounts_of(Some(&before)),
    });
    if name == before.name && same_value(&data, &was) {
        return Ok(kept(&ctx, app_out(Some(&before))));
    }
    let after = update_object(db, &place, &before, ctx.now(), ObjectPatch { name: Some(name), data: Some(data), ..ObjectPatch::default() }).await?;
    log_object(&ctx, Some(&before), &after);
    Ok(app_out(Some(&after)))
}

async fn build(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let platform = input["platform"].as_str().unwrap_or("ios").to_owned();
    let app = branded_app(&ctx).await?;
    let account = accounts_of(app.as_ref()).into_iter().find(|a| a["platform"].as_str() == Some(platform.as_str()) && madops_base::js::truthy(&a["invited"]));
    let (Some(app), Some(account)) = (app, account) else {
        return Err(ToolError::new(
            ErrorCode::InvalidInput,
            format!(
                "The business must publish its app under its own developer account: invite our build account to its {} account, then add it with memberships.app.branded.configure. The Account's developer account is not offered.",
                store(&platform)
            ),
        )
        .with_field("platform", format!("No developer account of the business's own for {}.", store(&platform)))
        .into());
    };
    let owner = account["owner"].as_str().unwrap_or("").to_owned();
    let business = portal_of_place(db, &place, false).await?.name().unwrap_or_else(|| app.name.clone());
    let review_notes = format!(
        "{} is the member app of {business}, published by {owner} under its own developer account. Members sign in with the email and password {business} gave them; a reviewer account is available on request.",
        app.name
    );
    let made = insert_object(
        db,
        &place,
        ctx.now(),
        NewObject {
            parent_id: Some(app.id.clone()),
            status: Some("queued".to_owned()),
            name: Some(format!("{} for {}", app.name, store(&platform))),
            ..NewObject::new("app-build", json!({ "platform": platform, "developerAccount": owner, "reviewNotes": review_notes }))
        },
    )
    .await?;
    log_object(&ctx, None, &made);
    event(&ctx, "memberships.app.build-queued", Some(("membership-app-build", &made.id)), json!({ "buildId": made.id, "platform": platform }));
    Ok(json!({ "id": made.id, "platform": platform, "status": "queued", "developerAccount": owner, "reviewNotes": review_notes }))
}

async fn get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let app = branded_app(&ctx).await?;
    let builds = match &app {
        None => Vec::new(),
        Some(app) => list_objects(db_of(&ctx)?, &place_of(&ctx.tenant)?, "app-build", ListOptions::parents(vec![app.id.clone()])).await?,
    };
    let mut out = app_out(app.as_ref());
    out["builds"] = json!(builds
        .iter()
        .rev()
        .map(|b| json!({
            "id": b.id,
            "platform": data_or(Some(b), "platform", json!("ios")),
            "status": BUILD_STATUSES.iter().find(|s| **s == b.status).copied().unwrap_or("queued"),
            "developerAccount": data_or(Some(b), "developerAccount", json!("")),
            "reviewNotes": data_or(Some(b), "reviewNotes", json!("")),
            "createdAt": iso(b.created_at),
        }))
        .collect::<Vec<_>>());
    Ok(out)
}

pub fn tools() -> Vec<Tool> {
    let portals_tool = record_tool(Tool {
        name: "memberships.app.portals.list",
        title: "List a Member's portals in the member app",
        description: "For the neutral member app: the portal a signed-in Member's token is for, with its Brand's name and logo, so the app shows each portal it holds a sign-in for and switches between them. Each portal is its own sign-in, so the app asks with each token it holds; nothing lists a portal or a group of a business the person is not signed in to.",
        input: z::object([]),
        output: z::object([(
            "portals",
            z::array(z::object([
                ("portalId", ID.clone()),
                ("name", z::string()),
                ("brand", z::object([("name", z::string()), ("logoUrl", z::string().nullable())])),
                ("signedIn", z::boolean()),
            ])),
        )]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["brands.theme.get"],
        examples: vec![json!({})],
        handler: handler(portals),
        ..Tool::default()
    });
    let configure_tool = record_tool(Tool {
        name: "memberships.app.branded.configure",
        title: "Set up the branded member app",
        description: "Sets the business's own member app: its name, icon (an image from the media library) and store text, and the developer accounts it is published under, one per store, each the business's own after it invited our build account (the stores require a business to publish under its own; the Account's developer account is refused). Fields left out stay as they are. Undo puts the earlier settings back.",
        input: z::object([
            ("name", z::string().max(30).optional()),
            ("iconFileId", ID.clone().optional()),
            ("storeText", z::string().max(4_000).optional()),
            ("developerAccount", z::object([("platform", platform()), ("owner", z::string().min(1).max(200))]).optional()),
        ]),
        output: branded_app_out(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::ManageSettings },
        copy: CopyRule::not_applicable(APP_COPY),
        includes: vec!["media.files.get", "brands.theme.get"],
        examples: vec![json!({ "name": "Acme Studio", "storeText": "Classes and courses from Acme Studio." }), json!({ "developerAccount": { "platform": "ios", "owner": "Acme Studio LLC" } })],
        handler: handler(configure),
        ..Tool::default()
    });
    let build_tool = record_tool(Tool {
        name: "memberships.app.branded.build",
        title: "Build the branded member app",
        description: "Queues a build of the business's branded member app for one store, uploaded under the developer account the business added for it, with review notes naming the business. Refused when the business has added no developer account of its own for that store: the stores require it to publish under its own, and the Account's is never offered.",
        input: z::object([("platform", platform())]),
        output: build_out(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A build sent to a store cannot be called back; the business withdraws it in its store account."),
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::ManageSettings },
        copy: CopyRule::not_applicable("A business's own app builds are its own, never copied."),
        includes: vec!["brands.theme.get"],
        examples: vec![json!({ "platform": "ios" })],
        handler: handler(build),
        ..Tool::default()
    });
    let get_tool = record_tool(Tool {
        name: "memberships.app.branded.get",
        title: "Read the branded member app",
        description: "The business's own member app as memberships.app.branded.configure set it (its name, icon, store text and developer accounts; all empty before the first save), with its builds for each store, newest first.",
        input: z::object([]),
        output: branded_app_out().extend([("builds", z::array(build_out().extend([("createdAt", instant())])))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        copy: CopyRule::not_applicable(APP_COPY),
        examples: vec![json!({})],
        handler: handler(get),
        ..Tool::default()
    });
    vec![portals_tool, configure_tool, build_tool, get_tool]
}

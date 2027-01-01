// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::error::{Error, ErrorCode};
use madops_base::event_jobs::event_job_input;
use madops_base::json::stringify;
use madops_base::record::{EXAMPLE_ID, db_of, place_of, record_tool, rows, text};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler, WhenPaused};
use madops_base::z;
use serde_json::{Value, json};

use crate::deps::iso_now;
use crate::store::{MODULE, load_user};
use crate::tools::rows::APP_DATA;
use crate::tools::users::erase_user;

const ERASED: &str = "contacts.erased";
const EMPTIED: &str = "sites.trash.emptied";
const ERASURE_READ: &str = "contacts.erasures.get";

async fn erased_here(ctx: &Ctx, event_id: &Value, contact_id: &str) -> Result<bool, Error> {
    match ctx.tools().call(ERASURE_READ, json!({ "id": contact_id })).await? {
        CallResult::Ok { .. } => Ok(true),
        CallResult::Err(error) if error.code != ErrorCode::NotFound => Err(error.into()),
        CallResult::Err(_) => {
            eprintln!(
                "{}",
                stringify(&json!({ "message": "sites.backend.users.erase-linked: contacts.erased names no erased Contact; nothing erased", "eventId": event_id, "contactId": contact_id }))
            );
            Ok(false)
        }
    }
}

async fn erase_linked(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let nothing = json!({ "users": 0, "rows": 0 });
    let Some(contact_id) = input.get("recordId").and_then(Value::as_str).map(str::to_owned) else { return Ok(kept(&ctx, nothing)) };
    if !erased_here(&ctx, input.get("eventId").unwrap_or(&Value::Null), &contact_id).await? {
        return Ok(kept(&ctx, nothing));
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = iso_now(&ctx);
    let linked = rows(
        db,
        "SELECT id FROM app_backend_users WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND NOT (status = 'deleted' AND subject IS NULL AND email = 'erased@erased.invalid') ORDER BY id",
        &[text(&place.sub_account_id), text(&place.account_id), text(&contact_id)],
    )
    .await?;
    let mut users = 0;
    let mut erased_rows = 0;
    for row in linked {
        let Some(user) = load_user(db, &place, &row.string("id"), true).await? else { continue };
        erased_rows += erase_user(&ctx, db, &place, &user, &now).await?;
        users += 1;
    }
    let answer = json!({ "users": users, "rows": erased_rows });
    Ok(if users == 0 { kept(&ctx, answer) } else { answer })
}

pub fn erase_linked_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.users.erase-linked",
        title: "Erase the app users of an erased Contact",
        description: "The platform's own job: once a Contact is erased, erases every app user linked to them, in any project, with every row they own.",
        input: event_job_input(),
        output: z::object([("users", z::number().int()), ("rows", z::number().int())]),
        tables: vec!["app_backend_users", "app_backend_rows", "app_backend_sessions"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Erasure is permanent."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::Delete },
        copy: APP_DATA,
        on_events: vec![ERASED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec![ERASURE_READ],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": ERASED, "recordKind": "contact", "recordId": EXAMPLE_ID })],
        handler: handler(erase_linked),
        ..Tool::default()
    })
}

async fn purge(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = iso_now(&ctx);
    let purged = rows(
        db,
        "SELECT b.project_id FROM app_backends b JOIN sites_projects p ON p.sub_account_id = b.sub_account_id AND p.account_id = b.account_id AND p.id = b.project_id
          WHERE b.sub_account_id = $1 AND b.account_id = $2 AND b.purged_at IS NULL AND (p.purged_at IS NOT NULL OR p.purge_at <= $3::timestamptz) ORDER BY b.project_id FOR UPDATE OF b",
        &[text(&place.sub_account_id), text(&place.account_id), text(&now)],
    )
    .await?;
    let mut row_count: u64 = 0;
    let mut user_count: u64 = 0;
    for project in &purged {
        let args = [text(&place.sub_account_id), text(&place.account_id), text(project.string("project_id")), text(&now)];
        row_count += db
            .execute(
                "UPDATE app_backend_rows SET data = '{}'::jsonb, deleted_at = coalesce(deleted_at, $4::timestamptz), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3",
                &args,
            )
            .await?;
        user_count += db
            .execute(
                "UPDATE app_backend_users SET email = 'erased@erased.invalid', subject = NULL, contact_id = NULL, status = 'deleted', permission_version = permission_version + 1, version = version + 1, updated_at = $4
            WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3",
                &args,
            )
            .await?;
        db.execute("UPDATE app_backend_sessions SET ended_at = coalesce(ended_at, $4::timestamptz) WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3", &args).await?;
        db.execute(
            "UPDATE app_backend_links l SET used_at = coalesce(l.used_at, $4::timestamptz) FROM app_backend_users u
            WHERE l.sub_account_id = $1 AND l.account_id = $2 AND u.sub_account_id = l.sub_account_id AND u.account_id = l.account_id AND u.id = l.user_id AND u.project_id = $3",
            &args,
        )
        .await?;
        db.execute(
            "UPDATE app_backends SET tables = '[]', functions = '{}', app_role = NULL, purged_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3",
            &args,
        )
        .await?;
    }
    let answer = json!({ "projects": purged.len(), "rows": row_count, "users": user_count });
    if purged.is_empty() {
        return Ok(kept(&ctx, answer));
    }
    let data = answer.as_object().cloned().unwrap_or_default();
    ctx.activity.event(BusinessEventInput::new("sites.backend.purged", data));
    Ok(answer)
}

pub fn purge_tool() -> Tool {
    record_tool(Tool {
        name: "sites.backend.purge",
        title: "Purge the backends of projects emptied from the trash",
        description: "The platform's own job: once the Sites trash is emptied, purges the backend of each project purged with it: every row's values and every app user's email go for good, their sessions and links end, and its functions and tables are cleared.",
        input: event_job_input(),
        output: z::object([("projects", z::number().int()), ("rows", z::number().int()), ("users", z::number().int())]),
        tables: vec!["app_backends", "app_backend_rows", "app_backend_users", "app_backend_sessions", "app_backend_links"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Purged data is gone for good."),
        principals: vec![PrincipalKind::System],
        purges: true,
        permission: Permission { module: MODULE, action: RoleAction::Delete },
        copy: APP_DATA,
        on_events: vec![EMPTIED],
        when_paused: Some(WhenPaused::Hold),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": EMPTIED, "recordKind": null, "recordId": null })],
        handler: handler(purge),
        ..Tool::default()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![erase_linked_tool(), purge_tool()]
}

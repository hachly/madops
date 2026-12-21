// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{ChangeLine, Ctx, Place as Where};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::record::{db_of, derived_id, json_object, kept, one, record_tool};
use madops_base::shared::js;
use madops_base::tenant::{PrincipalKind, acting_user_of};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::platform_mail::platform_mail_suppressed;
use crate::providers::email;
use crate::schemas::instant;

async fn mine(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let nobody = json!({ "address": null, "stopped": false, "reason": null, "since": null });
    let Some(user_id) = acting_user_of(&ctx.tenant.principal).map(str::to_owned) else { return Ok(nobody) };
    let Some(user) = one(db_of(&ctx)?, "SELECT email FROM users WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(user_id.as_str())]).await? else { return Ok(nobody) };
    let address = user.string("email");
    let platform = email().platform()?.clone();
    let wanted = vec![address.clone()];
    let found = platform.database.system(|db| async move { platform_mail_suppressed(&db, &wanted).await }).await?;
    let lowered = js::to_lower(&address);
    Ok(match found.into_iter().find(|(a, _)| *a == lowered) {
        Some((_, hit)) => json!({ "address": address, "stopped": true, "reason": hit.reason, "since": hit.at }),
        None => json!({ "address": address, "stopped": false, "reason": null, "since": null }),
    })
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let address = js::to_lower(input.get("address").and_then(Value::as_str).unwrap_or_default());
    let Some(was) = one(db_of(&ctx)?, "SELECT * FROM public.email_platform_mail_remove($1)", &[Param::from(address.as_str())]).await? else {
        return Ok(kept(&ctx, json!({ "address": address, "removed": false })));
    };
    let record = |kind: &str, before: Value| {
        let mut line = ChangeLine::new(kind, derived_id(&[kind, &address]), Some(json_object(&before)), None, Some(1), 2);
        line.sub_account = Where::Account;
        ctx.activity.change(line);
    };
    let reason = was.str("reason");
    if let Some(reason) = &reason {
        record("platform-mail-suppression", json!({ "address": address, "reason": reason, "bounceKind": was.value("bounce_kind"), "at": was.value("at") }));
    }
    let count = was.i64("undetermined").unwrap_or_default();
    if count > 0 {
        record("platform-mail-undetermined", json!({ "address": address, "count": count }));
    }
    Ok(json!({ "address": address, "removed": reason.is_some() }))
}

pub fn platform_mail_tools() -> Vec<Tool> {
    let mine_tool = record_tool(Tool {
        name: "email.platform-mail.mine",
        title: "Whether our mail reaches me",
        description: "Whether the platform's own mail (Notifications, invitations, password resets) stopped going to your own email address because it bounced for good or you marked it as spam, and since when. Only about the caller's own address; nothing for a caller who is no User.",
        input: z::object([]),
        output: z::object([
            ("address", z::string().nullable()),
            ("stopped", z::boolean()),
            ("reason", z::enumeration(&["bounce", "complaint"]).nullable()),
            ("since", instant().nullable()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        scope: ToolScope::Either,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(mine),
        ..Tool::default()
    });
    let remove_tool = record_tool(Tool {
        name: "email.platform-mail.remove",
        title: "Let our mail reach an address again",
        description: "Operators only, in the install's own Account: takes an address off the platform mail's suppressions, so our Notifications, invitations and password resets reach it again (the person fixed their mailbox, or a complaint was a mistake). A new permanent bounce or complaint puts it back, as do three new Undetermined bounces (those before the removal no longer count). Kept in the install's own Account's Activity log. An address not on the list stays as it is.",
        input: z::object([("address", z::string().trim().min(3).max(320))]),
        output: z::object([("address", z::string()), ("removed", z::boolean())]),
        tables: vec!["email_platform_mail_suppressions", "email_platform_mail_undetermined"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("SES's next permanent bounce or complaint for the address puts it back on the list."),
        scope: ToolScope::Either,
        permission: Permission { module: "operations", action: RoleAction::Edit },
        principals: vec![PrincipalKind::Operator],
        operator_own: true,
        examples: vec![json!({ "address": "someone@example.com" })],
        handler: handler(remove),
        ..Tool::default()
    });
    vec![mine_tool, remove_tool]
}

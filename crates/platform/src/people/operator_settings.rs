// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::{db_of, forbidden, invalid};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::notifications::welcome::{COMMUNITY_LINK, PRODUCT_COMMUNITY, community_link};
use crate::settings::{own_setting, write_setting};
use crate::sign_in::staff_realm;
use crate::util::{defaults, is_https, js_trim, not_copied, platform_tool};

async fn in_staff_realm(ctx: &Ctx) -> Result<(), Error> {
    if !staff_realm(db_of(ctx)?, &ctx.tenant.account_id).await? {
        return Err(forbidden("Our Operators change this install's settings in our staff realm only.", None).into());
    }
    Ok(())
}

async fn answer(ctx: &Ctx) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let link = community_link(db, &ctx.tenant.account_id).await?;
    let saved = own_setting(db, &ctx.tenant.account_id, None, COMMUNITY_LINK).await?.is_some();
    Ok(json!({ "communityLink": link, "saved": saved }))
}

async fn get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    in_staff_realm(&ctx).await?;
    answer(&ctx).await
}

async fn set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    in_staff_realm(&ctx).await?;
    let given = input.get("communityLink").and_then(Value::as_str).map(js_trim).filter(|link| !link.is_empty());
    if let Some(link) = given {
        if !is_https(link) {
            return Err(invalid("communityLink", "Give the community link as a full https:// address, such as https://discord.gg/your-invite.").into());
        }
    }
    write_setting(&ctx, COMMUNITY_LINK, given.map_or(Value::Null, |link| json!(link))).await?;
    answer(&ctx).await
}

fn shape() -> z::Schema {
    z::object([("communityLink", z::string().nullable()), ("saved", z::boolean())])
}

pub fn get_tool() -> Tool {
    platform_tool(Tool {
        name: "operators.settings.get",
        title: "Read the install's settings for Operators",
        description: "Operators only, in our staff realm: the community link the welcome email invites each new sign-up to (communityLink; null when the email leaves it out). Until an Operator sets one, it is our own Discord community when the install's own Brand carries the product's name, and none for any other Brand. saved says whether an Operator set it.",
        input: z::object([]),
        output: shape(),
        tables: vec![],
        action_class: ActionClass::Read,
        scope: ToolScope::Account,
        permission: Permission { module: "operations", action: RoleAction::View },
        principals: vec![PrincipalKind::Operator],
        copy: not_copied(),
        examples: vec![json!({})],
        handler: handler(get),
        ..defaults()
    })
}

pub fn set_tool() -> Tool {
    platform_tool(Tool {
        name: "operators.settings.set",
        title: "Change the install's settings for Operators",
        description: "Operators only, in our staff realm: sets the community link (an https address, such as a Discord invite) that the welcome email sent to each new sign-up invites them to; null or empty leaves the community out of the email. The welcome email comes from the install's own Brand, so a Brand an Account names for itself never shows it.",
        input: z::object([("communityLink", z::string().max(500).nullable())]),
        output: shape(),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Reversible,
        scope: ToolScope::Account,
        permission: Permission { module: "operations", action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::Operator],
        copy: not_copied(),
        examples: vec![json!({ "communityLink": PRODUCT_COMMUNITY }), json!({ "communityLink": null })],
        handler: handler(set),
        ..defaults()
    })
}

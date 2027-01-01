// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::{db_of, place_of, record_tool};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use super::common::{ID, MEMBER};
use super::portal::{business_name, member_portal};
use crate::access::member_here;
use crate::store::{MEMBERSHIPS, member_data};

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

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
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
    })]
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::record::{PRINCIPALS, db_of, not_found, one};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use madops_base::{Module, Platform};
use serde_json::{Value, json};

use crate::shapes::{account_tool, defaults, id};
use crate::store::contact_of;

const PUBLIC_PAGES: [&str; 16] = ["memberships.portal.name.get", "links.wallet-pass.create", "email.send", "calendars.pages.get", "email-templates.render", "email-templates.send-test", "review-pages.get", "payments.invoice-pages.get", "payments.estimate-pages.get", "payments.checkout-pages.get", "payments.card-links.page", "payments.card-links.confirm", "payments.trial-pages.get", "payments.trial-pages.cancel", "payments.documents.open", "payments.product-reviews.open"];

async fn get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(sub) = ctx.tenant.sub_account_id.clone() else { return Err(not_found().into()) };
    let found = one(
        db_of(&ctx)?,
        "SELECT s.name, c.logo_file_id, c.contact FROM sub_accounts s LEFT JOIN client_settings c ON c.sub_account_id = s.id AND c.account_id = s.account_id
          WHERE s.account_id = tenancy.account_id() AND s.id = $1 AND s.purged_at IS NULL",
        &[Param::from(sub.as_str())],
    )
    .await?;
    let Some(found) = found else { return Err(not_found().into()) };
    Ok(json!({ "name": found.string("name"), "logoFileId": found.str("logo_file_id"), "website": contact_of(&found.value("contact")).website }))
}

fn get_tool() -> Tool {
    let mut principals = PRINCIPALS.to_vec();
    principals.push(PrincipalKind::Visitor);
    account_tool(Tool {
        name: "clients.public-profile.get",
        title: "Read the Sub-account's public name, logo and website",
        description: "The name, logo (its media library file's id) and website of the Sub-account the call is in, as its public pages show them: the ones Settings > Business profile edits. It runs only for an email the business sends and inside what shows them to the public (the booking page, the review page, the Client portal's own pages, a link's wallet pass, and the pages a business's payer opens: invoice, estimate, checkout, card link, document to sign and product review form), never on its own, and names no other Sub-account.",
        input: z::object([]),
        output: z::object([("name", z::string()), ("logoFileId", id().nullable()), ("website", z::string().nullable())]),
        scope: ToolScope::SubAccount,
        principals,
        nested_in: Some(PUBLIC_PAGES.to_vec()),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "clients", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(get),
        ..defaults()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![get_tool()]
}

pub fn register(module: Module) -> Module {
    module
}

pub fn provide(_platform: &Platform) {}

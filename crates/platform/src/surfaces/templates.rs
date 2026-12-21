// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx, NestedCallOptions};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::shared::templates::{TEMPLATE_LISTS, template_card, template_list_input, template_list_tools, template_type_schema};
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::util::{defaults, id, platform_tool};

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut asked = input.as_object().cloned().unwrap_or_default();
    let kind = asked.remove("type").and_then(|t| t.as_str().map(str::to_owned)).unwrap_or_default();
    let sub_account_id = asked.remove("subAccountId").and_then(|s| s.as_str().map(str::to_owned));
    let Some((_, target)) = TEMPLATE_LISTS.iter().find(|(name, _)| *name == kind) else {
        return Err(Error::other(format!("templates.list has no list for type {kind}")));
    };
    let mut given: Map<String, Value> = asked;
    if let Some((key, value)) = target.input {
        given.insert(key.to_owned(), Value::String(value.to_owned()));
    }
    let options = NestedCallOptions { sub_account_id: sub_account_id.clone(), ..NestedCallOptions::default() };
    let data = match ctx.tools().call_with(target.tool, Value::Object(given), options).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => {
            if error.code == ErrorCode::UnknownTool {
                return Err(ToolError::new(ErrorCode::NotFound, format!("Templates of type {kind} are not offered here.")).with_next("Pick another type.").into());
            }
            if sub_account_id.is_some() && error.code == ErrorCode::NotFound && error.next.is_none() {
                return Err(error.with_next("Pass a subAccountId that clients.list names, or leave it out in a Sub-account session.").into());
            }
            let at_account = ctx.tenant.sub_account_id.is_none() && sub_account_id.is_none();
            if at_account && error.code == ErrorCode::InvalidInput {
                return Err(error.with_next(format!("Templates of type {kind} are kept per Sub-account: pass subAccountId, one that clients.list names.")).into());
            }
            return Err(error.into());
        }
    };
    let answer = z::object([("cards", z::array(template_card())), ("nextCursor", z::string().nullable().optional())])
        .parse(&data)
        .map_err(|issues| Error::other(format!("{} answered in another shape: {issues:?}", target.tool)))?;
    let cards: Vec<Value> = answer.get("cards").and_then(Value::as_array).into_iter().flatten().filter(|card| card.get("type").and_then(Value::as_str) == Some(kind.as_str())).cloned().collect();
    let next = answer.get("nextCursor").cloned().unwrap_or(Value::Null);
    Ok(json!({ "cards": cards, "nextCursor": next }))
}

pub fn tools() -> Vec<Tool> {
    vec![platform_tool(Tool {
        name: "templates.list",
        title: "List templates of a type",
        description: "Use this to find templates of one type (email, social, ad, funnel, website, form, document, project, workflow, dashboard and more) as cards; if a type is refused, you lack the right to read it, so pick another type or ask an Admin.",
        input: template_list_input().extend([
            ("type", template_type_schema()),
            ("subAccountId", id().optional().describe("At Account scope: the Sub-account whose templates to list, for a type kept per Sub-account.")),
        ]),
        output: z::object([("cards", z::array(template_card())), ("nextCursor", z::string().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        caller_own: true,
        calls: Some(Calls::Only(template_list_tools())),
        examples: vec![json!({ "type": "email" }), json!({ "type": "funnel", "query": "lead" }), json!({ "type": "dashboard", "source": "built-in" })],
        handler: handler(list),
        ..defaults()
    })]
}

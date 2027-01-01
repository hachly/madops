// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::Param;
use madops_base::error::{ErrorCode, FieldProblem, ToolError};
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::{js_cmp, num};
use madops_base::kit::{right_in_words, tool_name};
use madops_base::record::{acting_user, db_of, forbidden, invalid, not_found, rows};
use madops_base::roles::reaches_user;
use madops_base::seams::engine::mark_grant_revoked;
use madops_base::staff_mcp;
use madops_base::tenant::{INTERNAL_AGENTS, PrincipalKind};
use madops_base::tool::{ActionClass, Permission, RoleAction, Surface, Tool, ToolScope, UndoBy, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::{GRANT, is_admin_here, money, reachable, strings, unique};
use super::grant_spent::grant_spent_sql;
use crate::store::{FindOptions, IN_LIVE_PLACE, NewObject, PlatformObject, create, find, find_here, list, save};
use crate::util::{EXAMPLE_ID, PEOPLE, defaults, id, instant, may, migrator, omit, platform_tool, platform_of, require_user};
use madops_base::json::str_of as text_of;
use crate::util::permissions;
use crate::util::with;

const APPROVALS: [&str; 2] = ["at-once", "ask"];

pub fn grant() -> z::Schema {
    z::object([
        ("id", id()),
        ("sponsorId", id()),
        ("clientId", z::string()),
        ("subAccountIds", z::array(id())),
        ("access", z::enumeration(&["read-draft", "full"])),
        ("withoutTools", z::array(z::string())),
        ("spendingCap", money().nullable()),
        ("spent", money()),
        ("expiresAt", instant().nullable()),
        ("sendLimit", z::enumeration(&["inherit", "on", "off"])),
        ("approvals", z::enumeration(&APPROVALS)),
        ("status", z::enumeration(&["active", "expired", "revoked", "ended"])),
        ("tools", z::array(z::string()).nullable()),
        ("accountScope", z::boolean()),
        ("heldSince", instant().nullable().optional()),
    ])
}

pub fn grant_status(g: &PlatformObject, now: i64) -> String {
    let status = g.text("status").unwrap_or_default();
    let expired = status == "active" && g.get("expiresAt").is_some_and(|at| !at.is_null() && at.as_str().and_then(date_parse).is_some_and(|ms| ms <= now));
    if expired { "expired".to_owned() } else { status.to_owned() }
}

pub async fn grants_out(ctx: &Ctx, grants: &[PlatformObject]) -> Result<Vec<Value>, Error> {
    let mut spent: HashMap<String, f64> = HashMap::new();
    if !grants.is_empty() {
        let ids: Vec<&str> = grants.iter().map(|g| g.id.as_str()).collect();
        let found = rows(db_of(ctx)?, &grant_spent_sql("account_id = tenancy.account_id() AND grant_id = ANY ($1::text[])", "NULL::uuid"), &[Param::array(&ids)]).await?;
        for row in found {
            spent.insert(row.string("grant_id"), madops_base::z::string_to_number(&row.string("spent")));
        }
    }
    let now = ctx.now();
    Ok(grants
        .iter()
        .map(|g| {
            let mut out = Map::new();
            out.insert("id".into(), Value::String(g.id.clone()));
            for (key, value) in g.data_map() {
                if key != "spent" {
                    out.insert(key, value);
                }
            }
            out.entry("approvals").or_insert_with(|| json!("ask"));
            let amount = spent.get(&g.id).copied().unwrap_or(0.0);
            let currency = g.get("spendingCap").and_then(|cap| cap.get("currency")).filter(|c| !c.is_null()).cloned().unwrap_or_else(|| json!("USD"));
            out.insert("spent".into(), json!({ "amountMicros": num(0f64.max(amount)), "currency": currency }));
            out.insert("tools".into(), g.get("tools").filter(|t| !t.is_null()).cloned().unwrap_or(Value::Null));
            out.insert("accountScope".into(), Value::Bool(g.get("accountScope") == Some(&Value::Bool(true))));
            out.insert("status".into(), Value::String(grant_status(g, now)));
            out.insert("heldSince".into(), g.get("heldSince").filter(|h| !h.is_null()).cloned().unwrap_or(Value::Null));
            Value::Object(out)
        })
        .collect())
}

pub async fn grant_out(ctx: &Ctx, g: &PlatformObject) -> Result<Value, Error> {
    grants_out(ctx, std::slice::from_ref(g)).await?.into_iter().next().ok_or_else(|| Error::other("grantsOut answered no Grant for one"))
}

pub fn grant_reaches(g: &PlatformObject, here: Option<&str>) -> bool {
    let Some(here) = here else { return true };
    g.get("accountScope") == Some(&Value::Bool(true))
        || g.sub_account_id.as_deref() == Some(here)
        || g.get("subAccountIds").and_then(Value::as_array).is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(here)))
}

async fn refuse_wider_tools(ctx: &Ctx, tools: &[String]) -> Result<(), Error> {
    let catalog = platform_of(ctx)?.catalogue();
    let mut fields: Vec<(usize, FieldProblem)> = Vec::new();
    for (n, name) in tools.iter().enumerate() {
        let tool = catalog.iter().rev().find(|tool| tool.name == name.as_str());
        match tool {
            None => fields.push((n, FieldProblem::new(format!("tools.{n}"), format!("{name} is not a tool.")))),
            Some(tool) => {
                if !may(ctx, tool.permission.module, tool.permission.action).await? {
                    let words = right_in_words(tool.permission.module, tool.permission.action.as_str());
                    fields.push((n, FieldProblem::new(format!("tools.{n}"), format!("{name} needs the right to {words}, which your Role does not allow."))));
                }
            }
        }
    }
    if fields.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = fields.iter().map(|(n, _)| tools[*n].as_str()).collect();
    let verb = if fields.len() == 1 { "is" } else { "are" };
    let message = format!("A Grant cannot be wider than your own rights: {} {verb} beyond them.", names.join(", "));
    Err(ToolError::new(ErrorCode::InvalidInput, message).with_fields(fields.into_iter().map(|(_, f)| f).collect()).into())
}

fn sponsor_reached() -> String {
    format!("(tenancy.sub_account_id() IS NOT NULL OR o.sub_account_id IS NOT NULL OR {})", reaches_user("o.data->>'sponsorId'"))
}

pub async fn visible_grant(ctx: &Ctx, id: &str, lock: bool) -> Result<PlatformObject, Error> {
    let g = find_here(ctx, GRANT, id, lock, false).await?;
    let reached = !list(db_of(ctx)?, GRANT, &format!("o.id = $2 AND {}", sponsor_reached()), &[Param::from(id)]).await?.is_empty();
    match g {
        Some(g) if reached && grant_reaches(&g, ctx.tenant.sub_account_id.as_deref()) => Ok(g),
        _ => Err(not_found().into()),
    }
}

async fn grant_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let sponsor_id = require_user(&ctx.tenant)?;
    let account_scope = input.get("accountScope") == Some(&Value::Bool(true));
    let staff = account_scope && ctx.via == ["auth.connect.approve"] && crate::sign_in::staff_realm(ctx.db()?, &ctx.tenant.account_id).await?;
    let reach = if staff { Vec::new() } else { reachable(&ctx).await? };
    if account_scope && ctx.tenant.sub_account_id.is_some() {
        return Err(invalid("accountScope", "A Grant for the whole Account is given from Account scope.").into());
    }
    let named = strings(input.get("subAccountIds"));
    if account_scope && named.is_some() {
        return Err(invalid(
            "subAccountIds",
            "A Grant for the whole Account reaches every Sub-account you reach; leave out subAccountIds, or leave out accountScope to name them.",
        )
        .into());
    }
    let wanted = match named {
        Some(named) => named,
        None => match &ctx.tenant.sub_account_id {
            None => reach.clone(),
            Some(sub) => vec![sub.clone()],
        },
    };
    if wanted.iter().any(|id| !reach.contains(id)) {
        return Err(not_found().into());
    }
    if let Some(expires_at) = text_of(&input, "expiresAt") {
        if date_parse(expires_at).is_some_and(|ms| ms <= ctx.now()) {
            return Err(invalid("expiresAt", format!("{expires_at} is in the past.")).into());
        }
    }
    let tools = strings(input.get("tools"));
    if let Some(tools) = &tools {
        refuse_wider_tools(&ctx, tools).await?;
    }
    let mut data = Map::new();
    data.insert("sponsorId".into(), json!(sponsor_id));
    data.insert("clientId".into(), input.get("clientId").cloned().unwrap_or(Value::Null));
    data.insert("subAccountIds".into(), json!(unique(wanted)));
    data.insert("access".into(), input.get("access").cloned().unwrap_or_else(|| json!("read-draft")));
    data.insert("withoutTools".into(), json!([]));
    data.insert("spendingCap".into(), input.get("spendingCap").cloned().unwrap_or(Value::Null));
    data.insert("expiresAt".into(), input.get("expiresAt").cloned().unwrap_or(Value::Null));
    data.insert("sendLimit".into(), input.get("sendLimit").cloned().unwrap_or_else(|| json!("inherit")));
    data.insert("approvals".into(), input.get("approvals").cloned().unwrap_or_else(|| json!("at-once")));
    data.insert("status".into(), json!("active"));
    if let Some(tools) = tools {
        data.insert("tools".into(), json!(unique(tools)));
    }
    if account_scope {
        data.insert("accountScope".into(), json!(true));
    }
    let made = create(&ctx, NewObject::new(GRANT, Value::Object(data)).of_user(sponsor_id)).await?;
    grant_out(&ctx, &made).await
}

fn grant_holder(ctx: &Ctx) -> Result<String, ToolError> {
    if ctx.tenant.principal.kind == PrincipalKind::Operator && ctx.via.is_empty() && staff_mcp::enabled() {
        return Ok(ctx.tenant.principal.id.clone());
    }
    require_user(&ctx.tenant)
}

async fn grant_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = grant_holder(&ctx)?;
    let admin = ctx.tenant.principal.kind != PrincipalKind::Operator && is_admin_here(&ctx).await?;
    let here = ctx.tenant.sub_account_id.as_deref();
    let all = list(db_of(&ctx)?, GRANT, &format!("({IN_LIVE_PLACE}) AND {}", sponsor_reached()), &[]).await?;
    let user_id = text_of(&input, "userId");
    let grants: Vec<PlatformObject> = all
        .into_iter()
        .filter(|g| grant_reaches(g, here))
        .filter(|g| admin || g.text("sponsorId") == Some(me.as_str()))
        .filter(|g| user_id.is_none() || g.text("sponsorId") == user_id)
        .collect();
    Ok(json!({ "grants": grants_out(&ctx, &grants).await? }))
}

async fn grant_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let g = visible_grant(&ctx, text_of(&input, "id").unwrap_or_default(), false).await?;
    let acting = acting_user(&ctx.tenant);
    let sees = ctx.tenant.principal.id == g.id || (acting.is_some() && g.text("sponsorId") == acting.as_deref()) || is_admin_here(&ctx).await?;
    if !sees {
        return Err(not_found().into());
    }
    grant_out(&ctx, &g).await
}

async fn grant_state(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let g = visible_grant(&ctx, text_of(&input, "id").unwrap_or_default(), false).await?;
    grant_out(&ctx, &g).await
}

fn for_in_app_assistant(g: &PlatformObject) -> bool {
    g.text("clientId") == Some(Surface::InAppAssistant.as_str())
}

fn own_by_hand(ctx: &Ctx, g: &PlatformObject) -> bool {
    let principal = &ctx.tenant.principal;
    principal.kind == PrincipalKind::User
        && g.text("sponsorId") == Some(principal.id.as_str())
        && principal.on_behalf_of.is_none()
        && ctx.surface == Surface::Web
        && ctx.grant_id.is_none()
        && ctx.through_code.is_none()
        && ctx.via.is_empty()
}

pub async fn may_undo_grant(ctx: &Ctx, id: &str) -> Result<(), Error> {
    match find(db_of(ctx)?, GRANT, id, FindOptions { deleted: true, ..FindOptions::default() }).await? {
        Some(g) if (for_in_app_assistant(&g) || ctx.not_by_a_person()) && !own_by_hand(ctx, &g) => {
            Err(forbidden("Only the User whose assistant this is may undo a change to its Grant, signed in to the app.", None).into())
        }
        _ => Ok(()),
    }
}

async fn grant_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let g = visible_grant(&ctx, text_of(&input, "id").unwrap_or_default(), true).await?;
    if g.text("sponsorId") != Some(me.as_str()) {
        let only_cap = input.get("spendingCap").is_some_and(Value::is_object) && input.as_object().is_some_and(|i| i.keys().all(|key| key == "id" || key == "spendingCap"));
        if !only_cap || ctx.tenant.principal.kind == PrincipalKind::Operator || !is_admin_here(&ctx).await? {
            return Err(forbidden("You may change only your own Grants. An Admin may lower the spending cap of another User's, or revoke it.", None).into());
        }
        ctx.activity.needed("users", RoleAction::ManageSettings, ctx.tenant.sub_account_id.clone());
    }
    let status = grant_status(&g, ctx.now());
    if status != "active" {
        return Err(invalid("id", format!("This Grant is {status}; connect the assistant again instead.")).into());
    }
    let held_subs = strings(g.get("subAccountIds")).unwrap_or_default();
    let named = strings(input.get("subAccountIds"));
    if named.as_ref().is_some_and(|named| named.iter().any(|id| !held_subs.contains(id))) {
        return Err(invalid("subAccountIds", "That widens the Grant; a Grant can only lose Sub-accounts.").into());
    }
    let without_tools = match strings(input.get("withoutTools")) {
        Some(more) => {
            let mut all = unique(strings(g.get("withoutTools")).unwrap_or_default().into_iter().chain(more));
            all.sort_by(|a, b| js_cmp(a, b));
            json!(all)
        }
        None => g.get("withoutTools").cloned().unwrap_or(Value::Null),
    };
    let cap_of = |value: Option<&Value>| value.filter(|v| v.is_object()).and_then(|v| v.get("amountMicros")).and_then(Value::as_f64);
    if let (Some(asked), Some(held)) = (input.get("spendingCap"), cap_of(g.get("spendingCap"))) {
        if cap_of(Some(asked)).is_none_or(|asked| asked > held) && !own_by_hand(&ctx, &g) {
            return Err(invalid("spendingCap", "That raises the spending cap, which only the User whose assistant this is may do, signed in to the app.").into());
        }
    }
    if text_of(&input, "approvals") == Some("at-once") && g.text("approvals") != Some("at-once") && !own_by_hand(&ctx, &g) {
        return Err(invalid("approvals", "Only the User whose assistant this is lets it act at once, signed in to the app.").into());
    }
    let mut entries = Vec::new();
    if named.is_none() && g.get("accountScope") == Some(&Value::Bool(true)) {
        entries.push(("accountScope", json!(true)));
    }
    entries.push(("withoutTools", without_tools));
    entries.push(("subAccountIds", input.get("subAccountIds").or_else(|| g.get("subAccountIds")).cloned().unwrap_or(Value::Null)));
    entries.push(("spendingCap", input.get("spendingCap").or_else(|| g.get("spendingCap")).cloned().unwrap_or(Value::Null)));
    entries.push(("sendLimit", input.get("sendLimit").or_else(|| g.get("sendLimit")).cloned().unwrap_or(Value::Null)));
    if let Some(approvals) = input.get("approvals") {
        entries.push(("approvals", approvals.clone()));
    }
    let next = with(&omit(&g.data, &["accountScope"]), entries);
    let saved = save(&ctx, &g, next).await?;
    if saved == g {
        let out = grant_out(&ctx, &saved).await?;
        return Ok(kept(&ctx, out));
    }
    grant_out(&ctx, &saved).await
}

async fn grant_revoke(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = grant_holder(&ctx)?;
    let g = visible_grant(&ctx, text_of(&input, "id").unwrap_or_default(), true).await?;
    if g.text("sponsorId") != Some(me.as_str()) && (ctx.tenant.principal.kind == PrincipalKind::Operator || !is_admin_here(&ctx).await?) {
        return Err(forbidden("You may revoke only your own Grants, unless you are an Admin of its Sub-account.", None).into());
    }
    if g.text("status") != Some("active") {
        let out = grant_out(&ctx, &g).await?;
        return Ok(kept(&ctx, out));
    }
    let saved = save(&ctx, &g, with(&g.data, vec![("status", json!("revoked"))])).await?;
    if ctx.tenant.principal.kind != PrincipalKind::Operator {
        mark_grant_revoked(db_of(&ctx)?, &g.id).await?;
    }
    let mut data = Map::new();
    data.insert("grantId".into(), json!(g.id));
    ctx.activity.event(BusinessEventInput::new("grants.revoked", data));
    let sponsor = g.text("sponsorId").unwrap_or_default();
    let client = match g.get("clientId") {
        Some(Value::String(text)) => text.clone(),
        Some(other) => madops_base::z::value_string(other),
        None => "undefined".to_owned(),
    };
    if sponsor != me {
        let holder = if client.starts_with("routine:") { "one of your Routines".to_owned() } else { client };
        crate::notifications::notify_now(&ctx, sponsor, "grant.revoked", "An assistant lost its access", &format!("The Grant for {holder} was revoked."), Some(&g.id), Some(GRANT)).await?;
    }
    grant_out(&ctx, &saved).await
}

async fn grant_confirm(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let g = visible_grant(&ctx, text_of(&input, "id").unwrap_or_default(), true).await?;
    if g.text("sponsorId") != Some(me.as_str()) {
        return Err(forbidden("Only the User who connected the assistant may confirm its Grant.", None).into());
    }
    if g.get("heldSince").is_none() || g.text("status") != Some("active") {
        let out = grant_out(&ctx, &g).await?;
        return Ok(kept(&ctx, out));
    }
    let saved = save(&ctx, &g, omit(&g.data, &["heldSince"])).await?;
    grant_out(&ctx, &saved).await
}

const APPROVAL_PEOPLE: &str = "approvals.people.list";

fn client_host(client_id: &str) -> Option<String> {
    let rest = client_id.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    (!host.is_empty()).then(|| host.to_owned())
}

async fn assistant_name(ctx: &Ctx, grant_id: &str) -> Result<Option<String>, Error> {
    let m = migrator(&platform_of(ctx)?).await?;
    let found = m
        .query_opt(
            "SELECT o.data->>'clientId' AS client_id,
                    (SELECT c.name FROM identity.mcp_clients c
                      WHERE c.account_id = o.account_id AND o.data->>'clientId' IN (c.client_id, c.service_client_id, c.front_client_id) AND c.name <> ''
                      ORDER BY c.used_at DESC NULLS LAST LIMIT 1) AS name
               FROM platform_objects o WHERE o.account_id = $1 AND o.id = $2::uuid AND o.kind = $3",
            &[Param::from(ctx.tenant.account_id.as_str()), Param::from(grant_id), Param::from(GRANT)],
        )
        .await?;
    let Some(found) = found else { return Ok(None) };
    Ok(found.str("name").or_else(|| found.str("client_id").as_deref().and_then(client_host)))
}

async fn approval_people(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut assistants = Vec::new();
    for grant_id in unique(strings(input.get("grantIds")).unwrap_or_default()) {
        if let Some(name) = assistant_name(&ctx, &grant_id).await? {
            assistants.push(json!({ "grantId": grant_id, "name": name }));
        }
    }
    let user_ids = unique(strings(input.get("userIds")).unwrap_or_default());
    let people: Vec<Value> = if user_ids.is_empty() {
        Vec::new()
    } else {
        rows(db_of(&ctx)?, "SELECT id::text AS id, name FROM users WHERE account_id = tenancy.account_id() AND id = ANY ($1::uuid[]) AND name <> ''", &[Param::array(&user_ids)])
            .await?
            .iter()
            .map(|row| json!({ "id": row.string("id"), "name": row.string("name") }))
            .collect()
    };
    Ok(json!({ "assistants": assistants, "people": people }))
}

fn id_input() -> z::Schema {
    z::object([("id", id())])
}

pub fn tools() -> Vec<Tool> {
    let staff = staff_mcp::enabled();
    let holders = || if staff { vec![PrincipalKind::User, PrincipalKind::Operator] } else { PEOPLE.to_vec() };
    vec![
        platform_tool(Tool {
            name: "grants.create",
            title: "Give an assistant a Grant",
            description: "Gives an outside assistant (by its client) a Grant to act for you: which Sub-accounts (or, from Account scope, the whole Account: accountScope), read and draft or full access, a spending cap, an expiry and the Send limit. It is never wider than your own rights, and you can narrow or revoke it at any time.",
            input: z::object([
                ("clientId", z::string().min(1)),
                ("subAccountIds", z::array(id()).optional()),
                ("accountScope", z::boolean().optional()),
                ("access", z::enumeration(&["read-draft", "full"]).optional()),
                ("spendingCap", money().optional()),
                ("expiresAt", instant().optional()),
                ("sendLimit", z::enumeration(&["inherit", "on", "off"]).optional()),
                ("approvals", z::enumeration(&APPROVALS).optional()),
                ("tools", z::array(tool_name(None)).min(1).optional()),
            ]),
            output: grant(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            undo_by: UndoBy::Doer,
            sensitive: permissions(),
            permission: Permission { module: "contacts", action: RoleAction::View },
            examples: vec![json!({ "clientId": "https://assistant.example/client-metadata.json" })],
            handler: handler(grant_create),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "grants.list",
            title: "List Grants",
            description: "Your own Grants; an Admin also sees every Grant in the Sub-account. Each says what it reaches, what it spent and when it expires.",
            input: z::object([("userId", id().optional())]),
            output: z::object([("grants", z::array(grant()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: holders(),
            permission: Permission { module: "contacts", action: RoleAction::View },
            examples: vec![json!({})],
            handler: handler(grant_list),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "grants.get",
            title: "Read a Grant",
            description: "One Grant: what it reaches, its tools, what it spent and when it expires. Your own; an Admin's, any in the Sub-account; an agent's, the Grant it acts on.",
            input: id_input(),
            output: grant(),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine],
            permission: Permission { module: "contacts", action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(grant_get),
            ..defaults()
        }),
        platform_tool(Tool {
            name: APPROVAL_PEOPLE,
            title: "Name who asked for and decided approval requests",
            description: "Part of the Approvals list's reads: the assistant each Grant was given to, by the name it gave when it connected (or its address), and the Users named, by name.",
            input: z::object([("grantIds", z::array(id()).max(100)), ("userIds", z::array(id()).max(200))]),
            output: z::object([
                ("assistants", z::array(z::object([("grantId", id()), ("name", z::string())]))),
                ("people", z::array(z::object([("id", id()), ("name", z::string())]))),
            ]),
            tables: vec![],
            action_class: ActionClass::Read,
            scope: ToolScope::Either,
            principals: std::iter::once(PrincipalKind::User).chain(INTERNAL_AGENTS).collect(),
            permission: Permission { module: "approvals", action: RoleAction::View },
            nested_in: Some(vec!["approvals.list", "approvals.get"]),
            examples: vec![json!({ "grantIds": [EXAMPLE_ID], "userIds": [EXAMPLE_ID] })],
            handler: handler(approval_people),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "grants.state",
            title: "Read whether a Grant stands",
            description: "For the platform's own jobs: one Grant of the Sub-account, with its status (active, expired, revoked, or ended with its User), its tools and its spending cap.",
            input: id_input(),
            output: grant(),
            tables: vec![],
            action_class: ActionClass::Read,
            scope: ToolScope::SubAccount,
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "contacts", action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(grant_state),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "grants.account.state",
            title: "Read whether an Account's Grant stands",
            description: "For the platform's own jobs at Account scope (an Account's Routine at its time): one Grant of the Account, with its status (active, expired, revoked, or ended with its User), its tools and its spending cap.",
            input: id_input(),
            output: grant(),
            tables: vec![],
            action_class: ActionClass::Read,
            scope: ToolScope::Account,
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "contacts", action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(grant_state),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "grants.update",
            title: "Change a Grant",
            description: "Narrows one of your Grants: takes tools or Sub-accounts out of it (naming Sub-accounts on a Grant for the whole Account leaves it those alone, no longer at Account scope), lowers its spending cap or changes its Send limit. A Grant never gains anything, but for one thing: a User signed in to the app may raise their own in-app assistant's spending cap, or clear it with null. An Admin may lower the spending cap of any Grant in their Sub-account.",
            input: z::object([
                ("id", id()),
                ("withoutTools", z::array(z::string()).optional()),
                ("subAccountIds", z::array(id()).optional()),
                ("spendingCap", money().nullable().optional()),
                ("sendLimit", z::enumeration(&["inherit", "on", "off"]).optional()),
                ("approvals", z::enumeration(&APPROVALS).optional()),
            ]),
            output: grant(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            undo: UndoRule::none("Change it back instead, or connect the assistant again to give back what was taken out."),
            sensitive: permissions(),
            principals: PEOPLE.to_vec(),
            permission: Permission { module: "contacts", action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID, "withoutTools": ["conversations.send"] })],
            handler: handler(grant_update),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "grants.revoke",
            ends_access: Some(("journaled", "grants.revoked")),
            title: "Revoke a Grant",
            description: "Revokes a Grant at once: the assistant's next call is refused. You may revoke your own; an Admin may revoke any in their Sub-account, and its User is told.",
            input: id_input(),
            output: grant(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            principals: holders(),
            permission: Permission { module: "contacts", action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(grant_revoke),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "grants.confirm",
            title: "Confirm a Grant after a restore",
            description: "Lets one of your Grants act again after a restore paused it: we restored your data after an outage and could not prove every revocation was kept, so assistants connected before it wait until their User confirms them. Revoke it instead if the assistant should not act.",
            input: id_input(),
            output: grant(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            sensitive: permissions(),
            principals: PEOPLE.to_vec(),
            permission: Permission { module: "contacts", action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(grant_confirm),
            ..defaults()
        }),
    ]
}

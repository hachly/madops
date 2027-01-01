// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::{CallResult, Ctx};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode};
use madops_base::record::{acting_user, contact_sight, db_of, forbidden, invalid, one, place_of, rows};
use madops_base::shared::hidden_addresses::{UNSEEN_EMAIL, UNSEEN_PHONE, hidden_addresses};
use madops_base::tenant::{PrincipalKind, StartedOn, send_limit_may_hold};
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Value, json};

use super::common::{address_key, addresses_of, is_admin_here, unique};
use super::grants::visible_grant;
use crate::settings::{read_setting, write_setting};
use crate::store::{FindOptions, find, save};
use crate::util::{defaults, derived_id, id, platform_tool, uuid_shaped};

const NOTE: &str = "When the Send limit is on, an agent run started on one Record reads only that Record and sends only to its stored addresses and the Sub-account\u{2019}s Users; anything else waits for a person. Turn it on when agents run unattended.";
const LIVE_NOTE: &str = "A Live AI agent sends only to the Contact it is talking to, at what is stored for them, whatever the Send limit. Only its reply to an email that proves its sender goes to whoever wrote it.";

struct Limits {
    account: &'static str,
    sub_account: Option<&'static str>,
    grant: Option<String>,
    effective: &'static str,
}

impl Limits {
    fn to_json(&self) -> Value {
        json!({ "account": self.account, "subAccount": self.sub_account, "grant": self.grant, "effective": self.effective })
    }
}

async fn send_limits(ctx: &Ctx, grant_id: Option<&str>) -> Result<Limits, Error> {
    let db = db_of(ctx)?;
    let account_id = ctx.tenant.account_id.as_str();
    let account_read = read_setting(db, account_id, None, "send-limit").await?;
    let account = if account_read.value == json!("on") { "on" } else { "off" };
    let mut sub_account = None;
    if let Some(sub) = &ctx.tenant.sub_account_id {
        let own = find(db, "setting", &derived_id(&["setting", account_id, sub, "send-limit"]), FindOptions::default()).await?;
        sub_account = Some(if own.as_ref().and_then(|o| o.text("value")) == Some("on") { "on" } else { "off" });
    }
    let mut grant = None;
    if let Some(grant_id) = grant_id {
        let g = visible_grant(ctx, grant_id, false).await?;
        grant = match g.get("sendLimit") {
            Some(Value::String(limit)) if limit == "inherit" => None,
            Some(Value::String(limit)) => Some(limit.clone()),
            _ => None,
        };
    }
    let effective = if account == "on" || sub_account == Some("on") || grant.as_deref() == Some("on") { "on" } else { "off" };
    Ok(Limits { account, sub_account, grant, effective })
}

async fn limit_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let asked = input.get("limit").and_then(Value::as_str).unwrap_or_default();
    if asked != "on" && asked != "off" {
        return Err(invalid("limit", "The Send limit is either on or off.").into());
    }
    let limit = if asked == "on" { "on" } else { "off" };
    if let Some(grant_id) = input.get("grantId").and_then(Value::as_str) {
        let g = visible_grant(&ctx, grant_id, true).await?;
        let acting = acting_user(&ctx.tenant);
        let own = acting.is_some() && g.text("sponsorId") == acting.as_deref();
        if !own && !is_admin_here(&ctx).await? {
            return Err(forbidden("You may change only your own Grants' Send limit.", None).into());
        }
        let mut data = g.data_map();
        data.insert("sendLimit".into(), json!(limit));
        let saved = save(&ctx, &g, Value::Object(data)).await?;
        if saved == g {
            ctx.activity.keep();
        }
        let effective = send_limits(&ctx, Some(grant_id)).await?.effective;
        return Ok(json!({ "level": "grant", "limit": limit, "effective": effective, "note": NOTE }));
    }
    write_setting(&ctx, "send-limit", json!(limit)).await?;
    let level = if ctx.tenant.sub_account_id.is_none() { "account" } else { "sub-account" };
    let effective = send_limits(&ctx, None).await?.effective;
    Ok(json!({ "level": level, "limit": limit, "effective": effective, "note": NOTE }))
}

async fn limit_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let limits = send_limits(&ctx, input.get("grantId").and_then(Value::as_str)).await?;
    let mut out = limits.to_json();
    if let Value::Object(map) = &mut out {
        map.insert("note".into(), json!(NOTE));
    }
    Ok(out)
}

async fn users_addresses(ctx: &Ctx) -> Result<HashSet<String>, Error> {
    let db = db_of(ctx)?;
    let users = rows(
        db,
        "SELECT u.id, u.email FROM users u
        WHERE u.account_id = tenancy.account_id() AND u.deactivated_at IS NULL
          AND (u.reach = 'all' OR EXISTS (SELECT 1 FROM user_reach r WHERE r.account_id = u.account_id AND r.user_id = u.id AND r.sub_account_id = $1::uuid))",
        &[Param::from(ctx.tenant.sub_account_id.clone())],
    )
    .await?;
    let ids: Vec<String> = users.iter().map(|u| u.string("id")).collect();
    let phones = crate::people::phones_of(db, &ids).await?;
    let mut out: HashSet<String> = users.iter().map(|u| address_key(&u.string("email"))).collect();
    out.extend(phones.values().map(|phone| address_key(phone)));
    Ok(out)
}

async fn addresses_now(ctx: &Ctx, contact_id: &str) -> Result<Vec<String>, Error> {
    match ctx.tools().call("contacts.get", json!({ "id": contact_id })).await? {
        CallResult::Ok { data, .. } => Ok(addresses_of(&data)),
        CallResult::Err(_) => Ok(Vec::new()),
    }
}

async fn addresses_at_start(ctx: &Ctx, run: &StartedOn) -> Result<Vec<String>, Error> {
    let db = db_of(ctx)?;
    let lines = |since: bool| {
        let sql = format!(
            "SELECT l.before, l.after FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
          WHERE l.account_id = tenancy.account_id() AND l.sub_account_id = $1 AND l.record_kind = 'contact' AND l.record_id = $2 AND l.after ? 'email'
            AND {} LIMIT 1",
            if since { "e.at > $3::timestamptz ORDER BY e.at, e.id, l.line" } else { "e.at <= $3::timestamptz ORDER BY e.at DESC, e.id DESC, l.line DESC" }
        );
        let params = [Param::from(ctx.tenant.sub_account_id.clone()), Param::from(run.record_id.as_str()), Param::from(run.at.as_str())];
        async move { one(db, &sql, &params).await }
    };
    let first = lines(true).await?;
    let held = match &first {
        Some(first) => {
            let before = first.value("before");
            if before.is_null() { first.value("after") } else { before }
        }
        None => lines(false).await?.map_or(Value::Null, |r| r.value("after")),
    };
    if held.is_null() {
        return if first.is_some() { Ok(Vec::new()) } else { addresses_now(ctx, &run.record_id).await };
    }
    Ok(addresses_of(&held))
}

async fn grant_limit(ctx: &Ctx) -> Result<Option<String>, Error> {
    let principal = &ctx.tenant.principal;
    let grant_id = match &ctx.grant_id {
        Some(id) => Some(id.clone()),
        None if principal.kind == PrincipalKind::WorkflowAiStep || !uuid_shaped(&principal.id) => None,
        None => Some(principal.id.clone()),
    };
    let Some(grant_id) = grant_id else { return Ok(None) };
    match send_limits(ctx, Some(&grant_id)).await {
        Ok(limits) => Ok(limits.grant),
        Err(Error::Tool(error)) if error.code == ErrorCode::NotFound => Ok(if ctx.grant_id.is_none() { None } else { Some("on".to_owned()) }),
        Err(error) => Err(error),
    }
}

async fn judged(ctx: &Ctx, input: &Value, allowed: &HashSet<String>, contact: Option<&str>, note: &str) -> Result<Value, Error> {
    let to: Vec<String> = input.get("to").and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    let mut outside = unique(to.into_iter().filter(|to| !allowed.contains(&address_key(to))));
    if !outside.is_empty() {
        let hidden = hidden_addresses(&contact_sight(ctx, &place_of(&ctx.tenant)?).await?.hidden_fields);
        outside = unique(outside.into_iter().map(|to| match to {
            to if hidden.email && to.contains('@') => UNSEEN_EMAIL.to_owned(),
            to if hidden.phone && to.starts_with('+') => UNSEEN_PHONE.to_owned(),
            to => to,
        }));
    }
    if let Some(handle_of) = input.get("handleOf").and_then(Value::as_str) {
        if Some(handle_of) != contact {
            outside.push(format!("the Channel handle of Contact {handle_of}"));
        }
    }
    Ok(json!({ "holds": !outside.is_empty(), "outside": outside, "note": note }))
}

async fn limit_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let tenant = &ctx.tenant;
    if tenant.principal.kind == PrincipalKind::LiveAiAgent {
        let talking_to = tenant.talking_to.as_deref();
        let mut allowed: HashSet<String> = match talking_to {
            None => HashSet::new(),
            Some(contact) => addresses_now(&ctx, contact).await?.into_iter().collect(),
        };
        allowed.extend(tenant.answering.as_deref().map(address_key));
        return judged(&ctx, &input, &allowed, talking_to, LIVE_NOTE).await;
    }
    let none = json!({ "holds": false, "outside": [], "note": NOTE });
    if !send_limit_may_hold(tenant, ctx.grant_id.as_deref()) {
        return Ok(none);
    }
    let here = send_limits(&ctx, None).await?;
    let grant = grant_limit(&ctx).await?;
    if here.effective != "on" && grant.as_deref() != Some("on") {
        return Ok(none);
    }
    let mut allowed = users_addresses(&ctx).await?;
    if let Some(started_on) = &tenant.started_on {
        allowed.extend(addresses_at_start(&ctx, started_on).await?);
    }
    judged(&ctx, &input, &allowed, tenant.started_on.as_ref().map(|s| s.record_id.as_str()), NOTE).await
}

async fn users_held(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let address = input.get("address").and_then(Value::as_str).unwrap_or_default();
    Ok(json!({ "held": users_addresses(&ctx).await?.contains(&address_key(address)) }))
}

fn on_off() -> z::Schema {
    z::enumeration(&["on", "off"])
}

pub fn tools() -> Vec<Tool> {
    vec![
        platform_tool(Tool {
            name: "send-limits.set",
            title: "Set the Send limit",
            description: "Turns the Send limit on or off for the Account (from Account scope), this Sub-account, or one Grant. It is off by default; when it is on anywhere above an agent, it applies to that agent.",
            input: z::object([("limit", z::string()), ("grantId", id().optional())]),
            output: z::object([("level", z::enumeration(&["account", "sub-account", "grant"])), ("limit", on_off()), ("effective", on_off()), ("note", z::string())]),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
            permission: Permission { module: "settings", action: RoleAction::ManageSettings },
            examples: vec![json!({ "limit": "on" }), json!({ "limit": "off" }), json!({ "limit": "on" })],
            handler: handler(limit_set),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "send-limits.get",
            title: "Read the Send limit",
            description: "The Send limit of the Account, this Sub-account and, when named, one Grant, and the one in force.",
            input: z::object([("grantId", id().optional())]),
            output: z::object([("account", on_off()), ("subAccount", on_off().nullable()), ("grant", on_off().nullable()), ("effective", on_off()), ("note", z::string())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "contacts", action: RoleAction::View },
            examples: vec![json!({})],
            handler: handler(limit_get),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "send-limits.check",
            title: "Check a send against the Send limit",
            description: "Whether the Send limit holds a send for a person, naming the destinations outside it. It holds only an agent's sends (and a workflow an agent published), while the Account's, the Sub-account's or its Grant's limit is on: then a send goes without a person only to the Sub-account's Users and, for a run started on a Record, to that Record's stored addresses as they were when the run started. An AI agent, whatever the limit, sends only to the Contact it is talking to, at what is stored for them; only its reply to an email that proves its sender goes to whoever wrote it.",
            input: z::object([("to", z::array(z::string().trim().min(1)).max(1000).default(json!([]))), ("handleOf", id().optional())]),
            output: z::object([("holds", z::boolean()), ("outside", z::array(z::string())), ("note", z::string())]),
            tables: vec![],
            action_class: ActionClass::Read,
            scope: ToolScope::SubAccount,
            permission: Permission { module: "contacts", action: RoleAction::View },
            includes: vec!["contacts.get"],
            examples: vec![json!({ "to": ["ada@example.com"] })],
            handler: handler(limit_check),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "users.addresses.held",
            title: "Tell whether an address is a User's",
            description: "Whether an email or phone is one of this Sub-account's own Users' (their sign-in email or the phone in their profile). Conversations, email and the phone module ask it when a message or call comes in, and before a workflow's message to a typed address: a text or call from a User's own phone makes no Contact, an email from a User arrives as their own, never as a customer's, and a workflow's message to a User makes none either. It runs only inside those tools and answers nothing else.",
            input: z::object([("address", z::string().trim().min(1).max(320))]),
            output: z::object([("held", z::boolean())]),
            tables: vec![],
            action_class: ActionClass::Read,
            scope: ToolScope::SubAccount,
            principals: vec![PrincipalKind::App, PrincipalKind::Provider, PrincipalKind::Workflow, PrincipalKind::WorkflowAiStep],
            nested_in: Some(vec!["conversations.events.receive", "conversations.inbound.add", "conversations.send", "email.events.receive", "calls.status.report"]),
            permission: Permission { module: "contacts", action: RoleAction::View },
            examples: vec![json!({ "address": "sam@example.com" }), json!({ "address": "+12025550143" })],
            handler: handler(users_held),
            ..defaults()
        }),
    ]
}
